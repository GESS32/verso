//! Routes of `/api/v1` (docs/architecture.md) and `/health`.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::Arc;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Extension, Json, Router};
use futures_util::{Stream, StreamExt};
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use tower::ServiceExt;
use tower_http::services::ServeFile;
use verso_api::manifest::{Executor, MAX_PACKAGE_BYTES, Manifest, TemplateFile, check_fields};
use verso_api::permissions::{Grants, Permission, Role};
use verso_api::signature::Signature;
use verso_api::{
    ActivateTool, Artifact, Batch, BatchItem, BatchList, BatchStatus, Capabilities, ChatRequestList, CreateBatch,
    CreateDevice, CreatePairing, CreatePipeline, CreateRun, CreatedDevice, Device, DeviceList, DraftCheck,
    EngineSwitchList, InstalledTool, InstalledToolList, Limits, LlmCatalog, LoadList, Me, NetworkList, NewVersion,
    Pairing, PerfList, Pipeline, PipelineDraft, PipelineList, PipelineTemplateList, Problem, RedeemPairing,
    ResumePipeline, RevokedDevice, RoleInfo, Run, RunList, RunStatus, ServerStats, StartBatch, StartEngine, Station,
    Status, Tool, ToolList, ToolLlm, ToolSettings, ToolVersion, UpdateDevice, UpdateNetwork, UpdatePolicy,
    UpdateToolLlm, UpdateToolSettings, Upload,
};

use crate::db::{self, Created, Keyed, NewTask, Redeemed, Refusal, Viewer};
use crate::i18n::{self, Parts, Told};
use crate::networks;
use crate::station;
use crate::tls::{Peer, client_key};
use crate::tools::ImportError;
use crate::{App, free_space, pipeline, random_token, templates, tools};
use crate::{draft, files, forecast, history, llm};

const MAX_UPLOAD_BYTES: u64 = 8 << 30;
pub(crate) const UPLOAD_TTL_SECONDS: u64 = 24 * 3600;
/// Uploads keep at least this much free, or `--disk-reserve` if it is larger.
/// ponytail: a fixed floor; a per-device quota if one client must not crowd out the others.
const UPLOAD_RESERVE: u64 = 1 << 30;
pub(crate) fn upload_reserve(app: &App) -> u64 {
    app.disk_reserve.max(UPLOAD_RESERVE)
}

/// How often a transfer checks the free space, in bytes.
const CHECK_EVERY: u64 = 16 << 20;
const MAX_PAGE: u32 = 200;
const MAX_NAME: usize = 200;
/// A pairing code lives this long.
const PAIRING_TTL_MS: i64 = 10 * 60 * 1000;
/// After this many wrong codes from one address it gets no more tries until a new code is created.
const PAIRING_TRIES: u32 = 10;
/// After this many wrong codes from all addresses every pending code is dropped: 100 tries cannot guess a 40-bit code.
/// A stranger needs this many tries, from at least 10 addresses, to keep pairing locked.
const PAIRING_TRIES_TOTAL: u32 = 100;
/// No 0/O or 1/I, so a code read off a screen is typed without mistakes.
const CODE_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
/// Responses up to this size are sent whole even if the device is revoked meanwhile.
const SMALL_BODY: u64 = 64 << 10;
/// How long a journal may be kept, in days.
const MAX_HISTORY_DAYS: u32 = 36_500;

type AppState = State<Arc<App>>;
type ApiResult<T> = Result<T, ApiError>;

pub fn router(app: Arc<App>) -> Router {
    let manage_tools = Router::new()
        .route("/tools", get(installed_tools))
        .route("/tools/import", post(import_tool))
        .route("/tools/{namespace}/{name}", delete(remove_tool))
        .route("/tools/{namespace}/{name}/activate", post(activate_tool))
        .route("/tools/{namespace}/{name}/deactivate", post(deactivate_tool))
        .route("/tools/{namespace}/{name}/settings", get(tool_settings).patch(update_tool_settings))
        .route("/tools/{namespace}/{name}/llm", get(tool_llm).patch(update_tool_llm))
        .route_layer(middleware::from_fn_with_state(Permission::ToolsManage, require));
    let manage_devices = Router::new()
        .route("/devices", get(list_devices).post(create_device))
        .route("/devices/{id}", patch(update_device).delete(revoke_device))
        .route("/devices/{id}/name", patch(rename_device))
        .route("/pairings", post(create_pairing))
        .route_layer(middleware::from_fn_with_state(Permission::DevicesManage, require));
    // route_layer covers only the routes added before it.
    let api = Router::new()
        .route("/stats", get(server_stats))
        .route("/stats/stream", get(server_stats_stream))
        .route("/requests", get(list_requests))
        .route("/perf", get(list_perf))
        .route("/switches", get(list_switches))
        .route("/load", get(station_load))
        .route_layer(middleware::from_fn_with_state(Permission::Stats, require))
        .nest("/admin", manage_tools.merge(manage_devices))
        .route("/admin/history", get(read_policy).patch(write_policy))
        .route("/admin/history/clear", post(clear_journals))
        .route("/admin/updates", get(read_updates).patch(write_updates))
        .route("/admin/networks", get(read_networks))
        .route("/admin/networks/{id}", patch(write_network))
        .route("/admin/engine-templates", get(engine_templates))
        .route("/admin/engines", post(add_engine))
        .route("/admin/engines/{id}", delete(remove_engine))
        .route("/admin/gallery", get(admin_gallery))
        .route("/admin/gallery/{id}", delete(hide_gallery_artifact))
        .route("/admin/files", get(admin_files))
        .route("/admin/files/{id}/restore", post(restore_file))
        .route("/admin/storage", get(admin_storage))
        .route("/admin/storage/preview", post(storage_preview))
        .route("/admin/runs/{id}/with-files", delete(delete_run_with_files))
        .merge(
            Router::new()
                .route("/station/engines/{id}/start", post(start_engine))
                .route("/station/engines/{id}/stop", post(stop_engine))
                .route("/station/engines/{id}/update", post(update_engine))
                .route("/station/engines/{id}/update-check", post(check_engine_update))
                .route("/station/actions/{id}", post(station_action))
                .route("/station/update", post(update_station))
                .route_layer(middleware::from_fn_with_state(Permission::StationControl, require)),
        )
        .route("/station", get(get_station))
        .route("/station/stream", get(station_stream))
        .route("/capabilities", get(capabilities))
        .route("/status", get(status))
        .route("/events", get(events))
        .route("/me", get(me))
        .route("/llm", get(llm_catalogue))
        .route("/tools", get(list_tools))
        .route("/tools/{namespace}/{name}", get(get_tool))
        .route("/uploads", post(upload))
        .route("/runs", get(list_runs).post(create_run))
        .route("/runs/{id}", get(get_run).delete(delete_run))
        .route("/runs/{id}/cancel", post(cancel_run))
        .route("/runs/{id}/allow-engine-switch", post(allow_run_switch))
        .route("/batches", get(list_batches).post(create_batch))
        .route("/batches/{id}", get(get_batch))
        .route("/batches/{id}/items", post(add_item))
        .route("/batches/{id}/start", post(start_batch))
        .route("/batches/{id}/cancel", post(cancel_batch))
        .route("/batches/{id}/allow-engine-switch", post(allow_batch_switch))
        .route("/pipeline-templates", get(pipeline_templates))
        .route("/pipelines", get(list_pipelines).post(create_pipeline))
        .route("/pipelines/validate", post(validate_pipeline))
        .route("/pipelines/{id}", get(get_pipeline))
        .route("/pipelines/{id}/cancel", post(cancel_pipeline))
        .route("/pipelines/{id}/resume", post(resume_pipeline))
        .route("/pipelines/{id}/allow-engine-switch", post(allow_pipeline_switch))
        .route("/artifacts/{id}", get(get_artifact).delete(delete_artifact))
        .route("/artifacts/{id}/content", get(artifact_content))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn_with_state(app.clone(), authorize));
    let chat = crate::chat::routes()
        .route_layer(middleware::from_fn_with_state(Permission::Chat, require))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn_with_state(app.clone(), authorize));
    // agent tools over MCP: their own protocol, the same device tokens
    let mcp = Router::new()
        .route("/mcp", post(crate::mcp::message))
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn_with_state(app.clone(), authorize));
    Router::new()
        .route("/health", get(async || Json(json!({ "ok": true }))))
        // Without a token: the code is the credential.
        .route("/api/v1/pairings/redeem", post(redeem_pairing).layer(middleware::from_fn(in_time)))
        .nest("/api/v1", api)
        .nest("/v1", chat)
        .merge(mcp)
        .fallback(not_found)
        .with_state(app.clone())
        .layer(middleware::from_fn_with_state(app, crate::restart::count))
        // The outermost layer: the refusals of the layers inside speak the client's language too.
        .layer(middleware::from_fn(async |request: Request, next: Next| {
            i18n::speaking(accept_languages(request.headers()), next.run(request)).await
        }))
}

/// The same API for clients from the network: only device tokens are accepted.
pub fn network_router(app: Arc<App>) -> Router {
    router(app).layer(Extension(Network))
}

/// Marks a request that came over the network.
#[derive(Clone)]
struct Network;

pub(crate) struct ApiError {
    pub(crate) status: StatusCode,
    code: &'static str,
    detail: String,
    required: Option<String>,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, code: &'static str, detail: impl Into<String>) -> Self {
        Self { status, code, detail: detail.into(), required: None }
    }

    fn denied(permission: impl std::fmt::Display) -> Self {
        let detail = format!("This operation needs the {permission} permission");
        Self { required: Some(permission.to_string()), ..Self::new(StatusCode::FORBIDDEN, "permission_denied", detail) }
    }

    /// As `denied`, with the reason in place of the usual text.
    fn denied_for(permission: impl std::fmt::Display, detail: impl Into<String>) -> Self {
        Self { detail: detail.into(), ..Self::denied(permission) }
    }

    pub(crate) fn detail(&self) -> &str {
        &self.detail
    }

    fn missing(what: &str) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", format!("{what} not found"))
    }

    fn invalid(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_input", detail)
    }

    fn too_large(limit: u64) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large", format!("The limit is {limit} bytes"))
    }

    fn disk_full() -> Self {
        let message = "The server's disk is nearly full";
        Self::new(StatusCode::INSUFFICIENT_STORAGE, "storage_full", message)
    }
}

/// Details of internal failures go only to the log, the client gets a `request_id`.
impl<E: std::error::Error> From<E> for ApiError {
    fn from(e: E) -> Self {
        let mut text = e.to_string();
        let mut source = e.source();
        while let Some(s) = source {
            text = format!("{text}: {s}");
            source = s.source();
        }
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", text)
    }
}

impl From<Refusal> for ApiError {
    fn from(refusal: Refusal) -> Self {
        let conflict = |code, detail: &str| Self::new(StatusCode::CONFLICT, code, detail);
        match refusal {
            Refusal::KeyConflict => {
                conflict("idempotency_conflict", "This Idempotency-Key was already used with a different request")
            }
            Refusal::UploadMissing(id) => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "upload_not_found",
                format!("Upload not found or expired: {id}"),
            ),
            Refusal::BatchNotFound => Self::missing("Batch"),
            Refusal::BatchStarted => conflict("batch_started", "The batch has already started"),
            Refusal::BatchCancelled => conflict("batch_cancelled", "The batch was cancelled"),
            Refusal::BatchEmpty => conflict("batch_empty", "Add at least one item before starting the batch"),
            Refusal::BatchFull => {
                conflict("batch_full", &format!("A batch can have at most {} items", db::MAX_BATCH_ITEMS))
            }
            Refusal::ToolUnavailable(reason) => conflict("tool_unavailable", &reason),
            Refusal::PipelineNotStopped(why) => conflict("pipeline_not_stopped", why),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let request_id = db::new_id("req");
        let mut detail = self.detail;
        // Internal errors may name server paths; deliberate refusals such as storage_full are safe to show.
        if self.status == StatusCode::INTERNAL_SERVER_ERROR {
            eprintln!("{request_id}: {detail}");
            detail = "Internal error, see the server log".into();
        }
        let problem = Problem {
            kind: "about:blank".into(),
            title: self.status.canonical_reason().unwrap_or_default().into(),
            status: self.status.as_u16(),
            detail,
            code: self.code.into(),
            summary: i18n::error_summary(self.code),
            request_id,
            required: self.required,
        };
        let mut response = (self.status, Json(problem)).into_response();
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/problem+json"));
        if self.status == StatusCode::UNAUTHORIZED {
            headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

/// Who makes the request; `authorize` adds it to every request it lets through.
#[derive(Clone)]
pub(crate) struct Caller {
    /// Absent for the tokens in the server's files.
    device: Option<Device>,
    grants: Grants,
    /// The local administrator token: only it grants `tools.trust`.
    root: bool,
}

impl Caller {
    pub(crate) fn viewer(&self) -> Viewer {
        Viewer { owner: self.device.as_ref().map(|d| d.device_id.clone()), all: self.grants.has(&Permission::RunsAll) }
    }

    /// Whether this caller holds a permission; the built-in tools ask it before they read.
    pub(crate) fn has(&self, permission: Permission) -> bool {
        self.grants.has(&permission)
    }

    /// The device that made the request; `None` for the tokens in the server's files.
    pub(crate) fn device_id(&self) -> Option<String> {
        self.device.as_ref().map(|d| d.device_id.clone())
    }

    fn need(&self, permission: Permission) -> ApiResult<()> {
        if self.grants.has(&permission) { Ok(()) } else { Err(ApiError::denied(permission)) }
    }

    /// Other tools do not exist for this caller.
    fn tool(&self, tool_id: &str) -> ApiResult<()> {
        match self.can_run(tool_id) {
            true => Ok(()),
            false => Err(ApiError::missing(&format!("Tool {tool_id}"))),
        }
    }

    pub(crate) fn can_run(&self, tool_id: &str) -> bool {
        self.grants.can_run(tool_id)
    }

    /// Whether a `tools.deny` takes the tool away; the built-in tools ask it as `station/NAME`.
    pub(crate) fn denied(&self, tool_id: &str) -> bool {
        self.grants.denied(tool_id)
    }

    /// Switching engines stops other work on the station, so it takes the right to control the station.
    fn may_switch(&self, allow_engine_switch: bool) -> ApiResult<()> {
        match allow_engine_switch && !self.grants.has(&Permission::StationControl) {
            true => Err(ApiError::denied(Permission::StationControl)),
            false => Ok(()),
        }
    }
}

fn device_grants(device: &Device) -> Grants {
    Grants::parse(&device.permissions).unwrap_or_default()
}

/// Requests without the permission get `403 permission_denied`: `route_layer(from_fn_with_state(permission, require))`.
async fn require(State(permission): State<Permission>, request: Request, next: Next) -> Response {
    match request.extensions().get::<Caller>() {
        Some(caller) if caller.grants.has(&permission) => next.run(request).await,
        _ => ApiError::denied(permission).into_response(),
    }
}

/// Only the local administrator token; every other caller gets `403 permission_denied`.
fn admin_only(caller: &Caller) -> ApiResult<()> {
    match caller.root {
        true => Ok(()),
        false => Err(ApiError::denied_for("administrator", "Only the administrator token on the server may do this")),
    }
}

async fn authorize(State(app): AppState, mut request: Request, next: Next) -> Response {
    let given = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.as_bytes().split_at_checked(7))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case(b"Bearer "))
        .map(|(_, token)| token.to_vec())
        .unwrap_or_default();
    // Tokens from the server's files cannot be revoked separately, so they work only on this machine.
    let local = request.extensions().get::<Network>().is_none();
    if local && bool::from(given.ct_eq(app.admin_token.as_bytes())) {
        request.extensions_mut().insert(Caller { device: None, grants: Grants::all(), root: true });
        return next.run(request).await;
    }
    if local && bool::from(given.ct_eq(app.token.as_bytes())) {
        request.extensions_mut().insert(Caller { device: None, grants: Grants::role(Role::Client), root: false });
        return next.run(request).await;
    }
    // Subscribed before the lookup, so a revocation in between is noticed.
    let changes = app.revoked.subscribe();
    let hash = token_hash(&given);
    let device = match app.db.call(move |c| db::authorize_device(c, &hash)).await {
        Ok(Some(device)) => device,
        Ok(None) => return unauthorized(),
        Err(e) => return ApiError::from(e).into_response(),
    };
    let grants = device_grants(&device);
    let mut revoked = Box::pin(revoked(app, changes, device.device_id.clone(), grants.clone()));
    request.extensions_mut().insert(Caller { device: Some(device), grants, root: false });
    let response = tokio::select! {
        biased;
        response = next.run(request) => response,
        _ = &mut revoked => return unauthorized(),
    };
    if response.body().size_hint().upper().is_some_and(|n| n <= SMALL_BODY) {
        return response;
    }
    let (mut head, body) = response.into_parts();
    if let Some(size) = body.size_hint().exact() {
        // A stream has no known length; without the header the client could not tell a broken transfer from a complete one.
        head.headers.entry(header::CONTENT_LENGTH).or_insert(size.into());
    }
    Response::from_parts(head, Body::from_stream(body.into_data_stream().take_until(revoked)))
}

fn unauthorized() -> Response {
    ApiError::new(StatusCode::UNAUTHORIZED, "invalid_token", "A valid bearer token is required").into_response()
}

/// Device tokens are random, so a fast hash without salt is enough.
fn token_hash(token: &[u8]) -> String {
    Sha256::digest(token).iter().map(|b| format!("{b:02x}")).collect()
}

/// Wait until the device is revoked or loses one of the permissions the request started with.
async fn revoked(app: Arc<App>, mut changes: watch::Receiver<()>, device_id: String, grants: Grants) {
    while changes.changed().await.is_ok() {
        let id = device_id.clone();
        let device = app.db.call(move |c| db::get_device(c, &id)).await;
        if !device.is_ok_and(|d| d.is_some_and(|d| device_grants(&d).covers(&grants))) {
            return;
        }
    }
}

async fn not_found() -> ApiError {
    ApiError::missing("Route")
}

async fn method_not_allowed() -> ApiError {
    ApiError::new(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed", "This route does not support the method")
}

async fn capabilities(State(app): AppState) -> Json<Capabilities> {
    let mut features = [
        "tools",
        "llm",
        "uploads",
        "runs",
        "artifacts",
        "cancel",
        "allow_engine_switch",
        "batches",
        "pipelines",
        "pipeline_resume",
        "pipeline_templates",
        "tool_packages",
        "tool_settings",
        "pairing",
        "files_api",
        "stats",
        "station",
        "events",
    ]
    .to_vec();
    if app.perf_every > 0 {
        features.push("perf");
    }
    if app.engines.station.is_some() {
        features.push("load");
    }
    if app.engines.chat.is_some() {
        features.push("chat");
        if app.request_log != crate::chat::RequestLog::Off {
            features.push("requests");
        }
    }
    if app.networks.has_driver() {
        features.push("networks");
    }
    Json(Capabilities {
        server_version: crate::version(),
        api_version: "v1".into(),
        features: features.into_iter().map(Into::into).collect(),
        limits: Limits {
            max_upload_bytes: MAX_UPLOAD_BYTES,
            upload_ttl_seconds: UPLOAD_TTL_SECONDS,
            max_batch_items: db::MAX_BATCH_ITEMS,
            upload_space_bytes: free_space(&app.dirs.tmp).map(|free| free.saturating_sub(upload_reserve(&app))),
        },
    })
}

/// Install the new version of the station. It goes on after the answer; `/status` tells how it went.
async fn update_station(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
) -> ApiResult<(StatusCode, Json<Status>)> {
    if !crate::upgrade::start(&app) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "update_unavailable",
            "This station may not install its new versions itself: the administrator turns that on",
        ));
    }
    eprintln!("station: update, asked by {}", who(&caller));
    Ok((StatusCode::ACCEPTED, status(State(app)).await?))
}

async fn status(State(app): AppState) -> ApiResult<Json<Status>> {
    let new = app.new_version.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(Json(Status {
        server_version: crate::version(),
        runs: app.db.call(|c| db::counts(c)).await?,
        updated_at: db::rfc3339(db::now_ms()),
        restart_pending: app.restart.replaced(),
        restart_by_hand: app.restart.by_hand(),
        update_available: new.map(|new| NewVersion { one_step: app.upgrade.ready(), ..new }),
        update: app.upgrade.state(),
    }))
}

/// The latest reading of the shared sampler (see `crate::stats::Hub`); a new run of it takes ~0.4 s.
async fn server_stats(State(app): AppState) -> ApiResult<Json<ServerStats>> {
    let stats = app.stats.latest().await;
    stats
        .map(Json)
        .ok_or_else(|| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "The load sampler stopped"))
}

/// The machine load as server-sent events `stats`, one per reading of the shared sampler, while the client listens.
/// A revoked device's stream is broken off by `authorize`, like any other transfer.
async fn server_stats_stream(State(app): AppState) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let receiver = app.stats.subscribe();
    Sse::new(futures_util::stream::unfold(receiver, |mut receiver| async move {
        loop {
            receiver.changed().await.ok()?;
            let reading = receiver.borrow_and_update().clone();
            if let Some(reading) = reading {
                let event = Event::default().event("stats").json_data(reading).ok()?;
                return Some((Ok(event), receiver));
            }
        }
    }))
}

fn station_error(failure: station::Failure, confirmed: bool) -> ApiError {
    match failure {
        station::Failure::Unavailable => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "station_control_unavailable",
            "The station has no driver: set VERSO_STATION_DRIVER in its server.env and restart it",
        ),
        station::Failure::Refused(reason) if confirmed => ApiError::new(StatusCode::CONFLICT, "station_busy", reason),
        station::Failure::Refused(reason) => ApiError::new(StatusCode::CONFLICT, "confirmation_required", reason),
        station::Failure::Unknown(reason) => ApiError::new(StatusCode::NOT_FOUND, "not_found", reason),
        station::Failure::Failed(reason) => {
            eprintln!("station: {reason}");
            ApiError::new(StatusCode::BAD_GATEWAY, "station_driver_failed", reason)
        }
    }
}

/// The languages the client prefers, best first, from `Accept-Language` (`ru-RU,ru;q=0.9,en`); empty when the
/// header is absent. `station::localized` falls back to English past the list.
pub(crate) fn accept_languages(headers: &HeaderMap) -> Vec<String> {
    let Some(value) = headers.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()) else { return vec![] };
    let mut scored: Vec<(f64, usize, String)> = Vec::new();
    for part in value.split(',') {
        let (tag, params) = part.split_once(';').unwrap_or((part, ""));
        let mut quality = 1.0;
        for param in params.split(';') {
            // the parameter name is case-insensitive; a weight is a number, at most 1
            if let Some(q) =
                param.trim().to_ascii_lowercase().strip_prefix("q=").and_then(|q| q.trim().parse::<f64>().ok())
            {
                quality = q.clamp(0.0, 1.0);
            }
        }
        if quality <= 0.0 || quality.is_nan() {
            continue; // q=0 (or nothing parseable) says the language is not wanted
        }
        // `ru-RU` also counts as `ru`: the station names a language by its short code
        for tag in
            [tag.trim(), tag.split('-').next().unwrap_or("").trim()].into_iter().filter(|t| !t.is_empty() && *t != "*")
        {
            scored.push((quality, scored.len(), tag.to_ascii_lowercase()));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut seen = HashSet::new();
    scored.into_iter().filter(|(_, _, tag)| seen.insert(tag.clone())).map(|(_, _, tag)| tag).collect()
}

async fn get_station(State(app): AppState, headers: HeaderMap) -> ApiResult<Json<Station>> {
    let prefers = accept_languages(&headers);
    station::status(&app).await.map(|s| Json(station::localized(&s, &prefers))).map_err(|f| station_error(f, false))
}

/// The busiest processes of the station's machine; the `stats` right, as the load itself is.
async fn station_load(State(app): AppState) -> ApiResult<Json<LoadList>> {
    match station::load(&app).await.map_err(|f| station_error(f, false))? {
        Some(mut report) => {
            report.updated_at = Some(db::rfc3339(db::now_ms()));
            Ok(Json(report))
        }
        None => Ok(Json(LoadList::default())),
    }
}

/// `/station` as server-sent events: the current state first, then each change. Comments keep a quiet connection
/// open through NAT and proxies: a station may not change for hours.
async fn station_stream(
    State(app): AppState,
    headers: HeaderMap,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let prefers = accept_languages(&headers);
    let receiver = station::subscribe(&app);
    let events = futures_util::stream::unfold((receiver, true), move |(mut receiver, first)| {
        let prefers = prefers.clone();
        async move {
            loop {
                // the first event is the state as it is, if the watcher already has one
                if !first || receiver.borrow().is_none() {
                    receiver.changed().await.ok()?;
                }
                let station = receiver.borrow_and_update().clone();
                if let Some(station) = station {
                    let event =
                        Event::default().event("station").json_data(station::localized(&station, &prefers)).ok()?;
                    return Some((Ok(event), (receiver, false)));
                }
            }
        }
    });
    Sse::new(events).keep_alive(axum::response::sse::KeepAlive::new().interval(std::time::Duration::from_secs(15)))
}

/// The caller's runs and pipelines as server-sent events, see `crate::events`.
async fn events(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let events = crate::events::listen(app, caller.viewer(), accept_languages(&headers));
    Sse::new(events.map(Ok))
        .keep_alive(axum::response::sse::KeepAlive::new().interval(std::time::Duration::from_secs(15)))
}

/// IDs go to the driver as separate arguments; they must not look like its options.
fn station_id(id: &str) -> ApiResult<&str> {
    let valid = (1..=64).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if valid { Ok(id) } else { Err(ApiError::missing("Engine, preset or action")) }
}

/// An empty body is the same as `{}`.
fn optional_json<T: DeserializeOwned + Default>(body: Result<Bytes, BytesRejection>) -> ApiResult<T> {
    match body {
        Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Ok(T::default()),
        body => parse_json(body),
    }
}

/// Run a change and answer with the station after it; `by` is the device in the journal of switches.
async fn control(
    app: Arc<App>,
    by: &str,
    headers: HeaderMap,
    mut args: Vec<String>,
    confirm: bool,
) -> ApiResult<Json<Station>> {
    if confirm {
        args.push("--yes".into());
    }
    eprintln!("station: {}", args.join(" "));
    if let Err(failure) = station::change(app.clone(), by, args).await {
        let mut e = station_error(failure, confirm);
        // the driver asks in English; the same question is in the client's language in the station
        if e.code == "confirmation_required"
            && let Ok(station) = station::status(&app).await
            && let Some(question) = station::localized_reason(&station, &e.detail, &accept_languages(&headers))
        {
            e.detail = question;
        }
        return Err(e);
    }
    get_station(State(app), headers).await
}

async fn start_engine(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Station>> {
    let StartEngine { preset, confirm } = optional_json(body)?;
    let mut args = vec!["start".to_owned(), station_id(&id)?.to_owned()];
    if let Some(preset) = &preset {
        args.extend(["--preset".to_owned(), station_id(preset)?.to_owned()]);
    }
    control(app, &who(&caller), headers, args, confirm).await
}

async fn stop_engine(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Station>> {
    let verso_api::Confirm { confirm } = optional_json(body)?;
    control(app, &who(&caller), headers, vec!["stop".into(), station_id(&id)?.into()], confirm).await
}

/// Install the engine's update; a running engine restarts, which needs the user's consent.
async fn update_engine(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Station>> {
    let verso_api::Confirm { confirm } = optional_json(body)?;
    control(app, &who(&caller), headers, vec!["update".into(), station_id(&id)?.into()], confirm).await
}

/// Check the engine for a newer version now instead of at the next scheduled check.
async fn check_engine_update(
    State(app): AppState,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<Station>> {
    crate::updates::check(&app, station_id(&id)?).await.map_err(|f| station_error(f, false))?;
    get_station(State(app), headers).await
}

/// What the station can add; as adding itself, only for the local administrator token: a form names files of the
/// machine and ends in programs that run on it.
async fn engine_templates(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<verso_api::EngineTemplateList>> {
    admin_only(&caller)?;
    station::templates(&app).await.map(Json).map_err(|f| station_error(f, false))
}

const MAX_ENGINE_VALUES: usize = 32;
const MAX_ENGINE_VALUE_BYTES: usize = 4096;

async fn add_engine(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Station>> {
    admin_only(&caller)?;
    let verso_api::AddEngine { template_id, values } = parse_json(body)?;
    if values.len() > MAX_ENGINE_VALUES || values.iter().any(|(k, v)| k.len().max(v.len()) > MAX_ENGINE_VALUE_BYTES) {
        return Err(ApiError::invalid(format!(
            "values must be at most {MAX_ENGINE_VALUES}, each at most {MAX_ENGINE_VALUE_BYTES} bytes"
        )));
    }
    let values = json!(values).to_string();
    set_up_engine(app, &caller, headers, vec!["engine-add".into(), station_id(&template_id)?.into(), values]).await
}

/// Forgets an engine that was added; what it runs stays on the disk.
async fn remove_engine(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<Station>> {
    admin_only(&caller)?;
    set_up_engine(app, &caller, headers, vec!["engine-remove".into(), station_id(&id)?.into()]).await
}

/// A refusal here is not a question: it says what is wrong with the request.
async fn set_up_engine(
    app: Arc<App>,
    caller: &Caller,
    headers: HeaderMap,
    args: Vec<String>,
) -> ApiResult<Json<Station>> {
    eprintln!("station: {} {}", args[0], args[1]);
    station::change(app.clone(), &who(caller), args).await.map_err(|f| match f {
        station::Failure::Refused(reason) => ApiError::new(StatusCode::CONFLICT, "engine_refused", reason),
        other => station_error(other, false),
    })?;
    get_station(State(app), headers).await
}

async fn station_action(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Station>> {
    let verso_api::Confirm { confirm } = optional_json(body)?;
    let args = vec!["action".into(), station_id(&id)?.into()];
    control(app, &who(&caller), headers, args, confirm).await
}

/// Who the journal names: the device, or the server's own token.
fn who(caller: &Caller) -> String {
    caller.device_id().unwrap_or_else(|| "server".into())
}

async fn me(State(app): AppState, Extension(caller): Extension<Caller>, headers: HeaderMap) -> Json<Me> {
    let prefers = accept_languages(&headers);
    Json(Me {
        device: caller.device,
        permissions: caller.grants.strings(),
        addresses: networks::addresses(&app),
        networks: Some(networks::reached_by(&app, &prefers)),
    })
}

async fn list_tools(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> ApiResult<Json<ToolList>> {
    let tools = tools::catalog(&app, &accept_languages(&headers))
        .await?
        .into_iter()
        .filter(|t| caller.grants.can_run(&t.tool_id))
        .collect();
    Ok(Json(ToolList { tools }))
}

#[derive(Deserialize)]
struct LlmQuery {
    /// Groups to list, separated by commas; every group when absent.
    groups: Option<String>,
}

/// The tools a model of this device is offered now: the groups a client switches and the instructions of them.
async fn llm_catalogue(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    query: Result<Query<LlmQuery>, QueryRejection>,
) -> ApiResult<Json<LlmCatalog>> {
    let query = parse_query(query)?;
    let groups = llm::Groups::parse(query.groups.as_deref());
    let tools = llm::catalog(&app, &caller, &groups).await;
    Ok(Json(llm::catalogue_view(&tools, &llm::today_utc(), &accept_languages(&headers))))
}

async fn get_tool(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path((namespace, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<Json<Tool>> {
    let tool_id = format!("{namespace}/{name}");
    caller.tool(&tool_id)?;
    let manifest = tools::find(&app, &tool_id, None).await?;
    let manifest = manifest.ok_or_else(|| ApiError::missing(&format!("Tool {tool_id}")))?;
    Ok(Json(tools::describe(&app, manifest, &accept_languages(&headers)).await))
}

async fn list_devices(State(app): AppState, Extension(caller): Extension<Caller>) -> ApiResult<Json<DeviceList>> {
    let devices = app.db.call(|c| db::list_devices(c)).await?;
    let roles = Role::ALL.map(|role| {
        let (title, summary) = i18n::role(role);
        RoleInfo { role, title, summary, grantable: may_not_grant(&caller, &Grants::role(role)).is_none() }
    });
    Ok(Json(DeviceList { devices, roles: roles.into() }))
}

/// What the caller may not hand out in `grants`: the permission it lacks, or — for a `tools.deny` it holds itself —
/// the deny the new grants must carry as well. Still `403 permission_denied`, with the permission named.
fn may_not_grant(caller: &Caller, grants: &Grants) -> Option<ApiError> {
    let extra = caller.grants.missing(grants)?;
    if !matches!(extra, Permission::Deny(_)) {
        return Some(ApiError::denied(extra));
    }
    Some(ApiError::denied_for(
        &extra,
        "This caller is denied these tools itself, so the grants it gives must deny them too",
    ))
}

/// The permissions a caller with `devices.manage` gives: a role or a list, and never more than its own, the denials
/// of the caller among them. `tools.trust` lets code run without the sandbox, so only the local administrator
/// token gives it.
fn grantable(caller: &Caller, role: Option<Role>, permissions: Option<Vec<String>>) -> ApiResult<Grants> {
    let grants = match permissions {
        Some(list) => {
            Grants::parse(&list).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid_permission", e))?
        }
        None => Grants::role(role.unwrap_or(Role::Client)),
    };
    if grants.has(&Permission::ToolsTrust) && !caller.root {
        let detail = "Only the administrator token on the server gives the tools.trust permission";
        return Err(ApiError::denied_for(Permission::ToolsTrust, detail));
    }
    if let Some(denied) = may_not_grant(caller, &grants) {
        return Err(denied);
    }
    Ok(grants)
}

/// A caller manages only devices whose permissions it holds itself, and its own denials still hold for them.
fn manageable(caller: &Caller, device: &Device) -> ApiResult<()> {
    let theirs = device_grants(device);
    match may_not_grant(caller, &theirs) {
        Some(denied) => Err(denied),
        None => Ok(()),
    }
}

async fn create_device(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Response> {
    let CreateDevice { name, role, permissions } = parse_json(body)?;
    let name = device_name(&name)?;
    let grants = grantable(&caller, role, permissions)?;
    let token = format!("vrs_{}", random_token());
    let hash = token_hash(token.as_bytes());
    let added_by = caller.device_id();
    let add = move |c: &mut rusqlite::Connection| {
        let tx = c.transaction()?;
        let device = db::insert_device(&tx, &name, &grants, &hash, added_by.as_deref())?;
        tx.commit()?;
        Ok(device)
    };
    let device = app.db.call(add).await?;
    eprintln!("added device {}", device.device_id);
    let created = CreatedDevice { device, token, https: networks::access(&app) };
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

fn device_name(name: &str) -> ApiResult<String> {
    let name = plain_name(name);
    if name.is_empty() {
        return Err(ApiError::invalid("name must not be empty"));
    }
    Ok(name)
}

/// A device that redeems the code gets its own token; the code itself is not logged or stored, only its hash.
async fn create_pairing(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Response> {
    let CreatePairing { name, role, permissions } = parse_json(body)?;
    let name = device_name(&name)?;
    let grants = grantable(&caller, role, permissions)?;
    let permissions = grants.strings();
    let code = pairing_code();
    let hash = code_hash(&app, &code);
    let expires_at = db::now_ms() + PAIRING_TTL_MS;
    let (stored, failures, creator) = (name.clone(), app.pairing_failures.clone(), caller.device_id());
    app.db
        .call(move |c| {
            db::insert_pairing(c, &hash, &stored, &grants, expires_at, creator.as_deref())?;
            *failures.lock().unwrap() = PairingFailures::default();
            Ok(())
        })
        .await?;
    eprintln!("created a pairing code, valid for {} minutes", PAIRING_TTL_MS / 60_000);
    let pairing =
        Pairing { code, name, permissions, expires_at: db::rfc3339(expires_at), https: networks::access(&app) };
    Ok((StatusCode::CREATED, Json(pairing)).into_response())
}

/// The only route without a token takes a few bytes: a stranger must not hold it by sending them slowly.
async fn in_time(request: Request, next: Next) -> Response {
    let late = || ApiError::new(StatusCode::REQUEST_TIMEOUT, "request_timeout", "The request did not come in time");
    tokio::time::timeout(std::time::Duration::from_secs(10), next.run(request))
        .await
        .unwrap_or_else(|_| late().into_response())
}

async fn redeem_pairing(
    State(app): AppState,
    peer: Option<Extension<ConnectInfo<Peer>>>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Response> {
    let RedeemPairing { code } = parse_json(body)?;
    let client = peer.map(|Extension(ConnectInfo(Peer(addr)))| client_key(addr.ip()));
    let code_hash = code_hash(&app, &code);
    let token = format!("vrs_{}", random_token());
    let hash = token_hash(token.as_bytes());
    let failures = app.pairing_failures.clone();
    // On the database thread, so that tries are counted in the order they are made, also against a new code.
    let attempt = app
        .db
        .call(move |c| {
            let mut failures = failures.lock().unwrap();
            if failures.locked(client) {
                return Ok(None);
            }
            let redeemed = db::redeem_pairing(c, &code_hash, &hash)?;
            let mut dropped = None;
            if matches!(redeemed, Redeemed::Unknown) && failures.add(client) {
                dropped = Some(db::delete_pairings(c)?);
            }
            Ok(Some((redeemed, dropped)))
        })
        .await?;
    let Some((redeemed, dropped)) = attempt else {
        let detail = "Too many wrong codes: create a new code on the server";
        return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS, "pairing_locked", detail));
    };
    if let Some(dropped) = dropped {
        eprintln!("too many wrong pairing codes: dropped {dropped} pending code(s)");
    }
    match redeemed {
        Redeemed::Device(device) => {
            eprintln!("paired device {}", device.device_id);
            let created = CreatedDevice { device, token, https: networks::access(&app) };
            Ok((StatusCode::CREATED, Json(created)).into_response())
        }
        Redeemed::Expired => {
            let detail = "The code has expired: create a new code on the server";
            Err(ApiError::new(StatusCode::GONE, "pairing_expired", detail))
        }
        Redeemed::Unknown => {
            Err(ApiError::new(StatusCode::NOT_FOUND, "pairing_invalid", "Unknown or already used code"))
        }
    }
}

/// Wrong pairing codes since the last code was created. `None` is a client on this machine.
#[derive(Default)]
pub struct PairingFailures {
    total: u32,
    by_client: HashMap<Option<IpAddr>, u32>,
}

impl PairingFailures {
    fn locked(&self, client: Option<IpAddr>) -> bool {
        self.total >= PAIRING_TRIES_TOTAL || self.by_client.get(&client).is_some_and(|&n| n >= PAIRING_TRIES)
    }

    /// Count a wrong code; true when every pending code must be dropped.
    fn add(&mut self, client: Option<IpAddr>) -> bool {
        let n = self.by_client.entry(client).or_default();
        *n += 1;
        if *n == PAIRING_TRIES {
            eprintln!(
                "too many wrong pairing codes from {}",
                client.map_or("this machine".into(), |ip| ip.to_string())
            );
        }
        self.total += 1;
        self.total == PAIRING_TRIES_TOTAL
    }
}

/// Keyed with a secret that lives only in memory: a copy of the database does not reveal a 40-bit code,
/// and pending codes stop working when the server restarts.
fn code_hash(app: &App, code: &str) -> String {
    token_hash(format!("{}{}", app.pairing_key, normalize_code(code)).as_bytes())
}

/// Eight characters from a 32-letter alphabet (40 bits), shown as `ABCD-EFGH`.
fn pairing_code() -> String {
    // Bytes 10..16 of a v4 UUID are fully random; 32 divides 256, so `% 32` adds no bias.
    let (a, b) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let bytes = a.as_bytes()[10..14].iter().chain(&b.as_bytes()[10..14]);
    let letters: String = bytes.map(|b| CODE_ALPHABET[usize::from(b % 32)] as char).collect();
    format!("{}-{}", &letters[..4], &letters[4..])
}

/// Letter case, spaces and dashes do not matter when the code is typed.
fn normalize_code(code: &str) -> String {
    code.chars().filter(|c| !matches!(c, '-' | ' ')).map(|c| c.to_ascii_uppercase()).collect()
}

/// The device is read, checked against the caller and changed in one step on the database thread, so that a
/// concurrent change cannot slip in between the check and the write.
async fn device_change<T: Send + 'static>(
    app: &App,
    caller: &Caller,
    id: String,
    change: impl FnOnce(&mut rusqlite::Connection, Device) -> ApiResult<T> + Send + 'static,
) -> ApiResult<T> {
    let caller = caller.clone();
    // Cancelling: a revoked device leaves unfinished work.
    app.cancel_with(move |c| {
        let Some(device) = db::get_device(c, &id)? else { return Ok(Err(ApiError::missing("Device"))) };
        Ok(manageable(&caller, &device).and_then(|()| change(c, device)))
    })
    .await?
}

/// Works from the next request; transfers in progress that need a removed permission are broken off.
async fn update_device(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Device>> {
    admin_only(&caller)?;
    let UpdateDevice { permissions } = parse_json(body)?;
    let device = device_change(&app, &caller, id, {
        let caller = caller.clone();
        move |c, d| {
            let grants = grantable(&caller, None, Some(permissions))?;
            db::set_permissions(c, &d.device_id, &grants)?.ok_or_else(|| ApiError::missing("Device"))
        }
    })
    .await?;
    app.revoked.send_replace(());
    eprintln!("changed permissions of device {}", device.device_id);
    Ok(Json(device))
}

#[derive(Deserialize)]
struct RenameDevice {
    name: String,
}

/// Only the name changes: the permissions and the token stay as they are.
async fn rename_device(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Device>> {
    admin_only(&caller)?;
    let RenameDevice { name } = parse_json(body)?;
    let name = device_name(&name)?;
    let device = device_change(&app, &caller, id, move |c, d| {
        c.execute("UPDATE devices SET name = ?1 WHERE id = ?2", rusqlite::params![name, d.device_id])?;
        db::get_device(c, &d.device_id)?.ok_or_else(|| ApiError::missing("Device"))
    })
    .await?;
    eprintln!("renamed device {}", device.device_id);
    Ok(Json(device))
}

#[derive(Deserialize)]
struct RevokeQuery {
    /// Leave the devices it added.
    #[serde(default)]
    keep_added: bool,
}

/// The token stops working for new requests, transfers in progress are broken off and unfinished work is cancelled.
/// The devices it added go with it: whoever took a device that adds others may have left a spare one. For the same
/// reason only the local administrator keeps them, or a device could cut its spare one loose by revoking itself.
async fn revoke_device(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    query: Result<Query<RevokeQuery>, QueryRejection>,
) -> ApiResult<Json<RevokedDevice>> {
    let RevokeQuery { keep_added } = parse_query(query)?;
    if keep_added {
        admin_only(&caller)?;
    }
    let revoked = device_change(&app, &caller, id, {
        let caller = caller.clone();
        move |c, device| {
            let also_revoked = if keep_added { vec![] } else { db::devices_added_by(c, &device.device_id)? };
            also_revoked.iter().try_for_each(|d| manageable(&caller, d))?;
            let ids: Vec<&str> = std::iter::once(&device).chain(&also_revoked).map(|d| d.device_id.as_str()).collect();
            db::delete_devices(c, &ids)?;
            Ok(RevokedDevice { device, also_revoked })
        }
    })
    .await?;
    app.revoked.send_replace(());
    eprintln!("revoked device {}", revoked.device.device_id);
    for d in &revoked.also_revoked {
        eprintln!("revoked device {}, added by it", d.device_id);
    }
    Ok(Json(revoked))
}

async fn installed_tools(State(app): AppState, headers: HeaderMap) -> ApiResult<Json<InstalledToolList>> {
    let tools = app.db.call(|c| db::installed_tools(c)).await?;
    Ok(Json(describe_installed(&app, tools, &accept_languages(&headers)).await?))
}

/// Tells what each tool is: a client draws its list from this answer alone.
async fn describe_installed(app: &App, tools: Vec<InstalledTool>, prefers: &[String]) -> ApiResult<InstalledToolList> {
    let describe = |mut tool: InstalledTool| async move {
        let newest = newest_version(&tool);
        let shown = tool.active_version.clone().or(newest.clone());
        let Some(manifest) = tools::find(app, &tool.tool_id, shown.as_deref()).await? else { return Ok(tool) };
        // Settings and the choice for models follow the newest version, as their own routes do.
        let latest = match newest == shown {
            true => Some(manifest.clone()),
            false => tools::find(app, &tool.tool_id, newest.as_deref()).await?,
        };
        if let Some(latest) = latest {
            tool.has_settings = !latest.settings.is_empty();
            tool.llm = if latest.llm.is_some() { Some(llm_view(app, &latest).await?) } else { None };
        }
        let seen = tools::describe(app, manifest, prefers).await;
        (tool.title, tool.summary) = (Some(seen.title), Some(seen.summary));
        (tool.engine, tool.unavailable_reason) = (seen.engine, seen.unavailable_reason);
        Ok::<_, ApiError>(tool)
    };
    Ok(InstalledToolList { tools: futures_util::future::try_join_all(tools.into_iter().map(describe)).await? })
}

/// The body is a tar of the tool's directory. Installing does not change the active version.
async fn import_tool(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let signature = match headers.get(verso_api::signature::HEADER) {
        Some(value) => Some(
            value.to_str().map_err(|e| e.to_string()).and_then(Signature::from_header).map_err(ApiError::invalid)?,
        ),
        None => None,
    };
    let (package, _) = receive(&app, &headers, body, MAX_PACKAGE_BYTES).await?;
    let may_trust = caller.grants.has(&Permission::ToolsTrust);
    let tool = tools::import(&app, package.reopen()?, signature, may_trust).await.map_err(|e| match e {
        ImportError::Trusted(id) => {
            let why = format!("{id} runs without the sandbox: replacing it needs the tools.trust permission");
            ApiError::denied_for(Permission::ToolsTrust, why)
        }
        ImportError::Http(id) => {
            let why = format!("{id} posts to an address from its manifest, outside the sandbox: installing it needs the tools.trust permission");
            ApiError::denied_for(Permission::ToolsTrust, why)
        }
        ImportError::Invalid(text) => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_package", text),
        ImportError::Signature(text) => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "signature_refused", text),
        ImportError::VersionExists(text) => ApiError::new(StatusCode::CONFLICT, "version_exists", text),
        ImportError::Internal(text) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", text),
    })?;
    eprintln!("installed {} {}", tool.tool_id, tool.version);
    Ok((StatusCode::CREATED, Json(tool)).into_response())
}

/// New runs will get this version. If it is not ready to work, the previous one stays active.
async fn activate_tool(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path((namespace, name)): Path<(String, String)>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<ToolVersion>> {
    let ActivateTool { version } = parse_json(body)?;
    let tool_id = format!("{namespace}/{name}");
    trusted_needs_permission(&app, &caller, &tool_id)?;
    let (id, v) = (tool_id.clone(), version.clone());
    if app.db.call(move |c| db::manifest(c, &id, Some(&v))).await?.is_none() {
        return Err(ApiError::missing("Tool version"));
    }
    let manifest = tools::find(&app, &tool_id, Some(&version)).await?;
    let manifest = manifest.ok_or_else(|| {
        ApiError::new(StatusCode::CONFLICT, "invalid_package", "This server cannot read the installed manifest")
    })?;
    // An HTTP executor posts to an address from the manifest, outside the sandbox: switching it on needs tools.trust,
    // as installing it does. Running an already active tool is not restricted.
    if matches!(manifest.executor, Executor::Http { .. }) && !caller.grants.has(&Permission::ToolsTrust) {
        return Err(ApiError::denied_for(
            Permission::ToolsTrust,
            format!(
                "{tool_id} posts to an address from its manifest, outside the sandbox: activating it needs the tools.trust permission"
            ),
        ));
    }
    if let Some(reason) = tools::unavailable_reason(&app, &manifest).await {
        return Err(Refusal::ToolUnavailable(reason.reason).into());
    }
    let (id, v) = (tool_id.clone(), version.clone());
    app.db.call(move |c| db::activate_tool(c, &id, &v)).await?;
    eprintln!("activated {tool_id} {version}");
    Ok(Json(ToolVersion { tool_id, version }))
}

/// Remove the tool from the catalog. Runs already created will use their own version.
async fn deactivate_tool(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path((namespace, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<Json<InstalledToolList>> {
    let tool_id = format!("{namespace}/{name}");
    trusted_needs_permission(&app, &caller, &tool_id)?;
    let id = tool_id.clone();
    let tools = app
        .db
        .call(move |c| {
            db::deactivate_tool(c, &id)?;
            Ok(db::installed_tools(c)?.into_iter().filter(|t| t.tool_id == id).collect::<Vec<_>>())
        })
        .await?;
    if tools.is_empty() {
        return Err(ApiError::missing(&format!("Tool {tool_id}")));
    }
    Ok(Json(describe_installed(&app, tools, &accept_languages(&headers)).await?))
}

/// Remove an installed tool from the station. The answer is what is still installed.
async fn remove_tool(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path((namespace, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<Json<InstalledToolList>> {
    let tool_id = format!("{namespace}/{name}");
    trusted_needs_permission(&app, &caller, &tool_id)?;
    match tools::remove(&app, &tool_id).await? {
        None => return Err(ApiError::missing(&format!("Tool {tool_id}"))),
        Some(0) => eprintln!("removed {tool_id}"),
        Some(n) => {
            let detail = format!("{tool_id} has unfinished runs ({n}): wait for them or cancel them first");
            return Err(ApiError::new(StatusCode::CONFLICT, "tool_in_use", detail));
        }
    }
    installed_tools(State(app), headers).await
}

fn newest_version(tool: &InstalledTool) -> Option<String> {
    tool.versions.iter().filter_map(|v| semver::Version::parse(v).ok()).max().map(|v| v.to_string())
}

/// Settings follow the newest installed version: a version with a required setting can be set up before activation.
async fn settings_manifest(app: &App, tool_id: &str) -> ApiResult<Manifest> {
    let installed = app.db.call(|c| db::installed_tools(c)).await?;
    let newest = installed.iter().find(|t| t.tool_id == tool_id).and_then(newest_version);
    tools::find(app, tool_id, newest.as_deref()).await?.ok_or_else(|| ApiError::missing(&format!("Tool {tool_id}")))
}

async fn settings_view(app: &App, mut manifest: Manifest) -> ApiResult<ToolSettings> {
    station::name_fields(&mut manifest.settings, &i18n::prefers());
    let id = manifest.id.clone();
    let values = app.db.call(move |c| db::tool_settings(c, &id)).await?;
    let values = values.into_iter().filter(|(name, _)| manifest.settings.iter().any(|f| &f.name == name)).collect();
    Ok(ToolSettings {
        error: tools::settings(app, &manifest).await.err(),
        schema: manifest.settings_schema(),
        version: manifest.version.to_string(),
        tool_id: manifest.id,
        values,
    })
}

async fn tool_settings(
    State(app): AppState,
    Path((namespace, name)): Path<(String, String)>,
) -> ApiResult<Json<ToolSettings>> {
    let manifest = settings_manifest(&app, &format!("{namespace}/{name}")).await?;
    Ok(Json(settings_view(&app, manifest).await?))
}

/// Values are checked against the newest installed version; runs read them when they start.
async fn update_tool_settings(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path((namespace, name)): Path<(String, String)>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<ToolSettings>> {
    let UpdateToolSettings { values } = parse_json(body)?;
    let tool_id = format!("{namespace}/{name}");
    trusted_needs_permission(&app, &caller, &tool_id)?;
    let manifest = settings_manifest(&app, &tool_id).await?;
    manifest.check_settings(&values).map_err(ApiError::invalid)?;
    let id = tool_id.clone();
    app.db.call(move |c| db::set_tool_settings(c, &id, &values)).await?;
    // They may send the queued runs to another lane.
    app.wake.notify_one();
    eprintln!("changed settings of {tool_id}");
    Ok(Json(settings_view(&app, manifest).await?))
}

/// The `llm` section of the newest installed version and whether models see the tool now.
async fn llm_view(app: &App, manifest: &Manifest) -> ApiResult<ToolLlm> {
    let Some(llm) = manifest.llm.clone() else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Tool {} has no llm section", manifest.id),
        ));
    };
    let id = manifest.id.clone();
    let chosen = app.db.call(move |c| db::tool_llm(c, &id)).await?;
    Ok(ToolLlm {
        tool_id: manifest.id.clone(),
        version: manifest.version.to_string(),
        name: llm.name,
        group: llm.group,
        default: llm.visible_by_default,
        visible: chosen.unwrap_or(llm.visible_by_default),
    })
}

async fn tool_llm(State(app): AppState, Path((namespace, name)): Path<(String, String)>) -> ApiResult<Json<ToolLlm>> {
    let manifest = settings_manifest(&app, &format!("{namespace}/{name}")).await?;
    Ok(Json(llm_view(&app, &manifest).await?))
}

/// A hidden tool is gone from `/mcp`; `null` drops the choice and the manifest default rules again.
async fn update_tool_llm(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path((namespace, name)): Path<(String, String)>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<ToolLlm>> {
    let UpdateToolLlm { visible } = parse_json(body)?;
    let tool_id = format!("{namespace}/{name}");
    trusted_needs_permission(&app, &caller, &tool_id)?;
    let manifest = settings_manifest(&app, &tool_id).await?;
    // Checked before the write, so a tool without `llm` is 404 and keeps no stray row.
    llm_view(&app, &manifest).await?;
    let id = tool_id.clone();
    app.db.call(move |c| db::set_tool_llm(c, &id, visible)).await?;
    eprintln!("changed llm visibility of {tool_id}");
    Ok(Json(llm_view(&app, &manifest).await?))
}

/// A tool trusted with `--tool-trust` runs without the sandbox: which version is active is up to `tools.trust`.
fn trusted_needs_permission(app: &App, caller: &Caller, tool_id: &str) -> ApiResult<()> {
    if app.trusts(tool_id) { caller.need(Permission::ToolsTrust) } else { Ok(()) }
}

#[derive(Deserialize)]
struct UploadQuery {
    filename: Option<String>,
}

/// Receive the request body into a temporary file. It is removed if the transfer breaks off.
async fn receive(app: &App, headers: &HeaderMap, body: Body, limit: u64) -> ApiResult<(NamedTempFile, u64)> {
    let declared = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if declared.is_some_and(|n| n > limit) {
        return Err(ApiError::too_large(limit));
    }
    // Clients must not fill the disk for the whole machine, however many files they send at once.
    let reserve = upload_reserve(app);
    let room = |incoming: u64| free_space(&app.dirs.tmp).is_none_or(|free| free >= reserve + incoming);
    if !room(declared.unwrap_or(0)) {
        return Err(ApiError::disk_full());
    }
    let temp = NamedTempFile::new_in(&app.dirs.tmp)?;
    let mut file = tokio::fs::File::from_std(temp.reopen()?);
    let (mut size, mut stream) = (0u64, body.into_data_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| {
            ApiError::new(StatusCode::BAD_REQUEST, "upload_interrupted", "The request body ended early")
        })?;
        let before = size;
        size += chunk.len() as u64;
        if size > limit {
            return Err(ApiError::too_large(limit));
        }
        if before / CHECK_EVERY != size / CHECK_EVERY && !room(0) {
            return Err(ApiError::disk_full());
        }
        file.write_all(&chunk).await?;
    }
    if size == 0 {
        return Err(ApiError::invalid("The file is empty"));
    }
    file.flush().await?;
    file.sync_all().await?;
    Ok((temp, size))
}

/// The file appears under its ID only when complete.
async fn upload(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    query: Result<Query<UploadQuery>, QueryRejection>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    if !caller.grants.runs_any_tool() {
        return Err(ApiError::denied("tools.run"));
    }
    let query = parse_query(query)?;
    let (temp, size) = receive(&app, &headers, body, MAX_UPLOAD_BYTES).await?;
    let expires_at = db::now_ms() + UPLOAD_TTL_SECONDS as i64 * 1000;
    let upload = Upload {
        upload_id: db::new_id("upl"),
        name: clean_name(query.filename.as_deref().unwrap_or_default()),
        size,
        expires_at: db::rfc3339(expires_at),
    };
    let path = app.dirs.uploads.join(&upload.upload_id);
    temp.persist(&path)?;
    let (row, owner) = (upload.clone(), caller.viewer().owner);
    if let Err(e) = app.db.call(move |c| db::register_upload(c, &row, expires_at, owner.as_deref())).await {
        let _ = std::fs::remove_file(&path);
        return Err(e.into());
    }
    Ok((StatusCode::CREATED, Json(upload)).into_response())
}

/// The file name is only metadata: no paths and no control characters.
pub(crate) fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    match plain_name(base) {
        name if matches!(name.as_str(), "" | "." | "..") => "upload".into(),
        name => name,
    }
}

/// A name people gave: one line of a bounded length.
fn plain_name(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect::<String>().trim().to_owned()
}

fn parse_query<T>(query: Result<Query<T>, QueryRejection>) -> ApiResult<T> {
    query.map(|Query(query)| query).map_err(|e| ApiError::invalid(e.body_text()))
}

fn parse_json<T: DeserializeOwned>(body: Result<Bytes, BytesRejection>) -> ApiResult<T> {
    let body = body.map_err(|e| ApiError::new(e.status(), "invalid_body", e.body_text()))?;
    serde_json::from_slice(&body).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid_json", e.to_string()))
}

fn idempotency_key(headers: &HeaderMap) -> ApiResult<Option<String>> {
    let Some(value) = headers.get("idempotency-key") else { return Ok(None) };
    let key = value.to_str().ok().filter(|k| (1..=255).contains(&k.len()));
    key.map(|k| Some(k.to_owned()))
        .ok_or_else(|| ApiError::invalid("Idempotency-Key must be 1 to 255 ASCII characters"))
}

/// An active tool that is ready to accept a run.
pub(crate) async fn ready_tool(app: &App, tool_id: &str) -> ApiResult<Manifest> {
    let found = tools::find(app, tool_id, None).await?;
    let manifest = found.ok_or_else(|| ApiError::missing(&format!("Tool {tool_id}")))?;
    match tools::unavailable_reason(app, &manifest).await {
        Some(reason) => Err(Refusal::ToolUnavailable(reason.reason).into()),
        None => Ok(manifest),
    }
}

/// Validate the input; the tool version is returned along with the task.
pub(crate) fn check_task(manifest: &Manifest, input: &Value) -> Result<(NewTask, String), String> {
    let input = manifest.check_input(input)?;
    let task =
        NewTask { tool_id: manifest.id.clone(), input: input.value.to_string(), uploads: input.uploads, switch: false };
    Ok((task, manifest.version.to_string()))
}

fn keyed(key: Option<String>, request: &CreateRun, caller: &Caller) -> Arc<Keyed> {
    Arc::new(Keyed { key, request: format!("{}\n{}", request.tool_id, request.input), viewer: caller.viewer() })
}

/// The answer with the estimates of what is not over in it.
async fn told<T: Parts>(app: &App, mut answer: T) -> Told<T> {
    forecast::fill(app, &mut answer).await;
    Told(answer)
}

/// 201 for a new resource, 200 for a retry with the same key; the resource address is the same in both cases.
async fn created<T: Parts + Serialize>(app: &App, created: Created<T>, location: impl Fn(&T) -> String) -> Response {
    let (status, value) = match created {
        Created::New(v) => (StatusCode::CREATED, v),
        Created::Existing(v) => (StatusCode::OK, v),
    };
    let location = location(&value);
    (status, [(header::LOCATION, location)], told(app, value).await).into_response()
}

async fn create_run(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Response> {
    let key = idempotency_key(&headers)?;
    let request: CreateRun = parse_json(body)?;
    caller.tool(&request.tool_id)?;
    caller.may_switch(request.allow_engine_switch)?;
    let location = |r: &Run| format!("/api/v1/runs/{}", r.run_id);
    let keyed = keyed(key, &request, &caller);
    let known = keyed.clone();
    if let Some(run) = app.db.call(move |c| db::known_run(c, &known)).await?? {
        return Ok(created(&app, Created::Existing(run), location).await);
    }
    let manifest = ready_tool(&app, &request.tool_id).await?;
    let (mut task, version) = check_task(&manifest, &request.input).map_err(ApiError::invalid)?;
    task.switch = request.allow_engine_switch;
    let run = app.db.call(db::then_notify(&app.wake, move |c| db::create_run(c, task, &version, &keyed))).await??;
    Ok(created(&app, run, location).await)
}

async fn cancel_run(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Told<Run>> {
    let viewer = caller.viewer();
    let cancel = move |c: &mut rusqlite::Connection| viewer.own(c, &id, db::cancel_run);
    let run = app.cancel_with(cancel).await?;
    Ok(told(&app, run.ok_or_else(|| ApiError::missing("Run"))?).await)
}

async fn create_batch(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Response> {
    let key = idempotency_key(&headers)?;
    let request: CreateBatch = parse_json(body)?;
    let name = plain_name(&request.name);
    let viewer = caller.viewer();
    let batch = app.db.call(move |c| db::create_batch(c, &name, key.as_deref(), &viewer)).await??;
    Ok(created(&app, batch, |b| format!("/api/v1/batches/{}", b.batch_id)).await)
}

/// `GET /batches/{id}` returns the items, so `Location` points to the batch.
async fn add_item(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Response> {
    let key = idempotency_key(&headers)?;
    let request: CreateRun = parse_json(body)?;
    if request.allow_engine_switch {
        return Err(ApiError::invalid("allow_engine_switch of a batch is given when it starts"));
    }
    visible_batch(&app, &caller, &id).await?;
    caller.tool(&request.tool_id)?;
    let path = format!("/api/v1/batches/{id}");
    let location = |_: &BatchItem| path.clone();
    let keyed = keyed(key, &request, &caller);
    let (batch, known) = (id.clone(), keyed.clone());
    if let Some(item) = app.db.call(move |c| db::known_item(c, &batch, &known)).await?? {
        return Ok(created(&app, Created::Existing(item), location).await);
    }
    let manifest = ready_tool(&app, &request.tool_id).await?;
    let (mut task, _) = check_task(&manifest, &request.input).map_err(ApiError::invalid)?;
    // A draft keeps the client's input: defaults come from the version that is active at the start.
    task.input = request.input.to_string();
    let item = app.db.call(move |c| db::add_item(c, &id, task, &keyed)).await??;
    Ok(created(&app, item, location).await)
}

/// Another device's batch does not exist for a caller without `runs.all`.
async fn visible_batch(app: &App, caller: &Caller, id: &str) -> ApiResult<()> {
    let (viewer, id) = (caller.viewer(), id.to_owned());
    match app.db.call(move |c| viewer.sees(c, &id)).await? {
        true => Ok(()),
        false => Err(Refusal::BatchNotFound.into()),
    }
}

async fn start_batch(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Told<Batch>> {
    let request: StartBatch = optional_json(body)?;
    caller.may_switch(request.allow_engine_switch)?;
    visible_batch(&app, &caller, &id).await?;
    // Availability is checked in advance: the database thread must not wait for services.
    let batch_id = id.clone();
    let draft = app.db.call(move |c| db::get_batch(c, &batch_id)).await?.ok_or(Refusal::BatchNotFound)?;
    let mut ready = HashMap::new();
    if draft.status == BatchStatus::Draft {
        for item in draft.items.into_iter().flatten() {
            if let Entry::Vacant(slot) = ready.entry(item.tool_id) {
                let allowed = caller.tool(slot.key());
                let manifest = match async {
                    allowed?;
                    ready_tool(&app, slot.key()).await
                }
                .await
                {
                    Err(e) if e.status.is_server_error() => return Err(e),
                    result => result.map_err(|e| e.detail),
                };
                slot.insert(manifest);
            }
        }
    }
    let check = move |tool_id: &str, input: &Value| match ready.get(tool_id) {
        Some(Ok(manifest)) => check_task(manifest, input)
            .map(|(task, version)| (NewTask { switch: request.allow_engine_switch, ..task }, version)),
        Some(Err(reason)) => Err(format!("{tool_id}: {reason}")),
        None => Err("the batch was changed while starting, try again".into()),
    };
    let batch = app.db.call(db::then_notify(&app.wake, move |c| db::start_batch(c, &id, check))).await??;
    Ok(told(&app, batch).await)
}

/// The ready pipelines whose every tool this caller may run.
async fn pipeline_templates(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> ApiResult<Json<PipelineTemplateList>> {
    let prefers = accept_languages(&headers);
    let files = read_templates(&app).await?;
    let tools = if files.is_empty() { vec![] } else { tools::catalog(&app, &prefers).await? };
    let mut templates: Vec<_> = files.into_iter().map(|f| templates::describe(f, &tools, &prefers)).collect();
    templates.retain(|t| t.tools.iter().all(|id| caller.can_run(id)));
    Ok(Json(PipelineTemplateList { templates }))
}

async fn read_templates(app: &Arc<App>) -> ApiResult<Vec<TemplateFile>> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || app.templates.read())
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", e.to_string()))
}

/// The pipeline of a template: its steps with the checked input. The definition keeps both, so what ran does not
/// change with the file.
async fn from_template(
    app: &Arc<App>,
    id: &str,
    request: CreatePipeline,
    prefers: &[String],
) -> ApiResult<CreatePipeline> {
    if !request.steps.is_empty() || !request.tools.is_empty() || request.max_steps.is_some() {
        return Err(ApiError::invalid("steps, tools and max_steps come from the template"));
    }
    let mut file = read_templates(app)
        .await?
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| ApiError::missing(&format!("Pipeline template {id}")))?;
    let input = Value::Object(request.input.unwrap_or_default());
    let checked = check_fields(&file.input, &input).map_err(ApiError::invalid)?;
    crate::station::name_for(&mut file.title, &file.titles, prefers);
    let mut definition = templates::definition(&file);
    definition.input = checked.value.as_object().cloned();
    definition.allow_engine_switch = request.allow_engine_switch;
    definition.return_chat = request.return_chat;
    if !request.name.is_empty() {
        definition.name = request.name;
    }
    Ok(definition)
}

async fn create_pipeline(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Response> {
    let key = idempotency_key(&headers)?;
    let mut request: CreatePipeline = parse_json(body)?;
    request.name = plain_name(&request.name);
    caller.may_switch(request.allow_engine_switch)?;
    let location = |p: &Pipeline| format!("/api/v1/pipelines/{}", p.pipeline_id);
    let keyed = key.map(|key| (key, serde_json::to_string(&request).unwrap_or_default()));
    if let Some((key, asked)) = keyed.clone() {
        let viewer = caller.viewer();
        let known = app.db.call(move |c| db::known_pipeline(c, Some((&key, &asked)), &viewer)).await??;
        if let Some(pipeline) = known {
            return Ok(created(&app, Created::Existing(pipeline), location).await);
        }
    }
    let template = request.template_id.clone();
    if let Some(id) = &template {
        request = from_template(&app, id, request, &accept_languages(&headers)).await?;
    }
    let steps = pipeline::validate(&request).map_err(ApiError::invalid)?;
    if template.is_none()
        && let Some(input) = &request.input
        && let Some(wrong) = pipeline::unknown_input(&steps, |name| input.contains_key(name))
    {
        return Err(ApiError::invalid(wrong));
    }
    let mut manifests = HashMap::new();
    for tool in pipeline::allowed_tools(&request) {
        caller.tool(&tool)?;
        manifests.insert(tool.clone(), ready_tool(&app, &tool).await?);
    }
    // Inputs without references are checked now, the others when their step starts.
    let mut uploads: Vec<String> = request.input.iter().flat_map(|i| i.values()).flat_map(uploads_in).collect();
    for step in steps.iter().flat_map(pipeline::Step::flat) {
        if let Some(each) = &step.each {
            uploads.extend(uploads_in(&each.list));
            continue;
        }
        let manifest = &manifests[&step.tool_id];
        if let Some(extra) = step.input.keys().find(|k| manifest.input.iter().all(|f| &f.name != *k)) {
            return Err(ApiError::invalid(format!("step {}: unknown field: {extra}", step.id)));
        }
        if !step.template && !pipeline::has_refs(&step.input) {
            manifest
                .check_input(&Value::Object(step.input.clone()))
                .map_err(|e| ApiError::invalid(format!("step {}: {e}", step.id)))?;
        }
        uploads.extend(step.input.values().flat_map(uploads_in));
    }
    let viewer = caller.viewer();
    let chat = match request.return_chat {
        true => llm::chat_to_return(&app).await,
        false => None,
    };
    let pipeline = app
        .db
        .call(db::then_notify(&app.wake, move |c| {
            let keyed = keyed.as_ref().map(|(key, asked)| (key.as_str(), asked.as_str()));
            db::create_pipeline(c, &request, &uploads, chat, keyed, &viewer)
        }))
        .await??;
    Ok(created(&app, pipeline, location).await)
}

/// The uploads of a value: a file, or a list of files a `foreach` step goes over.
fn uploads_in(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().flat_map(uploads_in).collect(),
        value => value.get("upload_id").and_then(Value::as_str).map(str::to_owned).into_iter().collect(),
    }
}

/// Everything wrong with a pipeline that is not started; nothing is created.
async fn validate_pipeline(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<DraftCheck>> {
    let draft: PipelineDraft = parse_json(body)?;
    let mut active = tools::active(&app).await?;
    active.retain(|m| caller.can_run(&m.id));
    Ok(Json(draft::check(&app, active, &draft, &accept_languages(&headers)).await))
}

async fn get_pipeline(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Told<Pipeline>> {
    let viewer = caller.viewer();
    let found = app.db.call(move |c| viewer.own(c, &id, |c, id| db::get_pipeline(c, id))).await?;
    Ok(told(&app, found.ok_or_else(|| ApiError::missing("Pipeline"))?).await)
}

async fn list_pipelines(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> ApiResult<Told<PipelineList>> {
    let (before, limit) = page(query)?;
    let viewer = caller.viewer();
    let (pipelines, next) = app.db.call(move |c| db::list_pipelines(c, &viewer, before, limit)).await?;
    Ok(told(&app, PipelineList { pipelines, next_cursor: cursor(next) }).await)
}

async fn cancel_pipeline(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Told<Pipeline>> {
    let viewer = caller.viewer();
    let cancel = move |c: &mut rusqlite::Connection| viewer.own(c, &id, db::cancel_pipeline);
    let found = app.cancel_with(cancel).await?;
    Ok(told(&app, found.ok_or_else(|| ApiError::missing("Pipeline"))?).await)
}

/// Go on from the steps that did not succeed. It takes the rights of a start; the steps run as their owner, as before.
async fn resume_pipeline(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Told<Pipeline>> {
    let request: ResumePipeline = optional_json(body)?;
    caller.may_switch(request.allow_engine_switch)?;
    let (viewer, wanted) = (caller.viewer(), id.clone());
    let see = move |c: &mut rusqlite::Connection| viewer.own(c, &wanted, |c, id| db::get_pipeline(c, id));
    let found = app.db.call(see).await?.ok_or_else(|| ApiError::missing("Pipeline"))?;
    for tool in pipeline::allowed_tools(&found.definition) {
        caller.tool(&tool)?;
    }
    let resume = move |c: &mut rusqlite::Connection| db::resume_pipeline(c, &id, request.allow_engine_switch);
    let resumed = app.db.call(db::then_notify(&app.wake, resume)).await??;
    Ok(told(&app, resumed.ok_or_else(|| ApiError::missing("Pipeline"))?).await)
}

/// Consent after the start, as `allow_engine_switch` at creation: it needs station.control.
async fn allow_run_switch(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Told<Run>> {
    caller.may_switch(true)?;
    let viewer = caller.viewer();
    let allow = move |c: &mut rusqlite::Connection| viewer.own(c, &id, db::allow_switch_run);
    let run = app.db.call(db::then_notify(&app.wake, allow)).await?;
    Ok(told(&app, run.ok_or_else(|| ApiError::missing("Run"))?).await)
}

async fn allow_batch_switch(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Told<Batch>> {
    caller.may_switch(true)?;
    visible_batch(&app, &caller, &id).await?;
    let batch = app.db.call(db::then_notify(&app.wake, move |c| db::allow_switch_batch(c, &id))).await?;
    Ok(told(&app, batch.ok_or(Refusal::BatchNotFound)?).await)
}

async fn allow_pipeline_switch(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Told<Pipeline>> {
    caller.may_switch(true)?;
    let viewer = caller.viewer();
    let allow = move |c: &mut rusqlite::Connection| viewer.own(c, &id, db::allow_switch_pipeline);
    let found = app.db.call(db::then_notify(&app.wake, allow)).await?;
    Ok(told(&app, found.ok_or_else(|| ApiError::missing("Pipeline"))?).await)
}

async fn cancel_batch(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Told<Batch>> {
    visible_batch(&app, &caller, &id).await?;
    let batch = app.cancel_with(move |c| db::cancel_batch(c, &id)).await?;
    Ok(told(&app, batch.ok_or(Refusal::BatchNotFound)?).await)
}

#[derive(Deserialize)]
struct BatchQuery {
    /// `false` returns only the state and counters, a cheaper way to follow a large batch.
    items: Option<bool>,
}

async fn get_batch(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    query: Result<Query<BatchQuery>, QueryRejection>,
) -> ApiResult<Told<Batch>> {
    let query = parse_query(query)?;
    visible_batch(&app, &caller, &id).await?;
    let read = if query.items.unwrap_or(true) { db::get_batch } else { db::get_batch_summary };
    Ok(told(&app, app.db.call(move |c| read(c, &id)).await?.ok_or(Refusal::BatchNotFound)?).await)
}

#[derive(Deserialize)]
struct PageQuery {
    limit: Option<u32>,
    cursor: Option<String>,
}

/// Position and size of a list page.
fn page(query: Result<Query<PageQuery>, QueryRejection>) -> ApiResult<(Option<i64>, u32)> {
    let query = parse_query(query)?;
    page_of(query.limit, query.cursor)
}

/// As `page`, for a list that takes more than the position and the size.
fn page_of(limit: Option<u32>, cursor: Option<String>) -> ApiResult<(Option<i64>, u32)> {
    let limit = limit.unwrap_or(50);
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(ApiError::invalid(format!("limit must be between 1 and {MAX_PAGE}")));
    }
    let position = |c: String| c.strip_prefix('c').and_then(|n| n.parse().ok());
    let before = cursor.map(|c| position(c).ok_or_else(|| ApiError::invalid("Unknown cursor"))).transpose()?;
    Ok((before, limit))
}

fn cursor(next: Option<i64>) -> Option<String> {
    next.map(|seq| format!("c{seq}"))
}

#[derive(Deserialize)]
struct RunQuery {
    limit: Option<u32>,
    cursor: Option<String>,
    /// One or more run statuses separated by commas, such as `queued,running`.
    status: Option<String>,
    tool_id: Option<String>,
    batch_id: Option<String>,
    pipeline_id: Option<String>,
    /// Words that must all be found in the run, see `db::Search`.
    q: Option<String>,
}

/// The states of a `status` query: separated by commas, each one a known state.
fn run_statuses(given: Option<&str>) -> ApiResult<Vec<RunStatus>> {
    let Some(given) = given else { return Ok(vec![]) };
    let mut statuses = vec![];
    for one in given.split(',').map(str::trim) {
        let status = RunStatus::parse(one);
        if status == RunStatus::Unknown {
            return Err(ApiError::invalid(format!("unknown status: {one}")));
        }
        statuses.push(status);
    }
    Ok(statuses)
}

async fn list_runs(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    query: Result<Query<RunQuery>, QueryRejection>,
) -> ApiResult<Told<RunList>> {
    let query = parse_query(query)?;
    let (before, limit) = page_of(query.limit, query.cursor)?;
    let search = match query.q.filter(|q| !q.trim().is_empty()) {
        Some(q) => {
            let prefers = accept_languages(&headers);
            let titles = tools::active(&app).await?.into_iter().map(|mut m| {
                station::name_for(&mut m.title, &m.titles, &prefers);
                (m.id, m.title)
            });
            db::Search::new(&q, titles)
        }
        None => None,
    };
    let filters = db::RunFilters {
        search,
        status: run_statuses(query.status.as_deref())?,
        tool_id: query.tool_id,
        batch_id: query.batch_id,
        pipeline_id: query.pipeline_id,
    };
    let viewer = caller.viewer();
    let (runs, next) = app.db.call(move |c| db::list_runs(c, &viewer, before, limit, &filters)).await?;
    Ok(told(&app, RunList { runs, next_cursor: cursor(next) }).await)
}

/// One of the `since`/`until` parameters: an RFC 3339 time, in the milliseconds the journals keep.
fn timestamp(name: &str, value: Option<String>) -> ApiResult<Option<i64>> {
    let Some(value) = value else { return Ok(None) };
    let parsed = value
        .parse::<Timestamp>()
        .map_err(|_| ApiError::invalid(format!("{name} must be an RFC 3339 time, such as 2026-12-24T10:00:00Z")))?;
    Ok(Some(parsed.as_millisecond()))
}

/// The time window of a journal list: `since` is included, `until` is not.
fn time_window(since: Option<String>, until: Option<String>) -> ApiResult<db::TimeWindow> {
    let window = db::TimeWindow { since: timestamp("since", since)?, until: timestamp("until", until)? };
    if window.since.is_some_and(|since| window.until.is_some_and(|until| since >= until)) {
        return Err(ApiError::invalid("since must be earlier than until"));
    }
    Ok(window)
}

#[derive(Deserialize)]
struct RequestQuery {
    limit: Option<u32>,
    cursor: Option<String>,
    /// Only the requests of one device.
    device: Option<String>,
    since: Option<String>,
    until: Option<String>,
}

/// The journal of chat requests, newest first.
async fn list_requests(
    State(app): AppState,
    query: Result<Query<RequestQuery>, QueryRejection>,
) -> ApiResult<Json<ChatRequestList>> {
    let query = parse_query(query)?;
    let (before, limit) = page_of(query.limit, query.cursor)?;
    let window = time_window(query.since, query.until)?;
    let (requests, next) =
        app.db.call(move |c| db::list_requests(c, before, limit, query.device.as_deref(), window)).await?;
    Ok(Json(ChatRequestList { requests, next_cursor: cursor(next) }))
}

#[derive(Deserialize)]
struct JournalQuery {
    limit: Option<u32>,
    cursor: Option<String>,
    since: Option<String>,
    until: Option<String>,
}

/// Position, size and time window, for the journals that take no other filter.
fn journal_page(query: Result<Query<JournalQuery>, QueryRejection>) -> ApiResult<(Option<i64>, u32, db::TimeWindow)> {
    let query = parse_query(query)?;
    let (before, limit) = page_of(query.limit, query.cursor)?;
    let window = time_window(query.since, query.until)?;
    Ok((before, limit, window))
}

/// The performance journal, newest first.
async fn list_perf(
    State(app): AppState,
    query: Result<Query<JournalQuery>, QueryRejection>,
) -> ApiResult<Json<PerfList>> {
    let (before, limit, window) = journal_page(query)?;
    let (samples, next) = app.db.call(move |c| db::list_perf(c, before, limit, window)).await?;
    Ok(Json(PerfList { samples, next_cursor: cursor(next) }))
}

/// The journal of station changes, newest first.
async fn list_switches(
    State(app): AppState,
    query: Result<Query<JournalQuery>, QueryRejection>,
) -> ApiResult<Json<EngineSwitchList>> {
    let (before, limit, window) = journal_page(query)?;
    let (switches, next) = app.db.call(move |c| db::list_switches(c, before, limit, window)).await?;
    Ok(Json(EngineSwitchList { switches, next_cursor: cursor(next) }))
}

async fn list_batches(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> ApiResult<Told<BatchList>> {
    let (before, limit) = page(query)?;
    let viewer = caller.viewer();
    let (batches, next) = app.db.call(move |c| db::list_batches(c, &viewer, before, limit)).await?;
    Ok(told(&app, BatchList { batches, next_cursor: cursor(next) }).await)
}

async fn get_run(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Told<Run>> {
    let viewer = caller.viewer();
    let run = app.db.call(move |c| db::run_for(c, &viewer, &id)).await?;
    Ok(told(&app, run.ok_or_else(|| ApiError::missing("Run"))?).await)
}

/// An artifact is visible with its run.
async fn find_artifact(app: &App, caller: &Caller, id: String) -> ApiResult<Artifact> {
    let viewer = caller.viewer();
    let artifact = app
        .db
        .call(move |c| Ok(db::get_artifact(c, &id)?.filter(|a| viewer.sees(c, &a.run_id).unwrap_or(false))))
        .await?;
    artifact.ok_or_else(|| ApiError::missing("Artifact"))
}

async fn get_artifact(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Json<Artifact>> {
    find_artifact(&app, &caller, id).await.map(Json)
}

/// The stored file name must be one safe component under the artifacts directory.
fn safe_artifact_file(id: &str) -> bool {
    id.starts_with("art_")
        && (1..=200).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// What taking an artifact away turned out to be, decided on the database thread.
enum Purged {
    /// No such row, or its stored name is not a safe file name.
    Gone,
    /// An unfinished pipeline may still read the file.
    Busy,
    Removed(Artifact),
    /// The file stayed; dropped without a commit the transaction keeps the row, so it can be tried again.
    Io(std::io::Error),
}

/// Remove the artifact row and the file it names. The file name comes from the ID alone, never from a request.
/// `in_use` is what `db::artifacts_in_use` found in the same turn of the database thread.
fn purge_artifact(
    c: &mut rusqlite::Connection,
    dir: &std::path::Path,
    id: &str,
    in_use: &HashSet<String>,
) -> rusqlite::Result<Purged> {
    let Some(artifact) = db::get_artifact(c, id)? else { return Ok(Purged::Gone) };
    if in_use.contains(id) {
        return Ok(Purged::Busy);
    }
    if !safe_artifact_file(&artifact.artifact_id) {
        return Ok(Purged::Gone);
    }
    let path = dir.join(&artifact.artifact_id);
    // Dropped without a commit the transaction rolls back the row.
    let tx = c.transaction()?;
    db::delete_artifact(&tx, &artifact)?;
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        // The row is already gone from the database, a missing file is the same result.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Ok(Purged::Io(e)),
    }
    tx.commit()?;
    Ok(Purged::Removed(artifact))
}

/// The answer of `DELETE /artifacts/{id}` for one artifact.
fn purged(what: Purged) -> ApiResult<Artifact> {
    match what {
        Purged::Gone => Err(ApiError::missing("Artifact")),
        Purged::Io(e) => Err(e.into()),
        Purged::Busy => Err(ApiError::new(
            StatusCode::CONFLICT,
            "artifact_in_use",
            "An unfinished pipeline may still use this file",
        )),
        Purged::Removed(artifact) => {
            eprintln!("removed artifact {}", artifact.artifact_id);
            Ok(artifact)
        }
    }
}

/// Remove the stored files of the artifacts of the runs finished longer ago than `days`; `0` turns it off.
/// Artifacts of an unfinished pipeline and files that cannot be removed are left for the next sweep.
pub(crate) fn purge_files(c: &mut rusqlite::Connection, dir: &std::path::Path, days: u32) -> rusqlite::Result<usize> {
    if days == 0 {
        return Ok(0);
    }
    let day = i64::try_from(u64::from(days) * 86_400_000).unwrap_or(i64::MAX);
    let before = db::now_ms().saturating_sub(day);
    let ids: Vec<String> = c
        .prepare_cached(
            "SELECT a.id FROM artifacts a JOIN runs r ON r.id = a.run_id \
             WHERE r.finished_at IS NOT NULL AND r.finished_at < ?1 ORDER BY a.id",
        )?
        .query_map([before], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let in_use = db::artifacts_in_use(c)?;
    let mut removed = 0;
    for id in &ids {
        match purge_artifact(c, dir, id, &in_use)? {
            Purged::Removed(_) => removed += 1,
            Purged::Io(e) => eprintln!("janitor: the file of artifact {id} stayed: {e}"),
            // Busy, gone, or taken away by hand already: nothing to do.
            Purged::Gone | Purged::Busy => {}
        }
    }
    Ok(removed)
}

/// Only the administrator token on the server removes an artifact, and not one an unfinished pipeline may still
/// read. A cancelled one is left out, it starts no more steps.
async fn delete_artifact(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Json<Artifact>> {
    admin_only(&caller)?;
    let artifacts = app.dirs.artifacts.clone();
    let removal = app.db.call(move |c| {
        let in_use = db::artifacts_in_use(c)?;
        purge_artifact(c, &artifacts, &id, &in_use)
    });
    let removal = removal.await?;
    purged(removal).map(Json)
}

/// Streams the file; ServeFile supports Range for resuming a download.
async fn artifact_content(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    request: Request,
) -> ApiResult<Response> {
    let artifact = find_artifact(&app, &caller, id).await?;
    let path = app.dirs.artifacts.join(&artifact.artifact_id);
    if !tokio::fs::try_exists(&path).await? {
        return Err(ApiError::new(StatusCode::GONE, "artifact_missing", "The file is no longer stored on the server"));
    }
    let mut response = ServeFile::new(path).oneshot(request).await?.map(Body::new);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(&artifact.media_type)?);
    let disposition = format!("attachment; filename*=UTF-8''{}", percent_encode(&artifact.name));
    headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&disposition)?);
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(response)
}

fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The journal policy of the server, and what it is filled with.
async fn history_view(app: &App) -> ApiResult<Json<Value>> {
    let defaults = app.journal_days;
    let policy = app.db.call(move |c| history::read(c, defaults)).await?;
    let requests = app.request_log != crate::chat::RequestLog::Off && app.engines.chat.is_some();
    Ok(Json(json!({ "policy": policy, "requests_available": requests, "perf_every": app.perf_every })))
}

async fn read_policy(State(app): AppState, Extension(caller): Extension<Caller>) -> ApiResult<Json<Value>> {
    admin_only(&caller)?;
    history_view(&app).await
}

/// The whole policy is replaced; both horizons are limited to a hundred years.
async fn write_policy(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Value>> {
    admin_only(&caller)?;
    let policy: history::Policy = parse_json(body)?;
    for days in [policy.journal_days, policy.task_days, policy.file_days] {
        if days > MAX_HISTORY_DAYS {
            return Err(ApiError::invalid(format!("days must be between 0 and {MAX_HISTORY_DAYS}")));
        }
    }
    app.db.call(move |c| history::write(c, &policy)).await?;
    eprintln!("changed the journal policy");
    history_view(&app).await
}

#[derive(Deserialize)]
struct ClearJournals {
    journals: Vec<String>,
}

/// The rows the named journals already hold go for good; the ones not named keep theirs. Turning a
/// journal off only stops new records, and `journal_days` takes the old ones in its own time.
async fn clear_journals(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Value>> {
    admin_only(&caller)?;
    let ClearJournals { journals } = parse_json(body)?;
    if journals.is_empty() {
        return Err(ApiError::invalid("journals must name at least one journal"));
    }
    let mut wanted: Vec<db::Journal> = vec![];
    for name in &journals {
        match db::Journal::parse(name) {
            // Repeated names are dropped: a journal is emptied once, whatever was asked.
            Some(journal) => {
                if !wanted.contains(&journal) {
                    wanted.push(journal);
                }
            }
            None => return Err(ApiError::invalid(format!("unknown journal: {name}"))),
        }
    }
    let deleted = app.db.call(move |c| db::clear_journals(c, &wanted)).await?;
    let answer: serde_json::Map<String, Value> =
        deleted.iter().map(|(journal, n)| (journal.name().to_owned(), json!(n))).collect();
    eprintln!("cleared the journals: {}", answer.keys().cloned().collect::<Vec<_>>().join(", "));
    Ok(Json(json!({ "deleted": answer })))
}

async fn read_updates(State(app): AppState, Extension(caller): Extension<Caller>) -> ApiResult<Json<UpdatePolicy>> {
    admin_only(&caller)?;
    Ok(Json(app.db.call(|c| crate::updates::read(c)).await?))
}

/// The whole policy is replaced; the update loop looks at it at once.
async fn write_updates(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<UpdatePolicy>> {
    admin_only(&caller)?;
    let policy: UpdatePolicy = parse_json(body)?;
    if policy.check_hours > MAX_CHECK_HOURS || policy.idle_minutes > MAX_IDLE_MINUTES {
        return Err(ApiError::invalid(format!(
            "check_hours must be at most {MAX_CHECK_HOURS} and idle_minutes at most {MAX_IDLE_MINUTES}"
        )));
    }
    if policy.manual.len() > MAX_MANUAL_ENGINES || policy.manual.iter().any(|id| station_id(id).is_err()) {
        return Err(ApiError::invalid(format!("manual must be at most {MAX_MANUAL_ENGINES} engine IDs")));
    }
    let stored = policy.clone();
    app.db.call(move |c| crate::updates::write(c, &stored)).await?;
    eprintln!("changed the update policy: auto {}, every {} h", policy.auto, policy.check_hours);
    app.updates_wake.notify_one();
    Ok(Json(policy))
}

/// The private networks of the station and whether the clients of it may use each one.
async fn read_networks(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> ApiResult<Json<NetworkList>> {
    admin_only(&caller)?;
    networks::list(&app, &accept_languages(&headers)).await.map(Json).map_err(network_failure)
}

/// Turns one private network on or off for the clients of the station; the answer is what it is now.
async fn write_network(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<verso_api::Network>> {
    admin_only(&caller)?;
    let id = station_id(&id)?;
    let UpdateNetwork { enabled } = parse_json(body)?;
    networks::set(&app, id, enabled, &accept_languages(&headers)).await.map(Json).map_err(network_failure)
}

/// Without a driver there are no private networks to speak of, and that is said in its own words.
fn network_failure(failure: station::Failure) -> ApiError {
    match failure {
        station::Failure::Unavailable => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "networks_unavailable",
            "The station has no network driver: set VERSO_NETWORK_DRIVER in its server.env and restart it",
        ),
        other => station_error(other, true),
    }
}

/// A year between checks, a week of quiet: past that a value is a mistake.
const MAX_CHECK_HOURS: u32 = 24 * 365;
const MAX_IDLE_MINUTES: u32 = 7 * 24 * 60;
const MAX_MANUAL_ENGINES: usize = 64;

/// The last 40 runs that produced artifacts none of them hid, newest first: the artifacts only, never the inputs.
async fn admin_gallery(State(app): AppState, Extension(caller): Extension<Caller>) -> ApiResult<Json<Value>> {
    admin_only(&caller)?;
    // One read of the artifact columns only: reading every run whole would cost a query per run.
    let rows: Vec<(String, String, String, i64, String)> = app
        .db
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT a.id, a.run_id, a.name, a.size, a.media_type FROM artifacts a \
                 JOIN (SELECT id, seq FROM runs WHERE EXISTS(SELECT 1 FROM artifacts a2 \
                 WHERE a2.run_id = runs.id AND a2.hidden = 0) \
                 ORDER BY seq DESC LIMIT 40) r ON r.id = a.run_id \
                 WHERE a.hidden = 0 ORDER BY r.seq DESC, a.id",
            )?;
            stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    let mut order: Vec<String> = vec![];
    let mut grouped: HashMap<String, Vec<Value>> = HashMap::new();
    for (artifact_id, run_id, name, size, media_type) in rows {
        let group = grouped.entry(run_id.clone()).or_insert_with(|| {
            order.push(run_id.clone());
            Vec::new()
        });
        group.push(json!({
            "artifact_id": artifact_id,
            "run_id": run_id,
            "name": name,
            "size": size,
            "media_type": media_type,
        }));
    }
    let runs = order
        .into_iter()
        .map(|run_id| json!({ "artifacts": grouped.remove(&run_id).unwrap_or_default() }))
        .collect::<Vec<_>>();
    Ok(Json(json!({ "runs": runs })))
}

/// The administrator token hides an artifact from the gallery: the run and its download keep it.
async fn hide_gallery_artifact(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    admin_only(&caller)?;
    let hidden = app.db.call(move |c| db::hide_artifact(c, &id)).await?;
    if hidden { Ok(StatusCode::NO_CONTENT) } else { Err(ApiError::missing("Artifact")) }
}

/// The administrator's file manager: one page of result files, with search, a category, a sort and
/// the hidden flag. The whole list is read and settled on the database thread — the search and the
/// categories match any script, Russian included — so pages stay consistent between reads.
async fn admin_files(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    query: Result<Query<files::ListQuery>, QueryRejection>,
) -> ApiResult<Json<Value>> {
    admin_only(&caller)?;
    let query = parse_query(query)?;
    if let Some(kind) = query.kind.as_deref().filter(|k| !files::known_kind(k)) {
        return Err(ApiError::invalid(format!("unknown type {kind:?}")));
    }
    let answer = app
        .db
        .call(move |c| {
            let rows = files::rows(c)?;
            let picked = files::pick(&rows, &query);
            let total = i64::try_from(picked.len()).unwrap_or(i64::MAX);
            let bytes: i64 = picked.iter().map(|r| r.size.max(0)).sum();
            let hidden_total = rows.iter().filter(|r| r.hidden).count();
            let files: Vec<Value> = files::page(&picked, &query)
                .iter()
                .map(|r| {
                    json!({
                        "artifact_id": r.artifact_id,
                        "run_id": r.run_id,
                        "tool_id": r.tool_id,
                        "name": r.name,
                        "size": r.size,
                        "media_type": r.media_type,
                        "hidden": r.hidden,
                        "created_at": r.created_at,
                    })
                })
                .collect();
            Ok::<_, rusqlite::Error>(json!({
                "files": files,
                "total": total,
                "total_size": bytes,
                "counts": { "visible": rows.len() - hidden_total, "hidden": hidden_total },
                "hidden": query.hidden.unwrap_or(false),
            }))
        })
        .await?;
    Ok(Json(answer))
}

/// The way back from hiding: the file is listed in the gallery again. Only the administrator, and
/// only a file that is hidden — a missing one or a visible one is 404, like hiding the unknown.
async fn restore_file(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    admin_only(&caller)?;
    let restored = app.db.call(move |c| db::restore_artifact(c, &id)).await?;
    if restored { Ok(StatusCode::NO_CONTENT) } else { Err(ApiError::missing("Artifact")) }
}

/// What the station's disk holds for Verso: every stored file by category — the hidden ones apart,
/// never counted twice — the free space of the disk that stores them, and what the janitor would
/// take under the stored policy. It counts; it removes nothing.
async fn admin_storage(State(app): AppState, Extension(caller): Extension<Caller>) -> ApiResult<Json<Value>> {
    admin_only(&caller)?;
    let dir = app.dirs.artifacts.clone();
    let answer = app
        .db
        .call(move |c| {
            let rows = files::rows(c)?;
            let mut cats = [0u64; 6];
            let (mut files, mut bytes) = (0u64, 0u64);
            let (mut hidden, mut hidden_bytes) = (0u64, 0u64);
            for r in &rows {
                let kind = files::KINDS.iter().position(|k| *k == files::file_kind(&r.media_type)).unwrap_or(5);
                let size = u64::try_from(r.size.max(0)).unwrap_or(0);
                cats[kind] += size; // every stored file counted once, hidden ones too
                if r.hidden {
                    hidden += 1;
                    hidden_bytes += size;
                } else {
                    files += 1;
                    bytes += size;
                }
            }
            let policy = history::read(c, 0)?;
            let (purge_files, purge_bytes, blocked) = files::purge_estimate(c, policy.file_days)?;
            Ok::<_, rusqlite::Error>(json!({
                "files": files,
                "bytes": bytes,
                "hidden_files": hidden,
                "hidden_bytes": hidden_bytes,
                "categories": files::KINDS.iter().enumerate().map(|(i, kind)| json!({
                    "kind": kind,
                    "bytes": cats[i],
                })).collect::<Vec<_>>(),
                "purge": {"file_days": policy.file_days, "files": purge_files, "bytes": purge_bytes,
                          "blocked": blocked},
            }))
        })
        .await?;
    let mut answer = answer;
    if let (Some(free), Some(obj)) = (free_space(&dir), answer.as_object_mut()) {
        obj.insert("free_bytes".into(), free.into());
    }
    Ok(Json(answer))
}

/// What the janitor would take under a file horizon of the caller's choosing, counted under the
/// same guard as the removal itself: the files of unfinished pipelines are left out, and `file_days: 0`
/// counts nothing. The estimate never removes anything and never writes the policy.
async fn storage_preview(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<Value>> {
    admin_only(&caller)?;
    let stored = app.db.call(|c| history::read(c, 0)).await?.file_days;
    let body: files::PreviewBody = parse_json(body)?;
    let days = body.file_days.unwrap_or(stored);
    if days > MAX_HISTORY_DAYS {
        return Err(ApiError::invalid(format!("file_days must be between 0 and {MAX_HISTORY_DAYS}")));
    }
    let (count, bytes, blocked) = app.db.call(move |c| files::purge_estimate(c, days)).await?;
    Ok(Json(json!({"file_days": days, "files": count, "bytes": bytes, "blocked": blocked})))
}

/// What taking a finished run away turned out to be.
enum RunPurge {
    Missing,
    Active,
    /// A file stayed with its row; the run is not removed and can be tried again.
    Failure(Purged),
    /// Every file and its row are gone, and the run row with them.
    Deleted(history::Removal),
}

/// Whether the run is finished is settled before a single file goes: a failed removal leaves the rows, so the
/// run stays and can be removed again. Every file goes through `purge_artifact`, so the pipeline guard and the
/// row of each file stay in step with its file.
fn purge_run_files(c: &mut rusqlite::Connection, dir: &std::path::Path, id: &str) -> rusqlite::Result<RunPurge> {
    let known: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE id = ?1)", [id], |row| row.get(0))?;
    if !known {
        return Ok(RunPurge::Missing);
    }
    let active: bool =
        c.query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE id = ?1 AND finished_at IS NULL)", [id], |row| row.get(0))?;
    if active {
        return Ok(RunPurge::Active);
    }
    let ids: Vec<String> = c
        .prepare_cached("SELECT id FROM artifacts WHERE run_id = ?1 ORDER BY id")?
        .query_map([id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // Settled for all of them before the first one goes.
    let in_use = db::artifacts_in_use(c)?;
    if ids.iter().any(|file| in_use.contains(file)) {
        return Ok(RunPurge::Failure(Purged::Busy));
    }
    for file in &ids {
        // Hidden ones too; `purge_artifact` refuses a name the server did not store.
        match purge_artifact(c, dir, file, &in_use)? {
            Purged::Removed(_) => {}
            other => return Ok(RunPurge::Failure(other)),
        }
    }
    Ok(RunPurge::Deleted(history::remove(c, id)?))
}

/// The administrator token removes a finished run with every artifact it made.
async fn delete_run_with_files(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    admin_only(&caller)?;
    let dir = app.dirs.artifacts.clone();
    let removal = app.db.call(move |c| purge_run_files(c, &dir, &id)).await?;
    // The task row is dropped in the same call, once every file is gone; the answer is built here.
    let removal = match removal {
        RunPurge::Missing => history::Removal::Missing,
        RunPurge::Active => history::Removal::Active,
        RunPurge::Failure(reason) => return purged(reason).map(|_| StatusCode::NO_CONTENT),
        RunPurge::Deleted(result) => result,
    };
    removed(removal)
}

/// The administrator token removes a finished run; an active one is cancelled first.
async fn delete_run(
    State(app): AppState,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    admin_only(&caller)?;
    removed(app.db.call(move |c| history::remove(c, &id)).await?)
}

fn removed(removal: history::Removal) -> ApiResult<StatusCode> {
    match removal {
        history::Removal::Missing => Err(ApiError::missing("Run")),
        history::Removal::Active => {
            Err(ApiError::new(StatusCode::CONFLICT, "run_active", "The run is still active, cancel it first"))
        }
        history::Removal::Deleted => Ok(StatusCode::NO_CONTENT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_languages_reads_tags_and_weights() {
        let headers = |value: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_str(value).unwrap());
            h
        };
        assert_eq!(accept_languages(&headers("en-US, ru;q=0.9")), ["en-us", "en", "ru"]);
        // the weight orders the list
        assert_eq!(accept_languages(&headers("en;q=0.5, ru;q=0.9, de")), ["de", "ru", "en"]);
        // q=0 is not wanted; a broken weight is the default 1
        assert_eq!(accept_languages(&headers("ru;Q=0, en")), ["en"]);
        assert_eq!(accept_languages(&headers("ru;q=x, en;q=0.2")), ["ru", "en"]);
        assert_eq!(accept_languages(&headers("ru;q=x")), ["ru"]);
        assert!(accept_languages(&HeaderMap::new()).is_empty());
    }

    #[test]
    fn pairing_codes_are_typeable() {
        let code = pairing_code();
        assert_eq!(code.len(), 9);
        assert_eq!(&code[4..5], "-");
        assert!(code.bytes().filter(|&b| b != b'-').all(|b| CODE_ALPHABET.contains(&b)));
        assert_ne!(pairing_code(), pairing_code());
        assert_eq!(normalize_code(" abcd-efgh "), "ABCDEFGH");
        assert_eq!(normalize_code("ABCD EFGH"), "ABCDEFGH");
    }

    #[test]
    fn pairing_tries_are_counted_per_client() {
        let (phone, laptop) = (Some("192.168.1.5".parse().unwrap()), Some("192.168.1.6".parse().unwrap()));
        let mut failures = PairingFailures::default();
        for _ in 0..PAIRING_TRIES {
            assert!(!failures.locked(phone));
            assert!(!failures.add(phone));
        }
        assert!(failures.locked(phone));
        assert!(!failures.locked(laptop) && !failures.locked(None));
        let clients = (0..20).map(|i| Some(IpAddr::from([10, 0, 0, i]))).collect::<Vec<_>>();
        let dropped = clients.iter().flat_map(|&c| std::iter::repeat_n(c, 5)).filter(|&c| failures.add(c)).count();
        assert_eq!(dropped, 1, "codes are dropped once, at the overall limit");
        assert!(failures.locked(laptop));
        let v6 = |s: &str| client_key(s.parse().unwrap());
        assert_eq!(v6("2001:db8::1"), v6("2001:db8::ffff:2"));
        assert_ne!(v6("2001:db8::1"), v6("2001:db8:0:1::1"));
        assert_eq!(v6("::ffff:192.168.1.5"), phone.unwrap());
    }

    #[test]
    fn file_names_lose_paths_and_control_characters() {
        assert_eq!(clean_name("../../etc/pa\nsswd"), "passwd");
        assert_eq!(clean_name("C:\\video\\κλιπ.mp4"), "κλιπ.mp4");
        assert_eq!(clean_name(".."), "upload");
        assert_eq!(percent_encode("κλιπ 1.wav"), "%CE%BA%CE%BB%CE%B9%CF%80%201.wav");
    }

    #[test]
    fn artifact_file_names_are_safe() {
        assert!(safe_artifact_file("art_1"));
        assert!(safe_artifact_file("art_abc_X_9"));
        assert!(!safe_artifact_file("artifact"));
        assert!(!safe_artifact_file("art/../x"));
        assert!(!safe_artifact_file("."));
        assert!(!safe_artifact_file("art_κλιπ"));
        assert!(!safe_artifact_file(&format!("art_{}", "a".repeat(200))));
    }

    #[test]
    fn only_the_local_administrator_is_root() {
        let device = Caller { device: None, grants: Grants::all(), root: false };
        assert!(admin_only(&device).is_err());
        let root = Caller { device: None, grants: Grants::all(), root: true };
        assert!(admin_only(&root).is_ok());
    }

    /// A device that holds `tools.trust` itself does not hand it on.
    #[test]
    fn only_the_local_administrator_gives_tools_trust() {
        let asked = || Some(vec!["chat".to_owned(), "tools.trust".to_owned()]);
        let caller = |root| Caller { device: None, grants: Grants::all(), root };
        let refused = grantable(&caller(false), None, asked()).err().unwrap();
        assert_eq!(refused.required.as_deref(), Some("tools.trust"));
        assert!(grantable(&caller(true), None, asked()).is_ok_and(|g| g.has(&Permission::ToolsTrust)));
        assert!(grantable(&caller(false), None, Some(vec!["chat".to_owned()])).is_ok());
    }

    #[test]
    fn run_status_filters_are_checked() {
        // `ApiError` is not `Debug`, so only the `Ok` value is unwrapped; `unwrap_err` needs the `Vec` to be.
        assert_eq!(run_statuses(None).ok().unwrap().len(), 0);
        let statuses = run_statuses(Some(" queued, succeeded ")).ok().unwrap();
        assert_eq!((statuses[0], statuses[1]), (RunStatus::Queued, RunStatus::Succeeded));
        assert_eq!(run_statuses(Some("bogus")).unwrap_err().status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn the_journal_window_is_parsed_and_ordered() {
        // `ApiError` is not `Debug`, so only an accepted window is unwrapped.
        let window =
            time_window(Some("1970-01-01T00:00:02Z".into()), Some("1970-01-01T00:00:03Z".into())).ok().unwrap();
        assert_eq!((window.since, window.until), (Some(2_000), Some(3_000)));
        let empty = time_window(None, None).ok().unwrap();
        assert!(empty.since.is_none() && empty.until.is_none());
        // Not a time at all, and a `since` that is not earlier than `until`.
        assert!(time_window(Some("yesterday".into()), None).is_err());
        assert!(time_window(Some("1970-01-01T00:00:03Z".into()), Some("1970-01-01T00:00:02Z".into())).is_err());
        assert!(time_window(Some("1970-01-01T00:00:03Z".into()), Some("1970-01-01T00:00:03Z".into())).is_err());
    }
}
