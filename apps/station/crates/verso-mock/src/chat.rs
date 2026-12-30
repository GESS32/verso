//! A made-up chat engine on a local port: OpenAI chat completions and responses, Anthropic messages. The mock puts the server's real `/v1` proxy in front of
//! it, so clients test chat through the same path as with a real engine: token check, streaming, cancelling.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

const REPLY: &str = "Hello! This is the mock server reply. The chat works: streaming, stats and cancel should all \
                     behave.\nA second paragraph to check that text appears gradually.";

/// Pause between streamed words: leaves clients a window to press Stop.
const TYPING: Duration = Duration::from_millis(80);

/// Starts the engine on a free local port and returns its address for `verso_station::chat::Engine`. In pure mode
/// (`--pure-openai`) the answers carry only the fields of the OpenAI contract, without the llama.cpp extensions
/// (`context_length`, `architecture`, `timings`, `reasoning_content`), so a client that passes the pure mock proves
/// it does not depend on them.
pub async fn start(pure: bool) -> anyhow::Result<String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let router = Router::new()
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(completions))
        .route("/v1/responses", post(responses))
        .route("/v1/messages", post(messages))
        .route("/v1/messages/count_tokens", post(async || Json(json!({"input_tokens": 12}))))
        // Pictures come inside the request: a real engine takes more than the 2 MB of axum.
        .layer(DefaultBodyLimit::disable())
        .with_state(pure);
    tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(url)
}

async fn models(State(pure): State<bool>) -> Json<Value> {
    let mut data = vec![
        json!({"id": "mock-vision", "object": "model", "created": 1730000000, "owned_by": "mock"}),
        json!({"id": "mock-text", "object": "model", "created": 1730000000, "owned_by": "mock"}),
    ];
    if !pure {
        // The llama.cpp extensions: a client may show the context window and the modalities, but must not need them.
        data[0]["context_length"] = json!(32768);
        data[0]["architecture"] = json!({"input_modalities": ["text", "image"], "output_modalities": ["text"]});
        data[1]["context_length"] = json!(16384);
        data[1]["architecture"] = json!({"input_modalities": ["text"], "output_modalities": ["text"]});
    }
    Json(json!({ "object": "list", "data": data }))
}

fn stats() -> (Value, Value) {
    (
        json!({"prompt_tokens": 12, "completion_tokens": 34, "total_tokens": 46}),
        json!({"predicted_per_second": 42.5, "predicted_ms": 800.0}),
    )
}

/// Answers a chat request: the plain `REPLY` as before, or tool calls when the client offered tools.
async fn completions(State(pure): State<bool>, Json(request): Json<Value>) -> Response {
    let model = request["model"].as_str().unwrap_or("mock").to_owned();
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    // `tool_choice: "none"` forbids calling anything: answer as if the client offered no tools at all.
    let tools = if request["tool_choice"] == "none" {
        vec![]
    } else {
        request["tools"].as_array().cloned().unwrap_or_default()
    };
    if tools.is_empty() {
        return text_answer(pure, &request, &model, REPLY);
    }
    // A request that ends with a `tool` message asks for the answer after the tools; any other asks for calls.
    if messages.last().and_then(|m| m["role"].as_str()) == Some("tool") {
        return text_answer(pure, &request, &model, &used_text(&messages));
    }
    let text = user_text(&messages);
    let chosen = choose_tools(&tools, &text);
    if chosen.is_empty() {
        return text_answer(pure, &request, &model, REPLY);
    }
    tool_answer(pure, &request, &model, &chosen, &text)
}

/// Answers with `text`: word by word in a stream, or at once, with the statistics under the same rules.
fn text_answer(pure: bool, request: &Value, model: &str, text: &str) -> Response {
    if request["stream"].as_bool() != Some(true) {
        let mut message = json!({"role": "assistant", "content": text});
        if !pure {
            message["reasoning_content"] = json!("The user said hello, so I reply in a friendly way.");
        }
        let (usage, timings) = stats();
        let mut answer = json!({
            "id": "chatcmock", "object": "chat.completion", "created": 1730000000, "model": model,
            "choices": [{"index": 0, "finish_reason": "stop", "message": message}],
            "usage": usage,
        });
        if !pure {
            answer["timings"] = timings;
        }
        return Json(answer).into_response();
    }
    let words: Vec<String> = text.split(' ').map(str::to_owned).collect();
    let count = words.len();
    let mut events: Vec<String> = words
        .into_iter()
        .enumerate()
        .map(|(i, word)| {
            let content = if i + 1 < count { format!("{word} ") } else { word };
            event(&chunk(model, &json!({"content": content}), None))
        })
        .collect();
    // The last chunk carries the statistics and no text, as llama.cpp sends it.
    let mut last = chunk(model, &json!({}), Some("stop"));
    statistics(&mut last, pure, request);
    events.push(event(&last));
    events.push("data: [DONE]\n\n".into());
    stream(events)
}

/// The Anthropic format, as Claude Code speaks it: always the plain `REPLY`, the offered tools are not called.
async fn messages(Json(request): Json<Value>) -> Response {
    let message = |content: Value, stop: Value, output: u32| {
        json!({"id": "msg_mock", "type": "message", "role": "assistant", "model": request["model"], "content": content,
               "stop_reason": stop, "stop_sequence": null, "usage": {"input_tokens": 12, "output_tokens": output}})
    };
    if request["stream"].as_bool() != Some(true) {
        return Json(message(json!([{"type": "text", "text": REPLY}]), json!("end_turn"), 34)).into_response();
    }
    let mut events = vec![
        json!({"type": "message_start", "message": message(json!([]), Value::Null, 0)}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
    ];
    events.extend(
        REPLY.split_inclusive(' ').map(
            |word| json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": word}}),
        ),
    );
    events.extend([
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": null},
               "usage": {"output_tokens": 34}}),
        json!({"type": "message_stop"}),
    ]);
    stream(events.iter().map(named_event).collect())
}

/// The OpenAI responses format, as Codex speaks it: always the plain `REPLY`, the offered tools are not called.
async fn responses(Json(request): Json<Value>) -> Response {
    let part = |text: &str| json!({"type": "output_text", "text": text, "annotations": []});
    let item = |status: &str, content: Value| json!({"type": "message", "id": "msg_mock", "status": status, "role": "assistant", "content": content});
    let response = |status: &str, output: Value, usage: Value| {
        json!({"id": "resp_mock", "object": "response", "created_at": 1730000000, "status": status,
               "model": request["model"], "output": output, "usage": usage})
    };
    let done = item("completed", json!([part(REPLY)]));
    let usage = json!({"input_tokens": 12, "output_tokens": 34, "total_tokens": 46});
    let whole = response("completed", json!([done.clone()]), usage);
    if request["stream"].as_bool() != Some(true) {
        return Json(whole).into_response();
    }
    let at = |mut event: Value| {
        event["item_id"] = json!("msg_mock");
        event["output_index"] = json!(0);
        event["content_index"] = json!(0);
        event
    };
    let mut events = vec![
        json!({"type": "response.created", "response": response("in_progress", json!([]), Value::Null)}),
        json!({"type": "response.output_item.added", "output_index": 0, "item": item("in_progress", json!([]))}),
        at(json!({"type": "response.content_part.added", "part": part("")})),
    ];
    events.extend(
        REPLY.split_inclusive(' ').map(|word| at(json!({"type": "response.output_text.delta", "delta": word}))),
    );
    events.extend([
        at(json!({"type": "response.output_text.done", "text": REPLY})),
        at(json!({"type": "response.content_part.done", "part": part(REPLY)})),
        json!({"type": "response.output_item.done", "output_index": 0, "item": done}),
        json!({"type": "response.completed", "response": whole}),
    ]);
    for (number, event) in events.iter_mut().enumerate() {
        event["sequence_number"] = json!(number);
    }
    stream(events.iter().map(named_event).collect())
}

/// An event of the messages and responses streams: its `type` is also the name of the event.
fn named_event(value: &Value) -> String {
    format!("event: {}\n{}", value["type"].as_str().unwrap_or_default(), event(value))
}

/// Call ids come from this counter so they stay unique for the whole life of the process, not just of one answer.
static NEXT_CALL: AtomicU64 = AtomicU64::new(0);

/// Answers with tool calls instead of text: no content and `finish_reason: "tool_calls"`. In a stream the calls come
/// in a first chunk, the arguments of each in two pieces, then the statistics.
fn tool_answer(pure: bool, request: &Value, model: &str, chosen: &[Value], text: &str) -> Response {
    let ids: Vec<String> =
        chosen.iter().map(|_| format!("call_mock_{}", NEXT_CALL.fetch_add(1, Ordering::Relaxed))).collect();
    if request["stream"].as_bool() != Some(true) {
        let calls: Vec<Value> = chosen
            .iter()
            .enumerate()
            .map(|(i, tool)| {
                json!({"id": ids[i], "type": "function",
                       "function": {"name": tool["function"]["name"], "arguments": arguments(tool, text)}})
            })
            .collect();
        let mut answer = json!({
            "id": "chatcmock", "object": "chat.completion", "created": 1730000000, "model": model,
            "choices": [{"index": 0, "finish_reason": "tool_calls",
                         "message": {"role": "assistant", "content": null, "tool_calls": calls}}],
            "usage": stats().0,
        });
        if !pure {
            answer["timings"] = stats().1;
        }
        return Json(answer).into_response();
    }
    let mut events: Vec<String> = vec![event(&chunk(
        model,
        &json!({"role": "assistant", "tool_calls":
        chosen.iter().enumerate()
            .map(|(i, tool)| json!({"index": i, "id": ids[i].clone(), "type": "function",
                                     "function": {"name": tool["function"]["name"], "arguments": ""}}))
            .collect::<Vec<_>>()}),
        None,
    ))];
    for (i, tool) in chosen.iter().enumerate() {
        let args = arguments(tool, text);
        let (first, second) = split_half(&args);
        for piece in [first, second] {
            events.push(event(&chunk(
                model,
                &json!({"tool_calls": [{"index": i, "function": {"arguments": piece}}]}),
                None,
            )));
        }
    }
    let mut last = chunk(model, &json!({}), Some("tool_calls"));
    statistics(&mut last, pure, request);
    events.push(event(&last));
    events.push("data: [DONE]\n\n".into());
    stream(events)
}

/// One chunk of a stream: the fields every chunk shares, its delta and its finish reason.
fn chunk(model: &str, delta: &Value, finish: Option<&str>) -> Value {
    json!({"id": "chatcmock", "object": "chat.completion.chunk", "created": 1730000000, "model": model,
           "choices": [{"index": 0, "delta": delta.clone(), "finish_reason": finish}]})
}

/// The statistics on the last chunk of a stream: `usage` only when the client asked for it, as in OpenAI, and
/// `timings` never in pure mode.
fn statistics(last: &mut Value, pure: bool, request: &Value) {
    if !pure || request["stream_options"]["include_usage"] == Value::Bool(true) {
        last["usage"] = stats().0;
    }
    if !pure {
        last["timings"] = stats().1;
    }
}

/// Sends the events one by one with a pause between them, so the client keeps its window to press Stop.
fn stream(events: Vec<String>) -> Response {
    let stream = futures_util::stream::unfold(events.into_iter(), |mut rest| async move {
        let next = rest.next()?;
        tokio::time::sleep(TYPING).await;
        Some((Ok::<_, std::convert::Infallible>(Bytes::from(next)), rest))
    });
    ([(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-cache")], Body::from_stream(stream))
        .into_response()
}

fn event(value: &Value) -> String {
    format!("data: {value}\n\n")
}

/// The text of the last message with the role `user`: its `content` when that is a string, otherwise the `text` of
/// its parts whose `type` is `text`, joined with spaces. Empty when there is no user message.
fn user_text(messages: &[Value]) -> String {
    messages
        .iter()
        .rfind(|m| m["role"].as_str() == Some("user"))
        .map(|m| match m["content"].as_str() {
            Some(text) => text.to_owned(),
            None => m["content"]
                .as_array()
                .map(|parts| {
                    parts
                        .iter()
                        .filter(|p| p["type"].as_str() == Some("text"))
                        .filter_map(|p| p["text"].as_str())
                        .collect::<Vec<&str>>()
                        .join(" ")
                })
                .unwrap_or_default(),
        })
        .unwrap_or_default()
}

/// The tools to call, in the order they were offered: those whose `function.name` occurs in `text`. When none does,
/// a single tool is picked by keyword in the lowercased `text` (`search`/`find` → `web_search`, `http://`/`https://`
/// → `web_read`, `pipeline` → `draft_pipeline`, `station` → `station_status`, `runs` → `my_runs`), but only if it was
/// offered.
fn choose_tools(tools: &[Value], text: &str) -> Vec<Value> {
    let named: Vec<Value> = tools
        .iter()
        .filter(|t| match t["function"]["name"].as_str() {
            Some(name) => text.contains(name),
            None => false,
        })
        .cloned()
        .collect();
    if !named.is_empty() {
        return named;
    }
    let lower = text.to_lowercase();
    let wanted = if lower.contains("search") || lower.contains("find") {
        "web_search"
    } else if lower.contains("http://") || lower.contains("https://") {
        "web_read"
    } else if lower.contains("pipeline") {
        "draft_pipeline"
    } else if lower.contains("station") {
        "station_status"
    } else if lower.contains("runs") {
        "my_runs"
    } else {
        return vec![];
    };
    tools.iter().filter(|t| t["function"]["name"].as_str() == Some(wanted)).cloned().collect()
}

/// The compact JSON object of arguments for `tool`, built from `function.parameters`: each name in `required` gets
/// a value — `url` takes the first word of `text` that starts with `http://` or `https://` (else
/// `https://example.com/`), another string takes all of `text`, integer/number takes `minimum` or 1, boolean takes
/// false, and any other type is left out. Without `required` the object is empty. `draft_pipeline` always gets the
/// same draft of two steps.
fn arguments(tool: &Value, text: &str) -> String {
    if tool["function"]["name"] == "draft_pipeline" {
        return json!({
            "name": "Picture and form",
            "input": [{"name": "topic", "type": "string", "title": "What to draw", "required": true},
                      {"name": "seed", "type": "integer", "title": "Seed"}],
            "steps": [
                {"id": "img", "tool_id": "mock/draw", "input": {}},
                {"id": "form", "tool_id": "mock/all-fields",
                 "input": {"prompt": "{{input.topic}}", "seed": "{{input.seed}}", "image": "{{img.file}}"}}],
        })
        .to_string();
    }
    let parameters = &tool["function"]["parameters"];
    let empty: Vec<Value> = vec![];
    let required = parameters["required"].as_array().unwrap_or(&empty);
    if required.is_empty() {
        return "{}".to_owned();
    }
    let mut object = serde_json::Map::new();
    for name in required.iter().filter_map(Value::as_str) {
        let schema = &parameters["properties"][name];
        match schema["type"].as_str() {
            Some("string") => {
                let value = if name == "url" {
                    text.split_whitespace()
                        .find(|word| word.starts_with("http://") || word.starts_with("https://"))
                        .unwrap_or("https://example.com/")
                        .to_owned()
                } else {
                    text.to_owned()
                };
                object.insert(name.to_owned(), Value::String(value));
            }
            Some("integer") | Some("number") => {
                let number = schema["minimum"].as_f64().unwrap_or(1.0);
                let value = if schema["type"].as_str() == Some("integer") {
                    Value::from(number as i64)
                } else {
                    Value::from(number)
                };
                object.insert(name.to_owned(), value);
            }
            Some("boolean") => {
                object.insert(name.to_owned(), Value::Bool(false));
            }
            _ => {}
        }
    }
    Value::Object(object).to_string()
}

/// The answer after the tools: `The mock model used <names>: <result>`, where the names are those of the `tool_calls`
/// of the last assistant message and the result is the first 80 characters of the last tool message.
fn used_text(messages: &[Value]) -> String {
    let names: Vec<String> = messages
        .iter()
        .rfind(|m| m["role"].as_str() == Some("assistant"))
        .map(|m| {
            m["tool_calls"]
                .as_array()
                .map(|calls| {
                    calls
                        .iter()
                        .filter_map(|c| c["function"]["name"].as_str().map(str::to_owned))
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = messages
        .iter()
        .rfind(|m| m["role"].as_str() == Some("tool"))
        .and_then(|m| m["content"].as_str())
        .map(|content| content.chars().take(80).collect::<String>())
        .unwrap_or_default();
    format!("The mock model used {}: {}", names.join(", "), result)
}

/// Splits `s` at the character boundary nearest its middle, for streaming arguments in two pieces.
fn split_half(s: &str) -> (&str, &str) {
    let cut = s.char_indices().nth(s.chars().count() / 2).map(|(i, _)| i).unwrap_or(s.len());
    s.split_at(cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered() -> Vec<Value> {
        let tool = |name: &str, properties: Value, required: Vec<&str>| {
            json!({"type": "function", "function": {"name": name, "description": "d",
                  "parameters": {"type": "object", "properties": properties, "required": required}}})
        };
        vec![
            tool("web_search", json!({"query": {"type": "string"}}), vec!["query"]),
            tool("web_read", json!({"url": {"type": "string"}}), vec!["url"]),
            tool("station_status", json!({}), vec![]),
            tool("my_runs", json!({"limit": {"type": "integer"}}), vec!["limit"]),
        ]
    }

    #[test]
    fn takes_the_last_user_text() {
        let messages = vec![
            json!({"role": "user", "content": "first"}),
            json!({"role": "assistant", "content": "reply"}),
            json!({"role": "user", "content": [{"type": "text", "text": "hello"},
                                                {"type": "image", "text": "skip"}]}),
        ];
        assert_eq!(user_text(&messages), "hello");
        assert_eq!(user_text(&[]), "");
    }

    #[test]
    fn picks_the_named_tools_in_the_order_offered() {
        let tools = offered();
        assert_eq!(choose_tools(&tools, "web_read and web_search"), vec![tools[0].clone(), tools[1].clone()]);
    }

    #[test]
    fn picks_one_tool_by_keyword_only_when_offered() {
        let tools = offered();
        let name = |picked: Vec<Value>| picked.first().map(|t| t["function"]["name"].clone());
        assert_eq!(name(choose_tools(&tools, "please search the web")), Some(json!("web_search")));
        assert_eq!(name(choose_tools(&tools, "FIND me a page")), Some(json!("web_search")));
        assert_eq!(name(choose_tools(&tools, "open https://example.com")), Some(json!("web_read")));
        assert_eq!(name(choose_tools(&tools, "which station is it")), Some(json!("station_status")));
        assert_eq!(name(choose_tools(&tools, "my runs today")), Some(json!("my_runs")));
        assert!(choose_tools(&tools, "hello there").is_empty());
        assert!(choose_tools(&tools[0..1], "my runs today").is_empty());
    }

    #[test]
    fn builds_the_arguments_of_the_required_properties() {
        let url = json!({"function": {"parameters": {"properties": {"url": {"type": "string"},
                     "why": {"type": "string"}}, "required": ["url", "why"]}}});
        let value: Value = serde_json::from_str(&arguments(&url, "read https://a.test/x now")).unwrap();
        assert_eq!(value["url"], json!("https://a.test/x"));
        assert_eq!(value["why"], json!("read https://a.test/x now"));
        let value: Value = serde_json::from_str(&arguments(&url, "read this page")).unwrap();
        assert_eq!(value["url"], json!("https://example.com/"));
    }

    #[test]
    fn leaves_out_the_types_it_cannot_fill() {
        let tool = json!({"function": {"parameters": {"properties": {"n": {"type": "integer"},
            "m": {"type": "integer", "minimum": 5}, "f": {"type": "number"},
            "b": {"type": "boolean"}, "x": {"type": "array"}}, "required": ["n", "m", "f", "b", "x"]}}});
        let value: Value = serde_json::from_str(&arguments(&tool, "text")).unwrap();
        assert_eq!(value["n"], json!(1));
        assert_eq!(value["m"], json!(5));
        assert_eq!(value["f"].as_f64(), Some(1.0));
        assert_eq!(value["b"], json!(false));
        assert!(value.get("x").is_none());
        assert_eq!(arguments(&json!({"function": {"parameters": {"properties": {}}}}), "x"), "{}");
    }

    #[test]
    fn reports_the_answer_after_the_tools() {
        let messages = vec![
            json!({"role": "assistant", "content": null, "tool_calls": [{"function": {"name": "web_search"}},
                                                                        {"function": {"name": "web_read"}}]}),
            json!({"role": "tool", "content": "x".repeat(100)}),
        ];
        assert_eq!(used_text(&messages), format!("The mock model used web_search, web_read: {}", "x".repeat(80)));
        assert_eq!(used_text(&[]), "The mock model used : ");
    }

    #[test]
    fn splits_at_a_character_boundary() {
        assert_eq!(split_half(""), ("", ""));
        assert_eq!(split_half("abcd"), ("ab", "cd"));
        assert_eq!(split_half("abc"), ("a", "bc"));
        assert_eq!(split_half("héllo wörld"), ("héllo", " wörld"));
    }
}
