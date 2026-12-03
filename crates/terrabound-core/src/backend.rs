use crate::cache::SharedGeometryCache;
use crate::engine::normalize_locale;
use crate::mmap_engine::DEFAULT_CACHE_BYTES;
use crate::extension::{discover_extensions_in_dir, DiskIndexedExtension, ExtensionLayerInfo};
use crate::{
    BBox, BoundaryQuery, CoordType, FeatureRecord, InMemoryEngine, LoadDiagnostics, MatchType,
    MmapEngine, MmapEngineStats, Point, ResolveOptions, ResolveResult, TerraBoundError,
};
use rstar::{RTree, RTreeObject, AABB};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

enum PrimaryBackend {
    InMemory(InMemoryEngine),
    Mmap(MmapEngine),
}

#[derive(Clone, Debug)]
struct ExtensionShardItem {
    extension_idx: usize,
    aabb: AABB<[f64; 2]>,
}

impl RTreeObject for ExtensionShardItem {
    type Envelope = AABB<[f64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        self.aabb
    }
}

pub enum BoundaryItem<'a> {
    Base(&'a FeatureRecord),
    ExtensionRef {
        extension_idx: usize,
        offset: u64,
        len: usize,
    },
}

enum ResolvedCandidate<'a> {
    Borrowed(&'a FeatureRecord),
    Shared(Arc<FeatureRecord>),
}

impl<'a> ResolvedCandidate<'a> {
    fn as_ref(&self) -> &FeatureRecord {
        match self {
            Self::Borrowed(r) => r,
            Self::Shared(r) => r.as_ref(),
        }
    }
}

fn consider_exact<'a>(
    best: &mut Option<(u8, usize, ResolvedCandidate<'a>)>,
    cand_prio: usize,
    cand: ResolvedCandidate<'a>,
) {
    let cand_lvl = cand.as_ref().resolved_level();
    let replace = match best {
        None => true,
        Some((best_lvl, best_prio, best_cand)) => {
            cand_lvl > *best_lvl
                || (cand_lvl == *best_lvl && cand_prio > *best_prio)
                || (cand_lvl == *best_lvl
                    && cand_prio == *best_prio
                    && cand.as_ref().stable_id < best_cand.as_ref().stable_id)
        }
    };
    if replace {
        *best = Some((cand_lvl, cand_prio, cand));
    }
}

fn consider_snap<'a>(
    best: &mut Option<(f64, u8, usize, ResolvedCandidate<'a>)>,
    prio: usize,
    cand: ResolvedCandidate<'a>,
    dist: f64,
) {
    let lvl = cand.as_ref().resolved_level();
    let replace = match best {
        None => true,
        Some((bd, bl, bp, bc)) => {
            if (dist - *bd).abs() > 0.001 {
                dist < *bd
            } else {
                lvl > *bl
                    || (lvl == *bl && prio > *bp)
                    || (lvl == *bl
                        && prio == *bp
                        && cand.as_ref().stable_id < bc.as_ref().stable_id)
            }
        }
    };
    if replace {
        *best = Some((dist, lvl, prio, cand));
    }
}

/// Unified facade over eager in-memory or memory-mapped primary FGB engines,
/// with optional zero-scan sharded `ADM4`–`ADM5` extensions sharing one bounded LRU cache.
pub struct TerraBoundEngine {
    primary: PrimaryBackend,
    shared_cache: Arc<SharedGeometryCache>,
    extensions: Vec<Arc<DiskIndexedExtension>>,
    extension_rtree: RTree<ExtensionShardItem>,
    suppressed_parents_l3: HashSet<String>,
    suppressed_parents_l4: HashSet<String>,
    next_engine_id: u32,
}

impl From<InMemoryEngine> for TerraBoundEngine {
    fn from(engine: InMemoryEngine) -> Self {
        Self {
            primary: PrimaryBackend::InMemory(engine),
            shared_cache: Arc::new(SharedGeometryCache::new(DEFAULT_CACHE_BYTES)),
            extensions: Vec::new(),
            extension_rtree: RTree::new(),
            suppressed_parents_l3: HashSet::new(),
            suppressed_parents_l4: HashSet::new(),
            next_engine_id: 1,
        }
    }
}

impl From<MmapEngine> for TerraBoundEngine {
    fn from(engine: MmapEngine) -> Self {
        let shared_cache = Arc::clone(engine.shared_cache());
        Self {
            primary: PrimaryBackend::Mmap(engine),
            shared_cache,
            extensions: Vec::new(),
            extension_rtree: RTree::new(),
            suppressed_parents_l3: HashSet::new(),
            suppressed_parents_l4: HashSet::new(),
            next_engine_id: 1,
        }
    }
}

impl TerraBoundEngine {
    pub fn open(path: impl AsRef<Path>, mmap: bool) -> Result<Self, TerraBoundError> {
        Self::open_with_cache_bytes(path, mmap, DEFAULT_CACHE_BYTES)
    }

    pub fn open_with_cache_bytes(
        path: impl AsRef<Path>,
        mmap: bool,
        cache_budget_bytes: usize,
    ) -> Result<Self, TerraBoundError> {
        if mmap {
            Ok(Self::from(MmapEngine::open_with_cache_bytes(
                path,
                cache_budget_bytes,
            )?))
        } else {
            let engine = Self::from(InMemoryEngine::open(path)?);
            engine.shared_cache.set_budget_bytes(cache_budget_bytes);
            Ok(engine)
        }
    }

    pub(crate) fn open_with_shared_cache(
        path: impl AsRef<Path>,
        mmap: bool,
        shared_cache: Arc<SharedGeometryCache>,
        engine_id: u32,
    ) -> Result<Self, TerraBoundError> {
        if mmap {
            let engine = MmapEngine::open_with_shared_cache(path, engine_id, shared_cache)?;
            Ok(Self::from(engine))
        } else {
            let mut tb = Self::from(InMemoryEngine::open(path)?);
            tb.shared_cache = shared_cache;
            Ok(tb)
        }
    }

    pub fn open_release(path: impl AsRef<Path>, mmap: bool) -> Result<Self, TerraBoundError> {
        Self::open_release_with_cache_bytes(path, mmap, DEFAULT_CACHE_BYTES)
    }

    pub fn open_release_with_cache_bytes(
        path: impl AsRef<Path>,
        mmap: bool,
        cache_budget_bytes: usize,
    ) -> Result<Self, TerraBoundError> {
        let path = path.as_ref();
        let manifest = crate::release::verify_release(path)?;
        let root = path.parent().unwrap_or(Path::new("."));
        let mut engine = if mmap {
            Self::from(MmapEngine::open_release_with_cache_bytes(
                path,
                cache_budget_bytes,
            )?)
        } else {
            let engine = Self::from(InMemoryEngine::open_release(path)?);
            engine.shared_cache.set_budget_bytes(cache_budget_bytes);
            engine
        };
        if let Some(extensions) = manifest.get("extensions").and_then(|v| v.as_array()) {
            for rel in extensions {
                if let Some(rel_str) = rel.as_str() {
                    engine.attach_extension(root.join(rel_str))?;
                }
            }
        }
        Ok(engine)
    }

    pub fn as_in_memory(&self) -> Option<&InMemoryEngine> {
        match &self.primary {
            PrimaryBackend::InMemory(e) => Some(e),
            PrimaryBackend::Mmap(_) => None,
        }
    }

    pub fn shared_cache(&self) -> &Arc<SharedGeometryCache> {
        &self.shared_cache
    }

    fn rebuild_extension_indexes(&mut self) {
        let mut items = Vec::with_capacity(self.extensions.len());
        let mut l3 = HashSet::new();
        let mut l4 = HashSet::new();
        for (idx, ext) in self.extensions.iter().enumerate() {
            let b = ext.total_bbox();
            items.push(ExtensionShardItem {
                extension_idx: idx,
                aabb: AABB::from_corners([b.min_x, b.min_y], [b.max_x, b.max_y]),
            });
            if let Some(ids) = ext.metadata().covered_parents.get(&3) {
                l3.extend(ids.iter().cloned());
            }
            if let Some(ids) = ext.metadata().covered_parents.get(&4) {
                l4.extend(ids.iter().cloned());
            }
        }
        self.extension_rtree = RTree::bulk_load(items);
        self.suppressed_parents_l3 = l3;
        self.suppressed_parents_l4 = l4;
    }

    /// Attaches a read-only zero-scan extension shard (`.fgb` + optional `.tbidx`),
    /// sharing this engine's global LRU geometry cache.
    pub fn attach_extension(
        &mut self,
        path: impl AsRef<Path>,
    ) -> Result<ExtensionLayerInfo, TerraBoundError> {
        let engine_id = self.next_engine_id;
        self.next_engine_id = self.next_engine_id.saturating_add(1);
        let priority = self.extensions.len();
        let ext = Arc::new(DiskIndexedExtension::open(
            path,
            engine_id,
            priority,
            Arc::clone(&self.shared_cache),
        )?);
        let info = ext.info();
        self.extensions.push(ext);
        self.rebuild_extension_indexes();
        Ok(info)
    }

    /// Discovers and attaches all extension `.fgb` shards inside `dir`.
    pub fn attach_extension_dir(
        &mut self,
        dir: impl AsRef<Path>,
    ) -> Result<Vec<ExtensionLayerInfo>, TerraBoundError> {
        let paths = discover_extensions_in_dir(dir)?;
        let mut infos = Vec::with_capacity(paths.len());
        for path in paths {
            infos.push(self.attach_extension(path)?);
        }
        Ok(infos)
    }

    pub fn extensions(&self) -> Vec<ExtensionLayerInfo> {
        self.extensions.iter().map(|ext| ext.info()).collect()
    }

    pub fn has_adm5_extensions(&self) -> bool {
        self.extensions.iter().any(|ext| ext.metadata().max_level >= 5)
    }

    pub fn set_cache_budget_bytes(&self, bytes: usize) -> bool {
        self.shared_cache.set_budget_bytes(bytes);
        matches!(self.primary, PrimaryBackend::Mmap(_))
    }

    pub fn is_mmap(&self) -> bool {
        matches!(self.primary, PrimaryBackend::Mmap(_))
    }

    pub fn mode_name(&self) -> &'static str {
        if self.is_mmap() {
            "mmap"
        } else {
            "in_memory"
        }
    }

    pub fn feature_count(&self) -> usize {
        match &self.primary {
            PrimaryBackend::InMemory(e) => e.feature_count(),
            PrimaryBackend::Mmap(e) => e.feature_count(),
        }
    }

    pub fn crs(&self) -> CoordType {
        match &self.primary {
            PrimaryBackend::InMemory(e) => e.crs(),
            PrimaryBackend::Mmap(e) => e.crs(),
        }
    }

    pub fn bounds(&self) -> Option<BBox> {
        let mut b = match &self.primary {
            PrimaryBackend::InMemory(e) => e.bounds(),
            PrimaryBackend::Mmap(e) => e.bounds(),
        };
        for ext in &self.extensions {
            let eb = ext.total_bbox();
            match &mut b {
                Some(acc) => acc.expand_by_bbox(&eb),
                None => b = Some(eb),
            }
        }
        b
    }

    pub fn diagnostics(&self) -> Option<&LoadDiagnostics> {
        match &self.primary {
            PrimaryBackend::InMemory(e) => Some(e.diagnostics()),
            PrimaryBackend::Mmap(_) => None,
        }
    }

    pub fn mmap_stats(&self) -> Option<MmapEngineStats> {
        match &self.primary {
            PrimaryBackend::InMemory(_) => None,
            PrimaryBackend::Mmap(e) => Some(e.stats()),
        }
    }

    pub fn load_language_pack(
        &mut self,
        lang: &str,
        path: impl AsRef<Path>,
    ) -> Result<usize, TerraBoundError> {
        match &mut self.primary {
            PrimaryBackend::InMemory(e) => e.load_language_pack(lang, path),
            PrimaryBackend::Mmap(e) => e.load_language_pack(lang, path),
        }
    }

    pub fn load_i18n_dir(&mut self, dir: impl AsRef<Path>) -> Result<usize, TerraBoundError> {
        match &mut self.primary {
            PrimaryBackend::InMemory(e) => e.load_i18n_dir(dir),
            PrimaryBackend::Mmap(e) => e.load_i18n_dir(dir),
        }
    }

    pub fn merge_i18n_dir(&mut self, dir: impl AsRef<Path>) -> Result<usize, TerraBoundError> {
        match &mut self.primary {
            PrimaryBackend::InMemory(e) => e.merge_i18n_dir(dir),
            PrimaryBackend::Mmap(e) => e.merge_i18n_dir(dir),
        }
    }

    pub fn loaded_languages(&self) -> Vec<String> {
        match &self.primary {
            PrimaryBackend::InMemory(e) => e.loaded_languages(),
            PrimaryBackend::Mmap(e) => e.loaded_languages(),
        }
    }

    fn language_packs(&self) -> &crate::language::LanguagePacks {
        match &self.primary {
            PrimaryBackend::InMemory(e) => e.language_packs(),
            PrimaryBackend::Mmap(e) => e.language_packs(),
        }
    }

    fn primary_resolve_exact(
        &self,
        p: Point,
    ) -> Result<Option<ResolvedCandidate<'_>>, TerraBoundError> {
        match &self.primary {
            PrimaryBackend::InMemory(e) => {
                Ok(e.resolve_exact_feature(p).map(ResolvedCandidate::Borrowed))
            }
            PrimaryBackend::Mmap(e) => {
                Ok(e.resolve_exact_feature(p)?.map(ResolvedCandidate::Shared))
            }
        }
    }

    fn primary_resolve_snap(
        &self,
        p: Point,
        threshold: f64,
    ) -> Result<Option<(ResolvedCandidate<'_>, f64)>, TerraBoundError> {
        match &self.primary {
            PrimaryBackend::InMemory(e) => Ok(e
                .resolve_snap_feature(p, threshold)
                .map(|(f, d)| (ResolvedCandidate::Borrowed(f), d))),
            PrimaryBackend::Mmap(e) => Ok(e
                .resolve_snap_feature(p, threshold)?
                .map(|(f, d)| (ResolvedCandidate::Shared(f), d))),
        }
    }

    fn primary_resolve_only(
        &self,
        lon: f64,
        lat: f64,
        options: &ResolveOptions,
    ) -> Result<ResolveResult, TerraBoundError> {
        match &self.primary {
            PrimaryBackend::InMemory(e) => e.resolve(lon, lat, options),
            PrimaryBackend::Mmap(e) => e.resolve(lon, lat, options),
        }
    }

    pub fn resolve(
        &self,
        lon: f64,
        lat: f64,
        options: &ResolveOptions,
    ) -> Result<ResolveResult, TerraBoundError> {
        if self.extensions.is_empty() {
            return self.primary_resolve_only(lon, lat, options);
        }
        let start = Instant::now();
        options.validate()?;
        let (norm_lon, norm_lat) = crate::normalize_to_wgs84(lon, lat, options.coord_type)?;
        let p = Point::new(if norm_lon == 180.0 { -180.0 } else { norm_lon }, norm_lat);

        // Phase 1: Exact PIP across all intersecting extension shards + primary.
        // Priority: max(resolved_level), then max(layer_priority) (Last-Wins), then stable_id.
        let mut best_exact: Option<(u8, usize, ResolvedCandidate<'_>)> = None;

        let mut shard_indices: HashSet<usize> = self
            .extension_rtree
            .locate_in_envelope_intersecting(AABB::from_point([p.x, p.y]))
            .map(|item| item.extension_idx)
            .collect();
        if p.x == -180.0 {
            for item in self
                .extension_rtree
                .locate_in_envelope_intersecting(AABB::from_point([180.0, p.y]))
            {
                shard_indices.insert(item.extension_idx);
            }
        }
        for idx in shard_indices {
            let ext = &self.extensions[idx];
            if let Some(rec) = ext.resolve_exact(p)? {
                consider_exact(
                    &mut best_exact,
                    ext.priority() + 1,
                    ResolvedCandidate::Shared(rec),
                );
            }
        }
        if let Some(base_cand) = self.primary_resolve_exact(p)? {
            consider_exact(&mut best_exact, 0, base_cand);
        }

        let locale = options.lang.as_deref().map(normalize_locale);
        let dictionary = crate::language::dictionary(self.language_packs(), locale.as_deref());

        if let Some((_, _, winner)) = best_exact {
            let mut result = winner.as_ref().to_resolve_result_with_lang(
                MatchType::Exact,
                None,
                0,
                locale.as_deref(),
                dictionary,
            );
            result.latency_us = start.elapsed().as_micros() as u64;
            return Ok(result);
        }

        // Phase 2: NearestSnap competition across all layers only when NO layer matched Exact.
        if options.allow_snap {
            let snap_boxes =
                BBox::from_point(p).expand_conservatively_meters(options.snap_threshold_meters);
            let mut snap_shards = HashSet::new();
            for b in &snap_boxes {
                let env = AABB::from_corners([b.min_x, b.min_y], [b.max_x, b.max_y]);
                for item in self.extension_rtree.locate_in_envelope_intersecting(env) {
                    snap_shards.insert(item.extension_idx);
                }
            }
            let mut best_snap: Option<(f64, u8, usize, ResolvedCandidate<'_>)> = None;
            for idx in snap_shards {
                let ext = &self.extensions[idx];
                if let Some((rec, dist)) = ext.resolve_snap(p, options.snap_threshold_meters)? {
                    consider_snap(
                        &mut best_snap,
                        ext.priority() + 1,
                        ResolvedCandidate::Shared(rec),
                        dist,
                    );
                }
            }
            if let Some((cand, dist)) =
                self.primary_resolve_snap(p, options.snap_threshold_meters)?
            {
                consider_snap(&mut best_snap, 0, cand, dist);
            }
            if let Some((dist, _, _, winner)) = best_snap {
                let mut result = winner.as_ref().to_resolve_result_with_lang(
                    MatchType::NearestSnap,
                    Some(dist),
                    0,
                    locale.as_deref(),
                    dictionary,
                );
                result.latency_us = start.elapsed().as_micros() as u64;
                return Ok(result);
            }
            let mut no_match = ResolveResult::no_match(0);
            no_match.latency_us = start.elapsed().as_micros() as u64;
            return Ok(no_match);
        }

        // `!options.allow_snap`: delegate cross-border disputed seam detection / NoMatch to primary.
        let mut res = self.primary_resolve_only(lon, lat, options)?;
        res.latency_us = start.elapsed().as_micros() as u64;
        Ok(res)
    }

    pub fn resolve_batch(
        &self,
        coords: &[(f64, f64)],
        options: &ResolveOptions,
    ) -> Vec<Result<ResolveResult, TerraBoundError>> {
        coords
            .iter()
            .map(|&(x, y)| self.resolve(x, y, options))
            .collect()
    }

    fn primary_selected_metadata(
        &self,
        query: Option<&BoundaryQuery>,
    ) -> Result<Vec<&FeatureRecord>, TerraBoundError> {
        match &self.primary {
            PrimaryBackend::InMemory(e) => e.boundaries(query),
            PrimaryBackend::Mmap(e) => e.selected_metadata(query),
        }
    }

    /// Selects matching features across base and attached extensions without eagerly decoding
    /// geometries for extension items (allowing bounded-memory HTTP streaming).
    pub fn select_boundary_items(
        &self,
        query: Option<&BoundaryQuery>,
    ) -> Result<Vec<BoundaryItem<'_>>, TerraBoundError> {
        if self.extensions.is_empty() {
            return self
                .primary_selected_metadata(query)
                .map(|recs| recs.into_iter().map(BoundaryItem::Base).collect());
        }

        let active_query = match query {
            Some(q) if !q.is_empty() => {
                q.validate()?;
                Some(q)
            }
            _ => None,
        };
        let normalized_bbox = match active_query {
            Some(q) => q.normalized_bbox()?,
            None => None,
        };

        // 1. Exact `stable_id` lookup: search extensions in reverse priority (Last-Wins), then base.
        if let Some(q) = active_query {
            if let Some(sid) = &q.stable_id {
                for (idx, ext) in self.extensions.iter().enumerate().rev() {
                    if let Some((off, len)) = ext.lookup_stable_id(sid) {
                        let matched = ext.filter_spans_for_query(
                            vec![(off, len)],
                            Some(q),
                            false,
                            normalized_bbox.as_ref(),
                        )?;
                        if let Some((_, _, m_off, m_len)) = matched.into_iter().next() {
                            return Ok(vec![BoundaryItem::ExtensionRef {
                                extension_idx: idx,
                                offset: m_off,
                                len: m_len,
                            }]);
                        }
                        return Ok(Vec::new());
                    }
                }
                let base_hits = self.primary_selected_metadata(Some(q))?;
                if !base_hits.is_empty() {
                    return Ok(base_hits.into_iter().map(BoundaryItem::Base).collect());
                }
                // Fallback only for extensions lacking a `.tbidx` sidecar.
                for (idx, ext) in self.extensions.iter().enumerate().rev() {
                    if ext.has_sidecar() {
                        continue;
                    }
                    let spans = ext.all_leaf_spans()?;
                    let matched =
                        ext.filter_spans_for_query(spans, Some(q), false, normalized_bbox.as_ref())?;
                    if let Some((_, _, m_off, m_len)) = matched.into_iter().next() {
                        return Ok(vec![BoundaryItem::ExtensionRef {
                            extension_idx: idx,
                            offset: m_off,
                            len: m_len,
                        }]);
                    }
                }
                return Ok(Vec::new());
            }
        }

        // 2. Queries capped at <= ADM3 bypass ADM4-ADM5 extensions completely.
        if active_query
            .and_then(|q| q.max_level)
            .is_some_and(|lvl| lvl <= 3)
        {
            return self
                .primary_selected_metadata(query)
                .map(|recs| recs.into_iter().map(BoundaryItem::Base).collect());
        }

        // 3. Viewport `bbox` queries (or unfiltered exports) with cascade parent suppression.
        let cap = active_query.and_then(|q| q.max_level).unwrap_or(5);
        let mut ext_selected: HashMap<String, (u8, usize, u64, usize)> = HashMap::new();

        if let Some(bbox) = &normalized_bbox {
            let query_boxes = bbox.split_antimeridian();
            let mut candidate_shards = HashSet::new();
            for qb in &query_boxes {
                let env = AABB::from_corners([qb.min_x, qb.min_y], [qb.max_x, qb.max_y]);
                for item in self.extension_rtree.locate_in_envelope_intersecting(env) {
                    candidate_shards.insert(item.extension_idx);
                }
            }
            let mut shard_ids: Vec<usize> = candidate_shards.into_iter().collect();
            shard_ids.sort_unstable();
            for idx in shard_ids {
                let ext = &self.extensions[idx];
                if ext.metadata().min_level > cap {
                    continue;
                }
                if let Some(adm1) = active_query.and_then(|q| q.adm1.as_deref()) {
                    if !ext.matches_adm1_hint(adm1) {
                        continue;
                    }
                }
                let spans = ext.query_bboxes_offsets(&query_boxes)?;
                if spans.is_empty() {
                    continue;
                }
                let matched = ext.filter_spans_for_query(spans, active_query, true, Some(bbox))?;
                for (sid, lvl, off, len) in matched {
                    ext_selected.insert(sid, (lvl, idx, off, len));
                }
            }

            if cap >= 5 && !self.suppressed_parents_l4.is_empty() {
                ext_selected.retain(|sid, (lvl, _, _, _)| {
                    !(*lvl == 4 && self.suppressed_parents_l4.contains(sid))
                });
            }

            let base_recs = self.primary_selected_metadata(query)?;
            let mut combined: Vec<(String, BoundaryItem<'_>)> =
                Vec::with_capacity(ext_selected.len() + base_recs.len());
            for rec in base_recs {
                if self.suppressed_parents_l3.contains(&rec.stable_id)
                    || ext_selected.contains_key(&rec.stable_id)
                {
                    continue;
                }
                combined.push((rec.stable_id.clone(), BoundaryItem::Base(rec)));
            }
            for (sid, (_, idx, off, len)) in ext_selected {
                combined.push((
                    sid,
                    BoundaryItem::ExtensionRef {
                        extension_idx: idx,
                        offset: off,
                        len,
                    },
                ));
            }
            combined.sort_by(|a, b| a.0.cmp(&b.0));
            return Ok(combined.into_iter().map(|(_, item)| item).collect());
        }

        // 4. Attribute query without `bbox` (e.g., code/name/adm4/adm5) or full export.
        for (idx, ext) in self.extensions.iter().enumerate() {
            if ext.metadata().min_level > cap {
                continue;
            }
            if let Some(adm1) = active_query.and_then(|q| q.adm1.as_deref()) {
                if !ext.matches_adm1_hint(adm1) {
                    continue;
                }
            }
            let spans = match active_query.and_then(|q| ext.lookup_sidecar_candidates(q)) {
                Some(sidecar_spans) => sidecar_spans,
                None => ext.all_leaf_spans()?,
            };
            if spans.is_empty() {
                continue;
            }
            let matched = ext.filter_spans_for_query(spans, active_query, false, None)?;
            for (sid, lvl, off, len) in matched {
                ext_selected.insert(sid, (lvl, idx, off, len));
            }
        }

        let skip_base = active_query.is_some_and(|q| q.adm5.is_some());
        let base_recs = if skip_base {
            Vec::new()
        } else {
            self.primary_selected_metadata(query)?
        };
        let mut combined: Vec<(String, BoundaryItem<'_>)> =
            Vec::with_capacity(ext_selected.len() + base_recs.len());
        for rec in base_recs {
            if !ext_selected.contains_key(&rec.stable_id) {
                combined.push((rec.stable_id.clone(), BoundaryItem::Base(rec)));
            }
        }
        for (sid, (_, idx, off, len)) in ext_selected {
            combined.push((
                sid,
                BoundaryItem::ExtensionRef {
                    extension_idx: idx,
                    offset: off,
                    len,
                },
            ));
        }
        combined.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(combined.into_iter().map(|(_, item)| item).collect())
    }

    pub fn load_boundary_item<'a>(
        &'a self,
        item: &BoundaryItem<'a>,
    ) -> Result<Cow<'a, FeatureRecord>, TerraBoundError> {
        match item {
            BoundaryItem::Base(metadata) => self.load_feature(metadata),
            BoundaryItem::ExtensionRef {
                extension_idx,
                offset,
                len,
            } => {
                let arc = self.extensions[*extension_idx].load_at(*offset, *len)?;
                Ok(match Arc::try_unwrap(arc) {
                    Ok(owned) => Cow::Owned(owned),
                    Err(shared) => Cow::Owned((*shared).clone()),
                })
            }
        }
    }

    pub fn boundary_geojson(
        &self,
        query: Option<&BoundaryQuery>,
    ) -> Result<Vec<u8>, TerraBoundError> {
        if self.extensions.is_empty() {
            return match &self.primary {
                PrimaryBackend::InMemory(e) => e.boundary_geojson(query),
                PrimaryBackend::Mmap(e) => e.boundary_geojson(query),
            };
        }
        let out_coord = query.map_or(CoordType::Wgs84, BoundaryQuery::effective_output_coord_type);
        let items = self.select_boundary_items(query)?;
        let records: Vec<Cow<'_, FeatureRecord>> = items
            .iter()
            .map(|item| self.load_boundary_item(item))
            .collect::<Result<_, _>>()?;
        let borrowed: Vec<&FeatureRecord> = records.iter().map(Cow::as_ref).collect();
        crate::geojson::feature_collection_bytes_with_coord(&borrowed, out_coord)
    }

    pub fn selected_metadata(
        &self,
        query: Option<&BoundaryQuery>,
    ) -> Result<Vec<&FeatureRecord>, TerraBoundError> {
        self.primary_selected_metadata(query)
    }

    pub fn load_feature<'a>(
        &'a self,
        metadata: &'a FeatureRecord,
    ) -> Result<Cow<'a, FeatureRecord>, TerraBoundError> {
        match &self.primary {
            PrimaryBackend::InMemory(_) => Ok(Cow::Borrowed(metadata)),
            PrimaryBackend::Mmap(e) => {
                e.load_feature(metadata)
                    .map(|arc| match Arc::try_unwrap(arc) {
                        Ok(owned) => Cow::Owned(owned),
                        Err(shared) => Cow::Owned((*shared).clone()),
                    })
            }
        }
    }
}
