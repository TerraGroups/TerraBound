//! The existing geo 0.33 topology predicates, with conservative candidate indexing.
//! Coordinate arrays are only read. No simplification, snapping, or tolerance is applied.
use geo::{
    coordinate_position::CoordPos, dimensions::Dimensions, Intersects, PreparedGeometry, Relate,
};
use geo_types::{Line, LineString, MultiPolygon, Polygon};
use rstar::{RTree, RTreeObject, AABB};

struct Item {
    index: usize,
    envelope: AABB<[f64; 2]>,
}
impl RTreeObject for Item {
    type Envelope = AABB<[f64; 2]>;
    fn envelope(&self) -> Self::Envelope {
        self.envelope
    }
}

fn envelope(ring: &LineString<f64>) -> AABB<[f64; 2]> {
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for p in &ring.0 {
        min[0] = min[0].min(p.x);
        min[1] = min[1].min(p.y);
        max[0] = max[0].max(p.x);
        max[1] = max[1].max(p.y);
    }
    AABB::from_corners(min, max)
}

fn tree(envelopes: impl Iterator<Item = AABB<[f64; 2]>>) -> RTree<Item> {
    RTree::bulk_load(
        envelopes
            .enumerate()
            .map(|(index, envelope)| Item { index, envelope })
            .collect(),
    )
}

fn ring_self_intersects(ring: &LineString<f64>) -> bool {
    let lines: Vec<Line<f64>> = ring.lines().collect();
    if lines.len() <= 24 {
        for i in 0..lines.len() {
            let li = &lines[i];
            let min_x = li.start.x.min(li.end.x);
            let max_x = li.start.x.max(li.end.x);
            let min_y = li.start.y.min(li.end.y);
            let max_y = li.start.y.max(li.end.y);
            for lj in &lines[i + 1..] {
                if max_x >= lj.start.x.min(lj.end.x)
                    && min_x <= lj.start.x.max(lj.end.x)
                    && max_y >= lj.start.y.min(lj.end.y)
                    && min_y <= lj.start.y.max(lj.end.y)
                    && li.start != lj.end
                    && li.end != lj.start
                    && li.intersects(lj)
                {
                    return true;
                }
            }
        }
        return false;
    }
    let boxes: Vec<_> = lines
        .iter()
        .map(|l| {
            AABB::from_corners(
                [l.start.x.min(l.end.x), l.start.y.min(l.end.y)],
                [l.start.x.max(l.end.x), l.start.y.max(l.end.y)],
            )
        })
        .collect();
    let index = tree(boxes.iter().copied());
    for (i, line) in lines.iter().enumerate() {
        for candidate in index.locate_in_envelope_intersecting(boxes[i]) {
            let j = candidate.index;
            // Identical endpoint exclusions and intersection predicate to geo's validator.
            if j > i
                && line.start != lines[j].end
                && line.end != lines[j].start
                && line.intersects(&lines[j])
            {
                return true;
            }
        }
    }
    false
}

pub(crate) fn polygon_valid(polygon: &Polygon<f64>) -> Result<(), String> {
    for (i, ring) in std::iter::once(polygon.exterior())
        .chain(polygon.interiors())
        .enumerate()
    {
        if ring_self_intersects(ring) {
            return Err(format!("ring {i} has a self-intersection"));
        }
    }
    if polygon.interiors().is_empty() {
        return Ok(());
    }
    let outer = Polygon::new(polygon.exterior().clone(), vec![]);
    let prepared_outer = PreparedGeometry::from(&outer);
    let holes: Vec<_> = polygon
        .interiors()
        .iter()
        .map(|r| Polygon::new(r.clone(), vec![]))
        .collect();
    let boxes: Vec<_> = holes.iter().map(|h| envelope(h.exterior())).collect();
    let index = tree(boxes.iter().copied());
    for (i, hole) in holes.iter().enumerate() {
        let prepared_hole = PreparedGeometry::from(hole);
        let im = prepared_outer.relate(&prepared_hole);
        if !im.is_contains() {
            return Err(format!("hole {i} is not inside its exterior"));
        }
        if im.get(CoordPos::OnBoundary, CoordPos::OnBoundary) == Dimensions::OneDimensional {
            return Err(format!("hole {i} touches its exterior on a line"));
        }
        for candidate in index.locate_in_envelope_intersecting(boxes[i]) {
            let j = candidate.index;
            if j <= i {
                continue;
            }
            let prepared_other = PreparedGeometry::from(&holes[j]);
            let im = prepared_hole.relate(&prepared_other);
            if im.get(CoordPos::Inside, CoordPos::Inside) == Dimensions::TwoDimensional
                || im.get(CoordPos::OnBoundary, CoordPos::OnBoundary) == Dimensions::OneDimensional
            {
                return Err(format!("holes {i} and {j} overlap or share a line"));
            }
        }
    }
    Ok(())
}

/// Checks pairwise component disjointness when a MultiPolygon has > 1 already-valid polygons.
pub(crate) fn check_components_only(polys: &[Polygon<f64>]) -> Result<(), String> {
    if polys.len() <= 1 {
        return Ok(());
    }
    let boxes: Vec<_> = polys.iter().map(|p| envelope(p.exterior())).collect();
    let index = tree(boxes.iter().copied());
    let prepared: Vec<std::cell::OnceCell<_>> = (0..polys.len())
        .map(|_| std::cell::OnceCell::new())
        .collect();
    for (i, p) in polys.iter().enumerate() {
        for candidate in index.locate_in_envelope_intersecting(boxes[i]) {
            let j = candidate.index;
            if j <= i {
                continue;
            }
            let first = prepared[i].get_or_init(|| PreparedGeometry::from(p));
            let second = prepared[j].get_or_init(|| PreparedGeometry::from(&polys[j]));
            let im = first.relate(second);
            if im.get(CoordPos::Inside, CoordPos::Inside) == Dimensions::TwoDimensional
                || im.get(CoordPos::OnBoundary, CoordPos::OnBoundary) == Dimensions::OneDimensional
            {
                return Err(format!("polygons {i} and {j} overlap or share a line"));
            }
        }
    }
    Ok(())
}

/// Call only after finite-coordinate, ring, area, and antimeridian checks.
pub(crate) fn check(geometry: &MultiPolygon<f64>) -> Result<(), String> {
    for (i, p) in geometry.0.iter().enumerate() {
        polygon_valid(p).map_err(|e| format!("polygon {i}: {e}"))?;
    }
    check_components_only(&geometry.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::Validation;
    fn square(x: f64, y: f64, size: f64) -> Polygon<f64> {
        Polygon::new(
            LineString::from(vec![
                (x, y),
                (x + size, y),
                (x + size, y + size),
                (x, y + size),
                (x, y),
            ]),
            vec![],
        )
    }
    #[test]
    fn indexed_candidates_preserve_reference_topology_decisions() {
        let mut with_hole = square(0., 0., 10.);
        with_hole.interiors_push(square(1., 1., 1.).exterior().clone());
        let mut outside = square(0., 0., 10.);
        outside.interiors_push(square(20., 20., 1.).exterior().clone());
        let mut nested = with_hole.clone();
        nested.interiors_push(square(1.1, 1.1, 0.1).exterior().clone());
        let cases = vec![
            MultiPolygon(vec![with_hole]),
            MultiPolygon(vec![outside]),
            MultiPolygon(vec![nested]),
            MultiPolygon(vec![square(0., 0., 1.), square(2., 0., 1.)]),
            MultiPolygon(vec![square(0., 0., 1.), square(1., 0., 1.)]),
            MultiPolygon(vec![square(0., 0., 1.), square(1., 1., 1.)]),
            MultiPolygon(vec![square(0., 0., 1.), square(0.5, 0.5, 1.)]),
        ];
        for value in cases {
            assert_eq!(
                check(&value).is_ok(),
                value.check_validation().is_ok(),
                "{value:?}"
            );
        }
        let mut seed = 42u64;
        for n in 3..20 {
            for _ in 0..100 {
                let mut coords = Vec::new();
                for _ in 0..n {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    coords.push(((seed % 101) as f64, ((seed >> 8) % 103) as f64));
                }
                if coords
                    .iter()
                    .map(|(x, y)| (x.to_bits(), y.to_bits()))
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    < 3
                {
                    continue;
                }
                coords.push(coords[0]);
                let value = MultiPolygon(vec![Polygon::new(LineString::from(coords), vec![])]);
                assert_eq!(
                    check(&value).is_ok(),
                    value.check_validation().is_ok(),
                    "{value:?}"
                );
            }
        }
    }
}
