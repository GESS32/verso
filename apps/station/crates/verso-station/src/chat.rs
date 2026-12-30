//! Chat: `/v1` requests go to the chat engine, for example Strata, in the format the client speaks: OpenAI chat
//! completions and responses, Anthropic messages. Nothing is translated: an engine that lacks a format says so itself.
//! Only documents are replaced with what is in them, when a tool reads them (documents.rs).
//! The client's token stays with Verso; the engine gets its own key, if it needs one. The answer is streamed as it
//! comes, so SSE works, and a client that goes away closes the connection to the engine, which then stops generating.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Extension, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::StreamExt as _;
use serde_json::{Map, Value, json};
use verso_api::Run;
use verso_api::manifest::{Executor, Manifest};

use crate::App;
use crate::db::{self, Finished};
use crate::documents::{self, Api};
use crate::executor::{fail, internal, is_away, lost};
use crate::http::{ApiError, Caller};

/// Requests carry images in base64; the files of one question go in a single request, so they share this limit.
pub(crate) const MAX_REQUEST: usize = 64 << 20;
/// How much of the answer's end the journal keeps to find the engine's `usage` there.
pub(crate) const USAGE_TAIL: usize = 64 << 10;

/// What the `/v1` journal keeps: nothing (`off`) or the metadata of every request (`metadata`, the default).
/// The question and the answer are never written; see the request journal in `docs/architecture.md`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RequestLog {
    Off,
    #[default]
    Metadata,
}

pub(crate) fn too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "request_too_large",
        format!("The request is larger than {} MiB", MAX_REQUEST >> 20),
    )
}

/// Where the chat engine listens, for example `http://127.0.0.1:8080`, and its own key.
#[derive(Clone)]
pub struct Engine {
    pub url: String,
    pub key: Option<String>,
    /// Whether the engine can call tools as OpenAI `tools`: llama.cpp needs a chat template that knows them, and an
    /// engine without them is never given the station's tools (`--chat-tools`, the loop of `X-Verso-Tools`).
    pub tools: bool,
}

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/models", get(forward))
        .route("/chat/completions", post(forward))
        .route("/responses", post(forward))
        .route("/messages", post(forward))
        .route("/messages/count_tokens", post(forward))
}

/// The routes that make the engine generate: each request is a row of the journal.
const GENERATE: [&str; 3] = ["/chat/completions", "/responses", "/messages"];

pub(crate) fn unavailable(detail: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "engine_unavailable", detail)
}

/// The body of a request, at most `MAX_REQUEST`.
async fn whole(body: Body) -> Result<Bytes, ApiError> {
    let (mut stream, mut whole) = (body.into_data_stream(), Vec::new());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "request_incomplete",
                "The request ended before the client sent its whole body",
            )
        })?;
        if whole.len() + chunk.len() > MAX_REQUEST {
            return Err(too_large());
        }
        whole.extend_from_slice(&chunk);
    }
    Ok(whole.into())
}

/// The first model of the engine's `/v1/models`, unless `asked` is one of them.
fn other_model<'a>(models: &'a Value, asked: &str) -> Option<&'a str> {
    let mut ids = models["data"].as_array()?.iter().filter_map(|m| m["id"].as_str());
    let first = ids.next()?;
    (first != asked && ids.all(|id| id != asked)).then_some(first)
}

/// The request with the model the engine serves, if it names one the engine does not have.
async fn for_loaded_model(app: &App, engine: &Engine, body: &[u8]) -> Option<Bytes> {
    let mut request: Value = serde_json::from_slice(body).ok()?;
    let mut ask = app.http.get(format!("{}/v1/models", engine.url)).timeout(Duration::from_secs(5));
    if let Some(key) = &engine.key {
        ask = ask.bearer_auth(key);
    }
    let models: Value = ask.send().await.ok()?.json().await.ok()?;
    let model = other_model(&models, request["model"].as_str()?)?.to_owned();
    request["model"] = json!(model);
    serde_json::to_vec(&request).ok().map(Bytes::from)
}

/// One request to the chat, from its arrival to the last byte of the answer.
struct Answering(Arc<App>);

impl Answering {
    fn new(app: &Arc<App>) -> Self {
        app.chats_open.fetch_add(1, Ordering::Relaxed);
        Self(app.clone())
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        self.0.chat_seen.store(crate::db::now_ms(), Ordering::Relaxed);
        self.0.chats_open.fetch_sub(1, Ordering::Relaxed);
    }
}

/// An automatic engine update waits for a quiet chat, and an answer may take longer than the quiet it asks for.
async fn forward(
    State(app): State<Arc<App>>,
    caller: Option<Extension<Caller>>,
    request: Request,
) -> Result<Response, ApiError> {
    let answering = Answering::new(&app);
    let response = answer(app, caller, request).await?;
    Ok(response.map(|body| {
        Body::from_stream(body.into_data_stream().inspect(move |_| {
            let _until_the_end = &answering;
        }))
    }))
}

async fn answer(app: Arc<App>, caller: Option<Extension<Caller>>, request: Request) -> Result<Response, ApiError> {
    let Some(engine) = &app.engines.chat else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "chat_disabled", "Chat is not set up on this server"));
    };
    // `X-Verso-Tools` asks for the tool loop of this station: the engine's tool calls are answered there and the
    // header itself is never passed on. The path alone decides, so a query string cannot take a request past it.
    let generates = GENERATE.contains(&request.uri().path());
    if generates && request.headers().contains_key("x-verso-tools") {
        if request.uri().path() != "/chat/completions" {
            // Passed over in silence, the client would believe that the model has the station's tools.
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_input",
                "X-Verso-Tools works only with /v1/chat/completions",
            ));
        }
        return crate::chat_loop::run(app, caller, request).await;
    }
    let (parts, body) = request.into_parts();
    let path = parts.uri.path_and_query().map_or("", |p| p.as_str());
    // A declared size over the limit is refused before the body is read; without one the stream below counts the bytes.
    if parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|n| n > MAX_REQUEST as u64)
    {
        return Err(too_large());
    }
    // The journal of an answer: fields the scan finds in the request, the end of the answer for `usage`,
    // and the row it writes when the request ends, however it ends.
    let journal = (app.request_log != RequestLog::Off && generates).then(|| Journal {
        app: app.clone(),
        device: caller.as_ref().and_then(|c| c.0.device_id()),
        client: client_name(&parts.headers),
        started: Instant::now(),
        scan: Arc::new(std::sync::Mutex::new(RequestScan::default())),
        tail: Arc::new(std::sync::Mutex::new(Tail::new(USAGE_TAIL))),
        done: AtomicBool::new(false),
    });
    // The whole request is read first: its documents may need reading, and it may be sent to the engine twice.
    let mut body = whole(body).await.inspect_err(|e| {
        let Some(journal) = &journal else { return };
        match e.status {
            StatusCode::PAYLOAD_TOO_LARGE => journal.finish_error("request_too_large"),
            _ => journal.finish(verso_api::RequestOutcome::Cancelled, None, None, Speed::default()),
        }
    })?;
    let scan = |body: &[u8]| {
        if let Some(journal) = &journal {
            let mut scan = journal.scan.lock().unwrap_or_else(|e| e.into_inner());
            *scan = RequestScan::default();
            scan.feed(body);
        }
    };
    scan(&body);
    if let Some(read) = crate::documents::replace(&app, parts.uri.path(), &body).await {
        body = read;
        scan(&body); // the pages that became pictures count as pictures
    }
    let send = async |body: Bytes| {
        let mut upstream = app.http.request(parts.method.clone(), format!("{}/v1{path}", engine.url)).body(body);
        for name in ["content-type", "accept", "anthropic-version", "anthropic-beta"] {
            if let Some(value) = parts.headers.get(name) {
                upstream = upstream.header(name, value);
            }
        }
        if let Some(key) = &engine.key {
            upstream = upstream.bearer_auth(key);
        }
        upstream.send().await.map_err(|e| {
            if let Some(journal) = &journal {
                journal.finish_error("engine_unavailable");
            }
            eprintln!("the chat engine does not answer: {e}");
            unavailable("The chat engine does not answer: it may be stopped or still loading")
        })
    };
    let mut answer = send(body.clone()).await?;
    // An agent remembers the model it started with; after a change of the preset the engine serves another one.
    if answer.status() == reqwest::StatusCode::NOT_FOUND
        && let Some(body) = for_loaded_model(&app, engine, &body).await
    {
        scan(&body);
        answer = send(body).await?;
    }
    if matches!(answer.status().as_u16(), 401 | 403) {
        // Passed on as is, it would look as if the client's own token were wrong.
        eprintln!("the chat engine refused the key: HTTP {}", answer.status());
        if let Some(journal) = &journal {
            journal.finish_error("engine_key_refused");
        }
        return Err(unavailable("The chat engine refused the server's key: see --chat-key-file"));
    }
    let status = answer.status();
    let mut response = Response::builder().status(status.as_u16());
    for name in [header::CONTENT_TYPE, header::CACHE_CONTROL] {
        if let Some(value) = answer.headers().get(&name) {
            response = response.header(name, value);
        }
    }
    let body = match journal {
        // The row is written after the last byte of the answer; a client that drops the stream mid-answer leaves it
        // to the `Journal`'s drop, which records the request as cancelled.
        Some(journal) => {
            let tail = journal.tail.clone();
            let feed_tail = tail.clone();
            let stream = answer
                .bytes_stream()
                .map(move |chunk| {
                    if let Ok(chunk) = &chunk {
                        feed_tail.lock().unwrap_or_else(|e| e.into_inner()).feed(chunk);
                    }
                    chunk
                })
                .chain(futures_util::stream::once(async move {
                    let (usage, speed) = (usage_of(&tail), speed_of(&tail));
                    let outcome = if status.is_success() {
                        verso_api::RequestOutcome::Ok
                    } else {
                        verso_api::RequestOutcome::Error
                    };
                    let detail = (!status.is_success()).then(|| status.as_u16().to_string());
                    journal.finish(outcome, detail, usage, speed);
                    Ok(Bytes::new())
                }));
            Body::from_stream(stream)
        }
        None => Body::from_stream(answer.bytes_stream()),
    };
    Ok(response.body(body).map_err(|e| unavailable(&e.to_string()))?.into_response())
}

/// The program behind a request, for the journal: the first product of its `User-Agent`, `pi` of
/// `pi/1.11.0 (darwin; arm64)`. The version and the system are left out: the journal tells who asks, not what it
/// runs on. The header is the client's own word, so only a short plain name is taken from it.
pub(crate) fn client_name(headers: &HeaderMap) -> Option<String> {
    let agent = headers.get(header::USER_AGENT)?.to_str().ok()?;
    let name = agent.split(['/', ' ', '(']).next()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    (!name.is_empty() && name.len() <= 40 && name.chars().all(plain)).then(|| name.to_owned())
}

/// The journal of one chat request.
pub(crate) struct Journal {
    pub(crate) app: Arc<App>,
    pub(crate) device: Option<String>,
    pub(crate) client: Option<String>,
    pub(crate) started: Instant,
    pub(crate) scan: Arc<std::sync::Mutex<RequestScan>>,
    pub(crate) tail: Arc<std::sync::Mutex<Tail>>,
    pub(crate) done: AtomicBool,
}

impl Journal {
    /// Record the request; only the first call writes, so the drop after a finished answer is silent.
    pub(crate) fn finish(
        &self,
        outcome: verso_api::RequestOutcome,
        detail: Option<String>,
        usage: Option<(u64, u64)>,
        speed: Speed,
    ) {
        if self.done.swap(true, Ordering::Relaxed) {
            return;
        }
        let scan = self.scan.lock().unwrap_or_else(|e| e.into_inner());
        self.app.db.log(db::NewRequest {
            device_id: self.device.clone(),
            client: self.client.clone(),
            model: scan.model.clone(),
            stream: scan.stream,
            images: scan.images,
            prompt_tokens: usage.map(|(p, _)| p),
            completion_tokens: usage.map(|(_, c)| c),
            speed,
            duration_ms: self.started.elapsed().as_millis() as u64,
            outcome,
            detail,
        });
    }

    pub(crate) fn finish_error(&self, code: &str) {
        self.finish(verso_api::RequestOutcome::Error, Some(code.into()), None, Speed::default());
    }
}

/// A request whose answer never came: the client dropped the stream, or the server failed on the way out.
impl Drop for Journal {
    fn drop(&mut self) {
        self.finish(verso_api::RequestOutcome::Cancelled, None, None, Speed::default());
    }
}

/// The start and the end of the answer, kept to find the engine's `usage` in them. A plain answer carries it, an
/// OpenAI stream the last chunk when the client asked for it with `stream_options.include_usage`, a responses stream
/// the last event. A messages stream tells the prompt tokens in its first event and the answer's in the last ones.
pub(crate) struct Tail {
    limit: usize,
    head: Vec<u8>,
    bytes: Vec<u8>,
}

/// How much of the answer's start is kept: the first event of a messages stream is far shorter.
const USAGE_HEAD: usize = 4 << 10;

impl Tail {
    pub(crate) fn new(limit: usize) -> Self {
        Self { limit, head: Vec::new(), bytes: Vec::new() }
    }

    pub(crate) fn feed(&mut self, chunk: &[u8]) {
        self.head.extend_from_slice(&chunk[..chunk.len().min(USAGE_HEAD - self.head.len())]);
        self.bytes.extend_from_slice(chunk);
        let extra = self.bytes.len().saturating_sub(self.limit);
        if extra > 0 {
            self.bytes.drain(..extra);
        }
    }
}

/// What the engine did for a request and how long it took, as (tokens, milliseconds) by its own clock.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Speed {
    /// The prompt, without what the cache already held.
    pub read: Option<(u64, f64)>,
    pub generated: Option<(u64, f64)>,
}

impl Speed {
    /// From the `timings` llama.cpp adds to an answer; other engines have none.
    pub(crate) fn of(timings: &Value) -> Self {
        let pair = |n: &str, ms: &str| {
            Some((timings[n].as_u64()?, timings[ms].as_f64().filter(|ms| ms.is_finite() && *ms >= 0.0)?))
        };
        Self { read: pair("prompt_n", "prompt_ms"), generated: pair("predicted_n", "predicted_ms") }
    }

    /// One more step of the same request.
    pub(crate) fn add(self, step: Self) -> Self {
        let sum = |a: Option<(u64, f64)>, b: Option<(u64, f64)>| match (a, b) {
            (Some(a), Some(b)) => Some((a.0.saturating_add(b.0), a.1 + b.1)),
            (a, b) => a.or(b),
        };
        Self { read: sum(self.read, step.read), generated: sum(self.generated, step.generated) }
    }
}

/// The speed of the answer: its last `timings`. llama.cpp may repeat them in every chunk, each with the totals so far.
fn speed_of(tail: &Arc<std::sync::Mutex<Tail>>) -> Speed {
    let tail = tail.lock().unwrap_or_else(|e| e.into_inner());
    objects(&tail.bytes, b"\"timings\"").last().map(|t| Speed::of(&t)).unwrap_or_default()
}

/// The prompt and completion tokens of the answer, when the engine reported both. The counts of a stream only grow,
/// so the largest of each is the final one.
pub(crate) fn usage_of(tail: &Arc<std::sync::Mutex<Tail>>) -> Option<(u64, u64)> {
    let tail = tail.lock().unwrap_or_else(|e| e.into_inner());
    let (mut prompt, mut completion) = (None, None);
    for usage in objects(&tail.head, USAGE).chain(objects(&tail.bytes, USAGE)) {
        let count = |key: &str| usage[key].as_u64();
        // Anthropic counts the cached part of the prompt apart from `input_tokens`; OpenAI includes it.
        let cached = ["cache_read_input_tokens", "cache_creation_input_tokens"].iter().filter_map(|k| count(k)).sum();
        prompt = prompt.max(count("prompt_tokens").or_else(|| Some(count("input_tokens")?.saturating_add(cached))));
        completion = completion.max(count("completion_tokens").or_else(|| count("output_tokens")));
    }
    Some((prompt?, completion?))
}

const USAGE: &[u8] = b"\"usage\"";

/// Every whole `"usage": {...}`, or another quoted `key`, in a piece of an answer. In the text of the answer the quotes are escaped, so a key
/// typed there does not match.
fn objects<'a>(bytes: &'a [u8], key: &'static [u8]) -> impl Iterator<Item = Value> + 'a {
    (0..bytes.len()).filter(move |&i| bytes[i..].starts_with(key)).filter_map(move |i| {
        let rest = bytes[i + key.len()..].trim_ascii_start().strip_prefix(b":")?;
        // the first value of what follows; the rest of the answer after it is not read
        serde_json::Deserializer::from_slice(rest).into_iter::<Value>().next()?.ok()
    })
}

/// The journal fields of a chat request, found while its body is forwarded, in any of the three formats. `model` and
/// `stream` count only at the top level: the schemas of the client's tools have properties with the same names.
/// A picture is told by the `type` of its part, not by an `image_url` key, for the same reason. Text in a string is
/// never a key. Bytes go one by one, so a chunk may cut the body anywhere.
#[derive(Default)]
pub(crate) struct RequestScan {
    model: Option<String>,
    stream: Option<bool>,
    images: u32,
    /// How many objects and arrays are open.
    depth: u32,
    in_string: bool,
    escaped: bool,
    /// The start of the current or last string, or the bare word being read as a value.
    text: Vec<u8>,
    /// The key whose value comes next, set by a colon.
    key: Option<Key>,
}

#[derive(Clone, Copy, PartialEq)]
enum Key {
    Model,
    Stream,
    Type,
    Other,
}

/// The `type` of a picture in messages, chat completions and responses.
const PICTURES: [&[u8]; 3] = [b"image", b"image_url", b"input_image"];

/// Only names are compared and kept, and they are short: a megabyte of base64 is not collected.
const MAX_NAME: usize = 256;

impl RequestScan {
    pub(crate) fn feed(&mut self, chunk: &[u8]) {
        for &b in chunk {
            if self.in_string {
                if self.escaped {
                    self.escaped = false;
                } else if b == b'\\' {
                    self.escaped = true;
                } else if b == b'"' {
                    self.in_string = false;
                    self.string_value();
                    continue;
                }
                if self.text.len() < MAX_NAME {
                    self.text.push(b);
                }
                continue;
            }
            match b {
                b'"' => {
                    self.in_string = true;
                    self.text.clear();
                }
                b':' => self.key = Some(self.key_name()),
                b'{' | b'[' => {
                    self.depth += 1;
                    self.key = None;
                }
                b',' | b'}' | b']' => {
                    if self.key == Some(Key::Stream) {
                        self.stream = match self.text.as_slice() {
                            b"true" => Some(true),
                            b"false" => Some(false),
                            _ => None,
                        };
                    }
                    self.key = None;
                    self.text.clear();
                    if b != b',' {
                        self.depth = self.depth.saturating_sub(1);
                    }
                }
                _ if b.is_ascii_alphabetic() && self.text.len() < MAX_NAME => self.text.push(b),
                _ => {}
            }
        }
    }

    /// The key before a colon.
    fn key_name(&mut self) -> Key {
        let key = match self.text.as_slice() {
            b"model" if self.depth == 1 => Key::Model,
            b"stream" if self.depth == 1 => Key::Stream,
            b"type" => Key::Type,
            _ => Key::Other,
        };
        self.text.clear();
        key
    }

    /// A string has ended: as the value of a key it is used at once, otherwise it may be the next key.
    fn string_value(&mut self) {
        match self.key.take() {
            Some(Key::Model) => self.model = Some(String::from_utf8_lossy(&self.text).into_owned()),
            Some(Key::Type) if PICTURES.contains(&self.text.as_slice()) => self.images += 1,
            None => return,
            _ => {}
        }
        self.text.clear();
    }
}

/// Answers longer than this are cut by the engine: reasoning counts too.
const MAX_TOKENS: u32 = 16384;
/// A text file sent along is at most this many bytes.
const MAX_TEXT: usize = 1 << 20;
/// A picture or PDF sent along is at most this many bytes: the whole file goes as base64 in the request.
const MAX_FILE: usize = 32 << 20;

/// A run of a `chat` tool: the question and its files go to the chat engine in one request; the answer is saved as
/// `answer.txt` and returned as `result.answer`, with the fields of a JSON answer when the tool asks for one.
pub async fn ask(app: &App, run: &Run, manifest: &Manifest, output: &Path) -> Result<Option<Value>, Finished> {
    let Executor::Chat { prompt, files, system, json, max_tokens } = &manifest.executor else {
        return Err(internal("not a chat tool"));
    };
    let engine = app.engines.chat.as_ref().ok_or_else(|| fail("tool_unavailable", "The server has no chat engine"))?;
    let (mut parts, mut total) = (vec![], 0u64);
    let mut sent = vec![];
    for (field, uploads) in manifest.files(&run.input).filter(|(f, _)| files.contains(&f.name)) {
        sent.extend(uploads.into_iter().map(|upload| (field.name.as_str(), upload)));
    }
    for (field, upload) in sent {
        let id = upload.to_owned();
        let name = app.db.call(move |c| db::upload_name(c, &id)).await.map_err(internal)?;
        let name = name.ok_or_else(|| fail("input_missing", "The uploaded file is no longer available"))?;
        // The size is checked from the metadata before the file is read: a huge picture would fill the memory as base64.
        let binary = picture_or_document(&name);
        let limit = if binary { MAX_FILE } else { MAX_TEXT };
        let size = tokio::fs::metadata(app.dirs.uploads.join(upload)).await.map_err(internal)?.len();
        if size > limit as u64 {
            let kind = if binary { "a picture or document" } else { "a text" };
            return Err(fail("tool_failed", format!("{field}: {kind} file is at most {} MiB", limit >> 20)));
        }
        total += size;
        if total > MAX_REQUEST as u64 {
            return Err(fail(
                "tool_failed",
                format!("{field}: the files together are at most {} MiB", MAX_REQUEST >> 20),
            ));
        }
        let data = tokio::fs::read(app.dirs.uploads.join(upload)).await.map_err(internal)?;
        parts.extend(attachment(app, field, &name, data).await?);
    }
    parts.push(json!({ "type": "text", "text": run.input[prompt].as_str().unwrap_or_default() }));
    let system = system.as_ref().and_then(|f| run.input[f].as_str()).filter(|t| !t.trim().is_empty());
    let messages: Vec<_> = system
        .map(|text| json!({ "role": "system", "content": text }))
        .into_iter()
        .chain([json!({ "role": "user", "content": parts })])
        .collect();

    let send = |request: reqwest::RequestBuilder| match &engine.key {
        Some(key) => request.bearer_auth(key),
        None => request,
    };
    let gone =
        |e: reqwest::Error| lost("tool_unavailable", format!("The chat engine does not answer: {}", e.without_url()));
    let models: Value = send(app.http.get(format!("{}/v1/models", engine.url)))
        .send()
        .await
        .map_err(gone)?
        .json()
        .await
        .map_err(gone)?;
    let model =
        models["data"][0]["id"].as_str().ok_or_else(|| lost("tool_unavailable", "The chat engine has no model"))?;
    let body = json!({ "model": model, "messages": messages, "max_tokens": max_tokens.unwrap_or(MAX_TOKENS), "stream": false });
    let response =
        send(app.http.post(format!("{}/v1/chat/completions", engine.url))).json(&body).send().await.map_err(gone)?;
    let status = response.status();
    let text = response.text().await.map_err(gone)?;
    if !status.is_success() {
        let detail: String = text.chars().take(500).collect();
        let end = if is_away(status) { lost } else { fail };
        return Err(end("tool_failed", format!("The chat engine refused the question: HTTP {status}: {detail}")));
    }
    let answer: Value = serde_json::from_str(&text)
        .map_err(|e| fail("tool_failed", format!("The chat engine answered not in JSON: {e}")))?;
    let content = answer["choices"][0]["message"]["content"].as_str().unwrap_or_default();
    // Reasoning that came inside the content.
    let content = after_thoughts(content);
    if content.is_empty() && answer["choices"][0]["finish_reason"] == "length" {
        let limit = max_tokens.unwrap_or(MAX_TOKENS);
        return Err(fail(
            "tool_failed",
            format!("The model spent all {limit} tokens on reasoning and gave no answer: ask for less at once"),
        ));
    }
    let mut result = json!({ "answer": content, "model": model });
    if json.as_ref().is_some_and(|f| run.input[f] == Value::Bool(true)) {
        let object = content
            .find('{')
            .zip(content.rfind('}'))
            .and_then(|(start, end)| serde_json::from_str::<Map<String, Value>>(&content[start..=end]).ok())
            .ok_or_else(|| {
                fail(
                    "tool_failed",
                    format!("The answer is not a JSON object: {}", content.chars().take(300).collect::<String>()),
                )
            })?;
        for (key, value) in object {
            result[key] = value;
        }
    }
    tokio::fs::write(output.join("answer.txt"), content).await.map_err(internal)?;
    Ok(Some(result))
}

/// The answer without the reasoning that came inside it; reasoning that was cut off has no answer after it.
fn after_thoughts(content: &str) -> &str {
    match content.rsplit_once("</think>") {
        Some((_, after)) => after.trim(),
        None if content.trim_start().starts_with("<think>") => "",
        None => content.trim(),
    }
}

const PDF: &str = "application/pdf";
const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

/// A picture, PDF or DOCX may be large, anything else goes to the question as text. The kind is told by the name,
/// before the file is read.
fn picture_or_document(name: &str) -> bool {
    let media = mime_guess::from_path(name).first_or_octet_stream();
    media.type_() == mime_guess::mime::IMAGE || [PDF, DOCX].contains(&media.essence_str())
}

/// A file as parts of the question: a picture as an image, a document as its text and page pictures. Without
/// `--chat-documents` a PDF goes as a file: some engines parse it. The size was checked by the caller before the file
/// was read.
async fn attachment(app: &App, field: &str, name: &str, data: Vec<u8>) -> Result<Vec<Value>, Finished> {
    let media = mime_guess::from_path(name).first_or_octet_stream();
    let inline = |data: &[u8]| format!("data:{};base64,{}", media.essence_str(), BASE64.encode(data));
    if media.type_() == mime_guess::mime::IMAGE {
        return Ok(vec![json!({ "type": "image_url", "image_url": { "url": inline(&data) } })]);
    }
    if media.essence_str() == PDF && app.documents.tool.is_none() {
        return Ok(vec![json!({ "type": "file", "file": { "filename": name, "file_data": inline(&data) } })]);
    }
    let read = documents::read(app, name, &data).await;
    let read = read.map_err(|e| fail("tool_failed", format!("{field}: not text or a picture, and {e}")))?;
    Ok(Api::Chat.parts(name, "", Ok(read)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_kinds_are_told_by_the_name() {
        for name in ["pic.png", "photo.JPG", "scan.pdf", "doc.PDF", "letter.docx"] {
            assert!(picture_or_document(name), "{name}");
        }
        for name in ["note.txt", "clip.mp4", "data.bin", "noext"] {
            assert!(!picture_or_document(name), "{name}");
        }
    }

    #[test]
    fn reasoning_is_no_answer() {
        assert_eq!(after_thoughts("<think>hmm</think>\n yes "), "yes");
        assert_eq!(after_thoughts(" yes "), "yes");
        assert_eq!(after_thoughts("<think>hmm, and then the tok"), "");
    }

    #[test]
    fn a_model_the_engine_does_not_have_is_told() {
        let models = json!({ "data": [{ "id": "new" }, { "id": "small" }] });
        assert_eq!(other_model(&models, "old"), Some("new"));
        for known in ["new", "small"] {
            assert_eq!(other_model(&models, known), None);
        }
        assert_eq!(other_model(&json!({ "data": [] }), "old"), None);
        assert_eq!(other_model(&json!("no"), "old"), None);
    }

    /// Feed the scan in pieces, as chunks of a body arrive.
    fn scan(pieces: &[&[u8]]) -> RequestScan {
        let mut scan = RequestScan::default();
        for piece in pieces {
            scan.feed(piece);
        }
        scan
    }

    #[test]
    fn a_program_is_named_without_its_version() {
        let name = |agent: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::USER_AGENT, agent.parse().unwrap());
            client_name(&headers)
        };
        assert_eq!(name("pi/1.11.0 (darwin; node/v26.15.1; arm64)").as_deref(), Some("pi"));
        assert_eq!(name("opencode/latest/2.5.1/cli").as_deref(), Some("opencode"));
        assert_eq!(name("Verso-iOS").as_deref(), Some("Verso-iOS"));
        for bad in ["", "/1.0", "<b>x</b>", &"a".repeat(41)] {
            assert_eq!(name(bad), None, "{bad}");
        }
        assert_eq!(client_name(&HeaderMap::new()), None);
    }

    #[test]
    fn the_scan_finds_the_journal_fields() {
        let body = br#"{"model":"test-model","stream":true,"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,iVBORw0KGgo="}},{"type":"text","text":"hi"}]}]}"#;
        let whole = scan(&[body]);
        assert_eq!(whole.model.as_deref(), Some("test-model"));
        assert_eq!(whole.stream, Some(true));
        assert_eq!(whole.images, 1);
        // A chunk may cut a key, a value or a quote anywhere.
        for cut in 1..body.len() {
            let split = scan(&[&body[..cut], &body[cut..]]);
            assert_eq!(
                (split.model.as_deref(), split.stream, split.images),
                (Some("test-model"), Some(true), 1),
                "cut {cut}"
            );
        }
    }

    #[test]
    fn keys_inside_answers_do_not_count() {
        // The question types the keys in its text; the engine's reasoning names a model.
        let found = scan(&[br#"{"messages":[{"role":"user","content":"tell me about \"model\" and \"image_url\" and \"stream\":true"}],"model":"m"}"#]);
        assert_eq!(found.model.as_deref(), Some("m"));
        assert_eq!(found.images, 0);
        assert_eq!(found.stream, None);
        // No stream at all, and false when the client says so.
        assert_eq!(scan(&[b"{\"model\":\"m\"}"]).stream, None);
        assert_eq!(scan(&[b"{ \"model\" : \"m\", \"stream\" : false } "]).stream, Some(false));
    }

    #[test]
    fn the_schemas_of_tools_do_not_change_the_journal() {
        // The tools of an agent have properties named like the fields of the request, and come after them.
        let body = br#"{"model":"test-model","stream":true,"tools":[{"name":"Agent","input_schema":{"type":"object","properties":{"model":{"type":"string","enum":["a","b"]},"stream":{"type":"boolean","default":false},"image_url":{"type":"string"}}}}],"metadata":{"model":"x","stream":false}}"#;
        for cut in 1..body.len() {
            let found = scan(&[&body[..cut], &body[cut..]]);
            assert_eq!(
                (found.model.as_deref(), found.stream, found.images),
                (Some("test-model"), Some(true), 0),
                "cut {cut}"
            );
        }
    }

    #[test]
    fn pictures_are_counted_in_every_format() {
        let messages = br#"{"messages":[{"role":"user","content":[{"type":"image","source":{"type":"base64","data":"aW1hZ2U="}},{"type":"text","text":"image"},{"type":"tool_result","content":[{"type":"image","source":{}}]}]}],"model":"m"}"#;
        let responses = br#"{"input":[{"role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,aQ=="},{"type":"input_text","text":"hi"}]}],"model":"m"}"#;
        for (body, images) in [(&messages[..], 2), (&responses[..], 1)] {
            for cut in 1..body.len() {
                let found = scan(&[&body[..cut], &body[cut..]]);
                assert_eq!((found.model.as_deref(), found.images), (Some("m"), images), "cut {cut}");
            }
        }
    }

    #[test]
    fn usage_is_taken_from_the_end_of_the_answer() {
        let tail = |text: &[u8]| {
            let tail = Arc::new(std::sync::Mutex::new(Tail::new(USAGE_TAIL)));
            tail.lock().unwrap().feed(text);
            tail
        };
        assert_eq!(
            usage_of(&tail(br#"{"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":34}}"#)),
            Some((12, 34))
        );
        // As Strata and OpenAI answer: objects inside, and more fields after.
        let nested = br#"{"usage": {"prompt_tokens": 16340, "completion_tokens": 166, "prompt_tokens_details":
            {"cached_tokens": 0}, "completion_tokens_details": {"reasoning_tokens": 158}}, "timings": {"cache_n": 0}}"#;
        assert_eq!(usage_of(&tail(nested)), Some((16340, 166)));
        assert_eq!(
            usage_of(&tail(br#"{"usage": {"completion_tokens": 1, "prompt_tokens_details": {}, "prompt_tokens": 2"#)),
            None
        );
        // A stream ends with the last chunk; only its tail is kept.
        let mut long = vec![b'x'; USAGE_TAIL];
        long.extend_from_slice(br#"data: {"usage":{"prompt_tokens":1,"completion_tokens":2}}"#);
        assert_eq!(usage_of(&tail(&long)), Some((1, 2)));
        assert_eq!(usage_of(&tail(b"data: {\"choices\":[]}")), None);
        // A nested object of details, chunks without the numbers, and the words typed in the answer.
        assert_eq!(
            usage_of(&tail(
                br#"data: {"usage":null} data: {"text":"\"usage\":{\"prompt_tokens\":9}","usage" : {"prompt_tokens":5,"prompt_tokens_details":{"cached_tokens":4},"completion_tokens":6}}"#
            )),
            Some((5, 6))
        );
    }

    #[test]
    fn the_speed_is_the_last_timings_of_the_answer() {
        let speed = |text: &[u8]| {
            let mut tail = Tail::new(USAGE_TAIL);
            text.chunks(7).for_each(|c| tail.feed(c));
            speed_of(&Arc::new(std::sync::Mutex::new(tail)))
        };
        let whole = Speed { read: Some((3074, 1275.6)), generated: Some((965, 9867.0)) };
        assert_eq!(
            speed(br#"data: {"timings":{"prompt_n":3074,"prompt_ms":1275.6,"predicted_n":1,"predicted_ms":9.5}}
                data: {"text":"\"timings\":{\"prompt_n\":1}","timings": {"cache_n":5,"prompt_n":3074,"prompt_ms":1275.6,"predicted_n":965,"predicted_ms":9867}} data: [DONE]"#),
            whole
        );
        // An engine without a clock, or with half of it; a time that is no time.
        assert_eq!(speed(br#"{"usage":{"prompt_tokens":1,"completion_tokens":2}}"#), Speed::default());
        assert_eq!(
            speed(br#"{"timings":{"prompt_n":7,"prompt_ms":-1,"predicted_n":2,"predicted_ms":null}}"#),
            Speed::default()
        );
        assert_eq!(whole.add(Speed::default()), whole);
        assert_eq!(Speed { read: whole.read, generated: None }.add(whole).read, Some((6148, 2551.2)));
    }

    #[test]
    fn usage_is_found_in_every_format() {
        let usage = |text: &[u8]| {
            let mut tail = Tail::new(USAGE_TAIL);
            text.chunks(7).for_each(|c| tail.feed(c));
            usage_of(&Arc::new(std::sync::Mutex::new(tail)))
        };
        assert_eq!(
            usage(br#"{"output":[],"usage":{"input_tokens":7,"input_tokens_details":{"cached_tokens":5},"output_tokens":8,"total_tokens":15}}"#),
            Some((7, 8))
        );
        // Messages: the prompt in the first event, its cached part apart, the answer in the last event; between them
        // more text than the kept end holds.
        let mut stream = br#"data: {"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":90,"output_tokens":1}}}"#.to_vec();
        stream.extend(std::iter::repeat_n(b'x', USAGE_TAIL * 2));
        assert_eq!(usage(&stream), Some((100, 1)), "a stream that broke off");
        stream.extend_from_slice(br#"data: {"type":"message_delta","delta":{},"usage":{"output_tokens":25}}"#);
        assert_eq!(usage(&stream), Some((100, 25)));
    }
}
