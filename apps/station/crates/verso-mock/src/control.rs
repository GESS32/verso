//! The `/_mock` routes: reset, injected faults, the request log, overridden fields and the state of a private
//! network. The server has none of these.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use verso_api::{NetworkState, Problem};
use verso_station::{App, db, http};

use crate::scenario::{self, Scenario};

const LOG_SIZE: usize = 1000;

type Fields = Map<String, Value>;

pub struct Mock {
    app: Arc<App>,
    pub frozen: Arc<AtomicBool>,
    pub station: Arc<crate::station::Sim>,
    quiet: bool,
    /// Resets go one at a time.
    scenario: tokio::sync::Mutex<Scenario>,
    script: Mutex<Script>,
}

#[derive(Default)]
struct Script {
    faults: Vec<Fault>,
    requests: VecDeque<Entry>,
    requests_seen: u64,
    /// Overridden fields by run or batch ID.
    patches: HashMap<String, Fields>,
}

impl Mock {
    pub fn new(app: Arc<App>, scenario: Scenario, quiet: bool, station: Arc<crate::station::Sim>) -> Self {
        Self { app, frozen: Arc::default(), station, quiet, scenario: scenario.into(), script: Mutex::default() }
    }

    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.script.lock().expect("no code panics while holding the lock")
    }

    fn take_fault(&self, call: &str) -> Option<Fault> {
        let faults = &mut self.script().faults;
        let i = faults.iter().position(|f| matches(&f.route, call))?;
        faults[i].times -= 1;
        Some(if faults[i].times == 0 { faults.remove(i) } else { faults[i].clone() })
    }

    /// Record the outcome of a logged request; `None` means the client got no response.
    fn finish(&self, number: u64, status: Option<u16>) {
        if let Some(entry) = self.script().requests.iter_mut().find(|e| e.number == number) {
            entry.status = status;
            if !self.quiet {
                eprintln!("{} {} {}", entry.method, entry.path, status.map_or("dropped".into(), |s| s.to_string()));
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fault {
    /// Method and path, `*` matches any characters.
    route: String,
    #[serde(default = "once")]
    times: u32,
    status: Option<u16>,
    code: Option<String>,
    detail: Option<String>,
    /// Seconds to wait first.
    delay: Option<f64>,
    drop: Option<When>,
    /// Send half of the response body and break the connection.
    #[serde(default)]
    truncate: bool,
}

fn once() -> u32 {
    1
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum When {
    /// The request is not carried out.
    Before,
    /// The request is carried out, but the response is lost.
    After,
}

#[derive(Serialize)]
struct Entry {
    #[serde(skip)]
    number: u64,
    time: String,
    method: String,
    path: String,
    query: Option<String>,
    idempotency_key: Option<String>,
    status: Option<u16>,
}

pub fn router(mock: Arc<Mock>) -> Router {
    let control = Router::new()
        .route("/_mock/reset", post(reset))
        .route("/_mock/faults", get(list_faults).post(add_fault).delete(clear_faults))
        .route("/_mock/requests", get(list_requests))
        .route("/_mock/runs/{id}", patch(patch_run))
        .route("/_mock/batches/{id}", patch(patch_batch))
        .route("/_mock/networks/{network_id}", patch(patch_network))
        .with_state(mock.clone());
    http::router(mock.app.clone()).layer(middleware::from_fn_with_state(mock, intercept)).merge(control)
}

type Reply = Result<Json<Value>, Response>;

fn problem(status: StatusCode, code: &str, detail: &str) -> Response {
    let problem = Problem {
        kind: "about:blank".into(),
        title: status.canonical_reason().unwrap_or_default().into(),
        status: status.as_u16(),
        detail: detail.into(),
        code: code.into(),
        summary: None,
        request_id: db::new_id("req"),
        required: None,
    };
    let mut response = (status, Json(problem)).into_response();
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/problem+json"));
    response
}

fn invalid(detail: impl ToString) -> Response {
    problem(StatusCode::UNPROCESSABLE_ENTITY, "invalid_input", &detail.to_string())
}

fn internal(e: impl ToString) -> Response {
    problem(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", &e.to_string())
}

/// The content type is not required, so `curl -d` works as is. An empty body is an empty object.
fn parse<T: DeserializeOwned>(body: &Bytes) -> Result<T, Response> {
    serde_json::from_slice(if body.is_empty() { b"{}" } else { body }).map_err(invalid)
}

async fn reset(State(mock): State<Arc<Mock>>, body: Bytes) -> Reply {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Reset {
        scenario: Option<Scenario>,
    }
    let wanted = parse::<Reset>(&body)?.scenario;
    let mut current = mock.scenario.lock().await;
    let scenario = wanted.unwrap_or(*current);
    scenario::load(&mock.app, &mock.frozen, &mock.station, scenario).await.map_err(internal)?;
    *current = scenario;
    let mut script = mock.script();
    script.faults.clear();
    script.requests.clear();
    script.patches.clear();
    Ok(Json(json!({ "scenario": scenario })))
}

async fn list_faults(State(mock): State<Arc<Mock>>) -> Json<Value> {
    Json(json!({ "faults": mock.script().faults }))
}

async fn add_fault(State(mock): State<Arc<Mock>>, body: Bytes) -> Reply {
    let fault: Fault = parse(&body)?;
    if fault.times == 0 {
        return Err(invalid("times must be at least 1"));
    }
    if fault.status.is_some_and(|s| !(400..600).contains(&s)) {
        return Err(invalid("status must be from 400 to 599"));
    }
    if fault.delay.is_some_and(|d| Duration::try_from_secs_f64(d).is_err()) {
        return Err(invalid("delay must be a number of seconds"));
    }
    mock.script().faults.push(fault);
    Ok(list_faults(State(mock)).await)
}

async fn clear_faults(State(mock): State<Arc<Mock>>) -> Json<Value> {
    mock.script().faults.clear();
    list_faults(State(mock)).await
}

async fn list_requests(State(mock): State<Arc<Mock>>) -> Json<Value> {
    Json(json!({ "requests": mock.script().requests }))
}

async fn patch_run(State(mock): State<Arc<Mock>>, Path(id): Path<String>, body: Bytes) -> Reply {
    let key = id.clone();
    let run = mock.app.db.call(move |c| db::get_run(c, &key)).await.map_err(internal)?;
    set_patch(&mock, id, run, &body)
}

async fn patch_batch(State(mock): State<Arc<Mock>>, Path(id): Path<String>, body: Bytes) -> Reply {
    let key = id.clone();
    let batch = mock.app.db.call(move |c| db::get_batch(c, &key)).await.map_err(internal)?;
    set_patch(&mock, id, batch, &body)
}

/// `{"state": "up|down|signed_out|missing"}`: what the driver reports for the one network it knows, as when the
/// network really changes on the station. The loop looks again at once, so an address is dropped or opened at once.
async fn patch_network(State(mock): State<Arc<Mock>>, Path(id): Path<String>, body: Bytes) -> Reply {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Change {
        state: String,
    }
    if id != crate::station::NETWORK_ID {
        return Err(problem(StatusCode::NOT_FOUND, "not_found", "Resource not found"));
    }
    let wanted = match parse::<Change>(&body)?.state.as_str() {
        "up" => NetworkState::Up,
        "down" => NetworkState::Down,
        "signed_out" => NetworkState::SignedOut,
        "missing" => NetworkState::Missing,
        other => return Err(invalid(format!("state must be up, down, signed_out or missing: {other}"))),
    };
    mock.station.set_network_state(wanted);
    mock.app.networks.wake();
    Ok(Json(json!({ "network_id": id, "state": wanted })))
}

/// Replaces the previous overrides of this resource; an empty object removes them.
fn set_patch(mock: &Mock, id: String, resource: Option<impl Serialize>, body: &Bytes) -> Reply {
    let resource = resource.ok_or_else(|| problem(StatusCode::NOT_FOUND, "not_found", "Resource not found"))?;
    let fields: Fields = parse(body)?;
    let mut value = serde_json::to_value(resource).map_err(internal)?;
    let mut script = mock.script();
    script.patches.insert(id, fields);
    apply(&script.patches, &mut value);
    Ok(Json(value))
}

/// Override fields of runs and batches wherever they appear in a response.
fn apply(patches: &HashMap<String, Fields>, value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|v| apply(patches, v)),
        Value::Object(fields) => {
            fields.values_mut().for_each(|v| apply(patches, v));
            // An artifact also has `run_id`, and a run has `batch_id`.
            let id = match (fields.get("artifact_id"), fields.get("run_id"), fields.get("batch_id")) {
                (None, Some(id), _) | (None, None, Some(id)) => id.as_str(),
                _ => None,
            };
            if let Some(patch) = id.and_then(|id| patches.get(id)) {
                fields.extend(patch.clone());
            }
        }
        _ => {}
    }
}

fn matches(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((head, tail)) => text.strip_prefix(head).is_some_and(|rest| {
            rest.char_indices().map(|(i, _)| i).chain([rest.len()]).any(|i| matches(tail, &rest[i..]))
        }),
    }
}

/// Break the connection without a response: the server closes it when the task of the connection ends this way.
/// `resume_unwind` does not call the panic hook, so nothing is printed.
fn disconnect() -> ! {
    std::panic::resume_unwind(Box::new("connection dropped on request"))
}

async fn intercept(State(mock): State<Arc<Mock>>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    let call = format!("{} {path}", request.method());
    let number = {
        let mut script = mock.script();
        script.requests_seen += 1;
        let number = script.requests_seen;
        if script.requests.len() == LOG_SIZE {
            script.requests.pop_front();
        }
        script.requests.push_back(Entry {
            number,
            time: db::rfc3339(db::now_ms()),
            method: request.method().to_string(),
            path,
            query: request.uri().query().map(Into::into),
            idempotency_key: request
                .headers()
                .get("idempotency-key")
                .map(|v| String::from_utf8_lossy(v.as_bytes()).into()),
            status: None,
        });
        number
    };
    let fault = mock.take_fault(&call);
    if let Some(delay) = fault.as_ref().and_then(|f| f.delay) {
        tokio::time::sleep(Duration::try_from_secs_f64(delay).unwrap_or_default()).await;
    }
    let drop = fault.as_ref().and_then(|f| f.drop);
    if drop == Some(When::Before) {
        mock.finish(number, None);
        disconnect();
    }
    let injected = fault.as_ref().and_then(|f| Some((f, StatusCode::from_u16(f.status?).ok()?)));
    let mut response = match injected {
        Some((f, status)) => problem(
            status,
            f.code.as_deref().unwrap_or("internal_error"),
            f.detail.as_deref().unwrap_or("Injected by the mock server"),
        ),
        None if request.uri().path() == "/api/v1/events" => patched_events(mock.clone(), next.run(request).await),
        None => patched(&mock, next.run(request).await).await,
    };
    if drop == Some(When::After) {
        mock.finish(number, None);
        disconnect();
    }
    if fault.is_some_and(|f| f.truncate) {
        response = truncated(response).await;
    }
    mock.finish(number, Some(response.status().as_u16()));
    response
}

async fn patched(mock: &Mock, response: Response) -> Response {
    // A downloaded file can also be JSON, but it has `Content-Disposition`.
    let headers = response.headers();
    let json = headers.get(header::CONTENT_TYPE).is_some_and(|t| t == "application/json")
        && !headers.contains_key(header::CONTENT_DISPOSITION);
    if !json || mock.script().patches.is_empty() {
        return response;
    }
    let (mut head, body) = response.into_parts();
    let data = match to_bytes(body, usize::MAX).await {
        Ok(data) => data,
        Err(e) => return internal(e),
    };
    let Ok(mut value) = serde_json::from_slice(&data) else { return Response::from_parts(head, data.into()) };
    apply(&mock.script().patches, &mut value);
    head.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(head, value.to_string().into())
}

/// The overrides in `/events`, or the stream would tell what the other answers do not.
fn patched_events(mock: Arc<Mock>, response: Response) -> Response {
    let (head, body) = response.into_parts();
    let events =
        body.into_data_stream().map(move |event| Ok::<_, axum::Error>(patched_event(&mock.script().patches, event?)));
    Response::from_parts(head, Body::from_stream(events))
}

/// One event, as the server writes it: its name, then its data in one line.
fn patched_event(patches: &HashMap<String, Fields>, event: Bytes) -> Bytes {
    let Some((name, data)) = std::str::from_utf8(&event).ok().and_then(|text| text.split_once("data: ")) else {
        return event;
    };
    let Ok(mut value) = serde_json::from_str(data) else { return event };
    apply(patches, &mut value);
    format!("{name}data: {value}\n\n").into()
}

async fn truncated(response: Response) -> Response {
    let (mut head, body) = response.into_parts();
    let data = match to_bytes(body, usize::MAX).await {
        Ok(data) => data,
        Err(e) => return internal(e),
    };
    head.headers.insert(header::CONTENT_LENGTH, data.len().into());
    let half = data.slice(..data.len() / 2);
    let parts = [Ok(half), Err(std::io::Error::other("truncated on request"))];
    Response::from_parts(head, Body::from_stream(futures_util::stream::iter(parts)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_patterns() {
        assert!(matches("POST /api/v1/runs", "POST /api/v1/runs"));
        assert!(!matches("POST /api/v1/runs", "POST /api/v1/runs/1"));
        assert!(matches("GET /api/v1/artifacts/*/content", "GET /api/v1/artifacts/art_1/content"));
        assert!(matches("*", "") && matches("* /api/*", "GET /api/v1/status") && !matches("*x", "GET /"));
    }

    #[test]
    fn patches_reach_nested_resources() {
        let patches = HashMap::from([("r".into(), Map::from_iter([("status".into(), json!("new"))]))]);
        let mut value = json!({ "batch_id": "b", "status": "old", "items": [{ "run": {
            "run_id": "r", "batch_id": "b", "status": "old", "artifacts": [{ "artifact_id": "a", "run_id": "r" }] } }] });
        apply(&patches, &mut value);
        assert_eq!((&value["status"], &value["items"][0]["run"]["status"]), (&json!("old"), &json!("new")));
        assert!(value["items"][0]["run"]["artifacts"][0].get("status").is_none());
        let event = patched_event(&patches, "event: run\ndata: {\"run_id\":\"r\"}\n\n".into());
        assert_eq!(event, "event: run\ndata: {\"run_id\":\"r\",\"status\":\"new\"}\n\n");
        assert_eq!(patched_event(&patches, ":\n\n".into()), ":\n\n");
    }
}
