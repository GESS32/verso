//! Documents in the requests to the chat engine. Many engines take text and pictures only and drop a PDF without a
//! word. With `--chat-documents TOOL_ID` the server replaces each document of a `/v1` request (Anthropic `document`,
//! Chat Completions `file`, Responses `input_file`) and of a chat tool with its text in a `<document>` tag, and the
//! pages that have no text with their pictures. A plain text file is taken as it is; anything else is read by the
//! tool, a package in its usual sandbox: the server itself parses no formats.
//!
//! The contract of the tool (docs/tools.md): the file goes in its field `document`, `page_images` is true if it
//! has such a field; the text files and the pictures it leaves in the output directory, by name, are the document.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::{App, executor, tools};

/// Documents read at the same time; the others wait. Reading is short, but a scan takes a whole processor core.
const AT_ONCE: usize = 2;
/// An agent sends the same document with every step of a conversation: what was read is kept, up to this much.
const CACHE_ENTRIES: usize = 32;
const CACHE_BYTES: usize = 64 << 20;

/// What the tool made of one document.
#[derive(Debug)]
pub(crate) struct Document {
    pub text: String,
    /// The media type and the bytes in base64, in the order of the pages.
    pub pictures: Vec<(String, String)>,
}

impl Document {
    fn size(&self) -> usize {
        self.text.len() + self.pictures.iter().map(|(_, data)| data.len()).sum::<usize>()
    }
}

/// The setting `--chat-documents` and the documents read lately.
pub struct Documents {
    /// The tool that reads documents; without it they go to the engine as they came.
    pub tool: Option<String>,
    /// The latest one is the last. The key is a hash: the document itself is not kept.
    cache: Mutex<VecDeque<([u8; 32], Arc<Document>)>>,
    turn: Semaphore,
}

impl Default for Documents {
    fn default() -> Self {
        Self { tool: None, cache: Default::default(), turn: Semaphore::new(AT_ONCE) }
    }
}

impl Documents {
    fn cached(&self, key: &[u8; 32]) -> Option<Arc<Document>> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let found = cache.iter().position(|(k, _)| k == key)?;
        let entry = cache.remove(found)?;
        cache.push_back(entry.clone());
        Some(entry.1)
    }

    fn keep(&self, key: [u8; 32], document: Arc<Document>) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.push_back((key, document));
        while cache.len() > CACHE_ENTRIES || cache.iter().map(|(_, d)| d.size()).sum::<usize>() > CACHE_BYTES {
            cache.pop_front();
        }
    }
}

/// Read a document of any format; an error is a sentence for the model or the user.
pub(crate) async fn read(app: &App, name: &str, data: &[u8]) -> Result<Arc<Document>, String> {
    if let Some(text) = plain_text(data) {
        return Ok(Arc::new(Document { text: text.to_owned(), pictures: vec![] }));
    }
    let tool_id = app.documents.tool.as_deref().ok_or("the station reads no documents")?;
    let manifest = tools::find(app, tool_id, None).await.map_err(|e| e.to_string())?;
    let manifest = manifest.ok_or_else(|| format!("the station has no tool {tool_id}"))?;
    if let Some(reason) = tools::unavailable_reason(app, &manifest).await {
        return Err(format!("{tool_id}: {reason}"));
    }
    // Another language of its text recognition, say, makes another document.
    let settings = tools::settings(app, &manifest).await?.to_string();
    let mut key = Sha256::new();
    let version = manifest.version.to_string();
    for part in [manifest.id.as_bytes(), version.as_bytes(), settings.as_bytes(), name.as_bytes(), data] {
        key.update((part.len() as u64).to_le_bytes());
        key.update(part);
    }
    let key = key.finalize().into();
    if let Some(document) = app.documents.cached(&key) {
        return Ok(document);
    }
    let _turn = app.documents.turn.acquire().await.map_err(|e| e.to_string())?;
    // The same document may have been read while this request waited.
    if let Some(document) = app.documents.cached(&key) {
        return Ok(document);
    }
    let document = Arc::new(executor::read_document(app, &manifest, name, data).await?);
    app.documents.keep(key, document.clone());
    Ok(document)
}

/// The text of a file that is plain text. A PDF may consist of printable characters only.
fn plain_text(data: &[u8]) -> Option<&str> {
    let pdf = data[..data.len().min(1024)].windows(5).any(|w| w == b"%PDF-");
    std::str::from_utf8(data).ok().filter(|t| !pdf && !t.contains('\0')).map(|t| t.trim_start_matches('\u{feff}'))
}

/// The format of a request: each names a document and a picture in its own way.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Api {
    Chat,
    Messages,
    Responses,
}

impl Api {
    /// By the path under `/v1`, without a query.
    fn of(path: &str) -> Option<Self> {
        match path {
            "/chat/completions" => Some(Self::Chat),
            "/messages" | "/messages/count_tokens" => Some(Self::Messages),
            "/responses" => Some(Self::Responses),
            _ => None,
        }
    }

    /// The `type` of a document part.
    fn document(self) -> &'static str {
        match self {
            Self::Chat => "file",
            Self::Messages => "document",
            Self::Responses => "input_file",
        }
    }

    fn text(self, text: String) -> Value {
        json!({ "type": if self == Self::Responses { "input_text" } else { "text" }, "text": text })
    }

    fn picture(self, media: &str, data: &str) -> Value {
        let url = || format!("data:{media};base64,{data}");
        match self {
            Self::Chat => json!({ "type": "image_url", "image_url": { "url": url() } }),
            Self::Messages => {
                json!({ "type": "image", "source": { "type": "base64", "media_type": media, "data": data } })
            }
            Self::Responses => json!({ "type": "input_image", "image_url": url() }),
        }
    }

    /// The parts that stand for a document, read or not.
    pub(crate) fn parts(self, name: &str, context: &str, read: Result<Arc<Document>, String>) -> Vec<Value> {
        let context = if context.is_empty() { String::new() } else { format!("<context>{context}</context>\n") };
        let tag = |body: &str| {
            let name = json!(if name.is_empty() { "document" } else { name });
            self.text(format!("<document name={name}>\n{context}{}\n</document>", body.trim_end()))
        };
        match read {
            Ok(document) => std::iter::once(tag(&document.text))
                .chain(document.pictures.iter().map(|(media, data)| self.picture(media, data)))
                .collect(),
            // The model says what went wrong; the request itself is fine.
            Err(e) => vec![tag(&format!("[could not read this document: {e}]"))],
        }
    }
}

/// A document part of a request.
#[derive(Debug, PartialEq)]
enum Part {
    File {
        name: String,
        context: String,
        data: Vec<u8>,
    },
    /// The client gave the document as parts of a message already.
    Ready(Vec<Value>),
    /// Not given in the request itself, or broken: why.
    Unread {
        name: String,
        why: String,
    },
}

fn is_document(part: &Value, api: Api) -> bool {
    part["type"] == api.document()
}

fn part_of(part: &Value, api: Api) -> Part {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let (name, data) = match api {
        Api::Messages => {
            let (name, source) = (text(&part["title"]), &part["source"]);
            let data = match source["type"].as_str().unwrap_or_default() {
                "base64" => decode(source["data"].as_str().unwrap_or_default()),
                "text" => Ok(text(&source["data"]).into_bytes()),
                "content" => {
                    return Part::Ready(match &source["content"] {
                        Value::Array(parts) => parts.clone(),
                        other => vec![api.text(text(other))],
                    });
                }
                other => Err(format!("the source \"{other}\" is not supported")),
            };
            (name, data)
        }
        Api::Chat => (text(&part["file"]["filename"]), data_url(&part["file"]["file_data"])),
        Api::Responses => (text(&part["filename"]), data_url(&part["file_data"])),
    };
    match data {
        Ok(data) => Part::File { name, context: text(&part["context"]), data },
        Err(why) => Part::Unread { name, why },
    }
}

fn decode(text: &str) -> Result<Vec<u8>, String> {
    let wrapped = text.bytes().any(|b| b.is_ascii_whitespace());
    let text =
        if wrapped { text.split_ascii_whitespace().collect::<String>().into() } else { std::borrow::Cow::from(text) };
    BASE64.decode(text.as_bytes()).map_err(|_| "its data is not base64".to_owned())
}

/// A file in the request itself; a link or the ID of a file kept elsewhere is not followed.
fn data_url(value: &Value) -> Result<Vec<u8>, String> {
    let url = value.as_str().and_then(|u| u.strip_prefix("data:")).and_then(|u| u.split_once(','));
    let (kind, data) = url.ok_or("it is not in the request as a data: URL")?;
    if kind.ends_with(";base64") { decode(data) } else { Err("its data: URL is not in base64".to_owned()) }
}

/// Call `f` with every list of parts in the messages, the inner lists of tool results first.
fn each_list(request: &mut Value, api: Api, f: &mut impl FnMut(&mut Vec<Value>)) {
    let messages = &mut request[if api == Api::Responses { "input" } else { "messages" }];
    for message in messages.as_array_mut().into_iter().flatten() {
        let Some(parts) = message.get_mut("content").and_then(Value::as_array_mut) else { continue };
        for part in parts.iter_mut().filter(|p| p["type"] == "tool_result") {
            if let Some(inner) = part.get_mut("content").and_then(Value::as_array_mut) {
                f(inner);
            }
        }
        f(parts);
    }
}

/// The request with its documents as text and pictures; `None` if it has none, or is not JSON: the engine says so.
pub(crate) async fn replace(app: &App, path: &str, body: &[u8]) -> Option<Bytes> {
    app.documents.tool.as_ref()?;
    let api = Api::of(path)?;
    let quoted = format!("\"{}\"", api.document());
    // Most requests have no documents and go on without being parsed.
    if !body.windows(quoted.len()).any(|w| w == quoted.as_bytes()) {
        return None;
    }
    let mut request: Value = serde_json::from_slice(body).ok().filter(Value::is_object)?;
    let mut found = vec![];
    each_list(&mut request, api, &mut |list| {
        found.extend(list.iter().filter(|p| is_document(p, api)).map(|p| part_of(p, api)));
    });
    if found.is_empty() {
        return None;
    }
    let mut ready = VecDeque::new();
    for part in found {
        ready.push_back(match part {
            Part::File { name, context, data } => {
                let read = read(app, &name, &data).await;
                if let Err(e) = &read {
                    eprintln!("a document of a chat request was not read: {e}");
                }
                api.parts(&name, &context, read)
            }
            Part::Ready(parts) => parts,
            Part::Unread { name, why } => api.parts(&name, "", Err(why)),
        });
    }
    // The same walk, so the documents come in the same order.
    each_list(&mut request, api, &mut |list| {
        let parts = std::mem::take(list).into_iter();
        list.extend(parts.flat_map(
            |p| {
                if is_document(&p, api) { ready.pop_front().unwrap_or_default() } else { vec![p] }
            },
        ));
    });
    serde_json::to_vec(&request).ok().map(Bytes::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_told_from_other_files() {
        assert_eq!(plain_text(b"\xef\xbb\xbfhi"), Some("hi"));
        for other in [&b"%PDF-1.4 all printable"[..], b"junk\n%PDF-1.4", b"PK\x03\x04\xff", b"a\0b"] {
            assert_eq!(plain_text(other), None);
        }
    }

    #[test]
    fn a_document_is_read_from_each_format() {
        let file =
            |name: &str, data: &[u8]| Part::File { name: name.into(), context: String::new(), data: data.into() };
        let messages = json!({ "type": "document", "title": "a.pdf",
            "source": { "type": "base64", "media_type": "application/pdf", "data": "aGk=" } });
        assert_eq!(part_of(&messages, Api::Messages), file("a.pdf", b"hi"));
        let text = json!({ "type": "document", "source": { "type": "text", "data": "words" }, "context": "why" });
        assert_eq!(
            part_of(&text, Api::Messages),
            Part::File { name: String::new(), context: "why".into(), data: b"words".into() }
        );
        let content = json!({ "type": "document", "source": { "type": "content", "content": [{ "type": "text", "text": "x" }] } });
        assert_eq!(part_of(&content, Api::Messages), Part::Ready(vec![json!({ "type": "text", "text": "x" })]));
        let chat = json!({ "type": "file", "file": { "filename": "b.pdf", "file_data": "data:application/pdf;base64,aG\nk=" } });
        assert_eq!(part_of(&chat, Api::Chat), file("b.pdf", b"hi"));
        let responses =
            json!({ "type": "input_file", "filename": "c.txt", "file_data": "data:text/plain;base64,aGk=" });
        assert_eq!(part_of(&responses, Api::Responses), file("c.txt", b"hi"));
        for (part, api) in [
            (json!({ "type": "document", "source": { "type": "url", "url": "http://x/y.pdf" } }), Api::Messages),
            (json!({ "type": "file", "file": { "file_id": "f_1" } }), Api::Chat),
            (json!({ "type": "input_file", "file_data": "data:text/plain;base64,???" }), Api::Responses),
        ] {
            assert!(matches!(part_of(&part, api), Part::Unread { .. }), "{part}");
        }
    }

    #[test]
    fn a_document_becomes_text_and_pictures_of_its_format() {
        let read =
            || Ok(Arc::new(Document { text: "body\n".into(), pictures: vec![("image/png".into(), "AA==".into())] }));
        let parts = Api::Messages.parts("a \"b\".pdf", "why", read());
        assert_eq!(
            parts,
            [
                json!({ "type": "text", "text": "<document name=\"a \\\"b\\\".pdf\">\n<context>why</context>\nbody\n</document>" }),
                json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA==" } }),
            ]
        );
        assert_eq!(Api::Chat.parts("", "", read())[1]["image_url"]["url"], "data:image/png;base64,AA==");
        let responses = Api::Responses.parts("", "", read());
        assert_eq!(responses[0]["type"], "input_text");
        assert_eq!(responses[1], json!({ "type": "input_image", "image_url": "data:image/png;base64,AA==" }));
        let failed = Api::Chat.parts("x", "", Err("no".into()));
        assert_eq!(
            failed,
            [
                json!({ "type": "text", "text": "<document name=\"x\">\n[could not read this document: no]\n</document>" })
            ]
        );
    }

    #[test]
    fn lists_are_walked_with_the_tool_results_inside() {
        let mut request = json!({ "messages": [
            { "role": "user", "content": "plain" },
            { "role": "user", "content": [
                { "type": "document", "n": 2 },
                { "type": "tool_result", "content": [{ "type": "document", "n": 1 }] },
                { "type": "tool_result", "content": "words" }] }] });
        let mut seen = vec![];
        each_list(&mut request, Api::Messages, &mut |list| {
            seen.extend(list.iter().filter(|p| is_document(p, Api::Messages)).map(|p| p["n"].as_u64().unwrap()));
        });
        assert_eq!(seen, [1, 2]);
    }

    #[test]
    fn the_cache_keeps_the_latest_and_stays_under_its_limits() {
        let documents = Documents::default();
        let document = |size: usize| Arc::new(Document { text: "x".repeat(size), pictures: vec![] });
        for n in 0..CACHE_ENTRIES as u8 {
            documents.keep([n; 32], document(1));
        }
        assert!(documents.cached(&[0; 32]).is_some(), "asked for again, it is the latest");
        documents.keep([200; 32], document(1));
        assert!(documents.cached(&[1; 32]).is_none() && documents.cached(&[0; 32]).is_some());
        documents.keep([201; 32], document(CACHE_BYTES));
        assert_eq!(documents.cache.lock().unwrap().len(), 1);
    }
}
