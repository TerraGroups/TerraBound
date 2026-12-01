use std::ffi::CStr;
use std::os::raw::c_char;
use terrabound_core::{
    BoundaryQuery, InMemoryEngine, MmapEngine, ResolveOptions, TerraBoundEngine, TerraBoundError,
};

pub struct TbEngineWrapper {
    engine: TerraBoundEngine,
}
pub const TB_ABI_VERSION: u32 = 1;

/// Complete SDK-owned UTF-8 JSON, independent of the originating engine's lifetime.
pub struct TbJson {
    bytes: Vec<u8>,
}

#[no_mangle]
pub extern "C" fn tb_abi_version() -> u32 {
    TB_ABI_VERSION
}

/// Caller owns one opaque handle. Close only after all concurrent queries finish.
///
/// # Safety
/// A non-null path must point to a readable NUL-terminated string for this call.
#[no_mangle]
pub unsafe extern "C" fn tb_engine_open_in_memory(path: *const c_char) -> *mut TbEngineWrapper {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let Ok(path) = CStr::from_ptr(path).to_str() else {
        return std::ptr::null_mut();
    };
    match InMemoryEngine::open(path) {
        Ok(engine) => Box::into_raw(Box::new(TbEngineWrapper {
            engine: engine.into(),
        })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Open a validated immutable release in in-memory mode.
///
/// # Safety
/// A non-null path must point to a readable NUL-terminated string for this call.
#[no_mangle]
pub unsafe extern "C" fn tb_engine_open_in_memory_release(
    path: *const c_char,
) -> *mut TbEngineWrapper {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let Ok(path) = CStr::from_ptr(path).to_str() else {
        return std::ptr::null_mut();
    };
    match InMemoryEngine::open_release(path) {
        Ok(engine) => Box::into_raw(Box::new(TbEngineWrapper {
            engine: engine.into(),
        })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Open a builder-validated read-only FGB via mmap; index names and decode geometries on demand.
/// The source must stay immutable until the handle is closed.
///
/// # Safety
/// A non-null path must point to a readable NUL-terminated UTF-8 string for this call.
#[no_mangle]
pub unsafe extern "C" fn tb_engine_open_mmap(path: *const c_char) -> *mut TbEngineWrapper {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let Ok(path) = CStr::from_ptr(path).to_str() else {
        return std::ptr::null_mut();
    };
    match MmapEngine::open(path) {
        Ok(engine) => Box::into_raw(Box::new(TbEngineWrapper {
            engine: TerraBoundEngine::Mmap(engine),
        })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Verify an immutable release and open its FGB via mmap with bundled languages.
///
/// # Safety
/// A non-null path must be a readable NUL-terminated UTF-8 manifest path.
#[no_mangle]
pub unsafe extern "C" fn tb_engine_open_mmap_release(path: *const c_char) -> *mut TbEngineWrapper {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let Ok(path) = CStr::from_ptr(path).to_str() else {
        return std::ptr::null_mut();
    };
    match MmapEngine::open_release(path) {
        Ok(engine) => Box::into_raw(Box::new(TbEngineWrapper {
            engine: TerraBoundEngine::Mmap(engine),
        })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// ABI 2 uses complete JSON with required-size negotiation, never truncated identities.
///
/// # Safety
/// The engine must be live for the entire call. Non-null options must be a readable
/// NUL-terminated string. Required must be aligned and writable; output must be
/// writable for capacity bytes. Buffers must not overlap or be shared by queries.
#[no_mangle]
pub unsafe extern "C" fn tb_resolve_json(
    engine: *const TbEngineWrapper,
    lon: f64,
    lat: f64,
    options: *const c_char,
    output: *mut c_char,
    capacity: usize,
    required: *mut usize,
) -> i32 {
    if !output.is_null() && capacity > 0 {
        *output = 0;
    }
    if required.is_null() {
        return -1;
    }
    *required = 0;
    if engine.is_null() || (output.is_null() && capacity != 0) {
        return -1;
    }
    let options = if options.is_null() {
        ResolveOptions::default()
    } else {
        let Ok(text) = CStr::from_ptr(options).to_str() else {
            return -2;
        };
        let Ok(options) = serde_json::from_str::<ResolveOptions>(text) else {
            return -2;
        };
        options
    };
    let result = match (*engine).engine.resolve(lon, lat, &options) {
        Ok(value) => value,
        Err(_) => return -2,
    };
    let Ok(mut bytes) = serde_json::to_vec(&result) else {
        return -3;
    };
    bytes.push(0);
    *required = bytes.len();
    if capacity < bytes.len() {
        return 1;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output.cast::<u8>(), bytes.len());
    0
}

/// Synchronous boundary SDK: one query returns the complete owned FeatureCollection.
/// NULL or {} selects all loaded records. No pagination, preview, or size probe.
///
/// # Safety
/// Engine must be live. Query must be NULL or a readable NUL-terminated UTF-8 string.
/// Result must be aligned, writable, and must not hold an unreleased result.
#[no_mangle]
pub unsafe extern "C" fn tb_boundary_json(
    engine: *const TbEngineWrapper,
    query: *const c_char,
    result: *mut *mut TbJson,
) -> i32 {
    if result.is_null() {
        return -1;
    }
    *result = std::ptr::null_mut();
    if engine.is_null() {
        return -1;
    }
    let query = if query.is_null() {
        None
    } else {
        let Ok(text) = CStr::from_ptr(query).to_str() else {
            return -2;
        };
        let Ok(query) = serde_json::from_str::<BoundaryQuery>(text) else {
            return -2;
        };
        Some(query)
    };
    let mut bytes = match (*engine).engine.boundary_geojson(query.as_ref()) {
        Ok(bytes) => bytes,
        Err(TerraBoundError::InvalidOption(_)) => return -2,
        Err(TerraBoundError::Io(error)) if error.kind() == std::io::ErrorKind::OutOfMemory => {
            return -4
        }
        Err(TerraBoundError::Json(error))
            if error.io_error_kind() == Some(std::io::ErrorKind::OutOfMemory) =>
        {
            return -4
        }
        Err(_) => return -3,
    };
    bytes.push(0);
    *result = Box::into_raw(Box::new(TbJson { bytes }));
    0
}

/// Returns the complete NUL-terminated UTF-8 data, never a partial page.
///
/// # Safety
/// Result must be NULL or a live SDK result; the returned pointer is borrowed until free.
#[no_mangle]
pub unsafe extern "C" fn tb_json_data(result: *const TbJson) -> *const c_char {
    if result.is_null() {
        std::ptr::null()
    } else {
        (*result).bytes.as_ptr().cast()
    }
}

/// UTF-8 byte length excluding NUL. NULL returns zero.
///
/// # Safety
/// Result must be NULL or a live SDK result.
#[no_mangle]
pub unsafe extern "C" fn tb_json_length(result: *const TbJson) -> usize {
    if result.is_null() {
        0
    } else {
        (*result).bytes.len() - 1
    }
}

/// Releases a complete SDK-owned result; do not use the C allocator on it.
///
/// # Safety
/// Result must be NULL or a live SDK result and must be freed exactly once.
#[no_mangle]
pub unsafe extern "C" fn tb_json_free(result: *mut TbJson) {
    if !result.is_null() {
        drop(Box::from_raw(result));
    }
}

/// Dynamically adjust the LRU geometry cache budget in bytes for an mmap engine.
/// Returns 0 on success, 1 if the engine is in-memory (no-op), or -1 if engine is NULL.
///
/// # Safety
/// Engine must be NULL or a live handle returned by an open function.
#[no_mangle]
pub unsafe extern "C" fn tb_engine_set_cache_budget_bytes(
    engine: *const TbEngineWrapper,
    bytes: usize,
) -> i32 {
    if engine.is_null() {
        return -1;
    }
    if (*engine).engine.set_cache_budget_bytes(bytes) {
        0
    } else {
        1
    }
}

/// Release a handle once all queries have finished.
///
/// # Safety
/// A non-null engine must have been returned by an open function and not closed.
#[no_mangle]
pub unsafe extern "C" fn tb_engine_close(engine: *mut TbEngineWrapper) {
    if !engine.is_null() {
        drop(Box::from_raw(engine));
    }
}

#[no_mangle]
pub extern "C" fn tb_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use terrabound_core::*;
    #[test]
    fn one_sdk_call_returns_all_large_original_boundaries_and_owns_its_bytes() {
        let template =
            InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
                .unwrap()
                .features()[0]
                .clone();
        let records: Vec<_> = (0..512)
            .map(|i| {
                let mut record = template.clone();
                record.stable_id = format!("precise_{i:04}");
                let adm3 = record.adm3.as_mut().unwrap();
                adm3.stable_id = record.stable_id.clone();
                adm3.code = format!("precise-{i}");
                adm3.name.zh = "边界".repeat(650);
                adm3.name.en = "x".repeat(3900);
                let mut points: Vec<_> = (0..128)
                    .map(|j| {
                        let a = j as f64 * std::f64::consts::TAU / 128.0;
                        Point::new(
                            1.123456789012345 + 0.1 * a.cos(),
                            2.234567890123456 + 0.1 * a.sin(),
                        )
                    })
                    .collect();
                points.push(points[0]);
                record.geometry = MultiPolygon::new(vec![Polygon::new(Ring::new(points), vec![])]);
                if i == 0 {
                    let square = |x: f64, y: f64| {
                        Ring::new(vec![
                            Point::new(x, y),
                            Point::new(x + 0.001, y),
                            Point::new(x + 0.001, y + 0.001),
                            Point::new(x, y + 0.001),
                            Point::new(x, y),
                        ])
                    };
                    record.geometry.polygons[0]
                        .interiors
                        .push(square(1.12, 2.23));
                    record.geometry.polygons.push(Polygon::new(
                        square(4.123456789012345, 4.234567890123456),
                        vec![],
                    ));
                }
                record
            })
            .collect();
        let engine = Box::into_raw(Box::new(TbEngineWrapper {
            engine: InMemoryEngine::from_features(records.clone())
                .unwrap()
                .into(),
        }));
        unsafe {
            let mut result = std::ptr::null_mut();
            // Exactly one query: no size probe, continuation token, callback or retry.
            assert_eq!(tb_boundary_json(engine, std::ptr::null(), &mut result), 0);
            let length = tb_json_length(result);
            assert!(length > 4 * 1024 * 1024);
            assert_eq!(
                CStr::from_ptr(tb_json_data(result)).to_bytes().len(),
                length
            );
            for query in [r#"{"contry":"FR"}"#, r#"{"adm0":" "}"#, "{", "null"] {
                let query = std::ffi::CString::new(query).unwrap();
                let mut failed = std::ptr::null_mut();
                assert_eq!(tb_boundary_json(engine, query.as_ptr(), &mut failed), -2);
                assert!(failed.is_null());
            }
            let query = std::ffi::CString::new(r#"{"adm0":"US"}"#).unwrap();
            let mut empty = std::ptr::null_mut();
            assert_eq!(tb_boundary_json(engine, query.as_ptr(), &mut empty), 0);
            let value: serde_json::Value =
                serde_json::from_slice(CStr::from_ptr(tb_json_data(empty)).to_bytes()).unwrap();
            assert_eq!(value["numberReturned"], 0);
            tb_json_free(empty);
            let invalid_utf8 = std::ffi::CString::new(vec![0xff]).unwrap();
            let mut failed = std::ptr::null_mut();
            assert_eq!(
                tb_boundary_json(engine, invalid_utf8.as_ptr(), &mut failed),
                -2
            );
            assert!(failed.is_null());
            assert_eq!(
                tb_boundary_json(std::ptr::null(), std::ptr::null(), &mut failed),
                -1
            );
            assert_eq!(
                tb_boundary_json(engine, std::ptr::null(), std::ptr::null_mut()),
                -1
            );
            tb_engine_close(engine);
            // The single complete result remains valid without the originating engine.
            let bytes = std::slice::from_raw_parts(tb_json_data(result).cast::<u8>(), length);
            let json: serde_json::Value = serde_json::from_slice(bytes).unwrap();
            assert_eq!(json["type"], "FeatureCollection");
            assert_eq!(json["numberReturned"], 512);
            let features = json["features"].as_array().unwrap();
            assert_eq!(features.len(), 512);
            let mut vertices = 0;
            for (expected, actual) in records.iter().zip(features) {
                assert_eq!(actual["id"], expected.stable_id);
                let polygons = actual["geometry"]["coordinates"].as_array().unwrap();
                assert_eq!(polygons.len(), expected.geometry.polygons.len());
                for (expected, actual) in expected.geometry.polygons.iter().zip(polygons) {
                    let rings = actual.as_array().unwrap();
                    assert_eq!(rings.len(), expected.interiors.len() + 1);
                    for (expected, actual) in std::iter::once(&expected.exterior)
                        .chain(&expected.interiors)
                        .zip(rings)
                    {
                        let points = actual.as_array().unwrap();
                        assert_eq!(points.len(), expected.points.len());
                        for (p, q) in expected.points.iter().zip(points) {
                            assert_eq!(p.x.to_bits(), q[0].as_f64().unwrap().to_bits());
                            assert_eq!(p.y.to_bits(), q[1].as_f64().unwrap().to_bits());
                            vertices += 1;
                        }
                    }
                }
            }
            assert!(vertices > 50_000);
            tb_json_free(result);
            assert!(tb_json_data(std::ptr::null()).is_null());
            assert_eq!(tb_json_length(std::ptr::null()), 0);
            tb_json_free(std::ptr::null_mut());
        }
    }

    #[test]
    fn size_negotiation_preserves_full_unicode_and_clears_failures() {
        let geometry = MultiPolygon::new(vec![Polygon::new(
            Ring::new(vec![
                Point::new(0., 0.),
                Point::new(1., 0.),
                Point::new(1., 1.),
                Point::new(0., 1.),
                Point::new(0., 0.),
            ]),
            vec![],
        )]);
        let name = "县🗺️".repeat(100);
        let f = FeatureRecord {
            id: 1,
            stable_id: "long".into(),
            source_id: "test".into(),
            adm0: AdminUnit::new("FR", LocalizedName::new("法国", "France")),
            adm1: None,
            adm2: None,
            adm3: Some(AdminUnit::new(
                "x".repeat(100),
                LocalizedName::new(&name, &name),
            )),
            adm4: None,
            bbox: geometry.bbox(),
            centroid: geometry.centroid(),
            geometry,
        };
        let engine = TbEngineWrapper {
            engine: InMemoryEngine::from_features(vec![f]).unwrap().into(),
        };
        let mut required = 0;
        unsafe {
            assert_eq!(
                tb_resolve_json(
                    &engine,
                    0.5,
                    0.5,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                    &mut required
                ),
                1
            );
            let capacity = required + 32;
            let mut bytes = vec![42u8; capacity + 1];
            assert_eq!(
                tb_resolve_json(
                    &engine,
                    0.5,
                    0.5,
                    std::ptr::null(),
                    bytes.as_mut_ptr().cast(),
                    capacity,
                    &mut required
                ),
                0
            );
            let json: serde_json::Value = serde_json::from_slice(&bytes[..required - 1]).unwrap();
            assert_eq!(json["adm3"]["name"]["zh"], name);
            assert_eq!(json["adm3"]["code"], "x".repeat(100));
            assert_eq!(bytes[capacity], 42);
            assert_eq!(
                tb_resolve_json(
                    &engine,
                    200.,
                    0.5,
                    std::ptr::null(),
                    bytes.as_mut_ptr().cast(),
                    capacity,
                    &mut required
                ),
                -2
            );
            assert_eq!(bytes[0], 0);
            assert_eq!(required, 0);
        }
    }
}
