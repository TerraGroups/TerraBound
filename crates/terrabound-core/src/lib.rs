pub mod backend;
pub mod coords;
pub mod dataset;
pub mod engine;
pub mod error;
pub mod geojson;
pub mod geom;
pub mod index;
mod language;
pub mod lod;
pub mod mmap_engine;
pub mod model;
pub mod release;
pub mod snap;
mod validation;

pub use backend::TerraBoundEngine;
pub use dataset::write_dataset;

pub use coords::{is_out_of_china, normalize_to_wgs84, validate_coord, CoordType};
pub use engine::InMemoryEngine;
pub use error::TerraBoundError;
pub use geom::{
    haversine_distance_meters, point_to_segment_distance_meters, BBox, MultiPolygon, Point,
    Polygon, Ring,
};
pub use lod::{parse_bbox_str, simplify_features, LodLevel, MultiLodEngine, SimplifyOptions};
pub use mmap_engine::{MmapEngine, MmapEngineStats};
pub use model::{
    features_to_geojson_collection, AdminUnit, BoundaryQuery, FeatureRecord, LoadDiagnostics,
    LocalizedName, MatchType, ResolveOptions, ResolveResult,
};

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
