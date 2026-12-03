use axum::{
    body::{Body, Bytes},
    extract::{
        rejection::{JsonRejection, QueryRejection},
        DefaultBodyLimit, Query, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};
use std::{io::Write, net::SocketAddr, path::PathBuf, sync::Arc, time::Instant};
use terrabound_core::{
    parse_bbox_str, BoundaryQuery, CoordType, LodLevel, MultiLodEngine, ResolveOptions,
    ResolveResult, TerraBoundEngine,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tower_http::cors::CorsLayer;
use tracing_subscriber::EnvFilter;

mod boundary;

const MAX_BATCH_POINTS: usize = 1000;
const MAX_COMPUTE_TASKS: usize = 2;
const MAX_HTTP_REQUESTS: usize = 16;
const MAX_RESPONSES: usize = 8;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_BOUNDARY_STREAMS: usize = 2;

#[derive(Copy, Clone, PartialEq, Eq, ValueEnum, Debug)]
enum EngineModeArg {
    InMemory,
    Mmap,
}

#[derive(Parser)]
struct ServerArgs {
    #[arg(short, long, default_value = "data/sample/sample.geojson")]
    data: PathBuf,
    #[arg(long)]
    release: Option<PathBuf>,
    /// Optional directory containing boundaries.fgb and boundaries_l0.fgb..boundaries_l2.fgb LOD files
    #[arg(long)]
    lod_dir: Option<PathBuf>,
    /// Allow falling back to simplified L2/L1/L0 for point resolution when boundaries.fgb is absent in --lod-dir
    #[arg(long, default_value_t = false)]
    allow_degraded_lod: bool,
    /// Engine execution mode: in-memory (eager R*-Tree) or mmap (lazy FGB decoding)
    #[arg(long, value_enum, default_value_t = EngineModeArg::InMemory)]
    mode: EngineModeArg,
    /// LRU geometry cache budget in MiB for mmap mode (0 disables caching)
    #[arg(long, default_value_t = 64)]
    cache_mb: usize,
    /// Optional directory containing i18n language packs and manifest.json (repeatable; merged in order)
    #[arg(long)]
    i18n: Vec<PathBuf>,
    /// Optional sharded ADM4-ADM5 extension `.fgb` file (repeatable; later extensions override earlier ones)
    #[arg(long)]
    extension: Vec<PathBuf>,
    /// Optional directory of extension `.fgb` shards (or `extensions.json` manifest)
    #[arg(long)]
    extension_dir: Option<PathBuf>,
    /// Enable permissive CORS headers for browser clients
    #[arg(long, default_value_t = false)]
    cors: bool,
    #[arg(short = 'H', long, default_value = "127.0.0.1")]
    host: String,
    #[arg(short, long, default_value_t = 8080)]
    port: u16,
}
struct AppState {
    engine: Arc<TerraBoundEngine>,
    lods: Arc<MultiLodEngine>,
    started_at: Instant,
    compute: Arc<Semaphore>,
    responses: Arc<Semaphore>,
    requests: Arc<Semaphore>,
    boundary_streams: Arc<Semaphore>,
}
impl AppState {
    #[cfg(test)]
    fn new(engine: impl Into<TerraBoundEngine>) -> Arc<Self> {
        let engine = Arc::new(engine.into());
        let lods = Arc::new(MultiLodEngine::from_primary(engine.clone()));
        Self::with_lods(lods)
    }

    fn with_lods(lods: Arc<MultiLodEngine>) -> Arc<Self> {
        Arc::new(Self {
            engine: lods.primary().clone(),
            lods,
            started_at: Instant::now(),
            compute: Arc::new(Semaphore::new(MAX_COMPUTE_TASKS)),
            responses: Arc::new(Semaphore::new(MAX_RESPONSES)),
            requests: Arc::new(Semaphore::new(MAX_HTTP_REQUESTS)),
            boundary_streams: Arc::new(Semaphore::new(MAX_BOUNDARY_STREAMS)),
        })
    }
}
#[derive(Debug, Deserialize)]
struct ResolveRequest {
    longitude: f64,
    latitude: f64,
    #[serde(default)]
    coord_type: CoordType,
    #[serde(default = "default_true")]
    allow_snap: bool,
    #[serde(default = "default_threshold")]
    snap_threshold_meters: f64,
    #[serde(default)]
    lang: Option<String>,
}
fn default_true() -> bool {
    true
}
fn default_threshold() -> f64 {
    50_000.
}
impl ResolveRequest {
    fn resolve(&self, engine: &TerraBoundEngine) -> Result<ResolveResult, ApiError> {
        let options = ResolveOptions {
            coord_type: self.coord_type,
            allow_snap: self.allow_snap,
            snap_threshold_meters: self.snap_threshold_meters,
            lang: self.lang.clone(),
        };
        engine
            .resolve(self.longitude, self.latitude, &options)
            .map_err(|e| ApiError::input(e.to_string()))
    }
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConvertRequest {
    longitude: f64,
    latitude: f64,
    from: CoordType,
    to: CoordType,
}
#[derive(Deserialize)]
struct BatchResolveRequest {
    points: Vec<ResolveRequest>,
}
#[derive(Serialize)]
struct ApiResponse<T> {
    code: i32,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<T>,
}
impl<T> ApiResponse<T> {
    fn success(data: T) -> Self {
        Self {
            code: 0,
            message: "success".into(),
            data: Some(data),
        }
    }
}
#[derive(Debug, Serialize)]
struct ApiError {
    #[serde(skip)]
    status: StatusCode,
    code: i32,
    message: String,
}
impl ApiError {
    fn input(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: 1001,
            message: message.into(),
        }
    }
    fn busy() -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: 1003,
            message: "Compute or response budget exhausted; retry later".into(),
        }
    }
    fn output() -> Self {
        Self {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            code: 1004,
            message: "Response exceeds entity, geometry or byte budget; narrow the query".into(),
        }
    }
    fn internal() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: 1500,
            message: "Internal processing failure".into(),
        }
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ApiResponse::<()> {
                code: self.code,
                message: self.message,
                data: None,
            }),
        )
            .into_response()
    }
}
impl From<JsonRejection> for ApiError {
    fn from(e: JsonRejection) -> Self {
        Self {
            status: e.status(),
            code: if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                1002
            } else {
                1001
            },
            message: e.body_text(),
        }
    }
}
impl From<QueryRejection> for ApiError {
    fn from(e: QueryRejection) -> Self {
        Self::input(e.body_text())
    }
}

struct BoundedWriter(Vec<u8>);
impl Write for BoundedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_RESPONSE_BYTES {
            return Err(std::io::Error::other("response budget"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
struct BudgetBytes {
    data: Vec<u8>,
    _permit: OwnedSemaphorePermit,
}
impl AsRef<[u8]> for BudgetBytes {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

/// No waiting queue: both permits are acquired before submission and owned by actual work.
/// Bytes retains the response permit even when a slow consumer retains a data frame.
async fn run_job<T, F>(state: Arc<AppState>, job: F) -> Result<Response, ApiError>
where
    T: Serialize + Send + 'static,
    F: FnOnce(&TerraBoundEngine) -> Result<T, ApiError> + Send + 'static,
{
    let compute = state
        .compute
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::busy())?;
    let response = state
        .responses
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::busy())?;
    let engine = state.engine.clone();
    let bytes = tokio::task::spawn_blocking(move || {
        let _compute = compute;
        let data = job(&engine)?;
        let mut out = BoundedWriter(Vec::new());
        serde_json::to_writer(&mut out, &ApiResponse::success(data))
            .map_err(|_| ApiError::output())?;
        Ok::<_, ApiError>(Bytes::from_owner(BudgetBytes {
            data: out.0,
            _permit: response,
        }))
    })
    .await
    .map_err(|_| ApiError::internal())??;
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        Body::from(bytes),
    )
        .into_response())
}
fn app_with_cors(state: Arc<AppState>, enable_cors: bool) -> Router {
    let router = Router::new()
        .route("/health", get(health_handler))
        .route("/api/v1/info", get(info_handler))
        .route("/api/v1/resolve", post(resolve_handler))
        .route("/api/v1/batch_resolve", post(batch_handler))
        .route("/api/v1/convert", post(convert_handler))
        .route("/api/v1/boundary", get(boundary_handler))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            request_admission,
        ))
        .with_state(state);
    if enable_cors {
        router.layer(CorsLayer::permissive())
    } else {
        router
    }
}

#[cfg(test)]
fn app(state: Arc<AppState>) -> Router {
    app_with_cors(state, false)
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("Received shutdown signal, draining active requests...");
}
async fn request_admission(
    State(state): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if request.uri().path() == "/health" {
        return next.run(request).await;
    }
    let Ok(_permit) = state.requests.clone().try_acquire_owned() else {
        return ApiError::busy().into_response();
    };
    next.run(request).await
}
fn open_server_lods(
    args: &ServerArgs,
) -> Result<Arc<MultiLodEngine>, terrabound_core::TerraBoundError> {
    let mmap = matches!(args.mode, EngineModeArg::Mmap);
    let cache_bytes = args.cache_mb.saturating_mul(1024 * 1024);
    if let Some(path) = &args.release {
        if args.lod_dir.is_none() {
            return Ok(Arc::new(MultiLodEngine::open_release_with_extensions(
                path,
                mmap,
                cache_bytes,
                &args.i18n,
                &args.extension,
                args.extension_dir.as_deref(),
            )?));
        }
    }
    let explicit_primary = args.release.is_some()
        || args.lod_dir.is_none()
        || args.data != std::path::Path::new("data/sample/sample.geojson");
    let primary_engine = if explicit_primary {
        let mut engine = if let Some(path) = &args.release {
            TerraBoundEngine::open_release_with_cache_bytes(path, mmap, cache_bytes)?
        } else {
            TerraBoundEngine::open_with_cache_bytes(&args.data, mmap, cache_bytes)?
        };
        for i18n_dir in &args.i18n {
            engine.merge_i18n_dir(i18n_dir)?;
        }
        if let Some(ext_dir) = &args.extension_dir {
            engine.attach_extension_dir(ext_dir)?;
        }
        for ext_path in &args.extension {
            engine.attach_extension(ext_path)?;
        }
        Some(Arc::new(engine))
    } else {
        None
    };
    if let Some(lod_dir) = &args.lod_dir {
        let (extra_i18n, extra_extensions, extra_extension_dir): (
            &[PathBuf],
            &[PathBuf],
            Option<&std::path::Path>,
        ) = if primary_engine.is_none() {
            (&args.i18n, &args.extension, args.extension_dir.as_deref())
        } else {
            (&[], &[], None)
        };
        Ok(Arc::new(MultiLodEngine::open_dir_with_extensions(
            lod_dir,
            primary_engine,
            mmap,
            cache_bytes,
            args.allow_degraded_lod,
            extra_i18n,
            extra_extensions,
            extra_extension_dir,
        )?))
    } else {
        Ok(Arc::new(MultiLodEngine::from_primary(
            primary_engine.expect("primary engine initialized"),
        )))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let args = ServerArgs::parse();
    let lods = open_server_lods(&args)?;
    let state = AppState::with_lods(lods);
    let address: SocketAddr = format!("{}:{}", args.host, args.port).parse()?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    println!(
        "TerraBound listening on http://{address} (mode={}, primary={}, lods={:?}); compute={MAX_COMPUTE_TASKS}, queue=0, response buffers={MAX_RESPONSES} x {MAX_RESPONSE_BYTES} bytes; boundary streams={MAX_BOUNDARY_STREAMS} x {} byte chunks, no total boundary size cap",
        state.engine.mode_name(),
        state.lods.primary_source(),
        state.lods.loaded_lods(),
        boundary::CHUNK_BYTES
    );
    axum::serve(listener, app_with_cors(state, args.cors))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}
async fn health_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(ApiResponse::success(
        serde_json::json!({"status":"ok","mode":state.engine.mode_name(),"primary_source":state.lods.primary_source(),"feature_count":state.engine.feature_count(),
        "uptime_seconds":state.started_at.elapsed().as_secs(),"version":env!("CARGO_PKG_VERSION")}),
    ))
}
async fn info_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(ApiResponse::success(serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "mode": state.engine.mode_name(),
        "crs": state.engine.crs().epsg_code().map(|code| format!("EPSG:{code}")),
        "coord_type": state.engine.crs().as_str(),
        "primary_source": state.lods.primary_source(),
        "feature_count": state.engine.feature_count(),
        "bounds": state.engine.bounds().map(|b| b.to_geojson_bbox()),
        "loaded_languages": state.engine.loaded_languages(),
        "loaded_lods": state.lods.loaded_lods(),
        "extensions": state.engine.extensions(),
        "mmap_stats": state.engine.mmap_stats(),
        "uptime_seconds": state.started_at.elapsed().as_secs(),
    })))
}
async fn resolve_handler(
    State(state): State<Arc<AppState>>,
    req: Result<Json<ResolveRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(req) = req?;
    run_job(state, move |engine| req.resolve(engine)).await
}
async fn convert_handler(
    State(state): State<Arc<AppState>>,
    req: Result<Json<ConvertRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(req) = req?;
    run_job(state, move |_| {
        let (longitude, latitude) =
            terrabound_core::convert_coord(req.longitude, req.latitude, req.from, req.to)
                .map_err(|e| ApiError::input(e.to_string()))?;
        Ok(serde_json::json!({
            "longitude": longitude,
            "latitude": latitude,
            "coord_type": req.to.as_str(),
            "epsg": req.to.epsg_code(),
        }))
    })
    .await
}
#[derive(Serialize)]
struct BatchItem {
    index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<ResolveResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ApiError>,
}
async fn batch_handler(
    State(state): State<Arc<AppState>>,
    req: Result<Json<BatchResolveRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(req) = req?;
    if req.points.is_empty() || req.points.len() > MAX_BATCH_POINTS {
        return Err(ApiError::input("Batch must contain 1..1000 points"));
    }
    run_job(state, move |engine| {
        let mut items = Vec::new();
        let mut bytes = 128usize;
        for (index, pt) in req.points.iter().enumerate() {
            let item = match pt.resolve(engine) {
                Ok(result) => BatchItem {
                    index,
                    result: Some(result),
                    error: None,
                },
                Err(error) => BatchItem {
                    index,
                    result: None,
                    error: Some(error),
                },
            };
            bytes += serde_json::to_vec(&item)
                .map_err(|_| ApiError::internal())?
                .len()
                + 1;
            if bytes > MAX_RESPONSE_BYTES {
                return Err(ApiError::output());
            }
            items.push(item);
        }
        Ok(items)
    })
    .await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoundaryParams {
    stable_id: Option<String>,
    code: Option<String>,
    name: Option<String>,
    adm0: Option<String>,
    code_scheme: Option<String>,
    adm1: Option<String>,
    adm2: Option<String>,
    adm3: Option<String>,
    adm4: Option<String>,
    adm5: Option<String>,
    bbox: Option<String>,
    zoom: Option<f64>,
    lod: Option<u8>,
    max_level: Option<u8>,
    format: Option<String>,
    coord_type: Option<CoordType>,
    output_coord_type: Option<CoordType>,
}
async fn boundary_handler(
    State(state): State<Arc<AppState>>,
    params: Result<Query<BoundaryParams>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(params) = params?;
    if params
        .format
        .as_deref()
        .is_some_and(|f| f != "compact" && f != "geojson")
    {
        return Err(ApiError::input("format must be compact or geojson"));
    }
    let compact = params.format.as_deref() == Some("compact");
    let lod = params
        .lod
        .map(LodLevel::from_u8)
        .transpose()
        .map_err(|e| ApiError::input(e.to_string()))?;
    let engine = state
        .lods
        .engine_for(lod, params.zoom)
        .map_err(|e| ApiError::input(e.to_string()))?
        .clone();
    let bbox = params
        .bbox
        .as_deref()
        .map(parse_bbox_str)
        .transpose()
        .map_err(|e| ApiError::input(e.to_string()))?;
    let effective_max_level = match (params.max_level, params.zoom) {
        (Some(lvl), _) => Some(lvl),
        (None, Some(z)) if (12.0..15.0).contains(&z) && engine.has_adm5_extensions() => Some(4),
        (None, _) => None,
    };
    let query = BoundaryQuery {
        stable_id: params.stable_id,
        code: params.code,
        name: params.name,
        adm0: params.adm0,
        code_scheme: params.code_scheme,
        adm1: params.adm1,
        adm2: params.adm2,
        adm3: params.adm3,
        adm4: params.adm4,
        adm5: params.adm5,
        bbox,
        max_level: effective_max_level,
        coord_type: params.coord_type,
        output_coord_type: params.output_coord_type,
    };
    let output_coord = query.effective_output_coord_type();
    let query = if query.is_empty() {
        query
            .normalized_bbox()
            .map_err(|e| ApiError::input(e.to_string()))?;
        None
    } else {
        query
            .validate()
            .map_err(|e| ApiError::input(e.to_string()))?;
        Some(query)
    };
    boundary::response(state, engine, query, compact, output_coord).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use terrabound_core::InMemoryEngine;
    use tower::ServiceExt;
    fn state() -> Arc<AppState> {
        AppState::new(
            InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn full_boundary_stream_exceeds_old_limits_and_preserves_every_coordinate() {
        use terrabound_core::{MultiPolygon, Point, Polygon, Ring};
        let initial = state();
        let Some(mem_engine) = initial.engine.as_in_memory() else {
            unreachable!()
        };
        let template = mem_engine.features()[0].clone();
        let records = (0..512)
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
                        let angle = j as f64 * std::f64::consts::TAU / 128.0;
                        Point::new(
                            1.123456789012345 + 0.1 * angle.cos(),
                            2.234567890123456 + 0.1 * angle.sin(),
                        )
                    })
                    .collect();
                points.push(points[0]);
                record.geometry = MultiPolygon::new(vec![Polygon::new(Ring::new(points), vec![])]);
                record
            })
            .collect();
        let state = AppState::new(InMemoryEngine::from_features(records).unwrap());
        let response = app(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/boundary")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/geo+json");
        assert_eq!(response.headers()["x-terrabound-feature-count"], "512");
        let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024 * 1024)
            .await
            .unwrap();
        assert!(bytes.len() > MAX_RESPONSE_BYTES);
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["type"], "FeatureCollection");
        assert_eq!(json["numberReturned"], 512);
        assert_eq!(json["features"].as_array().unwrap().len(), 512);
        let loaded =
            InMemoryEngine::from_geojson_str(std::str::from_utf8(&bytes).unwrap()).unwrap();
        let Some(mem_state) = state.engine.as_in_memory() else {
            unreachable!()
        };
        let mut vertices = 0;
        for (expected, actual) in mem_state.features().iter().zip(loaded.features()) {
            assert_eq!(actual.stable_id, expected.stable_id);
            assert_eq!(actual.geometry, expected.geometry);
            assert_eq!(actual.adm0, expected.adm0);
            assert_eq!(actual.adm3, expected.adm3);
            vertices += actual.geometry.polygons[0].exterior.points.len();
        }
        assert!(vertices > 50_000);
        for (query, count) in [("?adm0=FR", 512), ("?adm0=US", 0), ("?code=precise-0", 1)] {
            let response = app(state.clone())
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/v1/boundary{query}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024 * 1024)
                .await
                .unwrap();
            let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(value["numberReturned"], count);
            assert_eq!(value["features"].as_array().unwrap().len(), count as usize);
        }
    }

    #[tokio::test]
    async fn boundary_stream_capacity_follows_body_and_frames_and_does_not_block_resolve() {
        use futures_core::Stream;
        let state = state();
        let first = boundary::response(
            state.clone(),
            state.engine.clone(),
            None,
            false,
            CoordType::Wgs84,
        )
        .await
        .unwrap();
        let second = boundary::response(
            state.clone(),
            state.engine.clone(),
            None,
            false,
            CoordType::Wgs84,
        )
        .await
        .unwrap();
        assert_eq!(
            boundary::response(
                state.clone(),
                state.engine.clone(),
                None,
                false,
                CoordType::Wgs84,
            )
            .await
            .unwrap_err()
            .code,
            1003
        );
        assert!(run_job(state.clone(), |_| Ok(1u8)).await.is_ok());
        let mut stream = first.into_body().into_data_stream();
        let frame = std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx))
            .await
            .unwrap()
            .unwrap();
        drop(stream);
        assert_eq!(state.boundary_streams.available_permits(), 0);
        drop(frame);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while state.boundary_streams.available_permits() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(second);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while state.boundary_streams.available_permits() != MAX_BOUNDARY_STREAMS {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn extraction_errors_and_blank_filters_have_one_json_contract() {
        for (uri, body, content_type, expected) in [
            ("/api/v1/resolve", "{", "application/json", 400),
            (
                "/api/v1/resolve",
                r#"{"longitude":"x","latitude":0}"#,
                "application/json",
                422,
            ),
            (
                "/api/v1/resolve",
                r#"{"longitude":0,"latitude":0,"coord_type":"unknown"}"#,
                "application/json",
                422,
            ),
            ("/api/v1/resolve", "{}", "text/plain", 415),
            ("/api/v1/boundary?province=", "", "application/json", 400),
            ("/api/v1/boundary?contry=FR", "", "application/json", 400),
            (
                "/api/v1/boundary?format=ndjson",
                "",
                "application/json",
                400,
            ),
            (
                "/api/v1/boundary?code=test-1&code=test-2",
                "",
                "application/json",
                400,
            ),
        ] {
            let method = if uri.contains("boundary") {
                "GET"
            } else {
                "POST"
            };
            let response = app(state())
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .header("content-type", content_type)
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), expected, "{uri} {body}");
            assert_eq!(response.headers()["content-type"], "application/json");
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(json["code"], 1001);
            assert!(json["message"].is_string());
        }
    }
    #[tokio::test]
    async fn body_limit_and_mixed_batch_are_explicit() {
        let response = app(state())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/resolve")
                    .header("content-type", "application/json")
                    .body(Body::from(" ".repeat(256 * 1024 + 1)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["code"],
            1002
        );
        let body =
            r#"{"points":[{"longitude":0.5,"latitude":0.5},{"longitude":200,"latitude":0}]}"#;
        let response = app(state())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/batch_resolve")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 16384)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["data"][0]["index"], 0);
        assert_eq!(json["data"][0]["result"]["match_type"], "exact");
        assert_eq!(json["data"][1]["index"], 1);
        assert_eq!(json["data"][1]["error"]["code"], 1001);
    }
    #[tokio::test]
    async fn response_memory_and_compute_permits_follow_real_ownership() {
        let state = state();
        let mut responses = Vec::new();
        for _ in 0..MAX_RESPONSES {
            responses.push(run_job(state.clone(), |_| Ok(1u8)).await.unwrap());
        }
        assert_eq!(state.responses.available_permits(), 0);
        assert_eq!(
            run_job(state.clone(), |_| Ok(1u8)).await.unwrap_err().code,
            1003
        );
        drop(responses);
        assert_eq!(state.responses.available_permits(), MAX_RESPONSES);
        let _reserved = state.compute.clone().acquire_owned().await.unwrap();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = std::sync::mpsc::channel();
        let copy = state.clone();
        let task = tokio::spawn(async move {
            run_job(copy, move |_| {
                started_tx.send(()).unwrap();
                finish_rx.recv().unwrap();
                Ok(1u8)
            })
            .await
        });
        started_rx.await.unwrap();
        task.abort();
        let _ = task.await;
        assert_eq!(state.compute.available_permits(), 0);
        assert_eq!(
            run_job(state.clone(), |_| Ok(1u8)).await.unwrap_err().code,
            1003
        );
        finish_tx.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while state.compute.available_permits() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn serialization_is_bounded_before_response_creation() {
        let state = state();
        assert_eq!(
            run_job(state.clone(), |_| Ok("x".repeat(MAX_RESPONSE_BYTES)))
                .await
                .unwrap_err()
                .code,
            1004
        );
        assert_eq!(state.compute.available_permits(), MAX_COMPUTE_TASKS);
        assert_eq!(state.responses.available_permits(), MAX_RESPONSES);
    }
    #[tokio::test]
    async fn admission_precedes_body_reading_and_keeps_health_available() {
        let state = state();
        let _all = state
            .requests
            .clone()
            .acquire_many_owned(MAX_HTTP_REQUESTS as u32)
            .await
            .unwrap();
        let response = app(state.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/resolve")
                    .header("content-type", "application/json")
                    .body(Body::from("{"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let health = app(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);
        drop(_all);
        let info = app(state)
            .oneshot(
                Request::builder()
                    .uri("/api/v1/info")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(info.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn boundary_supports_progressive_lod_zoom_and_viewport_bbox() {
        use axum::body::to_bytes;
        use terrabound_core::simplify_features;

        let base =
            InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
                .unwrap();
        let mut levels: [Option<Arc<TerraBoundEngine>>; 4] = [None, None, None, None];
        for level in LodLevel::ALL {
            if let Ok(simplified) =
                simplify_features(base.features(), &level.default_simplify_options())
            {
                let eng = InMemoryEngine::from_features(simplified).unwrap();
                levels[level.as_u8() as usize] = Some(Arc::new(TerraBoundEngine::from(eng)));
            }
        }
        let primary = Arc::new(TerraBoundEngine::from(base));
        let lods = Arc::new(MultiLodEngine::from_engines(primary, levels));
        let state = AppState::with_lods(lods);

        // Zoom 2 -> L0 (or nearest loaded tier); check valid response
        let res = app(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/boundary?zoom=2&format=compact")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // Viewport bbox that misses all sample features returns 0 items
        let empty_res = app(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/boundary?bbox=-179,-89,-178,-88&zoom=14&format=compact")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(empty_res.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(empty_res.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["data"]["count"], 0);

        // Invalid zoom / lod / bbox rejected with 400
        for bad_uri in [
            "/api/v1/boundary?zoom=30",
            "/api/v1/boundary?lod=4",
            "/api/v1/boundary?bbox=10,0,5,5",
            "/api/v1/boundary?max_level=9",
        ] {
            let err_res = app(state.clone())
                .oneshot(Request::builder().uri(bad_uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(err_res.status(), StatusCode::BAD_REQUEST, "{bad_uri}");
        }

        // Exact stable_id boundary lookup returns the matching feature
        let sid_res = app(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/boundary?stable_id=sample_district")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sid_res.status(), StatusCode::OK);
        let sid_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(sid_res.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(sid_json["numberReturned"], 1);
        assert_eq!(sid_json["features"][0]["id"], "sample_district");
    }

    #[tokio::test]
    async fn open_server_lods_enforces_l3_and_loads_i18n_for_lod_dir() {
        use axum::body::to_bytes;
        use terrabound_core::{simplify_features, write_dataset};

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = TempDir(
            std::env::temp_dir().join(format!("tb-srv-lod-{}-{nanos}", std::process::id())),
        );
        std::fs::create_dir_all(&dir.0).unwrap();

        let base =
            InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
                .unwrap();
        let lod_dir = dir.0.join("lods");
        std::fs::create_dir_all(&lod_dir).unwrap();
        for level in [LodLevel::L0, LodLevel::L1, LodLevel::L2] {
            let simplified =
                simplify_features(base.features(), &level.default_simplify_options()).unwrap();
            let eng = InMemoryEngine::from_features(simplified).unwrap();
            write_dataset(&eng, lod_dir.join(level.file_name())).unwrap();
        }

        let make_args = |allow_degraded_lod: bool, i18n: Option<PathBuf>| ServerArgs {
            data: PathBuf::from("data/sample/sample.geojson"),
            release: None,
            lod_dir: Some(lod_dir.clone()),
            allow_degraded_lod,
            mode: EngineModeArg::Mmap,
            cache_mb: 16,
            i18n: i18n.into_iter().collect(),
            extension: Vec::new(),
            extension_dir: None,
            cors: false,
            host: "127.0.0.1".into(),
            port: 8080,
        };

        // Without l3.fgb and allow_degraded_lod=false, startup fails
        assert!(open_server_lods(&make_args(false, None)).is_err());

        // With allow_degraded_lod=true, startup succeeds and reports degraded primary_source="l2"
        let degraded = open_server_lods(&make_args(true, None)).unwrap();
        assert_eq!(degraded.primary_source(), "l2");

        // Write l3.fgb and verify valid/invalid --i18n with --lod-dir
        write_dataset(&base, lod_dir.join(LodLevel::L3.file_name())).unwrap();
        let bad_i18n = dir.0.join("missing_i18n");
        assert!(open_server_lods(&make_args(false, Some(bad_i18n))).is_err());

        let good_i18n = dir.0.join("i18n");
        std::fs::create_dir_all(&good_i18n).unwrap();
        let fr_pack = br#"{"schema_version":1,"identity_schema":1,"lang":"fr","adm0":{"COUNTRY_FR":{"name":"France","adm3":{"sample_district":{"name":"Region Test"}}}}}"#;
        std::fs::write(good_i18n.join("fr.json"), fr_pack).unwrap();
        std::fs::write(
            good_i18n.join("manifest.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": 1,
                "identity_schema": 1,
                "languages": {
                    "fr": {
                        "file": "fr.json",
                        "size_bytes": 142,
                        "sha256": "d6ce80773ce40f6193a4ca15aef2827b3c238ed7e04bd7d292bcd1a75156cafb"
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let lods = open_server_lods(&make_args(false, Some(good_i18n))).unwrap();
        assert_eq!(lods.primary_source(), "l3");
        let state = AppState::with_lods(lods);
        let info_resp = app(state)
            .oneshot(
                Request::builder()
                    .uri("/api/v1/info")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let info_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(info_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(info_json["data"]["primary_source"], "l3");
        assert_eq!(
            info_json["data"]["loaded_languages"],
            serde_json::json!(["fr"])
        );
    }

    #[tokio::test]
    async fn cgcs2000_resolve_convert_info_and_boundary_output_work_end_to_end() {
        use axum::body::to_bytes;
        let state = state();

        // /api/v1/info exposes crs and coord_type
        let info_resp = app(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/info")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(info_resp.status(), StatusCode::OK);
        let info_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(info_resp.into_body(), 16384).await.unwrap()).unwrap();
        assert_eq!(info_json["data"]["crs"], "EPSG:4326");
        assert_eq!(info_json["data"]["coord_type"], "wgs84");

        // /api/v1/resolve accepts coord_type="cgcs2000"
        let res_resp = app(state.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/resolve")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"longitude":0.5,"latitude":0.5,"coord_type":"cgcs2000"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_resp.status(), StatusCode::OK);
        let res_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(res_resp.into_body(), 16384).await.unwrap()).unwrap();
        assert_eq!(res_json["data"]["stable_id"], "sample_district");

        // /api/v1/convert converts between cgcs2000, gcj02, bd09, wgs84
        let conv_resp = app(state.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/convert")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"longitude":116.4074,"latitude":39.9042,"from":"cgcs2000","to":"gcj02"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(conv_resp.status(), StatusCode::OK);
        let conv_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(conv_resp.into_body(), 16384).await.unwrap()).unwrap();
        assert_eq!(conv_json["data"]["coord_type"], "gcj02");
        assert!(conv_json["data"]["epsg"].is_null());
        assert!((conv_json["data"]["longitude"].as_f64().unwrap() - 116.4074).abs() > 0.001);

        // /api/v1/boundary?output_coord_type=cgcs2000 emits EPSG:4490 crs and header
        let b_cgcs = app(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/boundary?output_coord_type=cgcs2000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(b_cgcs.status(), StatusCode::OK);
        assert_eq!(b_cgcs.headers()["x-terrabound-coord-type"], "cgcs2000");
        let b_cgcs_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(b_cgcs.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(b_cgcs_json["crs"]["properties"]["name"], "EPSG:4490");
        assert_eq!(b_cgcs_json["numberReturned"], 1);

        // /api/v1/boundary?format=compact&output_coord_type=cgcs2000
        let b_compact = app(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/boundary?format=compact&output_coord_type=cgcs2000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(b_compact.status(), StatusCode::OK);
        let b_compact_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(b_compact.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(b_compact_json["data"]["coord_type"], "cgcs2000");

        // Invalid output_coord_type is rejected with 400
        let b_bad = app(state)
            .oneshot(
                Request::builder()
                    .uri("/api/v1/boundary?output_coord_type=unknown")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(b_bad.status(), StatusCode::BAD_REQUEST);
    }
}
