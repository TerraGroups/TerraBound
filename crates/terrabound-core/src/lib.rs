pub mod backend;
pub mod cache;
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
pub mod extension;
pub mod release;
pub mod sidecar;
pub mod snap;
mod validation;

pub use backend::{BoundaryItem, TerraBoundEngine};
pub use cache::SharedGeometryCache;
pub use dataset::{
    compile_fgb_low_memory, compile_fgb_low_memory_with_coord, write_dataset,
    write_dataset_with_coord,
};
pub use extension::{discover_extensions_in_dir, DiskIndexedExtension, ExtensionLayerInfo};
pub use sidecar::{
    build_sidecar_index, build_sidecar_index_dir, ExtensionMetadata, SidecarBuildReport,
    SidecarIndex,
};

pub use coords::{
    cgcs2000_to_wgs84, convert_coord, from_wgs84, gcj02_to_bd09, is_out_of_china,
    normalize_bbox_to_wgs84, normalize_to_wgs84, transform_bbox_from_wgs84, validate_coord,
    wgs84_to_bd09, wgs84_to_cgcs2000, CoordType,
};
pub use engine::InMemoryEngine;
pub use error::TerraBoundError;
pub use geom::{
    haversine_distance_meters, point_to_segment_distance_meters, BBox, MultiPolygon, Point,
    Polygon, Ring,
};
pub use lod::{parse_bbox_str, simplify_features, LodLevel, MultiLodEngine, SimplifyOptions};
pub use mmap_engine::{MmapEngine, MmapEngineStats};
pub use model::{
    features_to_geojson_collection, features_to_geojson_collection_with_coord, AdminUnit,
    BoundaryQuery, FeatureRecord, LoadDiagnostics, LocalizedName, MatchType, ResolveOptions,
    ResolveResult,
};

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
