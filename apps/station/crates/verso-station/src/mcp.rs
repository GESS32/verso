//! Tools for AI agents over the Model Context Protocol: `POST /mcp` with the device token (streamable HTTP, every
//! message answered with one JSON body; revisions 2025-06-18 and older). This is only the protocol: which tools the
//! caller gets and what a call does is in [`crate::llm`], the same layer the chat loop of `/v1` uses.

use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::Caller;
use crate::{App, llm};

/// Protocol revisions the server speaks; a client asking for another one gets the first.
const REVISIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// `?groups=web,station&hold=45`. A query that cannot be read is no query at all, and every group is offered.
#[derive(Default, Deserialize)]
pub(crate) struct McpQuery {
    groups: Option<String>,
    /// The longest a `tools/call` may take, in seconds, for a client that gives up earlier than the server does: a
    /// run that takes longer goes on and is told of. Text, so that a wrong number does not cost the groups.
    hold: Option<String>,
}

impl McpQuery {
    fn hold(&self) -> Option<Duration> {
        self.hold.as_deref()?.parse().ok().map(|seconds: u64| Duration::from_secs(seconds.max(1)))
    }
}

pub(crate) async fn message(
    State(app): State<Arc<App>>,
    Extension(caller): Extension<Caller>,
    query: Result<Query<McpQuery>, QueryRejection>,
    body: Bytes,
) -> Response {
    let query = query.map(|Query(query)| query).unwrap_or_default();
    let groups = llm::Groups::parse(query.groups.as_deref()).with_run_status();
    let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(&body) else {
        return reply(Value::Null, Err((-32700, "send one JSON-RPC message as a JSON object".into())));
    };
    let (id, method) = (m.get("id").cloned(), m.get("method").and_then(Value::as_str));
    // a notification, or a response to the server, which asks nothing
    if id.is_none() || (method.is_none() && (m.contains_key("result") || m.contains_key("error"))) {
        return StatusCode::ACCEPTED.into_response();
    }
    let (Some(id), Some(method)) = (id, method) else {
        return reply(m["id"].clone(), Err((-32600, "a request needs a method".into())));
    };
    let params = m.get("params").cloned().unwrap_or_else(|| json!({}));
    let answer = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let tools = llm::catalog(&app, &caller, &groups).await;
            Ok(json!({
                "protocolVersion": REVISIONS.iter().find(|r| **r == asked).unwrap_or(&REVISIONS[0]),
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "verso", "title": "Verso Station", "version": env!("CARGO_PKG_VERSION") },
                // How to behave with these tools, so that a client need not invent its own wording.
                "instructions": llm::agent_instructions(&tools, &llm::today_utc()),
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            let tools = llm::catalog(&app, &caller, &groups).await;
            let listed = tools.iter().map(declared);
            Ok(json!({ "tools": listed.collect::<Vec<_>>() }))
        }
        "tools/call" => Ok(call(&app, &caller, &groups, &params, query.hold()).await),
        _ => Err((-32601, format!("unknown method {method}"))),
    };
    reply(id, answer)
}

/// One tool as `tools/list` names it. A built-in changes nothing, and a client may then call it without asking; what
/// a package does the server does not know, so nothing is said of it. `run_status` can wait here: an agent has no
/// other way to follow a run.
fn declared(tool: &llm::ModelTool) -> Value {
    let mut out = json!({
        "name": tool.name,
        "title": tool.title,
        "description": tool.description,
        "inputSchema": tool.input_schema,
    });
    if tool.is_builtin() {
        out["annotations"] = json!({ "readOnlyHint": true, "openWorldHint": false });
    }
    if tool.name == llm::RUN_STATUS {
        out["inputSchema"]["properties"][WAIT_SECONDS] = json!({
            "type": "integer", "minimum": 0, "maximum": llm::MAX_FOLLOW,
            "description": "Answer when the run or batch ends or needs the user, or after this many seconds. Use it \
                            instead of asking again and again.",
        });
    }
    out
}

/// The input of `run_status` that only `/mcp` has.
const WAIT_SECONDS: &str = "wait_seconds";

/// The wait a call of `run_status` asks for, taken out of its arguments.
fn take_wait(input: &mut Value) -> Result<Duration, String> {
    let Some(given) = input.as_object_mut().and_then(|args| args.remove(WAIT_SECONDS)) else {
        return Ok(Duration::ZERO);
    };
    // A client may fill in an input it was not given with null.
    if given.is_null() {
        return Ok(Duration::ZERO);
    }
    match given.as_u64() {
        Some(seconds) if seconds <= llm::MAX_FOLLOW => Ok(Duration::from_secs(seconds)),
        _ => Err(format!("Invalid arguments: {WAIT_SECONDS} must be an integer from 0 to {}", llm::MAX_FOLLOW)),
    }
}

/// The shape stays `{content: [...], isError}`: a refusal is an answer of the tool, not a protocol error. A file the
/// call made follows the text as one `resource_link` each, with a relative URI: the client knows the station address.
async fn call(app: &Arc<App>, caller: &Caller, groups: &llm::Groups, params: &Value, hold: Option<Duration>) -> Value {
    let name = params["name"].as_str().unwrap_or_default();
    let mut input = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let made = match name {
        llm::RUN_STATUS => match take_wait(&mut input) {
            Ok(wait) => llm::follow(app, caller, groups, input, wait).await,
            Err(why) => Err(why),
        },
        _ => llm::call(app, caller, groups, name, input, hold).await,
    };
    let (answer, failed) = match made {
        Ok(answer) => (answer, false),
        Err(text) => (llm::Answer { text, ..Default::default() }, true),
    };
    let text = match &answer.consent {
        Some(consent) => llm::consent_text_for_mcp(consent),
        None if answer.draft.is_some() => llm::draft_text_for_mcp(),
        None => answer.text,
    };
    let mut content = vec![json!({ "type": "text", "text": text })];
    content.extend(answer.files.iter().map(|file| {
        json!({
            "type": "resource_link",
            "uri": format!("/api/v1/artifacts/{}/content", file.artifact_id),
            "name": file.name,
            "mimeType": file.media_type,
            "size": file.size,
        })
    }));
    json!({ "content": content, "isError": failed })
}

fn reply(id: Value, answer: Result<Value, (i32, String)>) -> Response {
    let body = match answer {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    };
    axum::Json(body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_hold_does_not_cost_the_groups() {
        let query = |hold: &str| McpQuery { groups: None, hold: Some(hold.into()) }.hold();
        assert_eq!(query("45"), Some(Duration::from_secs(45)));
        assert_eq!(query("0"), Some(Duration::from_secs(1)));
        assert_eq!(query("soon"), None);
        assert_eq!(McpQuery::default().hold(), None);
    }

    #[test]
    fn the_wait_of_run_status_is_taken_out_of_its_arguments() {
        let mut input = json!({ "run_id": "run_1", "wait_seconds": 30 });
        assert_eq!(take_wait(&mut input), Ok(Duration::from_secs(30)));
        assert_eq!(input, json!({ "run_id": "run_1" }));
        assert_eq!(take_wait(&mut input), Ok(Duration::ZERO));
        assert_eq!(take_wait(&mut json!({ "wait_seconds": null })), Ok(Duration::ZERO));
        for bad in [json!(51), json!(-1), json!("10"), json!(1.5)] {
            assert!(take_wait(&mut json!({ "wait_seconds": bad })).is_err());
        }
    }
}
