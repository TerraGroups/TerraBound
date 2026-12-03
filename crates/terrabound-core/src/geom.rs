use serde::{Deserialize, Serialize};

const EARTH_RADIUS_METERS: f64 = 6371008.8; // Mean Earth radius in WGS-84
const BOUNDARY_EPSILON_DEG: f64 = 1e-7; // ~1cm on Earth surface for boundary detection

/// 2D Point representing (Longitude, Latitude)
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64, // Longitude [-180, 180]
    pub y: f64, // Latitude [-90, 90]
}

impl Point {
    #[inline]
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    #[inline]
    pub fn lon(&self) -> f64 {
        self.x
    }

    #[inline]
    pub fn lat(&self) -> f64 {
        self.y
    }

    #[inline]
    pub fn to_geojson_coords(&self) -> [f64; 2] {
        [self.x, self.y]
    }
}

/// 2D Axis-Aligned Bounding Box (AABB)
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BBox {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl BBox {
    #[inline]
    pub fn new(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Self {
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    #[inline]
    pub fn from_point(p: Point) -> Self {
        Self {
            min_x: p.x,
            min_y: p.y,
            max_x: p.x,
            max_y: p.y,
        }
    }

    #[inline]
    pub fn contains_point(&self, p: Point) -> bool {
        p.x >= self.min_x && p.x <= self.max_x && p.y >= self.min_y && p.y <= self.max_y
    }

    #[inline]
    pub fn to_geojson_bbox(&self) -> [f64; 4] {
        [self.min_x, self.min_y, self.max_x, self.max_y]
    }

    #[inline]
    pub fn intersects(&self, other: &BBox) -> bool {
        self.min_x <= other.max_x
            && self.max_x >= other.min_x
            && self.min_y <= other.max_y
            && self.max_y >= other.min_y
    }

    /// Splits a normalized bounding box across the antimeridian (`min_x > max_x`) into 1 or 2 boxes.
    #[inline]
    pub fn split_antimeridian(&self) -> Vec<BBox> {
        if self.min_x <= self.max_x {
            vec![*self]
        } else {
            vec![
                BBox::new(self.min_x, self.min_y, 180.0, self.max_y),
                BBox::new(-180.0, self.min_y, self.max_x, self.max_y),
            ]
        }
    }

    pub fn expand_to_include(&mut self, p: Point) {
        if p.x < self.min_x {
            self.min_x = p.x;
        }
        if p.x > self.max_x {
            self.max_x = p.x;
        }
        if p.y < self.min_y {
            self.min_y = p.y;
        }
        if p.y > self.max_y {
            self.max_y = p.y;
        }
    }

    pub fn expand_by_bbox(&mut self, other: &BBox) {
        if other.min_x < self.min_x {
            self.min_x = other.min_x;
        }
        if other.max_x > self.max_x {
            self.max_x = other.max_x;
        }
        if other.min_y < self.min_y {
            self.min_y = other.min_y;
        }
        if other.max_y > self.max_y {
            self.max_y = other.max_y;
        }
    }

    /// Conservative bounding box expansion for candidate search near poles and antimeridian
    pub fn expand_conservatively_meters(&self, meters: f64) -> Vec<BBox> {
        // 1 degree latitude ~= 111,000 meters. Add 5% safety margin.
        let lat_deg = (meters / 111_000.0) * 1.05;
        let new_min_y = (self.min_y - lat_deg).max(-90.0);
        let new_max_y = (self.max_y + lat_deg).min(90.0);

        // Near polar regions (lat > 89.5 or lat < -89.5), longitude spans all 360 degrees
        if new_max_y >= 89.5 || new_min_y <= -89.5 {
            return vec![BBox::new(-180.0, new_min_y, 180.0, new_max_y)];
        }

        // Longitude expansion based on the maximum latitude encountered
        let max_abs_lat = new_min_y.abs().max(new_max_y.abs()).to_radians();
        let cos_lat = max_abs_lat.cos().max(0.01);
        let lon_deg = lat_deg / cos_lat;

        let raw_min_x = self.min_x - lon_deg;
        let raw_max_x = self.max_x + lon_deg;

        // If expansion crosses the +-180 antimeridian, split into two conservative query boxes
        if raw_min_x < -180.0 && raw_max_x > 180.0 {
            vec![BBox::new(-180.0, new_min_y, 180.0, new_max_y)]
        } else if raw_min_x < -180.0 {
            vec![
                BBox::new(-180.0, new_min_y, raw_max_x.min(180.0), new_max_y),
                BBox::new(raw_min_x + 360.0, new_min_y, 180.0, new_max_y),
            ]
        } else if raw_max_x > 180.0 {
            vec![
                BBox::new(raw_min_x.max(-180.0), new_min_y, 180.0, new_max_y),
                BBox::new(-180.0, new_min_y, raw_max_x - 360.0, new_max_y),
            ]
        } else {
            vec![BBox::new(raw_min_x, new_min_y, raw_max_x, new_max_y)]
        }
    }
}

/// Linear ring of points forming a boundary or hole
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ring {
    pub points: Vec<Point>,
}

impl Ring {
    pub fn new(points: Vec<Point>) -> Self {
        Self { points }
    }

    pub fn to_geojson_coords(&self) -> Vec<[f64; 2]> {
        self.points.iter().map(|p| [p.x, p.y]).collect()
    }

    pub fn bbox(&self) -> BBox {
        if self.points.is_empty() {
            return BBox::new(0.0, 0.0, 0.0, 0.0);
        }
        let mut b = BBox::from_point(self.points[0]);
        for p in &self.points[1..] {
            b.expand_to_include(*p);
        }
        b
    }

    /// Checks if a point lies on the ring boundary within tolerance
    pub fn is_point_on_boundary(&self, p: Point, eps: f64) -> bool {
        let n = self.points.len();
        if n < 2 {
            return false;
        }
        for i in 0..n {
            let j = if i + 1 == n { 0 } else { i + 1 };
            let p1 = self.points[i];
            let p2 = self.points[j];
            if point_to_segment_dist_deg(p, p1, p2) <= eps {
                return true;
            }
        }
        false
    }

    /// Ray Casting Point-in-Polygon (PIP) with boundary tolerance check
    pub fn contains_point(&self, p: Point) -> bool {
        let n = self.points.len();
        if n < 3 {
            return false;
        }

        // 1. Boundary check: Points within epsilon of an edge are inside
        if self.is_point_on_boundary(p, BOUNDARY_EPSILON_DEG) {
            return true;
        }

        // 2. Jordan Curve Ray Casting
        let px = p.x;
        let py = p.y;
        let mut inside = false;

        let mut j = n - 1;
        for i in 0..n {
            let pi = self.points[i];
            let pj = self.points[j];

            if (pi.y > py) != (pj.y > py) {
                let x_intersect = (pj.x - pi.x) * (py - pi.y) / (pj.y - pi.y) + pi.x;
                if px < x_intersect {
                    inside = !inside;
                }
            }
            j = i;
        }

        inside
    }

    /// Computes minimum geodesic distance (in meters) from a point to the ring perimeter
    pub fn distance_to_point_meters(&self, p: Point) -> f64 {
        let n = self.points.len();
        if n == 0 {
            return f64::MAX;
        }
        if n == 1 {
            return haversine_distance_meters(p, self.points[0]);
        }

        let mut min_dist = f64::MAX;
        for i in 0..n {
            let j = if i + 1 == n { 0 } else { i + 1 };
            let dist = point_to_segment_distance_meters(p, self.points[i], self.points[j]);
            if dist < min_dist {
                min_dist = dist;
            }
        }
        min_dist
    }

    /// True Green's Theorem area-weighted centroid (independent of vertex densification)
    pub fn true_centroid(&self) -> Point {
        let pts = &self.points;
        let n = pts.len();
        if n < 3 {
            if pts.is_empty() {
                return Point::new(0.0, 0.0);
            }
            return pts[0];
        }

        let mut signed_area = 0.0;
        let mut cx = 0.0;
        let mut cy = 0.0;

        for i in 0..n {
            let j = if i + 1 == n { 0 } else { i + 1 };
            let p1 = pts[i];
            let p2 = pts[j];
            let cross = p1.x * p2.y - p2.x * p1.y;
            signed_area += cross;
            cx += (p1.x + p2.x) * cross;
            cy += (p1.y + p2.y) * cross;
        }

        signed_area *= 0.5;

        if signed_area.abs() < 1e-12 {
            let b = self.bbox();
            return Point::new((b.min_x + b.max_x) / 2.0, (b.min_y + b.max_y) / 2.0);
        }

        let factor = 1.0 / (6.0 * signed_area);
        Point::new(cx * factor, cy * factor)
    }
}

/// Polygon with exterior boundary ring and optional interior hole rings
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Polygon {
    pub exterior: Ring,
    pub interiors: Vec<Ring>,
}

impl Polygon {
    pub fn new(exterior: Ring, interiors: Vec<Ring>) -> Self {
        Self {
            exterior,
            interiors,
        }
    }

    pub fn to_geojson_coords(&self) -> Vec<Vec<[f64; 2]>> {
        let mut coords = Vec::with_capacity(1 + self.interiors.len());
        coords.push(self.exterior.to_geojson_coords());
        for hole in &self.interiors {
            coords.push(hole.to_geojson_coords());
        }
        coords
    }

    pub fn to_geojson_value(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "Polygon",
            "coordinates": self.to_geojson_coords()
        })
    }

    pub fn bbox(&self) -> BBox {
        self.exterior.bbox()
    }

    pub fn contains_point(&self, p: Point) -> bool {
        // Fast bbox rejection
        if !self.bbox().contains_point(p) {
            return false;
        }

        // On exterior boundary is inside
        if self.exterior.is_point_on_boundary(p, BOUNDARY_EPSILON_DEG) {
            return true;
        }

        // Must be inside exterior
        if !self.exterior.contains_point(p) {
            return false;
        }

        // Must NOT be inside any hole (unless on hole boundary)
        for hole in &self.interiors {
            if hole.is_point_on_boundary(p, BOUNDARY_EPSILON_DEG) {
                return true;
            }
            if hole.contains_point(p) {
                return false;
            }
        }

        true
    }

    /// Computes minimum distance to polygon boundaries (checking exterior AND all interior holes)
    pub fn distance_to_point_meters(&self, p: Point) -> f64 {
        let mut min_d = self.exterior.distance_to_point_meters(p);
        for hole in &self.interiors {
            let d = hole.distance_to_point_meters(p);
            if d < min_d {
                min_d = d;
            }
        }
        min_d
    }

    pub fn centroid(&self) -> Point {
        self.centroid_and_area().0
    }

    pub(crate) fn centroid_and_area(&self) -> (Point, f64) {
        use geo::{Area, Centroid};
        let polygon = self.as_geo();
        let area = polygon.unsigned_area();
        if area == 0.0 {
            return (self.exterior.true_centroid(), 0.0);
        }
        let center = polygon.centroid().unwrap();
        (Point::new(center.x(), center.y()), area)
    }

    pub(crate) fn as_geo(&self) -> geo_types::Polygon<f64> {
        fn line(r: &Ring) -> geo_types::LineString<f64> {
            r.points.iter().map(|p| (p.x, p.y)).collect()
        }
        geo_types::Polygon::new(
            line(&self.exterior),
            self.interiors.iter().map(line).collect(),
        )
    }

    /// Validates ring closure, finite WGS84 bounds, >= 3 distinct points, antimeridian, and positive area.
    pub(crate) fn validate_rings_and_area(
        &self,
    ) -> Result<geo_types::Polygon<f64>, crate::error::TerraBoundError> {
        use crate::error::TerraBoundError;
        use geo::Area;
        let invalid = |message: &str| TerraBoundError::DataFormat(message.into());
        for ring in std::iter::once(&self.exterior).chain(self.interiors.iter()) {
            if ring.points.len() < 4 || ring.points.first() != ring.points.last() {
                return Err(invalid(
                    "Ring must have at least four points and be explicitly closed",
                ));
            }
            let mut d0: Option<(u64, u64)> = None;
            let mut d1: Option<(u64, u64)> = None;
            let mut has_three = false;
            for point in &ring.points {
                if !point.x.is_finite()
                    || !point.y.is_finite()
                    || point.x.abs() > 180.0
                    || point.y.abs() > 90.0
                {
                    return Err(invalid("Coordinate outside finite WGS84 range"));
                }
                if !has_three {
                    let key = (
                        if point.x == 0.0 { 0 } else { point.x.to_bits() },
                        if point.y == 0.0 { 0 } else { point.y.to_bits() },
                    );
                    match (d0, d1) {
                        (None, _) => d0 = Some(key),
                        (Some(k0), None) if k0 != key => d1 = Some(key),
                        (Some(k0), Some(k1)) if k0 != key && k1 != key => has_three = true,
                        _ => {}
                    }
                }
            }
            if !has_three {
                return Err(invalid("Degenerate ring: fewer than three distinct points"));
            }
            if ring
                .points
                .windows(2)
                .any(|edge| (edge[1].x - edge[0].x).abs() > 180.0)
            {
                return Err(invalid(
                    "Unsplit antimeridian geometry is unsupported; split it before ingestion",
                ));
            }
        }
        let geo_poly = self.as_geo();
        if geo_poly.unsigned_area() <= 0.0 {
            return Err(invalid("Zero polygon area"));
        }
        Ok(geo_poly)
    }

    pub(crate) fn validate_single_to_geo(
        &self,
    ) -> Result<geo_types::Polygon<f64>, crate::error::TerraBoundError> {
        let geo_poly = self.validate_rings_and_area()?;
        crate::validation::polygon_valid(&geo_poly).map_err(|e| {
            crate::error::TerraBoundError::DataFormat(format!("Invalid topology: {e}"))
        })?;
        Ok(geo_poly)
    }
}

/// MultiPolygon containing one or more Polygons
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultiPolygon {
    pub polygons: Vec<Polygon>,
}

impl MultiPolygon {
    /// Fail closed before geo-types can auto-close rings or alter source topology.
    pub fn validate(&self) -> Result<(), crate::error::TerraBoundError> {
        use crate::error::TerraBoundError;
        if self.polygons.is_empty() {
            return Err(TerraBoundError::DataFormat("Empty multipolygon".into()));
        }
        let mut geo_polys = Vec::with_capacity(self.polygons.len());
        for polygon in &self.polygons {
            geo_polys.push(polygon.validate_rings_and_area()?);
        }
        let geometry = geo_types::MultiPolygon(geo_polys);
        crate::validation::check(&geometry)
            .map_err(|e| TerraBoundError::DataFormat(format!("Invalid topology: {e}")))
    }
    pub fn new(polygons: Vec<Polygon>) -> Self {
        Self { polygons }
    }

    pub fn to_geojson_coords(&self) -> Vec<Vec<Vec<[f64; 2]>>> {
        self.polygons
            .iter()
            .map(|p| p.to_geojson_coords())
            .collect()
    }

    pub fn to_geojson_value(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "MultiPolygon",
            "coordinates": self.to_geojson_coords()
        })
    }

    pub fn bbox(&self) -> BBox {
        if self.polygons.is_empty() {
            return BBox::new(0.0, 0.0, 0.0, 0.0);
        }
        let mut b = self.polygons[0].bbox();
        for poly in &self.polygons[1..] {
            b.expand_by_bbox(&poly.bbox());
        }
        b
    }

    pub fn contains_point(&self, p: Point) -> bool {
        for poly in &self.polygons {
            if poly.contains_point(p) {
                return true;
            }
        }
        false
    }

    pub fn distance_to_point_meters(&self, p: Point) -> f64 {
        let mut min_d = f64::MAX;
        for poly in &self.polygons {
            let d = poly.distance_to_point_meters(p);
            if d < min_d {
                min_d = d;
            }
        }
        min_d
    }

    pub fn centroid(&self) -> Point {
        if self.polygons.is_empty() {
            return Point::new(0.0, 0.0);
        }
        if self.polygons.len() == 1 {
            return self.polygons[0].centroid();
        }
        // Net area includes holes and is independent of how components are partitioned.
        let mut sum_x = 0.0;
        let mut sum_y = 0.0;
        let mut area = 0.0;
        for poly in &self.polygons {
            let (c, weight) = poly.centroid_and_area();
            area += weight;
            sum_x += c.x * weight;
            sum_y += c.y * weight;
        }
        if area == 0.0 {
            return self.polygons[0].centroid();
        }
        Point::new(sum_x / area, sum_y / area)
    }
}

/// Great-circle Haversine distance in meters between two coordinates
pub fn haversine_distance_meters(p1: Point, p2: Point) -> f64 {
    let lat1_rad = p1.y.to_radians();
    let lat2_rad = p2.y.to_radians();
    let d_lat = (p2.y - p1.y).to_radians();
    let d_lon = (p2.x - p1.x).to_radians();

    let a =
        (d_lat / 2.0).sin().powi(2) + lat1_rad.cos() * lat2_rad.cos() * (d_lon / 2.0).sin().powi(2);
    let a = a.clamp(0.0, 1.0);
    let c = 2.0 * a.sqrt().atan2((1.0 - a).sqrt());
    EARTH_RADIUS_METERS * c
}

/// Flat degree approximation distance from point to segment
fn point_to_segment_dist_deg(p: Point, a: Point, b: Point) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-14 {
        let dpx = p.x - a.x;
        let dpy = p.y - a.y;
        return (dpx * dpx + dpy * dpy).sqrt();
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = a.x + t * dx;
    let proj_y = a.y + t * dy;
    let dpx = p.x - proj_x;
    let dpy = p.y - proj_y;
    (dpx * dpx + dpy * dpy).sqrt()
}

/// Shortest distance in meters from point p to line segment ab
pub fn point_to_segment_distance_meters(p: Point, a: Point, b: Point) -> f64 {
    let mid_lat_rad = p.y.to_radians();
    let cos_lat = mid_lat_rad.cos().abs().max(0.01);

    let ax = (a.x - p.x) * cos_lat;
    let ay = a.y - p.y;
    let bx = (b.x - p.x) * cos_lat;
    let by = b.y - p.y;

    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;

    let (closest_lon, closest_lat) = if len_sq < 1e-14 {
        (a.x, a.y)
    } else {
        let t = (-(ax * dx + ay * dy) / len_sq).clamp(0.0, 1.0);
        (a.x + t * (b.x - a.x), a.y + t * (b.y - a.y))
    };

    haversine_distance_meters(p, Point::new(closest_lon, closest_lat))
}
