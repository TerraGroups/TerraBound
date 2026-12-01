use thiserror::Error;

#[derive(Error, Debug)]
pub enum TerraBoundError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Invalid coordinate ({lon}, {lat}): {reason}")]
    InvalidCoordinate { lon: f64, lat: f64, reason: String },

    #[error("Invalid option parameter: {0}")]
    InvalidOption(String),

    #[error("Administrative code '{code}' is invalid or non-ASCII")]
    InvalidCode { code: String, reason: String },

    #[error("Corrupted feature ID '{id}': {reason}")]
    CorruptedFeature { id: String, reason: String },

    #[error("Coordinate conversion error: {0}")]
    CoordConversion(String),

    #[error("Spatial index error: {0}")]
    IndexError(String),

    #[error("Data format error: {0}")]
    DataFormat(String),

    #[error("Dataset is empty: no valid administrative polygons found")]
    EmptyDataset,

    #[error("FlatGeobuf error: {0}")]
    FlatGeobuf(String),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}
