//! `verso mcp`: the MCP tools of the station on stdio, for an agent on this computer. The messages go to `POST /mcp`
//! as they are, but for the files: an agent has them here, by path, and the station knows only its own ids. The bridge
//! uploads what a call names by `path` and offers `save_file` for the results. A client gives a call up after a while,
//! so a file that takes longer goes on by itself, and the same call made again finds it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use futures_util::FutureExt as _;
use futures_util::future::{BoxFuture, Shared};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout_at};
use verso_api::{Artifact, BRIDGE_SAVE_FILE as SAVE_FILE, MODEL_FILE_NOTE, Me};

use crate::client::Client;
use crate::{Failure, create_directory, download, group_list, own_name, wants_directory};

/// How long a call may take before it is answered whatever goes on. Codex gives a call up after 60 s, and an abandoned
/// call cancels its run. VERSO_MCP_CALL_MS changes it (the end-to-end checks wait less).
fn call_time() -> Duration {
    let ms = std::env::var("VERSO_MCP_CALL_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(45_000);
    Duration::from_millis(ms)
}
/// A run made after a long upload is still waited for a little.
const LEAST_HOLD: Duration = Duration::from_secs(5);
/// How long a file that was sent serves the next call that names it; the station keeps it for a day.
const KEEP: Duration = Duration::from_secs(12 * 3600);
/// How long a failure nobody waited for is worth telling: it is told once, or a file that always fails late would be
/// sent for ever, but much later its cause may be gone.
const KEEP_FAILURE: Duration = Duration::from_secs(600);
/// How many files are sent at once: one call may name hundreds.
const SENDERS: usize = 4;
/// Before the instructions of the station: a client may show its model only their beginning.
const LOCAL_FILES: &str = "This computer is connected to a Verso station. For a file input of a tool give {\"path\": \
                           \"/absolute/path\"} of a file here; save_file puts a file of a result here. ";
/// In place of `MODEL_FILE_NOTE`.
const LOCAL_FILE_NOTE: &str = "A file for the tool: exactly one of \"path\", the absolute path of a file on this \
                               computer, or \"artifact_id\", the id of a file an earlier tool result made.";
/// How a tool refuses a file given in another way, as the station words it and as the agent must hear it.
const FILE_REFUSALS: [(&str, &str); 2] = [
    (r#"must be {"upload_id": "..."}"#, r#"must be {"path": "/absolute/path"} or {"artifact_id": "..."}"#),
    (
        r#"must be a list of files: [{"upload_id": "..."}]"#,
        r#"must be a list of files: [{"path": "/absolute/path"}] or [{"artifact_id": "..."}]"#,
    ),
];
/// After a result that made files.
const SAVE_HINT: &str = "The files are on the station: save_file puts one on this computer.";

/// One JSON-RPC message of stdin, sent on as it is.
#[derive(Debug, PartialEq)]
struct Message {
    /// The line itself: the server takes one message per request.
    body: String,
    /// The `id` as its JSON text, so an answer or a failure finds the request; `None` for a notification.
    id: Option<String>,
    /// The `method`, when the message has one.
    method: Option<String>,
    /// The `params.requestId` of a `notifications/cancelled`, as JSON text: the request it names is aborted.
    cancel_of: Option<String>,
}

/// What a line of stdin is: a message to forward, or a line that is not a JSON-RPC message at all.
#[derive(Debug, PartialEq)]
enum Line {
    Message(Message),
    Bad,
}

/// The answer to a line that is not a JSON-RPC message, with the code the server uses for one it cannot parse.
fn bad_line() -> Value {
    json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "verso: not a JSON-RPC message" } })
}

/// A request that failed, as a JSON-RPC error with its own id.
fn error_line(id: &str, why: &str) -> Value {
    let id = serde_json::from_str(id).unwrap_or(Value::Null);
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": format!("verso: {why}") } })
}

/// Split one line of stdin: its id and method as JSON text, and the request a cancellation names.
fn parse_line(line: &str) -> Line {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Line::Bad;
    };
    let Some(map) = value.as_object() else {
        return Line::Bad;
    };
    let cancelling = map.get("method").and_then(Value::as_str) == Some("notifications/cancelled");
    let cancel_of =
        cancelling.then(|| map.get("params").and_then(|p| p.get("requestId"))).flatten().map(Value::to_string);
    let id = map.get("id").map(Value::to_string);
    let method = map.get("method").and_then(Value::as_str).map(str::to_owned);
    Line::Message(Message { body: line.to_owned(), id, method, cancel_of })
}

/// A file on its way, or its outcome: it goes on when the call that began it is over, and any call may wait for it.
type Transfer<T> = Shared<BoxFuture<'static, Result<T, String>>>;
/// The transfers under way or done, with the time each began.
type Transfers<K, T> = Mutex<HashMap<K, (Instant, Transfer<T>)>>;

/// What a transfer came to, if it is over. `Shared::peek` knows only of one that somebody waited for.
fn outcome<T: Clone>(transfer: &Transfer<T>) -> Option<Result<T, String>> {
    transfer.clone().now_or_never()
}

fn begin<T: Clone + Send + 'static>(work: impl Future<Output = Result<T, String>> + Send + 'static) -> Transfer<T> {
    let task = tokio::spawn(work);
    async move { task.await.unwrap_or_else(|e| Err(e.to_string())) }.boxed().shared()
}

/// A file as it was sent: an edited one is sent again.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Sent {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
}

/// What one `verso mcp` holds between the messages.
struct Bridge {
    client: Arc<Client>,
    path: String,
    /// The profile the user named: a command the agent is told of must go to the same station.
    profile: Option<String>,
    stdout: tokio::sync::Mutex<tokio::io::Stdout>,
    /// The inputs of the station's tools by name, as the station declares them.
    inputs: Mutex<HashMap<String, Value>>,
    uploads: Transfers<Sent, String>,
    senders: Arc<Semaphore>,
    /// The files being saved, by artifact and the path given.
    saves: Transfers<(String, PathBuf), Value>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// `verso mcp`: an agent speaks JSON-RPC on stdin and stdout, and every message goes to `POST /mcp` with the
/// token and the pinned key of the profile, so the agent needs neither curl nor a token. A `tools/call` may take
/// long, so each message runs on its own task while the agent goes on sending `ping` or a cancellation.
pub async fn serve(client: Client, groups: Option<&str>, profile: Option<&str>) -> Result<(), Failure> {
    let path = mcp_path(groups)?;
    // The token is checked before the bridge starts: a refusal then shows at once in `claude mcp list`, instead of
    // every request being answered with an error line of -32000.
    match client.get::<Me>(&["me"], &[]).await {
        Ok(_) => {}
        Err(f) if f.exit == 4 => return Err(f),
        Err(f) => eprintln!("verso: {}; going on, requests will be tried anyway", f.message),
    }
    let bridge = Arc::new(Bridge {
        client: Arc::new(client),
        path,
        profile: profile.map(str::to_owned),
        stdout: tokio::sync::Mutex::new(tokio::io::stdout()),
        inputs: Mutex::default(),
        uploads: Mutex::default(),
        senders: Arc::new(Semaphore::new(SENDERS)),
        saves: Mutex::default(),
    });
    // The requests still running, by their id, so a cancellation finds the task to abort.
    let mut in_flight: HashMap<String, tokio::task::AbortHandle> = HashMap::new();
    let mut started: Vec<tokio::task::JoinHandle<()>> = vec![];
    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await.map_err(Failure::from)? {
        if line.trim().is_empty() {
            continue;
        }
        // Requests that ended are dropped, so neither the map nor the list of tasks grows over a long session.
        in_flight.retain(|_, handle| !handle.is_finished());
        started.retain(|t| !t.is_finished());
        let Line::Message(message) = parse_line(&line) else {
            bridge.answer(&bad_line()).await;
            continue;
        };
        if let Some(target) = &message.cancel_of {
            // Aborting drops the request, and the server then cancels the run that call was carrying.
            if let Some(task) = in_flight.remove(target) {
                task.abort();
            }
        }
        let id = message.id.clone();
        let bridge = Arc::clone(&bridge);
        let task = tokio::spawn(async move { bridge.forward(message).await });
        let handle = task.abort_handle();
        started.push(task);
        if let Some(id) = id {
            in_flight.insert(id, handle);
        }
    }
    // Every request left answers on its own task; one that was aborted answers nothing.
    for task in started {
        let _ = task.await;
    }
    Ok(())
}

impl Bridge {
    /// One message to the server: its answer as one line, and a failure as an error line for a request. A call is
    /// first given the files it names here, and the answers say what this computer adds to the station.
    async fn forward(&self, message: Message) {
        let method = message.method.as_deref().unwrap_or_default();
        if method == "tools/call"
            && let Some(id) = &message.id
        {
            return self.call(&message, id).await;
        }
        match self.send(&self.path, message.body.clone()).await {
            Ok(None) => {}
            Ok(Some(mut value)) => {
                if let Some(result) = value.get_mut("result") {
                    if method == "tools/list" {
                        self.learn(result);
                    }
                    localize(method, result, self.profile.as_deref());
                }
                self.answer(&value).await;
            }
            Err(why) => self.fail(&message, why).await,
        }
    }

    /// One `tools/call`, answered within `call_time` and a little.
    async fn call(&self, message: &Message, id: &str) {
        let end = Instant::now() + call_time();
        let mut request: Value = serde_json::from_str(&message.body).unwrap_or_default();
        let name = request.pointer("/params/name").and_then(Value::as_str).unwrap_or_default().to_owned();
        let mut nothing = Value::Null;
        let args = request.pointer_mut("/params/arguments").unwrap_or(&mut nothing);
        if name == SAVE_FILE {
            let saved = self.save(args, end).await;
            return self.answer(&tool_answer(id, saved.map(|v| v.to_string()))).await;
        }
        // A tool the station does not offer has no files to send: its refusal is the answer.
        let sent = match self.inputs(&name).await {
            Some(schema) => self.send_files(&schema, args, end).await,
            None => Ok(Some(vec![])),
        };
        let sent = match sent {
            Ok(Some(sent)) => sent,
            Ok(None) => return self.answer(&tool_answer(id, Ok(waits("sending", SENDING)))).await,
            Err(why) => return self.answer(&tool_answer(id, Err(why))).await,
        };
        let hold = end.saturating_duration_since(Instant::now()).max(LEAST_HOLD.min(call_time()));
        match self.send(&with_hold(&self.path, hold), request.to_string()).await {
            Ok(Some(mut value)) => {
                if let Some(result) = value.get_mut("result") {
                    // Wrong arguments made no run, and the files wait for the corrected call; any other answer may
                    // have used them or not know them.
                    if !refused_arguments(result) {
                        let mut uploads = locked(&self.uploads);
                        sent.iter().for_each(|file| drop(uploads.remove(file)));
                    }
                    localize("tools/call", result, self.profile.as_deref());
                }
                self.answer(&value).await;
            }
            Ok(None) => self.fail(message, "the station answered nothing".into()).await,
            Err(why) => self.fail(message, why).await,
        }
    }

    /// `POST /mcp`: the JSON-RPC message it answers with, `None` for a notification, which is answered with no body.
    async fn send(&self, path: &str, body: String) -> Result<Option<Value>, String> {
        let response = self.client.raw(Method::POST, path, Some(body.into_bytes())).await.map_err(|f| f.message)?;
        let bytes = response.bytes().await.map_err(|e| format!("the answer was lost: {e}"))?;
        if bytes.is_empty() {
            return Ok(None);
        }
        // Without this a request that has an id is left waiting for an answer that never comes.
        serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("the station answered no JSON-RPC message: {e}"))
    }

    /// Remember what the tools take, before the declarations are changed for the agent.
    fn learn(&self, result: &Value) {
        let tools = result["tools"].as_array().into_iter().flatten();
        let named = tools.filter_map(|t| Some((t["name"].as_str()?.to_owned(), t["inputSchema"].clone())));
        *locked(&self.inputs) = named.collect();
    }

    /// The inputs of a tool. A name that is not known yet is looked for in a fresh list: the agent may keep an older
    /// one, or have asked for none.
    async fn inputs(&self, name: &str) -> Option<Value> {
        let known = locked(&self.inputs).get(name).cloned();
        if known.is_some() {
            return known;
        }
        let list = json!({ "jsonrpc": "2.0", "id": 0, "method": "tools/list" }).to_string();
        let answer = self.send(&self.path, list).await.ok().flatten()?;
        self.learn(&answer["result"]);
        locked(&self.inputs).get(name).cloned()
    }

    /// Send the files a call names by their paths and put the ids of the uploads in their place. `None` when they
    /// are not all there at `end`: they go on, and the next call that names them finds them.
    async fn send_files(&self, schema: &Value, args: &mut Value, end: Instant) -> Result<Option<Vec<Sent>>, String> {
        let mut files = vec![];
        file_values(schema, args, &mut files);
        let mut named = vec![];
        for file in files {
            if let Some(path) = local_path(file)? {
                named.push((file, path));
            }
        }
        // Every path is looked at before the first byte is sent.
        let mut going = vec![];
        for (file, path) in named {
            let meta = std::fs::metadata(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            if !meta.is_file() {
                return Err(format!("not a file: {}", path.display()));
            }
            going.push((file, Sent { size: meta.len(), modified: meta.modified().ok(), path }));
        }
        let mut transfers = vec![];
        for (file, key) in going {
            let transfer = self.upload(&key);
            transfers.push((file, key, transfer));
        }
        let mut sent = vec![];
        for (file, key, transfer) in transfers {
            match timeout_at(end, transfer).await {
                Err(_) => return Ok(None),
                Ok(Ok(upload_id)) => *file = json!({ "upload_id": upload_id }),
                Ok(Err(why)) => {
                    locked(&self.uploads).remove(&key);
                    return Err(why);
                }
            }
            sent.push(key);
        }
        Ok(Some(sent))
    }

    /// The upload of a file: the one under way or done, or a new one.
    fn upload(&self, file: &Sent) -> Transfer<String> {
        let mut uploads = locked(&self.uploads);
        uploads.retain(|_, (begun, transfer)| {
            begun.elapsed() < if matches!(outcome(transfer), Some(Err(_))) { KEEP_FAILURE } else { KEEP }
        });
        let (_, transfer) = uploads.entry(file.clone()).or_insert_with(|| {
            let (client, path) = (self.client.clone(), file.path.clone());
            let senders = self.senders.clone();
            let work = async move {
                let _turn = senders.acquire().await.map_err(|e| e.to_string())?;
                client.upload(&path).await.map(|u| u.upload_id).map_err(|f| f.message)
            };
            (Instant::now(), begin(work))
        });
        transfer.clone()
    }

    /// The tool of the bridge itself: a file of a result, written to this computer. It never replaces a file.
    async fn save(&self, args: &Value, end: Instant) -> Result<Value, String> {
        let field = |name: &str| {
            let value = args[name].as_str().filter(|v| !v.trim().is_empty());
            value.ok_or_else(|| format!("Invalid arguments: {name} is required"))
        };
        let key = (field("artifact_id")?.to_owned(), absolute(field("path")?)?);
        let transfer = {
            let mut saves = locked(&self.saves);
            // The outcome of a call nobody waited for is told only while the file is still there.
            let there = |v: &Value| v["saved"].as_str().is_some_and(|p| Path::new(p).exists());
            saves.retain(|_, (begun, transfer)| match outcome(transfer) {
                None => true,
                Some(Ok(saved)) => there(&saved),
                Some(Err(_)) => begun.elapsed() < KEEP_FAILURE,
            });
            let new = || (Instant::now(), begin(save_file(self.client.clone(), key.0.clone(), key.1.clone())));
            saves.entry(key.clone()).or_insert_with(new).1.clone()
        };
        match timeout_at(end, transfer).await {
            Err(_) => Ok(serde_json::from_str(&waits("saving", SAVING)).unwrap_or_default()),
            Ok(done) => {
                // Told once: a later call with the same arguments is about the file as it is then.
                locked(&self.saves).remove(&key);
                done
            }
        }
    }

    /// A failure of a request is told to the agent; one that has no id leaves a line on stderr only.
    async fn fail(&self, message: &Message, why: String) {
        match &message.id {
            Some(id) => self.answer(&error_line(id, &why)).await,
            None => eprintln!("verso: {why}"),
        }
    }

    /// One line on stdout: compact JSON, a newline, a flush. Every task writes through this one lock, and diagnostics
    /// go to stderr, so nothing but JSON-RPC reaches the agent.
    async fn answer(&self, value: &Value) {
        let Ok(text) = serde_json::to_string(value) else {
            return;
        };
        let mut out = self.stdout.lock().await;
        if out.write_all(format!("{text}\n").as_bytes()).await.is_err() {
            return;
        }
        let _ = out.flush().await;
    }
}

/// Told when a file is not there yet at the end of a call.
const SENDING: &str = "The files are still being sent to the station, and no run was made yet. Make the same call again: \
                       it goes on from there.";
const SAVING: &str = "The file is still being saved. Call save_file again with the same arguments to learn when it is \
                      there.";

fn waits(status: &str, note: &str) -> String {
    json!({ "status": status, "note": note }).to_string()
}

/// Whether the station refused a call for its arguments, before any run was made.
fn refused_arguments(result: &Value) -> bool {
    result["isError"] == true
        && result["content"][0]["text"].as_str().is_some_and(|text| text.starts_with("Invalid arguments"))
}

/// The path of a call that the station may hold for `hold`.
fn with_hold(path: &str, hold: Duration) -> String {
    format!("{path}{}hold={}", if path.contains('?') { '&' } else { '?' }, hold.as_secs().max(1))
}

/// The answer of a tool call that the bridge gives by itself.
fn tool_answer(id: &str, answer: Result<String, String>) -> Value {
    let id = serde_json::from_str(id).unwrap_or(Value::Null);
    let failed = answer.is_err();
    let text = answer.unwrap_or_else(|why| why);
    let result = json!({ "content": [{ "type": "text", "text": text }], "isError": failed });
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// Whether a declared input is one file: an object with either of the two ids.
fn takes_file(field: &Value) -> bool {
    let ids = &field["properties"];
    ids["artifact_id"].is_object() && ids["upload_id"].is_object()
}

/// The values a call gives to the file inputs of its tool, those of each run in `items` too. By the declaration and not
/// by their looks: a tool may have an input named `path`, or files named `items`.
fn file_values<'a>(schema: &Value, args: &'a mut Value, out: &mut Vec<&'a mut Value>) {
    let Some(args) = args.as_object_mut() else { return };
    for (name, value) in args {
        let field = &schema["properties"][name.as_str()];
        if takes_file(field) {
            out.push(value);
        } else if takes_file(&field["items"]) {
            out.extend(value.as_array_mut().into_iter().flatten());
        } else if name == "items" && field["items"]["type"] == "object" {
            value.as_array_mut().into_iter().flatten().for_each(|run| file_values(schema, run, out));
        }
    }
}

/// The path a file input is given by, also as plain text; `None` leaves the value to the station.
fn local_path(value: &Value) -> Result<Option<PathBuf>, String> {
    match value {
        Value::String(path) => absolute(path).map(Some),
        Value::Object(map) if map.len() == 1 => map.get("path").and_then(Value::as_str).map(absolute).transpose(),
        _ => Ok(None),
    }
}

/// A path as an agent must give it: the bridge runs in a directory of its own, so a relative one could mean another
/// file than the agent has in mind.
fn absolute(path: &str) -> Result<PathBuf, String> {
    match Path::new(path) {
        path if path.is_absolute() => Ok(path.to_owned()),
        _ => Err(format!("{path} is not an absolute path")),
    }
}

/// Write a file of a result to `path`, or under its own name into that directory.
async fn save_file(client: Arc<Client>, artifact_id: String, path: PathBuf) -> Result<Value, String> {
    let said = |f: Failure| f.message;
    let artifact: Artifact = client.get(&["artifacts", &artifact_id], &[]).await.map_err(said)?;
    let path = match wants_directory(&path) {
        true => path.join(own_name(&artifact)),
        false => path,
    };
    let taken =
        || path.symlink_metadata().is_ok().then(|| format!("{} already exists: give another path", path.display()));
    if let Some(why) = taken() {
        return Err(why);
    }
    if let Some(dir) = path.parent() {
        create_directory(dir).map_err(said)?;
    }
    // The name may be taken while the file comes: then too nothing is replaced.
    let saved = download(&client, &artifact_id, &path, false, Some(artifact.size)).await;
    let size = saved.map_err(|f| taken().unwrap_or(f.message))?;
    Ok(json!({ "saved": path, "size": size }))
}

/// Adapt the result of a method to what the bridge adds: files are given and saved by their paths here.
fn localize(method: &str, result: &mut Value, profile: Option<&str>) {
    match method {
        "initialize" => {
            if let Some(text) = result.get("instructions").and_then(Value::as_str) {
                result["instructions"] = json!(format!("{LOCAL_FILES}{text}"));
            }
        }
        "tools/list" => {
            if let Some(tools) = result.get_mut("tools").and_then(Value::as_array_mut) {
                tools.iter_mut().for_each(localize_schema);
                tools.push(save_file_tool());
            }
        }
        "tools/call" => {
            let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) else { return };
            // The links have no address an agent could open, and the text already lists the files.
            let before = content.len();
            content.retain(|part| part["type"] != "resource_link");
            if content.len() < before {
                content.push(json!({ "type": "text", "text": SAVE_HINT }));
            }
            let failed = result["isError"] == true;
            for part in result["content"].as_array_mut().into_iter().flatten() {
                if let Some(Value::String(text)) = part.get_mut("text") {
                    *text = local_answer(text, failed, profile);
                }
            }
        }
        _ => {}
    }
}

/// The words of an answer as they are true here: how a file is given, and the command that allows a run, which must go
/// to the station of this bridge.
fn local_answer(text: &str, failed: bool, profile: Option<&str>) -> String {
    let mut text = text.to_owned();
    if failed {
        for (from, to) in FILE_REFUSALS {
            text = text.replace(from, to);
        }
    }
    // Any other name would need quotes, which the text, JSON itself, cannot take as they are.
    let plain = |name: &&str| name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if let Some(name) = profile.filter(plain) {
        for work in ["runs", "batches"] {
            let command = format!("{work} allow-engine-switch");
            text = text.replace(&format!("`verso {command}"), &format!("`verso --profile {name} {command}"));
        }
    }
    text
}

/// The declaration of a tool, at any depth: a file field takes a path in place of an upload, and the texts say so.
fn localize_schema(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Object(properties)) = map.get_mut("properties")
                && properties.contains_key("artifact_id")
                && properties.remove("upload_id").is_some()
            {
                let path = json!({ "type": "string", "description": "The absolute path of a file on this computer." });
                properties.insert("path".into(), path);
            }
            for (name, value) in map {
                match value {
                    Value::String(text) if name == "description" => *text = local_words(text),
                    value => localize_schema(value),
                }
            }
        }
        Value::Array(values) => values.iter_mut().for_each(localize_schema),
        _ => {}
    }
}

/// Packages describe a file the way the chat of the station names one: an attachment of the chat.
fn local_words(text: &str) -> String {
    const ATTACHED: &str = r#"{"upload_id": "attachment:1"}"#;
    const PATH: &str = r#"{"path": "/absolute/path"}"#;
    let here = format!("{PATH} for a file on this computer");
    text.replace(MODEL_FILE_NOTE, LOCAL_FILE_NOTE)
        .replace(&format!("{ATTACHED} for a file the user attached"), &here)
        .replace(&format!("{ATTACHED} for an attached file"), &here)
        .replace(ATTACHED, PATH)
}

fn save_file_tool() -> Value {
    json!({
        "name": SAVE_FILE,
        "title": "Save file",
        "description": "Saves a file of a tool result (its artifact_id) from the station to this computer and answers \
                        with its path. Call it for every file the user should get, or that you want to look at.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "artifact_id": { "type": "string", "minLength": 1 },
                "path": {
                    "type": "string", "minLength": 1,
                    "description": "An absolute path: a new file name, or a directory, where the file keeps its own \
                                    name (end a directory that is not there yet with /). Nothing is overwritten.",
                },
            },
            "required": ["artifact_id", "path"],
            "additionalProperties": false,
        },
        "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
    })
}

/// The path of the stdio bridge. `--groups` goes into the URL as it is.
fn mcp_path(groups: Option<&str>) -> Result<String, Failure> {
    let Some(groups) = groups else { return Ok("/mcp".to_owned()) };
    group_list(groups, "--groups")?;
    Ok(format!("/mcp?groups={groups}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mcp_bridge_reads_one_line() {
        let request = r#"{"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "web_search"}}"#;
        assert_eq!(
            parse_line(request),
            Line::Message(Message {
                body: request.into(),
                id: Some("7".into()),
                method: Some("tools/call".into()),
                cancel_of: None,
            })
        );
        let notify = r#"{"jsonrpc": "2.0", "method": "notifications/initialized"}"#;
        assert_eq!(
            parse_line(notify),
            Line::Message(Message {
                body: notify.into(),
                id: None,
                method: Some("notifications/initialized".into()),
                cancel_of: None,
            })
        );
        let cancelled = r#"{"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 7}}"#;
        let Line::Message(message) = parse_line(cancelled) else {
            panic!("a cancellation is a message, and it is still forwarded");
        };
        assert_eq!(message.id, None);
        assert_eq!(message.method.as_deref(), Some("notifications/cancelled"));
        assert_eq!(message.cancel_of.as_deref(), Some("7"));
        // A string id keeps its quotes, so the answer and the request carry the same id.
        let named = r#"{"jsonrpc": "2.0", "id": "a", "method": "ping"}"#;
        assert_eq!(
            parse_line(named),
            Line::Message(Message {
                body: named.into(),
                id: Some("\"a\"".into()),
                method: Some("ping".into()),
                cancel_of: None,
            })
        );
        for bad in ["not json", "", "[1, 2]", "null"] {
            assert_eq!(parse_line(bad), Line::Bad, "{bad}");
        }
        assert_eq!(bad_line()["id"], Value::Null);
        assert_eq!(bad_line()["error"], json!({ "code": -32700, "message": "verso: not a JSON-RPC message" }));
        assert_eq!(error_line("7", "no")["id"], json!(7));
        assert_eq!(error_line("7", "no")["error"]["message"], json!("verso: no"));
        assert_eq!(error_line("7", "no")["error"]["code"], json!(-32000));
    }

    #[test]
    fn the_mcp_groups_stay_out_of_the_url() {
        assert_eq!(mcp_path(None).unwrap(), "/mcp");
        assert_eq!(mcp_path(Some("web,station")).unwrap(), "/mcp?groups=web,station");
        let bad = ["bad group", "web ", "web;x", "WEB", ""];
        for bad in bad {
            assert_eq!(mcp_path(Some(bad)).unwrap_err().exit, 2, "{bad}");
        }
    }

    #[test]
    fn a_call_names_files_of_this_computer_by_path() {
        let file = json!({ "properties": { "artifact_id": {}, "upload_id": {} } });
        let mut schema = json!({ "properties": {
            "path": { "type": "string" }, "image": file, "clips": { "type": "array", "items": file },
            "items": { "type": "array", "items": { "type": "object" } },
        } });
        let paths = |schema: &Value, mut args: Value| {
            let mut files = vec![];
            file_values(schema, &mut args, &mut files);
            let given = files.iter().map(|f| local_path(f).unwrap()).collect::<Vec<_>>();
            given.into_iter().map(|p| p.map(|p| p.display().to_string())).collect::<Vec<_>>()
        };
        let some = |path: &str| Some(path.to_owned());
        let args = json!({
            "clips": [{ "path": "/b.mp4" }, { "artifact_id": "art_1" }],
            "image": { "path": "/a.png" },
            "items": [{ "image": "/d.png", "path": "an input" }, { "path": "an input again" }],
            "path": "an input of this name",
            "unknown": { "path": "/c" },
        });
        let mut found = paths(&schema, args);
        found.sort();
        assert_eq!(found, [None, some("/a.png"), some("/b.mp4"), some("/d.png")]);
        // A tool may name its own files so.
        schema["properties"]["items"] = json!({ "type": "array", "items": file });
        assert_eq!(paths(&schema, json!({ "items": [{ "path": "/e.png" }] })), [some("/e.png")]);
        assert!(paths(&schema, json!("no object")).is_empty());
        assert_eq!(local_path(&json!("a.png")).unwrap_err(), "a.png is not an absolute path");
        assert_eq!(local_path(&json!({ "path": "/a", "more": 1 })).unwrap(), None);
    }

    #[tokio::test]
    async fn a_transfer_outlives_the_call_that_began_it() {
        let (done, wait) = tokio::sync::oneshot::channel::<()>();
        let transfer = begin(async move { wait.await.map(|()| "up_1".to_owned()).map_err(|e| e.to_string()) });
        let soon = || Instant::now() + Duration::from_millis(20);
        assert!(timeout_at(soon(), transfer.clone()).await.is_err(), "the call ends, the file goes on");
        assert_eq!(outcome(&transfer), None);
        done.send(()).unwrap();
        while outcome(&transfer).is_none() {
            tokio::task::yield_now().await;
        }
        assert_eq!(transfer.clone().await, Ok("up_1".to_owned()));
        // One that is there is told even when no time is left.
        assert_eq!(timeout_at(Instant::now(), transfer).await, Ok(Ok("up_1".to_owned())));
    }

    #[test]
    fn an_answer_is_true_on_this_computer() {
        let refusal = r#"Invalid arguments: media: must be {"upload_id": "..."}"#;
        let mut result = json!({ "isError": true, "content": [{ "type": "text", "text": refusal }] });
        assert!(refused_arguments(&result));
        localize("tools/call", &mut result, None);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(text, r#"Invalid arguments: media: must be {"path": "/absolute/path"} or {"artifact_id": "..."}"#);
        let note = "run `verso runs allow-engine-switch RUN_ID` (`verso batches allow-engine-switch BATCH_ID`)";
        assert_eq!(local_answer(note, false, None), note);
        assert_eq!(local_answer(note, false, Some("a b")), note);
        assert_eq!(
            local_answer(note, false, Some("agent")),
            "run `verso --profile agent runs allow-engine-switch RUN_ID` \
             (`verso --profile agent batches allow-engine-switch BATCH_ID`)"
        );
    }

    #[test]
    fn a_tool_is_declared_with_paths() {
        let mut result = json!({ "tools": [{
            "name": "edit_image",
            "description": r#"The picture is {"artifact_id"} or {"upload_id": "attachment:1"} for a file the user attached. Slow"#,
            "inputSchema": { "type": "object", "properties": {
                "image": {
                    "description": format!("The picture. {MODEL_FILE_NOTE}"),
                    "maxProperties": 1,
                    "properties": { "artifact_id": { "type": "string" }, "upload_id": { "type": "string" } },
                },
                "prompt": { "type": "string" },
            } },
        }] });
        localize("tools/list", &mut result, None);
        let tool = &result["tools"][0];
        assert_eq!(
            tool["description"],
            r#"The picture is {"artifact_id"} or {"path": "/absolute/path"} for a file on this computer. Slow"#
        );
        let image = &tool["inputSchema"]["properties"]["image"];
        assert_eq!(image["description"], format!("The picture. {LOCAL_FILE_NOTE}"));
        assert!(image["properties"]["upload_id"].is_null() && image["properties"]["path"].is_object(), "{image}");
        assert_eq!(result["tools"][1]["name"], SAVE_FILE);
        assert!(!result.to_string().contains("upload_id"), "{result}");
    }

    #[test]
    fn an_agent_gets_no_links_it_cannot_open() {
        let mut result = json!({ "isError": false, "content": [
            { "type": "text", "text": "{}" }, { "type": "resource_link", "uri": "/api/v1/artifacts/art_1/content" },
        ] });
        localize("tools/call", &mut result, None);
        assert_eq!(result["content"][1], json!({ "type": "text", "text": SAVE_HINT }));
        let mut plain = json!({ "content": [{ "type": "text", "text": "{}" }] });
        localize("tools/call", &mut plain, None);
        assert_eq!(plain["content"].as_array().map(Vec::len), Some(1));
        let mut hello = json!({ "instructions": "Tools of a Verso station" });
        localize("initialize", &mut hello, None);
        assert!(hello["instructions"].as_str().unwrap().starts_with("This computer is connected"), "{hello}");
    }

    #[test]
    fn the_station_holds_a_call_for_less_than_an_agent_waits() {
        assert!(call_time() + LEAST_HOLD < Duration::from_secs(60));
        assert_eq!(with_hold("/mcp", Duration::from_secs(45)), "/mcp?hold=45");
        assert_eq!(with_hold("/mcp?groups=web", Duration::from_secs(30)), "/mcp?groups=web&hold=30");
        assert_eq!(with_hold("/mcp", Duration::from_millis(5)), "/mcp?hold=1");
    }
}
