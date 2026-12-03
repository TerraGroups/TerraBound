//! Borrowed GeoJSON serialization: coordinates are neither rounded nor copied into a JSON tree.
use crate::coords::transform_point_from_wgs84;
use crate::{AdminUnit, BBox, CoordType, FeatureRecord, MultiPolygon, Point, Polygon, Ring};
use serde::{ser::SerializeSeq, Serialize, Serializer};
use std::io::Write;

#[derive(Serialize)]
pub struct GeoJsonCrsProperties {
    pub name: &'static str,
}

#[derive(Serialize)]
pub struct GeoJsonCrs {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub properties: GeoJsonCrsProperties,
}

impl GeoJsonCrs {
    pub fn for_coord_type(coord_type: CoordType) -> Option<Self> {
        coord_type.geojson_crs_name().map(|name| Self {
            kind: "name",
            properties: GeoJsonCrsProperties { name },
        })
    }
}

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
    #[serde(skip_serializing_if = "Option::is_none")]
    adm5: &'a Option<AdminUnit>,
    centroid: [f64; 2],
}

#[derive(Serialize)]
pub struct Feature<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    crs: Option<GeoJsonCrs>,
    id: &'a str,
    bbox: [f64; 4],
    properties: Properties<'a>,
    geometry: Geometry<'a>,
}

fn transformed_geometry_bbox(geometry: &MultiPolygon, coord_type: CoordType) -> Option<BBox> {
    let mut bbox: Option<BBox> = None;
    for polygon in &geometry.polygons {
        for ring in std::iter::once(&polygon.exterior).chain(&polygon.interiors) {
            for point in &ring.points {
                let [x, y] = transform_point_from_wgs84(*point, coord_type);
                let p = Point::new(x, y);
                match &mut bbox {
                    Some(b) => b.expand_to_include(p),
                    None => bbox = Some(BBox::from_point(p)),
                }
            }
        }
    }
    bbox
}

impl<'a> Feature<'a> {
    pub fn new(record: &'a FeatureRecord) -> Self {
        Self::with_coord_type(record, CoordType::Wgs84)
    }

    pub fn with_coord_type(record: &'a FeatureRecord, coord_type: CoordType) -> Self {
        let bbox = match coord_type {
            CoordType::Wgs84 | CoordType::Cgcs2000 => record.bbox.to_geojson_bbox(),
            CoordType::Gcj02 | CoordType::Bd09 => {
                transformed_geometry_bbox(&record.geometry, coord_type)
                    .unwrap_or_else(|| {
                        crate::coords::transform_bbox_from_wgs84(record.bbox, coord_type)
                    })
                    .to_geojson_bbox()
            }
        };
        Self {
            kind: "Feature",
            crs: None,
            id: &record.stable_id,
            bbox,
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
                adm5: &record.adm5,
                centroid: transform_point_from_wgs84(record.centroid, coord_type),
            },
            geometry: Geometry {
                kind: "MultiPolygon",
                coordinates: Coordinates(&record.geometry, coord_type),
            },
        }
    }

    pub fn with_top_level_crs(mut self, coord_type: CoordType) -> Self {
        self.crs = GeoJsonCrs::for_coord_type(coord_type);
        self
    }
}

#[derive(Serialize)]
struct Geometry<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    coordinates: Coordinates<'a>,
}

struct Coordinates<'a>(&'a MultiPolygon, CoordType);
impl Serialize for Coordinates<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.polygons.len()))?;
        for polygon in &self.0.polygons {
            seq.serialize_element(&PolygonCoordinates(polygon, self.1))?;
        }
        seq.end()
    }
}

struct PolygonCoordinates<'a>(&'a Polygon, CoordType);
impl Serialize for PolygonCoordinates<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(1 + self.0.interiors.len()))?;
        seq.serialize_element(&RingCoordinates(&self.0.exterior, self.1))?;
        for ring in &self.0.interiors {
            seq.serialize_element(&RingCoordinates(ring, self.1))?;
        }
        seq.end()
    }
}

struct RingCoordinates<'a>(&'a Ring, CoordType);
impl Serialize for RingCoordinates<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.points.len()))?;
        for point in &self.0.points {
            seq.serialize_element(&transform_point_from_wgs84(*point, self.1))?;
        }
        seq.end()
    }
}

pub fn geometry_to_geojson_value(
    geometry: &MultiPolygon,
    coord_type: CoordType,
) -> serde_json::Value {
    serde_json::to_value(Geometry {
        kind: "MultiPolygon",
        coordinates: Coordinates(geometry, coord_type),
    })
    .expect("Geometry serialization must succeed")
}

struct Features<'a, 'b>(&'a [&'b FeatureRecord], CoordType);
impl Serialize for Features<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for record in self.0 {
            seq.serialize_element(&Feature::with_coord_type(record, self.1))?;
        }
        seq.end()
    }
}

/// Writes every selected entity, including all components, holes, and source f64 coordinates.
pub fn write_feature_collection(
    writer: impl Write,
    features: &[&FeatureRecord],
) -> serde_json::Result<()> {
    write_feature_collection_with_coord(writer, features, CoordType::Wgs84)
}

/// Writes every selected entity in the requested coordinate system.
/// Emits `"crs"` only when `coord_type` is CGCS2000 (`EPSG:4490`).
pub fn write_feature_collection_with_coord(
    writer: impl Write,
    features: &[&FeatureRecord],
    coord_type: CoordType,
) -> serde_json::Result<()> {
    #[derive(Serialize)]
    struct Collection<'a, 'b> {
        #[serde(rename = "type")]
        kind: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        crs: Option<GeoJsonCrs>,
        #[serde(rename = "numberReturned")]
        count: usize,
        features: Features<'a, 'b>,
    }
    serde_json::to_writer(
        writer,
        &Collection {
            kind: "FeatureCollection",
            crs: GeoJsonCrs::for_coord_type(coord_type),
            count: features.len(),
            features: Features(features, coord_type),
        },
    )
}

/// Builds one complete SDK result with a single pre-sized output allocation.
/// The spare byte is reserved for the C SDK's NUL terminator, not part of the JSON.
pub fn feature_collection_bytes(
    features: &[&FeatureRecord],
) -> Result<Vec<u8>, crate::TerraBoundError> {
    feature_collection_bytes_with_coord(features, CoordType::Wgs84)
}

/// Builds one complete SDK result in the requested coordinate system with a single pre-sized output allocation.
/// The spare byte is reserved for the C SDK's NUL terminator, not part of the JSON.
pub fn feature_collection_bytes_with_coord(
    features: &[&FeatureRecord],
    coord_type: CoordType,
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
    write_feature_collection_with_coord(&mut counter, features, coord_type)?;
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
    write_feature_collection_with_coord(&mut bytes, features, coord_type)?;
    if bytes.len() != counter.0 {
        return Err(crate::TerraBoundError::DataFormat(
            "Boundary serialization size changed".into(),
        ));
    }
    Ok(bytes)
}
