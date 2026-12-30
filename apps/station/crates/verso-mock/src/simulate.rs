//! Simulated execution: runs go through the same states as on the server, but no program is started.

use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::{Instant, sleep};
use verso_api::manifest::file_values;
use verso_api::{Artifact, Progress, Run, RunError, RunStatus};
use verso_station::db::{self, Finished};
use verso_station::executor::Work;
use verso_station::{App, Dirs};

pub const AUDIO: &str = "verso/extract-audio";
pub const TEXT: &str = "example/text-stats";
pub const SLOW: &str = "mock/slow";
pub const FAIL: &str = "mock/fail";
pub const WEB_SEARCH: &str = "verso/web-search";
pub const WEB_READ: &str = "verso/web-read";

const SLOW_TIME: Duration = Duration::from_secs(60);
/// Searching and reading take about a second on a station.
const WEB_TIME: Duration = Duration::from_millis(500);
const STOP_TIME: Duration = Duration::from_millis(500);
const STEP: Duration = Duration::from_millis(100);

/// The work of the server's own loop, simulated: the queue and the engines behave as on a station.
pub struct Simulated {
    /// While it is set, nothing is taken from the queue and no engine is started.
    pub frozen: Arc<AtomicBool>,
    pub run_time: Duration,
}

impl Work for Simulated {
    fn held(&self) -> bool {
        self.frozen.load(Ordering::SeqCst)
    }

    fn run(&self, app: Arc<App>, run: Run) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let run_time = self.run_time;
        Box::pin(async move {
            if let Err(e) = simulate(&app, &run, run_time).await {
                eprintln!("simulation error: {e}");
            }
        })
    }
}

async fn simulate(app: &App, run: &Run, run_time: Duration) -> anyhow::Result<()> {
    let length = match run.tool_id.as_str() {
        SLOW => SLOW_TIME,
        WEB_SEARCH | WEB_READ => WEB_TIME,
        _ => run_time,
    };
    let started = Instant::now();
    let finished = loop {
        let value = (started.elapsed().as_secs_f64() / length.as_secs_f64().max(0.001)).min(1.0);
        let progress = Progress { value: (value * 1000.0).round() / 1000.0, message: Some("working".into()) };
        let id = run.run_id.clone();
        let current = app
            .db
            .call(move |c| {
                db::set_progress(c, &id, &progress)?;
                db::get_run(c, &id)
            })
            .await?;
        match current.map(|r| r.status) {
            // The state was reset and the run no longer exists.
            None => return Ok(()),
            Some(RunStatus::Cancelling) => {
                sleep(STOP_TIME).await;
                break Finished::Cancelled;
            }
            _ if started.elapsed() >= length => break outcome(app, run).await?,
            _ => sleep(STEP.min(length.saturating_sub(started.elapsed()))).await,
        }
    };
    let id = run.run_id.clone();
    app.db
        .call(move |c| if db::get_run(c, &id)?.is_some() { db::finish_run(c, &id, &finished) } else { Ok(()) })
        .await?;
    Ok(())
}

async fn outcome(app: &App, run: &Run) -> anyhow::Result<Finished> {
    let upload = run
        .input
        .as_object()
        .and_then(|fields| fields.values().flat_map(file_values).find_map(|v| v["upload_id"].as_str()));
    let name = match upload.map(str::to_owned) {
        Some(id) => app.db.call(move |c| db::upload_name(c, &id)).await?.unwrap_or_default(),
        None => "result".into(),
    };
    if run.tool_id == FAIL || name.starts_with("broken") {
        return Ok(tool_failed());
    }
    Ok(success(&app.dirs, &run.run_id, &run.tool_id, &run.input, &name)?)
}

pub fn tool_failed() -> Finished {
    failed("tool_failed", "Invalid data found when processing input")
}

pub fn failed(code: &str, message: &str) -> Finished {
    Finished::Failed(RunError { code: code.into(), message: message.into(), summary: None })
}

/// A plausible result. `upload` is the name of the input file.
pub fn success(dirs: &Dirs, run_id: &str, tool_id: &str, input: &Value, upload: &str) -> std::io::Result<Finished> {
    let stem = Path::new(upload).file_stem().unwrap_or_default().to_string_lossy();
    match tool_id {
        WEB_SEARCH => return Ok(Finished::Succeeded(vec![], Some(web_search(input)))),
        WEB_READ => return Ok(Finished::Succeeded(vec![], Some(web_read(input)))),
        _ => {}
    }
    let (name, data, result) = match tool_id {
        AUDIO => (format!("{stem}.{}", input["format"].as_str().unwrap_or("wav")), silence(2), None),
        TEXT => (
            format!("{stem}-words.csv"),
            b"word,count\r\nthree,3\r\ntwo,2\r\none,1\r\n".to_vec(),
            Some(json!({ "words": 6, "unique": 3 })),
        ),
        _ => ("result.json".into(), input.to_string().into_bytes(), Some(json!({ "input": input }))),
    };
    let artifact = Artifact {
        artifact_id: db::new_id("art"),
        run_id: run_id.into(),
        media_type: mime_guess::from_path(&name).first_or_octet_stream().essence_str().into(),
        name,
        size: data.len() as u64,
    };
    std::fs::write(dirs.artifacts.join(&artifact.artifact_id), data)?;
    Ok(Finished::Succeeded(vec![artifact], result))
}

/// SearXNG's answer in short: six made-up results about the query.
fn web_search(input: &Value) -> Value {
    let q = input["q"].as_str().unwrap_or_default();
    let slug: String = q.split_whitespace().collect::<Vec<_>>().join("-").to_lowercase();
    let results: Vec<Value> = (1..=6)
        .map(|i| {
            json!({
                "title": format!("{q} \u{2014} result {i}"),
                "url": format!("https://example.com/{slug}/{i}"),
                "content": format!("A made-up snippet number {i} about {q}, as a search engine shows it."),
                "engines": ["bing", "yandex"],
                "publishedDate": if i == 1 { Value::from("2026-12-01T00:00:00") } else { Value::Null },
            })
        })
        .collect();
    json!({ "query": q, "number_of_results": 6, "results": results, "answers": [], "suggestions": [],
            "unresponsive_engines": [] })
}

/// verso-web-read's answer: every address is read, except one on `blocked.example`.
fn web_read(input: &Value) -> Value {
    let query = input["query"].as_str().unwrap_or("the page");
    let pages: Vec<Value> = input["urls"]
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .map(|url| match url.contains("blocked.example") {
            true => json!({ "url": url, "status": "access_denied", "detail": "HTTP 403 Forbidden" }),
            false => {
                let text = format!("A made-up page about {query}.\n\nIts second paragraph, from {url}.");
                json!({ "url": url, "final_url": url, "status": "ok", "title": format!("Page about {query}"),
                        "tokens": text.len() / 4, "truncated": false, "text": text })
            }
        })
        .collect();
    json!({ "pages": pages })
}

/// A real WAV that clients can open: 8 kHz, mono, 16 bits.
fn silence(seconds: u32) -> Vec<u8> {
    let size = seconds * 16000;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(8000u32.to_le_bytes());
    wav.extend(16000u32.to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend(size.to_le_bytes());
    wav.resize(wav.len() + size as usize, 0);
    wav
}
