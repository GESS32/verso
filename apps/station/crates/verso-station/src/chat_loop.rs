//! The pure pieces of the tool loop behind `/v1/chat/completions` (docs/coding-agents.md): the request is cleaned,
//! the tools are described, the engine's stream is read, the results are fed back and every step is told to the
//! client as an event. A client opts in with the header `X-Verso-Tools`; the server then calls the station's tools
//! for the model and streams the answer, keeping the tool calls themselves away from the client.
//! The last part of this file wires those pieces together: `run` is the loop behind `/v1/chat/completions`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Extension, Request};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use verso_api::manifest::{file_values, file_values_mut};
use verso_api::{PipelineDraft, Upload};

use crate::chat::{
    Engine, Journal, MAX_REQUEST, RequestLog, RequestScan, Speed, Tail, USAGE_TAIL, client_name, too_large,
};
use crate::http::{ApiError, Caller, UPLOAD_TTL_SECONDS, accept_languages, clean_name, upload_reserve};
use crate::llm::ModelTool;
use crate::{App, free_space};
use crate::{chat, db, draft, llm};
use base64::{Engine as _, engine::general_purpose::STANDARD};

/// A request that already carries tools is no request for Verso's tools.
const OWN_TOOLS: &str = "The request has its own tools: send it without X-Verso-Tools";
/// `verso.history` is a list of plain strings, and nothing else.
const BAD_HISTORY: &str = "verso.history must be a list of strings";
/// A tool result of more than this many characters is shortened when it is not among the newest steps.
const SHORT_AFTER: usize = 300;
/// How much of an old result is kept.
const SHORT_HEAD: usize = 200;
const SHORT_PREFIX: &str = "[earlier result, ";
/// The arguments and the result of one call in the history the model is given.
const MAX_ARGS: usize = 80;
const MAX_RESULT: usize = 120;
/// The whole history stays under this many characters.
const MAX_SUMMARY: usize = 1200;
const CUT_NOTE: &str = "…earlier calls left out";

/// One chat request, cleaned of everything the loop adds itself.
#[derive(Debug)]
pub(crate) struct Prepared {
    /// The body without `tools`, `tool_choice` and `verso`, ready for the engine.
    pub body: Value,
    /// Whether the client asked for the answer as a stream.
    pub stream: bool,
    /// The tool calls of this chat so far, as the client told them.
    pub history: Vec<String>,
}

/// Clean one `/v1/chat/completions` body: the client's own tools are refused, `verso` is taken out and the rest is
/// kept as it came.
pub(crate) fn prepare(body: Value) -> Result<Prepared, String> {
    let Value::Object(map) = body else {
        return Err("The request body must be a JSON object".to_owned());
    };
    if map.contains_key("tools") || map.contains_key("tool_choice") {
        return Err(OWN_TOOLS.to_owned());
    }
    let mut body = map;
    let history = match body.remove("verso") {
        None => Vec::new(),
        Some(verso) => history_of(&verso)?,
    };
    if !matches!(body.get("messages"), Some(Value::Array(_))) {
        return Err("The request must carry a list of messages".to_owned());
    }
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    Ok(Prepared { body: Value::Object(body), stream, history })
}

fn history_of(verso: &Value) -> Result<Vec<String>, String> {
    let Some(map) = verso.as_object() else {
        return Err(BAD_HISTORY.to_owned());
    };
    if let Some(key) = map.keys().find(|key| key.as_str() != "history") {
        return Err(format!("verso has an unknown key {key}"));
    }
    match map.get("history") {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            items.iter().map(|item| item.as_str().map(str::to_owned).ok_or_else(|| BAD_HISTORY.to_owned())).collect()
        }
        Some(_) => Err(BAD_HISTORY.to_owned()),
    }
}

/// Put the instructions, and the tool calls of this chat already made, in front of the messages. Chat templates
/// take one system message and only the first, so it is the one that is changed when there is one.
pub(crate) fn add_instructions(messages: &mut Vec<Value>, instructions: &str, history: &[String]) {
    let mut text = instructions.to_owned();
    if !history.is_empty() {
        text.push_str("\n\nEarlier tool calls in this chat:\n");
        text.push_str(&history.join("\n"));
    }
    match messages.first_mut() {
        Some(message) if message["role"].as_str() == Some("system") => match message["content"].as_str() {
            Some(old) => message["content"] = json!(format!("{text}\n\n{old}")),
            None => match message["content"].as_array_mut() {
                Some(parts) => parts.insert(0, json!({ "type": "text", "text": text })),
                None => message["content"] = json!(text),
            },
        },
        _ => messages.insert(0, json!({ "role": "system", "content": text })),
    }
}

/// The tools of the station as the `tools` field of an OpenAI chat request.
pub(crate) fn tools_param(tools: &[ModelTool]) -> Value {
    tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.input_schema,
                },
            })
        })
        .collect()
}

/// The prefix of a `data:` URL: the only kind of URL that is one of the files of the request.
const DATA_PREFIX: &str = "data:";
/// The prefix of the id a model gives for one of the files the user attached.
const ATTACH_PREFIX: &str = "attachment:";
/// An attachment larger than this is refused instead of stored.
const MAX_ATTACHMENT_BYTES: usize = 20 << 20;

/// One file the user put into the request: a picture of an `image_url` part, or a document of a `file` part. Both
/// are numbered from 1 in the order their parts appear, and only a document carries a name of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Attachment {
    /// The `data:` URL of the file.
    pub url: String,
    /// The base name the client gave the file, when a name of it can be kept.
    pub name: Option<String>,
}

/// The files of the request in the order their parts appear, and the reason to refuse the request when a `file`
/// part carries no `data:` URL: the loop cannot store such a part and the engine cannot read it. Any other URL
/// (http, a path) is a detail of the model's own request and no file of Verso.
pub(crate) fn attachments(messages: &[Value]) -> Result<Vec<Attachment>, String> {
    let mut files = Vec::new();
    for message in messages {
        if message["role"].as_str() != Some("user") {
            continue;
        }
        let Some(parts) = message["content"].as_array() else { continue };
        for part in parts {
            match part["type"].as_str() {
                Some("image_url") => {
                    if let Some(url) = part["image_url"]["url"].as_str().filter(|url| url.starts_with(DATA_PREFIX)) {
                        files.push(Attachment { url: url.to_owned(), name: None });
                    }
                }
                Some("file") => {
                    let given = part["file"]["file_data"].as_str().unwrap_or_default();
                    match given.strip_prefix(DATA_PREFIX) {
                        Some(_) => files.push(Attachment {
                            url: given.to_owned(),
                            // An empty name is no name: the number of the attachment names the file then.
                            name: part["file"]["filename"].as_str().filter(|name| !name.is_empty()).map(clean_name),
                        }),
                        // The number the part would have been given, so the client knows which one it is.
                        None => {
                            return Err(format!(
                                "attachment {} is not a file: a `file` part must carry a `data:` base64 URL",
                                files.len() + 1
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(files)
}

/// One more line of the instructions: the files by their number and, when one has a name, that name, and how one
/// of them is given to a tool.
fn attachment_note(files: &[Attachment]) -> String {
    let listed = files
        .iter()
        .enumerate()
        .map(|(at, file)| match file.name.as_deref() {
            Some(name) => format!("{ATTACH_PREFIX}{} {name}", at + 1),
            None => format!("{ATTACH_PREFIX}{}", at + 1),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let names = format!("{listed}, in order");
    format!(
        "The user attached {} file(s) to this chat: {names}. To give one to a tool pass {{\"upload_id\": \"{ATTACH_PREFIX}K\"}}.",
        files.len()
    )
}

/// What the model of the loop is told of the files its calls make: the client gets them with `tool_result` and shows
/// them. An agent on `/mcp` shows files its own way, so this is not in the instructions both share.
const FILES_NOTE: &str = "The user sees every file your calls make right in this chat, under your answer, and also the \
                          files of runs and pipelines they start with a button here: never say that you cannot send \
                          a file, and do not write its id or a link.";

/// The instructions with that line, when the user attached anything to the chat.
fn with_attachments(instructions: &str, files: &[Attachment]) -> String {
    if files.is_empty() { instructions.to_owned() } else { format!("{instructions}\n\n{}", attachment_note(files)) }
}

/// A `data:MIME;base64,…` URL as its media type and its bytes. Anything else — another kind of URL, no `;base64`,
/// bytes that are not base64 — is no file at all.
fn parse_data_url(url: &str) -> Option<(&str, Vec<u8>)> {
    let (head, payload) = url.strip_prefix(DATA_PREFIX)?.split_once(',')?;
    let mut parts = head.split(';');
    let mime = parts.next()?.trim();
    if mime.is_empty() || !parts.any(|parameter| parameter.eq_ignore_ascii_case("base64")) {
        return None;
    }
    Some((mime, STANDARD.decode(payload.trim()).ok()?))
}

/// The part after the comma of a `data:` URL, whatever else it holds; `None` for any other URL.
fn data_payload(url: &str) -> Option<&str> {
    url.strip_prefix(DATA_PREFIX)?.split_once(',').map(|(_, payload)| payload)
}

/// The media type of a `data:` URL, read off its head alone: decoding a file of 20 MiB to learn its name would be
/// a waste.
fn data_mime(url: &str) -> Option<&str> {
    let (head, _) = url.strip_prefix(DATA_PREFIX)?.split_once(',')?;
    let mime = head.split(';').next()?.trim();
    (!mime.is_empty()).then_some(mime)
}

/// The name an attachment is stored under: the one the user gave the file when it can be kept, and the number of
/// the attachment otherwise, for a picture and for a document whose name was no name at all.
fn stored_name(k: usize, mime: &str, given: Option<&str>) -> String {
    match given.filter(|name| !name.is_empty()) {
        Some(name) => name.to_owned(),
        None => format!("attachment-{k}.{}", name_for(mime)),
    }
}

/// The line a `file` part becomes for the engine, which reads no `file` parts: which attachment it is, what it is
/// called, and the number the model passes to a tool.
fn file_note(k: usize, name: &str) -> String {
    format!("[{ATTACH_PREFIX}{k}: {name} — a file, pass it to a tool as {{\"upload_id\": \"{ATTACH_PREFIX}{k}\"}}]")
}

/// Every `file` part of a `user` message becomes the text `file_note` tells of it; the pictures are left alone,
/// since the engine reads them. A picture takes its number as well, or the parts would drift apart.
fn replace_files(messages: &mut [Value], files: &[Attachment]) {
    let mut next = 0;
    for message in messages {
        if message["role"].as_str() != Some("user") {
            continue;
        }
        let Some(parts) = message["content"].as_array_mut() else { continue };
        for part in parts.iter_mut() {
            let is_picture = part["type"].as_str() == Some("image_url")
                && part["image_url"]["url"].as_str().is_some_and(|url| url.starts_with(DATA_PREFIX));
            if is_picture {
                next += 1;
                continue;
            }
            if part["type"].as_str() != Some("file") {
                continue;
            }
            let Some(file) = files.get(next) else { break };
            next += 1;
            let mime = data_mime(&file.url).unwrap_or_default();
            let name = stored_name(next, mime, file.name.as_deref());
            *part = json!({ "type": "text", "text": file_note(next, &name) });
        }
    }
}

/// The bytes a payload of `chars` base64 characters stands for: three bytes to four characters.
fn decoded_size(chars: usize) -> usize {
    chars / 4 * 3
}

/// Whether a base64 payload stands for more than the limit, read off its length alone: a file too big to store is
/// refused before it is decoded, which would cost the runtime both time and memory for nothing.
fn over_the_limit(payload: &str) -> bool {
    decoded_size(payload.trim().len()) > MAX_ATTACHMENT_BYTES
}

/// The extension a stored attachment gets from its media type.
fn name_for(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        _ => "bin",
    }
}

/// The number of an attachment when this value is exactly `{"upload_id": "attachment:K"}`, and nothing else.
fn attachment_slot(given: &Value) -> Option<usize> {
    let fields = given.as_object()?;
    if fields.len() != 1 {
        return None;
    }
    let slot = fields.get("upload_id")?.as_str()?;
    let number = slot.strip_prefix(ATTACH_PREFIX)?.parse::<usize>().ok()?;
    (number >= 1).then_some(number)
}

/// The attachments a call's arguments ask for, in the order of the fields: those of the call itself, then those of
/// every run in `items`.
fn attachment_refs(args: &Value) -> Vec<usize> {
    let Some(fields) = args.as_object() else { return vec![] };
    let runs = fields.get(llm::ITEMS).and_then(Value::as_array).into_iter().flatten();
    let nested = runs.filter_map(Value::as_object).flat_map(|run| run.values());
    fields.values().chain(nested).flat_map(file_values).filter_map(attachment_slot).collect()
}

/// The field that names attachment `K` now holds the real upload of it.
fn set_attachment(args: &mut Value, k: usize, upload_id: &str) {
    let Some(fields) = args.as_object_mut() else { return };
    let fill = |fields: &mut serde_json::Map<String, Value>| {
        for given in fields.values_mut().flat_map(file_values_mut) {
            if attachment_slot(given) == Some(k) {
                *given = json!({ "upload_id": upload_id });
            }
        }
    };
    fill(fields);
    let runs = fields.get_mut(llm::ITEMS).and_then(Value::as_array_mut).into_iter().flatten();
    runs.filter_map(Value::as_object_mut).for_each(fill);
}

/// The `data:` payloads of one server-sent stream, as they arrive. Bytes of a piece that has not ended yet are
/// kept until the rest comes.
#[derive(Default)]
pub(crate) struct Sse {
    /// The bytes of the piece that is not finished.
    buf: Vec<u8>,
    /// The `data:` lines of the event that has no empty line yet.
    pending: Vec<String>,
}

impl Sse {
    pub fn new() -> Self {
        Self { buf: Vec::new(), pending: Vec::new() }
    }

    /// The whole events in these bytes, in order.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        // The buffer stays bytes: a chunk may cut a UTF-8 character in half, and only the part up to the last
        // newline is decoded, since a newline byte never occurs inside a multi-byte sequence.
        let end = self.buf.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
        let ready = String::from_utf8_lossy(&self.buf[..end]).into_owned();
        self.buf.drain(..end);
        let mut out = Vec::new();
        // Only whole lines are read here: whatever follows the last newline is still one line, so that newline ends
        // a line and is not an empty line of its own.
        let mut rest = ready.as_str();
        while let Some(at) = rest.find('\n') {
            self.line(&rest[..at], &mut out);
            rest = &rest[at + 1..];
        }
        out
    }

    fn line(&mut self, line: &str, out: &mut Vec<String>) {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            // An empty line ends the event; one without data is nothing at all.
            if !self.pending.is_empty() {
                out.push(self.pending.join("\n"));
                self.pending.clear();
            }
            return;
        }
        // A line beginning with a colon is a comment, and every field but `data` is of no use here.
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        if field == "data" {
            self.pending.push(value.to_owned());
        }
    }
}

/// One tool call the model made, gathered from the pieces of a stream.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// No model asks for more calls in one turn: a number beyond this is a broken stream, not a call.
const MAX_CALLS: usize = 128;

/// What one turn of the engine has said so far.
#[derive(Clone, Debug, Default)]
pub(crate) struct Turn {
    pub content: String,
    pub calls: Vec<Call>,
    pub finish: Option<String>,
    pub usage: Option<Value>,
    pub speed: Speed,
}

/// Whether a chunk may go to the client as it is: a tool call is held back, it is Verso's business.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Absorbed {
    Forward,
    Hold,
}

impl Turn {
    /// Take one chunk of the engine's answer; a chunk that carries a tool call is held back.
    pub fn absorb(&mut self, chunk: &Value) -> Absorbed {
        let choice = &chunk["choices"][0];
        if let Some(text) = choice["delta"]["content"].as_str() {
            self.content.push_str(text);
        }
        let called = choice["delta"].get("tool_calls").is_some_and(|calls| !calls.is_null());
        if let Some(deltas) = choice["delta"]["tool_calls"].as_array() {
            for delta in deltas {
                self.merge(delta);
            }
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish = Some(reason.to_owned());
        }
        match chunk.get("usage") {
            Some(usage) if !usage.is_null() => self.usage = Some(usage.clone()),
            _ => {}
        }
        if let Some(timings) = chunk.get("timings").filter(|timings| timings.is_object()) {
            self.speed = Speed::of(timings);
        }
        if called || self.finish.as_deref() == Some("tool_calls") { Absorbed::Hold } else { Absorbed::Forward }
    }

    /// One delta of `tool_calls`: its `index` says which call it belongs to, and the id and the name come first.
    fn merge(&mut self, delta: &Value) {
        let index = delta["index"].as_u64().unwrap_or(0) as usize;
        if index >= MAX_CALLS {
            return;
        }
        while self.calls.len() <= index {
            self.calls.push(Call::default());
        }
        let call = &mut self.calls[index];
        if call.id.is_empty()
            && let Some(id) = delta["id"].as_str()
        {
            call.id = id.to_owned();
        }
        if let Some(name) = delta["function"]["name"].as_str().filter(|_| call.name.is_empty()) {
            call.name = name.to_owned();
        }
        if let Some(more) = delta["function"]["arguments"].as_str() {
            call.arguments.push_str(more);
        }
    }

    /// Whether this turn wants a tool called before it is finished.
    pub fn wants_tools(&self) -> bool {
        !self.calls.is_empty()
    }
}

/// The failure an engine tells of inside an answer it has already begun: `{"error": …}` in place of a piece.
fn engine_failure(chunk: &Value) -> Option<String> {
    let error = chunk.get("error").filter(|error| !error.is_null())?;
    let said = error["message"].as_str().or(error.as_str()).filter(|text| !text.is_empty());
    Some(said.map_or_else(|| BROKEN.to_owned(), |text| format!("The chat engine failed: {}", cut(text, SHOW))))
}

/// The turn as the message it becomes in the history the model reads next.
pub(crate) fn assistant_message(turn: &Turn) -> Value {
    let content = if turn.content.is_empty() { Value::Null } else { Value::String(turn.content.clone()) };
    json!({
        "role": "assistant",
        "content": content,
        "tool_calls": turn.calls.iter().map(|call| json!({
            "id": call.id,
            "type": "function",
            "function": { "name": call.name, "arguments": call.arguments },
        })).collect::<Vec<_>>(),
    })
}

/// The answer of one tool call, as the message that follows the call above.
pub(crate) fn tool_message(call: &Call, result: &str) -> Value {
    json!({ "role": "tool", "tool_call_id": call.id, "content": result })
}

/// Shorten the tool results of the older steps: the model reads the newest few whole, and only their shape of the
/// rest. Already shortened results are left alone, so calling this twice changes nothing.
pub(crate) fn compress(messages: &mut [Value], keep_steps: usize) {
    let mut groups: Vec<usize> = Vec::new();
    let mut at = 0;
    while at < messages.len() {
        if is_tool(&messages[at]) {
            groups.push(at);
            while at < messages.len() && is_tool(&messages[at]) {
                at += 1;
            }
        } else {
            at += 1;
        }
    }
    for start in &groups[..groups.len().saturating_sub(keep_steps)] {
        let mut at = *start;
        while at < messages.len() && is_tool(&messages[at]) {
            shorten_result(&mut messages[at]);
            at += 1;
        }
    }
}

fn is_tool(message: &Value) -> bool {
    message["role"].as_str() == Some("tool")
}

fn shorten_result(message: &mut Value) {
    let Some(text) = message["content"].as_str() else { return };
    if text.chars().count() <= SHORT_AFTER || text.starts_with(SHORT_PREFIX) {
        return;
    }
    let chars = text.chars().count();
    let head: String = text.chars().take(SHORT_HEAD).collect();
    message["content"] = json!(format!("{SHORT_PREFIX}{chars} characters, shortened] {head}…"));
}

/// One tool call of the history the model is given, for [`summary`].
pub(crate) struct Record {
    pub name: String,
    pub arguments: String,
    pub result: String,
    pub failed: bool,
}

/// What the model is told of the tool calls it may have made before: one short line each, newest last.
pub(crate) fn summary(records: &[Record]) -> String {
    let mut lines: Vec<String> = records.iter().map(line).collect();
    if lines.is_empty() {
        return String::new();
    }
    let mut cut = false;
    while lines.len() > 1 && !fits(&text(&lines, cut)) {
        lines.remove(0);
        cut = true;
    }
    let text = text(&lines, cut);
    if fits(&text) { text } else { CUT_NOTE.to_owned() }
}

fn fits(text: &str) -> bool {
    text.chars().count() <= MAX_SUMMARY
}

fn text(lines: &[String], cut: bool) -> String {
    let body = lines.join("\n");
    if cut { format!("{CUT_NOTE}\n{body}") } else { body }
}

fn line(record: &Record) -> String {
    let arguments = cut(&one_line(&record.arguments), MAX_ARGS);
    let result = cut(&one_line(&record.result), MAX_RESULT);
    let result = if record.failed { format!("failed: {result}") } else { result };
    format!("{}({arguments}) → {result}", record.name)
}

/// One line, however the text came: the history of tool calls is read as a list of steps.
fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

/// `text` in at most `chars` characters, with an ellipsis when a part of it was left out.
fn cut(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_owned();
    }
    let head: String = text.chars().take(chars).collect();
    format!("{head}…")
}

/// Whether this very call was already made in this chat, so that its answer is known: running it again would spend
/// the GPU or the owner's terms for nothing.
pub(crate) fn same_as_before(records: &[Record], name: &str, arguments: &str, result: &str) -> bool {
    records
        .iter()
        .any(|record| record.name == name && record.result == result && same_arguments(&record.arguments, arguments))
}

/// Two arguments are the same when they mean the same, whether they were written the same way.
fn same_arguments(one: &str, other: &str) -> bool {
    match (serde_json::from_str::<Value>(one), serde_json::from_str::<Value>(other)) {
        (Ok(one), Ok(other)) => one == other,
        _ => one == other,
    }
}

/// One step of the loop, as an event of the answer: `choices` stays empty, so a client that reads only the OpenAI
/// fields sees nothing but the text.
pub(crate) fn event(kind: &str, data: Value) -> Value {
    let mut verso = json!({ "event": kind });
    if let Some(fields) = data.as_object() {
        for (key, value) in fields {
            verso[key] = value.clone();
        }
    }
    json!({ "object": "verso.event", "choices": [], "verso": verso })
}

/// The end of one call. The text is cut, so the files the call made go beside it whole, as the API lists them: the
/// client shows them to the user, who cannot see what the model reads.
fn result_event(call: &Call, failed: bool, text: &str, files: &[verso_api::Artifact]) -> Value {
    let mut data = json!({ "id": call.id, "name": call.name, "failed": failed, "text": cut(text, SHOW) });
    if !files.is_empty() {
        data["files"] = json!(files);
    }
    event("tool_result", data)
}

/// The work that waits for the user's consent, as the one event of a request: the client shows a button for it
/// after the answer. An entry is one run (`run_id`) or a whole batch (`batch_id` and the `count` of its runs), which
/// takes one consent for all of them. Work named twice is listed once, an estimate of `None` is left out rather than shown as
/// null, and `chat_unavailable` is true when any of them takes the GPU the chat runs on.
pub(crate) fn consent_event(consents: &[llm::Consent]) -> Value {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut runs: Vec<Value> = Vec::new();
    for consent in consents {
        if !seen.insert(consent.work.id()) {
            continue;
        }
        let mut run = match &consent.work {
            llm::Work::Run(id) => json!({ "run_id": id, "tool": consent.tool }),
            llm::Work::Batch { id, runs } => json!({ "batch_id": id, "count": runs, "tool": consent.tool }),
        };
        if let Some(seconds) = consent.estimate_seconds {
            run["estimate_seconds"] = json!(seconds);
        }
        runs.push(run);
    }
    event("consent_needed", json!({ "runs": runs, "chat_unavailable": consents.iter().any(|c| c.chat_unavailable) }))
}

/// A pipeline the model made, as the client needs it to show and to start: the draft itself, the form of its input,
/// the names of its tools in the client's language and whether the chat stops while it runs.
async fn draft_event(app: &App, call: &str, made: &PipelineDraft, prefers: &[String]) -> Value {
    let used = crate::tools::active(app).await.unwrap_or_default();
    let check = draft::check(app, used, made, prefers).await;
    let mut out = json!({
        "id": call,
        "name": made.name,
        "steps": made.steps,
        "input_schema": check.input_schema,
        "tools": check.tools,
        "engines": check.engines,
        "chat_unavailable": check.chat_unavailable,
    });
    if let Some(max) = made.max_steps {
        out["max_steps"] = json!(max);
    }
    event("pipeline_draft", out)
}

/// The event of the runs waiting for the user's consent, when this request has any. A plain (`stream: false`) answer
/// goes through the same sink, so its event ends up in `verso.events` as well.
async fn tell_consents(consents: &[llm::Consent], sink: &mut Sink) {
    if consents.is_empty() {
        return;
    }
    let _ = sink.event(&consent_event(consents)).await;
}

/// One payload as a server-sent event: the framing of SSE, with the empty line that ends the event.
fn framed(payload: &str) -> String {
    format!("data: {payload}\n\n")
}

/// One value of the answer as a server-sent event.
pub(crate) fn sse(value: &Value) -> String {
    framed(&value.to_string())
}

/// How much of one call's arguments or result the client is told of.
const SHOW: usize = 300;
/// The steps of the history whose tool results stay whole; the older ones are shortened by `compress`.
const KEEP_STEPS: usize = 2;
/// Said to the model when it asked for a call it already made in this chat.
const AGAIN: &str = "(same result as before)";
/// The reason given when the engine cannot call tools at all.
const NO_TOOLS: &str = "The chat engine is set up without tools";
/// A step of the engine that never came back.
const BROKEN: &str = "The chat engine stopped in the middle of the answer";

/// A request with no valid bearer token, answered as `http.rs` answers one; its helper is private to that module.
fn unauthorized() -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, "invalid_token", "A valid bearer token is required")
}

/// A body the server cannot use, in the code `http.rs` gives a bad input.
fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_input", detail)
}

/// Where the answer goes: to the client piece by piece, or kept to be answered in one JSON at the end. One loop
/// serves both, so the two kinds of client cannot drift apart.
enum Sink {
    Stream(mpsc::Sender<Result<Bytes, std::io::Error>>),
    Collect(Vec<String>, Vec<Value>),
}

impl Sink {
    /// One payload of the engine, framed as an event; `false` means the client is gone, so the work stops at once.
    async fn forward(&mut self, payload: &str) -> bool {
        match self {
            Sink::Stream(tx) => tx.send(Ok(Bytes::from(framed(payload)))).await.is_ok(),
            Sink::Collect(chunks, _) => {
                // The payload itself is kept: a plain answer reads the `delta.content` of every piece.
                chunks.push(payload.to_owned());
                true
            }
        }
    }

    /// One event of the answer: sent, or kept for `verso.events` of the plain answer.
    async fn event(&mut self, value: &Value) -> bool {
        match self {
            Sink::Collect(_, events) => {
                events.push(value.clone());
                true
            }
            Sink::Stream(tx) => tx.send(Ok(Bytes::from(sse(value)))).await.is_ok(),
        }
    }

    /// The end of a streamed answer: the event every OpenAI client waits for. A collected answer has no stream to
    /// end, so nothing is kept here.
    async fn end(&mut self) {
        match self {
            Sink::Stream(tx) => {
                let _ = tx.send(Ok(Bytes::from(framed("[DONE]")))).await;
            }
            Sink::Collect(_, _) => {}
        }
    }

    /// Ends when the client is gone; a collected answer has no client to lose.
    async fn gone(&mut self) {
        match self {
            Sink::Stream(tx) => {
                tx.closed().await;
            }
            Sink::Collect(_, _) => std::future::pending::<()>().await,
        }
    }
}

/// Everything one request's tool loop carries: the station and its caller, the engine, the groups of tools the
/// client asked for and the body every step sends again. Built once, it travels with the loop instead of the eight
/// separate values it stands for.
struct Talk {
    app: Arc<App>,
    engine: Engine,
    caller: Caller,
    groups: llm::Groups,
    /// The body of the request, with the instructions, the tools and `stream` already in it.
    body: Value,
    /// Whether the engine can call tools at all.
    given_tools: bool,
    /// The languages of the client, best first.
    prefers: Vec<String>,
    /// The files the user attached to this request, pictures and documents, in the order of their parts.
    attachments: Vec<Attachment>,
    /// The upload made for an attachment, by its number: one request makes it once, however often it is asked for.
    uploads: HashMap<usize, String>,
}

impl Talk {
    /// The upload of `attachment:K`, stored in the uploads directory and owned by the caller as an upload is.
    async fn attachment_upload(&mut self, k: usize) -> Result<String, String> {
        if let Some(id) = self.uploads.get(&k) {
            return Ok(id.clone());
        }
        let Some(file) = self.attachments.get(k - 1) else {
            return Err(format!("No {ATTACH_PREFIX}{k} in this chat"));
        };
        let url = file.url.as_str();
        // The name the client gave the file is taken before the rest of the request is used to store the upload.
        let given = file.name.clone();
        let too_big = || format!("{ATTACH_PREFIX}{k} is larger than 20 MiB");
        if data_payload(url).is_some_and(over_the_limit) {
            return Err(too_big());
        }
        let (mime, bytes) = parse_data_url(url).ok_or_else(|| format!("{ATTACH_PREFIX}{k} is not a file"))?;
        // Measured once more after decoding: the length of a payload says what it stands for, not what it is.
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(too_big());
        }
        let id = db::new_id("upl");
        let path = self.app.dirs.uploads.join(&id);
        let need = upload_reserve(&self.app) + bytes.len() as u64;
        if free_space(&self.app.dirs.uploads).is_some_and(|free| free < need) {
            return Err(format!("{ATTACH_PREFIX}{k} cannot be stored: the disk of the station is almost full"));
        }
        // Written on the runtime's own task: 20 MiB would otherwise hold up every other request.
        if tokio::fs::write(&path, &bytes).await.is_err() {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(format!("{ATTACH_PREFIX}{k} cannot be stored"));
        }
        // The name is the one the user gave the file, or the number of the attachment: a file name carries no
        // colon, so it is never the `attachment:` id itself.
        let row = Upload {
            upload_id: id.clone(),
            name: stored_name(k, mime, given.as_deref()),
            size: bytes.len().try_into().unwrap_or_default(),
            expires_at: String::new(),
        };
        let expires_at = db::now_ms() + UPLOAD_TTL_SECONDS as i64 * 1000;
        let owner = self.caller.device_id();
        let saved = self.app.db.call(move |c| db::register_upload(c, &row, expires_at, owner.as_deref())).await;
        if let Err(e) = saved {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(e.to_string());
        }
        self.uploads.insert(k, id.clone());
        Ok(id)
    }
}

/// What the answer left of the request: the tokens of every step together, whether a step failed, and whether the
/// loop stopped because the client went away. A plain answer takes its `usage` from the pieces it collected.
struct Done {
    /// The tokens of all the steps summed, which is what the journal counts.
    tokens: Option<(u64, u64)>,
    speed: Speed,
    failed: bool,
    /// Whether the answer stopped because the client was gone; its journal then counts as cancelled.
    gone: bool,
}

impl Done {
    fn new() -> Self {
        Done { tokens: None, speed: Speed::default(), failed: false, gone: false }
    }

    /// Into the journal. An answer cut off because the client went away is left to the journal's `Drop`, which records
    /// it as cancelled; a finished one counts the tokens of every step.
    fn record(&self, journal: Option<Journal>) {
        let Some(journal) = journal else { return };
        if self.failed {
            journal.finish_error("engine_error");
        } else if !self.gone {
            journal.finish(verso_api::RequestOutcome::Ok, None, self.tokens, self.speed);
        }
    }

    /// A step failed. The answer is already begun, so the error is an event, not an HTTP status; a run that waits for
    /// the user must not be left without its button.
    async fn broken(self, why: &str, consents: &[llm::Consent], sink: &mut Sink) -> Done {
        let _ = sink.event(&event("error", json!({ "message": why }))).await;
        tell_consents(consents, sink).await;
        Done { failed: true, ..self }
    }

    /// The loop stopped before the answer was whole, because the client is gone.
    fn lost(self) -> Done {
        Done { gone: true, ..self }
    }
}

/// Make one call of the model; `None` — the client is gone, and its run is cancelled with it.
async fn carry_out(talk: &mut Talk, call: &Call, sink: &mut Sink) -> Option<Result<llm::Answer, String>> {
    let Some(mut args) = serde_json::from_str::<Value>(&call.arguments).ok().filter(Value::is_object) else {
        return Some(Err("Invalid arguments: not a JSON object".to_owned()));
    };
    // A field naming one of the user's files is a real upload before the call is made, so a tool never sees an
    // `attachment:K`. The loop goes on as after any failed call.
    for k in attachment_refs(&args) {
        match talk.attachment_upload(k).await {
            Ok(id) => set_attachment(&mut args, k, &id),
            Err(why) => return Some(Err(why)),
        }
    }
    tokio::select! {
        result = llm::call(&talk.app, &talk.caller, &talk.groups, &call.name, args, None) => Some(result),
        _ = sink.gone() => None,
    }
}

/// The body of the next step: the request as it came, with the calls made and their results in `messages`. Asking
/// again with the first body would put the same question to the engine over and over.
fn next_body(body: &Value, messages: &[Value]) -> Value {
    let mut next = body.clone();
    next["messages"] = json!(messages);
    next
}

/// One request to the engine, with its own key; every step sends the body it is given.
fn engine_request(app: &App, engine: &Engine, body: &Value) -> reqwest::RequestBuilder {
    let mut request = app.http.post(format!("{}/v1/chat/completions", engine.url)).json(body);
    if let Some(key) = &engine.key {
        request = request.bearer_auth(key);
    }
    request
}

/// The tokens one step reported, when the engine gave both of them.
fn tokens(usage: &Option<Value>) -> Option<(u64, u64)> {
    let usage = usage.as_ref()?;
    Some((usage["prompt_tokens"].as_u64()?, usage["completion_tokens"].as_u64()?))
}

/// One more step in the tokens the journal reads; a step without a `usage` of its own adds nothing.
fn add_tokens(total: Option<(u64, u64)>, usage: &Option<Value>) -> Option<(u64, u64)> {
    let Some((prompt, completion)) = tokens(usage) else { return total };
    let (before_prompt, before_completion) = total.unwrap_or((0, 0));
    Some((before_prompt + prompt, before_completion + completion))
}

/// The server-side tool loop of `/v1/chat/completions` (`X-Verso-Tools`): the engine's tool calls are made here by
/// the catalogue (`llm::call`) and given back as `tool` messages until the answer is whole. The calls themselves
/// stay with the station; the client is told of them only as events. A client that goes away stops the loop at once.
pub(crate) async fn run(
    app: Arc<App>,
    caller: Option<Extension<Caller>>,
    request: Request,
) -> Result<Response, ApiError> {
    let Some(Extension(caller)) = caller else { return Err(unauthorized()) };
    let Some(engine) = app.engines.chat.clone() else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "chat_disabled", "Chat is not set up on this server"));
    };
    let asked = request.headers().get("x-verso-tools").and_then(|value| value.to_str().ok()).unwrap_or_default();
    let groups = llm::Groups::from_header(asked);
    let prefers = accept_languages(request.headers());
    // The whole body is read at once: the tools, the history and the messages are of no use apart.
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_REQUEST).await.map_err(|_| too_large())?;
    let given: Value = serde_json::from_slice(&bytes).map_err(|_| invalid("The body is not JSON"))?;
    let Prepared { mut body, stream, history } = prepare(given).map_err(invalid)?;
    // The journal is the same as the one `forward` keeps: it writes the row when it ends, and counts as cancelled
    // on drop, which is what a client that leaves mid-answer is.
    let journal = (app.request_log != RequestLog::Off).then(|| {
        let scan = Arc::new(std::sync::Mutex::new(RequestScan::default()));
        scan.lock().unwrap_or_else(|e| e.into_inner()).feed(&bytes);
        Journal {
            app: app.clone(),
            device: caller.device_id(),
            client: client_name(&parts.headers),
            started: Instant::now(),
            scan,
            tail: Arc::new(std::sync::Mutex::new(Tail::new(USAGE_TAIL))),
            done: AtomicBool::new(false),
        }
    });
    let tools = if engine.tools { llm::catalog(&app, &caller, &groups).await } else { Vec::new() };
    let instructions = llm::instructions(&tools, &llm::today_utc());
    let mut messages = body["messages"].as_array().cloned().unwrap_or_default();
    // The files are told of before anything else, so the model can name one as an attachment.
    let attached = attachments(&messages).map_err(invalid)?;
    let instructions = with_attachments(&format!("{instructions}\n\n{FILES_NOTE}"), &attached);
    add_instructions(&mut messages, &instructions, &history);
    // The engine reads no `file` part: each one becomes a text naming the attachment it stands for.
    replace_files(&mut messages, &attached);
    body["messages"] = json!(messages);
    if !tools.is_empty() {
        body["tools"] = tools_param(&tools);
    }
    // The engine is always asked as a stream: the loop reads it piece by piece, also for a plain answer.
    body["stream"] = json!(true);
    body["stream_options"] = json!({ "include_usage": true });
    let model = body["model"].as_str().unwrap_or_default().to_owned();
    // The first request is made before the answer starts, so its failures are still HTTP errors.
    let answer = engine_request(&app, &engine, &body).send().await.map_err(|e| {
        eprintln!("the chat engine does not answer: {e}");
        if let Some(journal) = &journal {
            journal.finish_error("engine_unavailable");
        }
        chat::unavailable("The chat engine does not answer: it may be stopped or still loading")
    })?;
    if matches!(answer.status().as_u16(), 401 | 403) {
        eprintln!("the chat engine refused the key: HTTP {}", answer.status());
        if let Some(journal) = &journal {
            journal.finish_error("engine_key_refused");
        }
        return Err(chat::unavailable("The chat engine refused the server's key: see --chat-key-file"));
    }
    if !answer.status().is_success() {
        let status = answer.status().as_u16();
        if let Some(journal) = &journal {
            journal.finish_error("engine_error");
        }
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "engine_error",
            format!("The chat engine answered HTTP {status}"),
        ));
    }
    let talk = Talk {
        app: Arc::clone(&app),
        engine: engine.clone(),
        caller,
        groups,
        body,
        given_tools: engine.tools,
        prefers,
        attachments: attached,
        uploads: HashMap::new(),
    };
    if stream {
        // The loop runs on its own task: it owns the whole request, the journal and the sender, and stops when the
        // client goes away or the answer is done.
        let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(64);
        tokio::spawn(async move {
            let mut sink = Sink::Stream(tx);
            let done = serve(talk, answer, &mut sink).await;
            done.record(journal);
        });
        let body = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
            let item = rx.recv().await?;
            Some((item, rx))
        }));
        let response = Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache")
            .body(body)
            .map_err(|e| invalid(e.to_string()))?;
        return Ok(response.into_response());
    }
    let mut sink = Sink::Collect(Vec::new(), Vec::new());
    let done = serve(talk, answer, &mut sink).await;
    done.record(journal);
    let Sink::Collect(chunks, events) = sink else { return Err(invalid("a collected answer")) };
    if done.failed {
        // The engine broke in the middle of the answer, so the text collected is partial or empty: a `stop` that
        // never happened would hide it, and the client is told of the failure as an HTTP error instead.
        let message = last_error(&events).unwrap_or_else(|| BROKEN.to_owned());
        return Err(ApiError::new(StatusCode::BAD_GATEWAY, "engine_error", message));
    }
    Ok(Json(plain_answer(&model, &chunks, &events)).into_response())
}

/// The whole answer of one request: the steps of the engine, the tool calls between them, and the summary of them.
async fn serve(mut talk: Talk, answer: reqwest::Response, sink: &mut Sink) -> Done {
    let mut messages = talk.body["messages"].as_array().cloned().unwrap_or_default();
    let done = if talk.given_tools {
        steps(&mut talk, &mut messages, answer, sink).await
    } else {
        // The engine was asked without tools, so it answers with text alone; the client is told of this first, and
        // a client that is gone then gets nothing more.
        if !sink.event(&event("tools_unavailable", json!({ "reason": NO_TOOLS }))).await {
            return Done::new().lost();
        }
        steps(&mut talk, &mut messages, answer, sink).await
    };
    // A stream ends once, with the event an OpenAI client waits for; a client that is gone gets nothing more.
    if !done.gone {
        sink.end().await;
    }
    done
}

/// One request to the engine and everything it asks for, step after step. There is no limit on the steps: the
/// owner's answer, and a client stops it by going away.
async fn steps(talk: &mut Talk, messages: &mut Vec<Value>, answer: reqwest::Response, sink: &mut Sink) -> Done {
    let mut done = Done::new();
    let mut records: Vec<Record> = Vec::new();
    // The runs of this request that wait for the user's consent, in the order their calls came.
    let mut consents: Vec<llm::Consent> = Vec::new();
    let mut stream = answer.bytes_stream();
    loop {
        let mut turn = Turn::default();
        let mut sse = Sse::new();
        let mut broken = None;
        'answer: while let Some(chunk) = tokio::select! {
            chunk = stream.next() => chunk,
            // A client that leaves must not keep the GPU busy: the work stops here, and a run it started is
            // cancelled by the guard of `llm::call`.
            _ = sink.gone() => return done.lost(),
        } {
            let Ok(chunk) = chunk else {
                broken = Some(BROKEN.to_owned());
                break;
            };
            for payload in sse.feed(&chunk) {
                if payload.trim() == "[DONE]" {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(&payload) else { continue };
                if turn.absorb(&value) == Absorbed::Forward && !sink.forward(&payload).await {
                    // The send failed, so the client is gone.
                    return done.lost();
                }
                if let Some(why) = engine_failure(&value) {
                    broken = Some(why);
                    break 'answer;
                }
            }
        }
        // The journal counts every step; the `usage` of a plain answer comes from the pieces it collected.
        done.tokens = add_tokens(done.tokens, &turn.usage);
        done.speed = done.speed.add(turn.speed);
        if let Some(why) = broken {
            return done.broken(&why, &consents, sink).await;
        }
        if !turn.wants_tools() {
            if !records.is_empty() && !sink.event(&event("summary", json!({ "text": summary(&records) }))).await {
                return done.lost();
            }
            // The answer is whole; `serve` ends the stream after this, and the waiting runs are told of first.
            tell_consents(&consents, sink).await;
            return done;
        }
        messages.push(assistant_message(&turn));
        for call in &turn.calls {
            if !sink
                .event(&event(
                    "tool_call",
                    json!({ "id": call.id, "name": call.name, "arguments": cut(&call.arguments, SHOW) }),
                ))
                .await
            {
                return done.lost();
            }
            let Some(outcome) = carry_out(talk, call, sink).await else { return done.lost() };
            // The model reads the text of the answer, which lists the files the call made by their ids.
            let mut made = None;
            let mut files = Vec::new();
            let (text, failed) = match outcome {
                Ok(answer) => {
                    made = answer.draft;
                    files = answer.files;
                    if let Some(consent) = answer.consent {
                        consents.push(consent);
                    }
                    (answer.text, false)
                }
                Err(reason) => (reason, true),
            };
            let text = if !failed && same_as_before(&records, &call.name, &call.arguments, &text) {
                format!("{text}\n{AGAIN}")
            } else {
                text
            };
            records.push(Record {
                name: call.name.clone(),
                arguments: call.arguments.clone(),
                result: text.clone(),
                failed,
            });
            if !sink.event(&result_event(call, failed, &text, &files)).await {
                return done.lost();
            }
            if let Some(draft) = made
                && !sink.event(&draft_event(&talk.app, &call.id, &draft, &talk.prefers).await).await
            {
                return done.lost();
            }
            messages.push(tool_message(call, &text));
        }
        compress(messages, KEEP_STEPS);
        // The engine is asked again with the calls made and their results, not with the body of the first step.
        let request = next_body(&talk.body, messages);
        // A loop can last long, so the chat counts as seen before every next request to the engine: an automatic
        // engine update waits for a quiet chat, and a loop that is running is that chat.
        talk.app.chat_seen.store(crate::db::now_ms(), std::sync::atomic::Ordering::Relaxed);
        let next = tokio::select! {
            next = engine_request(&talk.app, &talk.engine, &request).send() => next,
            // The engine may read a long prompt before it answers at all.
            _ = sink.gone() => return done.lost(),
        };
        let next = match next {
            Ok(answer) if answer.status().is_success() => answer,
            Ok(answer) => {
                let why = format!("The chat engine answered HTTP {}", answer.status().as_u16());
                return done.broken(&why, &consents, sink).await;
            }
            Err(e) => {
                eprintln!("the chat engine stopped the answer: {e}");
                return done.broken(BROKEN, &consents, sink).await;
            }
        };
        stream = next.bytes_stream();
    }
}

/// One piece of a stream as the engine sent it, for [`plain_answer`].
fn chunk_of(payload: &str) -> Option<Value> {
    serde_json::from_str(payload).ok()
}

/// The text of a collected answer: the `delta.content` of every piece, in order.
fn content_of(chunks: &[String]) -> String {
    chunks
        .iter()
        .filter_map(|payload| chunk_of(payload))
        .filter_map(|chunk| chunk["choices"][0]["delta"]["content"].as_str().map(str::to_owned))
        .collect()
}

/// The last `finish_reason` of a collected answer.
fn finish_of(chunks: &[String]) -> Option<String> {
    chunks
        .iter()
        .rev()
        .filter_map(|payload| chunk_of(payload))
        .find_map(|chunk| chunk["choices"][0]["finish_reason"].as_str().map(str::to_owned))
}

/// The `usage` of a collected answer: the last piece that carries one.
fn usage_of_chunks(chunks: &[String]) -> Option<Value> {
    chunks
        .iter()
        .rev()
        .filter_map(|payload| chunk_of(payload))
        .find_map(|chunk| chunk.get("usage").filter(|usage| !usage.is_null()).cloned())
}

/// The message of the last `error` event of the answer, when the loop told of one.
fn last_error(events: &[Value]) -> Option<String> {
    events
        .iter()
        .rev()
        .find(|event| event["verso"]["event"].as_str() == Some("error"))
        .and_then(|event| event["verso"]["message"].as_str().map(str::to_owned))
}

/// A plain (`stream: false`) answer from the pieces the loop collected, in the shape an OpenAI client reads. The
/// tool calls are not in it: they are told as `verso.events`.
fn plain_answer(model: &str, chunks: &[String], events: &[Value]) -> Value {
    let mut answer = json!({
        "id": format!("chatcmpl-verso-{}", uuid::Uuid::new_v4().simple()),
        "object": "chat.completion",
        "created": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_secs())
            .unwrap_or_default(),
        "model": model,
        "choices": [ {
            "index": 0,
            "message": { "role": "assistant", "content": content_of(chunks) },
            "finish_reason": finish_of(chunks).unwrap_or_else(|| "stop".to_owned()),
        } ],
        "verso": { "events": events },
    });
    if let Some(usage) = usage_of_chunks(chunks) {
        answer["usage"] = usage;
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(delta: Value) -> Value {
        json!({ "choices": [ { "index": 0, "delta": delta, "finish_reason": null } ] })
    }

    fn tool_message_with(content: &str) -> Value {
        json!({ "role": "tool", "content": content })
    }

    fn record(name: &str, arguments: &str, result: &str) -> Record {
        Record { name: name.into(), arguments: arguments.into(), result: result.into(), failed: false }
    }

    #[test]
    fn prepare_refuses_a_request_with_its_own_tools() {
        assert!(prepare(json!([])).is_err(), "a body must be an object");
        assert!(prepare(json!("x")).is_err());
        let own = prepare(json!({ "messages": [], "tools": [] }));
        assert_eq!(own.unwrap_err(), OWN_TOOLS);
        assert_eq!(prepare(json!({ "messages": [], "tool_choice": "auto" })).unwrap_err(), OWN_TOOLS);
    }

    #[test]
    fn prepare_takes_out_verso_and_keeps_the_rest() {
        let body = json!({
            "model": "test-model",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }],
            "verso": { "history": ["my_runs({}) → {}"] },
        });
        let prepared = prepare(body.clone()).unwrap();
        assert!(prepared.stream);
        assert_eq!(prepared.history, vec!["my_runs({}) → {}".to_string()]);
        assert_eq!(
            prepared.body,
            json!({
                "model": "test-model",
                "stream": true,
                "messages": [{ "role": "user", "content": "hi" }],
            })
        );
        assert!(!prepared.body.as_object().unwrap().contains_key("verso"));
    }

    #[test]
    fn prepare_reads_a_missing_verso_as_no_history() {
        let prepared = prepare(json!({ "messages": [] })).unwrap();
        assert!(!prepared.stream, "no `stream` is a plain answer");
        assert!(prepared.history.is_empty());
        assert!(!prepare(json!({ "messages": [], "stream": "yes" })).unwrap().stream);
        assert_eq!(prepare(json!({ "messages": [], "verso": {} })).unwrap().history, Vec::<String>::new());
        assert!(prepare(json!({ "messages": [], "verso": { "history": [] } })).unwrap().history.is_empty());
    }

    #[test]
    fn prepare_refuses_a_wrong_verso() {
        assert_eq!(prepare(json!({ "messages": [], "verso": { "history": "one" } })).unwrap_err(), BAD_HISTORY);
        assert!(prepare(json!({ "messages": [], "verso": { "history": [1] } })).is_err());
        assert!(prepare(json!({ "messages": [], "verso": { "groups": [] } })).is_err(), "an unknown key");
        assert!(prepare(json!({ "messages": [], "verso": [] })).is_err());
    }

    #[test]
    fn prepare_needs_a_list_of_messages() {
        assert!(prepare(json!({ "messages": {} })).is_err());
        assert!(prepare(json!({})).is_err());
        assert!(prepare(json!({ "messages": null })).is_err());
    }

    #[test]
    fn attachments_are_the_data_urls_of_the_user_messages() {
        let part = |url: &str| json!({ "type": "image_url", "image_url": { "url": url } });
        let messages = vec![
            json!({ "role": "system", "content": [{ "type": "text", "text": "s" }] }),
            json!({ "role": "user", "content": [
                part("data:image/png;base64,AA=="),
                { "type": "text", "text": "hi" },
                part("http://x/y.png"),
                part("/api/v1/artifacts/art_1/content"),
            ] }),
            json!({ "role": "assistant", "content": [{ "type": "image_url", "image_url": { "url": "data:x;base64,AA==" } }] }),
            json!({ "role": "user", "content": [part("data:text/plain;base64,b25l")] }),
            json!({ "role": "user", "content": "a plain question" }),
            json!({ "role": "user", "content": [{ "type": "text", "text": "no files" }] }),
        ];
        let urls: Vec<String> = attachments(&messages).unwrap().into_iter().map(|file| file.url).collect();
        assert_eq!(
            urls,
            vec!["data:image/png;base64,AA==".to_owned(), "data:text/plain;base64,b25l".to_owned()],
            "the order of the user messages is the numbering"
        );
        assert_eq!(attachments(&[]).unwrap(), Vec::<Attachment>::new());
        assert_eq!(attachments(&[json!({ "role": "user" })]).unwrap(), Vec::<Attachment>::new());
    }

    fn picture(url: &str) -> Value {
        json!({ "type": "image_url", "image_url": { "url": url } })
    }

    fn document(filename: &str, url: &str) -> Value {
        json!({ "type": "file", "file": { "filename": filename, "file_data": url } })
    }

    #[test]
    fn pictures_and_documents_share_one_numbering() {
        let messages = vec![
            json!({ "role": "user", "content": [
                document("../../report.pdf", "data:application/pdf;base64,AA=="),
                picture("data:image/png;base64,AA=="),
                picture("http://x/y.png"),
                document("notes.txt", "data:text/plain;base64,b25l"),
            ] }),
            json!({ "role": "assistant", "content": [document("no.txt", "data:text/plain;base64,AA==")] }),
            json!({ "role": "user", "content": [document("../../", "data:text/plain;base64,b25l")] }),
        ];
        let files = attachments(&messages).unwrap();
        assert_eq!(
            files.iter().map(|file| file.url.as_str()).collect::<Vec<_>>(),
            vec![
                "data:application/pdf;base64,AA==",
                "data:image/png;base64,AA==",
                "data:text/plain;base64,b25l",
                "data:text/plain;base64,b25l",
            ],
            "one numbering for the pictures and the documents, in the order of the parts"
        );
        assert_eq!(files[0].name.as_deref(), Some("report.pdf"), "the path parts are dropped");
        assert_eq!(files[1].name, None, "a picture carries no name");
        assert_eq!(files[2].name.as_deref(), Some("notes.txt"));
        // `clean_name` keeps `upload` for a name nothing is left of, so the file is stored under that name.
        assert_eq!(files[3].name.as_deref(), Some("upload"));
    }

    #[test]
    fn a_file_part_with_no_data_url_is_refused() {
        let bad = json!({ "role": "user", "content": [
            picture("data:image/png;base64,AA=="),
            { "type": "file", "file": { "filename": "x.pdf", "file_data": "/api/v1/files/f_1" } },
        ] });
        let why = attachments(&[bad]).unwrap_err();
        assert!(why.contains("attachment 2 is not a file"), "{why}");
        let bare = json!({ "role": "user", "content": [{ "type": "file" }] });
        assert!(attachments(&[bare]).is_err(), "no file at all");
        let plain = json!({ "role": "user", "content": [{ "type": "text", "text": "hi" }] });
        assert!(attachments(&[plain]).is_ok());
    }

    #[test]
    fn a_document_is_stored_under_a_name_that_is_no_path() {
        let messages = vec![json!({ "role": "user", "content": [
            document("../../x.pdf", "data:application/pdf;base64,AA=="),
            document("", "data:text/plain;base64,b25l"),
        ] })];
        let files = attachments(&messages).unwrap();
        assert_eq!(files[0].name.as_deref(), Some("x.pdf"), "the path parts are dropped");
        assert_eq!(files[1].name, None, "an empty name is no name, and the number names the file");
        assert_eq!(stored_name(1, "application/pdf", files[0].name.as_deref()), "x.pdf");
        assert_eq!(stored_name(2, "text/plain", None), "attachment-2.txt");
        assert_eq!(stored_name(1, "image/png", None), "attachment-1.png", "a picture is named by its number");
        assert_eq!(stored_name(3, "image/heic", None), "attachment-3.bin");
        assert_eq!(data_mime("data:application/pdf;base64,AA=="), Some("application/pdf"));
        assert_eq!(data_mime("http://x/y.pdf"), None);
    }

    #[test]
    fn a_file_part_becomes_a_line_of_text_for_the_engine() {
        let mut messages = vec![
            json!({ "role": "system", "content": "be kind" }),
            json!({ "role": "user", "content": [
                { "type": "text", "text": "read it" },
                document("report.pdf", "data:application/pdf;base64,AA=="),
                picture("data:image/png;base64,AA=="),
                document("", "data:text/plain;base64,b25l"),
            ] }),
        ];
        let files = attachments(&messages).unwrap();
        replace_files(&mut messages, &files);
        assert_eq!(messages[0]["content"], json!("be kind"));
        assert_eq!(messages[1]["content"][0], json!({ "type": "text", "text": "read it" }));
        assert_eq!(messages[1]["content"][1]["type"], json!("text"));
        assert_eq!(
            messages[1]["content"][1]["text"],
            json!("[attachment:1: report.pdf \u{2014} a file, pass it to a tool as {\"upload_id\": \"attachment:1\"}]"),
            "the model is told which attachment the part was, and its name"
        );
        assert_eq!(messages[1]["content"][2]["type"], json!("image_url"), "a picture goes as it is");
        assert_eq!(
            messages[1]["content"][3]["text"],
            json!(
                "[attachment:3: attachment-3.txt \u{2014} a file, pass it to a tool as {\"upload_id\": \"attachment:3\"}]"
            ),
            "a file with no name is named by its number"
        );
        let once = messages.clone();
        replace_files(&mut messages, &files);
        assert_eq!(messages, once, "what was replaced is no `file` part any more");
    }

    #[test]
    fn a_data_url_is_read_as_its_type_and_its_bytes() {
        assert_eq!(parse_data_url("data:text/plain;base64,b25l"), Some(("text/plain", b"one".to_vec())));
        assert_eq!(
            parse_data_url("data:image/png;charset=utf-8;base64,aGVsbG8="),
            Some(("image/png", b"hello".to_vec())),
            "a parameter changes nothing"
        );
        assert_eq!(parse_data_url("data:text/plain;base64,"), Some(("text/plain", Vec::new())), "an empty file");
        assert_eq!(parse_data_url("http://x/y.png"), None, "another URL is no attachment");
        assert_eq!(parse_data_url("data:text/plain,hello"), None, "only base64 is read");
        assert_eq!(parse_data_url("data:;base64,AA=="), None, "no media type");
        assert_eq!(parse_data_url("data:text/plain;base64,!!!!"), None, "not base64 at all");
        assert_eq!(parse_data_url("data:text/plain;base64,AA"), None, "not base64 of a whole byte");
        assert_eq!(parse_data_url("data"), None);
        assert_eq!(parse_data_url(""), None);
    }

    #[test]
    fn a_payload_over_the_limit_is_refused_before_it_is_decoded() {
        assert_eq!(decoded_size(0), 0);
        assert_eq!(decoded_size(8), 6, "four characters stand for three bytes");
        assert_eq!(data_payload("data:text/plain;base64,AAA="), Some("AAA="));
        assert_eq!(data_payload("http://x/y.png"), None);
        assert!(!over_the_limit("AAAA"), "a short payload is well within the limit");
        // Just over 20 MiB of bytes, built from nothing but `AAAA`: no decoding of it is needed to refuse it.
        let groups = MAX_ATTACHMENT_BYTES / 3 + 1;
        let payload: String = std::iter::repeat_n("AAAA", groups).collect();
        assert!(over_the_limit(&payload), "{} groups are more than 20 MiB", groups);
        assert!(!over_the_limit(&"AAAA".repeat(groups - 1)), "one group less still fits");
        assert!(over_the_limit(&format!("  {payload}  ")), "spaces around it change nothing");
        assert!(parse_data_url(&format!("data:text/plain;base64,{payload}")).is_some(), "the URL itself parses");
    }

    #[test]
    fn a_stored_name_comes_from_the_media_type() {
        assert_eq!(name_for("image/png"), "png");
        assert_eq!(name_for("image/jpeg"), "jpg", "jpeg is jpg");
        assert_eq!(name_for("image/jpg"), "jpg");
        assert_eq!(name_for("image/webp"), "webp");
        assert_eq!(name_for("image/gif"), "gif");
        assert_eq!(name_for("application/pdf"), "pdf");
        assert_eq!(name_for("text/plain"), "txt");
        assert_eq!(name_for("image/heic"), "bin", "an unknown type is a binary");
        assert_eq!(name_for(""), "bin");
    }

    #[test]
    fn the_attachments_a_call_asks_for_are_found() {
        let args = json!({
            "text": { "upload_id": "attachment:2" },
            "plain": { "upload_id": "upl_1" },
            "more": { "upload_id": "attachment:1" },
            "nested": { "text": { "upload_id": "attachment:3" } },
            "extra": { "upload_id": "attachment:4", "x": 1 },
            "raw": "attachment:5",
            "zero": { "upload_id": "attachment:0" },
        });
        assert_eq!(attachment_refs(&args), vec![2, 1], "not in a nested object, and only that exact shape");
        assert_eq!(attachment_refs(&json!({})), Vec::<usize>::new());
        assert_eq!(attachment_refs(&json!([])), Vec::<usize>::new());
        assert_eq!(attachment_refs(&Value::Null), Vec::<usize>::new());
        let mut filled = args.clone();
        set_attachment(&mut filled, 2, "upl_new");
        set_attachment(&mut filled, 1, "upl_old");
        assert_eq!(filled["text"], json!({ "upload_id": "upl_new" }));
        assert_eq!(filled["more"], json!({ "upload_id": "upl_old" }));
        assert_eq!(filled["plain"], args["plain"], "another field is left alone");
        assert_eq!(filled["nested"], args["nested"]);
        assert_eq!(filled["extra"], args["extra"]);
        assert_eq!(attachment_refs(&filled), Vec::<usize>::new(), "what was replaced is asked for no more");
        let mut many = json!({
            "mask": { "upload_id": "attachment:3" },
            "items": [{ "photo": { "upload_id": "attachment:1" } }, "junk", { "photo": { "upload_id": "attachment:2" } }],
        });
        assert_eq!(attachment_refs(&many), vec![3, 1, 2], "the files of every run of one call");
        set_attachment(&mut many, 2, "upl_two");
        assert_eq!(many["items"][2]["photo"], json!({ "upload_id": "upl_two" }));
        assert_eq!(attachment_refs(&many), vec![3, 1]);
        let mut list = json!({ "clips": [{ "upload_id": "attachment:2" }, { "upload_id": "attachment:1" }] });
        assert_eq!(attachment_refs(&list), vec![2, 1], "the files of one field");
        set_attachment(&mut list, 1, "upl_one");
        assert_eq!(list["clips"][1], json!({ "upload_id": "upl_one" }));
    }

    #[test]
    fn the_model_is_told_of_the_attachments_of_the_chat() {
        let none: Vec<Attachment> = Vec::new();
        assert_eq!(with_attachments("GO", &none), "GO", "nothing attached adds no line");
        let files = vec![
            Attachment { url: "data:image/png;base64,AA==".to_owned(), name: None },
            Attachment { url: "data:application/pdf;base64,AA==".to_owned(), name: Some("report.pdf".to_owned()) },
        ];
        let text = with_attachments("GO", &files);
        assert!(text.starts_with("GO\n\n"), "{text}");
        assert_eq!(text, format!("GO\n\n{}", attachment_note(&files)));
        assert!(text.contains("The user attached 2 file(s)"), "{text}");
        assert!(text.contains("attachment:1, attachment:2 report.pdf, in order."), "{text}");
        assert!(text.contains(r#"{"upload_id": "attachment:K"}"#), "{text}");
        let one = attachment_note(&files[..1]);
        assert!(one.contains("attachment:1") && !one.contains("report.pdf"), "{one}");
    }

    #[test]
    fn instructions_go_before_a_system_message() {
        let mut messages =
            vec![json!({ "role": "system", "content": "be kind" }), json!({ "role": "user", "content": "hi" })];
        add_instructions(&mut messages, "GO", &[]);
        assert_eq!(messages.len(), 2, "one system message only");
        assert_eq!(messages[0]["content"], json!("GO\n\nbe kind"));
    }

    #[test]
    fn instructions_join_a_system_message_of_parts() {
        let mut messages = vec![json!({ "role": "system", "content": [{ "type": "text", "text": "be kind" }] })];
        add_instructions(&mut messages, "GO", &["my_runs({}) → {}".to_string()]);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], json!("system"));
        assert_eq!(
            messages[0]["content"][0],
            json!({ "type": "text", "text": "GO\n\nEarlier tool calls in this chat:\nmy_runs({}) → {}" })
        );
        assert_eq!(messages[0]["content"][1]["text"], json!("be kind"));
    }

    #[test]
    fn instructions_are_added_when_no_system_message_comes_first() {
        let mut messages = vec![json!({ "role": "user", "content": "hi" })];
        add_instructions(&mut messages, "GO", &[]);
        assert_eq!(messages[0], json!({ "role": "system", "content": "GO" }));
        assert_eq!(messages[1]["content"], json!("hi"));
        let mut empty: Vec<Value> = Vec::new();
        add_instructions(&mut empty, "GO", &[]);
        assert_eq!(empty, vec![json!({ "role": "system", "content": "GO" })]);
    }

    #[test]
    fn tools_param_is_empty_without_tools() {
        // `ModelTool` is built in `llm.rs`, which keeps its own kind; here only the empty list is checked.
        assert_eq!(tools_param(&[]), json!([]));
    }

    #[test]
    fn sse_reads_whole_events() {
        let mut sse = Sse::new();
        let out = sse.feed(b": a comment\nevent: message\nid: 7\ndata: {\"a\":1}\n\ndata: {\"b\":2}\n\n");
        assert_eq!(out, vec![r#"{"a":1}"#.to_string(), r#"{"b":2}"#.to_string()]);
        // A field without a space, and several data lines of one event.
        let out = sse.feed(b"data:{\"c\":3}\ndata: more\n\n");
        assert_eq!(out, vec!["{\"c\":3}\nmore".to_string()]);
    }

    #[test]
    fn sse_tolerates_crlf_and_keeps_an_incomplete_tail() {
        let mut sse = Sse::new();
        assert_eq!(sse.feed(b"data: {\"a\":1}\r\n\r\n"), vec![r#"{"a":1}"#.to_string()]);
        assert!(sse.feed(b"data: {\"a\"").is_empty());
        assert!(sse.feed(b":1}\n").is_empty(), "the event is not ended yet");
        assert_eq!(sse.feed(b"\n"), vec![r#"{"a":1}"#.to_string()]);
    }

    #[test]
    fn sse_does_not_break_on_bytes_that_are_not_text() {
        let mut sse = Sse::new();
        let bytes: Vec<u8> = b"data: x".iter().copied().chain([0xff]).chain(b"y\n\n".iter().copied()).collect();
        assert_eq!(sse.feed(&bytes), vec!["x\u{fffd}y".to_string()]);
    }

    #[test]
    fn sse_keeps_a_character_a_chunk_cuts_in_half() {
        let payload = r#"{"choices":[{"delta":{"content":"привет"}}]}"#; // cyrillic-ok
        let line = format!("data: {payload}\n\n");
        let bytes = line.as_bytes();
        // The two chunks break inside one letter: the first ends with its first byte, the next starts with its
        // second. Decoding every chunk on its own would turn both halves into U+FFFD.
        let at = line.find("привет").unwrap() + 1; // cyrillic-ok
        let mut sse = Sse::new();
        assert!(sse.feed(&bytes[..at]).is_empty(), "the event is not ended yet");
        assert_eq!(sse.feed(&bytes[at..]), vec![payload.to_string()]);
        // The whole answer comes back whole however the pieces are cut.
        let mut split = Sse::new();
        let fed: Vec<String> = bytes.chunks(5).flat_map(|piece| split.feed(piece)).collect();
        assert_eq!(fed, vec![payload.to_string()]);
    }

    #[test]
    fn absorb_reads_the_text_of_the_answer() {
        let mut turn = Turn::default();
        assert_eq!(turn.absorb(&chunk(json!({ "role": "assistant", "content": "He" }))), Absorbed::Forward);
        assert_eq!(turn.absorb(&chunk(json!({ "content": "llo" }))), Absorbed::Forward);
        assert_eq!(turn.content, "Hello");
        assert_eq!(turn.finish, None);
        assert!(!turn.wants_tools());
        assert_eq!(turn.absorb(&chunk(json!({ "content": "!" }))), Absorbed::Forward);
    }

    #[test]
    fn absorb_merges_the_pieces_of_one_call() {
        let mut turn = Turn::default();
        let first = json!({ "choices": [ { "delta": { "tool_calls": [
            { "index": 0, "id": "c1", "type": "function", "function": { "name": "station_status", "arguments": "" } }
        ] }, "finish_reason": null } ] });
        let more = chunk(json!({ "tool_calls": [ { "index": 0, "function": { "arguments": "{\"a\":" } } ] }));
        let end = json!({
            "choices": [ { "delta": { "tool_calls": [ { "function": { "arguments": "1}" } } ] }, "finish_reason": "tool_calls" } ],
            "usage": { "prompt_tokens": 3, "completion_tokens": 4 },
        });
        let far = chunk(json!({ "tool_calls": [{ "index": u64::from(u32::MAX), "id": "x" }] }));
        assert_eq!(turn.absorb(&far), Absorbed::Hold);
        assert!(turn.calls.is_empty(), "a broken number must not take the memory");
        assert_eq!(turn.absorb(&first), Absorbed::Hold);
        assert_eq!(turn.absorb(&more), Absorbed::Hold);
        assert_eq!(turn.absorb(&end), Absorbed::Hold);
        assert!(turn.wants_tools());
        assert_eq!(turn.finish.as_deref(), Some("tool_calls"));
        assert_eq!(turn.usage, Some(json!({ "prompt_tokens": 3, "completion_tokens": 4 })));
        assert_eq!(
            turn.calls,
            vec![Call { id: "c1".into(), name: "station_status".into(), arguments: "{\"a\":1}".into() }]
        );
        assert_eq!(turn.content, "");
    }

    #[test]
    fn absorb_keeps_two_calls_apart_and_forwards_a_plain_end() {
        let mut turn = Turn::default();
        turn.absorb(&chunk(
            json!({ "tool_calls": [ { "id": "c1", "function": { "name": "my_runs", "arguments": "{}" } } ] }),
        ));
        // No index means the first call, so this one is kept with it.
        turn.absorb(&chunk(json!({ "tool_calls": [ { "function": { "arguments": "!!" } } ] })));
        assert_eq!(turn.calls, vec![Call { id: "c1".into(), name: "my_runs".into(), arguments: "{}!!".into() }]);
        let two = chunk(json!({ "tool_calls": [ { "index": 1, "id": "c2", "function": { "name": "run_status" } } ] }));
        turn.absorb(&two);
        assert_eq!(turn.calls.len(), 2);
        assert_eq!((turn.calls[1].id.as_str(), turn.calls[1].name.as_str()), ("c2", "run_status"));
        // The `finish_reason` is a field of the choice, not of the delta.
        let end = json!({ "choices": [ { "index": 0, "delta": { "content": "x" }, "finish_reason": "stop" } ] });
        assert_eq!(turn.absorb(&end), Absorbed::Forward);
        assert_eq!(turn.finish.as_deref(), Some("stop"));
    }

    #[test]
    fn messages_of_a_turn() {
        let mut turn = Turn::default();
        assert_eq!(assistant_message(&turn), json!({ "role": "assistant", "content": null, "tool_calls": [] }));
        turn.absorb(&chunk(json!({ "content": "done" })));
        turn.absorb(&chunk(json!({ "tool_calls": [ { "index": 0, "id": "c1", "function": { "name": "my_runs", "arguments": "{}" } } ] })));
        assert_eq!(
            assistant_message(&turn),
            json!({
                "role": "assistant",
                "content": "done",
                "tool_calls": [ { "id": "c1", "type": "function", "function": { "name": "my_runs", "arguments": "{}" } } ],
            })
        );
        assert_eq!(
            tool_message(&turn.calls[0], "{\"runs\":[]}"),
            json!({ "role": "tool", "tool_call_id": "c1", "content": "{\"runs\":[]}" })
        );
    }

    #[test]
    fn compress_shortens_the_older_groups_only() {
        let long = "x".repeat(400);
        let mut messages = vec![
            json!({ "role": "user", "content": "q" }),
            tool_message_with(&long),
            tool_message_with(&long),
            json!({ "role": "assistant", "content": "m" }),
            tool_message_with("short"),
        ];
        compress(&mut messages, 1);
        assert_eq!(messages[0]["content"], json!("q"));
        for at in [1, 2] {
            let text = messages[at]["content"].as_str().unwrap();
            assert!(text.starts_with(&format!("{SHORT_PREFIX}400 characters, shortened] ")), "{text}");
            // The prefix, `400 characters, shortened] `, the 200 kept characters and the one ellipsis: 245 in all.
            let wanted = format!("{SHORT_PREFIX}400 characters, shortened] {}…", "x".repeat(SHORT_HEAD));
            assert_eq!(text, wanted, "{text}");
            assert_eq!(text.chars().count(), wanted.chars().count(), "{text}");
            assert!(text.ends_with('…'));
        }
        assert_eq!(messages[4]["content"], json!("short"));
        let once = messages.clone();
        compress(&mut messages, 1);
        assert_eq!(messages, once, "shortening twice changes nothing");
        // A result of 300 characters is not a problem yet.
        let mut small = vec![tool_message_with(&"y".repeat(SHORT_AFTER))];
        compress(&mut small, 0);
        assert_eq!(small[0]["content"], json!("y".repeat(SHORT_AFTER)));
        // With nothing kept, even the newest group is shortened.
        compress(&mut messages, 0);
        assert_eq!(messages[4]["content"], json!("short"), "a short result stays as it is");
        let mut all = vec![tool_message_with(&long)];
        compress(&mut all, 0);
        assert!(all[0]["content"].as_str().unwrap().starts_with(SHORT_PREFIX));
    }

    #[test]
    fn summary_is_one_short_line_per_call() {
        assert_eq!(summary(&[]), "");
        assert_eq!(
            summary(&[record("my_runs", "{\"limit\":5}", "{\"runs\":[]}")]),
            "my_runs({\"limit\":5}) → {\"runs\":[]}"
        );
        let many = record("my_runs", &"a".repeat(200), &format!("one\ntwo {}", "b".repeat(200)));
        let mut failed = record("run_status", "{}", "The run is gone");
        failed.failed = true;
        assert_eq!(
            summary(&[many, failed]),
            format!(
                "my_runs({}…) → one two {}…\nrun_status({{}}) → failed: The run is gone",
                "a".repeat(MAX_ARGS),
                "b".repeat(MAX_RESULT - 8)
            )
        );
    }

    #[test]
    fn summary_stays_under_its_cap_and_says_what_it_dropped() {
        let records: Vec<Record> =
            (0..100).map(|i| record(&format!("tool_{i}"), &"a".repeat(200), &"b".repeat(200))).collect();
        let text = summary(&records);
        assert!(text.chars().count() <= MAX_SUMMARY, "{} characters", text.chars().count());
        assert!(text.starts_with(&format!("{CUT_NOTE}\n")), "{text}");
        assert!(text.contains("tool_99"), "the newest calls stay");
        assert!(!text.contains("tool_0\n"), "the oldest calls go");
    }

    #[test]
    fn the_same_call_is_found_before_it_is_made_again() {
        let records = vec![record("my_runs", "{\"limit\":5}", "{\"runs\":[]}")];
        assert!(
            same_as_before(&records, "my_runs", "{\"limit\": 5}", "{\"runs\":[]}"),
            "the same arguments, written otherwise"
        );
        assert!(!same_as_before(&records, "my_runs", "{\"limit\":5,\"x\":1}", "{\"runs\":[]}"));
        assert!(!same_as_before(&records, "run_status", "{\"limit\":5}", "{\"runs\":[]}"), "another tool");
        assert!(!same_as_before(&records, "my_runs", "{\"limit\":5}", "{}"), "another result");
        assert!(!same_as_before(&[], "my_runs", "{}", "{}"));
        assert!(same_as_before(&[record("t", "not json", "r")], "t", "not json", "r"), "plain text compares as text");
    }

    #[test]
    fn events_and_their_server_sent_form() {
        let value = event("step", json!({ "tool": "station_status", "step": 1 }));
        assert_eq!(
            value,
            json!({ "object": "verso.event", "choices": [], "verso": { "event": "step", "tool": "station_status", "step": 1 } })
        );
        // A data that is no object adds nothing.
        assert_eq!(
            event("done", json!([1, 2])),
            json!({ "object": "verso.event", "choices": [], "verso": { "event": "done" } })
        );
        let text = sse(&value);
        assert!(text.starts_with("data: ") && text.ends_with("\n\n"), "{text}");
        let parsed: Value = serde_json::from_str(text.trim_start_matches("data: ").trim_end()).unwrap();
        assert_eq!(parsed, value);
        // What the parser gives back is what the server sent.
        let mut sse = Sse::new();
        let fed: Vec<Vec<u8>> = (text.as_bytes().to_vec().chunks(7)).map(|c| c.to_vec()).collect();
        let payloads: Vec<String> = fed.iter().flat_map(|piece| sse.feed(piece)).collect();
        assert_eq!(payloads, vec![text.trim_start_matches("data: ").trim_end().to_string()]);
    }

    fn consent(run_id: &str, tool: &str, estimate_seconds: Option<u64>, chat_unavailable: bool) -> llm::Consent {
        llm::Consent { work: llm::Work::Run(run_id.into()), tool: tool.into(), estimate_seconds, chat_unavailable }
    }

    #[test]
    fn the_consent_event_lists_the_runs_that_wait() {
        let consents = vec![
            consent("run_1", "upscale", Some(90), false),
            consent("run_2", "upscale", None, true),
            consent("run_1", "upscale", Some(90), false),
        ];
        assert_eq!(
            consent_event(&consents),
            event(
                "consent_needed",
                json!({
                    "runs": [
                        { "run_id": "run_1", "tool": "upscale", "estimate_seconds": 90 },
                        { "run_id": "run_2", "tool": "upscale" },
                    ],
                    "chat_unavailable": true,
                })
            ),
            "a run named twice is listed once, and no estimate is shown for `run_2`"
        );
        // Nothing waiting is still one event, with no runs and the chat as it is.
        let many = llm::Consent {
            work: llm::Work::Batch { id: "bat_1".into(), runs: 100 },
            tool: "draw".into(),
            estimate_seconds: Some(900),
            chat_unavailable: true,
        };
        assert_eq!(
            consent_event(&[many.clone(), many])["verso"]["runs"],
            json!([{ "batch_id": "bat_1", "count": 100, "tool": "draw", "estimate_seconds": 900 }]),
            "a batch is one entry with one consent"
        );
        assert_eq!(consent_event(&[]), event("consent_needed", json!({ "runs": [], "chat_unavailable": false })));
        let quiet = vec![consent("run_3", "caption", None, false)];
        assert_eq!(consent_event(&quiet)["verso"]["chat_unavailable"], json!(false));
        assert_eq!(consent_event(&quiet)["verso"]["runs"][0], json!({ "run_id": "run_3", "tool": "caption" }));
    }

    /// One piece of the engine's stream, as it comes on the wire.
    fn piece(content: Option<&str>, finish: Option<&str>) -> String {
        let mut choice = json!({ "index": 0, "delta": {}, "finish_reason": finish });
        if let Some(text) = content {
            choice["delta"]["content"] = json!(text);
        }
        serde_json::to_string(&json!({ "choices": [choice] })).unwrap()
    }

    #[test]
    fn a_plain_answer_joins_the_pieces_of_the_stream() {
        let chunks = vec![piece(Some("He"), None), piece(Some("llo"), None), piece(Some("!"), Some("stop"))];
        let answer = plain_answer("test-model", &chunks, &[]);
        assert_eq!(answer["object"], json!("chat.completion"));
        assert_eq!(answer["model"], json!("test-model"));
        assert_eq!(answer["choices"][0]["message"], json!({ "role": "assistant", "content": "Hello!" }));
        assert_eq!(answer["choices"][0]["index"], json!(0));
        assert_eq!(answer["choices"][0]["finish_reason"], json!("stop"));
        assert!(answer["id"].as_str().unwrap().starts_with("chatcmpl-verso-"), "{}", answer["id"]);
        assert!(answer["created"].as_u64().unwrap() > 0);
        assert_eq!(answer["verso"]["events"], json!([]));
    }

    #[test]
    fn a_plain_answer_falls_back_when_the_engine_said_nothing() {
        let answer = plain_answer("", &[], &[]);
        assert_eq!(answer["choices"][0]["message"]["content"], json!(""), "no `model` is an empty model");
        assert_eq!(answer["choices"][0]["finish_reason"], json!("stop"), "a missing reason is `stop`");
        assert!(answer.get("usage").is_none(), "no usage is left out");
    }

    #[test]
    fn a_plain_answer_keeps_the_usage_and_the_events() {
        let mut chunks = vec![piece(Some("x"), Some("length"))];
        chunks.push(r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":4}}"#.to_owned());
        let events = vec![event("tool_call", json!({ "id": "c1", "name": "my_runs" }))];
        let answer = plain_answer("m", &chunks, &events);
        assert_eq!(answer["usage"], json!({ "prompt_tokens": 3, "completion_tokens": 4 }));
        assert_eq!(answer["choices"][0]["finish_reason"], json!("length"), "the last reason of the stream");
        assert_eq!(answer["choices"][0]["message"]["content"], json!("x"));
        assert_eq!(answer["verso"]["events"], json!([events[0]]), "the tool calls stay in the events");
        // A piece that is no JSON is simply of no use.
        let mut odd = vec!["not json".to_owned()];
        odd.extend(chunks);
        assert_eq!(content_of(&odd), "x");
    }

    #[test]
    fn the_message_of_the_last_error_event_is_the_one_read() {
        assert_eq!(last_error(&[]), None);
        let events = vec![
            event("tool_call", json!({ "id": "c1", "name": "my_runs" })),
            event("error", json!({ "message": "the engine refused" })),
            event("error", json!({ "message": BROKEN })),
        ];
        assert_eq!(last_error(&events).as_deref(), Some(BROKEN), "the last of them is the reason the answer stopped");
        let none = vec![event("summary", json!({ "text": "my_runs({}) → {}" }))];
        assert_eq!(last_error(&none), None);
    }

    #[test]
    fn the_tokens_of_one_step_are_read_as_the_journal_keeps_them() {
        assert_eq!(tokens(&None), None);
        assert_eq!(tokens(&Some(json!({ "prompt_tokens": 2 }))), None, "a half usage is no usage");
        assert_eq!(tokens(&Some(json!({ "prompt_tokens": 2, "completion_tokens": 3 }))), Some((2, 3)));
    }

    #[test]
    fn the_journal_counts_every_step() {
        let first = json!({ "prompt_tokens": 2, "completion_tokens": 3 });
        let second = json!({ "prompt_tokens": 5, "completion_tokens": 7 });
        assert_eq!(add_tokens(None, &None), None);
        assert_eq!(add_tokens(None, &Some(json!({ "prompt_tokens": 2 }))), None, "a half usage adds nothing");
        let one = add_tokens(None, &Some(first.clone()));
        assert_eq!(one, Some((2, 3)));
        assert_eq!(add_tokens(one, &Some(second.clone())), Some((7, 10)), "both steps together");
        assert_eq!(add_tokens(Some((7, 10)), &None), Some((7, 10)), "a step without usage changes nothing");
        assert_eq!(add_tokens(None, &Some(second)), Some((5, 7)), "one step on its own");
    }

    #[test]
    fn a_new_answer_has_nothing_and_is_no_cancelled_one() {
        let done = Done::new();
        assert!(done.tokens.is_none());
        assert!(!done.failed);
        assert!(!done.gone, "an answer that has not begun is no request a client left");
        let lost = Done::new().lost();
        assert!(lost.gone);
        assert!(!lost.failed, "a client that left is no engine failure");
        assert!(lost.tokens.is_none());
    }

    #[test]
    fn a_payload_is_framed_as_one_event() {
        assert_eq!(framed(r#"{"a":1}"#), "data: {\"a\":1}\n\n");
        let mut sse = Sse::new();
        // The framing is read back by `Sse`, so the client sees the payload as it was sent.
        assert_eq!(sse.feed(framed(r#"{"a":1}"#).as_bytes()), vec![r#"{"a":1}"#.to_string()]);
        // The end of a stream is the event an OpenAI client waits for, and no JSON of its own.
        assert_eq!(framed("[DONE]"), "data: [DONE]\n\n");
        assert_eq!(sse.feed(b"data: [DONE]\n\n"), vec!["[DONE]".to_string()]);
    }

    #[test]
    fn the_next_step_is_asked_with_the_calls_and_their_results() {
        let body = json!({ "model": "test-model", "stream": true, "messages": [{ "role": "user", "content": "hi" }] });
        let called = vec![
            json!({ "role": "assistant", "content": null, "tool_calls": [] }),
            json!({ "role": "tool", "tool_call_id": "c1", "content": "{\"runs\":[]}" }),
        ];
        let next = next_body(&body, &called);
        assert_eq!(next["messages"], json!(called), "the calls and their results go to the engine");
        assert_eq!(next["model"], json!("test-model"), "the rest of the body stays");
        assert_eq!(next["stream"], json!(true));
        assert_eq!(body["messages"], json!([{"role":"user","content":"hi"}]));
    }
}
