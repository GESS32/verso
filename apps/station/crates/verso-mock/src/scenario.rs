//! Initial states. Demo resources have fixed IDs so that tests can refer to them.

use std::sync::atomic::{AtomicBool, Ordering};

use clap::ValueEnum;
use rusqlite::{Connection, Result, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use verso_api::manifest::Manifest;
use verso_api::{Progress, Upload};
use verso_station::db::{self, Finished};
use verso_station::{App, Dirs};

use crate::simulate::{AUDIO, SLOW, TEXT, failed, success, tool_failed};

#[derive(Clone, Copy, Default, PartialEq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scenario {
    /// History with every outcome, a partly failed batch and a draft
    #[default]
    Default,
    /// No runs and no batches
    Empty,
    /// A still picture for screenshots: one run at 40% with a queue behind it
    Busy,
}

/// The mock's tools. The official ones and the example are taken from their own manifests.
const TOOLS: [&str; 9] = [
    include_str!("../../../tools/extract-audio/verso.json"),
    include_str!("../../../examples/text-stats/verso.json"),
    include_str!("../../../tools/web-search/verso.json"),
    include_str!("../../../tools/web-read/verso.json"),
    include_str!("../tools/all-fields.json"),
    include_str!("../tools/slow.json"),
    include_str!("../tools/draw.json"),
    include_str!("../tools/fail.json"),
    include_str!("../tools/unavailable.json"),
];

/// The web tools need SearXNG and verso-web-read on the station; here their runs are simulated, so any command that
/// exists will do and they are available.
fn simulated(text: &str) -> String {
    let mut m: Value = serde_json::from_str(text).expect("mock manifests are JSON");
    if m["id"].as_str().is_some_and(|id| id.starts_with("verso/web-")) {
        m["executor"] = json!({ "type": "process", "command": "sh" });
    }
    m.to_string()
}

const CLIP: &str = "upl_demo_clip";
const BOOK: &str = "upl_demo_book";
const MINUTE: i64 = 60_000;

/// Replace the whole state.
/// The `busy` station is held by a task queue, as when the old queue runs on a real one.
pub async fn load(
    app: &App,
    frozen: &AtomicBool,
    station: &crate::station::Sim,
    scenario: Scenario,
) -> anyhow::Result<()> {
    station.reset(scenario == Scenario::Busy);
    app.station.forget().await;
    // The one private network is off again, and the loop drops every address it had opened for it.
    app.db.call(|c| verso_station::networks::store(c, crate::station::NETWORK_ID, false)).await?;
    app.networks.wake();
    // Nothing may be taken from the queue while the state is being replaced.
    frozen.store(true, Ordering::SeqCst);
    *app.pairing_failures.lock().unwrap() = Default::default();
    let (uploads, artifacts) = (app.dirs.uploads.clone(), app.dirs.artifacts.clone());
    let dirs = Dirs { uploads, artifacts, root: "".into(), tmp: "".into(), tools: "".into() };
    app.db
        .call(move |c| {
            // A transaction, not `BEGIN; …; COMMIT` in a batch: a refusal half way (a foreign key, say) rolls
            // back instead of leaving the connection inside an open transaction.
            let tx = c.transaction()?;
            tx.execute_batch(
                "DELETE FROM idempotency; DELETE FROM device_permissions; DELETE FROM devices; DELETE FROM owners; DELETE FROM artifacts; DELETE FROM run_uploads; DELETE FROM item_uploads; \
                 DELETE FROM batch_items; DELETE FROM batches; DELETE FROM pipeline_nodes; DELETE FROM pipeline_uploads; DELETE FROM pipeline_chat; DELETE FROM pipelines; DELETE FROM engine_switch; DELETE FROM then_start; DELETE FROM chat_back; DELETE FROM retries; DELETE FROM runs; DELETE FROM uploads; \
                 DELETE FROM active_tools; DELETE FROM tool_versions; DELETE FROM tool_keys; DELETE FROM pairing_codes; DELETE FROM requests; DELETE FROM perf; DELETE FROM switches;",
            )?;
            tx.commit()?;
            for text in TOOLS.map(simulated) {
                let m = Manifest::parse(&text).expect("mock manifests are valid");
                let version = m.version.to_string();
                db::insert_tool(c, &m.id, &version, "mock", &text, None)?;
                db::activate_tool(c, &m.id, &version)?;
            }
            let mut seed = Seed { c, dirs: &dirs, now: db::now_ms() };
            match scenario {
                Scenario::Empty => Ok(()),
                Scenario::Default => seed.history(),
                Scenario::Busy => seed.history().and_then(|()| seed.queue()),
            }
        })
        .await
        // A load that failed must not leave the queue frozen for good.
        .inspect_err(|_| frozen.store(false, Ordering::SeqCst))?;
    frozen.store(scenario == Scenario::Busy, Ordering::SeqCst);
    Ok(())
}

struct Seed<'a> {
    c: &'a mut Connection,
    dirs: &'a Dirs,
    now: i64,
}

impl Seed<'_> {
    /// Every outcome, from the oldest to the newest.
    fn history(&mut self) -> Result<()> {
        for (id, name) in [(CLIP, "vacation.mp4"), (BOOK, "book.txt")] {
            std::fs::write(self.dirs.uploads.join(id), name).map_err(io)?;
            let expires = self.now + 24 * 60 * MINUTE;
            let upload = Upload {
                upload_id: id.into(),
                name: name.into(),
                size: name.len() as u64,
                expires_at: db::rfc3339(expires),
            };
            db::insert_upload(self.c, &upload, expires, None)?;
        }
        let video = |format: &str| json!({ "video": { "upload_id": CLIP }, "format": format });

        self.past("run_demo_audio", AUDIO, video("wav"), 120, None)?;
        self.batch("bat_demo_partial", "Night processing", 83, true)?;
        for i in 1..=3 {
            let run = format!("run_demo_batch_{i}");
            self.past(&run, AUDIO, video("mp3"), 82 - i, (i == 2).then(tool_failed))?;
            self.item("bat_demo_partial", &format!("itm_demo_{i}"), AUDIO, &video("mp3"), Some(&run))?;
        }
        let book = json!({ "text": { "upload_id": BOOK }, "top": 20, "ignore_case": true });
        self.past("run_demo_words", TEXT, book, 60, None)?;
        self.past(
            "run_demo_failed",
            AUDIO,
            json!({ "video": { "upload_id": BOOK }, "format": "mp3" }),
            30,
            Some(tool_failed()),
        )?;
        self.past("run_demo_cancelled", SLOW, json!({}), 15, Some(Finished::Cancelled))?;
        let interrupted = failed("execution_interrupted", "The server stopped while the run was in progress");
        self.past("run_demo_interrupted", SLOW, json!({}), 10, Some(interrupted))?;
        self.batch("bat_demo_draft", "For tonight", 5, false)?;
        self.item("bat_demo_draft", "itm_demo_draft", AUDIO, &json!({ "video": { "upload_id": CLIP } }), None)?;
        self.requests()?;
        self.journals()
    }

    /// A few rows of the chat journal, so that clients have something to show beside their own requests.
    fn requests(&self) -> Result<()> {
        let rows = [
            ("req_demo_1", "mock-vision", 1, 2, Some(256), Some(120), 4200, "ok", None::<&str>, 50, Some("opencode")),
            ("req_demo_2", "mock-text", 1, 0, None, None, 900, "cancelled", None, 30, Some("pi")),
            ("req_demo_3", "mock-text", 0, 0, Some(12), Some(34), 1500, "error", Some("429"), 12, None),
        ];
        for (id, model, stream, images, prompt, completion, duration, outcome, detail, minutes, client) in rows {
            self.c.execute(
                "INSERT INTO requests (id, device_id, model, stream, images, prompt_tokens, completion_tokens, \
                 duration_ms, outcome, detail, created_at, client, read_tokens, read_ms, generated_tokens, \
                 generated_ms) VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?5, ?12, ?6, ?13)",
                params![
                    id,
                    model,
                    stream,
                    images,
                    prompt,
                    completion,
                    duration,
                    outcome,
                    detail,
                    self.now - minutes * MINUTE,
                    client,
                    prompt.map(|n| f64::from(n) / 2.4),
                    completion.map(|n| f64::from(n) * 9.0)
                ],
            )?;
        }
        Ok(())
    }

    fn queue(&mut self) -> Result<()> {
        self.batch("bat_demo_active", "Big queue", 0, true)?;
        for i in 1..=4 {
            let run = format!("run_demo_active_{i}");
            self.run(&run, SLOW, &json!({}), self.now, if i == 1 { "running" } else { "queued" })?;
            self.item("bat_demo_active", &format!("itm_demo_active_{i}"), SLOW, &json!({}), Some(&run))?;
        }
        db::set_progress(self.c, "run_demo_active_1", &Progress { value: 0.4, message: Some("working".into()) })
    }

    /// A few readings of the load and station changes, so that the journals have something to show.
    fn journals(&self) -> Result<()> {
        for minutes in (0..12).rev() {
            // A busy hour of a desktop: the GPU works in waves, as the simulated load does.
            let wave = ((12 - minutes) as f64 / 2.0).sin();
            self.c.execute(
                "INSERT INTO perf (at, cpu, ram, ram_total, swap, swap_total, vram, vram_total, gpu_busy, cpu_temp, \
                 gpu_temp, gpu_hot, cpu_w, gpu_w, watts) VALUES (?1, ?2, ?3, 68719476736, 0, 8589934592, ?4, \
                 17179869184, ?5, 52.0, 58.0, 71.0, 28.0, 95.0, 123.0)",
                params![
                    self.now - minutes * MINUTE,
                    (30.0 + 20.0 * wave).round() as i64,
                    18253611008i64 + minutes * 1048576,
                    4831838208i64 + (wave * 2147483648.0) as i64,
                    (55.0 + 40.0 * wave).round() as i64
                ],
            )?;
        }
        let rows = [
            ("swt_demo_1", "start", "chat", Some("long"), "dev_phone", 96_000, "ok", None::<&str>),
            ("swt_demo_2", "start", "images", None, "executor", 41_000, "ok", None),
            ("swt_demo_3", "stop", "chat", None, "dev_phone", 3_000, "refused", Some("the station is busy")),
        ];
        for (id, kind, target, preset, actor, duration, outcome, detail) in rows {
            self.c.execute(
                "INSERT INTO switches (id, at, kind, target, preset, actor, duration_ms, outcome, detail) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![id, self.now - 30 * MINUTE, kind, target, preset, actor, duration, outcome, detail],
            )?;
        }
        Ok(())
    }

    fn run(&self, id: &str, tool: &str, input: &Value, created: i64, status: &str) -> Result<()> {
        self.c.execute(
            "INSERT INTO runs (id, tool_id, tool_version, input, status, created_at, started_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, IIF(?5 = 'queued', NULL, ?6 + 1000))",
            params![id, tool, "1.0.0", input.to_string(), status, created],
        )?;
        Ok(())
    }

    /// A finished run; `end` is `None` for a successful one.
    fn past(&mut self, id: &str, tool: &str, input: Value, minutes: i64, end: Option<Finished>) -> Result<()> {
        let created = self.now - minutes * MINUTE;
        self.run(id, tool, &input, created, "running")?;
        let upload = if tool == TEXT { "book.txt" } else { "vacation.mp4" };
        let end = end.map_or_else(|| success(self.dirs, id, tool, &input, upload).map_err(io), Ok)?;
        db::finish_run(self.c, id, &end)?;
        self.c.execute("UPDATE runs SET finished_at = ?2 WHERE id = ?1", params![id, created + 13_000])?;
        Ok(())
    }

    fn batch(&self, id: &str, name: &str, minutes: i64, started: bool) -> Result<()> {
        let created = self.now - minutes * MINUTE;
        self.c.execute(
            "INSERT INTO batches (id, name, created_at, started_at) VALUES (?1, ?2, ?3, IIF(?4, ?3, NULL))",
            params![id, name, created, started],
        )?;
        Ok(())
    }

    fn item(&self, batch: &str, id: &str, tool: &str, input: &Value, run: Option<&str>) -> Result<()> {
        self.c.execute(
            "INSERT INTO batch_items (id, batch_id, tool_id, input, run_id) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, batch, tool, input.to_string(), run],
        )?;
        Ok(())
    }
}

fn io(e: std::io::Error) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(e))
}
