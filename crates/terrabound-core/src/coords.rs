use crate::error::TerraBoundError;
use crate::geom::{BBox, Point};
use serde::{Deserialize, Serialize};

/// Coordinate reference system / projection type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CoordType {
    /// WGS-84 standard GPS coordinates (EPSG:4326)
    #[default]
    Wgs84,
    /// China Geodetic Coordinate System 2000 (EPSG:4490)
    Cgcs2000,
    /// GCJ-02 (Mars Coordinates), standard in mainland China (Amap, Tencent, Google China)
    Gcj02,
    /// BD-09 (Baidu Coordinates), used by Baidu Maps
    Bd09,
}

impl CoordType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Wgs84 => "wgs84",
            Self::Cgcs2000 => "cgcs2000",
            Self::Gcj02 => "gcj02",
            Self::Bd09 => "bd09",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, TerraBoundError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "wgs84" => Ok(Self::Wgs84),
            "cgcs2000" => Ok(Self::Cgcs2000),
            "gcj02" => Ok(Self::Gcj02),
            "bd09" => Ok(Self::Bd09),
            _ => Err(TerraBoundError::InvalidOption(format!(
                "Unsupported coord_type '{}': expected wgs84, cgcs2000, gcj02, or bd09",
                raw.trim()
            ))),
        }
    }

    pub fn epsg_code(&self) -> Option<i32> {
        match self {
            Self::Wgs84 => Some(4326),
            Self::Cgcs2000 => Some(4490),
            Self::Gcj02 | Self::Bd09 => None,
        }
    }

    pub fn geojson_crs_name(&self) -> Option<&'static str> {
        match self {
            Self::Cgcs2000 => Some("EPSG:4490"),
            Self::Wgs84 | Self::Gcj02 | Self::Bd09 => None,
        }
    }

    pub fn is_geographic_datum(&self) -> bool {
        matches!(self, Self::Wgs84 | Self::Cgcs2000)
    }
}

pub(crate) fn parse_geojson_crs_name(name: &str) -> Option<CoordType> {
    match name.trim().to_ascii_lowercase().as_str() {
        "epsg:4326"
        | "urn:ogc:def:crs:ogc:1.3:crs84"
        | "urn:ogc:def:crs:epsg::4326"
        | "ogc:crs84" => Some(CoordType::Wgs84),
        "epsg:4490" | "urn:ogc:def:crs:epsg::4490" => Some(CoordType::Cgcs2000),
        _ => None,
    }
}

pub(crate) fn parse_fgb_crs(crs: Option<flatgeobuf::Crs<'_>>) -> Option<CoordType> {
    let crs = crs?;
    if !crs.org().is_none_or(|o| o.eq_ignore_ascii_case("EPSG")) {
        return None;
    }
    match crs.code() {
        4326 => Some(CoordType::Wgs84),
        4490 => Some(CoordType::Cgcs2000),
        _ => None,
    }
}

const PI: f64 = std::f64::consts::PI;
const X_PI: f64 = PI * 3000.0 / 180.0;
const EARTH_A: f64 = 6378245.0; // Krasovsky 1940 semi-major axis
const EARTH_EE: f64 = 0.006_693_421_622_965_943; // Krasovsky 1940 eccentricity squared

/// Validates that longitude and latitude are in valid ranges [-180, 180] and [-90, 90]
pub fn validate_coord(lon: f64, lat: f64) -> Result<(), TerraBoundError> {
    if lon.is_nan() || lat.is_nan() || lon.is_infinite() || lat.is_infinite() {
        return Err(TerraBoundError::InvalidCoordinate {
            lon,
            lat,
            reason: "Coordinate contains NaN or Infinity".to_string(),
        });
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err(TerraBoundError::InvalidCoordinate {
            lon,
            lat,
            reason: format!("Longitude {} is out of range [-180, 180]", lon),
        });
    }
    if !(-90.0..=90.0).contains(&lat) {
        return Err(TerraBoundError::InvalidCoordinate {
            lon,
            lat,
            reason: format!("Latitude {} is out of range [-90, 90]", lat),
        });
    }
    Ok(())
}

/// Checks if a coordinate is outside the mainland China territory.
/// Points outside China do not use GCJ-02 encryption.
pub fn is_out_of_china(lon: f64, lat: f64) -> bool {
    !(72.004..=137.8347).contains(&lon) || !(0.8293..=55.8271).contains(&lat)
}

fn transform_lat(x: f64, y: f64) -> f64 {
    let mut ret = -100.0 + 2.0 * x + 3.0 * y + 0.2 * y * y + 0.1 * x * y + 0.2 * x.abs().sqrt();
    ret += (20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0 / 3.0;
    ret += (20.0 * (y * PI).sin() + 40.0 * (y / 3.0 * PI).sin()) * 2.0 / 3.0;
    ret += (160.0 * (y / 12.0 * PI).sin() + 320.0 * (y * PI / 30.0).sin()) * 2.0 / 3.0;
    ret
}

fn transform_lon(x: f64, y: f64) -> f64 {
    let mut ret = 300.0 + x + 2.0 * y + 0.1 * x * x + 0.1 * x * y + 0.1 * x.abs().sqrt();
    ret += (20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0 / 3.0;
    ret += (20.0 * (x * PI).sin() + 40.0 * (x / 3.0 * PI).sin()) * 2.0 / 3.0;
    ret += (150.0 * (x / 12.0 * PI).sin() + 300.0 * (x / 30.0 * PI).sin()) * 2.0 / 3.0;
    ret
}

fn delta(lon: f64, lat: f64) -> (f64, f64) {
    let d_lat = transform_lat(lon - 105.0, lat - 35.0);
    let d_lon = transform_lon(lon - 105.0, lat - 35.0);
    let rad_lat = lat / 180.0 * PI;
    let mut magic = rad_lat.sin();
    magic = 1.0 - EARTH_EE * magic * magic;
    let sqrt_magic = magic.sqrt();
    let d_lat = (d_lat * 180.0) / ((EARTH_A * (1.0 - EARTH_EE)) / (magic * sqrt_magic) * PI);
    let d_lon = (d_lon * 180.0) / (EARTH_A / sqrt_magic * rad_lat.cos() * PI);
    (d_lon, d_lat)
}

/// Convert WGS-84 coordinate to GCJ-02 (Mars Coordinate)
pub fn wgs84_to_gcj02(lon: f64, lat: f64) -> (f64, f64) {
    if is_out_of_china(lon, lat) {
        return (lon, lat);
    }
    let (d_lon, d_lat) = delta(lon, lat);
    (lon + d_lon, lat + d_lat)
}

/// Convert GCJ-02 to WGS-84 coordinate using exact numerical iteration
pub fn gcj02_to_wgs84(lon: f64, lat: f64) -> (f64, f64) {
    if is_out_of_china(lon, lat) {
        return (lon, lat);
    }
    let (mut wgs_lon, mut wgs_lat) = (lon, lat);
    for _ in 0..6 {
        let (d_lon, d_lat) = delta(wgs_lon, wgs_lat);
        let cur_gcj_lon = wgs_lon + d_lon;
        let cur_gcj_lat = wgs_lat + d_lat;
        let diff_lon = cur_gcj_lon - lon;
        let diff_lat = cur_gcj_lat - lat;
        if diff_lon.abs() < 1e-9 && diff_lat.abs() < 1e-9 {
            break;
        }
        wgs_lon -= diff_lon;
        wgs_lat -= diff_lat;
    }
    (wgs_lon, wgs_lat)
}

/// Convert WGS-84 coordinate to CGCS2000 (EPSG:4490).
/// At administrative boundary / geocoding scale, WGS-84 and CGCS2000 agree to sub-decimeter precision.
#[inline]
pub fn wgs84_to_cgcs2000(lon: f64, lat: f64) -> (f64, f64) {
    (lon, lat)
}

/// Convert CGCS2000 (EPSG:4490) coordinate to WGS-84 (EPSG:4326).
#[inline]
pub fn cgcs2000_to_wgs84(lon: f64, lat: f64) -> (f64, f64) {
    (lon, lat)
}

/// Convert BD-09 to GCJ-02
pub fn bd09_to_gcj02(lon: f64, lat: f64) -> (f64, f64) {
    let x = lon - 0.0065;
    let y = lat - 0.006;
    let z = (x * x + y * y).sqrt() - 0.00002 * (y * X_PI).sin();
    let theta = y.atan2(x) - 0.000003 * (x * X_PI).cos();
    let gcj_lon = z * theta.cos();
    let gcj_lat = z * theta.sin();
    (gcj_lon, gcj_lat)
}

/// Convert GCJ-02 to BD-09
pub fn gcj02_to_bd09(lon: f64, lat: f64) -> (f64, f64) {
    let z = (lon * lon + lat * lat).sqrt() + 0.00002 * (lat * X_PI).sin();
    let theta = lat.atan2(lon) + 0.000003 * (lon * X_PI).cos();
    let bd_lon = z * theta.cos() + 0.0065;
    let bd_lat = z * theta.sin() + 0.006;
    (bd_lon, bd_lat)
}

/// Convert BD-09 to WGS-84
pub fn bd09_to_wgs84(lon: f64, lat: f64) -> (f64, f64) {
    let (gcj_lon, gcj_lat) = bd09_to_gcj02(lon, lat);
    gcj02_to_wgs84(gcj_lon, gcj_lat)
}

/// Convert WGS-84 to BD-09
pub fn wgs84_to_bd09(lon: f64, lat: f64) -> (f64, f64) {
    let (gcj_lon, gcj_lat) = wgs84_to_gcj02(lon, lat);
    gcj02_to_bd09(gcj_lon, gcj_lat)
}

/// Normalizes any input coordinate to standard WGS-84
pub fn normalize_to_wgs84(
    lon: f64,
    lat: f64,
    coord_type: CoordType,
) -> Result<(f64, f64), TerraBoundError> {
    validate_coord(lon, lat)?;
    let (wgs_lon, wgs_lat) = match coord_type {
        CoordType::Wgs84 => (lon, lat),
        CoordType::Cgcs2000 => cgcs2000_to_wgs84(lon, lat),
        CoordType::Gcj02 => gcj02_to_wgs84(lon, lat),
        CoordType::Bd09 => bd09_to_wgs84(lon, lat),
    };
    validate_coord(wgs_lon, wgs_lat)?;
    Ok((wgs_lon, wgs_lat))
}

/// Converts a validated WGS-84 coordinate to the requested target coordinate system.
pub fn from_wgs84(
    lon: f64,
    lat: f64,
    coord_type: CoordType,
) -> Result<(f64, f64), TerraBoundError> {
    validate_coord(lon, lat)?;
    let (out_lon, out_lat) = match coord_type {
        CoordType::Wgs84 => (lon, lat),
        CoordType::Cgcs2000 => wgs84_to_cgcs2000(lon, lat),
        CoordType::Gcj02 => wgs84_to_gcj02(lon, lat),
        CoordType::Bd09 => wgs84_to_bd09(lon, lat),
    };
    if !out_lon.is_finite() || !out_lat.is_finite() {
        return Err(TerraBoundError::InvalidCoordinate {
            lon: out_lon,
            lat: out_lat,
            reason: "Transformed coordinate is not finite".to_string(),
        });
    }
    Ok((out_lon, out_lat))
}

/// Converts a coordinate between any two supported coordinate systems.
pub fn convert_coord(
    lon: f64,
    lat: f64,
    from: CoordType,
    to: CoordType,
) -> Result<(f64, f64), TerraBoundError> {
    validate_coord(lon, lat)?;
    match (from, to) {
        (a, b) if a == b => Ok((lon, lat)),
        (CoordType::Wgs84, CoordType::Cgcs2000) | (CoordType::Cgcs2000, CoordType::Wgs84) => {
            Ok((lon, lat))
        }
        (CoordType::Gcj02, CoordType::Bd09) => Ok(gcj02_to_bd09(lon, lat)),
        (CoordType::Bd09, CoordType::Gcj02) => Ok(bd09_to_gcj02(lon, lat)),
        _ => {
            let (wgs_lon, wgs_lat) = normalize_to_wgs84(lon, lat, from)?;
            from_wgs84(wgs_lon, wgs_lat, to)
        }
    }
}

#[inline]
pub(crate) fn transform_point_from_wgs84(point: Point, coord_type: CoordType) -> [f64; 2] {
    let (x, y) = match coord_type {
        CoordType::Wgs84 | CoordType::Cgcs2000 => (point.x, point.y),
        CoordType::Gcj02 => wgs84_to_gcj02(point.x, point.y),
        CoordType::Bd09 => wgs84_to_bd09(point.x, point.y),
    };
    [x, y]
}

fn validate_geographic_bbox(bbox: BBox) -> Result<(), TerraBoundError> {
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
            "Invalid bbox: expected finite [min_lon, min_lat, max_lon, max_lat] within [-180, 180] x [-90, 90]".into(),
        ));
    }
    Ok(())
}

/// Normalizes an input bounding box from `coord_type` into WGS-84.
pub fn normalize_bbox_to_wgs84(bbox: BBox, coord_type: CoordType) -> Result<BBox, TerraBoundError> {
    validate_geographic_bbox(bbox)?;
    match coord_type {
        CoordType::Wgs84 | CoordType::Cgcs2000 => Ok(bbox),
        CoordType::Gcj02 | CoordType::Bd09 => {
            let corners = [
                (bbox.min_x, bbox.min_y),
                (bbox.min_x, bbox.max_y),
                (bbox.max_x, bbox.min_y),
                (bbox.max_x, bbox.max_y),
            ];
            let mut out: Option<BBox> = None;
            for (lon, lat) in corners {
                let (wx, wy) = normalize_to_wgs84(lon, lat, coord_type)?;
                let p = Point::new(wx, wy);
                match &mut out {
                    Some(b) => b.expand_to_include(p),
                    None => out = Some(BBox::from_point(p)),
                }
            }
            Ok(out.expect("4 corners always produce a bbox"))
        }
    }
}

/// Transforms a WGS-84 bounding box into the target `coord_type`.
pub fn transform_bbox_from_wgs84(bbox: BBox, coord_type: CoordType) -> BBox {
    match coord_type {
        CoordType::Wgs84 | CoordType::Cgcs2000 => bbox,
        CoordType::Gcj02 | CoordType::Bd09 => {
            let corners = [
                Point::new(bbox.min_x, bbox.min_y),
                Point::new(bbox.min_x, bbox.max_y),
                Point::new(bbox.max_x, bbox.min_y),
                Point::new(bbox.max_x, bbox.max_y),
            ];
            let mut out: Option<BBox> = None;
            for corner in corners {
                let [tx, ty] = transform_point_from_wgs84(corner, coord_type);
                let p = Point::new(tx, ty);
                match &mut out {
                    Some(b) => b.expand_to_include(p),
                    None => out = Some(BBox::from_point(p)),
                }
            }
            out.expect("4 corners always produce a bbox")
        }
    }
}
