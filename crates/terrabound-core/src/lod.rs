use crate::{
    BBox, FeatureRecord, MultiPolygon, Point, Polygon, Ring, TerraBoundEngine, TerraBoundError,
};
use geo::{Area, BooleanOps, SimplifyVwPreserve};
use rstar::{RTree, RTreeObject, AABB};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Pre-simplified Level of Detail tier for progressive map boundary loading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LodLevel {
    /// Global / continental overview (country outlines, ~0.05° tolerance)
    L0 = 0,
    /// National / provincial view (country + province/city, ~0.01° tolerance)
    L1 = 1,
    /// City / district view (all levels, ~0.001° tolerance)
    L2 = 2,
    /// Local full-precision view (all levels, original coordinates)
    L3 = 3,
}

impl LodLevel {
    pub const ALL: [Self; 4] = [Self::L0, Self::L1, Self::L2, Self::L3];

    pub fn from_u8(value: u8) -> Result<Self, TerraBoundError> {
        match value {
            0 => Ok(Self::L0),
            1 => Ok(Self::L1),
            2 => Ok(Self::L2),
            3 => Ok(Self::L3),
            _ => Err(TerraBoundError::InvalidOption(format!(
                "Invalid LOD level {value}: expected 0, 1, 2, or 3"
            ))),
        }
    }

    /// Maps a standard Web Mercator zoom level (`0.0..=24.0`) to an LOD tier.
    pub fn from_zoom(zoom: f64) -> Result<Self, TerraBoundError> {
        if !zoom.is_finite() || !(0.0..=24.0).contains(&zoom) {
            return Err(TerraBoundError::InvalidOption(format!(
                "Invalid zoom {zoom}: expected finite value in 0.0..=24.0"
            )));
        }
        Ok(if zoom < 4.0 {
            Self::L0
        } else if zoom < 8.0 {
            Self::L1
        } else if zoom < 12.0 {
            Self::L2
        } else {
            Self::L3
        })
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::L0 => "l0",
            Self::L1 => "l1",
            Self::L2 => "l2",
            Self::L3 => "l3",
        }
    }

    pub fn file_name(self) -> &'static str {
        match self {
            Self::L0 => "boundaries_l0.fgb",
            Self::L1 => "boundaries_l1.fgb",
            Self::L2 => "boundaries_l2.fgb",
            Self::L3 => "boundaries.fgb",
        }
    }

    pub fn default_tolerance(self) -> f64 {
        match self {
            Self::L0 => 0.05,
            Self::L1 => 0.01,
            Self::L2 => 0.001,
            Self::L3 => 0.0,
        }
    }

    pub fn default_max_level(self) -> Option<u8> {
        match self {
            Self::L0 => Some(0),
            Self::L1 => Some(1),
            Self::L2 | Self::L3 => None,
        }
    }

    pub fn default_simplify_options(self) -> SimplifyOptions {
        SimplifyOptions {
            tolerance: self.default_tolerance(),
            max_level: self.default_max_level(),
        }
    }
}

/// Options for shared-boundary-preserving dataset simplification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimplifyOptions {
    /// Linear scale tolerance in degrees (0.0 disables simplification).
    pub tolerance: f64,
    /// Optional maximum administrative level to retain (`0` = country, `1` = province/city, `2` = district).
    pub max_level: Option<u8>,
}

impl SimplifyOptions {
    pub fn validate(&self) -> Result<(), TerraBoundError> {
        if !self.tolerance.is_finite() || self.tolerance < 0.0 {
            return Err(TerraBoundError::InvalidOption(format!(
                "Invalid simplify tolerance {}: expected finite non-negative number",
                self.tolerance
            )));
        }
        if let Some(level) = self.max_level {
            if level > 5 {
                return Err(TerraBoundError::InvalidOption(format!(
                    "Invalid max_level {level}: expected 0..=5"
                )));
            }
        }
        Ok(())
    }
}

type VertexKey = (u64, u64);

#[inline]
fn point_key(p: Point) -> VertexKey {
    let x = if p.x == 0.0 { 0.0 } else { p.x };
    let y = if p.y == 0.0 { 0.0 } else { p.y };
    (x.to_bits(), y.to_bits())
}

fn ring_unique_points(ring: &Ring) -> &[Point] {
    if ring.points.len() >= 2 && ring.points.first() == ring.points.last() {
        &ring.points[..ring.points.len() - 1]
    } else {
        &ring.points
    }
}

#[derive(Clone, Copy)]
enum VertexAdj {
    One(VertexKey),
    Two(VertexKey, VertexKey),
    Junction,
}

impl VertexAdj {
    #[inline]
    fn add(&mut self, neighbor: VertexKey) {
        match *self {
            Self::One(a) if a != neighbor => *self = Self::Two(a, neighbor),
            Self::Two(a, b) if a != neighbor && b != neighbor => *self = Self::Junction,
            _ => {}
        }
    }

    #[inline]
    fn is_junction(self) -> bool {
        !matches!(self, Self::Two(_, _))
    }
}

fn build_junction_set(features: &[FeatureRecord]) -> HashSet<VertexKey> {
    let est_vertices: usize = features
        .iter()
        .map(|f| {
            f.geometry
                .polygons
                .iter()
                .map(|p| {
                    p.exterior.points.len()
                        + p.interiors.iter().map(|h| h.points.len()).sum::<usize>()
                })
                .sum::<usize>()
        })
        .sum();
    let mut adj: HashMap<VertexKey, VertexAdj> = HashMap::with_capacity(est_vertices / 2);
    let mut insert_edge = |a: VertexKey, b: VertexKey| {
        adj.entry(a)
            .and_modify(|e| e.add(b))
            .or_insert(VertexAdj::One(b));
    };

    for feat in features {
        for poly in &feat.geometry.polygons {
            for ring in std::iter::once(&poly.exterior).chain(poly.interiors.iter()) {
                let pts = ring_unique_points(ring);
                let n = pts.len();
                if n < 3 {
                    continue;
                }
                let first_key = point_key(pts[0]);
                let mut a = first_key;
                for i in 0..n {
                    let b = if i + 1 == n {
                        first_key
                    } else {
                        point_key(pts[i + 1])
                    };
                    if a != b {
                        insert_edge(a, b);
                        insert_edge(b, a);
                    }
                    a = b;
                }
            }
        }
    }
    adj.into_iter()
        .filter_map(|(k, state)| if state.is_junction() { Some(k) } else { None })
        .collect()
}

fn simplify_arc_points_ext(
    pts: &[Point],
    tolerance: f64,
    closed_loop: bool,
    allow_collapse: bool,
) -> Vec<Point> {
    let min_pts = if closed_loop { 4 } else { 2 };
    if pts.len() <= min_pts || tolerance <= 0.0 {
        return pts.to_vec();
    }
    let line: geo_types::LineString<f64> = pts.iter().map(|p| (p.x, p.y)).collect();
    let epsilon_area = tolerance * tolerance;
    let simplified = line.simplify_vw_preserve(epsilon_area);
    let mut out: Vec<Point> = simplified
        .0
        .into_iter()
        .map(|c| Point::new(c.x, c.y))
        .collect();
    if out.len() < min_pts {
        return if closed_loop && allow_collapse {
            Vec::new()
        } else {
            pts.to_vec()
        };
    }
    // Preserve exact endpoints so adjacent arcs stitch bit-identically.
    if let (Some(first), Some(last)) = (pts.first().copied(), pts.last().copied()) {
        out[0] = first;
        if let Some(end) = out.last_mut() {
            *end = last;
        }
    }
    out
}

#[inline]
fn is_arc_reversed(arc: &[Point]) -> bool {
    let n = arc.len();
    for i in 0..n / 2 {
        let fk = point_key(arc[i]);
        let rk = point_key(arc[n - 1 - i]);
        if rk != fk {
            return rk < fk;
        }
    }
    false
}

enum RingRecipe {
    KeepOriginal,
    Isolated { arc_id: u32, reversed: bool },
    Segmented(Vec<(u32, bool)>),
}

impl RingRecipe {
    fn is_shared(&self, arc_shared: &[bool]) -> bool {
        match self {
            Self::KeepOriginal => false,
            Self::Isolated { arc_id, .. } => arc_shared[*arc_id as usize],
            Self::Segmented(segs) => segs.iter().any(|&(id, _)| arc_shared[id as usize]),
        }
    }
}

struct PolyRecipe {
    exterior: RingRecipe,
    interiors: Vec<RingRecipe>,
}

fn register_arc(
    arc: &[Point],
    closed_loop: bool,
    arc_map: &mut HashMap<(bool, Vec<VertexKey>), u32>,
    arc_tasks: &mut Vec<(Vec<Point>, bool)>,
    arc_shared: &mut Vec<bool>,
) -> (u32, bool) {
    let reversed = is_arc_reversed(arc);
    let canonical_key: Vec<VertexKey> = if reversed {
        arc.iter().rev().copied().map(point_key).collect()
    } else {
        arc.iter().copied().map(point_key).collect()
    };
    let map_key = (closed_loop, canonical_key);
    if let Some(&id) = arc_map.get(&map_key) {
        arc_shared[id as usize] = true;
        return (id, reversed);
    }
    let id = arc_tasks.len() as u32;
    let ordered_pts: Vec<Point> = if reversed {
        arc.iter().rev().copied().collect()
    } else {
        arc.to_vec()
    };
    arc_tasks.push((ordered_pts, closed_loop));
    arc_shared.push(false);
    arc_map.insert(map_key, id);
    (id, reversed)
}

fn build_ring_recipe(
    ring: &Ring,
    junctions: &HashSet<VertexKey>,
    arc_map: &mut HashMap<(bool, Vec<VertexKey>), u32>,
    arc_tasks: &mut Vec<(Vec<Point>, bool)>,
    arc_shared: &mut Vec<bool>,
    junction_buf: &mut Vec<usize>,
    arc_buf: &mut Vec<Point>,
) -> RingRecipe {
    let pts = ring_unique_points(ring);
    let n = pts.len();
    if n < 3 {
        return RingRecipe::KeepOriginal;
    }

    junction_buf.clear();
    for (i, &pt) in pts.iter().enumerate() {
        if junctions.contains(&point_key(pt)) {
            junction_buf.push(i);
        }
    }

    if junction_buf.is_empty() {
        let min_idx = (0..n).min_by_key(|&i| point_key(pts[i])).unwrap_or(0);
        arc_buf.clear();
        arc_buf.reserve(n + 1);
        arc_buf.extend_from_slice(&pts[min_idx..]);
        arc_buf.extend_from_slice(&pts[..min_idx]);
        arc_buf.push(pts[min_idx]);
        let (arc_id, reversed) = register_arc(arc_buf, true, arc_map, arc_tasks, arc_shared);
        RingRecipe::Isolated { arc_id, reversed }
    } else {
        let mut segs = Vec::with_capacity(junction_buf.len());
        for w in 0..junction_buf.len() {
            let start = junction_buf[w];
            let end = junction_buf[(w + 1) % junction_buf.len()];
            arc_buf.clear();
            let mut idx = start;
            loop {
                arc_buf.push(pts[idx]);
                if idx == end && arc_buf.len() > 1 {
                    break;
                }
                idx = (idx + 1) % n;
            }
            segs.push(register_arc(arc_buf, false, arc_map, arc_tasks, arc_shared));
        }
        RingRecipe::Segmented(segs)
    }
}

fn materialize_ring(orig_ring: &Ring, recipe: &RingRecipe, simplified_arcs: &[Vec<Point>]) -> Ring {
    match recipe {
        RingRecipe::KeepOriginal => orig_ring.clone(),
        RingRecipe::Isolated { arc_id, reversed } => {
            let pts = &simplified_arcs[*arc_id as usize];
            if *reversed {
                Ring::new(pts.iter().rev().copied().collect())
            } else {
                Ring::new(pts.clone())
            }
        }
        RingRecipe::Segmented(segs) => {
            let cap: usize = segs
                .iter()
                .map(|(id, _)| simplified_arcs[*id as usize].len())
                .sum();
            let mut out_pts = Vec::with_capacity(cap);
            for (w, &(arc_id, reversed)) in segs.iter().enumerate() {
                let pts = &simplified_arcs[arc_id as usize];
                if reversed {
                    let mut it = pts.iter().rev().copied();
                    if w > 0 {
                        let _ = it.next();
                    }
                    out_pts.extend(it);
                } else if w == 0 {
                    out_pts.extend_from_slice(pts);
                } else {
                    out_pts.extend_from_slice(&pts[1..]);
                }
            }
            if out_pts.first() != out_pts.last() {
                if let Some(&first) = out_pts.first() {
                    out_pts.push(first);
                }
            }
            Ring::new(out_pts)
        }
    }
}

fn ring_signed_area(pts: &[Point]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let j = (i + 1) % pts.len();
        sum += pts[i].x * pts[j].y - pts[j].x * pts[i].y;
    }
    sum * 0.5
}

fn orient_ring_points(ring: &Ring, ccw: bool) -> Vec<Point> {
    let mut pts = ring_unique_points(ring).to_vec();
    if pts.len() < 3 {
        return pts;
    }
    let area = ring_signed_area(&pts);
    if (ccw && area < 0.0) || (!ccw && area > 0.0) {
        pts.reverse();
    }
    pts
}

fn dissolve_via_half_edge(records: &[&FeatureRecord]) -> Option<MultiPolygon> {
    let mut edge_counts: HashMap<(VertexKey, VertexKey), (Point, Point, usize)> = HashMap::new();

    for record in records {
        for poly in &record.geometry.polygons {
            for (ring, ccw) in std::iter::once((&poly.exterior, true))
                .chain(poly.interiors.iter().map(|h| (h, false)))
            {
                let pts = orient_ring_points(ring, ccw);
                let n = pts.len();
                if n < 3 {
                    continue;
                }
                for i in 0..n {
                    let p1 = pts[i];
                    let p2 = pts[(i + 1) % n];
                    let k1 = point_key(p1);
                    let k2 = point_key(p2);
                    if k1 == k2 {
                        continue;
                    }
                    if let Some((_, _, rev_cnt)) = edge_counts.get_mut(&(k2, k1)) {
                        if *rev_cnt > 1 {
                            *rev_cnt -= 1;
                        } else {
                            edge_counts.remove(&(k2, k1));
                        }
                    } else {
                        let entry = edge_counts.entry((k1, k2)).or_insert((p1, p2, 0));
                        entry.2 += 1;
                    }
                }
            }
        }
    }

    if edge_counts.is_empty() {
        return None;
    }

    // Build adjacency list of remaining directed boundary edges.
    let mut adj: HashMap<VertexKey, Vec<(VertexKey, Point, Point)>> = HashMap::new();
    for ((k1, k2), (p1, p2, count)) in edge_counts {
        for _ in 0..count {
            adj.entry(k1).or_default().push((k2, p1, p2));
        }
    }

    // Trace closed loops deterministically.
    let mut keys: Vec<VertexKey> = adj.keys().copied().collect();
    keys.sort_unstable();

    let mut exteriors: Vec<(f64, Ring)> = Vec::new();
    let mut holes: Vec<Ring> = Vec::new();

    for start_key in keys {
        while let Some(next_list) = adj.get_mut(&start_key) {
            let Some((mut curr_key, start_pt, mut next_pt)) = next_list.pop() else {
                break;
            };
            if next_list.is_empty() {
                adj.remove(&start_key);
            }

            let mut prev_pt = start_pt;
            let mut ring_pts = vec![start_pt, next_pt];
            while curr_key != start_key {
                let list = adj.get_mut(&curr_key)?;
                if list.is_empty() {
                    return None;
                }
                let chosen_idx = if list.len() == 1 {
                    0
                } else {
                    // At a pinch vertex (degree >= 2), turn sharpest left (clockwise sweep from backward vector)
                    // so touching exterior components separate into clean simple polygons instead of a figure-8.
                    let back_angle = (prev_pt.y - next_pt.y).atan2(prev_pt.x - next_pt.x);
                    (0..list.len())
                        .min_by(|&i, &j| {
                            let angle_i = (list[i].2.y - next_pt.y).atan2(list[i].2.x - next_pt.x);
                            let angle_j = (list[j].2.y - next_pt.y).atan2(list[j].2.x - next_pt.x);
                            let cw_i = (back_angle - angle_i).rem_euclid(std::f64::consts::TAU);
                            let cw_j = (back_angle - angle_j).rem_euclid(std::f64::consts::TAU);
                            cw_i.total_cmp(&cw_j)
                        })
                        .unwrap_or(0)
                };
                let (nk, _, np) = list.swap_remove(chosen_idx);
                if list.is_empty() {
                    adj.remove(&curr_key);
                }
                prev_pt = next_pt;
                curr_key = nk;
                next_pt = np;
                ring_pts.push(next_pt);
                if ring_pts.len() > 2_000_000 {
                    return None;
                }
            }

            if ring_pts.len() < 4 || ring_pts.first() != ring_pts.last() {
                return None;
            }
            let area = ring_signed_area(&ring_pts[..ring_pts.len() - 1]);
            if area > 0.0 {
                exteriors.push((area, Ring::new(ring_pts)));
            } else if area < 0.0 {
                holes.push(Ring::new(ring_pts));
            }
        }
    }

    if exteriors.is_empty() || !adj.is_empty() {
        return None;
    }

    // Sort exteriors smallest-first so holes are assigned to the tightest enclosing exterior (supports enclaves).
    exteriors.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut polygons: Vec<Polygon> = exteriors
        .into_iter()
        .map(|(_, ext)| Polygon::new(ext, Vec::new()))
        .collect();
    let ext_bboxes: Vec<BBox> = polygons.iter().map(|p| p.exterior.bbox()).collect();

    for hole in holes {
        let Some(&probe) = hole.points.first() else {
            continue;
        };
        let parent_idx = (0..polygons.len()).find(|&i| {
            ext_bboxes[i].contains_point(probe) && polygons[i].exterior.contains_point(probe)
        })?;
        polygons[parent_idx].interiors.push(hole);
    }

    let mp = MultiPolygon::new(polygons);
    if mp.validate().is_ok() {
        Some(mp)
    } else {
        None
    }
}

fn geo_to_multi_polygon(mp: &geo_types::MultiPolygon<f64>) -> MultiPolygon {
    let to_ring = |ls: &geo_types::LineString<f64>| {
        let mut pts: Vec<Point> = ls.0.iter().map(|c| Point::new(c.x, c.y)).collect();
        if pts.first() != pts.last() {
            if let Some(&first) = pts.first() {
                pts.push(first);
            }
        }
        Ring::new(pts)
    };
    MultiPolygon::new(
        mp.0.iter()
            .map(|p| {
                Polygon::new(
                    to_ring(p.exterior()),
                    p.interiors().iter().map(to_ring).collect(),
                )
            })
            .collect(),
    )
}

struct DissolveBoxItem {
    index: usize,
    envelope: AABB<[f64; 2]>,
}

impl RTreeObject for DissolveBoxItem {
    type Envelope = AABB<[f64; 2]>;
    fn envelope(&self) -> Self::Envelope {
        self.envelope
    }
}

#[inline]
fn morton_2d(x: u32, y: u32) -> u64 {
    fn spread(mut v: u64) -> u64 {
        v &= 0x0000_ffff;
        v = (v | (v << 16)) & 0x0000_ffff_0000_ffff;
        v = (v | (v << 8)) & 0x00ff_00ff_00ff_00ff;
        v = (v | (v << 4)) & 0x0f0f_0f0f_0f0f_0f0f;
        v = (v | (v << 2)) & 0x3333_3333_3333_3333;
        (v | (v << 1)) & 0x5555_5555_5555_5555
    }
    spread(x as u64) | (spread(y as u64) << 1)
}

fn dissolve_via_boolean_ops(records: &[&FeatureRecord]) -> Result<MultiPolygon, TerraBoundError> {
    // Decompose into individual polygons so disjoint islands never enter BooleanOps::union.
    let mut polys: Vec<(BBox, Option<geo_types::Polygon<f64>>)> = Vec::new();
    for r in records {
        for p in &r.geometry.polygons {
            polys.push((p.bbox(), Some(p.as_geo())));
        }
    }
    if polys.is_empty() {
        return Err(TerraBoundError::EmptyDataset);
    }

    // Group polygons by BBox-overlap connected components (using RTree when n > 32).
    let n = polys.len();
    let rtree = (n > 32).then(|| {
        RTree::bulk_load(
            polys
                .iter()
                .enumerate()
                .map(|(index, (b, _))| DissolveBoxItem {
                    index,
                    envelope: AABB::from_corners([b.min_x, b.min_y], [b.max_x, b.max_y]),
                })
                .collect(),
        )
    });
    let mut visited = vec![false; n];
    let mut merged_polys: Vec<geo_types::Polygon<f64>> = Vec::new();

    for start in 0..n {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut stack = vec![start];
        let mut component: Vec<(BBox, usize, geo_types::Polygon<f64>)> = Vec::new();
        let mut comp_bbox = polys[start].0;
        while let Some(idx) = stack.pop() {
            let b = polys[idx].0;
            comp_bbox.expand_by_bbox(&b);
            component.push((b, idx, polys[idx].1.take().unwrap()));
            if let Some(tree) = &rtree {
                let env = AABB::from_corners([b.min_x, b.min_y], [b.max_x, b.max_y]);
                for cand in tree.locate_in_envelope_intersecting(env) {
                    if !visited[cand.index] {
                        visited[cand.index] = true;
                        stack.push(cand.index);
                    }
                }
            } else {
                for j in 0..n {
                    if !visited[j] && b.intersects(&polys[j].0) {
                        visited[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        if component.len() == 1 {
            merged_polys.push(component.pop().unwrap().2);
        } else {
            // Spatially order polygons along a 2D Morton Z-order curve so adjacent administrative units
            // fuse early and annihilate shared internal borders instead of accumulating Swiss-cheese rings.
            let span_x = (comp_bbox.max_x - comp_bbox.min_x).max(1e-9);
            let span_y = (comp_bbox.max_y - comp_bbox.min_y).max(1e-9);
            component.sort_by_key(|(b, orig_idx, _)| {
                let cx = ((0.5 * (b.min_x + b.max_x) - comp_bbox.min_x) / span_x * 65535.0)
                    .clamp(0.0, 65535.0) as u32;
                let cy = ((0.5 * (b.min_y + b.max_y) - comp_bbox.min_y) / span_y * 65535.0)
                    .clamp(0.0, 65535.0) as u32;
                (morton_2d(cx, cy), *orig_idx)
            });

            let mut current: Vec<geo_types::MultiPolygon<f64>> = component
                .into_iter()
                .map(|(_, _, p)| geo_types::MultiPolygon::new(vec![p]))
                .collect();
            while current.len() > 1 {
                if current.len() >= 16 {
                    let mut pairs: Vec<(
                        geo_types::MultiPolygon<f64>,
                        Option<geo_types::MultiPolygon<f64>>,
                    )> = Vec::with_capacity(current.len().div_ceil(2));
                    let mut iter = current.into_iter();
                    while let Some(a) = iter.next() {
                        pairs.push((a, iter.next()));
                    }
                    let sub_workers = crate::engine::configured_workers(Some(8)).min(pairs.len());
                    let next_idx = AtomicUsize::new(0);
                    let out_slots: Vec<Mutex<Option<geo_types::MultiPolygon<f64>>>> =
                        (0..pairs.len()).map(|_| Mutex::new(None)).collect();
                    type PolyPair = (
                        geo_types::MultiPolygon<f64>,
                        Option<geo_types::MultiPolygon<f64>>,
                    );
                    let pair_slots: Vec<Mutex<Option<PolyPair>>> =
                        pairs.into_iter().map(|p| Mutex::new(Some(p))).collect();
                    std::thread::scope(|scope| {
                        for _ in 0..sub_workers {
                            scope.spawn(|| loop {
                                let k = next_idx.fetch_add(1, Ordering::Relaxed);
                                if k >= pair_slots.len() {
                                    break;
                                }
                                let (a, b_opt) = pair_slots[k].lock().unwrap().take().unwrap();
                                let merged = match b_opt {
                                    Some(b) => a.union(&b),
                                    None => a,
                                };
                                *out_slots[k].lock().unwrap() = Some(merged);
                            });
                        }
                    });
                    current = out_slots
                        .into_iter()
                        .map(|m| m.into_inner().unwrap().unwrap())
                        .collect();
                } else {
                    let mut next = Vec::with_capacity(current.len().div_ceil(2));
                    let mut iter = current.into_iter();
                    while let Some(a) = iter.next() {
                        if let Some(b) = iter.next() {
                            next.push(a.union(&b));
                        } else {
                            next.push(a);
                        }
                    }
                    current = next;
                }
            }
            merged_polys.extend(current.pop().unwrap().0);
        }
    }

    let dissolved = geo_to_multi_polygon(&geo_types::MultiPolygon::new(merged_polys));
    dissolved.validate()?;
    Ok(dissolved)
}

fn dissolve_records(records: &[&FeatureRecord]) -> Result<MultiPolygon, TerraBoundError> {
    if records.len() == 1 {
        return Ok(records[0].geometry.clone());
    }
    if let Some(mp) = dissolve_via_half_edge(records) {
        return Ok(mp);
    }
    dissolve_via_boolean_ops(records)
}

fn build_dissolved_record(
    idx: usize,
    group: &[&FeatureRecord],
    max_level: u8,
) -> Result<FeatureRecord, TerraBoundError> {
    let first = group[0];
    let geom = dissolve_records(group)?;
    let (stable_id, source_id, adm1, adm2, adm3, adm4, adm5) = match max_level {
        0 => (
            format!("lod0:{}", first.adm0.code),
            first.adm0.stable_id.clone(),
            None,
            None,
            None,
            None,
            None,
        ),
        1 => {
            if let Some(a1) = &first.adm1 {
                (
                    format!("lod1:{}:{}", first.adm0.code, a1.stable_id),
                    a1.stable_id.clone(),
                    Some(a1.clone()),
                    None,
                    None,
                    None,
                    None,
                )
            } else if let Some(a2) = &first.adm2 {
                (
                    format!("lod1:{}:{}", first.adm0.code, a2.stable_id),
                    a2.stable_id.clone(),
                    None,
                    Some(a2.clone()),
                    None,
                    None,
                    None,
                )
            } else {
                (
                    format!("lod1:{}", first.adm0.code),
                    first.adm0.stable_id.clone(),
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            }
        }
        2 => (
            format!(
                "lod2:{}:{}",
                first.adm0.code,
                first
                    .adm2
                    .as_ref()
                    .or(first.adm1.as_ref())
                    .unwrap_or(&first.adm0)
                    .stable_id
            ),
            first
                .adm2
                .as_ref()
                .or(first.adm1.as_ref())
                .unwrap_or(&first.adm0)
                .stable_id
                .clone(),
            first.adm1.clone(),
            first.adm2.clone(),
            None,
            None,
            None,
        ),
        3 => (
            format!(
                "lod3:{}:{}",
                first.adm0.code,
                first
                    .adm3
                    .as_ref()
                    .or(first.adm2.as_ref())
                    .or(first.adm1.as_ref())
                    .unwrap_or(&first.adm0)
                    .stable_id
            ),
            first
                .adm3
                .as_ref()
                .or(first.adm2.as_ref())
                .or(first.adm1.as_ref())
                .unwrap_or(&first.adm0)
                .stable_id
                .clone(),
            first.adm1.clone(),
            first.adm2.clone(),
            first.adm3.clone(),
            None,
            None,
        ),
        4 => (
            format!(
                "lod4:{}:{}",
                first.adm0.code,
                first
                    .adm4
                    .as_ref()
                    .or(first.adm3.as_ref())
                    .or(first.adm2.as_ref())
                    .or(first.adm1.as_ref())
                    .unwrap_or(&first.adm0)
                    .stable_id
            ),
            first
                .adm4
                .as_ref()
                .or(first.adm3.as_ref())
                .or(first.adm2.as_ref())
                .or(first.adm1.as_ref())
                .unwrap_or(&first.adm0)
                .stable_id
                .clone(),
            first.adm1.clone(),
            first.adm2.clone(),
            first.adm3.clone(),
            first.adm4.clone(),
            None,
        ),
        _ => (
            first.stable_id.clone(),
            first.source_id.clone(),
            first.adm1.clone(),
            first.adm2.clone(),
            first.adm3.clone(),
            first.adm4.clone(),
            first.adm5.clone(),
        ),
    };
    Ok(FeatureRecord {
        id: idx as u64 + 1,
        stable_id,
        source_id,
        adm0: first.adm0.clone(),
        adm1,
        adm2,
        adm3,
        adm4,
        adm5,
        bbox: geom.bbox(),
        centroid: geom.centroid(),
        geometry: geom,
    })
}

fn parallel_work_queue<T, R, E, F>(items: &[T], order: Option<&[usize]>, f: F) -> Result<Vec<R>, E>
where
    T: Sync,
    R: Send,
    E: Send,
    F: Fn(usize, &T) -> Result<R, E> + Sync,
{
    let n = items.len();
    let workers = crate::engine::configured_workers(None).min(n);
    if workers <= 1 || n < 4 {
        let mut out = Vec::with_capacity(n);
        for (i, item) in items.iter().enumerate() {
            out.push(f(i, item)?);
        }
        return Ok(out);
    }

    let next_task = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<Result<R, E>>>> = (0..n).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let slot = next_task.fetch_add(1, Ordering::Relaxed);
                if slot >= n {
                    break;
                }
                let idx = order.map_or(slot, |ord| ord[slot]);
                let res = f(idx, &items[idx]);
                *results[idx].lock().unwrap() = Some(res);
            });
        }
    });

    let mut out = Vec::with_capacity(n);
    for slot in results {
        out.push(
            slot.into_inner()
                .unwrap()
                .expect("missing parallel result")?,
        );
    }
    Ok(out)
}

fn dissolve_to_level(
    features: &[FeatureRecord],
    max_level: u8,
) -> Result<Vec<FeatureRecord>, TerraBoundError> {
    let mut groups: BTreeMap<String, Vec<&FeatureRecord>> = BTreeMap::new();
    for feat in features {
        let key = match max_level {
            0 => feat.adm0.code.clone(),
            1 => {
                if let Some(a1) = &feat.adm1 {
                    format!("{}:a1:{}", feat.adm0.code, a1.stable_id)
                } else if let Some(a2) = &feat.adm2 {
                    format!("{}:a2:{}", feat.adm0.code, a2.stable_id)
                } else {
                    format!("{}:a0:{}", feat.adm0.code, feat.adm0.stable_id)
                }
            }
            2 => {
                if let Some(a2) = &feat.adm2 {
                    format!("{}:a2:{}", feat.adm0.code, a2.stable_id)
                } else if let Some(a1) = &feat.adm1 {
                    format!("{}:a1:{}", feat.adm0.code, a1.stable_id)
                } else {
                    format!("{}:a0:{}", feat.adm0.code, feat.adm0.stable_id)
                }
            }
            3 => {
                if let Some(a3) = &feat.adm3 {
                    format!("{}:a3:{}", feat.adm0.code, a3.stable_id)
                } else if let Some(a2) = &feat.adm2 {
                    format!("{}:a2:{}", feat.adm0.code, a2.stable_id)
                } else if let Some(a1) = &feat.adm1 {
                    format!("{}:a1:{}", feat.adm0.code, a1.stable_id)
                } else {
                    format!("{}:a0:{}", feat.adm0.code, feat.adm0.stable_id)
                }
            }
            4 => {
                if let Some(a4) = &feat.adm4 {
                    format!("{}:a4:{}", feat.adm0.code, a4.stable_id)
                } else if let Some(a3) = &feat.adm3 {
                    format!("{}:a3:{}", feat.adm0.code, a3.stable_id)
                } else if let Some(a2) = &feat.adm2 {
                    format!("{}:a2:{}", feat.adm0.code, a2.stable_id)
                } else if let Some(a1) = &feat.adm1 {
                    format!("{}:a1:{}", feat.adm0.code, a1.stable_id)
                } else {
                    format!("{}:a0:{}", feat.adm0.code, feat.adm0.stable_id)
                }
            }
            _ => feat.stable_id.clone(),
        };
        groups.entry(key).or_default().push(feat);
    }

    let group_vec: Vec<Vec<&FeatureRecord>> = groups.into_values().collect();
    // Schedule heaviest groups first (LPT) so large archipelagic countries never become tail stragglers,
    // while writing back into `idx` to preserve deterministic BTreeMap output order and `id = idx + 1`.
    let mut task_order: Vec<usize> = (0..group_vec.len()).collect();
    let weights: Vec<usize> = group_vec
        .iter()
        .map(|g| {
            g.iter()
                .map(|r| {
                    r.geometry
                        .polygons
                        .iter()
                        .map(|p| p.exterior.points.len() + p.interiors.len() * 8)
                        .sum::<usize>()
                })
                .sum()
        })
        .collect();
    task_order.sort_by(|&a, &b| weights[b].cmp(&weights[a]).then_with(|| a.cmp(&b)));

    parallel_work_queue(&group_vec, Some(&task_order), |idx, group| {
        build_dissolved_record(idx, group, max_level)
    })
}

fn simplify_closed_ring_direct(ring: &Ring, tolerance: f64) -> Ring {
    let pts = ring_unique_points(ring);
    let n = pts.len();
    if n < 3 {
        return ring.clone();
    }
    let min_idx = (0..n).min_by_key(|&i| point_key(pts[i])).unwrap_or(0);
    let mut rotated = Vec::with_capacity(n + 1);
    rotated.extend_from_slice(&pts[min_idx..]);
    rotated.extend_from_slice(&pts[..min_idx]);
    rotated.push(pts[min_idx]);
    Ring::new(simplify_arc_points_ext(&rotated, tolerance, true, false))
}

fn filter_valid_unshared_holes(
    ext: &Ring,
    shared_holes: Vec<Ring>,
    unshared_holes: Vec<Ring>,
) -> Option<(Polygon, geo_types::Polygon<f64>)> {
    use geo::{coordinate_position::CoordPos, dimensions::Dimensions, PreparedGeometry, Relate};

    let base = Polygon::new(ext.clone(), shared_holes.clone());
    let base_gp = base.validate_single_to_geo().ok()?;
    let outer_only = geo_types::Polygon::new(base_gp.exterior().clone(), vec![]);
    let ext_bbox = ext.bbox();
    let prepared_outer = PreparedGeometry::from(&outer_only);

    let mut kept_rings: Vec<Ring> = Vec::with_capacity(shared_holes.len() + unshared_holes.len());
    let mut kept_geos: Vec<(BBox, geo_types::Polygon<f64>)> =
        Vec::with_capacity(shared_holes.len() + unshared_holes.len());

    for sh in shared_holes {
        let hb = sh.bbox();
        let h_gp = geo_types::Polygon::new(sh.points.iter().map(|p| (p.x, p.y)).collect(), vec![]);
        kept_rings.push(sh);
        kept_geos.push((hb, h_gp));
    }

    for uh in unshared_holes {
        let hb = uh.bbox();
        if hb.min_x <= ext_bbox.min_x
            || hb.max_x >= ext_bbox.max_x
            || hb.min_y <= ext_bbox.min_y
            || hb.max_y >= ext_bbox.max_y
        {
            continue;
        }
        let Ok(uh_gp) = Polygon::new(uh.clone(), vec![]).validate_single_to_geo() else {
            continue;
        };
        let prep_uh = PreparedGeometry::from(&uh_gp);
        let im_out = prepared_outer.relate(&prep_uh);
        if !im_out.is_contains()
            || im_out.get(CoordPos::OnBoundary, CoordPos::OnBoundary) == Dimensions::OneDimensional
        {
            continue;
        }
        let mut collides = false;
        for (other_b, other_gp) in &kept_geos {
            if hb.intersects(other_b) {
                let prep_other = PreparedGeometry::from(other_gp);
                let im_h = prep_uh.relate(&prep_other);
                if im_h.get(CoordPos::Inside, CoordPos::Inside) == Dimensions::TwoDimensional
                    || im_h.get(CoordPos::OnBoundary, CoordPos::OnBoundary)
                        == Dimensions::OneDimensional
                {
                    collides = true;
                    break;
                }
            }
        }
        if !collides {
            kept_rings.push(uh);
            kept_geos.push((hb, uh_gp));
        }
    }

    let final_poly = Polygon::new(ext.clone(), kept_rings);
    let final_gp = final_poly.validate_single_to_geo().ok()?;
    Some((final_poly, final_gp))
}

fn materialize_ring_finer_unshared(
    orig_ring: &Ring,
    recipe: &RingRecipe,
    simplified_arcs: &[Vec<Point>],
    raw_arcs: &[(Vec<Point>, bool)],
    arc_shared: &[bool],
    finer_tol: f64,
) -> Ring {
    match recipe {
        RingRecipe::KeepOriginal => orig_ring.clone(),
        RingRecipe::Isolated { arc_id, reversed } => {
            let id = *arc_id as usize;
            let owned;
            let pts: &[Point] = if arc_shared[id] {
                &simplified_arcs[id]
            } else {
                owned = simplify_arc_points_ext(&raw_arcs[id].0, finer_tol, true, false);
                &owned
            };
            if *reversed {
                Ring::new(pts.iter().rev().copied().collect())
            } else {
                Ring::new(pts.to_vec())
            }
        }
        RingRecipe::Segmented(segs) => {
            let mut out_pts = Vec::new();
            for (w, &(arc_id, reversed)) in segs.iter().enumerate() {
                let id = arc_id as usize;
                let owned;
                let pts: &[Point] = if arc_shared[id] {
                    &simplified_arcs[id]
                } else {
                    owned = simplify_arc_points_ext(&raw_arcs[id].0, finer_tol, false, false);
                    &owned
                };
                if reversed {
                    let mut it = pts.iter().rev().copied();
                    if w > 0 {
                        let _ = it.next();
                    }
                    out_pts.extend(it);
                } else if w == 0 {
                    out_pts.extend_from_slice(pts);
                } else {
                    out_pts.extend_from_slice(&pts[1..]);
                }
            }
            if out_pts.first() != out_pts.last() {
                if let Some(&first) = out_pts.first() {
                    out_pts.push(first);
                }
            }
            Ring::new(out_pts)
        }
    }
}

fn resolve_multipolygon_collisions(
    polys: Vec<Polygon>,
    geo_polys: Vec<geo_types::Polygon<f64>>,
    poly_shared: &[bool],
) -> Option<MultiPolygon> {
    use geo::{coordinate_position::CoordPos, dimensions::Dimensions, PreparedGeometry, Relate};

    if crate::validation::check_components_only(&geo_polys).is_ok() {
        return Some(MultiPolygon::new(polys));
    }

    let n = geo_polys.len();
    let boxes: Vec<AABB<[f64; 2]>> = polys
        .iter()
        .map(|p| {
            let b = p.bbox();
            AABB::from_corners([b.min_x, b.min_y], [b.max_x, b.max_y])
        })
        .collect();
    let rtree = RTree::bulk_load(
        boxes
            .iter()
            .copied()
            .enumerate()
            .map(|(index, envelope)| DissolveBoxItem { index, envelope })
            .collect(),
    );
    let prepared: Vec<std::cell::OnceCell<_>> =
        (0..n).map(|_| std::cell::OnceCell::new()).collect();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..n {
        for cand in rtree.locate_in_envelope_intersecting(boxes[i]) {
            let j = cand.index;
            if j <= i {
                continue;
            }
            let p_i = prepared[i].get_or_init(|| PreparedGeometry::from(&geo_polys[i]));
            let p_j = prepared[j].get_or_init(|| PreparedGeometry::from(&geo_polys[j]));
            let im = p_i.relate(p_j);
            if im.get(CoordPos::Inside, CoordPos::Inside) == Dimensions::TwoDimensional
                || im.get(CoordPos::OnBoundary, CoordPos::OnBoundary) == Dimensions::OneDimensional
            {
                adj[i].push(j);
                adj[j].push(i);
            }
        }
    }

    // Fuse colliding component clusters (such as nearshore unshared islands touching a simplified mainland).
    // Only bail if >= 2 distinct shared-border mainland components collide with each other.
    let mut visited = vec![false; n];
    let mut out_polys: Vec<Polygon> = Vec::with_capacity(n);
    let mut geo_opts: Vec<Option<geo_types::Polygon<f64>>> =
        geo_polys.into_iter().map(Some).collect();
    let mut poly_opts: Vec<Option<Polygon>> = polys.into_iter().map(Some).collect();

    for i in 0..n {
        if visited[i] {
            continue;
        }
        visited[i] = true;
        if adj[i].is_empty() {
            out_polys.push(poly_opts[i].take().unwrap());
            continue;
        }
        let mut stack = vec![i];
        let mut cluster = Vec::new();
        let mut shared_count = 0usize;
        while let Some(u) = stack.pop() {
            if poly_shared[u] {
                shared_count += 1;
                if shared_count > 1 {
                    return None;
                }
            }
            cluster.push(geo_opts[u].take().unwrap());
            for &v in &adj[u] {
                if !visited[v] {
                    visited[v] = true;
                    stack.push(v);
                }
            }
        }
        let mut current: Vec<geo_types::MultiPolygon<f64>> = cluster
            .into_iter()
            .map(|p| geo_types::MultiPolygon::new(vec![p]))
            .collect();
        while current.len() > 1 {
            let mut next = Vec::with_capacity(current.len().div_ceil(2));
            let mut iter = current.into_iter();
            while let Some(a) = iter.next() {
                if let Some(b) = iter.next() {
                    next.push(a.union(&b));
                } else {
                    next.push(a);
                }
            }
            current = next;
        }
        let fused = geo_to_multi_polygon(&current.pop().unwrap());
        out_polys.extend(fused.polygons);
    }

    let mp = MultiPolygon::new(out_polys);
    mp.validate().ok().map(|()| mp)
}

fn assemble_simplified_feature(
    record: &FeatureRecord,
    poly_recipes: &[PolyRecipe],
    simplified_arcs: &[Vec<Point>],
    raw_arcs: &[(Vec<Point>, bool)],
    arc_shared: &[bool],
    tolerance: f64,
) -> FeatureRecord {
    let poly_count = record.geometry.polygons.len();
    let primary_poly_idx = if poly_count <= 1 {
        0
    } else {
        (0..poly_count)
            .max_by(|&a, &b| {
                let ba = record.geometry.polygons[a].bbox();
                let bb = record.geometry.polygons[b].bbox();
                let area_a = (ba.max_x - ba.min_x) * (ba.max_y - ba.min_y);
                let area_b = (bb.max_x - bb.min_x) * (bb.max_y - bb.min_y);
                area_a.total_cmp(&area_b)
            })
            .unwrap_or(0)
    };

    let mut simplified_polys = Vec::with_capacity(poly_count);
    let mut geo_polys = Vec::with_capacity(poly_count);
    let mut poly_shared = Vec::with_capacity(poly_count);
    let mut all_have_geo = true;

    for (p_idx, (orig_poly, recipe)) in record
        .geometry
        .polygons
        .iter()
        .zip(poly_recipes)
        .enumerate()
    {
        let ext_shared = recipe.exterior.is_shared(arc_shared);
        let any_hole_shared = recipe.interiors.iter().any(|h| h.is_shared(arc_shared));
        let is_shared_poly = ext_shared || any_hole_shared;

        let mut ext = materialize_ring(&orig_poly.exterior, &recipe.exterior, simplified_arcs);
        if ext.points.len() < 4 {
            if p_idx != primary_poly_idx && !is_shared_poly {
                // Sub-tolerance unshared micro-island collapsed below 4 vertices: drop safely.
                continue;
            }
            // Primary polygon of a small feature (e.g. microstate/island): keep simplified without collapse.
            ext = simplify_closed_ring_direct(&orig_poly.exterior, tolerance);
        }

        let mut shared_holes = Vec::new();
        let mut unshared_holes = Vec::new();
        for (orig_hole, hole_recipe) in orig_poly.interiors.iter().zip(&recipe.interiors) {
            let s_hole = materialize_ring(orig_hole, hole_recipe, simplified_arcs);
            if s_hole.points.len() >= 4 {
                let geo_poly = geo_types::Polygon::new(
                    s_hole.points.iter().map(|p| (p.x, p.y)).collect(),
                    vec![],
                );
                if geo_poly.unsigned_area() > 0.0 {
                    if hole_recipe.is_shared(arc_shared) {
                        shared_holes.push(s_hole);
                    } else {
                        unshared_holes.push(s_hole);
                    }
                }
            }
        }

        let mut all_holes = Vec::with_capacity(shared_holes.len() + unshared_holes.len());
        all_holes.extend(shared_holes.iter().cloned());
        all_holes.extend(unshared_holes.iter().cloned());
        let candidate = Polygon::new(ext.clone(), all_holes);

        if let Ok(gp) = candidate.validate_single_to_geo() {
            geo_polys.push(gp);
            simplified_polys.push(candidate);
            poly_shared.push(is_shared_poly);
            continue;
        }

        // Retry 1: if unshared inland ponds/lakes collided with the simplified coastline, keep shared
        // enclave holes and retain only non-colliding unshared holes in a single PreparedGeometry pass.
        if !unshared_holes.is_empty() {
            if let Some((filtered_poly, filtered_gp)) =
                filter_valid_unshared_holes(&ext, shared_holes.clone(), unshared_holes)
            {
                geo_polys.push(filtered_gp);
                simplified_polys.push(filtered_poly);
                poly_shared.push(is_shared_poly);
                continue;
            }
        }

        // Retry 2: re-simplify only unshared coastline/island arcs at finer tolerances while keeping
        // all shared terrestrial border arcs untouched so neighbor boundaries remain bit-identical.
        {
            let mut recovered = None;
            for factor in [0.25, 0.0625, 0.015625] {
                let finer_ext = materialize_ring_finer_unshared(
                    &orig_poly.exterior,
                    &recipe.exterior,
                    simplified_arcs,
                    raw_arcs,
                    arc_shared,
                    tolerance * factor,
                );
                let trial = Polygon::new(finer_ext, shared_holes.clone());
                if let Ok(gp) = trial.validate_single_to_geo() {
                    recovered = Some((trial, gp));
                    break;
                }
            }
            if let Some((poly_ok, gp_ok)) = recovered {
                geo_polys.push(gp_ok);
                simplified_polys.push(poly_ok);
                poly_shared.push(is_shared_poly);
                continue;
            }
        }

        match orig_poly.validate_single_to_geo() {
            Ok(gp) => geo_polys.push(gp),
            Err(_) => all_have_geo = false,
        }
        simplified_polys.push(orig_poly.clone());
        poly_shared.push(is_shared_poly);
    }

    let next_geom = if !all_have_geo || simplified_polys.is_empty() {
        record.geometry.clone()
    } else if simplified_polys.len() > 1 {
        resolve_multipolygon_collisions(simplified_polys, geo_polys, &poly_shared)
            .unwrap_or_else(|| record.geometry.clone())
    } else {
        MultiPolygon::new(simplified_polys)
    };

    let mut cloned = record.clone();
    cloned.bbox = next_geom.bbox();
    cloned.centroid = next_geom.centroid();
    cloned.geometry = next_geom;
    cloned
}

fn simplify_only(
    features: &[FeatureRecord],
    tolerance: f64,
) -> Result<Vec<FeatureRecord>, TerraBoundError> {
    let junctions = build_junction_set(features);
    let mut arc_map: HashMap<(bool, Vec<VertexKey>), u32> =
        HashMap::with_capacity(features.len() * 3);
    let mut arc_tasks: Vec<(Vec<Point>, bool)> = Vec::with_capacity(features.len() * 3);
    let mut arc_shared: Vec<bool> = Vec::with_capacity(features.len() * 3);
    let mut feature_recipes: Vec<Vec<PolyRecipe>> = Vec::with_capacity(features.len());
    let mut junction_buf = Vec::new();
    let mut arc_buf = Vec::new();

    for record in features {
        let mut poly_recipes = Vec::with_capacity(record.geometry.polygons.len());
        for poly in &record.geometry.polygons {
            let exterior = build_ring_recipe(
                &poly.exterior,
                &junctions,
                &mut arc_map,
                &mut arc_tasks,
                &mut arc_shared,
                &mut junction_buf,
                &mut arc_buf,
            );
            let interiors = poly
                .interiors
                .iter()
                .map(|h| {
                    build_ring_recipe(
                        h,
                        &junctions,
                        &mut arc_map,
                        &mut arc_tasks,
                        &mut arc_shared,
                        &mut junction_buf,
                        &mut arc_buf,
                    )
                })
                .collect();
            poly_recipes.push(PolyRecipe {
                exterior,
                interiors,
            });
        }
        feature_recipes.push(poly_recipes);
    }
    drop(junctions);
    drop(arc_map);

    let simplified_arcs: Vec<Vec<Point>> =
        parallel_work_queue(&arc_tasks, None, |arc_idx, (pts, closed)| {
            let allow_collapse = *closed && !arc_shared[arc_idx];
            Ok::<_, TerraBoundError>(simplify_arc_points_ext(
                pts,
                tolerance,
                *closed,
                allow_collapse,
            ))
        })?;

    let pairs: Vec<(&FeatureRecord, &[PolyRecipe])> = features
        .iter()
        .zip(feature_recipes.iter().map(Vec::as_slice))
        .collect();
    parallel_work_queue(&pairs, None, |_, (rec, recipes)| {
        Ok::<_, TerraBoundError>(assemble_simplified_feature(
            rec,
            recipes,
            &simplified_arcs,
            &arc_tasks,
            &arc_shared,
            tolerance,
        ))
    })
}

/// Dissolves features to `max_level` (`0..=4`) if requested, then simplifies shared boundaries.
/// Dissolving before simplifying avoids simplifying thousands of internal county/province borders
/// that are removed by dissolve and prevents per-unit fallback mismatches from breaking shared edges.
pub fn simplify_features(
    features: &[FeatureRecord],
    options: &SimplifyOptions,
) -> Result<Vec<FeatureRecord>, TerraBoundError> {
    options.validate()?;
    if features.is_empty() {
        return Err(TerraBoundError::EmptyDataset);
    }

    if let Some(lvl @ (0..=4)) = options.max_level {
        let dissolved = dissolve_to_level(features, lvl)?;
        if options.tolerance > 0.0 {
            simplify_only(&dissolved, options.tolerance)
        } else {
            Ok(dissolved)
        }
    } else if options.tolerance > 0.0 {
        simplify_only(features, options.tolerance)
    } else {
        Ok(features.to_vec())
    }
}

/// Multi-LOD engine wrapper routing progressive zoom/LOD queries to pre-simplified FGB tiers.
pub struct MultiLodEngine {
    primary: Arc<TerraBoundEngine>,
    primary_source: &'static str,
    levels: [Option<Arc<TerraBoundEngine>>; 4],
}

impl MultiLodEngine {
    pub fn from_primary(primary: Arc<TerraBoundEngine>) -> Self {
        Self {
            primary,
            primary_source: "explicit",
            levels: [None, None, None, None],
        }
    }

    pub fn from_engines(
        primary: Arc<TerraBoundEngine>,
        levels: [Option<Arc<TerraBoundEngine>>; 4],
    ) -> Self {
        Self {
            primary,
            primary_source: "explicit",
            levels,
        }
    }

    /// Opens `boundaries_l0.fgb`..`boundaries_l2.fgb` and `boundaries.fgb` found in `dir`.
    /// When `primary` is `None`, requires full-precision `boundaries.fgb` to be present.
    pub fn open_dir(
        dir: impl AsRef<Path>,
        primary: Option<Arc<TerraBoundEngine>>,
        mmap: bool,
        cache_budget_bytes: usize,
    ) -> Result<Self, TerraBoundError> {
        Self::open_dir_with_options(dir, primary, mmap, cache_budget_bytes, false, None)
    }

    /// Opens `boundaries_l0.fgb`..`boundaries_l2.fgb` and `boundaries.fgb` found in `dir`
    /// with optional degraded primary fallback and i18n loading.
    /// When `primary` is explicitly supplied, `boundaries.fgb` in `dir` is not opened a second time;
    /// `primary` is reused as the `L3` tier via `Arc::clone`.
    pub fn open_dir_with_options(
        dir: impl AsRef<Path>,
        primary: Option<Arc<TerraBoundEngine>>,
        mmap: bool,
        cache_budget_bytes: usize,
        allow_degraded_primary: bool,
        i18n_dir: Option<&Path>,
    ) -> Result<Self, TerraBoundError> {
        let i18n_dirs: Vec<PathBuf> = i18n_dir.into_iter().map(PathBuf::from).collect();
        Self::open_dir_with_extensions(
            dir,
            primary,
            mmap,
            cache_budget_bytes,
            allow_degraded_primary,
            &i18n_dirs,
            &[],
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_dir_with_extensions(
        dir: impl AsRef<Path>,
        primary: Option<Arc<TerraBoundEngine>>,
        mmap: bool,
        cache_budget_bytes: usize,
        allow_degraded_primary: bool,
        i18n_dirs: &[PathBuf],
        extensions: &[PathBuf],
        extension_dir: Option<&Path>,
    ) -> Result<Self, TerraBoundError> {
        let dir = dir.as_ref();
        let has_explicit_primary = primary.is_some();
        let shared_cache = primary
            .as_ref()
            .map(|p| Arc::clone(p.shared_cache()))
            .unwrap_or_else(|| Arc::new(crate::SharedGeometryCache::new(cache_budget_bytes)));
        let mut raw_levels: [Option<TerraBoundEngine>; 4] = [None, None, None, None];
        let mut found_any = false;
        for level in LodLevel::ALL {
            let path = dir.join(level.file_name());
            if path.exists() {
                found_any = true;
                if has_explicit_primary && level == LodLevel::L3 {
                    // Explicit primary already serves full-precision point lookup & L3 boundaries.
                    continue;
                }
                let engine = TerraBoundEngine::open_with_shared_cache(
                    &path,
                    mmap,
                    Arc::clone(&shared_cache),
                    10_000 + level.as_u8() as u32,
                )?;
                raw_levels[level.as_u8() as usize] = Some(engine);
            }
        }
        if !found_any {
            return Err(TerraBoundError::DataFormat(format!(
                "No boundaries*.fgb files found in LOD directory {}",
                dir.display()
            )));
        }

        let (primary, primary_source, levels) = if let Some(mut explicit) = primary {
            if !i18n_dirs.is_empty() || !extensions.is_empty() || extension_dir.is_some() {
                let mutable = Arc::get_mut(&mut explicit).ok_or_else(|| {
                    TerraBoundError::InvalidOption(
                        "Configure i18n packs and extensions on an explicit primary engine before sharing its Arc"
                            .into(),
                    )
                })?;
                for i18n in i18n_dirs {
                    mutable.merge_i18n_dir(i18n)?;
                }
                if let Some(ext_dir) = extension_dir {
                    mutable.attach_extension_dir(ext_dir)?;
                }
                for ext in extensions {
                    mutable.attach_extension(ext)?;
                }
            }
            let mut levels = raw_levels.map(|opt| opt.map(Arc::new));
            levels[LodLevel::L3.as_u8() as usize] = Some(Arc::clone(&explicit));
            (explicit, "explicit", levels)
        } else {
            let selected_idx = if raw_levels[LodLevel::L3.as_u8() as usize].is_some() {
                LodLevel::L3.as_u8() as usize
            } else if allow_degraded_primary {
                raw_levels
                    .iter()
                    .rposition(Option::is_some)
                    .expect("at least one LOD tier exists")
            } else {
                return Err(TerraBoundError::DataFormat(format!(
                    "LOD directory {} is missing full-precision boundaries.fgb required for point resolution; build boundaries.fgb, supply --data/--release, or opt into degraded resolution",
                    dir.display()
                )));
            };
            {
                let selected = raw_levels[selected_idx]
                    .as_mut()
                    .expect("selected primary tier exists");
                for i18n in i18n_dirs {
                    selected.merge_i18n_dir(i18n)?;
                }
                if let Some(ext_dir) = extension_dir {
                    selected.attach_extension_dir(ext_dir)?;
                }
                for ext in extensions {
                    selected.attach_extension(ext)?;
                }
            }
            let levels = raw_levels.map(|opt| opt.map(Arc::new));
            let primary_arc = levels[selected_idx]
                .as_ref()
                .expect("selected primary tier exists")
                .clone();
            let tier_name = LodLevel::from_u8(selected_idx as u8)?.name();
            (primary_arc, tier_name, levels)
        };

        Ok(Self {
            primary,
            primary_source,
            levels,
        })
    }

    /// Opens an immutable `release.json` bundle, automatically loading verified `lods` (`l0`..`l2`)
    /// when declared in the manifest and sharing the primary `dataset` (`boundaries.fgb`) as `L3`.
    pub fn open_release_with_cache_bytes(
        path: impl AsRef<Path>,
        mmap: bool,
        cache_budget_bytes: usize,
        extra_i18n_dirs: &[PathBuf],
    ) -> Result<Self, TerraBoundError> {
        Self::open_release_with_extensions(path, mmap, cache_budget_bytes, extra_i18n_dirs, &[], None)
    }

    pub fn open_release_with_extensions(
        path: impl AsRef<Path>,
        mmap: bool,
        cache_budget_bytes: usize,
        extra_i18n_dirs: &[PathBuf],
        extra_extensions: &[PathBuf],
        extra_extension_dir: Option<&Path>,
    ) -> Result<Self, TerraBoundError> {
        let path = path.as_ref();
        let manifest = crate::release::verify_release(path)?;
        let root = path.parent().unwrap_or(Path::new("."));
        let mut engine =
            TerraBoundEngine::open_release_with_cache_bytes(path, mmap, cache_budget_bytes)?;
        for i18n_dir in extra_i18n_dirs {
            engine.merge_i18n_dir(i18n_dir)?;
        }
        if let Some(ext_dir) = extra_extension_dir {
            engine.attach_extension_dir(ext_dir)?;
        }
        for ext in extra_extensions {
            engine.attach_extension(ext)?;
        }
        let shared_cache = Arc::clone(engine.shared_cache());
        let primary = Arc::new(engine);
        let mut levels: [Option<Arc<TerraBoundEngine>>; 4] = [None, None, None, None];
        levels[LodLevel::L3.as_u8() as usize] = Some(Arc::clone(&primary));
        if let Some(lods) = manifest.get("lods").and_then(|v| v.as_object()) {
            for (idx, level) in [LodLevel::L0, LodLevel::L1, LodLevel::L2]
                .into_iter()
                .enumerate()
            {
                if let Some(rel) = lods.get(level.name()).and_then(|v| v.as_str()) {
                    let tier = TerraBoundEngine::open_with_shared_cache(
                        root.join(rel),
                        mmap,
                        Arc::clone(&shared_cache),
                        10_000 + idx as u32,
                    )?;
                    levels[level.as_u8() as usize] = Some(Arc::new(tier));
                }
            }
        }
        Ok(Self {
            primary,
            primary_source: "release",
            levels,
        })
    }

    pub fn primary(&self) -> &Arc<TerraBoundEngine> {
        &self.primary
    }

    /// Identifies the dataset backing primary point resolution (`"explicit"`, `"l3"`, or degraded `"l2"`/`"l1"`/`"l0"`).
    pub fn primary_source(&self) -> &'static str {
        self.primary_source
    }

    pub fn loaded_lods(&self) -> Vec<&'static str> {
        LodLevel::ALL
            .iter()
            .filter_map(|lvl| {
                self.levels[lvl.as_u8() as usize]
                    .as_ref()
                    .map(|_| lvl.name())
            })
            .collect()
    }

    /// Selects the engine for an explicit `lod` or `zoom`, falling back to the nearest finer tier or primary.
    pub fn engine_for(
        &self,
        lod: Option<LodLevel>,
        zoom: Option<f64>,
    ) -> Result<&Arc<TerraBoundEngine>, TerraBoundError> {
        let target = match (lod, zoom) {
            (Some(l), _) => Some(l),
            (None, Some(z)) => Some(LodLevel::from_zoom(z)?),
            (None, None) => None,
        };
        let Some(level) = target else {
            return Ok(&self.primary);
        };
        let start = level.as_u8() as usize;
        Ok(self.levels[start..]
            .iter()
            .flatten()
            .next()
            .unwrap_or(&self.primary))
    }
}

/// Validates and parses `"min_lon,min_lat,max_lon,max_lat"` into a `BBox`.
pub fn parse_bbox_str(raw: &str) -> Result<BBox, TerraBoundError> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(TerraBoundError::InvalidOption(
            "bbox must have 4 comma-separated numbers: min_lon,min_lat,max_lon,max_lat".into(),
        ));
    }
    let parse_f64 = |s: &str| {
        s.parse::<f64>()
            .map_err(|_| TerraBoundError::InvalidOption(format!("Invalid bbox coordinate '{s}'")))
    };
    let bbox = BBox::new(
        parse_f64(parts[0])?,
        parse_f64(parts[1])?,
        parse_f64(parts[2])?,
        parse_f64(parts[3])?,
    );
    if !bbox.min_x.is_finite()
        || !bbox.min_y.is_finite()
        || !bbox.max_x.is_finite()
        || !bbox.max_y.is_finite()
        || bbox.min_x < -180.0
        || bbox.max_x > 180.0
        || bbox.min_x > bbox.max_x
        || bbox.min_y < -90.0
        || bbox.max_y > 90.0
        || bbox.min_y > bbox.max_y
    {
        return Err(TerraBoundError::InvalidOption(
            "bbox out of valid WGS84 bounds [-180, -90, 180, 90] or min > max".into(),
        ));
    }
    Ok(bbox)
}
