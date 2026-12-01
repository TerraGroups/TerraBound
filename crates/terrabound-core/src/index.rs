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

fn insert_code(code_index: &mut HashMap<String, Vec<usize>>, code: &str, idx: usize) {
    insert_name(code_index, code, idx);
}

fn insert_name(name_index: &mut HashMap<String, Vec<usize>>, name: &str, idx: usize) {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return;
    }
    let list = name_index.entry(trimmed.to_string()).or_default();
    if !list.contains(&idx) {
        list.push(idx);
    }

    let lower = trimmed.to_lowercase();
    if lower != trimmed {
        let list_lower = name_index.entry(lower).or_default();
        if !list_lower.contains(&idx) {
            list_lower.push(idx);
        }
    }
}

fn insert_chinese_short_name(name_index: &mut HashMap<String, Vec<usize>>, name: &str, idx: usize) {
    if let Some(stem) = name
        .strip_suffix("街道办事处")
        .or_else(|| name.strip_suffix("街道"))
    {
        if stem.chars().count() >= 2 {
            insert_name(name_index, stem, idx);
        }
        return;
    }
    let chars: Vec<char> = name.chars().collect();
    if chars.len() > 2 {
        let last = chars[chars.len() - 1];
        if matches!(last, '区' | '县' | '市' | '旗' | '镇' | '乡') {
            let short_name: String = chars[..chars.len() - 1].iter().collect();
            insert_name(name_index, &short_name, idx);
        }
    }
}

fn insert_english_short_name(name_index: &mut HashMap<String, Vec<usize>>, name: &str, idx: usize) {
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
            insert_name(name_index, short, idx);
        }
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

            // Index exact stable_id and administrative codes
            stable_id_index.insert(feat.stable_id.clone(), idx);
            insert_code(&mut code_index, &feat.stable_id, idx);
            if feat.adm0.code == "CN"
                && feat.stable_id.is_ascii()
                && feat.stable_id.starts_with("156")
                && feat.stable_id.len() == 9
            {
                insert_code(&mut code_index, &feat.stable_id[3..], idx);
            }

            if let Some(u) = feat
                .adm4
                .as_ref()
                .or(feat.adm3.as_ref())
                .or(feat.adm2.as_ref())
                .or(feat.adm1.as_ref())
            {
                insert_code(&mut code_index, &u.code, idx);
                if feat.adm0.code == "CN"
                    && u.code.len() == 6
                    && u.code.chars().all(|c| c.is_ascii_digit())
                {
                    insert_code(&mut code_index, &format!("156{}", u.code), idx);
                }

                insert_name(&mut name_index, &u.name.zh, idx);
                insert_chinese_short_name(&mut name_index, &u.name.zh, idx);
                insert_name(&mut name_index, &u.name.en, idx);
                insert_english_short_name(&mut name_index, &u.name.en, idx);
                if let Some(local) = &u.name.local {
                    insert_name(&mut name_index, local, idx);
                }
            } else {
                insert_code(&mut code_index, &feat.adm0.code, idx);
                insert_name(&mut name_index, &feat.adm0.name.zh, idx);
                insert_name(&mut name_index, &feat.adm0.name.en, idx);
            }

            // Index combined hierarchical names for disambiguation
            if let (Some(a1), Some(a2), Some(a3)) = (&feat.adm1, &feat.adm2, &feat.adm3) {
                let full = format!("{}{}{}", a1.name.zh, a2.name.zh, a3.name.zh);
                insert_name(&mut name_index, &full, idx);
                let a23 = format!("{}{}", a2.name.zh, a3.name.zh);
                insert_name(&mut name_index, &a23, idx);
                let a13 = format!("{}{}", a1.name.zh, a3.name.zh);
                insert_name(&mut name_index, &a13, idx);
            } else if let (Some(a1), Some(a3)) = (&feat.adm1, &feat.adm3) {
                let a13 = format!("{}{}", a1.name.zh, a3.name.zh);
                insert_name(&mut name_index, &a13, idx);
            }
            if let Some(a4) = &feat.adm4 {
                if let Some(a3) = &feat.adm3 {
                    insert_name(
                        &mut name_index,
                        &format!("{}{}", a3.name.zh, a4.name.zh),
                        idx,
                    );
                    if let Some(a2) = &feat.adm2 {
                        insert_name(
                            &mut name_index,
                            &format!("{}{}{}", a2.name.zh, a3.name.zh, a4.name.zh),
                            idx,
                        );
                        if let Some(a1) = &feat.adm1 {
                            insert_name(
                                &mut name_index,
                                &format!(
                                    "{}{}{}{}",
                                    a1.name.zh, a2.name.zh, a3.name.zh, a4.name.zh
                                ),
                                idx,
                            );
                        }
                    }
                } else if let Some(a2) = &feat.adm2 {
                    insert_name(
                        &mut name_index,
                        &format!("{}{}", a2.name.zh, a4.name.zh),
                        idx,
                    );
                }
            }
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
        } else if let Some(bbox) = &query.bbox {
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
        let matches = |unit: &crate::model::AdminUnit, text: &str| {
            let text = text.trim();
            unit.code == text
                || unit.name.zh.contains(text)
                || unit.name.en.eq_ignore_ascii_case(text)
        };
        candidates.retain(|f| {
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
                && named
                    .as_ref()
                    .is_none_or(|ids| ids.contains(f.stable_id.as_str()))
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
                && query.bbox.as_ref().is_none_or(|b| f.bbox.intersects(b))
                && query.max_level.is_none_or(|lvl| f.resolved_level() <= lvl)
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
