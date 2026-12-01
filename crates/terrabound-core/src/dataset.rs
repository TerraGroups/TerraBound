use crate::{AdminUnit, FeatureRecord, InMemoryEngine, TerraBoundError};
use geozero::{ColumnValue, FeatureProcessor, GeomProcessor, PropertyProcessor};
use serde::Serialize;
use std::io::{BufWriter, Write};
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

/// Stage, reload, compare every entity, then atomically replace the target.
pub fn write_dataset(
    engine: &InMemoryEngine,
    path: impl AsRef<Path>,
) -> Result<(), TerraBoundError> {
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
        let mut writer = flatgeobuf::FgbWriter::create_with_options(
            "terrabound",
            flatgeobuf::GeometryType::MultiPolygon,
            flatgeobuf::FgbWriterOptions {
                crs: flatgeobuf::FgbCrs {
                    org: Some("EPSG"),
                    code: 4326,
                    ..Default::default()
                },
                metadata: Some(r#"{"schema_version":1,"identity_schema":1}"#),
                ..Default::default()
            },
        )
        .map_err(|e| TerraBoundError::FlatGeobuf(e.to_string()))?;
        writer
            .dataset_begin(Some("terrabound"))
            .map_err(|e| TerraBoundError::FlatGeobuf(e.to_string()))?;
        let mut props_buf = Vec::with_capacity(1024);
        for (idx, record) in engine.features().iter().enumerate() {
            stream_record_to_fgb(&mut writer, idx as u64, record, &mut props_buf)?;
        }
        writer
            .dataset_end()
            .map_err(|e| TerraBoundError::FlatGeobuf(e.to_string()))?;
        let mut buf_out = BufWriter::with_capacity(256 * 1024, staged.as_file_mut());
        writer
            .write(&mut buf_out)
            .map_err(|e| TerraBoundError::FlatGeobuf(e.to_string()))?;
        buf_out.flush()?;
    } else {
        let mut buf_out = BufWriter::with_capacity(256 * 1024, staged.as_file_mut());
        buf_out.write_all(b"{\"type\":\"FeatureCollection\",\"features\":[")?;
        for (i, record) in engine.features().iter().enumerate() {
            if i > 0 {
                buf_out.write_all(b",")?;
            }
            serde_json::to_writer(&mut buf_out, &crate::geojson::Feature::new(record))?;
        }
        buf_out.write_all(b"]}")?;
        buf_out.flush()?;
    }
    staged.as_file_mut().sync_all()?;
    // Decode written bytes directly and verify bit-exact equality against the already-validated
    // source engine features without redundantly re-running MultiPolygon::validate() or R-Tree indexing.
    let decoded = if binary {
        InMemoryEngine::decode_fgb_records_raw(staged.path())?
    } else {
        InMemoryEngine::decode_geojson_records_raw(staged.path())?
    };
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
