//! The executor takes runs from the queue and starts the tool: an external process, an HTTP service or a ComfyUI
//! workflow. `schedule` decides which runs may go and which engine to start; the loop here reads the queue and the
//! station for it and does what it says. Work on the GPU goes one run at a time; beside it go up to `LIGHT_SLOTS` runs
//! of light tools and one of a tool without the GPU.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::pin::{Pin, pin};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::{FutureExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use verso_api::manifest::{Context, Encoding, Executor, FieldType, InputFile, InputFiles, Manifest};
use verso_api::{Artifact, EngineState, Progress, Run, RunError, Station};

use crate::db::{self, Finished};
use crate::documents::Document;
use crate::forecast::Gpu;
use crate::schedule::{self, Look, Memory, Queued, Start};
use crate::workdir::{WorkDir, allow};
use crate::{App, comfyui, free_space, llm, pipeline, station, tools};

/// How many trailing bytes of the tool's stderr to keep for the error message.
const STDERR_TAIL: usize = 2048;
/// Limit for the structured result and for one protocol line.
const MAX_RESULT: usize = 1 << 20;
const MAX_ARTIFACTS: usize = 200;
/// Limit for a file returned by an HTTP tool.
const MAX_HTTP_FILE: u64 = 8 << 30;
/// The text and the page pictures of one document in a chat request, and the time to read it.
const MAX_DOCUMENT: u64 = 32 << 20;
const DOCUMENT_SECONDS: u64 = 120;
/// How long to wait between SIGTERM and SIGKILL.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// How many runs of light tools may go at once beside the queue.
pub(crate) const LIGHT_SLOTS: usize = 4;
/// The same for heavy tools without the GPU, which take the processor.
pub(crate) const CPU_SLOTS: usize = 1;

/// What to do with the chat engine a finished run stopped.
#[derive(Debug, PartialEq, Eq)]
enum Restore {
    Start,
    AlreadyThere,
    Skip(&'static str),
}

/// Whether the chat comes back. `allowed` holds the station engine ids the finished runs' tools needed, beside the
/// chat engine itself: work the owner started meanwhile is never stopped.
fn restore_plan(station: &Station, engine: &str, preset: Option<&str>, allowed: &[String]) -> Restore {
    if station.busy.is_some() {
        return Restore::Skip("the station is busy");
    }
    let Some(chat) = station.engines.iter().find(|e| e.engine_id == engine) else {
        return Restore::Skip("the station no longer knows this engine");
    };
    let running_elsewhere = |e: &verso_api::Engine| {
        e.engine_id != engine && e.state != EngineState::Stopped && !allowed.iter().any(|id| id == &e.engine_id)
    };
    if station.engines.iter().any(running_elsewhere) {
        return Restore::Skip("other work is running");
    }
    if chat.state == EngineState::Starting {
        // It is coming up already, whatever preset it takes: stopping it would only slow it down.
        return Restore::AlreadyThere;
    }
    match chat.state {
        EngineState::Running if chat.preset.as_deref() == preset => Restore::AlreadyThere,
        _ => Restore::Start,
    }
}

/// Start again the chat engine the finished runs stopped. Every row is marked done before the driver is asked, so a
/// start that fails is not tried again in a loop; of the runs that started, the newest one decides.
async fn restore_chats(app: Arc<App>) {
    let owed = match app.db.call(|c| db::due_then_starts(c)).await {
        Ok(owed) => owed,
        Err(e) => {
            eprintln!("cannot read the chats to start again: {e}");
            return;
        }
    };
    // The debt is written off only once the station can be read: a driver that fails for a moment would leave the
    // owner without their chat.
    let mut station = station::status(&app).await;
    for _ in 0..5 {
        if station.is_ok() {
            break;
        }
        tokio::time::sleep(app.station_poll * 5 / 2).await;
        station = station::status(&app).await;
    }
    let ids = owed.iter().map(|chat| chat.run_id.clone()).collect::<Vec<_>>();
    if let Err(e) = app.db.call(move |c| db::finish_then_starts(c, &ids)).await {
        eprintln!("cannot mark the chats as started again: {e}");
        return;
    }
    // A run cancelled before it started stopped no chat, so only the newest started run decides.
    let Some(last) = owed.iter().rev().find(|chat| chat.started) else { return };
    let (engine, preset) = (last.engine.clone(), last.preset.clone());
    let station = match station {
        Ok(station) => station,
        Err(e) => {
            eprintln!("cannot read the station to start the chat again: {e:?}");
            return;
        }
    };
    let by_id = |name: &str| schedule::find(&station, name).map(|e| e.engine_id.clone());
    let mut allowed = vec![engine.clone()];
    for chat in owed.iter().filter(|chat| chat.started) {
        let id = chat.run_id.clone();
        let run = app.db.call(move |c| db::get_run(c, &id)).await.ok().flatten();
        let Some(run) = run else { continue };
        let manifest = tools::find(&app, &run.tool_id, Some(&run.tool_version)).await.ok().flatten();
        if let Some(found) = manifest.as_ref().and_then(|m| m.needs_engine()).and_then(&by_id)
            && !allowed.contains(&found)
        {
            allowed.push(found);
        }
    }
    match restore_plan(&station, &engine, preset.as_deref(), &allowed) {
        Restore::Skip(reason) => eprintln!("the chat engine {engine} does not start again: {reason}"),
        Restore::AlreadyThere => {}
        Restore::Start => {
            eprintln!("restarting the chat engine {engine} after the runs that stopped it");
            let args = start_args(&engine, preset.as_deref(), true);
            if let Err(e) = station::change(app.clone(), "executor", args).await {
                eprintln!("the chat engine {engine} was not started again: {e:?}");
            }
        }
    }
}

/// The chat this start stops, or one stopped earlier and not back yet, comes back after the runs of models it is
/// stopped for. Written before the start, when it is known what runs: the consent may come long after the run was asked
/// for, and from any client. Returns the tool versions that owe the chat for this start alone, should it be refused.
async fn remember_chat(
    app: &App,
    queue: &[Queued],
    station: &Station,
    start: &Start,
) -> rusqlite::Result<Vec<(String, String)>> {
    if !start.switch {
        return Ok(vec![]);
    }
    let on_it = |q: &&Queued| {
        q.switch && q.engine().and_then(|e| schedule::find(station, e)).is_some_and(|e| e.engine_id == start.engine)
    };
    let tools = queue.iter().filter(on_it).map(|q| (q.id.clone(), q.version.clone())).collect::<Vec<_>>();
    let running = llm::running_chat(station).map(|chat| (chat.engine_id.clone(), chat.preset.clone()));
    let (own, stops) = (start.engine.clone(), running.is_some());
    let owing = tools.clone();
    let write = move |c: &mut rusqlite::Connection| {
        let chat = match running {
            Some(chat) => Some(chat),
            None => db::owed_chat(c)?,
        };
        match chat.filter(|(engine, _)| *engine != own) {
            Some((engine, preset)) => db::owe_chat(c, &owing, &engine, preset.as_deref()),
            None => Ok(()),
        }
    };
    app.db.call(write).await?;
    Ok(if stops { tools } else { vec![] })
}

/// The driver's command that starts an engine; `yes` — it may stop other work.
fn start_args(engine: &str, preset: Option<&str>, yes: bool) -> Vec<String> {
    let preset = preset.into_iter().flat_map(|preset| ["--preset", preset]);
    ["start", engine].into_iter().chain(preset).chain(yes.then_some("--yes")).map(str::to_owned).collect()
}

/// Start an engine through the station driver; the outcome is the reason its runs wait if it did not start.
async fn start_engine(app: &Arc<App>, start: &Start) -> Option<&'static str> {
    let Start { engine, preset, switch, .. } = start;
    eprintln!("starting engine {engine} for queued runs{}", if *switch { ", may stop other work" } else { "" });
    let args = start_args(engine, preset.as_deref(), *switch);
    match station::change(app.clone(), "executor", args).await {
        Ok(()) => None,
        Err(station::Failure::Refused(why)) => {
            eprintln!("engine {engine} was not started: {why}");
            Some(if *switch { schedule::BUSY } else { schedule::NEEDS_CONSENT })
        }
        Err(e) => {
            eprintln!("engine {engine} was not started: {e:?}");
            Some(schedule::UNAVAILABLE)
        }
    }
}

/// What the loop does with a run it took: the server executes it, `verso-mock` simulates it.
pub trait Work: Send + Sync + 'static {
    /// Nothing is taken from the queue and no engine is started while this holds.
    fn held(&self) -> bool;
    /// Asked while the queue is held and nothing of the executor is in progress: whether the loop ends here.
    fn over(&self, _app: &App) -> bool {
        false
    }
    /// Carry the run out and record its outcome.
    fn run(&self, app: Arc<App>, run: Run) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

struct Tools(Arc<App>);

impl Work for Tools {
    /// A new version is on the disk, see `restart`.
    fn held(&self) -> bool {
        self.0.restart.replaced()
    }

    fn over(&self, app: &App) -> bool {
        // An engine start or update from a client is work too.
        match app.station.changing.clone().try_lock_owned() {
            Ok(guard) => {
                let due = app.restart.due();
                if due {
                    // For good: requests are answered until the very exit, and a change begun now would be cut off.
                    std::mem::forget(guard);
                }
                due
            }
            Err(_) => {
                app.restart.working();
                false
            }
        }
    }

    fn run(&self, app: Arc<App>, run: Run) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(perform(app, run))
    }
}

/// Runs for the server's life; ends when the server has to exit for its new version.
pub async fn run_loop(app: Arc<App>) {
    tokio::spawn(comfyui::forget(app.clone()));
    // With an empty queue nothing else wakes the loop.
    let watched = app.clone();
    let watcher = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if watched.restart.replaced() {
                watched.wake.notify_one();
            }
        }
    });
    work_loop(app.clone(), Tools(app)).await;
    watcher.abort();
}

/// The tool versions with queued runs, the one with the oldest run first.
async fn queued(app: &App) -> rusqlite::Result<Vec<Queued>> {
    let mut queue = vec![];
    for (id, version, switch) in app.db.call(db::queued_tools).await? {
        let manifest = tools::find(app, &id, Some(&version)).await?;
        let lane = tools::lane(app, manifest.as_ref()).await?;
        queue.push(Queued { id, version, lane, switch });
    }
    Ok(queue)
}

/// Start runs of these tool versions until `slots` of them go; whether one started.
async fn fill(
    app: &Arc<App>,
    work: &impl Work,
    tasks: &mut JoinSet<()>,
    slots: usize,
    ready: &[String],
    gpu: bool,
) -> rusqlite::Result<bool> {
    let mut started = false;
    while tasks.len() < slots && !ready.is_empty() {
        let keys = ready.to_vec();
        let Some(run) = app.db.call(move |c| db::claim_next(c, Some(&keys), gpu)).await? else { break };
        tasks.spawn(work.run(app.clone(), run));
        started = true;
    }
    Ok(started)
}

pub async fn work_loop(app: Arc<App>, work: impl Work) {
    let mut memory = Memory::default();
    // The runs of the three lanes, a reading of the station, a start of an engine and the return of the chat the
    // finished runs stopped. Each is a task of its own, so that none of them holds up the others.
    let (mut light, mut cpu, mut gpu) = (JoinSet::new(), JoinSet::new(), JoinSet::new());
    let mut reading: Option<JoinHandle<Option<Station>>> = None;
    let mut starting: Option<JoinHandle<(Start, String, Option<&'static str>)>> = None;
    let mut restoring: Option<JoinHandle<()>> = None;
    // A finished reading, for one turn of the loop: a short `station_poll` may call it old by the time it is used.
    let mut look: Option<Option<Station>> = None;
    let mut starting_since: Option<Instant> = None;
    loop {
        // Steps of pipelines whose earlier steps are done join the queue first.
        let advanced = pipeline::advance(&app).await;
        if work.held() {
            for lane in [&mut light, &mut cpu, &mut gpu] {
                while lane.try_join_next().is_some() {}
            }
            let ended = light.is_empty()
                && cpu.is_empty()
                && gpu.is_empty()
                && starting.as_ref().is_none_or(|task| task.is_finished())
                && restoring.as_ref().is_none_or(|task| task.is_finished());
            if ended && work.over(&app) {
                return;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        }
        let turn = async {
            let queue = queued(&app).await?;
            // No run waits for an engine: the station does not matter.
            let seen = match look.take() {
                _ if !schedule::needs_station(&queue) => Some(None),
                Some(read) => Some(read),
                None => station::recent(&app).map(Some),
            };
            if seen.is_none() && reading.is_none() {
                let app = app.clone();
                reading = Some(tokio::spawn(async move {
                    station::status(&app).await.map_err(|e| eprintln!("cannot read the station: {e:?}")).ok()
                }));
            }
            let look = seen.as_ref().map_or(Look::Reading, |station| Look::Seen(station.as_ref()));
            memory.taken = !gpu.is_empty() || restoring.is_some();
            let plan = schedule::plan(&queue, &look, &mut memory, app.engine_turn, Instant::now());
            let waits = plan.waits.clone();
            app.db.call(move |c| db::set_waits(c, &waits)).await?;
            let mut started = fill(&app, &work, &mut light, LIGHT_SLOTS, &plan.light, false).await?;
            started |= fill(&app, &work, &mut cpu, CPU_SLOTS, &plan.cpu, false).await?;
            // While an engine starts, the GPU's lane waits: the start may stop the engine a run would need. So does
            // the chat coming back: it is planned from a reading of the station, and starting it `--yes` would stop
            // the engine of a run the user allowed in the meantime.
            let free = gpu.is_empty() && starting.is_none() && restoring.is_none() && seen.is_some();
            // Held while a run is taken: a change by a client or an update of an engine looks for runs after it begins.
            let still = free.then(|| station::Change::begin(&app)).flatten();
            let free = still.is_some();
            let took = free && fill(&app, &work, &mut gpu, 1, &plan.gpu, true).await?;
            drop(still);
            if took {
                memory.took(Instant::now());
                started = true;
            } else if free {
                if !plan.turn_over {
                    memory.idle();
                }
                // Nothing else can start: the engine of the oldest waiting run, or the chat a finished run stopped.
                if let Some(start) = plan.start {
                    let owing = match seen.as_ref().and_then(Option::as_ref) {
                        Some(station) => remember_chat(&app, &queue, station, &start).await?,
                        None => vec![],
                    };
                    memory.starting = Some(start.engine.clone());
                    starting_since = Some(Instant::now());
                    let app = app.clone();
                    starting = Some(tokio::spawn(async move {
                        let reason = start_engine(&app, &start).await;
                        if matches!(reason, Some(schedule::BUSY | schedule::NEEDS_CONSENT))
                            && let Err(e) = app.db.call(move |c| db::forgive_chat(c, &owing)).await
                        {
                            eprintln!("cannot forget the chat a refused start did not stop: {e}");
                        }
                        // The station after the attempt: the reading before it may be older than the refusal's cause.
                        let after = station::status(&app).await.map(|s| schedule::fingerprint(&s)).unwrap_or_default();
                        (start, after, reason)
                    }));
                } else if !started && !plan.gpu_left && app.db.call(|c| db::owes_chat(c)).await? {
                    restoring = Some(tokio::spawn(restore_chats(app.clone())));
                }
            }
            Ok::<_, rusqlite::Error>((started, !plan.waits.is_empty()))
        };
        // Whether to look again in a while even if nothing wakes the loop.
        let again = match turn.await {
            Ok((true, _)) => continue,
            Ok((false, waiting)) => waiting || !advanced || app.db.call(db::has_deferred).await.unwrap_or(false),
            Err(e) => {
                eprintln!("cannot read the queue, retrying: {e}");
                true
            }
        };
        *app.gpu.lock().unwrap_or_else(|e| e.into_inner()) =
            Gpu { turn: memory.turn(), starting: memory.starting.clone().zip(starting_since) };
        tokio::select! {
            _ = app.wake.notified() => {}
            Some(_) = light.join_next() => {}
            Some(_) = cpu.join_next() => {}
            Some(_) = gpu.join_next() => {}
            read = finished(&mut reading) => look = Some(read.flatten()),
            ended = finished(&mut starting) => {
                memory.starting = None;
                if let Some((start, station, reason)) = ended {
                    memory.started(start, station, reason, Instant::now());
                }
                forget(&mut reading);
            }
            _ = finished(&mut restoring) => forget(&mut reading),
            _ = tokio::time::sleep(app.station_poll * 5 / 2), if again => {}
        }
    }
}

/// Drop a reading begun before the station changed.
fn forget(reading: &mut Option<JoinHandle<Option<Station>>>) {
    if let Some(reading) = reading.take() {
        reading.abort();
    }
}

/// Wait for a task in `slot` and empty the slot; with no task, never.
async fn finished<T>(slot: &mut Option<JoinHandle<T>>) -> Option<T> {
    let Some(task) = slot else { return std::future::pending().await };
    let result = task.await;
    *slot = None;
    result.map_err(|e| eprintln!("an executor task failed: {e}")).ok()
}

/// Execute a run and record its outcome.
async fn perform(app: Arc<App>, run: Run) {
    let id = run.run_id.clone();
    eprintln!("run {id}: started ({} {})", run.tool_id, run.tool_version);
    let result = unwound(async {
        execute(&app, &run).await.map_or_else(|stop| stop, |done| Finished::Succeeded(done.artifacts, done.result))
    })
    .await;
    if let Finished::Lost(e) = &result {
        let (step, delay) = (id.clone(), app.busy_retry.saturating_mul(1000) as i64);
        match app.db.call(move |c| db::retry_step(c, &step, delay)).await {
            Ok(Some(n)) => return eprintln!("run {id}: retry {n} later ({}): {}", e.code, e.message),
            Ok(None) => {}
            Err(e) => eprintln!("cannot put run {id} back in the queue: {e}"),
        }
    }
    match &result {
        Finished::Busy(_) => eprintln!("run {id}: back in the queue"),
        Finished::Succeeded(..) => eprintln!("run {id}: succeeded"),
        Finished::Failed(e) | Finished::Lost(e) => eprintln!("run {id}: failed ({}): {}", e.code, e.message),
        Finished::Cancelled => eprintln!("run {id}: cancelled"),
    }
    let result = Arc::new(result);
    // Without a recorded outcome the run would stay in running forever, so wait until the database accepts it.
    loop {
        let (id, result) = (id.clone(), result.clone());
        match app.db.call(move |c| db::finish_run(c, &id, &result)).await {
            Ok(()) => break,
            Err(e) => eprintln!("cannot save run result, retrying: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// The outcome of the work, a failure if it panics: a run without one would stay in running until a restart.
async fn unwound(work: impl Future<Output = Finished>) -> Finished {
    AssertUnwindSafe(work).catch_unwind().await.unwrap_or_else(|_| internal("the run panicked, see above"))
}

pub(crate) fn fail(code: &str, message: impl Into<String>) -> Finished {
    Finished::Failed(RunError { code: code.into(), message: message.into(), summary: None })
}

/// What the tool needs could not be reached: see `Finished::Lost`.
pub(crate) fn lost(code: &str, message: impl Into<String>) -> Finished {
    Finished::Lost(RunError { code: code.into(), message: message.into(), summary: None })
}

/// The answer of a service that is starting, stopping or overloaded, or of the proxy in front of it.
pub(crate) fn is_away(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 502..=504)
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Finished {
    eprintln!("internal execution error: {e}");
    fail("internal_error", "The server could not process the run, see the server log")
}

/// Wait until this particular run is cancelled. The signal wakes every running run, so the database state decides;
/// listening starts before each check, so a signal between the check and the wait is not lost.
async fn cancelled(app: &App, run_id: &str) {
    loop {
        let mut signal = pin!(app.cancel.notified());
        signal.as_mut().enable();
        let id = run_id.to_owned();
        match app.db.call(move |c| db::is_cancelling(c, &id)).await {
            Ok(true) => return,
            Ok(false) => signal.await,
            Err(e) => {
                eprintln!("cannot check cancellation, retrying: {e}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

struct Done {
    artifacts: Vec<Artifact>,
    result: Option<Value>,
}

/// `Err` means the run ended without a result: it failed or was cancelled.
async fn execute(app: &App, run: &Run) -> Result<Done, Finished> {
    let temp = WorkDir::new(&app.dirs.tmp).map_err(internal)?;
    let taken = WorkDir::new(&app.dirs.tmp).map_err(internal)?;
    let result = execute_in(app, run, temp.path(), taken.path()).await;
    // Removing a large directory must not occupy a thread that serves requests.
    let _ = tokio::task::spawn_blocking(move || drop((temp, taken))).await;
    result
}

/// `taken` is outside the tool's reach; the output directory is moved there before its files are taken.
async fn execute_in(app: &App, run: &Run, temp: &Path, taken: &Path) -> Result<Done, Finished> {
    let manifest =
        tools::find(app, &run.tool_id, Some(&run.tool_version)).await.map_err(internal)?.ok_or_else(|| {
            fail("tool_unavailable", format!("The server no longer has {} {}", run.tool_id, run.tool_version))
        })?;
    let output = temp.join("output");
    std::fs::create_dir(&output).map_err(internal)?;

    let stop = async {
        let timeout = async {
            match manifest.timeout_seconds {
                Some(seconds) => tokio::time::sleep(Duration::from_secs(seconds)).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = cancelled(app, &run.run_id) => Finished::Cancelled,
            _ = timeout => fail("timed_out", "The tool did not finish within its time limit"),
            _ = disk_full(app) => {
                fail("disk_full", format!("The tool was stopped: less than {} MiB left on the disk", app.disk_reserve >> 20))
            }
        }
    };
    let result = match &manifest.executor {
        Executor::Process { .. } => {
            let mut files = BTreeMap::new();
            for (field, uploads) in manifest.files(&run.input) {
                let mut given = vec![];
                for upload in uploads {
                    let id = upload.to_owned();
                    let name = app.db.call(move |c| db::upload_name(c, &id)).await.map_err(internal)?;
                    let name = name.ok_or_else(|| fail("input_missing", "The uploaded file is no longer available"))?;
                    let path = app.dirs.uploads.join(upload).to_string_lossy().into_owned();
                    given.push(InputFile { path, name });
                }
                let given = match field.kind {
                    FieldType::Files => InputFiles::Many(given),
                    _ => InputFiles::One(given.pop().ok_or_else(|| internal("a file field without a file"))?),
                };
                files.insert(field.name.clone(), given);
            }
            run_process(app, run, &manifest, files, temp, stop).await?
        }
        // A service has no common way to stop work: cancelling closes the connection.
        Executor::Http { url, encoding, filename } => tokio::select! {
            r = call_http(app, run, (url, *encoding), filename.as_deref().unwrap_or("output"), &output) => r?,
            reason = stop => return Err(reason),
        },
        // Cancelling drops the request: the engine sees the connection close and stops generating.
        Executor::Chat { .. } => tokio::select! {
            r = crate::chat::ask(app, run, &manifest, &output) => r?,
            reason = stop => return Err(reason),
        },
        Executor::Comfyui { workflow, inputs, random, settings } => {
            let package = tools::package_dir(&app.dirs, &manifest.id, &run.tool_version);
            let values = tools::settings(app, &manifest).await.map_err(|e| fail("tool_unavailable", e))?;
            let targets = settings.iter().map(|(name, target)| (target.as_str(), values[name].clone())).collect();
            comfyui::run(app, run, &manifest, &package, (workflow, inputs, random, targets), &output, stop).await?;
            None
        }
    };
    let artifacts = collect(app, run, &output, taken).await?;
    if artifacts.is_empty() && result.is_none() {
        return Err(fail("tool_failed", "The tool produced no output"));
    }
    Ok(Done { artifacts, result })
}

/// The document of a chat request, read by the tool of `--chat-documents` (documents.rs has the contract). This is
/// no run: it is not queued or shown, and nothing of it stays on the disk. The error is for the model.
pub(crate) async fn read_document(app: &App, manifest: &Manifest, name: &str, data: &[u8]) -> Result<Document, String> {
    let said = |end: Finished| match end {
        Finished::Failed(e) | Finished::Lost(e) => e.message,
        _ => "the tool is busy".to_owned(),
    };
    let temp = WorkDir::new(&app.dirs.tmp).map_err(internal).map_err(said)?;
    let taken = WorkDir::new(&app.dirs.tmp).map_err(internal).map_err(said)?;
    let result = read_document_in(app, manifest, name, data, temp.path(), taken.path()).await;
    let _ = tokio::task::spawn_blocking(move || drop((temp, taken))).await;
    result.map_err(said)
}

async fn read_document_in(
    app: &App,
    manifest: &Manifest,
    name: &str,
    data: &[u8],
    temp: &Path,
    taken: &Path,
) -> Result<Document, Finished> {
    let mut input = json!({ "document": { "upload_id": "document" } });
    if manifest.input.iter().any(|f| f.name == "page_images") {
        input["page_images"] = json!(true);
    }
    let input = manifest.check_input(&input).map_err(|e| fail("tool_failed", format!("{}: {e}", manifest.id)))?;
    if !matches!(manifest.executor, Executor::Process { .. }) {
        return Err(fail("tool_failed", format!("{} is not a program", manifest.id)));
    }
    std::fs::create_dir(temp.join("output")).map_err(internal)?;
    let path = taken.join("document");
    tokio::fs::write(&path, data).await.map_err(internal)?;
    let name = if name.is_empty() { "document" } else { name };
    let file = InputFile { path: path.to_string_lossy().into_owned(), name: name.to_owned() };
    let run = Run {
        run_id: String::new(),
        batch_id: None,
        pipeline_id: None,
        tool_id: manifest.id.clone(),
        tool_version: manifest.version.to_string(),
        status: verso_api::RunStatus::Running,
        wait_reason: None,
        wait_summary: None,
        input: input.value,
        progress: None,
        result: None,
        error: None,
        artifacts: vec![],
        created_at: String::new(),
        started_at: None,
        finished_at: None,
        allow_engine_switch: false,
        retries: 0,
        estimate: None,
    };
    let timeout = Duration::from_secs(manifest.timeout_seconds.unwrap_or(DOCUMENT_SECONDS).min(DOCUMENT_SECONDS));
    let stop = async {
        tokio::time::sleep(timeout).await;
        fail("timed_out", "reading it took too long")
    };
    let files = BTreeMap::from([("document".to_owned(), InputFiles::One(file))]);
    run_process(app, &run, manifest, files, temp, stop).await?;

    let (output, names) = take_output(&temp.join("output"), taken)?;
    let (mut document, mut size) = (Document { text: String::new(), pictures: vec![] }, 0);
    for name in names {
        let path = output.join(&name);
        allow(&path, 0o600);
        let media = mime_guess::from_path(&name).first_or_octet_stream();
        size += tokio::fs::metadata(&path).await.map_err(internal)?.len();
        if size > MAX_DOCUMENT {
            return Err(fail("tool_failed", format!("its text and pages are larger than {} MiB", MAX_DOCUMENT >> 20)));
        }
        let data = tokio::fs::read(&path).await.map_err(internal)?;
        if media.type_() == mime_guess::mime::IMAGE {
            document.pictures.push((media.essence_str().to_owned(), BASE64.encode(data)));
        } else if media.type_() == mime_guess::mime::TEXT {
            document.text.push_str(&String::from_utf8_lossy(&data));
        }
    }
    if document.text.trim().is_empty() && document.pictures.is_empty() {
        return Err(fail("tool_failed", "there is nothing to read in it"));
    }
    Ok(document)
}

async fn run_process(
    app: &App,
    run: &Run,
    manifest: &Manifest,
    files: BTreeMap<String, InputFiles>,
    temp: &Path,
    stop: impl Future<Output = Finished>,
) -> Result<Option<Value>, Finished> {
    let Executor::Process { command, args, .. } = &manifest.executor else {
        return Err(internal("not a process tool"));
    };
    let package = tools::package_dir(&app.dirs, &manifest.id, &run.tool_version).to_string_lossy().into_owned();
    let output = temp.join("output").to_string_lossy().into_owned();
    let settings = tools::settings(app, manifest).await.map_err(|e| fail("tool_unavailable", e))?;
    let context = Context { input: &run.input, settings: &settings, files: &files, output: &output, package: &package };
    let program = context.expand(command).map_err(internal)?;
    let args = context.args(args).map_err(internal)?;
    let request = json!({
        "run_id": run.run_id,
        "tool_id": run.tool_id,
        "tool_version": run.tool_version,
        "pipeline_id": run.pipeline_id,
        "input": run.input,
        "files": files,
        "output_dir": output,
    });

    let work = temp.join("work");
    std::fs::create_dir(&work).map_err(internal)?;
    let (mut command, mut network) = match app.isolation_for(&manifest.id) {
        Some(isolation) => {
            let mut read: Vec<PathBuf> =
                files.values().flat_map(InputFiles::all).map(|f| f.path.clone().into()).collect();
            read.extend(Some(PathBuf::from(&package)).filter(|p| p.exists()));
            let network = matches!(manifest.executor, Executor::Process { network: true, .. });
            let gpu = !manifest.light && settings.as_object().is_none_or(|stored| manifest.uses_gpu(stored));
            let command = isolation.command(&program, &args, &read, network, gpu, temp, &work);
            command.map_err(|e| fail("tool_unavailable", format!("Cannot start the tool: {e:#}")))?
        }
        None => {
            let mut command = Command::new(&program);
            command.args(args);
            // The tool does not need the server's settings, which include token paths.
            for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("VERSO_")) {
                command.env_remove(key);
            }
            (command, None)
        }
    };
    command.current_dir(&work).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    // A new session also makes a new process group and takes away the terminal the server was started from.
    // SAFETY: `setsid` is allowed between `fork` and `exec`.
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    let child = command.spawn().map_err(|e| fail("tool_unavailable", format!("Cannot start the tool: {e}")))?;
    // The load report marks this process as the run's; the mark goes with it however the run ends. A document read
    // for the chat is no run and has no ID.
    if let Some(pid) = child.id().filter(|_| !run.run_id.is_empty()) {
        app.run_pids.lock().unwrap_or_else(|e| e.into_inner()).insert(pid, run.run_id.clone());
    }
    // The `_` still holds the mark until the end of the run, and Drop takes it away then.
    let _marked = Marked { app, pid: child.id().unwrap_or_default() };
    let mut tool = Process { group: child.id(), child };
    let (mut stop, mut streams) = (pin!(stop), None);
    if let Some(network) = &mut network {
        let error = |e: anyhow::Error| fail("tool_unavailable", format!("Cannot connect the tool's network: {e:#}"));
        tokio::select! {
            connected = network.connect() => connected.map_err(error)?,
            reason = &mut stop => return Err(reason),
        }
    }

    let mut stdin = tool.child.stdin.take().expect("stdin is piped");
    let stdout = tool.child.stdout.take().expect("stdout is piped");
    let stderr = tool.child.stderr.take().expect("stderr is piped");
    let mut io = pin!(async {
        let send = async {
            // A tool may leave stdin unread, then the write breaks off; that is not an error.
            let _ = stdin.write_all(format!("{request}\n").as_bytes()).await;
            drop(stdin);
        };
        tokio::join!(read_events(app, &run.run_id, stdout), read_tail(stderr), send)
    });
    let status = loop {
        tokio::select! {
            status = tool.child.wait() => break status.map_err(internal)?,
            r = &mut io, if streams.is_none() => streams = Some(r),
            reason = &mut stop => {
                // A run counts as stopped only when its process has really exited.
                tool.signal(false);
                // Keep reading the output: otherwise the tool could block on a write and fail to clean up.
                let drain = async {
                    if streams.is_none() {
                        let _ = (&mut io).await;
                    }
                    std::future::pending::<()>().await
                };
                tokio::select! {
                    _ = tokio::time::timeout(STOP_GRACE, tool.gone()) => {}
                    _ = drain => {}
                }
                tool.signal(true);
                tool.child.wait().await.map_err(internal)?;
                return Err(reason);
            }
        }
    };
    // Remaining descendants could keep the output open forever.
    if streams.is_none() {
        streams = tokio::time::timeout(Duration::from_secs(1), &mut io).await.ok();
    }
    tool.signal(true);
    if streams.is_none() {
        streams = tokio::time::timeout(Duration::from_secs(1), &mut io).await.ok();
    }
    let (result, stderr, ()) = streams.ok_or_else(|| fail("tool_failed", "The tool left processes running"))?;
    let (result, stderr) = (result.map_err(internal)?, stderr.map_err(internal)?);
    if status.success() {
        return Ok(result);
    }
    if let Executor::Process { busy_exit_code: Some(busy), .. } = manifest.executor
        && status.code() == Some(busy)
    {
        let said = stderr.trim().lines().last().unwrap_or_default();
        eprintln!("run {}: the tool is busy, retrying in {} s: {said}", run.run_id, app.busy_retry);
        return Err(Finished::Busy(db::now_ms() + app.busy_retry.saturating_mul(1000) as i64));
    }
    // Order matters: nested directories first, then the ones containing them.
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut names: Vec<(String, &str)> =
        files.iter().flat_map(|(field, f)| f.all().iter().map(|f| (f.path.clone(), field.as_str()))).collect();
    names.extend([(output, "output"), (text(&work), "work"), (package, "package"), (text(&app.dirs.root), "data")]);
    let message = public_message(&stderr, &names);
    Err(fail("tool_failed", if message.is_empty() { status.to_string() } else { message }))
}

/// The end of stderr for the client: server paths are replaced with short names.
fn public_message(stderr: &str, names: &[(String, &str)]) -> String {
    let mut text = stderr.to_owned();
    for (path, name) in names {
        text = text.replace(path, name);
    }
    let text = text.trim();
    let mut start = text.len().saturating_sub(STDERR_TAIL);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

/// A tool process, marked in the load report as its run's until the process is reaped.
struct Marked<'a> {
    app: &'a App,
    pid: u32,
}

impl Drop for Marked<'_> {
    fn drop(&mut self) {
        if self.pid != 0 {
            self.app.run_pids.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.pid);
        }
    }
}

/// The tool's process with its descendants. The whole group ends when the server stops.
struct Process {
    child: Child,
    #[cfg_attr(not(unix), allow(dead_code))]
    group: Option<u32>,
}

impl Process {
    #[cfg(unix)]
    fn signal(&mut self, force: bool) {
        use rustix::process::{Pid, Signal, kill_process_group};
        let signal = if force { Signal::KILL } else { Signal::TERM };
        if let Some(group) = self.group.and_then(|id| Pid::from_raw(id as i32)) {
            let _ = kill_process_group(group, signal);
        }
    }

    /// Wait for the whole group to end: descendants may need more time than the main process.
    #[cfg(unix)]
    async fn gone(&mut self) {
        use rustix::process::{Pid, test_kill_process_group};
        let _ = self.child.wait().await;
        let Some(group) = self.group.and_then(|id| Pid::from_raw(id as i32)) else { return };
        while test_kill_process_group(group).is_ok() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[cfg(not(unix))]
    async fn gone(&mut self) {
        let _ = self.child.wait().await;
    }

    #[cfg(not(unix))]
    fn signal(&mut self, _force: bool) {
        let _ = self.child.start_kill();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.signal(true);
    }
}

/// The stdout lines the server understands. Other output of the program is skipped.
#[derive(Deserialize)]
#[serde(tag = "verso", rename_all = "lowercase")]
enum Event {
    Progress {
        value: f64,
        #[serde(default)]
        message: Option<String>,
    },
    Result {
        value: Value,
    },
}

async fn read_events(app: &App, run_id: &str, mut from: impl AsyncRead + Unpin) -> std::io::Result<Option<Value>> {
    let (mut line, mut too_long, mut buf) = (Vec::new(), false, [0; 8192]);
    let (mut result, mut progress) = (None, None::<Progress>);
    // Progress is written at most once a second, but the last message is not lost even if the tool goes silent.
    let mut next_save = Instant::now();
    loop {
        let n = tokio::select! {
            n = from.read(&mut buf) => n?,
            _ = tokio::time::sleep_until(next_save), if progress.is_some() => {
                let (id, latest) = (run_id.to_owned(), progress.take().expect("checked above"));
                if let Err(e) = app.db.call(move |c| db::set_progress(c, &id, &latest)).await {
                    eprintln!("cannot save progress: {e}");
                }
                next_save = Instant::now() + Duration::from_secs(1);
                continue;
            }
        };
        let mut chunks = buf[..n].split_inclusive(|b| *b == b'\n').peekable();
        while chunks.peek().is_some() || (n == 0 && !line.is_empty()) {
            let chunk = chunks.next().unwrap_or_default();
            if line.len() + chunk.len() > MAX_RESULT {
                too_long = true;
                line.clear();
            }
            if !too_long {
                line.extend_from_slice(chunk);
            }
            if n > 0 && !chunk.ends_with(b"\n") {
                continue;
            }
            match serde_json::from_slice(&line) {
                Ok(Event::Result { value }) => result = Some(value),
                Ok(Event::Progress { value, message }) => {
                    let message = message.map(|m| m.chars().filter(|c| !c.is_control()).take(200).collect());
                    progress = Some(Progress { value: value.clamp(0.0, 1.0), message });
                }
                _ => {}
            }
            line.clear();
            too_long = false;
        }
        if n == 0 {
            return Ok(result);
        }
    }
}

/// The end of the stream with a margin: paths are replaced before cutting so that no unrecognizable parts remain.
async fn read_tail(mut from: impl AsyncRead + Unpin) -> std::io::Result<String> {
    let (mut tail, mut buf, mut cut) = (Vec::new(), [0; 4096], false);
    loop {
        let n = from.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        tail.extend_from_slice(&buf[..n]);
        let extra = tail.len().saturating_sub(STDERR_TAIL * 8);
        cut |= extra > 0;
        tail.drain(..extra);
    }
    let text = String::from_utf8_lossy(&tail);
    // The first word after the cut may be half of a path.
    let whole = if cut { text.split_once(char::is_whitespace).map_or("", |(_, rest)| rest) } else { &text };
    Ok(whole.to_owned())
}

/// Send the input as a JSON body, a form or query parameters. A JSON response becomes the result, anything else
/// becomes a file.
async fn call_http(
    app: &App,
    run: &Run,
    (url, encoding): (&str, Encoding),
    filename: &str,
    output: &Path,
) -> Result<Option<Value>, Finished> {
    let gone = |e: reqwest::Error| {
        let code = if e.is_connect() { "tool_unavailable" } else { "tool_failed" };
        let end = if e.is_builder() { fail } else { lost };
        end(code, format!("The tool service failed: {:#}", anyhow::Error::from(e.without_url())))
    };
    // Input fields are scalars: a string goes as is, a number or a boolean as its JSON text.
    let fields = || -> Vec<(&str, String)> {
        let input = run.input.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null());
        input.map(|(k, v)| (k.as_str(), v.as_str().map_or_else(|| v.to_string(), str::to_owned))).collect()
    };
    let request = match encoding {
        Encoding::Json => app.http.post(url).json(&run.input),
        Encoding::Form => app.http.post(url).form(&fields()),
        Encoding::Query => app.http.get(url).query(&fields()),
    };
    let request = request.header("x-verso-run-id", &run.run_id);
    let response = request.send().await.map_err(gone)?;
    let status = response.status();
    let media_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default();
    let is_json = media_type.split(';').next().is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"));
    let in_memory = is_json || !status.is_success();

    let (mut body, mut data, mut size) = (response.bytes_stream(), Vec::new(), 0u64);
    let mut file = match in_memory {
        true => None,
        false => Some(tokio::fs::File::create(output.join(filename)).await.map_err(internal)?),
    };
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(gone)?;
        size += chunk.len() as u64;
        if size > if in_memory { MAX_RESULT as u64 } else { MAX_HTTP_FILE } {
            return Err(fail("tool_failed", format!("HTTP {status}: the response is too large")));
        }
        match &mut file {
            Some(file) => file.write_all(&chunk).await.map_err(internal)?,
            None => data.extend_from_slice(&chunk),
        }
    }
    if let Some(mut file) = file {
        file.flush().await.map_err(internal)?;
        return Ok(None);
    }
    if !status.is_success() {
        let text: String = String::from_utf8_lossy(&data).chars().take(STDERR_TAIL).collect();
        let end = if is_away(status) { lost } else { fail };
        return Err(end("tool_failed", format!("HTTP {status}: {}", text.trim())));
    }
    let value = serde_json::from_slice(&data);
    value.map(Some).map_err(|e| fail("tool_failed", format!("The tool service returned invalid JSON: {e}")))
}

/// Returns when the disk with the data or with a directory tools write to is nearly full: a tool must not fill it
/// for the whole system.
async fn disk_full(app: &App) {
    if app.disk_reserve == 0 {
        return std::future::pending().await;
    }
    let isolation = app.isolation.as_ref();
    let watched: Vec<&Path> = std::iter::once(app.dirs.root.as_path())
        .chain(isolation.into_iter().flat_map(|i| i.writable().iter().map(PathBuf::as_path)))
        .collect();
    loop {
        if watched.iter().any(|path| free_space(path).is_some_and(|free| free < app.disk_reserve)) {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Move the output directory out of the tool's reach and list its regular top-level files by name. Links are left
/// out: they could lead outside.
fn take_output(tool_output: &Path, taken: &Path) -> Result<(PathBuf, Vec<OsString>), Finished> {
    // The tool could have replaced the directory with a link to the server's data, and a descendant that escaped
    // the process group could still swap files in it. Landlock checks the current location, so once the directory
    // is moved out of the run directory, a sandboxed process cannot open anything in it. `rename` moves a link, not
    // its target. A file it opened earlier stays writable, so the tool can still change its own results.
    // Windows refuses to move a directory with open files, and tools are not isolated there anyway.
    let output = if cfg!(unix) {
        let output = taken.join("output");
        // Moving a directory to another parent needs write permission on it.
        allow(tool_output, 0o700);
        let moved = std::fs::rename(tool_output, &output).and_then(|()| std::fs::symlink_metadata(&output));
        if !moved.is_ok_and(|m| m.is_dir()) {
            return Err(fail("tool_failed", "The tool replaced or removed its output directory"));
        }
        output
    } else {
        tool_output.to_path_buf()
    };
    // The tool may have removed permissions from the directory or files. The owner is the same user, so restore them.
    allow(&output, 0o700);
    let mut names = vec![];
    for entry in std::fs::read_dir(&output).map_err(internal)? {
        let entry = entry.map_err(internal)?;
        if entry.file_type().map_err(internal)?.is_file() {
            names.push(entry.file_name());
        }
    }
    if names.len() > MAX_ARTIFACTS {
        return Err(fail("tool_failed", format!("The tool produced more than {MAX_ARTIFACTS} files")));
    }
    names.sort();
    Ok((output, names))
}

/// Take the files of the output directory as artifacts of the run: either all of them or none.
async fn collect(app: &App, run: &Run, tool_output: &Path, taken: &Path) -> Result<Vec<Artifact>, Finished> {
    let (output, names) = take_output(tool_output, taken)?;
    let mut artifacts = vec![];
    for name in names {
        let artifact_id = db::new_id("art");
        let target = app.dirs.artifacts.join(&artifact_id);
        let shown: String = name.to_string_lossy().chars().filter(|c| !c.is_control()).collect();
        match take_file(&output.join(&name), &target).await {
            Ok(size) => artifacts.push(Artifact {
                artifact_id,
                run_id: run.run_id.clone(),
                media_type: mime_guess::from_path(&name).first_or_octet_stream().essence_str().into(),
                name: shown,
                size,
            }),
            Err(e) => {
                for taken in &artifacts {
                    let _ = std::fs::remove_file(app.dirs.artifacts.join(&taken.artifact_id));
                }
                return Err(fail("tool_failed", format!("Cannot read the output file {shown}: {e}")));
            }
        }
    }
    Ok(artifacts)
}

/// Write the file to disk for good and move it. Returns the size.
async fn take_file(from: &Path, to: &Path) -> std::io::Result<u64> {
    allow(from, 0o600);
    // Windows flushes only files opened for writing.
    let file = tokio::fs::OpenOptions::new().read(true).write(cfg!(windows)).open(from).await?;
    file.sync_all().await?;
    let size = file.metadata().await?.len();
    drop(file);
    tokio::fs::rename(from, to).await?;
    Ok(size)
}

#[cfg(test)]
mod tests {
    use verso_api::RunStatus;

    use super::*;

    fn engine(id: &str, kind: &str, state: EngineState, preset: Option<&str>) -> verso_api::Engine {
        verso_api::Engine {
            engine_id: id.into(),
            title: id.into(),
            titles: Default::default(),
            kind: kind.into(),
            state,
            preset: preset.map(Into::into),
            presets: vec![],
            detail: None,
            stop_confirm: None,
            stop_confirms: Default::default(),
            speed: None,
            update: None,
            removable: false,
            address: None,
        }
    }

    fn station(engines: Vec<verso_api::Engine>, busy: Option<String>) -> Station {
        Station {
            controllable: true,
            engines,
            actions: vec![],
            groups: vec![],
            busy,
            gpu_others: vec![],
            updated_at: String::new(),
        }
    }

    #[test]
    fn the_chat_comes_back_after_the_runs_that_stopped_it() {
        let chat = |state: EngineState, preset: Option<&str>| vec![engine("llm", "chat", state, preset)];
        let stopped = || station(chat(EngineState::Stopped, None), None);
        let allowed = ["llm".to_string()];
        assert_eq!(restore_plan(&stopped(), "llm", Some("small"), &allowed), Restore::Start);
        // The chat runs with the preset it owed back: nothing is done.
        let here = station(chat(EngineState::Running, Some("small")), None);
        assert_eq!(restore_plan(&here, "llm", Some("small"), &allowed), Restore::AlreadyThere);
        // No preset owed, and one running without one: still nothing to do.
        let plain = station(chat(EngineState::Running, None), None);
        assert_eq!(restore_plan(&plain, "llm", None, &allowed), Restore::AlreadyThere);
        // The engine of the run itself runs: it is on the list, so it is no other work.
        let own = vec![
            engine("img", "images", EngineState::Running, None),
            engine("llm", "chat", EngineState::Stopped, None),
        ];
        let own = station(own, None);
        assert_eq!(restore_plan(&own, "llm", None, &["llm".into(), "img".into()]), Restore::Start);
        // Work the owner started meanwhile is never stopped, be it running or starting.
        for state in [EngineState::Running, EngineState::Starting, EngineState::Unknown] {
            let other = vec![engine("img", "images", state, None), engine("llm", "chat", EngineState::Stopped, None)];
            assert!(matches!(restore_plan(&station(other, None), "llm", None, &allowed), Restore::Skip(_)));
        }
        // The chat is coming up already: it is not started a second time, whatever preset is owed.
        assert_eq!(
            restore_plan(&station(chat(EngineState::Starting, Some("big")), None), "llm", Some("small"), &allowed),
            Restore::AlreadyThere
        );
        // A busy station is not touched, and an engine the station no longer knows is not started.
        let busy = station(chat(EngineState::Stopped, None), Some("the queue holds the GPU".into()));
        assert!(matches!(restore_plan(&busy, "llm", None, &allowed), Restore::Skip(_)));
        let unknown = station(vec![engine("img", "images", EngineState::Stopped, None)], None);
        assert!(matches!(restore_plan(&unknown, "llm", None, &allowed), Restore::Skip(_)));
    }

    /// The chat runs, two engines are stopped, and a start without consent is refused. A reading says that it began and
    /// then waits for `gate`.
    struct SlowDriver {
        asked: Arc<tokio::sync::Notify>,
        gate: Arc<tokio::sync::Semaphore>,
    }

    impl station::Driver for SlowDriver {
        fn run(&self, args: Vec<String>) -> station::Pending {
            let (asked, gate) = (self.asked.clone(), self.gate.clone());
            Box::pin(async move {
                if args[0] != "status" {
                    return Ok(station::Reply { code: 3, stdout: vec![], stderr: "the chat is running".into() });
                }
                asked.notify_one();
                let _open = gate.acquire().await;
                let engines = [("llm", "running"), ("img", "stopped"), ("voice", "stopped")]
                    .map(|(id, state)| json!({ "engine_id": id, "title": id, "kind": id, "state": state }));
                let stdout = json!({ "engines": engines, "actions": [], "busy": null }).to_string().into_bytes();
                Ok(station::Reply { code: 0, stdout, stderr: String::new() })
            })
        }
    }

    /// A server with this driver that asks it all the time, and tools that run a shell command: ID, what the manifest
    /// adds, the command.
    async fn app(dir: &Path, driver: impl station::Driver + 'static, tools: &[(&str, Value, &str)]) -> Arc<App> {
        let engines = crate::Engines { station: Some(Arc::new(driver)), ..Default::default() };
        let mut app = App::open(dir, "t".into(), "a".into(), None, None, 0, engines).await.unwrap();
        Arc::get_mut(&mut app).unwrap().station_poll = Duration::from_millis(20);
        for (id, extra, command) in tools {
            // \173 and \175 are braces, which an argument of a manifest keeps for its placeholders.
            let command = format!(r#"{command}; printf '\173"verso": "result", "value": 1\175\n'"#);
            let mut manifest = json!({ "schema_version": 1, "id": id, "version": "1.0.0", "title": "T", "summary": "s",
                "input": [], "executor": { "type": "process", "command": "sh", "args": ["-c", command] } });
            manifest.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            Manifest::parse(&manifest.to_string()).unwrap();
            let id = id.to_string();
            app.db.call(move |c| db::insert_tool(c, &id, "1.0.0", "d", &manifest.to_string(), None)).await.unwrap();
        }
        app
    }

    async fn queue(app: &App, tool: &str, switch: bool) -> String {
        let task = db::NewTask { tool_id: tool.into(), input: "{}".into(), uploads: vec![], switch };
        let keyed = db::Keyed { key: None, request: String::new(), viewer: db::Viewer::everything() };
        let created = app.db.call(db::then_notify(&app.wake, move |c| db::create_run(c, task, "1.0.0", &keyed)));
        let Ok(db::Created::New(run)) = created.await.unwrap() else { panic!("not created") };
        run.run_id
    }

    async fn until(app: &App, id: &str, seen: impl Fn(&Run) -> bool) -> Run {
        let wait = async {
            loop {
                let id = id.to_owned();
                let run = app.db.call(move |c| db::get_run(c, &id)).await.unwrap().unwrap();
                if seen(&run) {
                    return run;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), wait).await.expect("the run did not get there")
    }

    #[tokio::test]
    async fn a_run_that_comes_while_the_station_is_read_waits_for_its_engine() {
        let dir = tempfile::tempdir().unwrap();
        let (asked, gate) = (Arc::<tokio::sync::Notify>::default(), Arc::new(tokio::sync::Semaphore::new(0)));
        let driver = SlowDriver { asked: asked.clone(), gate: gate.clone() };
        let tools = [("t/img", json!({ "engine": "img" }), "true"), ("t/voice", json!({ "engine": "voice" }), "true")];
        let app = app(dir.path(), driver, &tools).await;
        queue(&app, "t/img", false).await;
        let executor = tokio::spawn(run_loop(app.clone()));
        asked.notified().await;
        let late = queue(&app, "t/voice", false).await;
        gate.add_permits(1);
        let run = until(&app, &late, |r| r.status != RunStatus::Queued || r.wait_reason.is_some()).await;
        assert_eq!(run.status, RunStatus::Queued, "it started without its engine: {:?}", run.error);
        executor.abort();
    }

    #[tokio::test]
    async fn a_slow_station_and_work_on_the_gpu_hold_up_only_the_gpu() {
        let dir = tempfile::tempdir().unwrap();
        let (asked, gate) = (Arc::<tokio::sync::Notify>::default(), Arc::new(tokio::sync::Semaphore::new(0)));
        let driver = SlowDriver { asked: asked.clone(), gate: gate.clone() };
        let tools = [
            ("t/long", json!({}), "sleep 60"),
            ("t/own", json!({}), "true"),
            ("t/img", json!({ "engine": "img" }), "true"),
            ("t/cpu", json!({ "gpu": false }), "true"),
            ("t/light", json!({ "light": true, "timeout_seconds": 60 }), "true"),
        ];
        let app = app(dir.path(), driver, &tools).await;
        let long = queue(&app, "t/long", false).await;
        let executor = tokio::spawn(run_loop(app.clone()));
        until(&app, &long, |r| r.status == RunStatus::Running).await;
        // The driver never answers this reading.
        queue(&app, "t/img", false).await;
        asked.notified().await;
        // It says nothing of the GPU, so it may use it and waits for its turn.
        let own = queue(&app, "t/own", false).await;
        for tool in ["t/cpu", "t/light"] {
            let id = queue(&app, tool, false).await;
            let run = until(&app, &id, |r| r.finished_at.is_some()).await;
            assert_eq!(run.status, RunStatus::Succeeded, "{tool}: {:?}", run.error);
        }
        until(&app, &own, |r| r.status == RunStatus::Queued).await;
        executor.abort();
    }

    /// One engine at a time, the images first; a start without consent is refused. It keeps the starts.
    struct Switching {
        running: std::sync::Mutex<String>,
        starts: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl station::Driver for Switching {
        fn run(&self, args: Vec<String>) -> station::Pending {
            let mut running = self.running.lock().unwrap();
            let mut reply = station::Reply { code: 0, stdout: vec![], stderr: String::new() };
            if args[0] == "status" {
                let engines = ["img", "voice"].map(|id| {
                    let up = *running == id;
                    json!({ "engine_id": id, "title": id, "kind": id, "state": if up { "running" } else { "stopped" },
                        "preset": up.then_some("small") })
                });
                reply.stdout = json!({ "engines": engines, "actions": [], "busy": null }).to_string().into_bytes();
            } else {
                self.starts.lock().unwrap().push(args.join(" "));
                if args.iter().any(|a| a == "--yes") {
                    running.clone_from(&args[1]);
                } else {
                    reply.code = 3;
                }
            }
            Box::pin(async move { Ok(reply) })
        }
    }

    #[tokio::test]
    async fn a_long_flow_of_one_engine_gives_way_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let starts = Arc::<std::sync::Mutex<Vec<String>>>::default();
        let driver = Switching { running: std::sync::Mutex::new("img".into()), starts: starts.clone() };
        let tools =
            [("t/img", json!({ "engine": "img" }), "sleep 0.1"), ("t/voice", json!({ "engine": "voice" }), "true")];
        let mut app = app(dir.path(), driver, &tools).await;
        Arc::get_mut(&mut app).unwrap().engine_turn = Duration::from_millis(500);
        let mut flow = vec![];
        for _ in 0..12 {
            flow.push(queue(&app, "t/img", false).await);
        }
        let voice = queue(&app, "t/voice", true).await;
        let executor = tokio::spawn(run_loop(app.clone()));
        let done = until(&app, &voice, |r| r.finished_at.is_some()).await;
        assert_eq!(done.status, RunStatus::Succeeded, "{:?}", done.error);
        let last = until(&app, flow.last().unwrap(), |r| r.finished_at.is_some()).await;
        assert_eq!(last.status, RunStatus::Succeeded, "{:?}", last.error);
        assert!(done.finished_at < last.started_at, "the flow did not give way");
        // The images come back with their preset, though none of their runs may switch engines.
        assert_eq!(*starts.lock().unwrap(), ["start voice --yes", "start img --preset small --yes"]);
        executor.abort();
    }

    #[tokio::test]
    async fn a_panic_ends_the_run_as_a_failure() {
        let ended = unwound(async { panic!("a panic of the test") }).await;
        assert!(matches!(ended, Finished::Failed(e) if e.code == "internal_error"));
    }

    #[tokio::test]
    async fn error_text_has_no_server_paths() {
        let names = [("/d/tmp/run-1/work".to_string(), "work"), ("/d".to_string(), "data")];
        let noise = "/d/tmp/run-1/work/log \n".repeat(2000);
        let output = format!("{noise}cannot open /d/tmp/run-1/work/cache.db, see /d/verso.db");
        let stderr = read_tail(output.as_bytes()).await.unwrap();
        let message = public_message(&stderr, &names);
        assert!(message.ends_with("cannot open work/cache.db, see data/verso.db"), "{message}");
        assert!(message.len() <= STDERR_TAIL && !message.contains("/d/") && !message.contains("run-1"));
        assert_eq!(read_tail(&b"short"[..]).await.unwrap(), "short");
    }
}
