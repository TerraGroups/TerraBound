//! Borrowed GeoJSON serialization: coordinates are neither rounded nor copied into a JSON tree.
use crate::{AdminUnit, FeatureRecord, MultiPolygon, Polygon, Ring};
use serde::{ser::SerializeSeq, Serialize, Serializer};
use std::io::Write;

#[derive(Serialize)]
struct Properties<'a> {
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

#[derive(Serialize)]
pub struct Feature<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    id: &'a str,
    bbox: [f64; 4],
    properties: Properties<'a>,
    geometry: Geometry<'a>,
}

impl<'a> Feature<'a> {
    pub fn new(record: &'a FeatureRecord) -> Self {
        Self {
            kind: "Feature",
            id: &record.stable_id,
            bbox: record.bbox.to_geojson_bbox(),
            properties: Properties {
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
            },
            geometry: Geometry {
                kind: "MultiPolygon",
                coordinates: Coordinates(&record.geometry),
            },
        }
    }
}

#[derive(Serialize)]
struct Geometry<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    coordinates: Coordinates<'a>,
}

struct Coordinates<'a>(&'a MultiPolygon);
impl Serialize for Coordinates<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.polygons.len()))?;
        for polygon in &self.0.polygons {
            seq.serialize_element(&PolygonCoordinates(polygon))?;
        }
        seq.end()
    }
}

struct PolygonCoordinates<'a>(&'a Polygon);
impl Serialize for PolygonCoordinates<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(1 + self.0.interiors.len()))?;
        seq.serialize_element(&RingCoordinates(&self.0.exterior))?;
        for ring in &self.0.interiors {
            seq.serialize_element(&RingCoordinates(ring))?;
        }
        seq.end()
    }
}

struct RingCoordinates<'a>(&'a Ring);
impl Serialize for RingCoordinates<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.points.len()))?;
        for point in &self.0.points {
            seq.serialize_element(&point.to_geojson_coords())?;
        }
        seq.end()
    }
}

struct Features<'a, 'b>(&'a [&'b FeatureRecord]);
impl Serialize for Features<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for record in self.0 {
            seq.serialize_element(&Feature::new(record))?;
        }
        seq.end()
    }
}

/// Writes every selected entity, including all components, holes, and source f64 coordinates.
pub fn write_feature_collection(
    writer: impl Write,
    features: &[&FeatureRecord],
) -> serde_json::Result<()> {
    #[derive(Serialize)]
    struct Collection<'a, 'b> {
        #[serde(rename = "type")]
        kind: &'static str,
        #[serde(rename = "numberReturned")]
        count: usize,
        features: Features<'a, 'b>,
    }
    serde_json::to_writer(
        writer,
        &Collection {
            kind: "FeatureCollection",
            count: features.len(),
            features: Features(features),
        },
    )
}

/// Builds one complete SDK result with a single pre-sized output allocation.
/// The spare byte is reserved for the C SDK's NUL terminator, not part of the JSON.
pub fn feature_collection_bytes(
    features: &[&FeatureRecord],
) -> Result<Vec<u8>, crate::TerraBoundError> {
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.checked_add(bytes.len()).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::OutOfMemory,
                    "boundary JSON size overflow",
                )
            })?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    write_feature_collection(&mut counter, features)?;
    let capacity = counter.0.checked_add(1).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::OutOfMemory,
            "boundary JSON size overflow",
        )
    })?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(capacity).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::OutOfMemory,
            "cannot allocate complete boundary JSON",
        )
    })?;
    write_feature_collection(&mut bytes, features)?;
    if bytes.len() != counter.0 {
        return Err(crate::TerraBoundError::DataFormat(
            "Boundary serialization size changed".into(),
        ));
    }
    Ok(bytes)
}
