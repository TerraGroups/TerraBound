use crate::engine::{
    decode_fgb_geometry, fgb_error, validate_geometries_parallel, validate_record_metadata,
    CanonicalProperties, IDENTITY_SCHEMA, SCHEMA_VERSION,
};
use crate::{AdminUnit, CoordType, FeatureRecord, InMemoryEngine, TerraBoundError};
use flatgeobuf::FallibleStreamingIterator;
use geozero::{ColumnValue, FeatureProcessor, FeatureProperties, GeomProcessor, PropertyProcessor};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

#[derive(Serialize)]
struct FgbProperties<'a> {
    schema_version: u32,
    id: u64,
    stable_id: &'a str,
    source_id: &'a str,
    code: &'a str,
    name: &'a str,
    name_en: &'a str,
    level: u8,
    formatted_address: String,
    formatted_address_en: String,
    adm0: &'a AdminUnit,
    adm1: &'a Option<AdminUnit>,
    adm2: &'a Option<AdminUnit>,
    adm3: &'a Option<AdminUnit>,
    adm4: &'a Option<AdminUnit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    adm5: &'a Option<AdminUnit>,
    centroid: [f64; 2],
}

impl<'a> FgbProperties<'a> {
    fn from_record(record: &'a FeatureRecord) -> Self {
        Self {
            schema_version: crate::engine::SCHEMA_VERSION,
            id: record.id,
            stable_id: &record.stable_id,
            source_id: &record.source_id,
            code: record.primary_code(),
            name: &record.primary_name().zh,
            name_en: &record.primary_name().en,
            level: record.resolved_level(),
            formatted_address: record.formatted_address_zh(),
            formatted_address_en: record.formatted_address_en(),
            adm0: &record.adm0,
            adm1: &record.adm1,
            adm2: &record.adm2,
            adm3: &record.adm3,
            adm4: &record.adm4,
            adm5: &record.adm5,
            centroid: record.centroid.to_geojson_coords(),
        }
    }
}

fn stream_record_to_fgb(
    writer: &mut flatgeobuf::FgbWriter<'_>,
    idx: u64,
    record: &FeatureRecord,
    props_buf: &mut Vec<u8>,
) -> Result<(), TerraBoundError> {
    let fgb_err = |e: geozero::error::GeozeroError| TerraBoundError::FlatGeobuf(e.to_string());
    props_buf.clear();
    serde_json::to_writer(&mut *props_buf, &FgbProperties::from_record(record))?;
    let props_str = std::str::from_utf8(props_buf)
        .map_err(|e| TerraBoundError::DataFormat(format!("Invalid UTF-8 properties: {e}")))?;

    writer.feature_begin(idx).map_err(fgb_err)?;
    writer.properties_begin().map_err(fgb_err)?;
    writer
        .property(0, "properties", &ColumnValue::String(props_str))
        .map_err(fgb_err)?;
    writer.properties_end().map_err(fgb_err)?;

    writer.geometry_begin().map_err(fgb_err)?;
    writer
        .multipolygon_begin(record.geometry.polygons.len(), 0)
        .map_err(fgb_err)?;
    for (p_idx, poly) in record.geometry.polygons.iter().enumerate() {
        writer
            .polygon_begin(false, 1 + poly.interiors.len(), p_idx)
            .map_err(fgb_err)?;
        for (r_idx, ring) in std::iter::once(&poly.exterior)
            .chain(poly.interiors.iter())
            .enumerate()
        {
            writer
                .linestring_begin(false, ring.points.len(), r_idx)
                .map_err(fgb_err)?;
            for (v_idx, pt) in ring.points.iter().enumerate() {
                writer.xy(pt.x, pt.y, v_idx).map_err(fgb_err)?;
            }
            writer.linestring_end(false, r_idx).map_err(fgb_err)?;
        }
        writer.polygon_end(false, p_idx).map_err(fgb_err)?;
    }
    writer.multipolygon_end(0).map_err(fgb_err)?;
    writer.geometry_end().map_err(fgb_err)?;
    writer.feature_end(idx).map_err(fgb_err)?;
    Ok(())
}

#[inline]
fn norm_f64_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0_f64.to_bits()
    } else {
        v.to_bits()
    }
}

fn hash_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hash_opt_str(hasher: &mut Sha256, value: Option<&str>) {
    match value {
        Some(s) => {
            hasher.update([1u8]);
            hash_bytes(hasher, s.as_bytes());
        }
        None => hasher.update([0u8]),
    }
}

fn hash_unit(hasher: &mut Sha256, unit: Option<&AdminUnit>) {
    match unit {
        Some(u) => {
            hasher.update([1u8]);
            hash_bytes(hasher, u.stable_id.as_bytes());
            hash_bytes(hasher, u.code_scheme.as_bytes());
            hash_bytes(hasher, u.code.as_bytes());
            hash_bytes(hasher, u.name.zh.as_bytes());
            hash_bytes(hasher, u.name.en.as_bytes());
            hash_opt_str(hasher, u.name.local.as_deref());
            hash_opt_str(hasher, u.local_type.as_deref());
        }
        None => hasher.update([0u8]),
    }
}

fn hash_ring(hasher: &mut Sha256, ring: &crate::Ring) {
    hasher.update((ring.points.len() as u64).to_le_bytes());
    for pt in &ring.points {
        hasher.update(norm_f64_bits(pt.x).to_le_bytes());
        hasher.update(norm_f64_bits(pt.y).to_le_bytes());
    }
}

fn record_fingerprint(record: &FeatureRecord) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hash_bytes(&mut hasher, record.stable_id.as_bytes());
    hash_bytes(&mut hasher, record.source_id.as_bytes());
    hash_unit(&mut hasher, Some(&record.adm0));
    hash_unit(&mut hasher, record.adm1.as_ref());
    hash_unit(&mut hasher, record.adm2.as_ref());
    hash_unit(&mut hasher, record.adm3.as_ref());
    hash_unit(&mut hasher, record.adm4.as_ref());
    hash_unit(&mut hasher, record.adm5.as_ref());
    for v in [
        record.bbox.min_x,
        record.bbox.min_y,
        record.bbox.max_x,
        record.bbox.max_y,
        record.centroid.x,
        record.centroid.y,
    ] {
        hasher.update(norm_f64_bits(v).to_le_bytes());
    }
    hasher.update((record.geometry.polygons.len() as u64).to_le_bytes());
    for poly in &record.geometry.polygons {
        hash_ring(&mut hasher, &poly.exterior);
        hasher.update((poly.interiors.len() as u64).to_le_bytes());
        for hole in &poly.interiors {
            hash_ring(&mut hasher, hole);
        }
    }
    hasher.finalize().into()
}

fn create_fgb_writer_with_metadata(
    coord_type: CoordType,
    extension_meta: Option<&crate::sidecar::ExtensionMetadata>,
) -> Result<flatgeobuf::FgbWriter<'static>, TerraBoundError> {
    let epsg_code = coord_type
        .epsg_code()
        .expect("geographic datum has EPSG code");
    let meta_str = if let Some(ext) = extension_meta {
        serde_json::to_string(&serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "identity_schema": IDENTITY_SCHEMA,
            "extension": ext,
        }))?
    } else {
        r#"{"schema_version":1,"identity_schema":1}"#.to_string()
    };
    flatgeobuf::FgbWriter::create_with_options(
        "terrabound",
        flatgeobuf::GeometryType::MultiPolygon,
        flatgeobuf::FgbWriterOptions {
            crs: flatgeobuf::FgbCrs {
                org: Some("EPSG"),
                code: epsg_code,
                ..Default::default()
            },
            metadata: Some(&meta_str),
            ..Default::default()
        },
    )
    .map_err(fgb_error)
}

fn stream_features_and_fingerprints(
    writer: &mut flatgeobuf::FgbWriter<'_>,
    features: &[FeatureRecord],
) -> Result<HashMap<String, [u8; 32]>, TerraBoundError> {
    writer
        .dataset_begin(Some("terrabound"))
        .map_err(fgb_error)?;
    let mut props_buf = Vec::with_capacity(1024);
    let mut fingerprints = HashMap::with_capacity(features.len());
    for (idx, record) in features.iter().enumerate() {
        fingerprints.insert(record.stable_id.clone(), record_fingerprint(record));
        stream_record_to_fgb(writer, idx as u64, record, &mut props_buf)?;
    }
    writer.dataset_end().map_err(fgb_error)?;
    Ok(fingerprints)
}

fn verify_staged_fgb_with_fingerprints(
    staged_path: &Path,
    expected_crs: CoordType,
    fingerprints: &mut HashMap<String, [u8; 32]>,
) -> Result<(), TerraBoundError> {
    let expected_total = fingerprints.len();
    let mut reader = BufReader::with_capacity(256 * 1024, File::open(staged_path)?);
    let fgb = flatgeobuf::FgbReader::open(&mut reader).map_err(fgb_error)?;
    let header = fgb.header();
    let geometry_type = header.geometry_type();
    if header.has_z() || header.has_m() || header.has_t() || header.has_tm() {
        return Err(TerraBoundError::DataFormat(
            "Only XY administrative geometry is supported".into(),
        ));
    }
    let decoded_crs = crate::coords::parse_fgb_crs(header.crs())
        .ok_or_else(|| TerraBoundError::DataFormat("FGB requires EPSG:4326 or EPSG:4490".into()))?;
    if decoded_crs != expected_crs {
        return Err(TerraBoundError::DataFormat(format!(
            "Encoded dataset CRS mismatch: expected {}, got {}",
            expected_crs.as_str(),
            decoded_crs.as_str()
        )));
    }
    let metadata: serde_json::Value = serde_json::from_str(header.metadata().unwrap_or("{}"))?;
    if metadata["schema_version"] != SCHEMA_VERSION
        || metadata["identity_schema"] != IDENTITY_SCHEMA
    {
        return Err(TerraBoundError::DataFormat(
            "Unsupported FGB schema/identity schema".into(),
        ));
    }
    let header_count = header.features_count();
    if header_count as usize != expected_total {
        return Err(TerraBoundError::DataFormat(
            "Encoded feature count changed".into(),
        ));
    }
    let mut iter = fgb.select_all().map_err(fgb_error)?;
    let mut decoded_count: usize = 0;
    while let Some(feature) = iter.next().map_err(fgb_error)? {
        let properties: String = feature.property("properties").map_err(fgb_error)?;
        let properties: CanonicalProperties = serde_json::from_str(&properties)?;
        let geometry = feature
            .geometry()
            .ok_or_else(|| TerraBoundError::DataFormat("Missing FGB geometry".into()))?;
        let record = properties.into_record(
            decoded_count as u64 + 1,
            decode_fgb_geometry(geometry, geometry_type)?,
        )?;
        let actual_fp = record_fingerprint(&record);
        match fingerprints.remove(&record.stable_id) {
            Some(expected_fp) if expected_fp == actual_fp => {}
            Some(_) | None => {
                return Err(TerraBoundError::DataFormat(format!(
                    "Encoded entity changed: {}",
                    record.stable_id
                )));
            }
        }
        decoded_count += 1;
    }
    drop(iter);
    if reader.read(&mut [0u8; 1])? != 0 {
        return Err(TerraBoundError::DataFormat(
            "Trailing FGB data beyond declared feature count".into(),
        ));
    }
    if decoded_count != expected_total || !fingerprints.is_empty() {
        return Err(TerraBoundError::DataFormat(
            "Encoded feature count changed".into(),
        ));
    }
    Ok(())
}

fn finish_and_verify_fgb(
    writer: flatgeobuf::FgbWriter<'_>,
    mut staged: tempfile::NamedTempFile,
    target_path: &Path,
    expected_crs: CoordType,
    fingerprints: &mut HashMap<String, [u8; 32]>,
) -> Result<(), TerraBoundError> {
    {
        let mut buf_out = BufWriter::with_capacity(256 * 1024, staged.as_file_mut());
        writer.write(&mut buf_out).map_err(fgb_error)?;
        buf_out.flush()?;
    }
    staged.as_file_mut().sync_all()?;
    verify_staged_fgb_with_fingerprints(staged.path(), expected_crs, fingerprints)?;
    staged
        .persist(target_path)
        .map_err(|e| TerraBoundError::Io(e.error))?;
    Ok(())
}

fn validate_output_fgb_path(path: &Path) -> Result<&Path, TerraBoundError> {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("fgb") => Ok(path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))),
        _ => Err(TerraBoundError::DataFormat(
            "Low-memory compilation output must end in .fgb".into(),
        )),
    }
}

/// Compile GeoJSON or FGB directly to FGB without building a spatial R-tree or holding extra copies.
pub fn compile_fgb_low_memory(
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
) -> Result<usize, TerraBoundError> {
    compile_fgb_low_memory_with_coord(input, output, None)
}

/// Compile GeoJSON or FGB directly to FGB with an optional target datum override, without R-tree indexing.
pub fn compile_fgb_low_memory_with_coord(
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
    coord_override: Option<CoordType>,
) -> Result<usize, TerraBoundError> {
    let input = input.as_ref();
    let output = output.as_ref();
    let parent = validate_output_fgb_path(output)?;
    if let Some(crs) = coord_override {
        if !crs.is_geographic_datum() {
            return Err(TerraBoundError::InvalidOption(format!(
                "Dataset output requires a geographic datum (wgs84 or cgcs2000), got {}",
                crs.as_str()
            )));
        }
    }
    let (mut records, input_crs) = if input
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("fgb"))
    {
        InMemoryEngine::decode_fgb_records_raw_with_crs(input)?
    } else {
        InMemoryEngine::decode_geojson_records_raw_with_crs(input)?
    };
    if records.is_empty() {
        return Err(TerraBoundError::EmptyDataset);
    }
    let target_crs = coord_override.unwrap_or(input_crs);
    if !target_crs.is_geographic_datum() {
        return Err(TerraBoundError::InvalidOption(format!(
            "Dataset output requires a geographic datum (wgs84 or cgcs2000), got {}",
            target_crs.as_str()
        )));
    }
    {
        let mut ids = HashSet::with_capacity(records.len());
        let mut units = HashMap::with_capacity(records.len());
        for feature in &records {
            validate_record_metadata(feature, &mut ids, &mut units)?;
        }
    }
    validate_geometries_parallel(&mut records)?;

    let extension_meta = crate::extension::compute_extension_metadata(&records);
    let staged = tempfile::NamedTempFile::new_in(parent)?;
    let mut writer = create_fgb_writer_with_metadata(target_crs, extension_meta.as_ref())?;
    let mut fingerprints = stream_features_and_fingerprints(&mut writer, &records)?;
    let total = records.len();
    // Free decoded records before FgbWriter serialization and streaming FgbReader verification.
    drop(records);
    finish_and_verify_fgb(writer, staged, output, target_crs, &mut fingerprints)?;
    Ok(total)
}

/// Stage, reload, compare every entity, then atomically replace the target.
pub fn write_dataset(
    engine: &InMemoryEngine,
    path: impl AsRef<Path>,
) -> Result<(), TerraBoundError> {
    write_dataset_with_coord(engine, path, engine.crs())
}

/// Stage, reload, compare every entity in the given geographic CRS (`wgs84` / `cgcs2000`),
/// then atomically replace the target.
pub fn write_dataset_with_coord(
    engine: &InMemoryEngine,
    path: impl AsRef<Path>,
    coord_type: CoordType,
) -> Result<(), TerraBoundError> {
    if !coord_type.is_geographic_datum() {
        return Err(TerraBoundError::InvalidOption(format!(
            "Dataset output requires a geographic datum (wgs84 or cgcs2000), got {}",
            coord_type.as_str()
        )));
    }
    let path = path.as_ref();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let binary = match path.extension().and_then(|e| e.to_str()) {
        Some("fgb") => true,
        Some("geojson") | Some("json") => false,
        _ => {
            return Err(TerraBoundError::DataFormat(
                "Output must end in .fgb, .geojson or .json".into(),
            ))
        }
    };
    if binary {
        let extension_meta = crate::extension::compute_extension_metadata(engine.features());
        let mut writer = create_fgb_writer_with_metadata(coord_type, extension_meta.as_ref())?;
        let mut fingerprints = stream_features_and_fingerprints(&mut writer, engine.features())?;
        return finish_and_verify_fgb(writer, staged, path, coord_type, &mut fingerprints);
    }
    {
        let mut buf_out = BufWriter::with_capacity(256 * 1024, staged.as_file_mut());
        if let Some(crs_name) = coord_type.geojson_crs_name() {
            write!(
                buf_out,
                "{{\"type\":\"FeatureCollection\",\"crs\":{{\"type\":\"name\",\"properties\":{{\"name\":\"{crs_name}\"}}}},\"features\":["
            )?;
        } else {
            buf_out.write_all(b"{\"type\":\"FeatureCollection\",\"features\":[")?;
        }
        for (i, record) in engine.features().iter().enumerate() {
            if i > 0 {
                buf_out.write_all(b",")?;
            }
            serde_json::to_writer(
                &mut buf_out,
                &crate::geojson::Feature::with_coord_type(record, coord_type),
            )?;
        }
        buf_out.write_all(b"]}")?;
        buf_out.flush()?;
    }
    staged.as_file_mut().sync_all()?;
    let (decoded, decoded_crs) =
        InMemoryEngine::decode_geojson_records_raw_with_crs(staged.path())?;
    if decoded_crs != coord_type {
        return Err(TerraBoundError::DataFormat(format!(
            "Encoded dataset CRS mismatch: expected {}, got {}",
            coord_type.as_str(),
            decoded_crs.as_str()
        )));
    }
    if decoded.len() != engine.feature_count() {
        return Err(TerraBoundError::DataFormat(
            "Encoded feature count changed".into(),
        ));
    }
    let mut expected: Vec<_> = engine.features().iter().collect();
    let mut actual: Vec<_> = decoded.iter().collect();
    expected.sort_by_key(|f| &f.stable_id);
    actual.sort_by_key(|f| &f.stable_id);
    for (a, b) in expected.into_iter().zip(actual) {
        let equal = a.stable_id == b.stable_id
            && a.source_id == b.source_id
            && a.adm0 == b.adm0
            && a.adm1 == b.adm1
            && a.adm2 == b.adm2
            && a.adm3 == b.adm3
            && a.adm4 == b.adm4
            && a.adm5 == b.adm5
            && a.bbox == b.bbox
            && a.centroid == b.centroid
            && a.geometry == b.geometry;
        if !equal {
            return Err(TerraBoundError::DataFormat(format!(
                "Encoded entity changed: {}",
                a.stable_id
            )));
        }
    }
    staged
        .persist(path)
        .map_err(|e| TerraBoundError::Io(e.error))?;
    Ok(())
}
