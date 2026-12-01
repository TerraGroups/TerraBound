//! Builder-validated FGB metadata stays indexed; geometries are decoded on demand.
use crate::engine::{
    decode_fgb_geometry, normalize_locale, validate_record_metadata, CanonicalProperties,
};
use crate::index::MemorySpatialIndex;
use crate::{
    BBox, BoundaryQuery, FeatureRecord, MatchType, MultiPolygon, Point, ResolveOptions,
    ResolveResult, TerraBoundError,
};
use flatgeobuf::{ColumnType, GeometryType};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const DEFAULT_CACHE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct MmapEngineStats {
    pub features: usize,
    pub geometry_decodes: usize,
    pub cache_entries: usize,
    pub cache_weight_bytes: usize,
    pub cache_budget_bytes: usize,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<usize, (Arc<FeatureRecord>, usize, u64)>,
    lru: VecDeque<(usize, u64)>,
    weight: usize,
    clock: u64,
}

/// Read-only FGB queries with a fixed 64 MiB weighted geometry cache.
/// Open reads all identities/names and file offsets, but decodes no coordinates.
/// Requires builder-validated input; queries do not repeat geometric validity checks.
/// Binary structure and decode bounds remain checked; errors never yield partial results.
/// The file must remain immutable while open (Windows also denies write/delete sharing).
pub struct MmapEngine {
    _file: File,
    mapped: memmap2::Mmap,
    metadata: MemorySpatialIndex,
    locations: Vec<(u64, usize)>,
    kind: GeometryType,
    cache: Mutex<Cache>,
    cache_budget_bytes: AtomicUsize,
    decodes: AtomicUsize,
    language_packs: crate::language::LanguagePacks,
}

fn evict_to_budget(cache: &mut Cache, budget: usize) {
    if budget == 0 {
        cache.entries.clear();
        cache.lru.clear();
        cache.weight = 0;
        return;
    }
    while cache.weight > budget {
        let Some((key, stamp)) = cache.lru.pop_front() else {
            break;
        };
        if let Some((_, _, used)) = cache.entries.get(&key) {
            if *used == stamp {
                if let Some((_, old_weight, _)) = cache.entries.remove(&key) {
                    cache.weight -= old_weight;
                }
            }
        }
    }
}

fn invalid(message: impl Into<String>) -> TerraBoundError {
    TerraBoundError::DataFormat(message.into())
}
fn fgb_error(error: impl std::fmt::Display) -> TerraBoundError {
    TerraBoundError::FlatGeobuf(error.to_string())
}

impl MmapEngine {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, TerraBoundError> {
        Self::open_with_cache_bytes(path, DEFAULT_CACHE_BYTES)
    }

    pub fn open_with_cache_bytes(
        path: impl AsRef<Path>,
        cache_budget_bytes: usize,
    ) -> Result<Self, TerraBoundError> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1); // FILE_SHARE_READ: do not allow mutation of mapped bytes.
        }
        let file = options.open(path)?;
        // SAFETY: read-only map used only during open; caller keeps the source immutable.
        let mapped = unsafe { memmap2::Mmap::map(&file)? };
        if mapped.len() < 12 || mapped[..8] != [b'f', b'g', b'b', 3, b'f', b'g', b'b', 0] {
            return Err(invalid("Invalid FGB signature or truncated header"));
        }
        let header_size = u32::from_le_bytes(mapped[8..12].try_into().unwrap()) as usize;
        let index_begin = 12usize
            .checked_add(header_size)
            .ok_or_else(|| invalid("FGB header overflow"))?;
        let header_bytes = mapped
            .get(8..index_begin)
            .ok_or_else(|| invalid("Truncated FGB header"))?;
        let header = flatgeobuf::size_prefixed_root_as_header(header_bytes).map_err(fgb_error)?;
        if header.has_z()
            || header.has_m()
            || header.has_t()
            || header.has_tm()
            || header.crs().map(|c| c.code()) != Some(4326)
        {
            return Err(invalid("On-demand FGB requires XY EPSG:4326"));
        }
        let version: serde_json::Value = serde_json::from_str(header.metadata().unwrap_or("{}"))?;
        if version["schema_version"] != crate::engine::SCHEMA_VERSION
            || version["identity_schema"] != crate::engine::IDENTITY_SCHEMA
        {
            return Err(invalid("Unsupported FGB schema/identity schema"));
        }
        let count =
            usize::try_from(header.features_count()).map_err(|_| invalid("FGB count overflow"))?;
        if count == 0 {
            return Err(TerraBoundError::EmptyDataset);
        }
        let node_size = header.index_node_size() as usize;
        if node_size < 2 {
            return Err(invalid("On-demand FGB requires a spatial index"));
        }
        let columns = header
            .columns()
            .ok_or_else(|| invalid("Missing canonical properties column"))?;
        if columns.len() != 1
            || columns.get(0).name() != "properties"
            || columns.get(0).type_() != ColumnType::String
        {
            return Err(invalid(
                "FGB requires one canonical properties string column",
            ));
        }
        let kind = header.geometry_type();
        if kind != GeometryType::Polygon && kind != GeometryType::MultiPolygon {
            return Err(invalid("Only polygon administrative FGB is supported"));
        }
        let mut level = count;
        let mut nodes = count;
        loop {
            level = level.div_ceil(node_size);
            nodes = nodes
                .checked_add(level)
                .ok_or_else(|| invalid("FGB index overflow"))?;
            if level == 1 {
                break;
            }
        }
        let data_begin = nodes
            .checked_mul(40)
            .and_then(|n| index_begin.checked_add(n))
            .ok_or_else(|| invalid("FGB index overflow"))?;
        if data_begin > mapped.len() {
            return Err(invalid("Truncated FGB spatial index"));
        }
        let leaves = data_begin - count * 40;
        let mut records = Vec::with_capacity(count);
        let mut locations = Vec::with_capacity(count);
        let mut ids = HashSet::new();
        let mut units = HashMap::new();
        let mut expected_offset = data_begin;
        for i in 0..count {
            let leaf = &mapped[leaves + i * 40..leaves + (i + 1) * 40];
            let number = |at| f64::from_le_bytes(leaf[at..at + 8].try_into().unwrap());
            let bbox = BBox::new(number(0), number(8), number(16), number(24));
            if ![bbox.min_x, bbox.min_y, bbox.max_x, bbox.max_y]
                .iter()
                .all(|v| v.is_finite())
                || bbox.min_x < -180.
                || bbox.max_x > 180.
                || bbox.min_y < -90.
                || bbox.max_y > 90.
                || bbox.min_x > bbox.max_x
                || bbox.min_y > bbox.max_y
            {
                return Err(invalid("Invalid FGB leaf bounds"));
            }
            let relative = usize::try_from(u64::from_le_bytes(leaf[32..40].try_into().unwrap()))
                .map_err(|_| invalid("FGB offset overflow"))?;
            let offset = data_begin
                .checked_add(relative)
                .ok_or_else(|| invalid("FGB offset overflow"))?;
            if offset != expected_offset {
                return Err(invalid(
                    "FGB leaf offsets do not cover each record exactly once",
                ));
            }
            let prefix = mapped
                .get(
                    offset
                        ..offset
                            .checked_add(4)
                            .ok_or_else(|| invalid("FGB size overflow"))?,
                )
                .ok_or_else(|| invalid("Truncated FGB feature size"))?;
            let length = u32::from_le_bytes(prefix.try_into().unwrap()) as usize;
            let end = offset
                .checked_add(4)
                .and_then(|n| n.checked_add(length))
                .ok_or_else(|| invalid("FGB size overflow"))?;
            let raw = mapped
                .get(offset..end)
                .ok_or_else(|| invalid("Truncated FGB feature"))?;
            let feature = flatgeobuf::size_prefixed_root_as_feature(raw).map_err(fgb_error)?;
            let properties = feature
                .properties()
                .ok_or_else(|| invalid("Missing FGB properties"))?;
            let props = properties.bytes();
            if props.len() < 6
                || props[..2] != [0, 0]
                || u32::from_le_bytes(props[2..6].try_into().unwrap()) as usize != props.len() - 6
            {
                return Err(invalid("Malformed canonical properties string"));
            }
            let canonical: CanonicalProperties = serde_json::from_slice(&props[6..])?;
            let mut record = canonical.into_record(i as u64 + 1, MultiPolygon::new(vec![]))?;
            record.bbox = bbox;
            validate_record_metadata(&record, &mut ids, &mut units)?;
            records.push(record);
            locations.push((offset as u64, end - offset));
            expected_offset = end;
        }
        if expected_offset != mapped.len() {
            return Err(invalid("Trailing data beyond FGB feature count"));
        }
        Ok(Self {
            _file: file,
            mapped,
            metadata: MemorySpatialIndex::new(records),
            locations,
            kind,
            cache: Mutex::new(Cache::default()),
            cache_budget_bytes: AtomicUsize::new(cache_budget_bytes),
            decodes: AtomicUsize::new(0),
            language_packs: HashMap::new(),
        })
    }

    pub fn cache_budget_bytes(&self) -> usize {
        self.cache_budget_bytes.load(Ordering::Relaxed)
    }

    /// Dynamically updates the LRU cache weight budget (0 disables caching and clears existing entries).
    pub fn set_cache_budget_bytes(&self, bytes: usize) {
        self.cache_budget_bytes.store(bytes, Ordering::Relaxed);
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        evict_to_budget(&mut cache, bytes);
    }

    pub fn feature_count(&self) -> usize {
        self.metadata.feature_count()
    }

    pub fn bounds(&self) -> Option<BBox> {
        self.metadata.bounds()
    }

    pub fn selected_metadata(
        &self,
        query: Option<&BoundaryQuery>,
    ) -> Result<Vec<&FeatureRecord>, TerraBoundError> {
        match query {
            Some(query) if !query.is_empty() => {
                query.validate()?;
                Ok(self.metadata.query_boundary(query))
            }
            _ => {
                let mut records: Vec<_> = self.metadata.all_features().iter().collect();
                records.sort_by(|a, b| a.stable_id.cmp(&b.stable_id));
                Ok(records)
            }
        }
    }

    pub fn load_feature(
        &self,
        metadata: &FeatureRecord,
    ) -> Result<Arc<FeatureRecord>, TerraBoundError> {
        self.load(metadata)
    }

    fn load(&self, metadata: &FeatureRecord) -> Result<Arc<FeatureRecord>, TerraBoundError> {
        let i = metadata.id as usize - 1;
        {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.clock += 1;
            let clock = cache.clock;
            if let Some((record, _, used)) = cache.entries.get_mut(&i) {
                let record = Arc::clone(record);
                *used = clock;
                cache.lru.push_back((i, clock));
                return Ok(record);
            }
        }
        let (offset, length) = self.locations[i];
        let start = usize::try_from(offset).map_err(|_| invalid("FGB offset overflow"))?;
        let end = start
            .checked_add(length)
            .ok_or_else(|| invalid("FGB size overflow"))?;
        let raw = self
            .mapped
            .get(start..end)
            .ok_or_else(|| invalid("Truncated FGB feature"))?;
        let feature = flatgeobuf::size_prefixed_root_as_feature(raw).map_err(fgb_error)?;
        let geometry = decode_fgb_geometry(
            feature
                .geometry()
                .ok_or_else(|| invalid("Missing geometry"))?,
            self.kind,
        )?;
        let mut record = metadata.clone();
        record.centroid = geometry.centroid();
        record.geometry = geometry;
        let record = Arc::new(record);
        self.decodes.fetch_add(1, Ordering::Relaxed);
        let weight = length.saturating_mul(2); // Conservative cache weight; not a process RSS limit.
        let budget = self.cache_budget_bytes.load(Ordering::Relaxed);
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((existing, _, _)) = cache.entries.get(&i) {
            return Ok(Arc::clone(existing));
        }
        if budget > 0 && weight <= budget {
            evict_to_budget(&mut cache, budget.saturating_sub(weight));
            cache.clock += 1;
            let clock = cache.clock;
            cache.weight += weight;
            cache.lru.push_back((i, clock));
            cache
                .entries
                .insert(i, (Arc::clone(&record), weight, clock));
        }
        Ok(record)
    }

    /// One complete original-precision result, without an output size cap or partial pages.
    pub fn boundary_geojson(
        &self,
        query: Option<&BoundaryQuery>,
    ) -> Result<Vec<u8>, TerraBoundError> {
        let selected = self.selected_metadata(query)?;
        let records: Vec<_> = selected
            .into_iter()
            .map(|m| self.load(m))
            .collect::<Result<_, _>>()?;
        let borrowed: Vec<_> = records.iter().map(Arc::as_ref).collect();
        crate::geojson::feature_collection_bytes(&borrowed)
    }

    pub fn resolve(
        &self,
        lon: f64,
        lat: f64,
        options: &ResolveOptions,
    ) -> Result<ResolveResult, TerraBoundError> {
        let start = Instant::now();
        options.validate()?;
        let (lon, lat) = crate::normalize_to_wgs84(lon, lat, options.coord_type)?;
        let p = Point::new(if lon == 180. { -180. } else { lon }, lat);
        let mut selected = self.metadata.query_point(p);
        if p.x == -180. {
            selected.extend(self.metadata.query_point(Point::new(180., lat)));
        }
        let mut loaded: Vec<_> = selected
            .into_iter()
            .map(|m| self.load(m))
            .collect::<Result<_, _>>()?;
        let exact = |records: &[Arc<FeatureRecord>]| {
            records
                .iter()
                .filter(|f| {
                    f.contains_point(p) || (p.x == -180. && f.contains_point(Point::new(180., lat)))
                })
                .min_by(|a, b| {
                    b.resolved_level()
                        .cmp(&a.resolved_level())
                        .then_with(|| a.stable_id.cmp(&b.stable_id))
                })
                .cloned()
        };
        let mut found = exact(&loaded).map(|f| (f, MatchType::Exact, None));
        if found.is_none() && options.allow_snap {
            let boxes =
                BBox::from_point(p).expand_conservatively_meters(options.snap_threshold_meters);
            loaded = self
                .metadata
                .query_bboxes(&boxes)
                .into_iter()
                .map(|m| self.load(m))
                .collect::<Result<_, _>>()?;
            found = crate::snap::find_nearest_boundary(
                p,
                loaded.iter().map(Arc::as_ref),
                options.snap_threshold_meters,
            )
            .map(|(f, d)| {
                (
                    Arc::clone(loaded.iter().find(|r| r.stable_id == f.stable_id).unwrap()),
                    MatchType::NearestSnap,
                    Some(d),
                )
            });
        }
        let locale = options.lang.as_deref().map(normalize_locale);
        let dictionary = crate::language::dictionary(&self.language_packs, locale.as_deref());
        let mut result = match found {
            Some((f, kind, d)) => {
                f.to_resolve_result_with_lang(kind, d, 0, locale.as_deref(), dictionary)
            }
            None if !options.allow_snap => {
                let seam_boxes = BBox::from_point(p)
                    .expand_conservatively_meters(crate::snap::DISPUTED_SEAM_MAX_METERS);
                let seam_meta = self.metadata.query_bboxes(&seam_boxes);
                let distinct_adm0: std::collections::HashSet<&str> =
                    seam_meta.iter().map(|m| m.adm0.code.as_str()).collect();
                if distinct_adm0.len() >= 2 {
                    let seam_loaded: Vec<_> = seam_meta
                        .into_iter()
                        .map(|m| self.load(m))
                        .collect::<Result<_, _>>()?;
                    if let Some((ref_feat, dist)) = crate::snap::find_disputed_seam_reference(
                        p,
                        seam_loaded.iter().map(Arc::as_ref),
                    ) {
                        ref_feat.to_disputed_seam_result_with_lang(
                            dist,
                            0,
                            locale.as_deref(),
                            dictionary,
                        )
                    } else {
                        ResolveResult::no_match(0)
                    }
                } else {
                    ResolveResult::no_match(0)
                }
            }
            None => ResolveResult::no_match(0),
        };
        result.latency_us = start.elapsed().as_micros() as u64;
        Ok(result)
    }

    pub fn stats(&self) -> MmapEngineStats {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        MmapEngineStats {
            features: self.locations.len(),
            geometry_decodes: self.decodes.load(Ordering::Relaxed),
            cache_entries: cache.entries.len(),
            cache_weight_bytes: cache.weight,
            cache_budget_bytes: self.cache_budget_bytes.load(Ordering::Relaxed),
        }
    }

    pub fn load_language_pack(
        &mut self,
        lang: &str,
        path: impl AsRef<Path>,
    ) -> Result<usize, TerraBoundError> {
        crate::language::load_language_pack(&mut self.language_packs, lang, path)
    }

    pub fn load_i18n_dir(&mut self, dir: impl AsRef<Path>) -> Result<usize, TerraBoundError> {
        crate::language::load_i18n_dir(&mut self.language_packs, dir)
    }

    pub fn loaded_languages(&self) -> Vec<String> {
        crate::language::loaded_languages(&self.language_packs)
    }

    /// Discards only cached geometries. Useful for measuring first-touch query cost.
    pub fn clear_geometry_cache(&self) {
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = Cache::default();
    }
}
