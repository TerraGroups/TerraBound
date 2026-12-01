use crate::geom::Point;
use crate::model::FeatureRecord;
use std::collections::HashSet;

/// Maximum width (in meters) for classifying an unclaimed cross-border micro-seam
/// between two countries' boundaries as `MatchType::DisputedArea` when `allow_snap == false`.
pub const DISPUTED_SEAM_MAX_METERS: f64 = 2_000.0;

/// Finds the nearest administrative boundary among candidates.
/// Returns the nearest feature and geodesic distance in meters if found.
pub fn find_nearest_boundary<'a, I>(
    p: Point,
    candidates: I,
    max_distance_meters: f64,
) -> Option<(&'a FeatureRecord, f64)>
where
    I: IntoIterator<Item = &'a FeatureRecord>,
{
    let distances: Vec<_> = candidates
        .into_iter()
        .map(|f| (f, f.geometry.distance_to_point_meters(p)))
        .filter(|(_, d)| *d <= max_distance_meters)
        .collect();
    select_closest(&distances)
}

/// Detects whether `p` lies inside a narrow unclaimed cross-border seam (`<= 2 km`)
/// flanked by at least two distinct `adm0.code` countries, returning the preferred
/// reference feature ("xx" in "xx附近，争议地区") and its geodesic distance in meters.
pub fn find_disputed_seam_reference<'a, I>(
    p: Point,
    candidates: I,
) -> Option<(&'a FeatureRecord, f64)>
where
    I: IntoIterator<Item = &'a FeatureRecord>,
{
    let distances: Vec<_> = candidates
        .into_iter()
        .map(|f| (f, f.geometry.distance_to_point_meters(p)))
        .filter(|(_, d)| *d <= DISPUTED_SEAM_MAX_METERS)
        .collect();
    let countries: HashSet<&str> = distances
        .iter()
        .map(|(f, _)| f.adm0.code.as_str())
        .collect();
    if countries.len() < 2 {
        return None;
    }
    let authoritative: Vec<_> = distances
        .iter()
        .copied()
        .filter(|(f, _)| {
            !f.source_id.starts_with("wof:") && !f.source_id.starts_with("natural_earth")
        })
        .collect();
    if !authoritative.is_empty() {
        select_closest(&authoritative)
    } else {
        select_closest(&distances)
    }
}

fn select_closest<'a>(distances: &[(&'a FeatureRecord, f64)]) -> Option<(&'a FeatureRecord, f64)> {
    let minimum = distances.iter().map(|(_, d)| *d).min_by(f64::total_cmp)?;
    // Select from a fixed tolerance band; pairwise fuzzy comparators are not transitive.
    distances
        .iter()
        .copied()
        .filter(|(_, d)| *d <= minimum + 0.001)
        .min_by(|(a, _), (b, _)| {
            b.resolved_level()
                .cmp(&a.resolved_level())
                .then_with(|| a.stable_id.cmp(&b.stable_id))
        })
}
