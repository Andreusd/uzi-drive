//! Axum HTTPS/HTTP web server + PIN authentication + REST API + File Explorer + static SPA.

use crate::auth::{AuthManager, COOKIE_NAME, PairResult, extract_request_token};
use crate::config::{AppConfig, DriveConfig, VERSION, load_app_config, project_root, resolve_drive};
use crate::controller::{get_status, power_off, power_on, request_cancel};
use crate::files::{
    FileAccessError, build_entry, build_zip_tempfile, create_folder, delete_path, get_mounted_root,
    list_directory, rename_or_move, resolve_jailed_path, resolve_upload_destination, search_files,
};
use crate::tls::{detect_lan_ip, load_or_generate_tls_config, local_hostname};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::Stream;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoServerBuilder;
use hyper_util::service::TowerToHyperService;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_rustls::TlsAcceptor;
use tokio_util::io::ReaderStream;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tracing::{debug, info, warn};

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<AuthManager>,
    pub tls_enabled: bool,
    pub require_pin: bool,
    pub tray_notify: Option<Arc<Notify>>,
    pub drive_locks: Arc<StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
    pub client_dist: PathBuf,
    /// Optional overrides used in automated tests (None in production).
    pub config_override: Option<AppConfig>,
    pub root_override: Option<PathBuf>,
}

impl AppState {
    pub fn new(
        auth: Arc<AuthManager>,
        tls_enabled: bool,
        require_pin: bool,
        tray_notify: Option<Arc<Notify>>,
    ) -> Self {
        Self {
            auth,
            tls_enabled,
            require_pin,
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

    fn is_authenticated(&self, headers: &HeaderMap, query: Option<&str>) -> bool {
        if !self.require_pin {
            return true;
        }
        self.auth.reload_if_changed();
        extract_request_token(headers, query)
            .is_some_and(|tok| self.auth.verify_token(&tok))
    }
}

pub struct ApiError {
    status: StatusCode,
    detail: String,
    code: Option<&'static str>,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: None,
        }
    }

    pub fn with_code(
        status: StatusCode,
        code: &'static str,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: Some(code),
        }
    }
}

impl From<FileAccessError> for ApiError {
    fn from(err: FileAccessError) -> Self {
        let status = StatusCode::from_u16(err.status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Self {
            status,
            detail: err.detail,
            code: None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = if let Some(code) = self.code {
            json!({ "detail": self.detail, "code": code })
        } else {
            json!({ "detail": self.detail })
        };
        (self.status, Json(body)).into_response()
    }
}

pub fn get_lan_ip() -> String {
    detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string())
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
struct PairPayload {
    pin: String,
}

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

// --- Auth Middleware & Endpoints ---

async fn require_auth_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if !state.is_authenticated(req.headers(), req.uri().query()) {
        return Err(ApiError::with_code(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Authentication required. Enter your UziDrive PIN.",
        ));
    }
    Ok(next.run(req).await)
}

async fn api_info(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Json<Value> {
    let cfg = state.load_cfg();
    let ip = get_lan_ip();
    let scheme = if state.tls_enabled { "https" } else { "http" };
    let authenticated = state.is_authenticated(&headers, uri.query());
    Json(json!({
        "name": "UziDrive",
        "version": VERSION,
        "hostname": local_hostname(),
        "lan_ip": ip,
        "port": cfg.web_port,
        "lan_url": format!("{scheme}://{ip}:{}", cfg.web_port),
        "tls": state.tls_enabled,
        "require_pin": state.require_pin,
        "authenticated": authenticated,
        "drive_count": cfg.drives.len(),
    }))
}

async fn api_pair(
    State(state): State<AppState>,
    Json(payload): Json<PairPayload>,
) -> Response {
    state.auth.reload_if_changed();
    match state.auth.pair_with_pin(&payload.pin) {
        PairResult::Ok(token) => {
            let secure_flag = if state.tls_enabled { "; Secure" } else { "" };
            let cookie = format!(
                "{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000{secure_flag}"
            );
            let mut resp = (
                StatusCode::OK,
                Json(json!({ "ok": true, "token": token })),
            )
                .into_response();
            if let Ok(val) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, val);
            }
            resp
        }
        PairResult::InvalidPin => (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "ok": false,
                "code": "invalid_pin",
                "detail": "Invalid PIN. Check the UziDrive tray icon or run 'uzidrive pin'."
            })),
        )
            .into_response(),
        PairResult::LockedOut { retry_after_secs } => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "ok": false,
                "code": "locked_out",
                "retry_after_secs": retry_after_secs,
                "detail": format!("Too many failed attempts. Try again in {retry_after_secs}s.")
            })),
        )
            .into_response(),
    }
}

async fn api_logout(State(state): State<AppState>) -> Response {
    let secure_flag = if state.tls_enabled { "; Secure" } else { "" };
    let cookie = format!("{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{secure_flag}");
    let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

// --- Drive Power & Status Handlers ---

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
    if drv.is_internal() {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "not_supported",
            format!("{} is internal storage and does not support power control.", drv.name),
        ));
    }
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
    if drv.is_internal() {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "not_supported",
            format!("{} is internal storage and does not support power control.", drv.name),
        ));
    }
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
    if drv.is_internal() {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "not_supported",
            format!("{} is internal storage and does not support power control.", drv.name),
        ));
    }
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
    let mut svc = ServeFile::new(&target);
    let mut resp = svc
        .try_call(req)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("File serve error: {e}")))?
        .into_response();
    if let Ok(val) = HeaderValue::from_str(&disposition) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, val);
    }
    Ok(resp)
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
    if drv.read_only {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "read_only",
            format!("{} is configured as read-only.", drv.name),
        ));
    }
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
    if drv.read_only {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "read_only",
            format!("{} is configured as read-only.", drv.name),
        ));
    }
    let entry = create_folder(&drv, &payload.path, &payload.name, state.root_override.as_deref())?;
    Ok(Json(json!({ "ok": true, "entry": entry })))
}

async fn api_rename(
    State(state): State<AppState>,
    AxumPath(drive_id): AxumPath<String>,
    Json(payload): Json<RenamePayload>,
) -> Result<Json<Value>, ApiError> {
    let (_, drv) = state.resolve_or_404(&drive_id)?;
    if drv.read_only {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "read_only",
            format!("{} is configured as read-only.", drv.name),
        ));
    }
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
    if drv.read_only {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "read_only",
            format!("{} is configured as read-only.", drv.name),
        ));
    }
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

    let protected_api = Router::new()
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
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_auth_middleware,
        ));

    let public_api = Router::new()
        .route("/info", get(api_info))
        .route("/pair", post(api_pair))
        .route("/logout", post(api_logout));

    let api_router = public_api.merge(protected_api).fallback(api_not_found);

    let mut router = Router::new().nest("/api", api_router);

    if state.client_dist.is_dir() {
        let index_html = state.client_dist.join("index.html");
        let spa_service = ServeDir::new(&state.client_dist)
            .not_found_service(ServeFile::new(index_html));
        router = router.fallback_service(spa_service);
    }

    router.with_state(state).layer(cors)
}

async fn redirect_http_to_https(mut stream: TcpStream, port: u16) {
    let mut buf = [0u8; 2048];
    let n = match tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buf)).await {
        Ok(Ok(n)) if n > 0 => n,
        _ => return,
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut lines = req.lines();
    let target = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .filter(|p| p.starts_with('/'))
        .unwrap_or("/");
    let host = lines
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.eq_ignore_ascii_case("host") {
                Some(v.trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| format!("{}:{port}", get_lan_ip()));
    let location = format!("https://{host}{target}");
    let body = format!("Redirecting to {location}\n");
    let resp = format!(
        "HTTP/1.1 302 Found\r\n\
         Location: {location}\r\n\
         Content-Type: text/plain\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;
}

pub struct WebServerController {
    addr: SocketAddr,
    bind_host: String,
    bind_port: u16,
    tls_enabled: bool,
    require_pin: bool,
    app: Router,
    acceptor: Option<TlsAcceptor>,
    running: tokio::sync::Mutex<Option<(tokio::sync::watch::Sender<bool>, tokio::task::JoinHandle<()>)>>,
}

impl WebServerController {
    pub async fn is_running(&self) -> bool {
        self.running.lock().await.is_some()
    }

    pub async fn start_listener(&self) -> Result<(), String> {
        let mut guard = self.running.lock().await;
        if guard.is_some() {
            return Ok(());
        }
        let listener = tokio::net::TcpListener::bind(self.addr)
            .await
            .map_err(|e| format!("Failed to bind {}: {e}", self.addr))?;

        let lan_ip = get_lan_ip();
        let scheme = if self.tls_enabled { "https" } else { "http" };
        info!(
            "Starting UziDrive Web (Rust) on {scheme}://{}:{} (LAN: {scheme}://{lan_ip}:{}, TLS={}, PIN={})",
            self.bind_host, self.bind_port, self.bind_port, self.tls_enabled, self.require_pin
        );

        let (tx, mut rx) = tokio::sync::watch::channel(false);
        let app = self.app.clone();
        let acceptor = self.acceptor.clone();
        let bind_port = self.bind_port;

        let task = if let Some(acceptor) = acceptor {
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = rx.changed() => break,
                        accept_res = listener.accept() => {
                            let (stream, peer) = match accept_res {
                                Ok(pair) => pair,
                                Err(e) => {
                                    warn!("TCP accept error: {}", e);
                                    tokio::time::sleep(Duration::from_millis(50)).await;
                                    continue;
                                }
                            };
                            let _ = stream.set_nodelay(true);
                            let acceptor_c = acceptor.clone();
                            let router_c = app.clone();
                            tokio::spawn(async move {
                                let mut first = [0u8; 1];
                                match tokio::time::timeout(Duration::from_secs(5), stream.peek(&mut first)).await {
                                    Ok(Ok(1)) if first[0] != 0x16 => {
                                        redirect_http_to_https(stream, bind_port).await;
                                        return;
                                    }
                                    Ok(Ok(1)) => {}
                                    _ => return,
                                }
                                let tls_stream = match tokio::time::timeout(
                                    Duration::from_secs(10),
                                    acceptor_c.accept(stream),
                                )
                                .await
                                {
                                    Ok(Ok(s)) => s,
                                    Ok(Err(e)) => {
                                        debug!("TLS handshake error from {peer}: {e}");
                                        return;
                                    }
                                    Err(_) => {
                                        debug!("TLS handshake timed out from {peer}");
                                        return;
                                    }
                                };
                                let io = TokioIo::new(tls_stream);
                                let service = TowerToHyperService::new(router_c);
                                if let Err(e) = AutoServerBuilder::new(TokioExecutor::new())
                                    .serve_connection_with_upgrades(io, service)
                                    .await
                                {
                                    debug!("HTTPS connection error from {peer}: {e}");
                                }
                            });
                        }
                    }
                }
            })
        } else {
            tokio::spawn(async move {
                let _ = axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = rx.changed().await;
                    })
                    .await;
            })
        };

        *guard = Some((tx, task));
        Ok(())
    }

    pub async fn stop_listener(&self) {
        if let Some((tx, task)) = self.running.lock().await.take() {
            let _ = tx.send(true);
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
            info!("UziDrive Web UI server stopped");
        }
    }

    pub async fn toggle(&self) -> Result<bool, String> {
        let now_enabled = if self.is_running().await {
            self.stop_listener().await;
            false
        } else {
            self.start_listener().await?;
            true
        };
        let mut cfg = load_app_config();
        cfg.web_enabled = now_enabled;
        if let Err(e) = crate::config::save_app_config_to(&cfg, &crate::config::config_path()) {
            warn!("Failed saving web_enabled to config.json: {e}");
        }
        Ok(now_enabled)
    }
}

pub async fn run_server(
    host: Option<String>,
    port: Option<u16>,
    enable_tray: bool,
    no_tls: bool,
    no_pin: bool,
) -> Result<(), String> {
    let cfg = load_app_config();
    let bind_host = host.unwrap_or(cfg.web_host);
    let bind_port = port.unwrap_or(cfg.web_port);
    let tls_enabled = cfg.tls && !no_tls;
    let require_pin = cfg.require_pin && !no_pin;
    let web_enabled = cfg.web_enabled;

    let auth = Arc::new(AuthManager::load_or_create()?);
    if require_pin {
        info!("Pairing PIN: {}", auth.pin());
    }

    let tray_notify = if enable_tray {
        Some(Arc::new(Notify::new()))
    } else {
        None
    };

    let state = AppState::new(auth.clone(), tls_enabled, require_pin, tray_notify.clone());
    let app = create_router(state);

    let addr: SocketAddr = format!("{bind_host}:{bind_port}")
        .parse()
        .map_err(|e| format!("Invalid bind address {bind_host}:{bind_port}: {e}"))?;

    let acceptor = if tls_enabled {
        Some(TlsAcceptor::from(load_or_generate_tls_config()?))
    } else {
        None
    };

    let web_ctrl = Arc::new(WebServerController {
        addr,
        bind_host,
        bind_port,
        tls_enabled,
        require_pin,
        app,
        acceptor,
        running: tokio::sync::Mutex::new(None),
    });

    if web_enabled {
        web_ctrl.start_listener().await?;
    } else {
        info!("UziDrive Web UI disabled (web_enabled=false); toggleable live from tray.");
    }

    if let Some(notify) = tray_notify {
        let auth_c = auth.clone();
        let ctrl_c = web_ctrl.clone();
        tokio::spawn(async move {
            if let Err(e) = crate::tray::run_tray_loop(
                Some(notify),
                Some(auth_c),
                Some(ctrl_c),
                tls_enabled,
                require_pin,
            )
            .await
            {
                warn!("System tray stopped: {}", e);
            }
        });
    }

    shutdown_signal().await;
    web_ctrl.stop_listener().await;
    Ok(())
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

    fn make_test_app(mounted: bool, require_pin: bool) -> (TempDir, PathBuf, Router) {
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

        let auth = Arc::new(AuthManager::for_test(
            "654321",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ));
        let mut state = AppState::new(auth, true, require_pin, None);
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
    async fn pin_auth_blocks_unauthenticated_and_allows_paired_cookie_and_bearer() {
        let (_tmp, _root, app) = make_test_app(true, true);

        // /api/info is public and reports require_pin=true, authenticated=false
        let r_info = app
            .clone()
            .oneshot(Request::builder().uri("/api/info").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r_info.status(), StatusCode::OK);
        let j_info = read_json(r_info).await;
        assert_eq!(j_info["require_pin"], true);
        assert_eq!(j_info["tls"], true);
        assert_eq!(j_info["authenticated"], false);

        // Protected route rejected with 401
        let r_unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/files")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_unauth.status(), StatusCode::UNAUTHORIZED);

        // Wrong PIN rejected with 401
        let r_bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/pair")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"pin":"000000"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_bad.status(), StatusCode::UNAUTHORIZED);

        // Correct PIN returns token + Set-Cookie
        let r_pair = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/pair")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"pin":"654321"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_pair.status(), StatusCode::OK);
        let set_cookie = r_pair.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .to_string();
        assert!(set_cookie.contains("uzidrive_token="));
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("Secure"));
        let j_pair = read_json(r_pair).await;
        let token = j_pair["token"].as_str().unwrap().to_string();

        // Authorized via Bearer header
        let r_bearer = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/files")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_bearer.status(), StatusCode::OK);

        // Authorized via HttpOnly Cookie (used by <video>, <img>, <a download>)
        let r_cookie = app
            .oneshot(
                Request::builder()
                    .uri("/api/drives/demo/stream?path=Movies/notes.txt")
                    .header(header::COOKIE, format!("uzidrive_token={token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_cookie.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn info_and_list_files_hide_system_folders() {
        let (_tmp, _root, app) = make_test_app(true, false);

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
        let (_tmp, _root, app) = make_test_app(true, false);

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
        let (_tmp, _root, app) = make_test_app(false, false);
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
        let (_tmp, root, app) = make_test_app(true, false);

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

    #[tokio::test]
    async fn internal_read_only_drive_allows_reads_and_blocks_writes_and_power() {
        let tmp = TempDir::new().unwrap();
        let home_root = tmp.path().join("FakeHome");
        std::fs::create_dir(&home_root).unwrap();
        std::fs::write(home_root.join("readme.txt"), "internal-content").unwrap();

        let cfg = AppConfig {
            drives: vec![DriveConfig {
                id: "internal".into(),
                name: "Internal Storage".into(),
                kind: crate::config::DriveKind::Internal,
                read_only: true,
                show_in_tray: Some(false),
                mountpoint: home_root.to_string_lossy().into_owned(),
                notifications: false,
                ..Default::default()
            }],
            ..Default::default()
        };

        let auth = Arc::new(AuthManager::for_test(
            "654321",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ));
        let mut state = AppState::new(auth, true, false, None);
        state.config_override = Some(cfg);
        let app = create_router(state);

        // Status reports internal, mounted, read_only=true
        let r_drv = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/drives/internal")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_drv.status(), StatusCode::OK);
        let j_drv = read_json(r_drv).await;
        assert_eq!(j_drv["kind"], "internal");
        assert_eq!(j_drv["read_only"], true);
        assert_eq!(j_drv["state"], "mounted");

        // Listing works without root_override (uses expanded_mountpoint directly)
        let r_list = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/drives/internal/files")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_list.status(), StatusCode::OK);
        let j_list = read_json(r_list).await;
        assert_eq!(j_list["entries"][0]["name"], "readme.txt");

        // Power controls rejected with 400
        for ep in ["on", "off", "cancel"] {
            let r_pwr = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(format!("/api/drives/internal/{ep}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r_pwr.status(), StatusCode::BAD_REQUEST);
        }

        // Write operations rejected with 403
        let r_mkdir = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/drives/internal/mkdir")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"path":"","name":"NewDir"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_mkdir.status(), StatusCode::FORBIDDEN);

        let r_rename = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/drives/internal/rename")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"path":"readme.txt","new_name":"hacked.txt"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_rename.status(), StatusCode::FORBIDDEN);

        let r_del = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/drives/internal/delete")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"path":"readme.txt"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_del.status(), StatusCode::FORBIDDEN);
        assert!(home_root.join("readme.txt").exists());
    }
}
