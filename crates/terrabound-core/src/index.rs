use crate::geom::{BBox, Point};
use crate::model::{BoundaryQuery, FeatureRecord};
use rstar::{RTree, RTreeObject, AABB};
use std::collections::HashMap;

/// Spatial index element for in-memory R-Tree acceleration
#[derive(Clone, Debug)]
pub struct SpatialIndexItem {
    pub feature_idx: usize,
    pub aabb: AABB<[f64; 2]>,
}

impl RTreeObject for SpatialIndexItem {
    type Envelope = AABB<[f64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        self.aabb
    }
}

/// In-memory spatial and attribute index powered by R*-Tree and HashMaps
pub struct MemorySpatialIndex {
    rtree: RTree<SpatialIndexItem>,
    features: Vec<FeatureRecord>,
    total_bbox: Option<BBox>,
    stable_id_index: HashMap<String, usize>,
    code_index: HashMap<String, Vec<usize>>,
    name_index: HashMap<String, Vec<usize>>,
}

fn emit_name_variants(name: &str, emit: &mut impl FnMut(&str)) {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return;
    }
    emit(trimmed);
    let lower = trimmed.to_lowercase();
    if lower != trimmed {
        emit(&lower);
    }
}

fn emit_chinese_short_name(name: &str, emit: &mut impl FnMut(&str)) {
    for suffix in &[
        "街道办事处",
        "社区居民委员会",
        "社区居委会",
        "居民委员会",
        "村民委员会",
        "街道",
        "居委会",
        "村委会",
        "社区",
    ] {
        if let Some(stem) = name.strip_suffix(suffix) {
            if stem.chars().count() >= 2 {
                emit_name_variants(stem, emit);
            }
            return;
        }
    }
    let chars: Vec<char> = name.chars().collect();
    if chars.len() > 2 {
        let last = chars[chars.len() - 1];
        if matches!(last, '区' | '县' | '市' | '旗' | '镇' | '乡' | '村') {
            let short_name: String = chars[..chars.len() - 1].iter().collect();
            emit_name_variants(&short_name, emit);
        }
    }
}

fn emit_english_short_name(name: &str, emit: &mut impl FnMut(&str)) {
    for suffix in &[
        " Subdistrict",
        " Township",
        " District",
        " County",
        " City",
        " Prefecture",
        " Banner",
        " Town",
    ] {
        if let Some(short) = name.strip_suffix(suffix) {
            emit_name_variants(short, emit);
        }
    }
}

pub(crate) fn for_each_feature_key(
    feat: &FeatureRecord,
    emit_code: &mut impl FnMut(&str),
    emit_name: &mut impl FnMut(&str),
) {
    emit_name_variants(&feat.stable_id, emit_code);
    if feat.adm0.code == "CN"
        && feat.stable_id.is_ascii()
        && feat.stable_id.starts_with("156")
        && feat.stable_id.len() == 9
    {
        emit_name_variants(&feat.stable_id[3..], emit_code);
    }

    if let Some(u) = feat
        .adm5
        .as_ref()
        .or(feat.adm4.as_ref())
        .or(feat.adm3.as_ref())
        .or(feat.adm2.as_ref())
        .or(feat.adm1.as_ref())
    {
        emit_name_variants(&u.code, emit_code);
        if feat.adm0.code == "CN" && u.code.len() == 6 && u.code.chars().all(|c| c.is_ascii_digit())
        {
            emit_name_variants(&format!("156{}", u.code), emit_code);
        }

        emit_name_variants(&u.name.zh, emit_name);
        emit_chinese_short_name(&u.name.zh, emit_name);
        emit_name_variants(&u.name.en, emit_name);
        emit_english_short_name(&u.name.en, emit_name);
        if let Some(local) = &u.name.local {
            emit_name_variants(local, emit_name);
        }
    } else {
        emit_name_variants(&feat.adm0.code, emit_code);
        emit_name_variants(&feat.adm0.name.zh, emit_name);
        emit_name_variants(&feat.adm0.name.en, emit_name);
    }

    if let (Some(a1), Some(a2), Some(a3)) = (&feat.adm1, &feat.adm2, &feat.adm3) {
        emit_name_variants(
            &format!("{}{}{}", a1.name.zh, a2.name.zh, a3.name.zh),
            emit_name,
        );
        emit_name_variants(&format!("{}{}", a2.name.zh, a3.name.zh), emit_name);
        emit_name_variants(&format!("{}{}", a1.name.zh, a3.name.zh), emit_name);
    } else if let (Some(a1), Some(a3)) = (&feat.adm1, &feat.adm3) {
        emit_name_variants(&format!("{}{}", a1.name.zh, a3.name.zh), emit_name);
    }
    if let Some(a4) = &feat.adm4 {
        if let Some(a3) = &feat.adm3 {
            emit_name_variants(&format!("{}{}", a3.name.zh, a4.name.zh), emit_name);
            if let Some(a2) = &feat.adm2 {
                emit_name_variants(
                    &format!("{}{}{}", a2.name.zh, a3.name.zh, a4.name.zh),
                    emit_name,
                );
                if let Some(a1) = &feat.adm1 {
                    emit_name_variants(
                        &format!("{}{}{}{}", a1.name.zh, a2.name.zh, a3.name.zh, a4.name.zh),
                        emit_name,
                    );
                }
            }
        } else if let Some(a2) = &feat.adm2 {
            emit_name_variants(&format!("{}{}", a2.name.zh, a4.name.zh), emit_name);
        }
    }
    if let Some(a5) = &feat.adm5 {
        if let Some(a4) = &feat.adm4 {
            emit_name_variants(&format!("{}{}", a4.name.zh, a5.name.zh), emit_name);
            if let Some(a3) = &feat.adm3 {
                emit_name_variants(
                    &format!("{}{}{}", a3.name.zh, a4.name.zh, a5.name.zh),
                    emit_name,
                );
            }
        } else if let Some(a3) = &feat.adm3 {
            emit_name_variants(&format!("{}{}", a3.name.zh, a5.name.zh), emit_name);
        }
    }
}

pub(crate) fn feature_matches_query_without_name(
    f: &FeatureRecord,
    query: &BoundaryQuery,
    normalized_bbox: Option<&BBox>,
) -> bool {
    let matches = |unit: &crate::model::AdminUnit, text: &str| {
        let text = text.trim();
        unit.code == text || unit.name.zh.contains(text) || unit.name.en.eq_ignore_ascii_case(text)
    };
    query
        .stable_id
        .as_ref()
        .is_none_or(|sid| f.stable_id == sid.trim())
        && query.code.as_ref().is_none_or(|code| {
            let needle = code.trim();
            f.primary_code().eq_ignore_ascii_case(needle)
                || f.stable_id.eq_ignore_ascii_case(needle)
                || (f.adm0.code == "CN"
                    && ((f.primary_code().len() == 6
                        && format!("156{}", f.primary_code()) == needle)
                        || (f.stable_id.starts_with("156")
                            && f.stable_id.len() == 9
                            && &f.stable_id[3..] == needle)))
        })
        && query
            .adm0
            .as_ref()
            .is_none_or(|c| f.adm0.code.eq_ignore_ascii_case(c.trim()))
        && query
            .code_scheme
            .as_ref()
            .is_none_or(|s| f.primary_scheme() == s.trim())
        && query
            .adm1
            .as_ref()
            .is_none_or(|p| f.adm1.as_ref().is_some_and(|u| matches(u, p)))
        && query
            .adm2
            .as_ref()
            .is_none_or(|c| f.adm2.as_ref().is_some_and(|u| matches(u, c)))
        && query
            .adm3
            .as_ref()
            .is_none_or(|d| f.adm3.as_ref().is_some_and(|u| matches(u, d)))
        && query
            .adm4
            .as_ref()
            .is_none_or(|t| f.adm4.as_ref().is_some_and(|u| matches(u, t)))
        && query
            .adm5
            .as_ref()
            .is_none_or(|v| f.adm5.as_ref().is_some_and(|u| matches(u, v)))
        && normalized_bbox
            .as_ref()
            .is_none_or(|b| f.bbox.intersects(b))
        && query.max_level.is_none_or(|lvl| f.resolved_level() <= lvl)
}

pub(crate) fn feature_matches_name(f: &FeatureRecord, name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();
    let mut matched = false;
    for_each_feature_key(f, &mut |_| {}, &mut |key| {
        if key == trimmed || key == lower {
            matched = true;
        }
    });
    matched
}

fn push_unique(map: &mut HashMap<String, Vec<usize>>, key: &str, idx: usize) {
    let list = map.entry(key.to_string()).or_default();
    if !list.contains(&idx) {
        list.push(idx);
    }
}

impl MemorySpatialIndex {
    pub fn new(features: Vec<FeatureRecord>) -> Self {
        let mut items = Vec::with_capacity(features.len());
        let mut total_bbox: Option<BBox> = None;
        let mut stable_id_index = HashMap::with_capacity(features.len());
        let mut code_index = HashMap::with_capacity(features.len() * 2);
        let mut name_index = HashMap::with_capacity(features.len() * 4);

        for (idx, feat) in features.iter().enumerate() {
            let lower = [feat.bbox.min_x, feat.bbox.min_y];
            let upper = [feat.bbox.max_x, feat.bbox.max_y];
            items.push(SpatialIndexItem {
                feature_idx: idx,
                aabb: AABB::from_corners(lower, upper),
            });

            match &mut total_bbox {
                Some(b) => b.expand_by_bbox(&feat.bbox),
                None => total_bbox = Some(feat.bbox),
            }

            stable_id_index.insert(feat.stable_id.clone(), idx);
            for_each_feature_key(
                feat,
                &mut |code| push_unique(&mut code_index, code, idx),
                &mut |name| push_unique(&mut name_index, name, idx),
            );
        }

        let rtree = RTree::bulk_load(items);
        Self {
            rtree,
            features,
            total_bbox,
            stable_id_index,
            code_index,
            name_index,
        }
    }

    #[inline]
    pub fn feature_count(&self) -> usize {
        self.features.len()
    }

    #[inline]
    pub fn bounds(&self) -> Option<BBox> {
        self.total_bbox
    }

    #[inline]
    pub fn get_feature(&self, idx: usize) -> Option<&FeatureRecord> {
        self.features.get(idx)
    }

    /// Look up a single feature by administrative code (O(1))
    pub fn get_by_code(&self, code: &str) -> Option<&FeatureRecord> {
        let indices = self.code_index.get(&code.trim().to_lowercase())?;
        if indices.len() == 1 {
            self.features.get(indices[0])
        } else {
            None
        }
    }

    /// Look up features by administrative name (handles homonyms / duplicate names)
    pub fn get_by_name(&self, name: &str) -> Vec<&FeatureRecord> {
        let trimmed = name.trim();
        let mut indices = Vec::new();
        if let Some(list) = self.name_index.get(trimmed) {
            indices.extend_from_slice(list);
        } else {
            let lower = trimmed.to_lowercase();
            if let Some(list) = self.name_index.get(&lower) {
                indices.extend_from_slice(list);
            }
        }
        indices
            .into_iter()
            .filter_map(|idx| self.features.get(idx))
            .collect()
    }

    /// Query boundaries by stable_id, code, name, hierarchy, viewport bbox, and/or administrative level
    pub fn query_boundary(&self, query: &BoundaryQuery) -> Vec<&FeatureRecord> {
        if query.validate().is_err() {
            return Vec::new();
        }
        let normalized_bbox = match query.normalized_bbox() {
            Ok(bbox) => bbox,
            Err(_) => return Vec::new(),
        };
        let mut candidates: Vec<_> = if let Some(stable_id) = &query.stable_id {
            self.stable_id_index
                .get(stable_id.trim())
                .into_iter()
                .filter_map(|&i| self.features.get(i))
                .collect()
        } else if let Some(code) = &query.code {
            self.code_index
                .get(&code.trim().to_lowercase())
                .into_iter()
                .flatten()
                .map(|&i| &self.features[i])
                .collect()
        } else if let Some(name) = &query.name {
            self.get_by_name(name)
        } else if let Some(bbox) = &normalized_bbox {
            self.query_bbox(bbox)
        } else {
            self.features.iter().collect()
        };
        let named = query.name.as_ref().map(|name| {
            self.get_by_name(name)
                .into_iter()
                .map(|f| f.stable_id.as_str())
                .collect::<std::collections::HashSet<_>>()
        });
        candidates.retain(|f| {
            named
                .as_ref()
                .is_none_or(|ids| ids.contains(f.stable_id.as_str()))
                && feature_matches_query_without_name(f, query, normalized_bbox.as_ref())
        });
        candidates.sort_by(|a, b| a.stable_id.cmp(&b.stable_id));
        candidates
    }

    pub fn query_point(&self, p: Point) -> Vec<&FeatureRecord> {
        let envelope = AABB::from_point([p.x, p.y]);
        self.rtree
            .locate_in_envelope_intersecting(envelope)
            .filter_map(|item| self.features.get(item.feature_idx))
            .collect()
    }

    pub fn query_bbox(&self, bbox: &BBox) -> Vec<&FeatureRecord> {
        let envelope = AABB::from_corners([bbox.min_x, bbox.min_y], [bbox.max_x, bbox.max_y]);
        self.rtree
            .locate_in_envelope_intersecting(envelope)
            .filter_map(|item| self.features.get(item.feature_idx))
            .collect()
    }

    /// Queries multiple bounding boxes (handles antimeridian wrapping without duplicate features)
    pub fn query_bboxes(&self, bboxes: &[BBox]) -> Vec<&FeatureRecord> {
        let mut matched_indices = std::collections::HashSet::new();
        for bbox in bboxes {
            let envelope = AABB::from_corners([bbox.min_x, bbox.min_y], [bbox.max_x, bbox.max_y]);
            for item in self.rtree.locate_in_envelope_intersecting(envelope) {
                matched_indices.insert(item.feature_idx);
            }
        }
        matched_indices
            .into_iter()
            .filter_map(|idx| self.features.get(idx))
            .collect()
    }

    pub fn all_features(&self) -> &[FeatureRecord] {
        &self.features
    }

    pub fn into_features(self) -> Vec<FeatureRecord> {
        self.features
    }
}
