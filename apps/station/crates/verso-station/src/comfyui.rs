//! Tools that are ComfyUI workflows. The server fills the workflow with the run's input, queues it in ComfyUI,
//! waits for the history entry and downloads the saved files. ComfyUI is a station engine: the executor
//! starts it through the station driver, and without a driver its runs wait while it does not answer.

use std::collections::BTreeMap;
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use verso_api::Run;
use verso_api::manifest::{Manifest, comfyui_nodes, comfyui_target};

use crate::App;
use crate::db::Finished;
use crate::executor::{fail, internal, is_away, lost};

/// How often the history is asked about a queued workflow.
const POLL: Duration = Duration::from_secs(1);
/// ComfyUI that stops answering in the middle of a run has probably been stopped, and the workflow is lost.
const LOST_AFTER: Duration = Duration::from_secs(30);
/// Polls in a row on which the workflow is neither in the history nor in the queue.
const LOST_MISSES: u32 = 3;
/// How far back in ComfyUI's history a repeated run looks for its workflow; the whole of it may be megabytes.
const RECENT: u32 = 200;
/// How long the server waits at its start for a ComfyUI that does not answer.
const FORGET_WITHIN: Duration = Duration::from_secs(30);
/// How long a run that is over waits for ComfyUI to let its workflow go: one that hangs must not hold the queue.
const CANCEL_WITHIN: Duration = Duration::from_secs(10);
const MAX_FILE: u64 = 1 << 30;

/// The workflow file, input field → `node.input`, random `node.input` and setting values by `node.input`.
pub type Workflow<'a> = (&'a str, &'a BTreeMap<String, String>, &'a [String], Vec<(&'a str, Value)>);

fn gone(e: reqwest::Error) -> Finished {
    // ComfyUI that refuses a request is there, and will refuse it again.
    let end = if e.status().is_some_and(|s| !is_away(s)) { fail } else { lost };
    end("tool_unavailable", format!("ComfyUI does not answer: {:#}", anyhow::Error::from(e.without_url())))
}

pub async fn run(
    app: &App,
    run: &Run,
    manifest: &Manifest,
    package: &Path,
    (workflow, inputs, random, settings): Workflow<'_>,
    output: &Path,
    stop: impl Future<Output = Finished>,
) -> Result<(), Finished> {
    let url = crate::station::comfyui(app).await;
    let url = url.as_deref().ok_or_else(|| fail("tool_unavailable", "The station has no ComfyUI"))?;
    // Cancelling, the time limit and a full disk stop every step: a ComfyUI that accepts connections and then hangs
    // must not hold the queue.
    let mut stop = pin!(stop);
    let sent = AtomicBool::new(false);
    let queued = async {
        // The try before may have left its workflow behind: a restart of the server does not stop ComfyUI.
        if run.retries > 0
            && let Some(id) = earlier(app, url, &run.run_id).await?
        {
            eprintln!("run {}: goes on with its workflow in ComfyUI, {id}", run.run_id);
            return Ok(id);
        }
        queue(app, url, run, manifest, package, (workflow, inputs, random, settings), &sent).await
    };
    let id = tokio::select! {
        id = queued => id?,
        reason = &mut stop => {
            if sent.load(Ordering::Relaxed) {
                within(&run.run_id, abandon(app, url, &run.run_id)).await;
            }
            return Err(reason);
        }
    };
    let entry = tokio::select! {
        entry = history(app, url, &id) => entry?,
        reason = &mut stop => {
            within(&run.run_id, cancel(app, url, &id)).await;
            return Err(reason);
        }
    };
    let status = &entry["status"];
    if status["status_str"] != "success" {
        return Err(fail("tool_failed", format!("The workflow failed: {}", failure(status))));
    }
    tokio::select! {
        saved = download(app, url, &entry, output) => saved,
        reason = &mut stop => Err(reason),
    }
}

/// Why a workflow did not succeed, from the `status` of its history entry.
fn failure(status: &Value) -> String {
    let messages = || status["messages"].as_array().into_iter().flatten();
    let error = messages().filter(|m| m[0] == "execution_error").find_map(|m| m[1]["exception_message"].as_str());
    match error {
        Some(error) => error.trim().to_owned(),
        None if messages().any(|m| m[0] == "execution_interrupted") => "it was interrupted in ComfyUI".into(),
        None => status.to_string(),
    }
}

async fn get(app: &App, url: &str, path: &str) -> reqwest::Result<Value> {
    app.http.get(format!("{url}{path}")).send().await?.error_for_status()?.json().await
}

/// The workflows in ComfyUI's queue, running or not: `[number, prompt_id, prompt, extra_data, …]`.
fn in_queue(queue: &Value) -> impl Iterator<Item = &Value> {
    ["queue_running", "queue_pending"].into_iter().flat_map(|k| queue[k].as_array().into_iter().flatten())
}

/// The run that queued a workflow: `queue` gives its ID to ComfyUI as the client's.
fn owner(item: &Value) -> Option<&str> {
    item[3]["client_id"].as_str()
}

/// The newest workflow of the run that ComfyUI still has, waiting, running or finished.
async fn earlier(app: &App, url: &str, run_id: &str) -> Result<Option<String>, Finished> {
    // In this order: a workflow that finishes between the two requests moves from the queue to the history.
    let queue = get(app, url, "/queue").await.map_err(gone)?;
    let history = get(app, url, &format!("/history?max_items={RECENT}")).await.map_err(gone)?;
    let done = history.as_object().into_iter().flat_map(|h| h.values()).map(|entry| &entry["prompt"]);
    let own = in_queue(&queue).chain(done).filter(|item| owner(item) == Some(run_id));
    let newest = own.max_by(|a, b| a[0].as_f64().unwrap_or_default().total_cmp(&b[0].as_f64().unwrap_or_default()));
    Ok(newest.and_then(|item| item[1].as_str()).map(Into::into))
}

/// Take the workflows of runs that ended with the last server out of ComfyUI: nobody waits for them any more.
pub async fn forget(app: Arc<App>) {
    if app.interrupted.is_empty() {
        return;
    }
    let work = async {
        let Some(url) = crate::station::comfyui(&app).await else { return };
        // One that does not answer has nothing queued.
        let queue = get(&app, &url, "/queue").await.unwrap_or_default();
        for item in in_queue(&queue) {
            let (Some(id), Some(run)) = (item[1].as_str(), owner(item)) else { continue };
            if !app.interrupted.iter().any(|r| r == run) {
                continue;
            }
            eprintln!("run {run} is over, taking its workflow out of ComfyUI: {id}");
            cancel(&app, &url, id).await;
        }
    };
    let _ = tokio::time::timeout(FORGET_WITHIN, work).await;
}

/// Fill the workflow with the run's input and queue it; returns ComfyUI's prompt ID.
async fn queue(
    app: &App,
    url: &str,
    run: &Run,
    manifest: &Manifest,
    package: &Path,
    (workflow, inputs, random, settings): Workflow<'_>,
    sent: &AtomicBool,
) -> Result<String, Finished> {
    let text = tokio::fs::read_to_string(package.join(workflow)).await.map_err(internal)?;
    let mut nodes = comfyui_nodes(serde_json::from_str(&text).map_err(internal)?).map_err(internal)?;
    let mut set = |target: &str, value: Value| {
        let (node, input) = comfyui_target(target).expect("checked on install");
        nodes[node]["inputs"][input] = value;
    };
    for (target, value) in settings {
        set(target, value);
    }
    for target in random {
        set(target, json!(rand_seed()));
    }
    let files: BTreeMap<_, _> =
        manifest.files(&run.input).filter_map(|(f, ids)| Some((&*f.name, *ids.first()?))).collect();
    for (field, target) in inputs {
        let value = match files.get(field.as_str()) {
            Some(upload) => json!(upload_image(app, url, upload).await?),
            None => match run.input.get(field) {
                Some(value) => value.clone(),
                None => continue,
            },
        };
        set(target, value);
    }

    let queued = app.http.post(format!("{url}/prompt")).json(&json!({ "prompt": nodes, "client_id": run.run_id }));
    sent.store(true, Ordering::Relaxed);
    let response = queued.send().await.map_err(gone)?;
    let status = response.status();
    let answer: Value = response.json().await.map_err(gone)?;
    if !status.is_success() {
        return Err(fail("tool_failed", format!("ComfyUI refused the workflow: {}", refusal(&answer))));
    }
    Ok(answer["prompt_id"].as_str().ok_or_else(|| internal("ComfyUI returned no prompt_id"))?.to_owned())
}

/// The files a finished workflow has saved: pictures and video are in `images`, sound in `audio`, models in `3d`, and
/// nodes of others have names of their own.
fn saved(entry: &Value) -> Vec<&Value> {
    let nodes = entry["outputs"].as_object().into_iter().flat_map(|o| o.values());
    let lists = nodes.filter_map(Value::as_object).flat_map(|o| o.values());
    let files = lists.filter_map(Value::as_array).flatten();
    files.filter(|f| f["type"] == "output" && f["filename"].is_string()).collect()
}

/// Save what the workflow has made into the run's output.
async fn download(app: &App, url: &str, entry: &Value, output: &Path) -> Result<(), Finished> {
    for (n, made) in saved(entry).into_iter().enumerate() {
        let name = made["filename"].as_str().unwrap_or_default();
        let local = Path::new(name).file_name().ok_or_else(|| internal("ComfyUI returned a file without a name"))?;
        let query =
            [("filename", name), ("subfolder", made["subfolder"].as_str().unwrap_or_default()), ("type", "output")];
        let response = app.http.get(format!("{url}/view")).query(&query).send().await.map_err(gone)?;
        let response = response.error_for_status().map_err(gone)?;
        // Two save nodes may use the same name.
        let mut file = tokio::fs::File::create(output.join(format!("{n:02}-{}", local.to_string_lossy())))
            .await
            .map_err(internal)?;
        let (mut body, mut size) = (response.bytes_stream(), 0u64);
        while let Some(chunk) = futures_util::StreamExt::next(&mut body).await {
            let chunk = chunk.map_err(gone)?;
            size += chunk.len() as u64;
            if size > MAX_FILE {
                return Err(fail("tool_failed", "ComfyUI returned a file larger than 1 GiB"));
            }
            file.write_all(&chunk).await.map_err(internal)?;
        }
        file.flush().await.map_err(internal)?;
    }
    Ok(())
}

/// The history entry once the workflow has finished.
async fn history(app: &App, url: &str, id: &str) -> Result<Value, Finished> {
    let (mut since, mut missing) = (tokio::time::Instant::now(), 0);
    loop {
        tokio::time::sleep(POLL).await;
        match get(app, url, &format!("/history/{id}")).await {
            Ok(mut history) if history.get(id).is_some() => return Ok(history[id].take()),
            Ok(_) => {
                since = tokio::time::Instant::now();
                // A restarted ComfyUI has forgotten the workflow: it is neither in the history nor in the queue.
                // The entry moves from the queue to the history in one step, so a few misses in a row are needed.
                let queue = get(app, url, "/queue").await.unwrap_or_default();
                if queue.is_null() || in_queue(&queue).any(|item| item[1] == id) {
                    missing = 0;
                } else {
                    missing += 1;
                    if missing >= LOST_MISSES {
                        return Err(lost("tool_unavailable", "ComfyUI lost the workflow, probably it was restarted"));
                    }
                }
            }
            Err(e) if since.elapsed() > LOST_AFTER => return Err(gone(e)),
            Err(_) => {}
        }
    }
}

async fn within(run_id: &str, work: impl Future<Output = ()>) {
    if tokio::time::timeout(CANCEL_WITHIN, work).await.is_err() {
        eprintln!("run {run_id}: ComfyUI does not answer, its workflow may go on there");
    }
}

/// Cancel the workflow of a run that ended before ComfyUI told its ID: the request may have reached it all the same,
/// and is seen in its queue a little later.
async fn abandon(app: &App, url: &str, run_id: &str) {
    for _ in 0..3 {
        if let Ok(Some(id)) = earlier(app, url, run_id).await {
            return cancel(app, url, &id).await;
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Take the workflow out of the queue; interrupt ComfyUI only if this workflow is the one running.
async fn cancel(app: &App, url: &str, id: &str) {
    let running =
        get(app, url, "/queue").await.ok().and_then(|q| q["queue_running"].as_array().cloned()).unwrap_or_default();
    if running.iter().any(|item| item[1] == id) {
        let _ = app.http.post(format!("{url}/interrupt")).json(&json!({ "prompt_id": id })).send().await;
    }
    let _ = app.http.post(format!("{url}/queue")).json(&json!({ "delete": [id] })).send().await;
}

/// ComfyUI's input directory is shared by everyone, so the name carries the upload ID.
async fn upload_image(app: &App, url: &str, upload: &str) -> Result<String, Finished> {
    // Streamed: an upload may be gigabytes.
    let file = tokio::fs::File::open(app.dirs.uploads.join(upload)).await.map_err(internal)?;
    let size = file.metadata().await.map_err(internal)?.len();
    let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file));
    let part = reqwest::multipart::Part::stream_with_length(body, size).file_name(format!("verso-{upload}"));
    let form = reqwest::multipart::Form::new().part("image", part).text("overwrite", "true");
    let response = app.http.post(format!("{url}/upload/image")).multipart(form).send().await.map_err(gone)?;
    let answer: Value = response.error_for_status().map_err(gone)?.json().await.map_err(gone)?;
    let name = answer["name"].as_str().ok_or_else(|| internal("ComfyUI did not name the uploaded image"))?;
    Ok(match answer["subfolder"].as_str().filter(|s| !s.is_empty()) {
        Some(folder) => format!("{folder}/{name}"),
        None => name.to_owned(),
    })
}

/// What ComfyUI says about a refused workflow, shortened.
fn refusal(answer: &Value) -> String {
    let error = answer["error"]["message"].as_str().unwrap_or("unknown error");
    let details = answer["node_errors"].as_object().into_iter().flat_map(|n| n.values());
    let details: Vec<_> = details
        .flat_map(|n| n["errors"].as_array().into_iter().flatten())
        .filter_map(|e| Some(format!("{}: {}", e["message"].as_str()?, e["details"].as_str().unwrap_or_default())))
        .collect();
    let text = if details.is_empty() { error.to_owned() } else { format!("{error}; {}", details.join("; ")) };
    text.chars().take(2048).collect()
}

/// A sampler's seed: 48 bits, exact in JSON numbers everywhere. Bytes 10..16 of a v4 UUID are fully random.
fn rand_seed() -> u64 {
    uuid::Uuid::new_v4().as_bytes()[10..16].iter().fold(0, |n, &b| n << 8 | u64::from(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_workflow_says_why() {
        let status = |message: Value| json!({ "status_str": "error", "messages": [["execution_start", {}], message] });
        let error = json!(["execution_error", { "exception_message": "out of memory\n" }]);
        assert_eq!(failure(&status(error)), "out of memory");
        let stopped = json!(["execution_interrupted", { "node_id": "3" }]);
        assert_eq!(failure(&status(stopped)), "it was interrupted in ComfyUI");
        assert_eq!(failure(&json!({ "status_str": "error" })), r#"{"status_str":"error"}"#);
    }
}
