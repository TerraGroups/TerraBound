//! Zero-scan disk-native Packed Hilbert R-Tree extension engine and directory discovery.
use crate::cache::SharedGeometryCache;
use crate::coords::parse_fgb_crs;
use crate::engine::{decode_fgb_geometry, CanonicalProperties, IDENTITY_SCHEMA, SCHEMA_VERSION};
use crate::index::{feature_matches_name, feature_matches_query_without_name};
use crate::sidecar::{ExtensionMetadata, SidecarIndex};
use crate::{BBox, BoundaryQuery, CoordType, FeatureRecord, MultiPolygon, Point, TerraBoundError};
use flatgeobuf::{ColumnType, GeometryType};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

const NODE_BYTES: usize = 40;

fn invalid(message: impl Into<String>) -> TerraBoundError {
    TerraBoundError::DataFormat(message.into())
}

fn fgb_error(error: impl std::fmt::Display) -> TerraBoundError {
    TerraBoundError::FlatGeobuf(error.to_string())
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtensionLayerInfo {
    pub id: String,
    pub path: String,
    pub features: usize,
    pub min_level: u8,
    pub max_level: u8,
    pub adm0: Vec<String>,
    pub adm1: Vec<String>,
    pub bounds: [f64; 4],
    pub has_sidecar_index: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct FgbLayout {
    pub index_begin: usize,
    pub data_begin: usize,
    pub count: usize,
    pub node_size: u16,
    pub kind: GeometryType,
    pub crs: CoordType,
    pub header_metadata: serde_json::Value,
    pub level_bounds: Vec<Range<usize>>,
    pub total_bbox: BBox,
    pub fingerprint: [u8; 32],
}

pub(crate) fn generate_level_bounds(num_items: usize, node_size: u16) -> Vec<Range<usize>> {
    let mut level_num_nodes: Vec<usize> = Vec::new();
    let mut n = num_items;
    let mut num_nodes = n;
    level_num_nodes.push(n);
    loop {
        n = n.div_ceil(node_size as usize);
        num_nodes += n;
        level_num_nodes.push(n);
        if n == 1 {
            break;
        }
    }
    let mut level_offsets: Vec<usize> = Vec::with_capacity(level_num_nodes.len());
    n = num_nodes;
    for size in &level_num_nodes {
        level_offsets.push(n - size);
        n -= size;
    }
    let mut level_bounds = Vec::with_capacity(level_num_nodes.len());
    for i in 0..level_num_nodes.len() {
        level_bounds.push(level_offsets[i]..level_offsets[i] + level_num_nodes[i]);
    }
    level_bounds
}

#[inline]
pub(crate) fn read_rtree_node(
    mapped: &[u8],
    index_begin: usize,
    node_idx: usize,
) -> Result<(BBox, u64), TerraBoundError> {
    let base = index_begin
        .checked_add(
            node_idx
                .checked_mul(NODE_BYTES)
                .ok_or_else(|| invalid("FGB node overflow"))?,
        )
        .ok_or_else(|| invalid("FGB node overflow"))?;
    let slice = mapped
        .get(base..base + NODE_BYTES)
        .ok_or_else(|| invalid("Truncated FGB spatial index node"))?;
    let f64_at = |at: usize| f64::from_le_bytes(slice[at..at + 8].try_into().unwrap());
    let bbox = BBox::new(f64_at(0), f64_at(8), f64_at(16), f64_at(24));
    let offset = u64::from_le_bytes(slice[32..40].try_into().unwrap());
    Ok((bbox, offset))
}

impl FgbLayout {
    pub(crate) fn parse(mapped: &[u8]) -> Result<Self, TerraBoundError> {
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
        if header.has_z() || header.has_m() || header.has_t() || header.has_tm() {
            return Err(invalid("Extension FGB requires XY EPSG:4326 or EPSG:4490"));
        }
        let crs = parse_fgb_crs(header.crs())
            .ok_or_else(|| invalid("Extension FGB requires XY EPSG:4326 or EPSG:4490"))?;
        let header_metadata: serde_json::Value =
            serde_json::from_str(header.metadata().unwrap_or("{}"))?;
        if header_metadata["schema_version"] != SCHEMA_VERSION
            || header_metadata["identity_schema"] != IDENTITY_SCHEMA
        {
            return Err(invalid("Unsupported FGB schema/identity schema"));
        }
        let count =
            usize::try_from(header.features_count()).map_err(|_| invalid("FGB count overflow"))?;
        if count == 0 {
            return Err(TerraBoundError::EmptyDataset);
        }
        let node_size = header.index_node_size();
        if node_size < 2 {
            return Err(invalid(
                "Extension FGB requires a Packed Hilbert R-Tree index",
            ));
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
        let level_bounds = generate_level_bounds(count, node_size);
        let nodes = level_bounds
            .first()
            .map(|r| r.end)
            .ok_or_else(|| invalid("Empty FGB spatial index"))?;
        let data_begin = nodes
            .checked_mul(NODE_BYTES)
            .and_then(|n| index_begin.checked_add(n))
            .ok_or_else(|| invalid("FGB index overflow"))?;
        if data_begin > mapped.len() {
            return Err(invalid("Truncated FGB spatial index"));
        }
        let (total_bbox, _) = read_rtree_node(mapped, index_begin, 0)?;
        if ![
            total_bbox.min_x,
            total_bbox.min_y,
            total_bbox.max_x,
            total_bbox.max_y,
        ]
        .iter()
        .all(|v| v.is_finite())
            || total_bbox.min_x > total_bbox.max_x
            || total_bbox.min_y > total_bbox.max_y
        {
            return Err(invalid("Invalid FGB R-Tree root bounds"));
        }
        let mut hasher = Sha256::new();
        hasher.update((mapped.len() as u64).to_le_bytes());
        hasher.update(&mapped[..index_begin]);
        hasher.update(&mapped[data_begin.saturating_sub(NODE_BYTES)..data_begin]);
        let fingerprint: [u8; 32] = hasher.finalize().into();

        Ok(Self {
            index_begin,
            data_begin,
            count,
            node_size,
            kind,
            crs,
            header_metadata,
            level_bounds,
            total_bbox,
            fingerprint,
        })
    }

    #[inline]
    pub(crate) fn leaf_range(&self) -> Range<usize> {
        self.level_bounds[0].clone()
    }

    pub(crate) fn feature_span(
        &self,
        mapped: &[u8],
        rel_offset: u64,
    ) -> Result<(u64, usize), TerraBoundError> {
        let rel = usize::try_from(rel_offset).map_err(|_| invalid("FGB offset overflow"))?;
        let abs = self
            .data_begin
            .checked_add(rel)
            .ok_or_else(|| invalid("FGB offset overflow"))?;
        let prefix = mapped
            .get(
                abs..abs
                    .checked_add(4)
                    .ok_or_else(|| invalid("FGB size overflow"))?,
            )
            .ok_or_else(|| invalid("Truncated FGB feature size"))?;
        let body_len = u32::from_le_bytes(prefix.try_into().unwrap()) as usize;
        let total_len = 4usize
            .checked_add(body_len)
            .ok_or_else(|| invalid("FGB size overflow"))?;
        let end = abs
            .checked_add(total_len)
            .ok_or_else(|| invalid("FGB size overflow"))?;
        if end > mapped.len() {
            return Err(invalid("Truncated FGB feature"));
        }
        Ok((abs as u64, total_len))
    }
}

pub(crate) fn open_readonly_mmap(path: &Path) -> Result<(File, memmap2::Mmap), TerraBoundError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ: do not allow mutation of mapped bytes.
    }
    let file = options.open(path)?;
    // SAFETY: read-only map used while file remains immutable (enforced on Windows via share_mode).
    let mapped = unsafe { memmap2::Mmap::map(&file)? };
    Ok((file, mapped))
}

fn candidate_sidecar_paths(fgb_path: &Path) -> [PathBuf; 2] {
    [
        fgb_path.with_extension("tbidx"),
        PathBuf::from(format!("{}.tbidx", fgb_path.display())),
    ]
}

/// Zero-scan memory-mapped extension shard backed by FlatGeobuf's native disk Packed Hilbert R-Tree.
pub struct DiskIndexedExtension {
    _file: File,
    mapped: memmap2::Mmap,
    layout: FgbLayout,
    path: PathBuf,
    id: String,
    engine_id: u32,
    priority: usize,
    cache: Arc<SharedGeometryCache>,
    sidecar: Option<SidecarIndex>,
    metadata: ExtensionMetadata,
    adm1_terms_lower: HashSet<String>,
}

impl DiskIndexedExtension {
    pub fn open(
        path: impl AsRef<Path>,
        engine_id: u32,
        priority: usize,
        cache: Arc<SharedGeometryCache>,
    ) -> Result<Self, TerraBoundError> {
        let path = path.as_ref().to_path_buf();
        let (file, mapped) = open_readonly_mmap(&path)?;
        let layout = FgbLayout::parse(&mapped)?;

        let mut sidecar = None;
        for cand in candidate_sidecar_paths(&path) {
            if cand.is_file() {
                sidecar = Some(SidecarIndex::open(
                    &cand,
                    mapped.len() as u64,
                    layout.fingerprint,
                )?);
                break;
            }
        }

        let metadata = if let Some(sc) = &sidecar {
            sc.metadata().clone()
        } else if let Some(ov) = layout.header_metadata.get("extension") {
            let mut parsed: ExtensionMetadata = serde_json::from_value(ov.clone())?;
            if parsed.total_bbox == [0.0; 4] {
                parsed.total_bbox = layout.total_bbox.to_geojson_bbox();
            }
            parsed
        } else {
            ExtensionMetadata {
                min_level: 4,
                max_level: 5,
                adm0: Vec::new(),
                adm1: Vec::new(),
                adm1_names: Vec::new(),
                covered_parents: Default::default(),
                total_bbox: layout.total_bbox.to_geojson_bbox(),
            }
        };

        let mut adm1_terms_lower = HashSet::new();
        for code in &metadata.adm1 {
            let t = code.trim().to_lowercase();
            if !t.is_empty() {
                adm1_terms_lower.insert(t);
            }
        }
        for name in &metadata.adm1_names {
            let t = name.trim().to_lowercase();
            if !t.is_empty() {
                adm1_terms_lower.insert(t);
            }
        }

        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("extension")
            .to_string();

        Ok(Self {
            _file: file,
            mapped,
            layout,
            path,
            id,
            engine_id,
            priority,
            cache,
            sidecar,
            metadata,
            adm1_terms_lower,
        })
    }

    pub fn info(&self) -> ExtensionLayerInfo {
        ExtensionLayerInfo {
            id: self.id.clone(),
            path: self.path.display().to_string(),
            features: self.layout.count,
            min_level: self.metadata.min_level,
            max_level: self.metadata.max_level,
            adm0: self.metadata.adm0.clone(),
            adm1: self.metadata.adm1.clone(),
            bounds: self.layout.total_bbox.to_geojson_bbox(),
            has_sidecar_index: self.sidecar.is_some(),
        }
    }

    #[inline]
    pub fn total_bbox(&self) -> BBox {
        self.layout.total_bbox
    }

    #[inline]
    pub fn priority(&self) -> usize {
        self.priority
    }

    #[inline]
    pub fn metadata(&self) -> &ExtensionMetadata {
        &self.metadata
    }

    #[inline]
    pub fn has_sidecar(&self) -> bool {
        self.sidecar.is_some()
    }

    pub fn matches_adm1_hint(&self, adm1_filter: &str) -> bool {
        if self.adm1_terms_lower.is_empty() {
            return true;
        }
        let needle = adm1_filter.trim().to_lowercase();
        self.adm1_terms_lower
            .iter()
            .any(|term| term == &needle || term.contains(&needle))
    }

    /// Top-down zero-copy traversal of the disk Packed Hilbert R-Tree.
    pub fn query_bbox_offsets(
        &self,
        query_bbox: &BBox,
    ) -> Result<Vec<(u64, usize)>, TerraBoundError> {
        if !self.layout.total_bbox.intersects(query_bbox) {
            return Ok(Vec::new());
        }
        let mut results = Vec::new();
        let top_level = self.layout.level_bounds.len() - 1;
        // Stack stores `(level_idx, node_idx)`.
        let mut stack: Vec<(usize, usize)> = vec![(top_level, 0)];
        while let Some((level, node_idx)) = stack.pop() {
            let (node_bbox, offset) =
                read_rtree_node(&self.mapped, self.layout.index_begin, node_idx)?;
            if !node_bbox.intersects(query_bbox) {
                continue;
            }
            if level == 0 {
                results.push(self.layout.feature_span(&self.mapped, offset)?);
            } else {
                let child_level = level - 1;
                let child_range = &self.layout.level_bounds[child_level];
                let child_start =
                    usize::try_from(offset).map_err(|_| invalid("FGB child index overflow"))?;
                if child_start < child_range.start || child_start >= child_range.end {
                    return Err(invalid("Corrupt FGB R-Tree child index"));
                }
                let child_end = child_start
                    .saturating_add(self.layout.node_size as usize)
                    .min(child_range.end);
                // Push in reverse so earlier siblings pop first.
                for c in (child_start..child_end).rev() {
                    stack.push((child_level, c));
                }
            }
        }
        Ok(results)
    }

    pub fn query_point_offsets(&self, p: Point) -> Result<Vec<(u64, usize)>, TerraBoundError> {
        self.query_bbox_offsets(&BBox::from_point(p))
    }

    pub fn query_bboxes_offsets(
        &self,
        bboxes: &[BBox],
    ) -> Result<Vec<(u64, usize)>, TerraBoundError> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for b in bboxes {
            for span in self.query_bbox_offsets(b)? {
                if seen.insert(span.0) {
                    out.push(span);
                }
            }
        }
        Ok(out)
    }

    pub fn load_at(
        &self,
        abs_offset: u64,
        total_len: usize,
    ) -> Result<Arc<FeatureRecord>, TerraBoundError> {
        if let Some(cached) = self.cache.get(self.engine_id, abs_offset) {
            return Ok(cached);
        }
        let start = usize::try_from(abs_offset).map_err(|_| invalid("FGB offset overflow"))?;
        let end = start
            .checked_add(total_len)
            .ok_or_else(|| invalid("FGB size overflow"))?;
        let raw = self
            .mapped
            .get(start..end)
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
        let geometry = decode_fgb_geometry(
            feature
                .geometry()
                .ok_or_else(|| invalid("Missing geometry"))?,
            self.layout.kind,
        )?;
        let mut record = canonical.into_record(abs_offset, geometry)?;
        if let Some(geom_bbox) = self.layout.crs.epsg_code().map(|_| record.geometry.bbox()) {
            record.bbox = geom_bbox;
        }
        let record = Arc::new(record);
        self.cache.record_decode();
        let weight = total_len.saturating_mul(2);
        Ok(self
            .cache
            .insert(self.engine_id, abs_offset, record, weight))
    }

    /// Decodes only properties (without geometry) when filtering attribute queries.
    pub(crate) fn decode_metadata_only(
        &self,
        abs_offset: u64,
        total_len: usize,
    ) -> Result<FeatureRecord, TerraBoundError> {
        let start = usize::try_from(abs_offset).map_err(|_| invalid("FGB offset overflow"))?;
        let end = start
            .checked_add(total_len)
            .ok_or_else(|| invalid("FGB size overflow"))?;
        let raw = self
            .mapped
            .get(start..end)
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
        canonical.into_record(abs_offset, MultiPolygon::new(vec![]))
    }

    pub fn resolve_exact(&self, p: Point) -> Result<Option<Arc<FeatureRecord>>, TerraBoundError> {
        let mut spans = self.query_point_offsets(p)?;
        if p.x == -180.0 {
            let anti = self.query_point_offsets(Point::new(180.0, p.y))?;
            for s in anti {
                if !spans.iter().any(|existing| existing.0 == s.0) {
                    spans.push(s);
                }
            }
        }
        let mut best: Option<Arc<FeatureRecord>> = None;
        for (off, len) in spans {
            let rec = self.load_at(off, len)?;
            let hit = rec.contains_point(p)
                || (p.x == -180.0 && rec.contains_point(Point::new(180.0, p.y)));
            if !hit {
                continue;
            }
            let replace = match &best {
                None => true,
                Some(prev) => {
                    (rec.resolved_level() > prev.resolved_level())
                        || (rec.resolved_level() == prev.resolved_level()
                            && rec.stable_id < prev.stable_id)
                }
            };
            if replace {
                best = Some(rec);
            }
        }
        Ok(best)
    }

    pub fn resolve_snap(
        &self,
        p: Point,
        threshold_meters: f64,
    ) -> Result<Option<(Arc<FeatureRecord>, f64)>, TerraBoundError> {
        let boxes = BBox::from_point(p).expand_conservatively_meters(threshold_meters);
        let spans = self.query_bboxes_offsets(&boxes)?;
        if spans.is_empty() {
            return Ok(None);
        }
        let loaded: Vec<_> = spans
            .into_iter()
            .map(|(off, len)| self.load_at(off, len))
            .collect::<Result<_, _>>()?;
        Ok(
            crate::snap::find_nearest_boundary(p, loaded.iter().map(Arc::as_ref), threshold_meters)
                .map(|(f, d)| {
                    (
                        Arc::clone(loaded.iter().find(|r| r.stable_id == f.stable_id).unwrap()),
                        d,
                    )
                }),
        )
    }

    pub fn lookup_stable_id(&self, stable_id: &str) -> Option<(u64, usize)> {
        self.sidecar
            .as_ref()
            .and_then(|sc| sc.lookup_stable_id(stable_id.trim()))
    }

    /// Queries candidate `(offset, len)` pairs from the `.tbidx` sidecar when attached.
    /// Returns `None` if no `.tbidx` is present or if the query requires a spatial/full scan.
    pub fn lookup_sidecar_candidates(&self, query: &BoundaryQuery) -> Option<Vec<(u64, usize)>> {
        let sc = self.sidecar.as_ref()?;
        if let Some(sid) = &query.stable_id {
            return Some(sc.lookup_stable_id(sid.trim()).into_iter().collect());
        }
        if let Some(code) = &query.code {
            return Some(sc.lookup_code(code));
        }
        if let Some(name) = &query.name {
            return Some(sc.lookup_name(name));
        }
        None
    }

    /// Filters a set of candidate spans against `BoundaryQuery` without decoding full geometries.
    pub fn filter_spans_for_query(
        &self,
        spans: Vec<(u64, usize)>,
        query: Option<&BoundaryQuery>,
        bbox_already_pruned: bool,
        normalized_bbox: Option<&BBox>,
    ) -> Result<Vec<(String, u8, u64, usize)>, TerraBoundError> {
        let mut out = Vec::new();
        let effective_bbox = if bbox_already_pruned {
            None
        } else {
            normalized_bbox
        };
        for (off, len) in spans {
            let rec = if effective_bbox.is_some() {
                // Need actual geometry/leaf bbox when R-Tree didn't already prune by bbox.
                let full = self.load_at(off, len)?;
                if let Some(q) = query {
                    if !feature_matches_query_without_name(&full, q, effective_bbox) {
                        continue;
                    }
                    if let Some(name) = &q.name {
                        if !feature_matches_name(&full, name) {
                            continue;
                        }
                    }
                }
                out.push((full.stable_id.clone(), full.resolved_level(), off, len));
                continue;
            } else {
                self.decode_metadata_only(off, len)?
            };
            if let Some(q) = query {
                if !feature_matches_query_without_name(&rec, q, None) {
                    continue;
                }
                if let Some(name) = &q.name {
                    if !feature_matches_name(&rec, name) {
                        continue;
                    }
                }
            }
            out.push((rec.stable_id.clone(), rec.resolved_level(), off, len));
        }
        Ok(out)
    }

    /// Collects all feature spans sequentially when no `.tbidx` is present for attribute queries.
    pub fn all_leaf_spans(&self) -> Result<Vec<(u64, usize)>, TerraBoundError> {
        let leaves = self.layout.leaf_range();
        let mut out = Vec::with_capacity(leaves.len());
        for idx in leaves {
            let (_, offset) = read_rtree_node(&self.mapped, self.layout.index_begin, idx)?;
            out.push(self.layout.feature_span(&self.mapped, offset)?);
        }
        Ok(out)
    }

    pub fn collect_metadata_for_all_leaves(&self) -> Result<Vec<FeatureRecord>, TerraBoundError> {
        let spans = self.all_leaf_spans()?;
        let mut out = Vec::with_capacity(spans.len());
        for (off, len) in spans {
            out.push(self.decode_metadata_only(off, len)?);
        }
        Ok(out)
    }
}

#[derive(Deserialize)]
struct ExtensionManifestEntry {
    file: String,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Deserialize)]
struct ExtensionManifest {
    extensions: Vec<ExtensionManifestEntry>,
}

fn default_true() -> bool {
    true
}

/// Discovers extension `.fgb` files in `dir`.
/// If `dir/extensions.json` exists, respects its ordering, `enabled` flags, and optional `sha256` digests.
/// Otherwise returns all `*.fgb` files sorted lexicographically by file name.
pub fn discover_extensions_in_dir(dir: impl AsRef<Path>) -> Result<Vec<PathBuf>, TerraBoundError> {
    let dir = dir.as_ref();
    if !dir.is_dir() {
        return Err(TerraBoundError::DataFormat(format!(
            "Extension directory does not exist: {}",
            dir.display()
        )));
    }
    let manifest_path = dir.join("extensions.json");
    if manifest_path.is_file() {
        let manifest: ExtensionManifest = serde_json::from_slice(&std::fs::read(&manifest_path)?)?;
        let canonical_dir = dir.canonicalize()?;
        let mut out = Vec::new();
        for entry in manifest.extensions {
            if !entry.enabled {
                continue;
            }
            let rel = Path::new(&entry.file);
            if rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
                return Err(TerraBoundError::DataFormat(format!(
                    "Extension path must stay inside extension directory: {}",
                    entry.file
                )));
            }
            let full = dir.join(rel).canonicalize()?;
            if !full.starts_with(&canonical_dir) || !full.is_file() {
                return Err(TerraBoundError::DataFormat(format!(
                    "Missing or escaped extension file: {}",
                    entry.file
                )));
            }
            if let Some(expected_sha) = &entry.sha256 {
                let mut file = File::open(&full)?;
                let mut hasher = Sha256::new();
                std::io::copy(&mut file, &mut hasher)?;
                let actual = format!("{:x}", hasher.finalize());
                if !actual.eq_ignore_ascii_case(expected_sha.trim()) {
                    return Err(TerraBoundError::DataFormat(format!(
                        "Extension SHA-256 mismatch for {}",
                        entry.file
                    )));
                }
            }
            out.push(full);
        }
        return Ok(out);
    }

    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("fgb"))
        })
        .collect();
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    Ok(files)
}

pub(crate) fn compute_extension_metadata(features: &[FeatureRecord]) -> Option<ExtensionMetadata> {
    let has_deep = features.iter().any(|f| f.resolved_level() >= 4);
    if !has_deep {
        return None;
    }
    let mut min_level = u8::MAX;
    let mut max_level = 0u8;
    let mut adm0_set = HashSet::new();
    let mut adm1_codes = HashSet::new();
    let mut adm1_names = HashSet::new();
    let mut parents_l3 = HashSet::new();
    let mut parents_l4 = HashSet::new();
    let mut bbox: Option<BBox> = None;

    for f in features {
        let lvl = f.resolved_level();
        min_level = min_level.min(lvl);
        max_level = max_level.max(lvl);
        adm0_set.insert(f.adm0.code.clone());
        if let Some(a1) = &f.adm1 {
            adm1_codes.insert(a1.code.clone());
            adm1_names.insert(a1.name.zh.clone());
            adm1_names.insert(a1.name.en.clone());
        }
        if lvl >= 4 {
            if let Some(a3) = &f.adm3 {
                parents_l3.insert(a3.stable_id.clone());
            }
        }
        if lvl >= 5 {
            if let Some(a4) = &f.adm4 {
                parents_l4.insert(a4.stable_id.clone());
            }
        }
        match &mut bbox {
            Some(b) => b.expand_by_bbox(&f.bbox),
            None => bbox = Some(f.bbox),
        }
    }

    let mut adm0: Vec<_> = adm0_set.into_iter().collect();
    adm0.sort();
    let mut adm1: Vec<_> = adm1_codes.into_iter().collect();
    adm1.sort();
    let mut adm1_names_vec: Vec<_> = adm1_names.into_iter().collect();
    adm1_names_vec.sort();

    let mut covered_parents = std::collections::BTreeMap::new();
    if !parents_l3.is_empty() {
        let mut v: Vec<_> = parents_l3.into_iter().collect();
        v.sort();
        covered_parents.insert(3, v);
    }
    if !parents_l4.is_empty() {
        let mut v: Vec<_> = parents_l4.into_iter().collect();
        v.sort();
        covered_parents.insert(4, v);
    }

    Some(ExtensionMetadata {
        min_level,
        max_level,
        adm0,
        adm1,
        adm1_names: adm1_names_vec,
        covered_parents,
        total_bbox: bbox.map_or([0.0; 4], |b| b.to_geojson_bbox()),
    })
}
