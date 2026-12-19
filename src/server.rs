//! Axum web server + REST API + File Explorer + static SPA for UziDrive.

use crate::config::{AppConfig, DriveConfig, VERSION, load_app_config, project_root, resolve_drive};
use crate::controller::{get_status, power_off, power_on, request_cancel};
use crate::files::{
    FileAccessError, build_entry, build_zip_tempfile, create_folder, delete_path, get_mounted_root,
    list_directory, rename_or_move, resolve_jailed_path, resolve_upload_destination, search_files,
};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::Stream;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context, Poll};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_util::io::ReaderStream;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tracing::{error, info, warn};

#[derive(Clone)]
pub struct AppState {
    pub tray_notify: Option<Arc<Notify>>,
    pub drive_locks: Arc<StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
    pub client_dist: PathBuf,
    /// Optional overrides used in automated tests (None in production).
    pub config_override: Option<AppConfig>,
    pub root_override: Option<PathBuf>,
}

impl AppState {
    pub fn new(tray_notify: Option<Arc<Notify>>) -> Self {
        Self {
            tray_notify,
            drive_locks: Arc::new(StdMutex::new(HashMap::new())),
            client_dist: project_root().join("client").join("dist"),
            config_override: None,
            root_override: None,
        }
    }

    fn load_cfg(&self) -> AppConfig {
        self.config_override
            .clone()
            .unwrap_or_else(load_app_config)
    }

    fn resolve_or_404(&self, drive_id: &str) -> Result<(AppConfig, DriveConfig), ApiError> {
        let app_cfg = self.load_cfg();
        match resolve_drive(&app_cfg, Some(drive_id)) {
            Ok(drv) => Ok((app_cfg, drv)),
            Err(msg) => Err(ApiError::new(StatusCode::NOT_FOUND, msg)),
        }
    }

    fn get_drive_lock(&self, drive_id: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.drive_locks.lock().expect("drive_locks poisoned");
        map.entry(drive_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    fn notify_tray(&self) {
        if let Some(ref notify) = self.tray_notify {
            notify.notify_one();
        }
    }
}

pub struct ApiError {
    status: StatusCode,
    detail: String,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }
}

impl From<FileAccessError> for ApiError {
    fn from(err: FileAccessError) -> Self {
        let status = StatusCode::from_u16(err.status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Self {
            status,
            detail: err.detail,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "detail": self.detail }))).into_response()
    }
}

pub fn get_lan_ip() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|sock| {
            sock.connect("192.0.2.1:80")?;
            sock.local_addr()
        })
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_string())
}

fn get_hostname() -> String {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if rc == 0 {
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        if let Ok(s) = std::str::from_utf8(&buf[..len])
            && !s.is_empty()
        {
            return s.to_string();
        }
    }
    "localhost".to_string()
}

/// Streams a temporary file asynchronously and removes it on Drop (even if client disconnects).
struct TempFileCleanupStream {
    inner: ReaderStream<tokio::fs::File>,
    path: PathBuf,
}

impl Stream for TempFileCleanupStream {
    type Item = Result<axum::body::Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

impl Drop for TempFileCleanupStream {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

// --- Query & Body Payloads ---

#[derive(Deserialize)]
struct WaitQuery {
    #[serde(default)]
    wait: bool,
}

#[derive(Deserialize)]
struct OffQuery {
    #[serde(default)]
    wait: bool,
    #[serde(default)]
    no_wait: bool,
}

#[derive(Deserialize)]
struct ListFilesQuery {
    #[serde(default)]
    path: String,
    #[serde(default)]
    show_hidden: bool,
    #[serde(default = "default_sort_by")]
    sort_by: String,
    #[serde(default = "default_sort_dir")]
    sort_dir: String,
}

fn default_sort_by() -> String {
    "name".to_string()
}
fn default_sort_dir() -> String {
    "asc".to_string()
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    show_hidden: bool,
}

#[derive(Deserialize)]
struct PathQuery {
    path: String,
}

#[derive(Deserialize)]
struct MkdirPayload {
    #[serde(default)]
    path: String,
    name: String,
}

#[derive(Deserialize)]
struct RenamePayload {
    path: String,
    #[serde(default)]
    new_name: Option<String>,
    #[serde(default)]
    dest_dir: Option<String>,
}

#[derive(Deserialize)]
struct DeletePayload {
    path: String,
}

// --- Route Handlers ---

async fn api_info(State(state): State<AppState>) -> Json<Value> {
    let cfg = state.load_cfg();
    let ip = get_lan_ip();
    Json(json!({
        "name": "UziDrive",
        "version": VERSION,
        "hostname": get_hostname(),
        "lan_ip": ip,
        "port": cfg.web_port,
        "lan_url": format!("http://{}:{}", ip, cfg.web_port),
        "drive_count": cfg.drives.len(),
    }))
}

async fn api_list_drives(State(state): State<AppState>) -> Json<Value> {
    let cfg = state.load_cfg();
    let mut statuses = Vec::with_capacity(cfg.drives.len());
    for drv in &cfg.drives {
        statuses.push(get_status(drv, true).await);
    }
    Json(json!({ "drives": statuses }))
}

async fn api_get_drive(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let status = get_status(&drv, true).await;
    Ok(Json(json!(status)))
}

async fn api_drive_on(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    Query(q): Query<WaitQuery>,
) -> Result<Json<Value>, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let lock = state.get_drive_lock(&drv.id);

    if q.wait {
        let _guard = lock.lock().await;
        let res = power_on(&drv, true, false, None).await;
        state.notify_tray();
        return Ok(Json(json!(res)));
    }

    let Ok(guard) = lock.try_lock_owned() else {
        let st = get_status(&drv, false).await;
        return Ok(Json(json!({
            "ok": true,
            "code": "in_progress",
            "drive_id": drv.id,
            "message": format!("An operation is already running on {}.", drv.name),
            "status": st,
        })));
    };

    let drv_c = drv.clone();
    let state_c = state.clone();
    tokio::spawn(async move {
        let _guard = guard;
        state_c.notify_tray();
        let _ = power_on(&drv_c, true, false, None).await;
        state_c.notify_tray();
    });

    let st = get_status(&drv, false).await;
    Ok(Json(json!({
        "ok": true,
        "code": "started",
        "drive_id": drv.id,
        "message": format!("Turning ON {}...", drv.name),
        "status": st,
    })))
}

async fn api_drive_off(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    Query(q): Query<OffQuery>,
) -> Result<Json<Value>, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let lock = state.get_drive_lock(&drv.id);

    if q.wait || q.no_wait {
        let _guard = lock.lock().await;
        let res = power_off(&drv, !q.no_wait, None, None).await;
        state.notify_tray();
        return Ok(Json(json!(res)));
    }

    let Ok(guard) = lock.try_lock_owned() else {
        let st = get_status(&drv, false).await;
        return Ok(Json(json!({
            "ok": true,
            "code": "in_progress",
            "drive_id": drv.id,
            "message": format!("An operation is already running on {}.", drv.name),
            "status": st,
        })));
    };

    let drv_c = drv.clone();
    let state_c = state.clone();
    tokio::spawn(async move {
        let _guard = guard;
        state_c.notify_tray();
        let _ = power_off(&drv_c, true, None, None).await;
        state_c.notify_tray();
    });

    let st = get_status(&drv, false).await;
    Ok(Json(json!({
        "ok": true,
        "code": "started",
        "drive_id": drv.id,
        "message": format!("Powering OFF {}...", drv.name),
        "status": st,
    })))
}

async fn api_drive_cancel(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    request_cancel(Some(&drv.id));
    state.notify_tray();
    Ok(Json(json!({
        "ok": true,
        "code": "cancel_requested",
        "drive_id": drv.id,
        "message": format!("Cancelled waiting power-off for {}.", drv.name),
    })))
}

// --- File Explorer Handlers ---

async fn api_list_files(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    Query(q): Query<ListFilesQuery>,
) -> Result<Json<Value>, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let root_ov = state.root_override.clone();
    let listing = tokio::task::spawn_blocking(move || {
        list_directory(
            &drv,
            &q.path,
            q.show_hidden,
            &q.sort_by,
            &q.sort_dir,
            root_ov.as_deref(),
        )
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(json!(listing)))
}

async fn api_search_files(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<Value>, ApiError> {
    if q.q.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Search query cannot be empty.",
        ));
    }
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let root_ov = state.root_override.clone();
    let listing = tokio::task::spawn_blocking(move || {
        search_files(&drv, &q.q, &q.path, q.show_hidden, 150, root_ov.as_deref())
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    Ok(Json(json!(listing)))
}

fn resolve_drive_target(
    drv: &DriveConfig,
    rel_path: &str,
    root_override: Option<&std::path::Path>,
) -> Result<(PathBuf, PathBuf), FileAccessError> {
    let root = match root_override {
        Some(p) => std::fs::canonicalize(p)
            .map_err(|e| FileAccessError::new(500, format!("Drive root inaccessible: {e}")))?,
        None => get_mounted_root(drv)?,
    };
    let target = resolve_jailed_path(&root, rel_path, true)?;
    Ok((root, target))
}

async fn serve_file_with_disposition(
    target: PathBuf,
    req: Request,
    disposition: String,
) -> Result<Response, ApiError> {
    use tower_http::services::ServeFile;
    let svc = ServeFile::new(&target);
    let mut resp = tower_service_call(svc, req).await?;
    if let Ok(val) = HeaderValue::from_str(&disposition) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, val);
    }
    Ok(resp)
}

async fn tower_service_call(
    mut svc: ServeFile,
    req: Request,
) -> Result<Response, ApiError> {
    use tower_http::services::fs::ServeFileSystemResponseBody;
    let resp: axum::http::Response<ServeFileSystemResponseBody> = svc
        .try_call(req)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("File serve error: {e}")))?;
    Ok(resp.into_response())
}

async fn api_download_file(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    Query(q): Query<PathQuery>,
    req: Request,
) -> Result<Response, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let (root, target) = resolve_drive_target(&drv, &q.path, state.root_override.as_deref())?;

    if target.is_dir() {
        let drv_c = drv.clone();
        let path_c = q.path.clone();
        let (tmp_zip, zip_name, size) = tokio::task::spawn_blocking(move || {
            build_zip_tempfile(&drv_c, &path_c, Some(&root))
        })
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

        let file = tokio::fs::File::open(&tmp_zip).await.map_err(|e| {
            let _ = std::fs::remove_file(&tmp_zip);
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("Cannot open zip: {e}"))
        })?;
        let stream = TempFileCleanupStream {
            inner: ReaderStream::with_capacity(file, 1024 * 1024),
            path: tmp_zip,
        };
        let encoded_name = utf8_percent_encode(&zip_name, NON_ALPHANUMERIC).to_string();
        let resp = Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/zip")
            .header(header::CONTENT_LENGTH, size.to_string())
            .header(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename*=UTF-8''{encoded_name}"),
            )
            .body(Body::from_stream(stream))
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        return Ok(resp);
    }

    let fname = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download.bin".to_string());
    let encoded = utf8_percent_encode(&fname, NON_ALPHANUMERIC).to_string();
    let safe_ascii = fname.replace('"', "_");
    let disp = format!("attachment; filename=\"{safe_ascii}\"; filename*=UTF-8''{encoded}");
    serve_file_with_disposition(target, req, disp).await
}

async fn api_stream_file(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    Query(q): Query<PathQuery>,
    req: Request,
) -> Result<Response, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let (_, target) = resolve_drive_target(&drv, &q.path, state.root_override.as_deref())?;
    if target.is_dir() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Cannot stream a directory.",
        ));
    }
    serve_file_with_disposition(target, req, "inline".to_string()).await
}

async fn api_upload_files(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    mut multipart: Multipart,
) -> Result<Json<Value>, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let mut rel_path = String::new();
    let mut overwrite = false;
    let mut uploaded = Vec::new();

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid multipart form: {e}")))?
    {
        let field_name = field.name().unwrap_or("").to_string();
        match field_name.as_str() {
            "path" => {
                rel_path = field
                    .text()
                    .await
                    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
            }
            "overwrite" => {
                let text = field
                    .text()
                    .await
                    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
                overwrite = matches!(text.trim().to_lowercase().as_str(), "true" | "1" | "yes");
            }
            "files" => {
                let fname = field
                    .file_name()
                    .map(|s| s.to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "upload.bin".to_string());

                let (root, dest) = resolve_upload_destination(
                    &drv,
                    &rel_path,
                    &fname,
                    overwrite,
                    state.root_override.as_deref(),
                )?;

                let mut out = tokio::fs::File::create(&dest).await.map_err(|e| {
                    ApiError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("Upload failed for {fname}: {e}"),
                    )
                })?;

                while let Some(chunk) = field.chunk().await.map_err(|e| {
                    let _ = std::fs::remove_file(&dest);
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("Upload stream error for {fname}: {e}"),
                    )
                })? {
                    out.write_all(&chunk).await.map_err(|e| {
                        let _ = std::fs::remove_file(&dest);
                        ApiError::new(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("Upload write failed for {fname}: {e}"),
                        )
                    })?;
                }
                out.flush().await.map_err(|e| {
                    ApiError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("Upload flush failed for {fname}: {e}"),
                    )
                })?;
                drop(out);

                let meta = std::fs::metadata(&dest).map_err(|e| {
                    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                })?;
                uploaded.push(build_entry(&root, &dest, &meta));
            }
            _ => {}
        }
    }

    let count = uploaded.len();
    Ok(Json(json!({
        "ok": true,
        "uploaded": uploaded,
        "count": count,
    })))
}

async fn api_mkdir(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    Json(payload): Json<MkdirPayload>,
) -> Result<Json<Value>, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let entry = create_folder(&drv, &payload.path, &payload.name, state.root_override.as_deref())?;
    Ok(Json(json!({ "ok": true, "entry": entry })))
}

async fn api_rename(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    Json(payload): Json<RenamePayload>,
) -> Result<Json<Value>, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let entry = rename_or_move(
        &drv,
        &payload.path,
        payload.new_name.as_deref(),
        payload.dest_dir.as_deref(),
        state.root_override.as_deref(),
    )?;
    Ok(Json(json!({ "ok": true, "entry": entry })))
}

async fn api_delete(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    Json(payload): Json<DeletePayload>,
) -> Result<Json<Value>, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    let res = delete_path(&drv, &payload.path, state.root_override.as_deref())?;
    Ok(Json(json!({
        "ok": true,
        "deleted": res.deleted,
        "name": res.name,
        "was_dir": res.was_dir,
    })))
}

async fn api_not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Not found")
}

pub fn create_router(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let upload_route = post(api_upload_files).layer(DefaultBodyLimit::disable());

    let api_router = Router::new()
        .route("/info", get(api_info))
        .route("/drives", get(api_list_drives))
        .route("/drives/{drive_id}", get(api_get_drive))
        .route("/drives/{drive_id}/on", post(api_drive_on))
        .route("/drives/{drive_id}/off", post(api_drive_off))
        .route("/drives/{drive_id}/cancel", post(api_drive_cancel))
        .route("/drives/{drive_id}/files", get(api_list_files))
        .route("/drives/{drive_id}/search", get(api_search_files))
        .route("/drives/{drive_id}/download", get(api_download_file))
        .route("/drives/{drive_id}/stream", get(api_stream_file))
        .route("/drives/{drive_id}/upload", upload_route)
        .route("/drives/{drive_id}/mkdir", post(api_mkdir))
        .route("/drives/{drive_id}/rename", post(api_rename))
        .route("/drives/{drive_id}/delete", post(api_delete))
        .fallback(api_not_found);

    let mut router = Router::new().nest("/api", api_router);

    if state.client_dist.is_dir() {
        let index_html = state.client_dist.join("index.html");
        let spa_service = ServeDir::new(&state.client_dist)
            .not_found_service(ServeFile::new(index_html));
        router = router.fallback_service(spa_service);
    }

    router.with_state(state).layer(cors)
}

pub async fn run_server(
    host: Option<String>,
    port: Option<u16>,
    enable_tray: bool,
) -> Result<(), String> {
    let cfg = load_app_config();
    let bind_host = host.unwrap_or(cfg.web_host);
    let bind_port = port.unwrap_or(cfg.web_port);

    let tray_notify = if enable_tray {
        let notify = Arc::new(Notify::new());
        let notify_c = notify.clone();
        tokio::spawn(async move {
            if let Err(e) = crate::tray::run_tray_loop(Some(notify_c)).await {
                warn!("System tray stopped: {}", e);
            }
        });
        Some(notify)
    } else {
        None
    };

    let state = AppState::new(tray_notify);
    let app = create_router(state);

    let addr: SocketAddr = format!("{bind_host}:{bind_port}")
        .parse()
        .map_err(|e| format!("Invalid bind address {bind_host}:{bind_port}: {e}"))?;

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("Failed to bind {addr}: {e}"))?;

    let lan_ip = get_lan_ip();
    info!(
        "Starting UziDrive Web (Rust) on http://{}:{} (LAN: http://{}:{})",
        bind_host, bind_port, lan_ip, bind_port
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|e| {
            error!("Server error: {}", e);
            e.to_string()
        })
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    info!("Shutdown signal received; exiting UziDrive.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;
    use http_body_util::BodyExt;
    use std::io::Cursor;
    use tempfile::TempDir;
    use tower::ServiceExt;

    fn make_test_app(mounted: bool) -> (TempDir, PathBuf, Router) {
        let tmp = TempDir::new().unwrap();
        let drive_root = tmp.path().join("FakeDrive");
        std::fs::create_dir(&drive_root).unwrap();
        std::fs::create_dir(drive_root.join("Movies")).unwrap();
        std::fs::write(drive_root.join("Movies").join("notes.txt"), "hello uzidrive").unwrap();
        std::fs::create_dir(drive_root.join("$RECYCLE.BIN")).unwrap();

        let cfg = AppConfig {
            drives: vec![DriveConfig {
                id: "demo".into(),
                name: "Demo HDD".into(),
                mountpoint: drive_root.to_string_lossy().into_owned(),
                notifications: false,
                ..Default::default()
            }],
            ..Default::default()
        };

        let mut state = AppState::new(None);
        state.config_override = Some(cfg);
        state.root_override = if mounted {
            Some(drive_root.clone())
        } else {
            None
        };
        let router = create_router(state);
        (tmp, drive_root, router)
    }

    async fn read_json(resp: Response) -> Value {
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn info_and_list_files_hide_system_folders() {
        let (_tmp, _root, app) = make_test_app(true);

        let r_info = app
            .clone()
            .oneshot(Request::builder().uri("/api/info").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r_info.status(), StatusCode::OK);
        let j = read_json(r_info).await;
        assert_eq!(j["name"], "UziDrive");

        let r_list = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/files")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_list.status(), StatusCode::OK);
        let j = read_json(r_list).await;
        let names: Vec<&str> = j["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Movies"));
        assert!(!names.contains(&"$RECYCLE.BIN"));

        let r_hidden = app
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/files?show_hidden=true")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let jh = read_json(r_hidden).await;
        let names_h: Vec<&str> = jh["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert!(names_h.contains(&"$RECYCLE.BIN"));
    }

    #[tokio::test]
    async fn blocks_path_traversal() {
        let (_tmp, _root, app) = make_test_app(true);

        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/files?path=../../etc")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);

        let r_dl = app
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/download?path=../etc/passwd")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_dl.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn unmounted_drive_returns_409() {
        let (_tmp, _root, app) = make_test_app(false);
        let r = app
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/files")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn full_crud_upload_search_stream_and_zip() {
        let (_tmp, root, app) = make_test_app(true);

        // 1. Create folder
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/drives/demo/mkdir")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"path":"","name":"Uploads"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(root.join("Uploads").is_dir());

        // 2. Upload file via multipart
        let boundary = "----UziDriveTestBoundary";
        let body = format!(
            "--{b}\r\nContent-Disposition: form-data; name=\"path\"\r\n\r\nUploads\r\n\
             --{b}\r\nContent-Disposition: form-data; name=\"overwrite\"\r\n\r\nfalse\r\n\
             --{b}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"sample.txt\"\r\nContent-Type: text/plain\r\n\r\nfile-body-123\r\n\
             --{b}--\r\n",
            b = boundary
        );
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/drives/demo/upload")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let ju = read_json(r).await;
        assert_eq!(ju["count"], 1);

        // 3. Search recursively
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/search?q=sample")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let js = read_json(r).await;
        assert_eq!(js["total"], 1);
        assert_eq!(js["entries"][0]["path"], "Uploads/sample.txt");

        // 4. Stream inline (full + HTTP Range)
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/stream?path=Uploads/sample.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let bytes = r.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"file-body-123");

        let r_range = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/stream?path=Uploads/sample.txt")
                    .header(header::RANGE, "bytes=0-3")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_range.status(), StatusCode::PARTIAL_CONTENT);
        let range_bytes = r_range.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&range_bytes[..], b"file");

        // 5. Download folder as ZIP
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/download?path=Uploads")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "application/zip");
        let zip_bytes = r.into_body().collect().await.unwrap().to_bytes();
        let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
        assert!(archive.by_name("Uploads/sample.txt").is_ok());

        // 6. Rename file
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/drives/demo/rename")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"path":"Uploads/sample.txt","new_name":"renamed.txt"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(root.join("Uploads").join("renamed.txt").exists());

        // 7. Delete folder
        let r = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/drives/demo/delete")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"path":"Uploads"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(!root.join("Uploads").exists());
    }
}
