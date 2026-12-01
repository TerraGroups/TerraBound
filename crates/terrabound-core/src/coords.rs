use crate::error::TerraBoundError;
use serde::{Deserialize, Serialize};

/// Coordinate reference system / projection type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CoordType {
    /// WGS-84 standard GPS coordinates (EPSG:4326)
    #[default]
    Wgs84,
    /// GCJ-02 (Mars Coordinates), standard in mainland China (Amap, Tencent, Google China)
    Gcj02,
    /// BD-09 (Baidu Coordinates), used by Baidu Maps
    Bd09,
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

/// Convert BD-09 to WGS-84
pub fn bd09_to_wgs84(lon: f64, lat: f64) -> (f64, f64) {
    let (gcj_lon, gcj_lat) = bd09_to_gcj02(lon, lat);
    gcj02_to_wgs84(gcj_lon, gcj_lat)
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
        CoordType::Gcj02 => gcj02_to_wgs84(lon, lat),
        CoordType::Bd09 => bd09_to_wgs84(lon, lat),
    };
    validate_coord(wgs_lon, wgs_lat)?;
    Ok((wgs_lon, wgs_lat))
}
