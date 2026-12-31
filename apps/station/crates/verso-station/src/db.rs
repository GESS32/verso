//! State in SQLite. The connection lives on one dedicated thread; HTTP and the executor send it closures
//! through a bounded queue, so the blocking database holds no Tokio threads and writes go strictly one by one.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Result, Row, ToSql, params};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use verso_api::permissions::{Grants, Permission, Role};
use verso_api::{
    Activity, Artifact, Batch, BatchItem, BatchProgress, BatchStatus, ChatRequestLog, Device, EngineSwitch,
    InstalledTool, PerfSample, Pipeline, PipelineNode, PipelineStatus, Progress, RequestOutcome, Run, RunCounts,
    RunError, RunStatus, SwitchOutcome, Upload,
};

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// How long an idempotency key is remembered (the contract promises at least 24 hours).
const IDEMPOTENCY_TTL_MS: i64 = 48 * 3600 * 1000;

pub const MAX_BATCH_ITEMS: u64 = 1000;

/// Increment on every SCHEMA change. There is no data migration before the first release.
const SCHEMA_VERSION: i64 = 24;
/// Changes since this version only add tables and columns, so SCHEMA and `add_columns` upgrade such a database.
const ADDITIVE_SINCE: i64 = 5;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS uploads (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, size INTEGER NOT NULL, expires_at INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS runs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
    tool_id TEXT NOT NULL, tool_version TEXT NOT NULL, input TEXT NOT NULL, status TEXT NOT NULL,
    progress TEXT, result TEXT, error_code TEXT, error_message TEXT,
    created_at INTEGER NOT NULL, started_at INTEGER, finished_at INTEGER,
    -- How much its input files took together, null without files: the uploads themselves are soon gone.
    input_bytes INTEGER,
    -- Whether it was started as one that works on the GPU: a setting of the tool may say so. Null before schema 20.
    gpu INTEGER
) STRICT;
CREATE INDEX IF NOT EXISTS runs_status ON runs (status, seq);
CREATE INDEX IF NOT EXISTS runs_tool ON runs (tool_id, seq);
CREATE TABLE IF NOT EXISTS run_uploads (
    run_id TEXT NOT NULL REFERENCES runs (id), upload_id TEXT NOT NULL, PRIMARY KEY (run_id, upload_id)
) STRICT;
CREATE INDEX IF NOT EXISTS run_uploads_upload ON run_uploads (upload_id);
CREATE TABLE IF NOT EXISTS artifacts (
    id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs (id),
    name TEXT NOT NULL, size INTEGER NOT NULL, media_type TEXT NOT NULL,
    -- Out of the administrator's gallery only: the run and the download keep the file.
    hidden INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX IF NOT EXISTS artifacts_run ON artifacts (run_id);
-- Runs whose first file was removed: `{{step.file}}` of a pipeline that goes on must not take the next one for it.
CREATE TABLE IF NOT EXISTS lost_files (run_id TEXT PRIMARY KEY) STRICT;
CREATE TABLE IF NOT EXISTS batches (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
    created_at INTEGER NOT NULL, started_at INTEGER, cancelled_at INTEGER
) STRICT;
CREATE TABLE IF NOT EXISTS batch_items (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, batch_id TEXT NOT NULL REFERENCES batches (id),
    tool_id TEXT NOT NULL, input TEXT NOT NULL, run_id TEXT UNIQUE REFERENCES runs (id)
) STRICT;
CREATE INDEX IF NOT EXISTS batch_items_batch ON batch_items (batch_id, seq);
CREATE TABLE IF NOT EXISTS item_uploads (
    item_id TEXT NOT NULL REFERENCES batch_items (id), upload_id TEXT NOT NULL, PRIMARY KEY (item_id, upload_id)
) STRICT;
CREATE INDEX IF NOT EXISTS item_uploads_upload ON item_uploads (upload_id);
CREATE TABLE IF NOT EXISTS tool_keys (namespace TEXT PRIMARY KEY, public_key TEXT NOT NULL, pinned_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS tool_versions (
    tool_id TEXT NOT NULL, version TEXT NOT NULL, digest TEXT NOT NULL, manifest TEXT NOT NULL,
    installed_at INTEGER NOT NULL, PRIMARY KEY (tool_id, version)
) STRICT;
CREATE TABLE IF NOT EXISTS active_tools (
    tool_id TEXT PRIMARY KEY, version TEXT NOT NULL,
    FOREIGN KEY (tool_id, version) REFERENCES tool_versions (tool_id, version)
) STRICT;
CREATE TABLE IF NOT EXISTS devices (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL, admin INTEGER NOT NULL,
    token_hash TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL, last_used_at INTEGER,
    -- The device that added this one; null for a token of the server and for devices older than the column.
    added_by TEXT REFERENCES devices (id) ON DELETE SET NULL
) STRICT;
-- A device without a row has the role of its `admin` column: devices added before permissions.
CREATE TABLE IF NOT EXISTS device_permissions (
    device_id TEXT PRIMARY KEY REFERENCES devices (id) ON DELETE CASCADE, permissions TEXT NOT NULL
) STRICT;
-- Pairing codes do not survive a restart (their hash key lives in memory), so the old table is simply dropped.
DROP TABLE IF EXISTS pairings;
CREATE TABLE IF NOT EXISTS pairing_codes (
    code_hash TEXT PRIMARY KEY, name TEXT NOT NULL, permissions TEXT NOT NULL, expires_at INTEGER NOT NULL,
    -- The device that made the code, null for a token of the server: a code does not outlive its rights.
    creator TEXT REFERENCES devices (id) ON DELETE CASCADE
) STRICT;
-- The device that created a run, batch or upload. Without a row only callers with runs.all see it.
CREATE TABLE IF NOT EXISTS owners (id TEXT PRIMARY KEY, device_id TEXT NOT NULL) STRICT;
CREATE INDEX IF NOT EXISTS owners_device ON owners (device_id);
CREATE TABLE IF NOT EXISTS idempotency (
    scope TEXT NOT NULL, key TEXT NOT NULL, request TEXT NOT NULL, resource_id TEXT NOT NULL,
    created_at INTEGER NOT NULL, PRIMARY KEY (scope, key)
) STRICT;
-- Runs taken out of the lists, remembered so that nothing else can bring them back.
CREATE TABLE IF NOT EXISTS removed_runs (run_id TEXT PRIMARY KEY) STRICT;
-- The single row holding the history policy, checked so that it stays the only one.
CREATE TABLE IF NOT EXISTS history_policy (
    id INTEGER PRIMARY KEY CHECK (id = 1), policy TEXT NOT NULL
) STRICT;
-- The single row holding the engine update policy (`updates.rs`).
CREATE TABLE IF NOT EXISTS update_policy (
    id INTEGER PRIMARY KEY CHECK (id = 1), policy TEXT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS idempotency_resource ON idempotency (resource_id);
-- A pipeline keeps its definition (`CreatePipeline`); `succeeded` is set when it finishes.
CREATE TABLE IF NOT EXISTS pipelines (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, name TEXT NOT NULL, definition TEXT NOT NULL,
    created_at INTEGER NOT NULL, finished_at INTEGER, succeeded INTEGER, cancelled_at INTEGER
) STRICT;
CREATE TABLE IF NOT EXISTS pipeline_uploads (
    pipeline_id TEXT NOT NULL REFERENCES pipelines (id), upload_id TEXT NOT NULL, PRIMARY KEY (pipeline_id, upload_id)
) STRICT;
CREATE INDEX IF NOT EXISTS pipeline_uploads_upload ON pipeline_uploads (upload_id);
-- A started step: its run, or the error that kept it from starting or refused the steps its plan added.
CREATE TABLE IF NOT EXISTS pipeline_nodes (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, pipeline_id TEXT NOT NULL REFERENCES pipelines (id),
    step_id TEXT NOT NULL, branch TEXT NOT NULL, tool_id TEXT NOT NULL, run_id TEXT UNIQUE REFERENCES runs (id),
    error TEXT, UNIQUE (pipeline_id, step_id, branch)
) STRICT;
-- The chat engine a pipeline gives back when it is over (`return_chat`): every run of it owes that chat.
CREATE TABLE IF NOT EXISTS pipeline_chat (
    pipeline_id TEXT PRIMARY KEY REFERENCES pipelines (id), engine TEXT NOT NULL, preset TEXT
) STRICT;
-- Runs that may stop other work on the station to start their engine (`allow_engine_switch`).
CREATE TABLE IF NOT EXISTS engine_switch (run_id TEXT PRIMARY KEY REFERENCES runs (id)) STRICT;
-- Steps of pipelines that were put back in the queue after a passing failure (`retry_step`), and how many times.
CREATE TABLE IF NOT EXISTS retries (run_id TEXT PRIMARY KEY REFERENCES runs (id), count INTEGER NOT NULL) STRICT;
-- The chat engine to start again after a run that stopped it, with the preset it runs now; the executor clears it.
CREATE TABLE IF NOT EXISTS then_start (
    run_id TEXT PRIMARY KEY REFERENCES runs (id), engine TEXT NOT NULL, preset TEXT,
    done INTEGER NOT NULL DEFAULT 0
) STRICT;
-- Runs a model started: the chat engine that is stopped to run them comes back after them. Who allows the switch, and
-- when, does not matter: the executor writes what it stops into `then_start`.
CREATE TABLE IF NOT EXISTS chat_back (run_id TEXT PRIMARY KEY REFERENCES runs (id)) STRICT;
-- The journal of chat requests (`/v1`): metadata only, never the question or the answer.
CREATE TABLE IF NOT EXISTS requests (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
    device_id TEXT, model TEXT, stream INTEGER, images INTEGER NOT NULL,
    prompt_tokens INTEGER, completion_tokens INTEGER,
    duration_ms INTEGER NOT NULL, outcome TEXT NOT NULL, detail TEXT, created_at INTEGER NOT NULL,
    client TEXT, read_tokens INTEGER, read_ms REAL, generated_tokens INTEGER, generated_ms REAL
) STRICT;
CREATE INDEX IF NOT EXISTS requests_at ON requests (created_at, seq);
-- The performance journal: a reading of the machine load every `--perf-every` seconds.
CREATE TABLE IF NOT EXISTS perf (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL,
    cpu INTEGER, ram INTEGER, ram_total INTEGER, swap INTEGER, swap_total INTEGER,
    vram INTEGER, vram_total INTEGER, gpu_busy INTEGER,
    cpu_temp REAL, gpu_temp REAL, gpu_hot REAL, cpu_w REAL, gpu_w REAL, watts REAL
) STRICT;
CREATE INDEX IF NOT EXISTS perf_at ON perf (at);
-- The journal of station changes: a start, a stop or an action, with its time and outcome.
CREATE TABLE IF NOT EXISTS switches (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
    at INTEGER NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL, preset TEXT,
    actor TEXT NOT NULL, duration_ms INTEGER NOT NULL, outcome TEXT NOT NULL, detail TEXT
) STRICT;
CREATE INDEX IF NOT EXISTS switches_at ON switches (at);
-- Values the administrator set for a tool's settings, in JSON; they outlive versions.
CREATE TABLE IF NOT EXISTS tool_settings (
    tool_id TEXT NOT NULL, name TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY (tool_id, name)
) STRICT;
-- Whether the owner of the station leaves a tool visible to models, over `llm.default` of the manifest; it outlives versions.
CREATE TABLE IF NOT EXISTS tool_llm (tool_id TEXT PRIMARY KEY, visible INTEGER NOT NULL) STRICT;
-- Tool versions whose runs wait for an engine; the executor refills it, so it is not kept in the file.
CREATE TEMP TABLE IF NOT EXISTS waits (
    tool_id TEXT NOT NULL, tool_version TEXT NOT NULL, reason TEXT NOT NULL, PRIMARY KEY (tool_id, tool_version)
) STRICT;
-- Queued runs that wait for another try, with its time and why (`wait_reason`); after a restart they are tried at once.
CREATE TEMP TABLE IF NOT EXISTS deferred (
    run_id TEXT PRIMARY KEY, retry_at INTEGER NOT NULL, reason TEXT NOT NULL
) STRICT;
-- A row here means the administrator has this private network on while the station runs (`networks.rs`); no row, nothing
-- is opened, the driver is never asked about networks and no TLS key is created.
CREATE TABLE IF NOT EXISTS networks_on (network_id TEXT PRIMARY KEY) STRICT;
";

#[derive(Clone)]
pub struct Db {
    tx: mpsc::Sender<Job>,
    /// Signals after a job that wrote something.
    written: watch::Sender<()>,
}

/// Columns added to tables that older databases already have, which `CREATE TABLE IF NOT EXISTS` leaves as they are.
fn add_columns(c: &Connection) -> Result<()> {
    for (table, column, kind) in [
        ("artifacts", "hidden", "INTEGER NOT NULL DEFAULT 0"), // schema 14
        ("requests", "client", "TEXT"),                        // schema 15
        ("requests", "read_tokens", "INTEGER"),                // schema 16, with the three below
        ("requests", "read_ms", "REAL"),
        ("requests", "generated_tokens", "INTEGER"),
        ("requests", "generated_ms", "REAL"),
        ("runs", "input_bytes", "INTEGER"), // schema 19
        ("runs", "gpu", "INTEGER"),         // schema 20
        ("pairing_codes", "creator", "TEXT REFERENCES devices (id) ON DELETE CASCADE"), // schema 22
        ("devices", "added_by", "TEXT REFERENCES devices (id) ON DELETE SET NULL"), // schema 24
    ] {
        let mut known = c.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?;
        if !known.exists([table, column])? {
            c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
        }
    }
    Ok(())
}

impl Db {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let empty: bool = conn.query_row("SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema)", [], |r| r.get(0))?;
        if !empty && !(ADDITIVE_SINCE..=SCHEMA_VERSION).contains(&version) {
            anyhow::bail!("{} was created by another version of verso-station", path.display());
        }
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA)?;
        add_columns(&tx)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        let (tx, mut rx) = mpsc::channel::<Job>(64);
        let written = watch::Sender::new(());
        let signal = written.clone();
        std::thread::Builder::new()
            .name("verso-db".into())
            .spawn(move || {
                while let Some(job) = rx.blocking_recv() {
                    let before = conn.total_changes();
                    job(&mut conn);
                    if conn.total_changes() != before {
                        signal.send_replace(());
                    }
                }
            })
            .expect("cannot start database thread");
        Ok(Self { tx, written })
    }

    /// Changes from now on. Any row counts, so a listener reads again what it cares for.
    pub fn changes(&self) -> watch::Receiver<()> {
        self.written.subscribe()
    }

    pub async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        let job: Job = Box::new(move |conn| {
            let _ = tx.send(f(conn));
        });
        self.tx.send(job).await.expect("database thread stopped");
        rx.await.expect("database thread stopped")
    }

    /// Record a journal row without waiting for the answer: the end of a streamed request writes it from a future,
    /// where a busy database must not hold the connection. Dropped only if the queue is full.
    pub fn log(&self, row: NewRequest) {
        let job: Job = Box::new(move |c| {
            let _ = log_request(c, &row);
        });
        let _ = self.tx.try_send(job);
    }
}

/// Signal once a change is written. The database thread does it rather than the request handler: the handler
/// disappears with the client's connection, while the write has already been accepted.
pub fn then_notify<T>(
    notify: &Arc<Notify>,
    f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
) -> impl FnOnce(&mut Connection) -> Result<T> + Send + 'static {
    let notify = notify.clone();
    move |c| {
        let result = f(c);
        notify.notify_one();
        result
    }
}

/// Like `then_notify`, but wakes everyone waiting now: several runs may be waiting for their cancellation.
pub fn then_notify_all<T>(
    notify: &Arc<Notify>,
    f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
) -> impl FnOnce(&mut Connection) -> Result<T> + Send + 'static {
    let notify = notify.clone();
    move |c| {
        let result = f(c);
        notify.notify_waiters();
        result
    }
}

pub fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

pub fn rfc3339(ms: i64) -> String {
    Timestamp::from_millisecond(ms).unwrap_or_default().to_string()
}

/// A window of the journal lists, in milliseconds since the epoch: `since` is included, `until` is not.
#[derive(Default, Clone, Copy)]
pub struct TimeWindow {
    pub since: Option<i64>,
    pub until: Option<i64>,
}

/// Add `column >= since AND column < until` to `query`, numbered from `slot`; returns the next free slot.
fn window_in(query: &mut String, column: &str, window: TimeWindow, bounds: &mut Vec<i64>, first: i64) -> i64 {
    let mut slot = first;
    for (value, mark) in [(window.since, ">="), (window.until, "<")] {
        if let Some(value) = value {
            query.push_str(&format!(" AND {column} {mark} ?{slot}"));
            bounds.push(value);
            slot += 1;
        }
    }
    slot
}

pub fn insert_upload(c: &Connection, u: &Upload, expires_at: i64, owner: Option<&str>) -> Result<()> {
    c.execute(
        "INSERT INTO uploads (id, name, size, expires_at) VALUES (?1, ?2, ?3, ?4)",
        params![u.upload_id, u.name, u.size as i64, expires_at],
    )?;
    set_owner(c, &u.upload_id, owner)
}

/// `insert_upload` for a file that has just been stored: the upload with its owner, or neither.
pub fn register_upload(c: &mut Connection, u: &Upload, expires_at: i64, owner: Option<&str>) -> Result<()> {
    let tx = c.transaction()?;
    insert_upload(&tx, u, expires_at, owner)?;
    tx.commit()
}

/// Take an upload away, its row of owners with it: a file of a call that ended before its run is made has no row.
pub fn delete_upload(c: &Connection, id: &str) -> Result<()> {
    c.execute("DELETE FROM uploads WHERE id = ?1", [id])?;
    c.execute("DELETE FROM owners WHERE id = ?1", [id])?;
    Ok(())
}

/// Whose runs, batches and uploads a caller sees: its own, or with `runs.all` everyone's.
#[derive(Clone, Debug)]
pub struct Viewer {
    pub owner: Option<String>,
    pub all: bool,
}

impl Viewer {
    pub fn everything() -> Self {
        Self { owner: None, all: true }
    }

    /// What work started on behalf of `owner` later on may see, by the permissions the device has now; without an
    /// owner it was started with a token of the server's own files.
    pub fn of(c: &Connection, owner: Option<&str>) -> Result<Self> {
        let Some(owner) = owner else { return Ok(Self::everything()) };
        let device = get_device(c, owner)?;
        let grants = device.and_then(|d| Grants::parse(&d.permissions).ok()).unwrap_or_default();
        Ok(Self { owner: Some(owner.into()), all: grants.has(&Permission::RunsAll) })
    }

    pub fn sees(&self, c: &Connection, id: &str) -> Result<bool> {
        if self.all {
            return Ok(true);
        }
        c.prepare_cached("SELECT EXISTS (SELECT 1 FROM owners WHERE id = ?1 AND device_id = ?2)")?
            .query_row(params![id, self.owner], |r| r.get(0))
    }

    /// What `read` answers about a run, batch or pipeline of this viewer; one of others does not exist for it.
    pub fn own<T>(
        &self,
        c: &mut Connection,
        id: &str,
        read: impl FnOnce(&mut Connection, &str) -> Result<Option<T>>,
    ) -> Result<Option<T>> {
        if self.sees(c, id)? { read(c, id) } else { Ok(None) }
    }

    /// An idempotency key belongs to its device: another device's key must not return that device's run.
    fn scope(&self, operation: &str) -> String {
        match &self.owner {
            Some(owner) => format!("{operation}@{owner}"),
            None => operation.into(),
        }
    }
}

/// A filter on `{table}.id` with the viewer in parameters `?3` (all) and `?4` (owner).
fn visible(table: &str) -> String {
    format!("(?3 OR {table}.id IN (SELECT id FROM owners WHERE device_id = ?4))")
}

fn set_owner(c: &Connection, id: &str, owner: Option<&str>) -> Result<()> {
    if let Some(owner) = owner {
        c.execute("INSERT INTO owners (id, device_id) VALUES (?1, ?2)", [id, owner])?;
    }
    Ok(())
}

fn owner_of(c: &Connection, id: &str) -> Result<Option<String>> {
    c.query_row("SELECT device_id FROM owners WHERE id = ?1", [id], |r| r.get(0)).optional()
}

pub fn upload_name(c: &Connection, id: &str) -> Result<Option<String>> {
    c.query_row("SELECT name FROM uploads WHERE id = ?1", [id], |r| r.get(0)).optional()
}

/// A validated task: the input is normalized and the tool exists.
pub struct NewTask {
    pub tool_id: String,
    pub input: String,
    pub uploads: Vec<String>,
    /// `allow_engine_switch`.
    pub switch: bool,
}

/// A request with an idempotency key. The client's input is compared before defaults are filled in:
/// a new tool version does not turn a retry into a conflict.
pub struct Keyed {
    pub key: Option<String>,
    pub request: String,
    /// The caller: it owns what the request creates and may use only uploads it sees.
    pub viewer: Viewer,
}

/// A refusal by the rules of the contract, not a database failure.
#[derive(Debug, PartialEq)]
pub enum Refusal {
    KeyConflict,
    UploadMissing(String),
    BatchNotFound,
    BatchStarted,
    BatchCancelled,
    BatchEmpty,
    BatchFull,
    ToolUnavailable(String),
    /// Why the pipeline cannot go on from where it stopped.
    PipelineNotStopped(&'static str),
}

/// The resource was created now or earlier by a request with the same key.
#[derive(Debug)]
pub enum Created<T> {
    New(T),
    Existing(T),
}

type Outcome<T> = Result<std::result::Result<T, Refusal>>;

/// For functions returning `Outcome`: a refusal ends the function and rolls the transaction back.
macro_rules! accept {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(refusal) => return Ok(Err(refusal)),
        }
    };
}

/// Two requests are the same whatever the order of their fields.
fn same_request(one: &str, other: &str) -> bool {
    let value = |text: &str| serde_json::from_str::<serde_json::Value>(text).ok();
    one == other || value(one).is_some_and(|v| Some(v) == value(other))
}

/// ID of the resource already created with this key. A key's scope is the operation and its target resource.
fn known_key(c: &Connection, scope: &str, key: Option<&str>, request: &str) -> Outcome<Option<String>> {
    let Some(key) = key else { return Ok(Ok(None)) };
    let known: Option<(String, String)> = c
        .query_row("SELECT request, resource_id FROM idempotency WHERE scope = ?1 AND key = ?2", [scope, key], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    Ok(match known {
        None => Ok(None),
        Some((old, id)) if same_request(&old, request) => Ok(Some(id)),
        Some(_) => Err(Refusal::KeyConflict),
    })
}

fn save_key(c: &Connection, scope: &str, key: Option<&str>, request: &str, id: &str) -> Result<()> {
    if let Some(key) = key {
        c.execute(
            "INSERT INTO idempotency (scope, key, request, resource_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![scope, key, request, id, now_ms()],
        )?;
    }
    Ok(())
}

/// An upload is valid while its record exists: only `expire` removes expired ones.
/// Another device's upload is not found either, unless the caller sees everything.
fn check_uploads(c: &Connection, uploads: &[String], viewer: &Viewer) -> Outcome<()> {
    for id in uploads {
        let exists: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM uploads WHERE id = ?1)", [id], |r| r.get(0))?;
        if !exists || !viewer.sees(c, id)? {
            return Ok(Err(Refusal::UploadMissing(id.clone())));
        }
    }
    Ok(Ok(()))
}

fn insert_run(c: &Connection, task: &NewTask, tool_version: &str, owner: Option<&str>) -> Result<String> {
    let id = new_id("run");
    c.execute(
        "INSERT INTO runs (id, tool_id, tool_version, input, status, created_at) VALUES (?1, ?2, ?3, ?4, 'queued', ?5)",
        params![id, task.tool_id, tool_version, task.input, now_ms()],
    )?;
    for upload in &task.uploads {
        c.execute("INSERT OR IGNORE INTO run_uploads (run_id, upload_id) VALUES (?1, ?2)", [&id, upload])?;
    }
    if !task.uploads.is_empty() {
        c.execute(
            "UPDATE runs SET input_bytes = (SELECT SUM(size) FROM uploads WHERE id IN \
             (SELECT upload_id FROM run_uploads WHERE run_id = ?1)) WHERE id = ?1",
            [&id],
        )?;
    }
    if task.switch {
        c.execute("INSERT INTO engine_switch (run_id) VALUES (?1)", [&id])?;
    }
    set_owner(c, &id, owner)?;
    Ok(id)
}

/// The run already created by this request. Also checked before the tool is: a retry succeeds even if
/// the tool has become unavailable since.
pub fn known_run(c: &Connection, keyed: &Keyed) -> Outcome<Option<Run>> {
    Ok(match known_key(c, &keyed.viewer.scope("runs"), keyed.key.as_deref(), &keyed.request)? {
        Ok(Some(id)) => Ok(Some(existing(get_run(c, &id)?)?)),
        Ok(None) => Ok(None),
        Err(refusal) => Err(refusal),
    })
}

/// The same for a batch item; a retry succeeds even after the batch has started.
pub fn known_item(c: &Connection, batch_id: &str, keyed: &Keyed) -> Outcome<Option<BatchItem>> {
    Ok(match known_key(c, &item_scope(batch_id), keyed.key.as_deref(), &keyed.request)? {
        Ok(Some(id)) => Ok(Some(existing(load_items(c, batch_id)?.into_iter().find(|i| i.item_id == id))?)),
        Ok(None) => Ok(None),
        Err(refusal) => Err(refusal),
    })
}

fn item_scope(batch_id: &str) -> String {
    format!("batches/{batch_id}/items")
}

/// The idempotency key, input checks and the run are one transaction.
pub fn create_run(c: &mut Connection, task: NewTask, tool_version: &str, keyed: &Keyed) -> Outcome<Created<Run>> {
    let tx = c.transaction()?;
    if let Some(run) = accept!(known_run(&tx, keyed)?) {
        return Ok(Ok(Created::Existing(run)));
    }
    accept!(check_uploads(&tx, &task.uploads, &keyed.viewer)?);
    let id = insert_run(&tx, &task, tool_version, keyed.viewer.owner.as_deref())?;
    save_key(&tx, &keyed.viewer.scope("runs"), keyed.key.as_deref(), &keyed.request, &id)?;
    let run = existing(get_run(&tx, &id)?)?;
    tx.commit()?;
    Ok(Ok(Created::New(run)))
}

fn existing<T>(found: Option<T>) -> Result<T> {
    found.ok_or(rusqlite::Error::QueryReturnedNoRows)
}

/// `result` can take a megabyte, so it is read only for a single run, not for lists and batches.
const RUN_COLUMNS: &str = "seq, id, tool_id, tool_version, input, status, error_code, error_message, \
     created_at, started_at, finished_at, EXISTS (SELECT 1 FROM runs r WHERE r.status IN ('running', 'cancelling')), \
     (SELECT batch_id FROM batch_items i WHERE i.run_id = runs.id), progress, \
     (SELECT reason FROM waits w WHERE w.tool_id = runs.tool_id AND w.tool_version = runs.tool_version), \
     (SELECT reason FROM deferred d WHERE d.run_id = runs.id AND d.retry_at > unixepoch('subsec') * 1000), \
     (SELECT pipeline_id FROM pipeline_nodes n WHERE n.run_id = runs.id), \
     EXISTS (SELECT 1 FROM engine_switch s WHERE s.run_id = runs.id), \
     COALESCE((SELECT count FROM retries t WHERE t.run_id = runs.id), 0)";

fn read_run(r: &Row) -> Result<(i64, Run)> {
    let status = RunStatus::parse(&r.get::<_, String>(5)?);
    let busy: bool = r.get(11)?;
    let error = r
        .get::<_, Option<String>>(6)?
        .map(|code| {
            Ok::<_, rusqlite::Error>(RunError {
                code,
                message: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                summary: None,
            })
        })
        .transpose()?;
    let run = Run {
        run_id: r.get(1)?,
        batch_id: r.get(12)?,
        pipeline_id: r.get(16)?,
        tool_id: r.get(2)?,
        tool_version: r.get(3)?,
        status,
        wait_summary: None,
        wait_reason: match (r.get::<_, Option<String>>(15)?, r.get::<_, Option<String>>(14)?) {
            _ if status != RunStatus::Queued => None,
            (Some(reason), _) | (None, Some(reason)) => Some(reason),
            (None, None) => busy.then(|| crate::schedule::EXECUTOR_BUSY.into()),
        },
        input: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
        progress: r
            .get::<_, Option<String>>(13)?
            .filter(|_| matches!(status, RunStatus::Running | RunStatus::Cancelling))
            .and_then(|p| serde_json::from_str(&p).ok()),
        result: None,
        error,
        artifacts: vec![],
        created_at: rfc3339(r.get(8)?),
        started_at: r.get::<_, Option<i64>>(9)?.map(rfc3339),
        finished_at: r.get::<_, Option<i64>>(10)?.map(rfc3339),
        allow_engine_switch: r.get(17)?,
        retries: r.get(18)?,
        estimate: None,
    };
    Ok((r.get(0)?, run))
}

fn load_artifacts(c: &Connection, run: &mut Run) -> Result<()> {
    run.artifacts = c
        .prepare_cached("SELECT id, run_id, name, size, media_type FROM artifacts WHERE run_id = ?1 ORDER BY id")?
        .query_map([&run.run_id], read_artifact)?
        .collect::<Result<_>>()?;
    Ok(())
}

/// Take a file out of the records; the file itself is the caller's business.
pub fn delete_artifact(c: &Connection, artifact: &Artifact) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO lost_files (run_id) SELECT ?1 \
         WHERE NOT EXISTS (SELECT 1 FROM artifacts WHERE run_id = ?1 AND id < ?2)",
        [&artifact.run_id, &artifact.artifact_id],
    )?;
    c.execute("DELETE FROM artifacts WHERE id = ?1", [&artifact.artifact_id])?;
    Ok(())
}

fn read_artifact(r: &Row) -> Result<Artifact> {
    Ok(Artifact {
        artifact_id: r.get(0)?,
        run_id: r.get(1)?,
        name: r.get(2)?,
        size: r.get::<_, i64>(3)? as u64,
        media_type: r.get(4)?,
    })
}

pub fn get_run(c: &Connection, id: &str) -> Result<Option<Run>> {
    let Some(mut run) = get_run_summary(c, id)? else { return Ok(None) };
    let result: Option<String> = c.query_row("SELECT result FROM runs WHERE id = ?1", [id], |r| r.get(0))?;
    run.result = result.and_then(|v| serde_json::from_str(&v).ok());
    Ok(Some(run))
}

/// The run as this viewer may see it. A removed one is kept only to answer a repeated Idempotency-Key, so it does not
/// exist for anybody.
pub fn run_for(c: &Connection, viewer: &Viewer, id: &str) -> Result<Option<Run>> {
    let removed = "SELECT EXISTS(SELECT 1 FROM removed_runs WHERE run_id = ?1)";
    if !viewer.sees(c, id)? || c.query_row(removed, [id], |r| r.get(0))? {
        return Ok(None);
    }
    get_run(c, id)
}

/// A run without `result`.
fn get_run_summary(c: &Connection, id: &str) -> Result<Option<Run>> {
    let found = c
        .prepare_cached(&format!("SELECT {RUN_COLUMNS} FROM runs WHERE id = ?1"))?
        .query_row([id], read_run)
        .optional()?;
    let Some((_, mut run)) = found else { return Ok(None) };
    load_artifacts(c, &mut run)?;
    Ok(Some(run))
}

/// What `GET /runs` narrows the list down to: every filter given must match, together.
#[derive(Default)]
pub struct RunFilters {
    /// Runs in one of these states; empty means any.
    pub status: Vec<RunStatus>,
    pub tool_id: Option<String>,
    pub batch_id: Option<String>,
    pub pipeline_id: Option<String>,
    pub search: Option<Search>,
}

/// Words that must all be found in a run, in any letter case: in the texts it was given, the title and the id of its
/// tool, the names of its files or its own id.
pub struct Search {
    words: Vec<String>,
    /// tool_id -> its title, lowercase.
    titles: HashMap<String, String>,
}

impl Search {
    /// None when there is nothing to look for.
    pub fn new(q: &str, titles: impl IntoIterator<Item = (String, String)>) -> Option<Self> {
        let words: Vec<String> = q.to_lowercase().split_whitespace().map(str::to_owned).collect();
        let titles = titles.into_iter().map(|(id, title)| (id, title.to_lowercase())).collect();
        (!words.is_empty()).then_some(Self { words, titles })
    }

    fn finds(&self, c: &Connection, id: &str, tool_id: &str, input: &str) -> Result<bool> {
        let mut said = format!("{id}\n{}\n", tool_id.to_lowercase());
        said += self.titles.get(tool_id).map_or("", String::as_str);
        texts(&serde_json::from_str(input).unwrap_or_default(), &mut said);
        let mut left = self.words.iter().filter(|w| !said.contains(w.as_str())).peekable();
        if left.peek().is_none() {
            return Ok(true);
        }
        // The files are read only for what the rest did not tell.
        let names = c
            .prepare_cached("SELECT name FROM artifacts WHERE run_id = ?1")?
            .query_map([id], |r| Ok(r.get::<_, String>(0)?.to_lowercase()))?
            .collect::<Result<Vec<_>>>()?;
        Ok(left.all(|w| names.iter().any(|n| n.contains(w.as_str()))))
    }
}

/// Every text of an input, lowercase and each on its own line; the ids of the files given are not texts.
fn texts(value: &serde_json::Value, out: &mut String) {
    match value {
        serde_json::Value::String(s) => {
            out.push('\n');
            out.push_str(&s.to_lowercase());
        }
        serde_json::Value::Array(list) => list.iter().for_each(|v| texts(v, out)),
        serde_json::Value::Object(map) => {
            map.iter().filter(|(k, _)| *k != "upload_id").for_each(|(_, v)| texts(v, out))
        }
        _ => {}
    }
}

/// Runs from newest to oldest, without `result`; `before` is the position of the last one already returned.
pub fn list_runs(
    c: &Connection,
    viewer: &Viewer,
    before: Option<i64>,
    limit: u32,
    filters: &RunFilters,
) -> Result<(Vec<Run>, Option<i64>)> {
    // The filters only shape the query: their values go in as parameters, never into its text.
    let columns = if filters.search.is_some() { "seq, id, tool_id, input" } else { RUN_COLUMNS };
    let mut query = format!(
        "SELECT {columns} FROM runs WHERE seq < ?1 AND NOT EXISTS (SELECT 1 FROM removed_runs WHERE run_id = runs.id) AND {}",
        visible("runs")
    );
    // A search takes rows until it has found a page of them; -1 is no limit.
    let more = if filters.search.is_some() { -1 } else { i64::from(limit) + 1 };
    let before = before.unwrap_or(i64::MAX);
    // Kept here, before `params`: a temporary `&str` would not outlive the vector, these are `'static`.
    let statuses: Vec<&'static str> = filters.status.iter().map(|s| s.as_str()).collect();
    let mut params: Vec<&dyn ToSql> = vec![&before, &more, &viewer.all, &viewer.owner];
    let mut slot = 5;
    if !statuses.is_empty() {
        let marks = (slot..slot + statuses.len()).map(|n| format!("?{n}")).collect::<Vec<String>>().join(", ");
        query += &format!(" AND runs.status IN ({marks})");
        params.extend(statuses.iter().map(|s| s as &dyn ToSql));
        slot += statuses.len();
    }
    // Borrowed from `filters`, which outlives `params`: `&String` implements `ToSql`, while a `&str`
    // temporary would not.
    for (value, column) in [
        (filters.tool_id.as_ref(), "runs.tool_id"),
        (filters.batch_id.as_ref(), "(SELECT batch_id FROM batch_items i WHERE i.run_id = runs.id)"),
        (filters.pipeline_id.as_ref(), "(SELECT pipeline_id FROM pipeline_nodes n WHERE n.run_id = runs.id)"),
    ] {
        let Some(value) = value else { continue };
        query += &format!(" AND {column} = ?{slot}");
        params.push(value as &dyn ToSql);
        slot += 1;
    }
    query += " ORDER BY seq DESC LIMIT ?2";
    if let Some(search) = &filters.search {
        // ponytail: reads every run until the page is full, on the one database thread; an FTS5 trigram index when
        // a station keeps tens of thousands of runs.
        let (mut found, mut statement) = (vec![], c.prepare_cached(&query)?);
        let mut rows = statement.query(params.as_slice())?;
        while let Some(r) = rows.next()?
            && found.len() <= limit as usize
        {
            let id: String = r.get(1)?;
            if search.finds(c, &id, r.get_ref(2)?.as_str()?, r.get_ref(3)?.as_str()?)? {
                found.push((r.get(0)?, id));
            }
        }
        let (found, next) = page(found, limit);
        let runs = found.iter().filter_map(|id| get_run_summary(c, id).transpose()).collect::<Result<_>>()?;
        return Ok((runs, next));
    }
    let rows = c.prepare_cached(&query)?.query_map(params.as_slice(), read_run)?.collect::<Result<_>>()?;
    let (mut runs, next) = page(rows, limit);
    for run in &mut runs {
        load_artifacts(c, run)?;
    }
    Ok((runs, next))
}

pub fn get_artifact(c: &Connection, id: &str) -> Result<Option<Artifact>> {
    c.query_row("SELECT id, run_id, name, size, media_type FROM artifacts WHERE id = ?1", [id], read_artifact)
        .optional()
}

/// Take an artifact out of the administrator's gallery; its run and its file stay as they are.
pub fn hide_artifact(c: &mut Connection, id: &str) -> Result<bool> {
    Ok(c.execute("UPDATE artifacts SET hidden = 1 WHERE id = ?1 AND hidden = 0", [id])? > 0)
}

/// The way back from hiding: the file is listed again. A visible file stays visible, so the answer
/// says whether anything changed.
pub fn restore_artifact(c: &mut Connection, id: &str) -> Result<bool> {
    Ok(c.execute("UPDATE artifacts SET hidden = 0 WHERE id = ?1 AND hidden = 1", [id])? > 0)
}

pub fn counts(c: &Connection) -> Result<RunCounts> {
    c.query_row(
        "SELECT COUNT(*) FILTER (WHERE status = 'queued'), COUNT(*) FILTER (WHERE status <> 'queued') \
         FROM runs WHERE status IN ('queued', 'running', 'cancelling')",
        [],
        |r| Ok(RunCounts { queued: r.get::<_, i64>(0)? as u64, running: r.get::<_, i64>(1)? as u64 }),
    )
}

/// One chat request for the journal; `id` and `created_at` are made here.
pub struct NewRequest {
    pub device_id: Option<String>,
    pub client: Option<String>,
    pub model: Option<String>,
    pub stream: Option<bool>,
    pub images: u32,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub speed: crate::chat::Speed,
    pub duration_ms: u64,
    pub outcome: RequestOutcome,
    pub detail: Option<String>,
}

pub fn log_request(c: &mut Connection, r: &NewRequest) -> Result<()> {
    if !crate::history::read(c, 0)?.requests {
        return Ok(());
    }
    c.execute(
        "INSERT INTO requests (id, device_id, model, stream, images, prompt_tokens, completion_tokens, duration_ms, \
         outcome, detail, created_at, client, read_tokens, read_ms, generated_tokens, generated_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            new_id("req"),
            r.device_id,
            r.model,
            r.stream,
            r.images as i64,
            r.prompt_tokens.map(|v| v.min(i64::MAX as u64) as i64),
            r.completion_tokens.map(|v| v.min(i64::MAX as u64) as i64),
            r.duration_ms.min(i64::MAX as u64) as i64,
            match r.outcome {
                RequestOutcome::Ok => "ok",
                RequestOutcome::Cancelled => "cancelled",
                RequestOutcome::Error => "error",
            },
            r.detail,
            now_ms(),
            r.client,
            r.speed.read.map(|(n, _)| n.min(i64::MAX as u64) as i64),
            r.speed.read.map(|(_, ms)| ms),
            r.speed.generated.map(|(n, _)| n.min(i64::MAX as u64) as i64),
            r.speed.generated.map(|(_, ms)| ms),
        ],
    )?;
    Ok(())
}

/// The journal newest first; `before` is the position (`seq`) to start after, as in the other lists, and `window`
/// narrows it by `created_at`.
pub fn list_requests(
    c: &Connection,
    before: Option<i64>,
    limit: u32,
    device: Option<&str>,
    window: TimeWindow,
) -> Result<(Vec<ChatRequestLog>, Option<i64>)> {
    let mut query =
        "SELECT r.seq, r.id, r.created_at, r.device_id, d.name, r.model, r.stream, r.images, r.prompt_tokens, \
         r.completion_tokens, r.duration_ms, r.outcome, r.detail, r.client, r.read_tokens, r.read_ms, \
         r.generated_tokens, r.generated_ms FROM requests r LEFT JOIN devices d ON d.id = r.device_id WHERE r.seq < ?1"
            .to_owned();
    let position = before.unwrap_or(i64::MAX);
    // Owned, so that the reference in `params` outlives the query.
    let device = device.map(str::to_owned);
    let mut bounds: Vec<i64> = vec![];
    let mut params: Vec<&dyn ToSql> = vec![&position];
    // Every placeholder is numbered: an unnumbered `?` after `?2` would take the device for the window's bound.
    let mut slot = 2;
    if let Some(device) = &device {
        query += " AND r.device_id = ?2";
        params.push(device);
        slot += 1;
    }
    slot = window_in(&mut query, "r.created_at", window, &mut bounds, slot);
    let more = limit as i64 + 1;
    query += &format!(" ORDER BY r.seq DESC LIMIT ?{slot}");
    params.extend(bounds.iter().map(|v| v as &dyn ToSql));
    params.push(&more);
    let rows = c
        .prepare_cached(&query)?
        .query_map(params.as_slice(), |r| {
            Ok((
                r.get(0)?,
                ChatRequestLog {
                    id: r.get(1)?,
                    created_at: rfc3339(r.get(2)?),
                    device_id: r.get(3)?,
                    device_name: r.get(4)?,
                    model: r.get(5)?,
                    stream: r.get::<_, Option<i64>>(6)?.map(|v| v != 0),
                    images: r.get::<_, i64>(7)? as u32,
                    prompt_tokens: r.get::<_, Option<i64>>(8)?.map(|v| v as u64),
                    completion_tokens: r.get::<_, Option<i64>>(9)?.map(|v| v as u64),
                    duration_ms: r.get::<_, i64>(10)? as u64,
                    outcome: match r.get::<_, String>(11)?.as_str() {
                        "cancelled" => RequestOutcome::Cancelled,
                        "error" => RequestOutcome::Error,
                        _ => RequestOutcome::Ok,
                    },
                    detail: r.get(12)?,
                    client: r.get(13)?,
                    read_tokens: r.get::<_, Option<i64>>(14)?.map(|v| v as u64),
                    read_ms: r.get(15)?,
                    generated_tokens: r.get::<_, Option<i64>>(16)?.map(|v| v as u64),
                    generated_ms: r.get(17)?,
                },
            ))
        })?
        .collect::<Result<_>>()?;
    Ok(page(rows, limit))
}

/// Journal rows older than `before_ms`; the server keeps the journals within `--journal-days`.
pub fn purge_requests(c: &mut Connection, before_ms: i64) -> Result<u64> {
    Ok(c.execute("DELETE FROM requests WHERE created_at < ?1", [before_ms])? as u64)
}

/// One reading for the performance journal.
pub fn log_perf(c: &mut Connection, s: &verso_api::ServerStats) -> Result<()> {
    if !crate::history::read(c, 0)?.perf {
        return Ok(());
    }
    let num = |v: Option<u64>| v.map(|v| v.min(i64::MAX as u64) as i64);
    let byte = |v: Option<u8>| v.map(i64::from);
    let deg = |v: Option<f64>| v;
    c.execute(
        "INSERT INTO perf (at, cpu, ram, ram_total, swap, swap_total, vram, vram_total, gpu_busy, cpu_temp, gpu_temp, \
         gpu_hot, cpu_w, gpu_w, watts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            s.sampled_at.parse::<Timestamp>().map(|t| t.as_millisecond()).unwrap_or_else(|_| now_ms()),
            byte(s.cpu),
            num(s.ram),
            num(s.ram_total),
            num(s.swap),
            num(s.swap_total),
            num(s.vram),
            num(s.vram_total),
            byte(s.gpu_busy),
            deg(s.cpu_temp),
            deg(s.gpu_temp),
            deg(s.gpu_hot),
            deg(s.cpu_w),
            deg(s.gpu_w),
            deg(s.watts),
        ],
    )?;
    Ok(())
}

/// The performance journal, newest first; `window` narrows it by `at`.
pub fn list_perf(
    c: &Connection,
    before: Option<i64>,
    limit: u32,
    window: TimeWindow,
) -> Result<(Vec<PerfSample>, Option<i64>)> {
    let select = "SELECT seq, at, cpu, ram, ram_total, swap, swap_total, vram, vram_total, gpu_busy, \
                  cpu_temp, gpu_temp, gpu_hot, cpu_w, gpu_w, watts FROM perf";
    journal_page(c, select, before, limit, window, |r| {
        let num = |i: usize| -> Result<Option<u64>> { Ok(r.get::<_, Option<i64>>(i)?.map(|v| v as u64)) };
        Ok(PerfSample {
            at: rfc3339(r.get(1)?),
            cpu: r.get::<_, Option<i64>>(2)?.map(|v| v as u8),
            ram: num(3)?,
            ram_total: num(4)?,
            swap: num(5)?,
            swap_total: num(6)?,
            vram: num(7)?,
            vram_total: num(8)?,
            gpu_busy: r.get::<_, Option<i64>>(9)?.map(|v| v as u8),
            cpu_temp: r.get(10)?,
            gpu_temp: r.get(11)?,
            gpu_hot: r.get(12)?,
            cpu_w: r.get(13)?,
            gpu_w: r.get(14)?,
            watts: r.get(15)?,
        })
    })
}

/// One station change for the journal.
pub struct NewSwitch {
    pub kind: String,
    pub target: String,
    pub preset: Option<String>,
    pub actor: String,
    pub duration_ms: u64,
    pub outcome: SwitchOutcome,
    pub detail: Option<String>,
}

pub fn log_switch(c: &mut Connection, s: &NewSwitch) -> Result<()> {
    if !crate::history::read(c, 0)?.switches {
        return Ok(());
    }
    c.execute(
        "INSERT INTO switches (id, at, kind, target, preset, actor, duration_ms, outcome, detail) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            new_id("swt"),
            now_ms(),
            s.kind,
            s.target,
            s.preset,
            s.actor,
            s.duration_ms.min(i64::MAX as u64) as i64,
            s.outcome.as_str(),
            s.detail,
        ],
    )?;
    Ok(())
}

/// The station changes, newest first; `window` narrows them by `at`.
pub fn list_switches(
    c: &Connection,
    before: Option<i64>,
    limit: u32,
    window: TimeWindow,
) -> Result<(Vec<EngineSwitch>, Option<i64>)> {
    let select = "SELECT seq, id, at, kind, target, preset, actor, duration_ms, outcome, detail FROM switches";
    journal_page(c, select, before, limit, window, |r| {
        Ok(EngineSwitch {
            id: r.get(1)?,
            at: rfc3339(r.get(2)?),
            kind: r.get(3)?,
            target: r.get(4)?,
            preset: r.get(5)?,
            actor: r.get(6)?,
            duration_ms: r.get::<_, i64>(7)? as u64,
            outcome: match r.get::<_, String>(8)?.as_str() {
                "refused" => SwitchOutcome::Refused,
                "failed" => SwitchOutcome::Failed,
                _ => SwitchOutcome::Ok,
            },
            detail: r.get(9)?,
        })
    })
}

/// A page of a journal, newest first: `select` gives `seq` first and has no conditions yet, the table has `at`.
fn journal_page<T>(
    c: &Connection,
    select: &str,
    before: Option<i64>,
    limit: u32,
    window: TimeWindow,
    row: impl Fn(&Row) -> Result<T>,
) -> Result<(Vec<T>, Option<i64>)> {
    let (mut query, mut bounds) = (format!("{select} WHERE seq < ?1"), vec![before.unwrap_or(i64::MAX)]);
    let slot = window_in(&mut query, "at", window, &mut bounds, 2);
    query += &format!(" ORDER BY seq DESC LIMIT ?{slot}");
    bounds.push(i64::from(limit) + 1);
    let rows = c
        .prepare_cached(&query)?
        .query_map(rusqlite::params_from_iter(bounds), |r| Ok((r.get(0)?, row(r)?)))?
        .collect::<Result<_>>()?;
    Ok(page(rows, limit))
}

/// One of the three journals the administrator may empty, named as the API names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Journal {
    Requests,
    Perf,
    Switches,
}

impl Journal {
    /// From the name of the request; anything else is no journal at all.
    pub fn parse(name: &str) -> Option<Journal> {
        match name {
            "requests" => Some(Journal::Requests),
            "perf" => Some(Journal::Perf),
            "switches" => Some(Journal::Switches),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Journal::Requests => "requests",
            Journal::Perf => "perf",
            Journal::Switches => "switches",
        }
    }

    /// The whole table, where `purge_requests` takes only a part of its own.
    fn purge(self) -> &'static str {
        match self {
            Journal::Requests => "DELETE FROM requests",
            Journal::Perf => "DELETE FROM perf",
            Journal::Switches => "DELETE FROM switches",
        }
    }
}

/// Every row of the named journals goes, the others keep what they hold: one transaction, so a
/// failure leaves all three as they were. Turning a journal off only stops new rows and `journal_days`
/// takes the old ones; this takes all of them now.
pub fn clear_journals(c: &mut Connection, journals: &[Journal]) -> Result<Vec<(Journal, u64)>> {
    let tx = c.transaction()?;
    let mut deleted = vec![];
    for journal in journals {
        let gone = tx.execute(journal.purge(), [])? as u64;
        deleted.push((*journal, gone));
    }
    tx.commit()?;
    Ok(deleted)
}

/// Journal rows older than `before_ms`, from all the journals.
pub fn purge_journals(c: &mut Connection, before_ms: i64) -> Result<u64> {
    Ok(purge_requests(c, before_ms)?
        + c.execute("DELETE FROM perf WHERE at < ?1", [before_ms])? as u64
        + c.execute("DELETE FROM switches WHERE at < ?1", [before_ms])? as u64)
}

/// Take the next run to execute. `ready` lists the tool versions, as `id version`, that were found able to start: a run
/// of any other came after that look and waits for the next one, or it would start without its engine. `None` takes any.
/// `gpu`: they work on the GPU.
pub fn claim_next(c: &mut Connection, ready: Option<&[String]>, gpu: bool) -> Result<Option<Run>> {
    // If the run cannot be read, it stays in the queue.
    let tx = c.transaction()?;
    let id: Option<String> = tx
        .query_row(
            "UPDATE runs SET status = 'running', started_at = ?1, gpu = ?3 WHERE seq = (SELECT MIN(seq) FROM runs WHERE \
             status = 'queued' AND (tool_id, tool_version) NOT IN (SELECT tool_id, tool_version FROM waits) \
             AND id NOT IN (SELECT run_id FROM deferred WHERE retry_at > ?1) \
             AND (?2 IS NULL OR tool_id || ' ' || tool_version IN (SELECT value FROM json_each(?2)))) RETURNING id",
            params![now_ms(), ready.map(|r| serde_json::to_string(r).unwrap_or_default()), gpu],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = &id {
        tx.execute("DELETE FROM deferred WHERE run_id = ?1", [id])?;
    }
    let run = id.map(|id| get_run(&tx, &id)).transpose()?.flatten();
    tx.commit()?;
    Ok(run)
}

/// Tool versions that have queued runs, the one with the oldest run first, and whether one of their runs may switch
/// engines.
pub fn queued_tools(c: &mut Connection) -> Result<Vec<(String, String, bool)>> {
    let mut statement = c.prepare_cached(
        "SELECT tool_id, tool_version, MAX(id IN (SELECT run_id FROM engine_switch)) FROM runs \
         WHERE status = 'queued' GROUP BY tool_id, tool_version ORDER BY MIN(seq)",
    )?;
    statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
}

/// Replace the list of tool versions whose runs wait for an engine.
pub fn set_waits(c: &mut Connection, waits: &[(String, String, &str)]) -> Result<()> {
    let tx = c.transaction()?;
    tx.execute("DELETE FROM waits", [])?;
    for (id, version, reason) in waits {
        tx.execute("INSERT INTO waits VALUES (?1, ?2, ?3)", params![id, version, reason])?;
    }
    tx.commit()
}

pub enum Finished {
    Succeeded(Vec<Artifact>, Option<serde_json::Value>),
    Failed(RunError),
    /// The service or the engine behind the tool could not be reached or went away: the work itself has not failed.
    /// A step of a pipeline is tried again (`retry_step`), any other run fails with this.
    Lost(RunError),
    Cancelled,
    /// The tool was busy: the run goes back to the queue until this time.
    Busy(i64),
}

/// Whether some queued run waits to be tried again.
pub fn has_deferred(c: &mut Connection) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM deferred d JOIN runs r ON r.id = d.run_id WHERE r.status = 'queued')",
        [],
        |r| r.get(0),
    )
}

/// How many times a step of a pipeline is started again after a passing failure.
const STEP_RETRIES: u32 = 2;

/// The running steps of open pipelines with tries left. A run started by itself is not repeated: whoever started it
/// sees the failure and decides, while a pipeline would lose the work of all its other steps.
const RETRIABLE: &str = "status = 'running' AND EXISTS (SELECT 1 FROM pipeline_nodes n JOIN pipelines p \
     ON p.id = n.pipeline_id WHERE n.run_id = runs.id AND p.finished_at IS NULL AND p.cancelled_at IS NULL) \
     AND COALESCE((SELECT count FROM retries t WHERE t.run_id = runs.id), 0) < ";

/// Put these runs back in the queue as their next try.
fn requeue(c: &Connection, ids: &[String]) -> Result<()> {
    for id in ids {
        c.execute("UPDATE runs SET status = 'queued', started_at = NULL, progress = NULL WHERE id = ?1", [id])?;
        c.execute("INSERT INTO retries VALUES (?1, 1) ON CONFLICT (run_id) DO UPDATE SET count = count + 1", [id])?;
    }
    Ok(())
}

/// Try a step again after `delay_ms`, four times as long before the second try: a service that restarts gets its
/// time. Returns the number of the try, `None` if the run is not to be repeated: then it fails.
pub fn retry_step(c: &mut Connection, id: &str, delay_ms: i64) -> Result<Option<u32>> {
    let tx = c.transaction()?;
    let sql = format!("SELECT EXISTS (SELECT 1 FROM runs WHERE id = ?1 AND {RETRIABLE} {STEP_RETRIES})");
    if !tx.query_row(&sql, [id], |r| r.get::<_, bool>(0))? {
        return Ok(None);
    }
    requeue(&tx, &[id.to_owned()])?;
    let count: u32 = tx.query_row("SELECT count FROM retries WHERE run_id = ?1", [id], |r| r.get(0))?;
    let at = now_ms().saturating_add(delay_ms.saturating_mul(4i64.pow(count - 1)));
    tx.execute("INSERT OR REPLACE INTO deferred VALUES (?1, ?2, 'retrying')", params![id, at])?;
    tx.commit()?;
    Ok(Some(count))
}

/// The run's outcome and its artifacts appear at the same time.
pub fn finish_run(c: &mut Connection, id: &str, result: &Finished) -> Result<()> {
    let tx = c.transaction()?;
    let mut value = None;
    if let Finished::Busy(retry_at) = result {
        // A run asked to cancel meanwhile is cancelled instead.
        let back = "UPDATE runs SET status = 'queued', started_at = NULL, progress = NULL WHERE id = ?1 AND status = 'running'";
        if tx.execute(back, [id])? == 1 {
            tx.execute("INSERT OR REPLACE INTO deferred VALUES (?1, ?2, 'resource_busy')", params![id, retry_at])?;
            return tx.commit();
        }
    }
    let (status, error) = match result {
        Finished::Succeeded(artifacts, result) => {
            value = result.as_ref().map(|v| v.to_string());
            for a in artifacts {
                tx.execute(
                    "INSERT INTO artifacts (id, run_id, name, size, media_type) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![a.artifact_id, id, a.name, a.size as i64, a.media_type],
                )?;
            }
            (RunStatus::Succeeded, None)
        }
        Finished::Failed(e) | Finished::Lost(e) => (RunStatus::Failed, Some(e)),
        Finished::Cancelled | Finished::Busy(_) => (RunStatus::Cancelled, None),
    };
    tx.execute(
        "UPDATE runs SET status = ?2, error_code = ?3, error_message = ?4, finished_at = ?5, result = ?6 WHERE id = ?1",
        params![id, status.as_str(), error.map(|e| &e.code), error.map(|e| &e.message), now_ms(), value],
    )?;
    tx.commit()
}

/// A queued run is cancelled at once, a started one when the executor stops the process. A finished one does not change.
fn cancel_in(c: &Connection, id: &str) -> Result<()> {
    c.execute(
        "UPDATE runs SET finished_at = IIF(status = 'queued', ?2, NULL), \
         status = IIF(status = 'queued', 'cancelled', 'cancelling') WHERE id = ?1 AND status IN ('queued', 'running')",
        params![id, now_ms()],
    )?;
    Ok(())
}

/// Consent given after the start: a queued run may stop other work on the station to start its engine.
fn allow_switch_in(c: &Connection, run_id: &str) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO engine_switch (run_id) SELECT id FROM runs WHERE id = ?1 AND status = 'queued'",
        [run_id],
    )?;
    Ok(())
}

pub fn allow_switch_run(c: &mut Connection, id: &str) -> Result<Option<Run>> {
    allow_switch_in(c, id)?;
    get_run(c, id)
}

/// Every queued run of a started batch; a draft gets consent when it starts.
pub fn allow_switch_batch(c: &mut Connection, batch_id: &str) -> Result<Option<Batch>> {
    let tx = c.transaction()?;
    let runs: Vec<String> = tx
        .prepare("SELECT run_id FROM batch_items WHERE batch_id = ?1 AND run_id IS NOT NULL")?
        .query_map([batch_id], |r| r.get(0))?
        .collect::<Result<_>>()?;
    for run in runs {
        allow_switch_in(&tx, &run)?;
    }
    let batch = get_batch(&tx, batch_id)?;
    tx.commit()?;
    Ok(batch)
}

/// The queued steps of an unfinished pipeline and the steps it starts later.
pub fn allow_switch_pipeline(c: &mut Connection, id: &str) -> Result<Option<Pipeline>> {
    let tx = c.transaction()?;
    let definition: Option<String> = tx
        .query_row(
            "SELECT definition FROM pipelines WHERE id = ?1 AND finished_at IS NULL AND cancelled_at IS NULL",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(text) = definition
        && let Ok(mut definition) = serde_json::from_str::<verso_api::CreatePipeline>(&text)
    {
        definition.allow_engine_switch = true;
        let text = serde_json::to_string(&definition).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        tx.execute("UPDATE pipelines SET definition = ?2 WHERE id = ?1", params![id, text])?;
    }
    let runs: Vec<String> = tx
        .prepare("SELECT run_id FROM pipeline_nodes WHERE pipeline_id = ?1 AND run_id IS NOT NULL")?
        .query_map([id], |r| r.get(0))?
        .collect::<Result<_>>()?;
    for run in runs {
        allow_switch_in(&tx, &run)?;
    }
    let pipeline = get_pipeline(&tx, id)?;
    tx.commit()?;
    Ok(pipeline)
}

pub fn cancel_run(c: &mut Connection, id: &str) -> Result<Option<Run>> {
    cancel_in(c, id)?;
    get_run(c, id)
}

pub fn set_progress(c: &Connection, id: &str, progress: &Progress) -> Result<()> {
    let text = serde_json::to_string(progress).unwrap_or_default();
    c.execute("UPDATE runs SET progress = ?2 WHERE id = ?1", [id, &text])?;
    Ok(())
}

/// `pin` is a namespace and the key its later versions must be signed with.
pub fn insert_tool(
    c: &mut Connection,
    id: &str,
    version: &str,
    digest: &str,
    manifest: &str,
    pin: Option<(&str, &str)>,
) -> Result<()> {
    let tx = c.transaction()?;
    tx.execute(
        "INSERT INTO tool_versions (tool_id, version, digest, manifest, installed_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, version, digest, manifest, now_ms()],
    )?;
    if let Some((namespace, key)) = pin {
        pin_key(&tx, namespace, key)?;
    }
    tx.commit()?;
    Ok(())
}

/// Pin the key unless the namespace already has one.
pub fn pin_key(c: &Connection, namespace: &str, key: &str) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO tool_keys (namespace, public_key, pinned_at) VALUES (?1, ?2, ?3)",
        params![namespace, key, now_ms()],
    )?;
    Ok(())
}

/// The key that signed the first signed version of the namespace.
pub fn pinned_key(c: &Connection, namespace: &str) -> Result<Option<String>> {
    c.query_row("SELECT public_key FROM tool_keys WHERE namespace = ?1", [namespace], |r| r.get(0)).optional()
}

/// Devices added before permissions have none stored: they get the role of their `admin` column.
const DEVICE_COLUMNS: &str = "id, name, admin, created_at, last_used_at, \
     (SELECT permissions FROM device_permissions p WHERE p.device_id = devices.id), added_by";

/// How precisely the last use of a device is recorded: not every request should write to the disk.
const LAST_USED_STEP_MS: i64 = 60_000;

fn read_device(r: &Row) -> Result<Device> {
    let stored: Option<String> = r.get(5)?;
    let grants = match stored.and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok()) {
        Some(list) => Grants::parse(&list).unwrap_or_default(),
        None => Grants::role(if r.get(2)? { Role::Admin } else { Role::Client }),
    };
    Ok(Device {
        device_id: r.get(0)?,
        name: r.get(1)?,
        permissions: grants.strings(),
        role: grants.as_role(),
        created_at: rfc3339(r.get(3)?),
        last_used_at: r.get::<_, Option<i64>>(4)?.map(rfc3339),
        added_by: r.get(6)?,
    })
}

fn grants_json(grants: &Grants) -> String {
    serde_json::to_string(&grants.strings()).unwrap_or_default()
}

pub fn insert_device(
    c: &Connection,
    name: &str,
    grants: &Grants,
    token_hash: &str,
    added_by: Option<&str>,
) -> Result<Device> {
    let id = new_id("dev");
    // The column only matters for devices without stored permissions; it is kept for older servers' files.
    let admin = grants.has(&Permission::DevicesManage);
    c.execute(
        "INSERT INTO devices (id, name, admin, token_hash, created_at, added_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, name, admin, token_hash, now_ms(), added_by],
    )?;
    c.execute("INSERT INTO device_permissions (device_id, permissions) VALUES (?1, ?2)", [&id, &grants_json(grants)])?;
    existing(get_device(c, &id)?)
}

pub fn get_device(c: &Connection, id: &str) -> Result<Option<Device>> {
    c.prepare_cached(&format!("SELECT {DEVICE_COLUMNS} FROM devices WHERE id = ?1"))?
        .query_row([id], read_device)
        .optional()
}

/// Replace the device's permissions; `None` if there is no such device.
/// The codes the device made go too: they carry the permissions it had.
pub fn set_permissions(c: &mut Connection, id: &str, grants: &Grants) -> Result<Option<Device>> {
    let tx = c.transaction()?;
    if get_device(&tx, id)?.is_none() {
        return Ok(None);
    }
    tx.execute("DELETE FROM pairing_codes WHERE creator = ?1", [id])?;
    if !grants.has(&Permission::StationControl) {
        // Consent given with the right the device has lost. One given for its work by somebody else goes too: it can be
        // given again, while a kept one stops the owner's chat at any time later.
        tx.execute(
            "DELETE FROM engine_switch WHERE run_id IN (SELECT o.id FROM owners o JOIN runs r ON r.id = o.id \
             WHERE o.device_id = ?1 AND r.status = 'queued')",
            [id],
        )?;
        tx.execute(
            "UPDATE pipelines SET definition = json_set(definition, '$.allow_engine_switch', json('false')) \
             WHERE finished_at IS NULL AND cancelled_at IS NULL AND id IN (SELECT id FROM owners WHERE device_id = ?1)",
            [id],
        )?;
    }
    tx.execute(
        "INSERT INTO device_permissions (device_id, permissions) VALUES (?1, ?2) \
         ON CONFLICT (device_id) DO UPDATE SET permissions = excluded.permissions",
        [id, &grants_json(grants)],
    )?;
    let device = get_device(&tx, id)?;
    tx.commit()?;
    Ok(device)
}

pub fn list_devices(c: &Connection) -> Result<Vec<Device>> {
    c.prepare(&format!("SELECT {DEVICE_COLUMNS} FROM devices ORDER BY seq"))?.query_map([], read_device)?.collect()
}

/// The devices this one added, itself or with its pairing codes, and those they added in turn.
pub fn devices_added_by(c: &Connection, id: &str) -> Result<Vec<Device>> {
    c.prepare(&format!(
        "WITH RECURSIVE added (device) AS (SELECT id FROM devices WHERE added_by = ?1 \
         UNION SELECT d.id FROM devices d JOIN added ON d.added_by = added.device) \
         SELECT {DEVICE_COLUMNS} FROM devices WHERE id IN (SELECT device FROM added) ORDER BY seq"
    ))?
    .query_map([id], read_device)?
    .collect()
}

/// The tokens of these devices stop working at once, all or none.
pub fn delete_devices(c: &mut Connection, ids: &[&str]) -> Result<()> {
    let tx = c.transaction()?;
    ids.iter().try_for_each(|id| delete_device_in(&tx, id))?;
    tx.commit()
}

/// One statement removes the device: its permissions and the pairing codes it made go by the foreign keys, and a device
/// left without permissions would have the rights of its role.
/// Its unfinished work is cancelled: a pipeline would start steps in its name for days.
fn delete_device_in(tx: &Connection, id: &str) -> Result<()> {
    let unfinished = |sql: &str| tx.prepare(sql)?.query_map([id], |r| r.get(0))?.collect::<Result<Vec<String>>>();
    let pipelines = unfinished(
        "SELECT p.id FROM pipelines p JOIN owners o ON o.id = p.id \
         WHERE o.device_id = ?1 AND p.finished_at IS NULL AND p.cancelled_at IS NULL",
    )?;
    let runs = unfinished(
        "SELECT r.id FROM runs r JOIN owners o ON o.id = r.id \
         WHERE o.device_id = ?1 AND r.status IN ('queued', 'running')",
    )?;
    pipelines.iter().try_for_each(|id| cancel_pipeline_in(tx, id))?;
    runs.iter().try_for_each(|id| cancel_in(tx, id))?;
    tx.execute("DELETE FROM devices WHERE id = ?1", [id])?;
    Ok(())
}

/// Find the device by its token and record the use.
pub fn authorize_device(c: &Connection, token_hash: &str) -> Result<Option<Device>> {
    let device = c
        .prepare_cached(&format!("SELECT {DEVICE_COLUMNS} FROM devices WHERE token_hash = ?1"))?
        .query_row([token_hash], read_device)
        .optional()?;
    if let Some(device) = &device {
        let now = now_ms();
        c.prepare_cached(
            "UPDATE devices SET last_used_at = ?2 WHERE id = ?1 AND (last_used_at IS NULL OR last_used_at <= ?3)",
        )?
        .execute(params![device.device_id, now, now - LAST_USED_STEP_MS])?;
    }
    Ok(device)
}

/// Outcome of redeeming a pairing code.
#[derive(Debug)]
pub enum Redeemed {
    Device(Device),
    Expired,
    Unknown,
}

/// Remember a pairing code by its hash; expired ones are dropped on the way.
pub fn insert_pairing(
    c: &Connection,
    code_hash: &str,
    name: &str,
    grants: &Grants,
    expires_at: i64,
    creator: Option<&str>,
) -> Result<()> {
    c.execute("DELETE FROM pairing_codes WHERE expires_at <= ?1", [now_ms()])?;
    c.execute(
        "INSERT INTO pairing_codes (code_hash, name, permissions, expires_at, creator) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![code_hash, name, grants_json(grants), expires_at, creator],
    )?;
    Ok(())
}

/// Turn a pairing code into a device in one transaction: the code works once, even for two requests at a time.
pub fn redeem_pairing(c: &mut Connection, code_hash: &str, token_hash: &str) -> Result<Redeemed> {
    let tx = c.transaction()?;
    let pairing = tx
        .query_row(
            "DELETE FROM pairing_codes WHERE code_hash = ?1 RETURNING name, permissions, expires_at, creator",
            [code_hash],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let redeemed = match pairing {
        None => Redeemed::Unknown,
        Some((_, _, expires_at, _)) if expires_at <= now_ms() => Redeemed::Expired,
        Some((name, permissions, _, creator)) => {
            let list: Vec<String> = serde_json::from_str(&permissions).unwrap_or_default();
            let grants = Grants::parse(&list).unwrap_or_default();
            Redeemed::Device(insert_device(&tx, &name, &grants, token_hash, creator.as_deref())?)
        }
    };
    tx.commit()?;
    Ok(redeemed)
}

/// Too many wrong codes: no pending code works any more, the administrator makes a new one.
pub fn delete_pairings(c: &Connection) -> Result<usize> {
    c.execute("DELETE FROM pairing_codes", [])
}

/// Version and digest of the package installed under this version, ignoring letter case.
pub fn similar_version(c: &Connection, id: &str, version: &str) -> Result<Option<(String, String)>> {
    c.query_row(
        "SELECT version, digest FROM tool_versions WHERE tool_id = ?1 AND version = ?2 COLLATE NOCASE",
        [id, version],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// Manifest of the given version, or of the active one if no version is given.
pub fn manifest(c: &Connection, id: &str, version: Option<&str>) -> Result<Option<String>> {
    c.query_row(
        "SELECT manifest FROM tool_versions v WHERE tool_id = ?1 \
         AND version = COALESCE(?2, (SELECT version FROM active_tools a WHERE a.tool_id = v.tool_id))",
        params![id, version],
        |r| r.get(0),
    )
    .optional()
}

pub fn active_manifests(c: &Connection) -> Result<Vec<String>> {
    c.prepare_cached("SELECT manifest FROM tool_versions JOIN active_tools USING (tool_id, version) ORDER BY tool_id")?
        .query_map([], |r| r.get(0))?
        .collect()
}

pub fn activate_tool(c: &Connection, id: &str, version: &str) -> Result<()> {
    c.execute(
        "INSERT INTO active_tools (tool_id, version) VALUES (?1, ?2) \
         ON CONFLICT (tool_id) DO UPDATE SET version = excluded.version",
        [id, version],
    )?;
    Ok(())
}

pub fn tool_settings(c: &Connection, id: &str) -> Result<serde_json::Map<String, serde_json::Value>> {
    let mut statement = c.prepare_cached("SELECT name, value FROM tool_settings WHERE tool_id = ?1")?;
    let rows = statement.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut values = serde_json::Map::new();
    for row in rows {
        let (name, value) = row?;
        values.insert(name, serde_json::from_str(&value).unwrap_or_default());
    }
    Ok(values)
}

/// `null` removes the value: the setting returns to its default.
pub fn set_tool_settings(
    c: &mut Connection,
    id: &str,
    values: &serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    let tx = c.transaction()?;
    for (name, value) in values {
        match value {
            serde_json::Value::Null => {
                tx.execute("DELETE FROM tool_settings WHERE tool_id = ?1 AND name = ?2", [id, name])?
            }
            value => tx.execute(
                "INSERT INTO tool_settings (tool_id, name, value) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (tool_id, name) DO UPDATE SET value = excluded.value",
                [id, name, &value.to_string()],
            )?,
        };
    }
    tx.commit()
}

/// The owner's choice for models, or `None` while `llm.default` of the manifest rules.
pub fn tool_llm(c: &Connection, id: &str) -> Result<Option<bool>> {
    c.query_row("SELECT visible FROM tool_llm WHERE tool_id = ?1", [id], |r| r.get::<_, bool>(0)).optional()
}

/// Every choice, by tool id: `/mcp` reads them once for the whole list.
pub fn all_tool_llm(c: &Connection) -> Result<std::collections::HashMap<String, bool>> {
    c.prepare_cached("SELECT tool_id, visible FROM tool_llm")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)))?
        .collect::<Result<_>>()
}

/// `None` removes the row: the tool is then visible or not as its manifest says.
pub fn set_tool_llm(c: &Connection, id: &str, visible: Option<bool>) -> Result<()> {
    match visible {
        Some(visible) => {
            c.execute(
                "INSERT INTO tool_llm (tool_id, visible) VALUES (?1, ?2) \
                 ON CONFLICT (tool_id) DO UPDATE SET visible = excluded.visible",
                rusqlite::params![id, visible],
            )?;
        }
        None => {
            c.execute("DELETE FROM tool_llm WHERE tool_id = ?1", [id])?;
        }
    }
    Ok(())
}

pub fn deactivate_tool(c: &Connection, id: &str) -> Result<()> {
    c.execute("DELETE FROM active_tools WHERE tool_id = ?1", [id])?;
    Ok(())
}

/// Forget the tool: every version, its settings and the choice for models. The key pinned for its namespace stays, so
/// another author cannot take the name over. `None`: there is no such tool; `Some(n)`: `n` runs of it are not over,
/// and nothing was changed unless that is 0. Finished runs keep their records and files.
pub fn delete_tool(c: &mut Connection, id: &str) -> Result<Option<u64>> {
    let tx = c.transaction()?;
    let known: bool =
        tx.query_row("SELECT EXISTS (SELECT 1 FROM tool_versions WHERE tool_id = ?1)", [id], |r| r.get(0))?;
    if !known {
        return Ok(None);
    }
    let unfinished: u64 = tx.query_row(
        "SELECT COUNT(*) FROM runs WHERE tool_id = ?1 AND status IN ('queued', 'running', 'cancelling')",
        [id],
        |r| Ok(r.get::<_, i64>(0)? as u64),
    )?;
    if unfinished == 0 {
        for table in ["active_tools", "tool_versions", "tool_settings", "tool_llm"] {
            tx.execute(&format!("DELETE FROM {table} WHERE tool_id = ?1"), [id])?;
        }
        tx.commit()?;
    }
    Ok(Some(unfinished))
}

pub fn installed_tools(c: &Connection) -> Result<Vec<InstalledTool>> {
    let rows: Vec<(String, String, bool)> = c
        .prepare_cached(
            "SELECT v.tool_id, v.version, a.version IS NOT NULL FROM tool_versions v \
             LEFT JOIN active_tools a USING (tool_id, version) ORDER BY v.tool_id, v.installed_at",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_>>()?;
    let mut tools: Vec<InstalledTool> = vec![];
    for (tool_id, version, active) in rows {
        if tools.last().is_none_or(|t| t.tool_id != tool_id) {
            tools.push(InstalledTool { tool_id, ..Default::default() });
        }
        let tool = tools.last_mut().expect("just added");
        if active {
            tool.active_version = Some(version.clone());
        }
        tool.versions.push(version);
    }
    Ok(tools)
}

/// A queued or running run, as the forecast needs it.
pub struct Unfinished {
    pub run_id: String,
    pub tool_id: String,
    pub tool_version: String,
    pub input: serde_json::Map<String, serde_json::Value>,
    /// Of its files together.
    pub input_bytes: Option<i64>,
    /// Only of one that runs.
    pub started_at: Option<i64>,
    /// It was started as one that works on the GPU.
    pub gpu: Option<bool>,
    pub progress: Option<f64>,
    /// Why its engine does not start.
    pub wait: Option<String>,
    pub retry_at: Option<i64>,
    pub switch: bool,
    pub batch_id: Option<String>,
    pub pipeline_id: Option<String>,
}

/// An unfinished pipeline with its started steps.
pub type OpenPipeline = (String, verso_api::CreatePipeline, Vec<crate::pipeline::Node>);

/// All that is not over: the runs, the oldest first, and the pipelines this server can read.
pub fn unfinished(c: &mut Connection) -> Result<(Vec<Unfinished>, Vec<OpenPipeline>)> {
    let runs = c
        .prepare_cached(
            "SELECT id, tool_id, tool_version, input, started_at, progress ->> 'value', \
             (SELECT reason FROM waits w WHERE w.tool_id = runs.tool_id AND w.tool_version = runs.tool_version), \
             (SELECT retry_at FROM deferred d WHERE d.run_id = runs.id), \
             EXISTS (SELECT 1 FROM engine_switch s WHERE s.run_id = runs.id), \
             (SELECT batch_id FROM batch_items i WHERE i.run_id = runs.id), \
             (SELECT pipeline_id FROM pipeline_nodes n WHERE n.run_id = runs.id), input_bytes, IIF(started_at IS NULL, NULL, gpu) \
             FROM runs WHERE status IN ('queued', 'running', 'cancelling') ORDER BY seq",
        )?
        .query_map([], |r| {
            Ok(Unfinished {
                run_id: r.get(0)?,
                tool_id: r.get(1)?,
                tool_version: r.get(2)?,
                input: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                started_at: r.get(4)?,
                progress: r.get::<_, Option<f64>>(5).unwrap_or_default(),
                wait: r.get(6)?,
                retry_at: r.get(7)?,
                switch: r.get(8)?,
                batch_id: r.get(9)?,
                pipeline_id: r.get(10)?,
                input_bytes: r.get(11)?,
                gpu: r.get(12)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?;
    let mut pipelines = vec![];
    for (id, definition, _) in active_pipelines(c)? {
        if let Ok(definition) = definition {
            let nodes = pipeline_nodes(c, &id)?;
            pipelines.push((id, definition, nodes));
        }
    }
    Ok((runs, pipelines))
}

/// A run that succeeded, as the forecast compares others with it.
pub struct PastRun {
    pub input: serde_json::Map<String, serde_json::Value>,
    /// Of its files together.
    pub bytes: Option<i64>,
    /// Null for a run of an older server, which did not note it.
    pub gpu: Option<bool>,
    pub ms: i64,
}

/// The latest runs of a tool that succeeded, over any version.
pub fn past_runs(c: &mut Connection, tool_id: &str) -> Result<Vec<PastRun>> {
    c.prepare_cached(
        "SELECT input, input_bytes, gpu, MAX(finished_at - started_at, 0) FROM runs \
         WHERE tool_id = ?1 AND status = 'succeeded' \
         AND started_at IS NOT NULL AND finished_at IS NOT NULL ORDER BY seq DESC LIMIT 100",
    )?
    .query_map([tool_id], |r| {
        let input = serde_json::from_str(&r.get::<_, String>(0)?).unwrap_or_default();
        Ok(PastRun { input, bytes: r.get(1)?, gpu: r.get(2)?, ms: r.get(3)? })
    })?
    .collect()
}

/// The sizes of these files, by the id of an upload or of an artifact.
pub fn file_sizes(c: &mut Connection, ids: &[String]) -> Result<std::collections::HashMap<String, i64>> {
    let mut find = c.prepare_cached(
        "SELECT size FROM uploads WHERE id = ?1 UNION ALL SELECT size FROM artifacts WHERE id = ?1 LIMIT 1",
    )?;
    let mut sizes = std::collections::HashMap::new();
    for id in ids {
        sizes.extend(find.query_row([id], |r| r.get(0)).optional()?.map(|size| (id.clone(), size)));
    }
    Ok(sizes)
}

/// How many milliseconds the start of each engine usually takes: the median of its last starts, as one asked for while
/// the engine runs is over at once.
pub fn engine_starts(c: &mut Connection) -> Result<std::collections::HashMap<String, i64>> {
    let mut latest: std::collections::HashMap<String, Vec<i64>> = Default::default();
    let mut rows = c.prepare_cached(
        "SELECT target, duration_ms FROM (SELECT target, duration_ms, \
         ROW_NUMBER() OVER (PARTITION BY target ORDER BY seq DESC) AS n FROM switches \
         WHERE kind = 'start' AND outcome = 'ok') WHERE n <= 9 ORDER BY duration_ms",
    )?;
    for row in rows.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
        let (engine, ms) = row?;
        latest.entry(engine).or_default().push(ms);
    }
    Ok(latest.into_iter().map(|(engine, times)| (engine, times[times.len() / 2])).collect())
}

/// The chat engine to start again after `run_id` ends, with the preset it runs now. A repeated call for a run that
/// is remembered already keeps the first, so the chat comes back as the owner left it.
#[cfg(test)]
pub fn set_then_start(c: &Connection, run_id: &str, engine: &str, preset: Option<&str>) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO then_start (run_id, engine, preset) VALUES (?1, ?2, ?3)",
        params![run_id, engine, preset],
    )?;
    Ok(())
}

/// This run gives back the chat that is stopped for it.
pub fn gives_chat_back(c: &Connection, run_id: &str) -> Result<()> {
    c.execute("INSERT OR IGNORE INTO chat_back (run_id) VALUES (?1)", [run_id])?;
    Ok(())
}

/// The chat engine is about to stop for the queued runs of these tool versions: those that give it back and may
/// switch engines owe it, whichever of them goes first. The chat comes back when none of them is left. A repeated
/// start stops what runs then, so it replaces what an earlier one that failed wrote.
pub fn owe_chat(c: &Connection, tools: &[(String, String)], engine: &str, preset: Option<&str>) -> Result<()> {
    let sql = "INSERT INTO then_start (run_id, engine, preset) SELECT r.id, ?3, ?4 FROM runs r \
               JOIN chat_back b ON b.run_id = r.id JOIN engine_switch s ON s.run_id = r.id \
               WHERE r.status = 'queued' AND r.tool_id = ?1 AND r.tool_version = ?2 \
               ON CONFLICT (run_id) DO UPDATE SET engine = excluded.engine, preset = excluded.preset WHERE done = 0";
    for (tool_id, version) in tools {
        c.execute(sql, params![tool_id, version, engine, preset])?;
    }
    Ok(())
}

/// The chat that earlier runs stopped and that is not back yet. The next runs take the debt over: their engine would
/// otherwise look like other work, for which the chat stays off.
pub fn owed_chat(c: &Connection) -> Result<Option<(String, Option<String>)>> {
    c.query_row(
        "SELECT t.engine, t.preset FROM then_start t JOIN runs r ON r.id = t.run_id \
         WHERE t.done = 0 AND (r.started_at IS NOT NULL OR EXISTS (SELECT 1 FROM chat_back b WHERE b.run_id = r.id)) \
         ORDER BY t.rowid DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// The start was refused and the chat still runs: the queued runs of these tool versions owe nothing.
pub fn forgive_chat(c: &Connection, tools: &[(String, String)]) -> Result<()> {
    let sql = "DELETE FROM then_start WHERE done = 0 AND run_id IN (SELECT r.id FROM runs r \
               JOIN chat_back b ON b.run_id = r.id WHERE r.status = 'queued' AND r.tool_id = ?1 AND r.tool_version = ?2)";
    for (tool_id, version) in tools {
        c.execute(sql, [tool_id, version])?;
    }
    Ok(())
}

/// A chat a finished run owes back: the engine, the preset it runs, and whether the chat was stopped for it. A step of a
/// pipeline owes the chat from the beginning, so one cancelled before it started never stopped it; a run of a model
/// owes it only since a start that stopped it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwedChat {
    pub run_id: String,
    pub engine: String,
    pub preset: Option<String>,
    pub started: bool,
}

/// The runs that are over and still owe their chat engine back, the oldest run first.
pub fn due_then_starts(c: &Connection) -> Result<Vec<OwedChat>> {
    c.prepare_cached(
        "SELECT t.run_id, t.engine, t.preset, r.started_at IS NOT NULL OR EXISTS (SELECT 1 FROM retries x WHERE x.run_id = r.id) \
         OR EXISTS (SELECT 1 FROM chat_back b WHERE b.run_id = r.id) FROM then_start t JOIN runs r ON r.id = t.run_id \
         WHERE t.done = 0 AND r.status IN ('succeeded', 'failed', 'cancelled') ORDER BY r.seq",
    )?
    .query_map([], |r| {
        Ok(OwedChat {
            run_id: r.get(0)?,
            engine: r.get(1)?,
            preset: r.get(2)?,
            started: r.get(3)?,
        })
    })?
    .collect()
}

/// Whether a finished run still owes its chat engine back: a cheap check before the executor starts the restore at
/// all, which would have nothing to do otherwise. While a pipeline that gives the chat back goes on, whatever its step
/// of the moment is, no chat is owed: the next step would only stop it again.
pub fn owes_chat(c: &Connection) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM then_start t JOIN runs r ON r.id = t.run_id \
         WHERE t.done = 0 AND r.status IN ('succeeded', 'failed', 'cancelled')) \
         AND NOT EXISTS (SELECT 1 FROM pipelines p JOIN pipeline_chat h ON h.pipeline_id = p.id \
             WHERE p.finished_at IS NULL AND p.cancelled_at IS NULL \
             AND json_extract(p.definition, '$.allow_engine_switch') = 1)",
        [],
        |r| r.get(0),
    )
}

/// Those chats have been started again, so they are not owed a second time.
pub fn finish_then_starts(c: &Connection, run_ids: &[String]) -> Result<()> {
    for id in run_ids {
        c.execute("UPDATE then_start SET done = 1 WHERE run_id = ?1", [id])?;
    }
    Ok(())
}

pub fn is_cancelling(c: &Connection, id: &str) -> Result<bool> {
    c.query_row("SELECT status = 'cancelling' FROM runs WHERE id = ?1", [id], |r| r.get(0))
}

pub fn create_batch(c: &mut Connection, name: &str, key: Option<&str>, viewer: &Viewer) -> Outcome<Created<Batch>> {
    let tx = c.transaction()?;
    let scope = viewer.scope("batches");
    if let Some(id) = accept!(known_key(&tx, &scope, key, name)?) {
        return Ok(Ok(Created::Existing(existing(get_batch(&tx, &id)?)?)));
    }
    let id = new_id("bat");
    tx.execute("INSERT INTO batches (id, name, created_at) VALUES (?1, ?2, ?3)", params![id, name, now_ms()])?;
    set_owner(&tx, &id, viewer.owner.as_deref())?;
    save_key(&tx, &scope, key, name, &id)?;
    let batch = existing(get_batch(&tx, &id)?)?;
    tx.commit()?;
    Ok(Ok(Created::New(batch)))
}

/// Add a task to a draft. Its uploads are kept until the draft is started or cancelled.
pub fn add_item(c: &mut Connection, batch_id: &str, task: NewTask, keyed: &Keyed) -> Outcome<Created<BatchItem>> {
    let tx = c.transaction()?;
    let Some(batch) = get_batch_summary(&tx, batch_id)? else { return Ok(Err(Refusal::BatchNotFound)) };
    if let Some(item) = accept!(known_item(&tx, batch_id, keyed)?) {
        return Ok(Ok(Created::Existing(item)));
    }
    match batch.status {
        BatchStatus::Draft => {}
        BatchStatus::Cancelled => return Ok(Err(Refusal::BatchCancelled)),
        _ => return Ok(Err(Refusal::BatchStarted)),
    }
    if batch.progress.total >= MAX_BATCH_ITEMS {
        return Ok(Err(Refusal::BatchFull));
    }
    accept!(check_uploads(&tx, &task.uploads, &keyed.viewer)?);
    let id = new_id("itm");
    tx.execute(
        "INSERT INTO batch_items (id, batch_id, tool_id, input) VALUES (?1, ?2, ?3, ?4)",
        [&id, batch_id, &task.tool_id, &task.input],
    )?;
    for upload in &task.uploads {
        tx.execute("INSERT OR IGNORE INTO item_uploads (item_id, upload_id) VALUES (?1, ?2)", [&id, upload])?;
    }
    save_key(&tx, &item_scope(batch_id), keyed.key.as_deref(), &keyed.request, &id)?;
    tx.commit()?;
    let input = serde_json::from_str(&task.input).unwrap_or_default();
    Ok(Ok(Created::New(BatchItem { item_id: id, tool_id: task.tool_id, input, run: None })))
}

/// Create a run for every item, all or none, owned by the batch's owner. Starting again creates nothing.
/// Uploads were checked against the owner when the items were added; here only that they still exist.
/// `check` validates the input again and returns the task with the tool version pinned to the run.
pub fn start_batch(
    c: &mut Connection,
    batch_id: &str,
    check: impl Fn(&str, &serde_json::Value) -> std::result::Result<(NewTask, String), String>,
) -> Outcome<Batch> {
    let tx = c.transaction()?;
    let Some(batch) = get_batch(&tx, batch_id)? else { return Ok(Err(Refusal::BatchNotFound)) };
    match batch.status {
        BatchStatus::Draft => {}
        BatchStatus::Cancelled => return Ok(Err(Refusal::BatchCancelled)),
        _ => return Ok(Ok(batch)),
    }
    let items = batch.items.unwrap_or_default();
    if items.is_empty() {
        return Ok(Err(Refusal::BatchEmpty));
    }
    let owner = owner_of(&tx, batch_id)?;
    for item in items {
        let (task, version) = match check(&item.tool_id, &item.input) {
            Ok(checked) => checked,
            Err(reason) => return Ok(Err(Refusal::ToolUnavailable(format!("{}: {reason}", item.item_id)))),
        };
        accept!(check_uploads(&tx, &task.uploads, &Viewer::everything())?);
        let run_id = insert_run(&tx, &task, &version, owner.as_deref())?;
        tx.execute("UPDATE batch_items SET run_id = ?2 WHERE id = ?1", [&item.item_id, &run_id])?;
    }
    tx.execute("UPDATE batches SET started_at = ?2 WHERE id = ?1", params![batch_id, now_ms()])?;
    let batch = existing(get_batch(&tx, batch_id)?)?;
    tx.commit()?;
    Ok(Ok(batch))
}

/// A batch made and started at once: a run for every task of one tool version, all or none.
pub fn create_started_batch(
    c: &mut Connection,
    name: &str,
    tasks: &[NewTask],
    tool_version: &str,
    viewer: &Viewer,
) -> Outcome<Batch> {
    if tasks.is_empty() {
        return Ok(Err(Refusal::BatchEmpty));
    }
    if tasks.len() as u64 > MAX_BATCH_ITEMS {
        return Ok(Err(Refusal::BatchFull));
    }
    let tx = c.transaction()?;
    let id = new_id("bat");
    tx.execute(
        "INSERT INTO batches (id, name, created_at, started_at) VALUES (?1, ?2, ?3, ?3)",
        params![id, name, now_ms()],
    )?;
    set_owner(&tx, &id, viewer.owner.as_deref())?;
    for task in tasks {
        accept!(check_uploads(&tx, &task.uploads, viewer)?);
        let run_id = insert_run(&tx, task, tool_version, viewer.owner.as_deref())?;
        tx.execute(
            "INSERT INTO batch_items (id, batch_id, tool_id, input, run_id) VALUES (?1, ?2, ?3, ?4, ?5)",
            [&new_id("itm"), &id, &task.tool_id, &task.input, &run_id],
        )?;
        gives_chat_back(&tx, &run_id)?;
    }
    let batch = existing(get_batch_summary(&tx, &id)?)?;
    tx.commit()?;
    Ok(Ok(batch))
}

/// Why the oldest queued run of a batch waits, if it does and there is a reason.
pub fn batch_wait_reason(c: &Connection, batch_id: &str) -> Result<Option<String>> {
    c.query_row(
        "SELECT w.reason FROM batch_items i JOIN runs r ON r.id = i.run_id \
         JOIN waits w ON w.tool_id = r.tool_id AND w.tool_version = r.tool_version \
         WHERE i.batch_id = ?1 AND r.status = 'queued' ORDER BY i.seq LIMIT 1",
        [batch_id],
        |r| r.get(0),
    )
    .optional()
}

/// Whether a run waits for its engine, and not only behind other runs of it.
pub fn waits_for_engine(c: &Connection, run: &Run) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM waits WHERE tool_id = ?1 AND tool_version = ?2)",
        [&run.tool_id, &run.tool_version],
        |r| r.get(0),
    )
}

/// Cancel a draft or all unfinished runs of a started batch.
pub fn cancel_batch(c: &mut Connection, batch_id: &str) -> Result<Option<Batch>> {
    let tx = c.transaction()?;
    tx.execute(
        "UPDATE batches SET cancelled_at = ?2 WHERE id = ?1 AND started_at IS NULL AND cancelled_at IS NULL",
        params![batch_id, now_ms()],
    )?;
    let runs: Vec<String> = tx
        .prepare("SELECT run_id FROM batch_items WHERE batch_id = ?1 AND run_id IS NOT NULL")?
        .query_map([batch_id], |r| r.get(0))?
        .collect::<Result<_>>()?;
    for run in runs {
        cancel_in(&tx, &run)?;
    }
    let batch = get_batch(&tx, batch_id)?;
    tx.commit()?;
    Ok(batch)
}

const BATCH_QUERY: &str = "SELECT b.seq, b.id, b.name, b.created_at, b.started_at, b.cancelled_at, COUNT(i.id), \
     COUNT(*) FILTER (WHERE r.status = 'queued'), COUNT(*) FILTER (WHERE r.status IN ('running', 'cancelling')), \
     COUNT(*) FILTER (WHERE r.status = 'succeeded'), COUNT(*) FILTER (WHERE r.status = 'failed'), \
     COUNT(*) FILTER (WHERE r.status = 'cancelled') \
     FROM batches b LEFT JOIN batch_items i ON i.batch_id = b.id LEFT JOIN runs r ON r.id = i.run_id";

fn read_batch(r: &Row) -> Result<(i64, Batch)> {
    let count = |i| r.get::<_, i64>(i).map(|n| n as u64);
    let progress = BatchProgress {
        total: count(6)?,
        queued: count(7)?,
        running: count(8)?,
        succeeded: count(9)?,
        failed: count(10)?,
        cancelled: count(11)?,
    };
    let (started, cancelled): (Option<i64>, Option<i64>) = (r.get(4)?, r.get(5)?);
    let status = match (started, cancelled) {
        (None, None) => BatchStatus::Draft,
        (None, Some(_)) => BatchStatus::Cancelled,
        _ if progress.queued + progress.running > 0 => BatchStatus::Active,
        _ => BatchStatus::Finished,
    };
    let batch = Batch {
        batch_id: r.get(1)?,
        name: r.get(2)?,
        status,
        progress,
        created_at: rfc3339(r.get(3)?),
        started_at: started.map(rfc3339),
        items: None,
        estimate: None,
    };
    Ok((r.get(0)?, batch))
}

/// A batch without its items: state and counters.
pub fn get_batch_summary(c: &Connection, id: &str) -> Result<Option<Batch>> {
    let found = c.query_row(&format!("{BATCH_QUERY} WHERE b.id = ?1 GROUP BY b.seq"), [id], read_batch).optional()?;
    Ok(found.map(|(_, batch)| batch))
}

fn load_items(c: &Connection, batch_id: &str) -> Result<Vec<BatchItem>> {
    let rows: Vec<(String, String, String, Option<String>)> = c
        .prepare_cached("SELECT id, tool_id, input, run_id FROM batch_items WHERE batch_id = ?1 ORDER BY seq")?
        .query_map([batch_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_>>()?;
    rows.into_iter()
        .map(|(item_id, tool_id, input, run_id)| {
            let run = run_id.map(|id| get_run_summary(c, &id)).transpose()?.flatten();
            Ok(BatchItem { item_id, tool_id, input: serde_json::from_str(&input).unwrap_or_default(), run })
        })
        .collect()
}

/// A batch with its items.
pub fn get_batch(c: &Connection, id: &str) -> Result<Option<Batch>> {
    let Some(mut batch) = get_batch_summary(c, id)? else { return Ok(None) };
    batch.items = Some(load_items(c, id)?);
    Ok(Some(batch))
}

/// Batches from newest to oldest, without items.
pub fn list_batches(
    c: &Connection,
    viewer: &Viewer,
    before: Option<i64>,
    limit: u32,
) -> Result<(Vec<Batch>, Option<i64>)> {
    let query =
        format!("{BATCH_QUERY} WHERE b.seq < ?1 AND {} GROUP BY b.seq ORDER BY b.seq DESC LIMIT ?2", visible("b"));
    let rows = c
        .prepare_cached(&query)?
        .query_map(params![before.unwrap_or(i64::MAX), limit + 1, viewer.all, viewer.owner], read_batch)?
        .collect::<Result<_>>()?;
    Ok(page(rows, limit))
}

/// One extra row was requested: if it exists, the next page starts after the last row returned.
fn page<T>(mut rows: Vec<(i64, T)>, limit: u32) -> (Vec<T>, Option<i64>) {
    let more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next = if more { rows.last().map(|(seq, _)| *seq) } else { None };
    (rows.into_iter().map(|(_, item)| item).collect(), next)
}

/// A file an earlier pipeline step made, linked into the uploads as the input of the next step.
pub struct LinkedFile {
    pub upload_id: String,
    pub name: String,
    pub size: u64,
    pub owner: Option<String>,
}

/// The pipeline already created with this key by this request, as the client wrote it: a retry gets it even if a tool
/// or the template it was made from has changed or gone since.
pub fn known_pipeline(c: &Connection, keyed: Option<(&str, &str)>, viewer: &Viewer) -> Outcome<Option<Pipeline>> {
    let Some((key, request)) = keyed else { return Ok(Ok(None)) };
    Ok(match known_key(c, &viewer.scope("pipelines"), Some(key), request)? {
        Ok(Some(id)) => Ok(Some(existing(get_pipeline(c, &id)?)?)),
        Ok(None) => Ok(None),
        Err(refusal) => Err(refusal),
    })
}

pub fn create_pipeline(
    c: &mut Connection,
    definition: &verso_api::CreatePipeline,
    uploads: &[String],
    chat: Option<(String, Option<String>)>,
    keyed: Option<(&str, &str)>,
    viewer: &Viewer,
) -> Outcome<Created<Pipeline>> {
    let tx = c.transaction()?;
    if let Some(pipeline) = accept!(known_pipeline(&tx, keyed, viewer)?) {
        return Ok(Ok(Created::Existing(pipeline)));
    }
    accept!(check_uploads(&tx, uploads, viewer)?);
    let id = new_id("pip");
    tx.execute(
        "INSERT INTO pipelines (id, name, definition, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![id, definition.name, serde_json::to_string(definition).unwrap_or_default(), now_ms()],
    )?;
    for upload in uploads {
        tx.execute("INSERT OR IGNORE INTO pipeline_uploads VALUES (?1, ?2)", [&id, upload])?;
    }
    if let Some((engine, preset)) = chat {
        tx.execute("INSERT INTO pipeline_chat VALUES (?1, ?2, ?3)", params![id, engine, preset])?;
    }
    set_owner(&tx, &id, viewer.owner.as_deref())?;
    if let Some((key, request)) = keyed {
        save_key(&tx, &viewer.scope("pipelines"), Some(key), request, &id)?;
    }
    let pipeline = existing(get_pipeline(&tx, &id)?)?;
    tx.commit()?;
    Ok(Ok(Created::New(pipeline)))
}

const PIPELINE_COLUMNS: &str = "seq, id, name, definition, created_at, finished_at, succeeded, cancelled_at";

fn read_pipeline(r: &Row) -> Result<(i64, Pipeline)> {
    let finished: Option<i64> = r.get(5)?;
    let status = match (r.get::<_, Option<i64>>(7)?, finished, r.get::<_, Option<bool>>(6)?) {
        (Some(_), ..) => PipelineStatus::Cancelled,
        (None, None, _) => PipelineStatus::Running,
        (None, Some(_), Some(true)) => PipelineStatus::Succeeded,
        _ => PipelineStatus::Failed,
    };
    let pipeline = Pipeline {
        pipeline_id: r.get(1)?,
        name: r.get(2)?,
        status,
        definition: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
        nodes: None,
        created_at: rfc3339(r.get(4)?),
        finished_at: finished.or(r.get(7)?).map(rfc3339),
        estimate: None,
    };
    Ok((r.get(0)?, pipeline))
}

/// A pipeline with its started steps.
pub fn get_pipeline(c: &Connection, id: &str) -> Result<Option<Pipeline>> {
    let query = format!("SELECT {PIPELINE_COLUMNS} FROM pipelines WHERE id = ?1");
    let Some((_, mut pipeline)) = c.query_row(&query, [id], read_pipeline).optional()? else { return Ok(None) };
    let nodes = load_nodes(c, id, false)?;
    pipeline.nodes = Some(
        nodes
            .into_iter()
            .map(|(n, tool_id)| PipelineNode {
                step_id: n.step_id,
                branch: n.branch,
                tool_id,
                run: n.run,
                error: n.error,
            })
            .collect(),
    );
    Ok(Some(pipeline))
}

/// Pipelines from newest to oldest, without their steps.
pub fn list_pipelines(
    c: &Connection,
    viewer: &Viewer,
    before: Option<i64>,
    limit: u32,
) -> Result<(Vec<Pipeline>, Option<i64>)> {
    let query = format!(
        "SELECT {PIPELINE_COLUMNS} FROM pipelines WHERE seq < ?1 AND {} ORDER BY seq DESC LIMIT ?2",
        visible("pipelines")
    );
    let rows = c
        .prepare_cached(&query)?
        .query_map(params![before.unwrap_or(i64::MAX), limit + 1, viewer.all, viewer.owner], read_pipeline)?
        .collect::<Result<_>>()?;
    Ok(page(rows, limit))
}

/// What a listener of `/events` has to look at: the unfinished runs and pipelines, those it `known` as unfinished, and
/// the ones created since `newest`, which may be over already. Oldest first; with the new value for `newest`.
pub fn activity(
    c: &Connection,
    viewer: &Viewer,
    newest: Option<(i64, i64)>,
    known: &[Vec<String>; 2],
) -> Result<(Activity, (i64, i64))> {
    let last = |table: &str| c.query_row(&format!("SELECT COALESCE(MAX(seq), 0) FROM {table}"), [], |r| r.get(0));
    let now = (last("runs")?, last("pipelines")?);
    let since = newest.unwrap_or(now);
    let [runs, pipelines] = known.each_ref().map(|ids| serde_json::to_string(ids).unwrap_or_default());
    let query = |columns: &str, table: &str, open: &str| {
        format!(
            "SELECT {columns} FROM {table} WHERE ({open} OR seq > ?1 OR id IN (SELECT value FROM json_each(?2))) \
             AND {} ORDER BY seq",
            visible(table)
        )
    };
    let runs = c
        .prepare_cached(&query(RUN_COLUMNS, "runs", "status IN ('queued', 'running', 'cancelling')"))?
        .query_map(params![since.0, runs, viewer.all, viewer.owner], read_run)?
        .map(|row| {
            let (_, mut run) = row?;
            load_artifacts(c, &mut run)?;
            Ok(run)
        })
        .collect::<Result<_>>()?;
    let pipelines = c
        .prepare_cached(&query(PIPELINE_COLUMNS, "pipelines", "(finished_at IS NULL AND cancelled_at IS NULL)"))?
        .query_map(params![since.1, pipelines, viewer.all, viewer.owner], read_pipeline)?
        .map(|row| row.map(|(_, pipeline)| pipeline))
        .collect::<Result<_>>()?;
    Ok((Activity { runs, pipelines }, now))
}

type NodeRow = (String, String, String, Option<String>, Option<String>);

/// Started steps; `full` reads the runs with their results, which the next steps may need.
fn load_nodes(c: &Connection, id: &str, full: bool) -> Result<Vec<(crate::pipeline::Node, String)>> {
    // step, branch, tool, run, error
    let rows: Vec<NodeRow> = c
        .prepare_cached(
            "SELECT step_id, branch, tool_id, run_id, error FROM pipeline_nodes WHERE pipeline_id = ?1 ORDER BY seq",
        )?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<Result<_>>()?;
    rows.into_iter()
        .map(|(step_id, branch, tool_id, run_id, error)| {
            let read = if full { get_run } else { get_run_summary };
            let mut run = run_id.map(|r| read(c, &r)).transpose()?.flatten();
            if let Some(run) = run.as_mut().filter(|run| full && !run.artifacts.is_empty()) {
                let mut lost = c.prepare_cached("SELECT 1 FROM lost_files WHERE run_id = ?1")?;
                if lost.exists([&run.run_id])? {
                    run.artifacts.clear();
                }
            }
            Ok((crate::pipeline::Node { step_id, branch, run, error }, tool_id))
        })
        .collect()
}

pub fn pipeline_nodes(c: &mut Connection, id: &str) -> Result<Vec<crate::pipeline::Node>> {
    Ok(load_nodes(c, id, true)?.into_iter().map(|(n, _)| n).collect())
}

/// An unfinished pipeline: its id, its definition or why this server cannot read it, and its owner.
pub type ActivePipeline = (String, std::result::Result<verso_api::CreatePipeline, String>, Option<String>);

/// Pipelines that are neither finished nor cancelled.
pub fn active_pipelines(c: &mut Connection) -> Result<Vec<ActivePipeline>> {
    c.prepare_cached(
        "SELECT p.id, p.definition, o.device_id FROM pipelines p LEFT JOIN owners o ON o.id = p.id \
         WHERE p.finished_at IS NULL AND p.cancelled_at IS NULL ORDER BY p.seq",
    )?
    .query_map([], |r| {
        Ok((r.get(0)?, serde_json::from_str(&r.get::<_, String>(1)?).map_err(|e| e.to_string()), r.get(2)?))
    })?
    .collect()
}

/// Record a step: its run with the linked files, or why it cannot start. Nothing is added to a cancelled pipeline.
/// Uploads are checked here and not only when the pipeline is created: a reference or a plan may name any. The consent
/// to switch engines is read here too: it may have come while the step was made ready.
/// Returns whether a run was made; without one nothing keeps the linked files.
pub fn add_node(
    c: &mut Connection,
    pipeline_id: &str,
    step_id: &str,
    branch: &str,
    tool_id: &str,
    task: std::result::Result<(NewTask, String, Vec<LinkedFile>), String>,
    owner: Option<&str>,
) -> Result<bool> {
    let tx = c.transaction()?;
    let open: Option<bool> = tx
        .query_row(
            "SELECT COALESCE(json_extract(definition, '$.allow_engine_switch'), 0) FROM pipelines \
             WHERE id = ?1 AND cancelled_at IS NULL AND finished_at IS NULL",
            [pipeline_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(switch) = open else { return Ok(false) };
    // What the device may do now, not at the start. A pipeline of a device that is gone was gone on with by somebody
    // else, who has the right to.
    let device = owner.map(|id| get_device(&tx, id)).transpose()?.flatten();
    let task = match device.and_then(|d| Grants::parse(&d.permissions).ok()) {
        Some(grants) if !grants.can_run(tool_id) => {
            Err(format!("the device that started the pipeline may not run {tool_id} any more"))
        }
        _ => task,
    };
    let (run_id, error) = match task {
        Ok((task, version, linked)) => {
            for file in &linked {
                let upload = Upload {
                    upload_id: file.upload_id.clone(),
                    name: file.name.clone(),
                    size: file.size,
                    expires_at: String::new(),
                };
                // The run holds its inputs while it is unfinished; after that they expire like any upload.
                insert_upload(&tx, &upload, now_ms() + IDEMPOTENCY_TTL_MS, file.owner.as_deref())?;
            }
            match check_uploads(&tx, &task.uploads, &Viewer::of(&tx, owner)?)? {
                Ok(()) => {
                    let run_id = insert_run(&tx, &NewTask { switch, ..task }, &version, owner)?;
                    tx.execute(
                        "INSERT INTO then_start (run_id, engine, preset) \
                         SELECT ?1, engine, preset FROM pipeline_chat WHERE pipeline_id = ?2",
                        [&run_id, pipeline_id],
                    )?;
                    (Some(run_id), None)
                }
                Err(Refusal::UploadMissing(id)) => (None, Some(format!("the upload {id} is gone"))),
                Err(refusal) => (None, Some(format!("{refusal:?}"))),
            }
        }
        Err(error) => (None, Some(error)),
    };
    tx.execute(
        "INSERT INTO pipeline_nodes (pipeline_id, step_id, branch, tool_id, run_id, error) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![pipeline_id, step_id, branch, tool_id, run_id, error],
    )?;
    tx.commit()?;
    Ok(run_id.is_some())
}

pub fn refuse_plan(c: &mut Connection, pipeline_id: &str, step_id: &str, branch: &str, error: &str) -> Result<()> {
    c.execute(
        "UPDATE pipeline_nodes SET error = ?4 WHERE pipeline_id = ?1 AND step_id = ?2 AND branch = ?3",
        params![pipeline_id, step_id, branch, error],
    )?;
    Ok(())
}

pub fn finish_pipeline(c: &mut Connection, id: &str, succeeded: bool) -> Result<()> {
    c.execute(
        "UPDATE pipelines SET finished_at = ?2, succeeded = ?3 WHERE id = ?1 AND finished_at IS NULL",
        params![id, now_ms(), succeeded],
    )?;
    Ok(())
}

/// No more steps start; the unfinished runs are cancelled.
pub fn cancel_pipeline(c: &mut Connection, id: &str) -> Result<Option<Pipeline>> {
    let tx = c.transaction()?;
    cancel_pipeline_in(&tx, id)?;
    let pipeline = get_pipeline(&tx, id)?;
    tx.commit()?;
    Ok(pipeline)
}

fn cancel_pipeline_in(tx: &Connection, id: &str) -> Result<()> {
    tx.execute(
        "UPDATE pipelines SET cancelled_at = ?2 WHERE id = ?1 AND finished_at IS NULL AND cancelled_at IS NULL",
        params![id, now_ms()],
    )?;
    let runs: Vec<String> = tx
        .prepare("SELECT run_id FROM pipeline_nodes WHERE pipeline_id = ?1 AND run_id IS NOT NULL")?
        .query_map([id], |r| r.get(0))?
        .collect::<Result<_>>()?;
    runs.iter().try_for_each(|run| cancel_in(tx, run))
}

/// Go on with a failed or cancelled pipeline: the steps that succeeded stay, the others start again as new runs, with
/// the active versions of their tools. The old runs stay in the history on their own. The consent to switch engines is
/// given anew: the one of the first start may be days old.
pub fn resume_pipeline(c: &mut Connection, id: &str, switch: bool) -> Outcome<Option<Pipeline>> {
    let tx = c.transaction()?;
    let refuse = |why| Ok(Err(Refusal::PipelineNotStopped(why)));
    let Some(pipeline) = get_pipeline(&tx, id)? else { return Ok(Ok(None)) };
    match pipeline.status {
        PipelineStatus::Failed | PipelineStatus::Cancelled => {}
        PipelineStatus::Succeeded => return refuse("The pipeline has succeeded, there is nothing to go on with"),
        _ => return refuse("The pipeline is still running"),
    }
    if pipeline.nodes.iter().flatten().filter_map(|n| n.run.as_ref()).any(|r| !r.status.is_final()) {
        return refuse("Its cancelled steps are still stopping, try again in a moment");
    }
    let text: String = tx.query_row("SELECT definition FROM pipelines WHERE id = ?1", [id], |r| r.get(0))?;
    let Ok(mut definition) = serde_json::from_str::<verso_api::CreatePipeline>(&text) else {
        return refuse("The pipeline was written by another version of the server and cannot be read");
    };
    definition.allow_engine_switch = switch;
    let text = serde_json::to_string(&definition).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
    // A plan whose steps were refused has succeeded as a run, but its node holds the error.
    tx.execute(
        "DELETE FROM pipeline_nodes WHERE pipeline_id = ?1 AND (error IS NOT NULL OR run_id IS NULL \
         OR run_id IN (SELECT id FROM runs WHERE status <> 'succeeded'))",
        [id],
    )?;
    tx.execute(
        "UPDATE pipelines SET definition = ?2, finished_at = NULL, succeeded = NULL, cancelled_at = NULL WHERE id = ?1",
        params![id, text],
    )?;
    let pipeline = get_pipeline(&tx, id)?;
    tx.commit()?;
    Ok(Ok(pipeline))
}

/// The artifacts an unfinished pipeline may still read: the files of its runs, and those its definition or a result of
/// its steps names. A cancelled pipeline starts no more steps.
pub fn artifacts_in_use(c: &Connection) -> Result<HashSet<String>> {
    const OPEN: &str = "p.finished_at IS NULL AND p.cancelled_at IS NULL";
    let mut used: HashSet<String> = c
        .prepare_cached(&format!(
            "SELECT a.id FROM pipelines p JOIN pipeline_nodes n ON n.pipeline_id = p.id \
             JOIN artifacts a ON a.run_id = n.run_id WHERE {OPEN}"
        ))?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_>>()?;
    let mut texts = c.prepare_cached(&format!(
        "SELECT p.definition FROM pipelines p WHERE {OPEN} UNION ALL SELECT r.result FROM pipelines p \
         JOIN pipeline_nodes n ON n.pipeline_id = p.id JOIN runs r ON r.id = n.run_id WHERE {OPEN} AND r.result IS NOT NULL"
    ))?;
    let mut rows = texts.query([])?;
    while let Some(row) = rows.next()? {
        let text = row.get_ref(0)?.as_str()?;
        used.extend(text.match_indices("art_").map(|(at, _)| {
            let id = text[at..].bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
            text[at..at + id].to_owned()
        }));
    }
    Ok(used)
}

/// The runs that were in progress when the server stopped, by what became of them.
#[derive(Debug, PartialEq, Eq)]
pub struct Recovered {
    pub again: Vec<String>,
    pub failed: Vec<String>,
    pub cancelled: Vec<String>,
}

/// After a restart: the outcome of started runs is unknown. The steps of pipelines are started again, the others are
/// not repeated and fail. Queued runs stay in the queue.
pub fn recover(c: &mut Connection) -> Result<Recovered> {
    let tx = c.transaction()?;
    let end = |sql: &str| -> Result<Vec<String>> { tx.prepare(sql)?.query_map([now_ms()], |r| r.get(0))?.collect() };
    let cancelled =
        end("UPDATE runs SET status = 'cancelled', finished_at = ?1 WHERE status = 'cancelling' RETURNING id")?;
    let again: Vec<String> = tx
        .prepare(&format!("SELECT id FROM runs WHERE {RETRIABLE} {STEP_RETRIES}"))?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_>>()?;
    requeue(&tx, &again)?;
    let failed = end("UPDATE runs SET status = 'failed', error_code = 'execution_interrupted', \
         error_message = 'The server stopped while the run was in progress', finished_at = ?1 WHERE status = 'running' \
         RETURNING id")?;
    tx.commit()?;
    Ok(Recovered { again, failed, cancelled })
}

/// Remove expired uploads, except inputs of drafts and unfinished runs, and old keys. Returns IDs of the files to delete.
pub fn expire(c: &mut Connection) -> Result<Vec<String>> {
    let now = now_ms();
    c.execute("DELETE FROM idempotency WHERE created_at < ?1", [now - IDEMPOTENCY_TTL_MS])?;
    c.prepare(
        "DELETE FROM uploads WHERE expires_at <= ?1 AND NOT EXISTS (\
             SELECT 1 FROM run_uploads u JOIN runs r ON r.id = u.run_id \
             WHERE u.upload_id = uploads.id AND r.status IN ('queued', 'running', 'cancelling')) \
         AND NOT EXISTS (\
             SELECT 1 FROM item_uploads u JOIN batch_items i ON i.id = u.item_id JOIN batches b ON b.id = i.batch_id \
             WHERE u.upload_id = uploads.id AND b.started_at IS NULL AND b.cancelled_at IS NULL) \
         AND NOT EXISTS (\
             SELECT 1 FROM pipeline_uploads u JOIN pipelines p ON p.id = u.pipeline_id \
             WHERE u.upload_id = uploads.id AND p.finished_at IS NULL AND p.cancelled_at IS NULL) RETURNING id",
    )?
    .query_map([now], |r| r.get(0))
    .and_then(|ids| ids.collect::<Result<Vec<String>>>())
    .and_then(|ids| {
        c.execute("DELETE FROM owners WHERE id LIKE 'upl\\_%' ESCAPE '\\' AND id NOT IN (SELECT id FROM uploads)", [])?;
        Ok(ids)
    })
}

/// IDs of all known files: anything else in the data directories is left over from an interrupted write.
pub fn known_files(c: &mut Connection) -> Result<Vec<String>> {
    c.prepare("SELECT id FROM uploads UNION ALL SELECT id FROM artifacts")?.query_map([], |r| r.get(0))?.collect()
}

pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::now_v7().simple())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        c
    }

    #[test]
    fn the_order_of_fields_does_not_make_another_request() {
        assert!(same_request(r#"{"a":1,"b":{"c":2,"d":3}}"#, r#"{"b":{"d":3,"c":2},"a":1}"#));
        assert!(!same_request(r#"{"a":1}"#, r#"{"a":2}"#));
        assert!(!same_request("not json", "other"));
    }

    #[test]
    fn purge_removes_only_old_finished_runs() {
        let mut c = conn();
        c.execute_batch(
            "INSERT INTO runs (id, tool_id, tool_version, input, status, created_at, finished_at) VALUES \
             ('a', 't/t', '1', '{}', 'succeeded', 1, 2), ('b', 't/t', '1', '{}', 'succeeded', 1, 2), \
             ('c', 't/t', '1', '{}', 'running', 1, NULL), ('d', 't/t', '1', '{}', 'queued', 1, NULL)",
        )
        .unwrap();
        c.execute(
            "INSERT INTO artifacts (id, run_id, name, size, media_type) VALUES ('art_1', 'b', 'a.png', 4, 'image/png')",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO then_start (run_id, engine) VALUES ('a', 'chat'), ('c', 'chat')", []).unwrap();
        assert_eq!(crate::history::remove(&mut c, "c").unwrap(), crate::history::Removal::Active);

        // Nothing is old enough yet.
        assert_eq!(crate::history::purge_tasks(&mut c, 0).unwrap(), 0);
        let rows: i64 = c.query_row("SELECT COUNT(*) FROM runs", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 4);
        assert_eq!(crate::history::purge_tasks(&mut c, 7).unwrap(), 1);
        assert!(get_run(&c, "a").unwrap().is_none());
        assert!(get_artifact(&c, "art_1").unwrap().is_some());
        let owed = |id: &str| {
            c.query_row("SELECT COUNT(*) FROM then_start WHERE run_id = ?1", [id], |r| r.get::<_, i64>(0)).unwrap()
        };
        assert_eq!(owed("a"), 0, "the chat a removed run owed goes with it");
        assert_eq!(owed("c"), 1, "a run left in the database keeps its own");
        let listed: Vec<String> = list_runs(&c, &Viewer::everything(), None, 10, &RunFilters::default())
            .unwrap()
            .0
            .into_iter()
            .map(|r| r.run_id)
            .collect();
        assert_eq!(listed, ["d", "c"]);
    }

    #[test]
    fn hidden_artifacts_leave_the_gallery_and_stay_downloadable() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let run = run(&mut c);
        c.execute(
            "INSERT INTO artifacts (id, run_id, name, size, media_type, hidden) \
             VALUES ('art_h', ?1, 'a.png', 4, 'image/png', 1), ('art_v', ?1, 'b.png', 4, 'image/png', 0)",
            [&run.run_id],
        )
        .unwrap();
        assert_eq!(get_run(&c, &run.run_id).unwrap().unwrap().artifacts.len(), 2, "the run keeps every artifact");
        assert!(hide_artifact(&mut c, "art_v").unwrap());
        assert!(!hide_artifact(&mut c, "art_v").unwrap());
        assert!(!hide_artifact(&mut c, "art_none").unwrap());
        // Hiding touches the gallery only: the rows stay, so the download still answers.
        assert!(get_artifact(&c, "art_v").unwrap().is_some() && get_artifact(&c, "art_h").unwrap().is_some());
        assert_eq!(get_run(&c, &run.run_id).unwrap().unwrap().artifacts.len(), 2);
    }

    #[test]
    fn pairing_code_works_once_and_expires() {
        let mut c = conn();
        insert_pairing(&c, "h1", "phone", &Grants::role(Role::Client), now_ms() + 60_000, None).unwrap();
        let Redeemed::Device(device) = redeem_pairing(&mut c, "h1", "t1").unwrap() else { panic!("not redeemed") };
        assert_eq!(device.name, "phone");
        assert_eq!(device.permissions, Grants::role(Role::Client).strings());
        assert!(authorize_device(&c, "t1").unwrap().is_some());
        assert!(matches!(redeem_pairing(&mut c, "h1", "t2").unwrap(), Redeemed::Unknown));
        assert!(authorize_device(&c, "t2").unwrap().is_none());

        // An expired code is gone after one try and creates no device.
        c.execute("INSERT INTO pairing_codes VALUES ('h2', 'tablet', '[]', 0, NULL)", []).unwrap();
        assert!(matches!(redeem_pairing(&mut c, "h2", "t3").unwrap(), Redeemed::Expired));
        assert!(matches!(redeem_pairing(&mut c, "h2", "t3").unwrap(), Redeemed::Unknown));
        assert_eq!(list_devices(&c).unwrap().len(), 1);

        insert_pairing(&c, "h3", "laptop", &Grants::all(), now_ms() + 60_000, None).unwrap();
        assert_eq!(delete_pairings(&c).unwrap(), 1);
        assert!(matches!(redeem_pairing(&mut c, "h3", "t4").unwrap(), Redeemed::Unknown));

        // The code of a device ends with the device, and with the permissions it had.
        let code = |c: &Connection, hash: &str| {
            insert_pairing(c, hash, "x", &Grants::all(), now_ms() + 60_000, Some(&device.device_id)).unwrap();
        };
        code(&c, "h4");
        set_permissions(&mut c, &device.device_id, &Grants::role(Role::Client)).unwrap().unwrap();
        assert!(matches!(redeem_pairing(&mut c, "h4", "t5").unwrap(), Redeemed::Unknown));
        code(&c, "h5");
        delete_devices(&mut c, &[&device.device_id]).unwrap();
        assert!(matches!(redeem_pairing(&mut c, "h5", "t6").unwrap(), Redeemed::Unknown));
    }

    #[test]
    fn a_device_goes_with_those_it_added() {
        let mut c = conn();
        let admin = Grants::role(Role::Admin);
        let add = |c: &Connection, name: &str, by: Option<&Device>| {
            insert_device(c, name, &admin, name, by.map(|d| d.device_id.as_str())).unwrap()
        };
        let laptop = add(&c, "laptop", None);
        let phone = add(&c, "phone", None);
        let spare = add(&c, "spare", Some(&laptop));
        assert_eq!(spare.added_by.as_ref(), Some(&laptop.device_id));
        // by a code of the device that the laptop had added
        insert_pairing(&c, "h", "third", &admin, now_ms() + 60_000, Some(&spare.device_id)).unwrap();
        let Redeemed::Device(third) = redeem_pairing(&mut c, "h", "third").unwrap() else { panic!("not redeemed") };
        assert_eq!(third.added_by.as_ref(), Some(&spare.device_id));

        let added = |c: &Connection, d: &Device| -> Vec<String> {
            devices_added_by(c, &d.device_id).unwrap().into_iter().map(|d| d.name).collect()
        };
        assert_eq!(added(&c, &laptop), ["spare", "third"]);
        assert_eq!(added(&c, &spare), ["third"]);
        assert!(added(&c, &phone).is_empty());

        // removed alone, it leaves the one it added with nobody behind it
        delete_devices(&mut c, &[&spare.device_id]).unwrap();
        assert!(authorize_device(&c, "spare").unwrap().is_none());
        assert_eq!(authorize_device(&c, "third").unwrap().unwrap().added_by, None);
        delete_devices(&mut c, &[&laptop.device_id, &third.device_id]).unwrap();
        let left: Vec<String> = list_devices(&c).unwrap().into_iter().map(|d| d.name).collect();
        assert_eq!(left, ["phone"]);
    }

    /// A finished run of `tool_id` that took `ms`, as the executor left it.
    fn timed(c: &Connection, id: &str, tool_id: &str, status: &str, ms: i64) {
        c.execute(
            "INSERT INTO runs (id, tool_id, tool_version, input, status, created_at, started_at, finished_at) \
             VALUES (?1, ?2, '1', '{}', ?3, 0, 1000, ?4)",
            params![id, tool_id, status, 1000 + ms],
        )
        .unwrap();
    }

    #[test]
    fn the_chat_comes_back_after_the_run_that_stopped_it() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let id = run(&mut c).run_id;
        set_then_start(&c, &id, "chat", Some("fast")).unwrap();
        // A repeated call keeps the first, and a run that is not over owes nothing yet.
        set_then_start(&c, &id, "other", None).unwrap();
        assert!(due_then_starts(&c).unwrap().is_empty());
        finish_run(&mut c, &id, &Finished::Succeeded(vec![], None)).unwrap();
        let owed = |run_id: String, engine: &str, preset: Option<&str>, started| OwedChat {
            run_id,
            engine: engine.into(),
            preset: preset.map(Into::into),
            started,
        };
        assert_eq!(due_then_starts(&c).unwrap(), vec![owed(id.clone(), "chat", Some("fast"), false)]);
        finish_then_starts(&c, std::slice::from_ref(&id)).unwrap();
        assert!(due_then_starts(&c).unwrap().is_empty(), "started again, so not owed twice");
        // A cancelled run owes its chat back as well.
        let other = run(&mut c).run_id;
        set_then_start(&c, &other, "chat", None).unwrap();
        cancel_run(&mut c, &other).unwrap();
        assert_eq!(due_then_starts(&c).unwrap(), vec![owed(other.clone(), "chat", None, false)]);
        // A run that had started did stop the chat; one cancelled before it started did not.
        let started = run(&mut c);
        claim_next(&mut c, None, true).unwrap();
        set_then_start(&c, &started.run_id, "chat", None).unwrap();
        finish_run(&mut c, &started.run_id, &Finished::Cancelled).unwrap();
        assert_eq!(
            due_then_starts(&c).unwrap(),
            vec![owed(other.clone(), "chat", None, false), owed(started.run_id.clone(), "chat", None, true)]
        );
        // A run taken out of the database takes the chat it owes with it, so its row is gone while the other keeps
        // its own.
        assert_eq!(crate::history::remove(&mut c, &other).unwrap(), crate::history::Removal::Deleted);
        assert_eq!(due_then_starts(&c).unwrap(), vec![owed(started.run_id.clone(), "chat", None, true)]);
    }

    #[test]
    fn owes_chat_is_true_only_for_a_run_that_owes_one() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let going = run(&mut c);
        assert!(!owes_chat(&c).unwrap(), "no chat owed at all");
        set_then_start(&c, &going.run_id, "chat", None).unwrap();
        assert!(!owes_chat(&c).unwrap(), "a run that is not over owes nothing yet");
        finish_run(&mut c, &going.run_id, &Finished::Succeeded(vec![], None)).unwrap();
        assert!(owes_chat(&c).unwrap(), "a finished run owes its chat back");
        finish_then_starts(&c, std::slice::from_ref(&going.run_id)).unwrap();
        assert!(!owes_chat(&c).unwrap(), "started again, so nothing is owed");
        // A run taken out of the database takes the chat it owes with it.
        let other = run(&mut c);
        set_then_start(&c, &other.run_id, "chat", None).unwrap();
        finish_run(&mut c, &other.run_id, &Finished::Cancelled).unwrap();
        assert!(owes_chat(&c).unwrap());
        assert_eq!(crate::history::remove(&mut c, &other.run_id).unwrap(), crate::history::Removal::Deleted);
        assert!(!owes_chat(&c).unwrap());
    }

    #[test]
    fn llm_visibility_is_a_choice_over_the_manifest_default() {
        let c = conn();
        assert_eq!(tool_llm(&c, "t/t").unwrap(), None, "no row: the manifest rules");
        set_tool_llm(&c, "t/t", Some(false)).unwrap();
        set_tool_llm(&c, "t/other", Some(true)).unwrap();
        assert_eq!(tool_llm(&c, "t/t").unwrap(), Some(false));
        let all = all_tool_llm(&c).unwrap();
        assert_eq!((all.len(), all["t/t"], all["t/other"]), (2, false, true));
        // Reset, and a tool that has no row at all: both are left to the manifest.
        set_tool_llm(&c, "t/t", None).unwrap();
        set_tool_llm(&c, "t/none", None).unwrap();
        assert_eq!(tool_llm(&c, "t/t").unwrap(), None);
        assert_eq!(all_tool_llm(&c).unwrap().len(), 1);
    }

    fn upload(c: &Connection, id: &str, expires_at: i64) {
        let u = Upload { upload_id: id.into(), name: "a.mp4".into(), size: 1, expires_at: String::new() };
        insert_upload(c, &u, expires_at, None).unwrap();
    }

    #[test]
    fn a_run_remembers_the_size_of_its_files() {
        let mut c = conn();
        for (id, size) in [("u1", 300), ("u2", 50)] {
            let u = Upload { upload_id: id.into(), name: "a.mp4".into(), size, expires_at: String::new() };
            insert_upload(&c, &u, 0, None).unwrap();
        }
        let known = file_sizes(&mut c, &["u2".into(), "gone".into()]).unwrap();
        assert_eq!(known, [("u2".to_owned(), 50)].into());
        let create = |uploads: &[&str]| {
            let uploads = uploads.iter().map(|u| u.to_string()).collect();
            let task = NewTask { tool_id: "t/t".into(), input: "{}".into(), uploads, switch: false };
            let id = insert_run(&c, &task, "1.0.0", None).unwrap();
            c.execute(
                "UPDATE runs SET started_at = 1000, finished_at = 3000, status = 'succeeded' WHERE id = ?1",
                [id],
            )
            .unwrap();
        };
        create(&["u1", "u2", "u1"]);
        create(&[]);
        expire(&mut c).unwrap();
        assert!(file_sizes(&mut c, &["u1".into()]).unwrap().is_empty());
        let past: Vec<_> = past_runs(&mut c, "t/t").unwrap().iter().map(|r| (r.bytes, r.ms)).collect();
        assert_eq!(past, [(None, 2000), (Some(350), 2000)]);
    }

    #[test]
    fn an_upload_goes_with_its_owner() {
        let c = conn();
        let u = Upload { upload_id: "upl_1".into(), name: "a.png".into(), size: 1, expires_at: String::new() };
        insert_upload(&c, &u, now_ms() + 60_000, Some("dev_phone")).unwrap();
        let phone = Viewer { owner: Some("dev_phone".into()), all: false };
        assert!(phone.sees(&c, "upl_1").unwrap());
        delete_upload(&c, "upl_1").unwrap();
        assert!(upload_name(&c, "upl_1").unwrap().is_none());
        let left: i64 = c.query_row("SELECT COUNT(*) FROM owners WHERE id = 'upl_1'", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0, "the owner of a removed upload is removed too");
        // An id that is gone already is no error, as in the expiry sweep.
        delete_upload(&c, "upl_1").unwrap();
        delete_upload(&c, "upl_none").unwrap();
    }

    fn task(upload: &str) -> NewTask {
        NewTask {
            tool_id: "t/t".into(),
            input: format!("{{\"video\":\"{upload}\"}}"),
            uploads: vec![upload.into()],
            switch: false,
        }
    }

    fn keyed(upload: &str, key: Option<&str>) -> Keyed {
        Keyed { key: key.map(Into::into), request: upload.into(), viewer: Viewer::everything() }
    }

    fn check(_: &str, input: &serde_json::Value) -> std::result::Result<(NewTask, String), String> {
        Ok((task(input["video"].as_str().unwrap()), "1".into()))
    }

    fn run(c: &mut Connection) -> Run {
        let Ok(Created::New(run)) = create_run(c, task("u1"), "1", &keyed("u1", None)).unwrap() else { panic!() };
        run
    }

    fn batch(c: &mut Connection, items: usize) -> String {
        let Ok(Created::New(batch)) = create_batch(c, "night", None, &Viewer::everything()).unwrap() else { panic!() };
        for _ in 0..items {
            add_item(c, &batch.batch_id, task("u1"), &keyed("u1", None)).unwrap().unwrap();
        }
        batch.batch_id
    }

    fn status(c: &Connection, id: &str) -> RunStatus {
        get_run(c, id).unwrap().unwrap().status
    }

    #[test]
    fn same_key_returns_same_run_even_after_upload_expired() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let Ok(Created::New(first)) = create_run(&mut c, task("u1"), "1", &keyed("u1", Some("k"))).unwrap() else {
            panic!()
        };
        c.execute("DELETE FROM uploads", []).unwrap();
        let Ok(Created::Existing(again)) = create_run(&mut c, task("u1"), "1", &keyed("u1", Some("k"))).unwrap() else {
            panic!()
        };
        assert_eq!(first.run_id, again.run_id);
        assert_eq!(
            create_run(&mut c, task("u2"), "1", &keyed("u2", Some("k"))).unwrap().unwrap_err(),
            Refusal::KeyConflict
        );
        assert!(matches!(
            create_run(&mut c, task("u1"), "1", &keyed("u1", None)).unwrap(),
            Err(Refusal::UploadMissing(_))
        ));
    }

    #[test]
    fn devices_see_only_their_own_unless_allowed_all() {
        let mut c = conn();
        let viewer = |owner: &str, all| Viewer { owner: Some(owner.into()), all };
        let (phone, laptop) = (viewer("dev_phone", false), viewer("dev_laptop", false));
        let mine = |viewer: &Viewer| Keyed { key: Some("k".into()), request: "u1".into(), viewer: viewer.clone() };
        let u = Upload { upload_id: "upl_1".into(), name: "a".into(), size: 1, expires_at: String::new() };
        insert_upload(&c, &u, 0, Some("dev_phone")).unwrap();
        let task =
            || NewTask { tool_id: "t/t".into(), input: "{}".into(), uploads: vec!["upl_1".into()], switch: false };

        // Someone else's upload does not exist for the laptop; the same key is the laptop's own.
        let refused = create_run(&mut c, task(), "1", &mine(&laptop)).unwrap();
        assert!(matches!(refused, Err(Refusal::UploadMissing(_))));
        let Ok(Created::New(run)) = create_run(&mut c, task(), "1", &mine(&phone)).unwrap() else { panic!() };
        assert!(phone.sees(&c, &run.run_id).unwrap() && !laptop.sees(&c, &run.run_id).unwrap());
        let all = &RunFilters::default();
        assert_eq!(list_runs(&c, &phone, None, 10, all).unwrap().0.len(), 1);
        assert!(list_runs(&c, &laptop, None, 10, all).unwrap().0.is_empty());
        assert_eq!(list_runs(&c, &viewer("dev_laptop", true), None, 10, all).unwrap().0.len(), 1);
        let no_upload = || NewTask { uploads: vec![], ..task() };
        let Ok(Created::New(other)) = create_run(&mut c, no_upload(), "1", &mine(&laptop)).unwrap() else { panic!() };
        assert_ne!(other.run_id, run.run_id, "keys of different devices do not meet");

        // The runs of a started batch belong to the batch's owner.
        let Ok(Created::New(batch)) = create_batch(&mut c, "b", None, &phone).unwrap() else { panic!() };
        assert!(list_batches(&c, &laptop, None, 10).unwrap().0.is_empty());
        add_item(&mut c, &batch.batch_id, no_upload(), &mine(&phone)).unwrap().unwrap();
        let started = start_batch(&mut c, &batch.batch_id, |_, _| Ok((no_upload(), "1".into()))).unwrap().unwrap();
        let run_id = started.items.unwrap()[0].run.as_ref().unwrap().run_id.clone();
        assert!(phone.sees(&c, &run_id).unwrap() && !laptop.sees(&c, &run_id).unwrap());
    }

    #[test]
    fn a_step_takes_only_uploads_its_owner_sees() {
        let mut c = conn();
        let narrow =
            insert_device(&c, "phone", &Grants::parse(&["tools.run:*"]).unwrap(), "h1", None).unwrap().device_id;
        let wide = insert_device(&c, "laptop", &Grants::role(Role::Client), "h2", None).unwrap().device_id;
        let u = Upload { upload_id: "upl_1".into(), name: "a".into(), size: 1, expires_at: String::new() };
        insert_upload(&c, &u, now_ms() + 60_000, Some("dev_other")).unwrap();
        // The step as a plan adds it: the pipeline named no upload when it was created.
        for (owner, starts) in [(Some(&narrow), false), (Some(&wide), true), (None, true)] {
            let owner = owner.map(String::as_str);
            let viewer = Viewer::of(&c, owner).unwrap();
            let created = create_pipeline(&mut c, &Default::default(), &[], None, None, &viewer).unwrap();
            let Ok(Created::New(pipeline)) = created else { panic!() };
            let task =
                NewTask { tool_id: "t/t".into(), input: "{}".into(), uploads: vec!["upl_1".into()], switch: false };
            let id = pipeline.pipeline_id;
            add_node(&mut c, &id, "a", "@plan", "t/t", Ok((task, "1".into(), vec![])), owner).unwrap();
            let node = pipeline_nodes(&mut c, &id).unwrap().remove(0);
            assert_eq!((node.run.is_some(), node.error.is_none()), (starts, starts), "{owner:?}: {:?}", node.error);
        }
    }

    #[test]
    fn a_stopped_pipeline_goes_on_from_the_steps_that_did_not_succeed() {
        let mut c = conn();
        let definition = verso_api::CreatePipeline { allow_engine_switch: true, ..Default::default() };
        let created = create_pipeline(&mut c, &definition, &[], None, None, &Viewer::everything()).unwrap();
        let Ok(Created::New(pipeline)) = created else { panic!() };
        let id = pipeline.pipeline_id;
        let add = |c: &mut Connection, step: &str, tool: std::result::Result<(), String>| {
            let task = NewTask { tool_id: "t/t".into(), input: "{}".into(), uploads: vec![], switch: false };
            add_node(c, &id, step, "", "t/t", tool.map(|()| (task, "1".into(), vec![])), None).unwrap();
        };
        let refused = |c: &mut Connection| match resume_pipeline(c, &id, false).unwrap() {
            Err(Refusal::PipelineNotStopped(why)) => why,
            other => panic!("{other:?}"),
        };
        for step in ["done", "failed", "plan", "going"] {
            add(&mut c, step, Ok(()));
        }
        add(&mut c, "wrong", Err("no such field".into()));
        let mut claim = || claim_next(&mut c, None, true).unwrap().unwrap().run_id;
        let (done, failed, plan, _going) = (claim(), claim(), claim(), claim());
        finish_run(&mut c, &done, &Finished::Succeeded(vec![], None)).unwrap();
        let error = RunError { code: "tool_failed".into(), message: "m".into(), summary: None };
        finish_run(&mut c, &failed, &Finished::Failed(error)).unwrap();
        // The plan ran, but the steps it named were refused.
        finish_run(&mut c, &plan, &Finished::Succeeded(vec![], None)).unwrap();
        refuse_plan(&mut c, &id, "plan", "", "a tool that is not allowed").unwrap();
        assert!(refused(&mut c).contains("still running"));
        let going = cancel_pipeline(&mut c, &id).unwrap().unwrap().nodes.unwrap().remove(3).run.unwrap();
        assert!(refused(&mut c).contains("still stopping"));
        finish_run(&mut c, &going.run_id, &Finished::Cancelled).unwrap();

        let resumed = resume_pipeline(&mut c, &id, false).unwrap().unwrap().unwrap();
        assert_eq!((resumed.status, resumed.finished_at), (PipelineStatus::Running, None));
        assert!(!resumed.definition.allow_engine_switch, "an old consent does not count");
        let left: Vec<_> = resumed.nodes.unwrap().into_iter().map(|n| n.step_id).collect();
        assert_eq!(left, ["done"]);
        let old = get_run(&c, &failed).unwrap().unwrap();
        assert_eq!((old.status, old.pipeline_id), (RunStatus::Failed, None), "the old run stays on its own");
        add(&mut c, "failed", Ok(()));
        finish_pipeline(&mut c, &id, true).unwrap();
        assert!(refused(&mut c).contains("has succeeded"));
        assert!(resume_pipeline(&mut c, "pip_none", false).unwrap().unwrap().is_none());
    }

    #[test]
    fn a_step_prepared_while_the_pipeline_changed_follows_the_change() {
        let mut c = conn();
        let definition = verso_api::CreatePipeline {
            steps: vec![verso_api::PipelineStep {
                id: Some("a".into()),
                tool_id: Some("t/t".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let created = create_pipeline(&mut c, &definition, &[], None, None, &Viewer::everything()).unwrap();
        let Ok(Created::New(pipeline)) = created else { panic!() };
        let id = pipeline.pipeline_id;
        let add = |c: &mut Connection| {
            let task = NewTask { tool_id: "t/t".into(), input: "{}".into(), uploads: vec![], switch: false };
            add_node(c, &id, "a", "", "t/t", Ok((task, "1".into(), vec![])), None).unwrap()
        };
        allow_switch_pipeline(&mut c, &id).unwrap();
        assert!(add(&mut c), "the run is made");
        let run = claim_next(&mut c, None, true).unwrap().unwrap();
        assert!(run.allow_engine_switch, "the consent came before the step was written");
        let error = RunError { code: "tool_failed".into(), message: "m".into(), summary: None };
        finish_run(&mut c, &run.run_id, &Finished::Failed(error)).unwrap();
        // Read as failed by the executor, then cancelled and gone on with before that is written.
        cancel_pipeline(&mut c, &id).unwrap();
        assert!(!add(&mut c), "nothing starts in a cancelled pipeline, and its files are the caller's");
        resume_pipeline(&mut c, &id, false).unwrap().unwrap().unwrap();
        assert!(!crate::pipeline::close(&mut c, &id, &definition, false).unwrap());
        assert_eq!(get_pipeline(&c, &id).unwrap().unwrap().status, PipelineStatus::Running);
        assert!(add(&mut c));
        let run = claim_next(&mut c, None, true).unwrap().unwrap();
        finish_run(&mut c, &run.run_id, &Finished::Succeeded(vec![], None)).unwrap();
        assert!(crate::pipeline::close(&mut c, &id, &definition, true).unwrap());
    }

    #[test]
    fn another_file_does_not_take_the_place_of_a_removed_one() {
        let mut c = conn();
        let created = create_pipeline(&mut c, &Default::default(), &[], None, None, &Viewer::everything()).unwrap();
        let Ok(Created::New(pipeline)) = created else { panic!() };
        let file = |id: &str, run_id: &str| Artifact {
            artifact_id: id.into(),
            run_id: run_id.into(),
            name: "a".into(),
            size: 1,
            media_type: "text/plain".into(),
        };
        let mut step = |name: &str| {
            let task = NewTask { tool_id: "t/t".into(), input: "{}".into(), uploads: vec![], switch: false };
            add_node(&mut c, &pipeline.pipeline_id, name, "", "t/t", Ok((task, "1".into(), vec![])), None).unwrap();
            let run = claim_next(&mut c, None, true).unwrap().unwrap().run_id;
            let files = (1..=2).map(|n| file(&format!("art_{name}{n}"), &run)).collect();
            finish_run(&mut c, &run, &Finished::Succeeded(files, None)).unwrap();
            run
        };
        let (first, second) = (step("a"), step("b"));
        delete_artifact(&c, &file("art_a1", &first)).unwrap();
        delete_artifact(&c, &file("art_b2", &second)).unwrap();
        let nodes = pipeline_nodes(&mut c, &pipeline.pipeline_id).unwrap();
        let files: Vec<_> = nodes.iter().map(|n| n.run.as_ref().unwrap().artifacts.len()).collect();
        assert_eq!(files, [0, 1], "a step refers to the first file of a run");
        assert_eq!(get_run(&c, &first).unwrap().unwrap().artifacts.len(), 1, "the run itself shows what is left");
    }

    #[test]
    fn only_the_files_an_unfinished_pipeline_may_read_are_in_use() {
        let mut c = conn();
        let file = |id: &str, run_id: &str| Artifact {
            artifact_id: id.into(),
            run_id: run_id.into(),
            name: "a".into(),
            size: 1,
            media_type: "text/plain".into(),
        };
        let mut open = |named: &str, made: &str, told: &str| {
            let mut definition = verso_api::CreatePipeline { name: named.into(), ..Default::default() };
            definition.input = serde_json::json!({ "photo": { "artifact_id": named } }).as_object().cloned();
            let created = create_pipeline(&mut c, &definition, &[], None, None, &Viewer::everything()).unwrap();
            let Ok(Created::New(pipeline)) = created else { panic!() };
            let id = pipeline.pipeline_id;
            let task = NewTask { tool_id: "t/t".into(), input: "{}".into(), uploads: vec![], switch: false };
            add_node(&mut c, &id, "a", "", "t/t", Ok((task, "1".into(), vec![])), None).unwrap();
            let run = claim_next(&mut c, None, true).unwrap().unwrap().run_id;
            let result = serde_json::json!({ "steps": [{ "input": { "image": { "artifact_id": told } } }] });
            finish_run(&mut c, &run, &Finished::Succeeded(vec![file(made, &run)], Some(result))).unwrap();
            id
        };
        let (first, second) = (open("art_1", "art_2", "art_3"), open("art_4", "art_5", "art_6"));
        let used = |c: &Connection| {
            let mut used: Vec<_> = artifacts_in_use(c).unwrap().into_iter().collect();
            used.sort();
            used.join(" ")
        };
        assert_eq!(used(&c), "art_1 art_2 art_3 art_4 art_5 art_6");
        finish_pipeline(&mut c, &first, false).unwrap();
        assert_eq!(used(&c), "art_4 art_5 art_6");
        cancel_pipeline(&mut c, &second).unwrap();
        assert_eq!(used(&c), "");
    }

    #[test]
    fn a_step_is_started_again_twice_and_another_run_never() {
        let mut c = conn();
        let task = || NewTask { tool_id: "t/t".into(), input: "{}".into(), uploads: vec![], switch: false };
        let step = |c: &mut Connection| {
            let created = create_pipeline(c, &Default::default(), &[], None, None, &Viewer::everything()).unwrap();
            let Ok(Created::New(pipeline)) = created else { panic!() };
            let id = pipeline.pipeline_id;
            add_node(c, &id, "a", "", "t/t", Ok((task(), "1".into(), vec![])), None).unwrap();
            let run = claim_next(c, None, true).unwrap().unwrap();
            (id, run.run_id)
        };
        let view = |c: &Connection, id: &str| get_run(c, id).unwrap().unwrap();
        let (_, id) = step(&mut c);
        assert_eq!(retry_step(&mut c, &id, 60_000).unwrap(), Some(1));
        let back = view(&c, &id);
        assert_eq!((back.status, back.wait_reason.as_deref(), back.retries), (RunStatus::Queued, Some("retrying"), 1));
        assert!(claim_next(&mut c, None, true).unwrap().is_none(), "the service gets its time");
        // Once the time is up, the run waits like any other: for a consent, for one.
        c.execute("UPDATE deferred SET retry_at = 0", []).unwrap();
        set_waits(&mut c, &[("t/t".into(), "1".into(), "engine_switch_needed")]).unwrap();
        assert_eq!(view(&c, &id).wait_reason.as_deref(), Some("engine_switch_needed"));
        set_waits(&mut c, &[]).unwrap();
        assert_eq!(claim_next(&mut c, None, true).unwrap().unwrap().run_id, id);
        // A restart of the server counts as well, and the third failure is the last.
        assert_eq!(recover(&mut c).unwrap().again.len(), 1);
        assert_eq!(claim_next(&mut c, None, true).unwrap().unwrap().retries, 2);
        assert_eq!(retry_step(&mut c, &id, 0).unwrap(), None);
        assert_eq!(recover(&mut c).unwrap().failed, [id.as_str()]);
        assert_eq!(view(&c, &id).error.unwrap().code, "execution_interrupted");

        // Cancelled while it waits for the next try: it had run, so the chat it stopped is still owed.
        let (pipeline, id) = step(&mut c);
        set_then_start(&c, &id, "chat", None).unwrap();
        assert_eq!(retry_step(&mut c, &id, 60_000).unwrap(), Some(1));
        cancel_pipeline(&mut c, &pipeline).unwrap();
        assert_eq!(view(&c, &id).status, RunStatus::Cancelled);
        assert_eq!(due_then_starts(&c).unwrap().iter().map(|owed| owed.started).collect::<Vec<_>>(), [true]);
        // The steps of a cancelled pipeline and the runs outside pipelines are not repeated.
        let (pipeline, id) = step(&mut c);
        cancel_pipeline(&mut c, &pipeline).unwrap();
        assert_eq!(retry_step(&mut c, &id, 0).unwrap(), None);
        upload(&c, "u1", 0);
        let alone = run(&mut c);
        claim_next(&mut c, None, true).unwrap().unwrap();
        assert_eq!(retry_step(&mut c, &alone.run_id, 0).unwrap(), None);
    }

    #[test]
    fn work_of_a_device_follows_its_rights() {
        let mut c = conn();
        let strong = Grants::parse(&["tools.run:*", "station.control"]).unwrap();
        let device = insert_device(&c, "phone", &strong, "h1", None).unwrap().device_id;
        let viewer = Viewer { owner: Some(device.clone()), all: false };
        let start = |c: &mut Connection| {
            let request: verso_api::CreatePipeline = serde_json::from_value(serde_json::json!({
                "steps": [{"id": "a", "tool_id": "t/a"}], "allow_engine_switch": true
            }))
            .unwrap();
            let Created::New(made) = create_pipeline(c, &request, &[], None, None, &viewer).unwrap().unwrap() else {
                panic!("not new")
            };
            made.pipeline_id
        };
        let add = |c: &mut Connection, id: &str, step: &str| {
            let task = NewTask { tool_id: "t/a".into(), input: "{}".into(), uploads: vec![], switch: false };
            add_node(c, id, step, "", "t/a", Ok((task, "1".into(), vec![])), Some(&device)).unwrap()
        };
        let consents = |c: &Connection| -> i64 {
            c.query_row(
                "SELECT (SELECT COUNT(*) FROM engine_switch) + \
                 (SELECT SUM(json_extract(definition, '$.allow_engine_switch')) FROM pipelines)",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        let first = start(&mut c);
        assert!(add(&mut c, &first, "a"));
        assert_eq!(consents(&c), 2);
        // without station.control the consent is gone, the work stays
        set_permissions(&mut c, &device, &Grants::parse(&["tools.run:*"]).unwrap()).unwrap().unwrap();
        assert_eq!(consents(&c), 0);
        assert!(add(&mut c, &first, "b"));
        // without the tool the next step does not start
        set_permissions(&mut c, &device, &Grants::parse(&["chat"]).unwrap()).unwrap().unwrap();
        assert!(!add(&mut c, &first, "c"));
        let nodes = pipeline_nodes(&mut c, &first).unwrap();
        assert!(nodes[2].error.as_ref().unwrap().contains("may not run t/a any more"));
        // without the device all of it ends
        delete_devices(&mut c, &[&device]).unwrap();
        assert_eq!(get_pipeline(&c, &first).unwrap().unwrap().status, PipelineStatus::Cancelled);
        assert!(nodes[..2].iter().all(|n| {
            get_run(&c, &n.run.as_ref().unwrap().run_id).unwrap().unwrap().status == RunStatus::Cancelled
        }));
    }

    #[test]
    fn permissions_are_stored_and_old_devices_keep_their_role() {
        let mut c = conn();
        let narrow = Grants::parse(&["tools.run:media/*"]).unwrap();
        let device = insert_device(&c, "phone", &narrow, "h1", None).unwrap();
        assert_eq!(device.permissions, ["tools.run:media/*"]);
        let changed = set_permissions(&mut c, &device.device_id, &Grants::role(Role::Admin)).unwrap().unwrap();
        assert_eq!(changed.permissions, Grants::role(Role::Admin).strings());
        assert!(set_permissions(&mut c, "dev_none", &narrow).unwrap().is_none());
        c.execute(
            "INSERT INTO devices (id, name, admin, token_hash, created_at) VALUES ('dev_old', 'old', 1, 'h2', 0)",
            [],
        )
        .unwrap();
        assert_eq!(get_device(&c, "dev_old").unwrap().unwrap().permissions, Grants::role(Role::Admin).strings());
        delete_devices(&mut c, &[&device.device_id]).unwrap();
        let left: i64 = c.query_row("SELECT COUNT(*) FROM device_permissions", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn executor_is_notified_even_if_the_client_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let (db, notify) = (Db::open(&dir.path().join("db")).unwrap(), Arc::new(Notify::new()));
        let write = db.call(then_notify(&notify, |_| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            Ok(())
        }));
        // The client disconnected during the write: the handler's future is dropped.
        assert!(tokio::time::timeout(std::time::Duration::from_millis(20), write).await.is_err());
        tokio::time::timeout(std::time::Duration::from_secs(2), notify.notified()).await.expect("the signal was lost");
    }

    #[test]
    fn result_is_returned_only_for_a_single_run() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let id = batch(&mut c, 1);
        start_batch(&mut c, &id, check).unwrap().unwrap();
        let run = claim_next(&mut c, None, true).unwrap().unwrap();
        finish_run(&mut c, &run.run_id, &Finished::Succeeded(vec![], Some(serde_json::json!({"a": 1})))).unwrap();
        assert_eq!(get_run(&c, &run.run_id).unwrap().unwrap().result.unwrap()["a"], 1);
        assert!(list_runs(&c, &Viewer::everything(), None, 10, &RunFilters::default()).unwrap().0[0].result.is_none());
        let items = get_batch(&c, &id).unwrap().unwrap().items.unwrap();
        assert!(items[0].run.as_ref().unwrap().result.is_none());
    }

    #[test]
    fn run_stays_queued_if_it_cannot_be_read() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let id = run(&mut c).run_id;
        c.execute_batch("ALTER TABLE artifacts RENAME TO hidden").unwrap();
        assert!(claim_next(&mut c, None, true).is_err());
        c.execute_batch("ALTER TABLE hidden RENAME TO artifacts").unwrap();
        assert_eq!(claim_next(&mut c, None, true).unwrap().unwrap().run_id, id);
    }

    #[test]
    fn light_and_other_runs_are_claimed_apart() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let first = run(&mut c);
        let light = [format!("{} {}", first.tool_id, first.tool_version)];
        assert!(claim_next(&mut c, Some(&["t/other 1".into()]), true).unwrap().is_none());
        assert_eq!(claim_next(&mut c, Some(&light), true).unwrap().unwrap().run_id, first.run_id);
        let second = run(&mut c);
        assert!(
            claim_next(&mut c, Some(&[]), true).unwrap().is_none(),
            "a run nobody looked at yet waits for the next turn"
        );
        assert_eq!(unfinished(&mut c).unwrap().0.last().unwrap().gpu, None, "it has not started");
        assert_eq!(claim_next(&mut c, None, false).unwrap().unwrap().run_id, second.run_id);
        let gpu: Vec<_> = unfinished(&mut c).unwrap().0.iter().map(|r| r.gpu).collect();
        assert_eq!(gpu, [Some(true), Some(false)]);
        let done = "UPDATE runs SET status = 'succeeded', finished_at = started_at";
        c.execute(done, []).unwrap();
        let gpu: Vec<_> = past_runs(&mut c, &first.tool_id).unwrap().iter().map(|r| r.gpu).collect();
        assert_eq!(gpu, [Some(false), Some(true)], "the latest first");
    }

    #[test]
    fn recovery_fails_started_runs_and_keeps_queued() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let (first, second) = (run(&mut c), run(&mut c));
        assert_eq!(claim_next(&mut c, None, true).unwrap().unwrap().run_id, first.run_id);
        assert_eq!(
            recover(&mut c).unwrap(),
            Recovered { again: vec![], failed: vec![first.run_id.clone()], cancelled: vec![] }
        );
        assert_eq!(get_run(&c, &first.run_id).unwrap().unwrap().error.unwrap().code, "execution_interrupted");
        assert_eq!(claim_next(&mut c, None, true).unwrap().unwrap().run_id, second.run_id);
    }

    #[test]
    fn expired_upload_is_kept_for_pending_runs_and_drafts() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let pending = run(&mut c);
        let draft = batch(&mut c, 1);
        assert!(expire(&mut c).unwrap().is_empty());
        finish_run(&mut c, &pending.run_id, &Finished::Succeeded(vec![], None)).unwrap();
        assert!(expire(&mut c).unwrap().is_empty());
        cancel_batch(&mut c, &draft).unwrap();
        assert_eq!(expire(&mut c).unwrap(), ["u1"]);
    }

    #[test]
    fn activity_is_what_is_open_new_or_was_open() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let ids = |a: &Activity| a.runs.iter().map(|r| r.run_id.clone()).collect::<Vec<_>>();
        let end = |c: &mut Connection, r: &Run| finish_run(c, &r.run_id, &Finished::Succeeded(vec![], None)).unwrap();
        let (all, none) = (Viewer::everything(), Default::default());
        let old = run(&mut c);
        end(&mut c, &old);
        let open = run(&mut c);
        let (first, newest) = activity(&c, &all, None, &none).unwrap();
        assert_eq!(ids(&first), [open.run_id.as_str()], "what was over before is not told");
        // One that came and went between two readings is told, and so is one that ended.
        let quick = run(&mut c);
        end(&mut c, &quick);
        end(&mut c, &open);
        let known = [vec![open.run_id.clone()], vec![]];
        let (next, newest) = activity(&c, &all, Some(newest), &known).unwrap();
        assert_eq!(ids(&next), [open.run_id.as_str(), quick.run_id.as_str()]);
        assert!(activity(&c, &all, Some(newest), &none).unwrap().0.runs.is_empty());
        // Another device's run is not told, even if its id is known.
        let phone = Viewer { owner: Some("dev_phone".into()), all: false };
        let own = run(&mut c);
        run(&mut c);
        set_owner(&c, &own.run_id, Some("dev_phone")).unwrap();
        assert_eq!(ids(&activity(&c, &phone, Some((0, 0)), &known).unwrap().0), [own.run_id.as_str()]);
    }

    #[test]
    fn list_pages_do_not_overlap() {
        let mut c = conn();
        upload(&c, "u1", 0);
        for _ in 0..3 {
            run(&mut c);
            batch(&mut c, 2);
        }
        let all = &RunFilters::default();
        let (first, next) = list_runs(&c, &Viewer::everything(), None, 2, all).unwrap();
        let (second, end) = list_runs(&c, &Viewer::everything(), next, 2, all).unwrap();
        assert_eq!((first.len(), second.len(), end), (2, 1, None));
        assert!(first.iter().all(|r| r.run_id != second[0].run_id));
        let (first, next) = list_batches(&c, &Viewer::everything(), None, 2).unwrap();
        let (second, end) = list_batches(&c, &Viewer::everything(), next, 2).unwrap();
        assert_eq!((first.len(), second.len(), end), (2, 1, None));
        assert_eq!(second[0].progress.total, 2);
    }

    #[test]
    fn run_filters_narrow_the_list() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let batch_id = batch(&mut c, 1);
        start_batch(&mut c, &batch_id, check).unwrap().unwrap();
        let alone = run(&mut c).run_id;
        let batched: String =
            c.query_row("SELECT run_id FROM batch_items WHERE batch_id = ?1", [&batch_id], |r| r.get(0)).unwrap();
        claim_next(&mut c, None, true).unwrap();
        finish_run(&mut c, &batched, &Finished::Succeeded(vec![], None)).unwrap();
        c.execute("UPDATE runs SET tool_id = 't/t2' WHERE id = ?1", [&alone]).unwrap();
        let listed = |filters: RunFilters| {
            let (runs, _) = list_runs(&c, &Viewer::everything(), None, 10, &filters).unwrap();
            runs.into_iter().map(|r| r.run_id).collect::<Vec<_>>()
        };
        let status = |list: Vec<RunStatus>| RunFilters { status: list, ..Default::default() };
        let tool = |tool_id: &str| RunFilters { tool_id: Some(tool_id.into()), ..Default::default() };
        assert_eq!(listed(RunFilters::default()), [alone.clone(), batched.clone()]);
        assert_eq!(listed(tool("t/t")), std::slice::from_ref(&batched));
        assert!(listed(tool("t/none")).is_empty());
        assert_eq!(listed(status(vec![RunStatus::Succeeded])), std::slice::from_ref(&batched));
        assert_eq!(listed(status(vec![RunStatus::Succeeded, RunStatus::Queued])), [alone.clone(), batched.clone()]);
        assert_eq!(listed(RunFilters { batch_id: Some(batch_id), ..Default::default() }), [batched]);
    }

    #[test]
    fn search_finds_every_word_in_any_script() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let mut made = |input: &str| {
            let id = run(&mut c).run_id;
            c.execute("UPDATE runs SET input = ?2 WHERE id = ?1", [&id, input]).unwrap();
            id
        };
        let fox = made(r#"{"prompt": "Рыжая \"Лиса\" in the Snow", "n": 7}"#); // cyrillic-ok
        let list =
            made(r#"{"parts": [{"text": "first"}, {"text": "snow at night"}], "image": {"upload_id": "upl_first9"}}"#);
        let file = made("{}");
        c.execute(
            "INSERT INTO artifacts (id, run_id, name, size, media_type) VALUES ('a1', ?1, 'Snow-Лис.png', 4, 'image/png')", // cyrillic-ok
            [&file],
        )
        .unwrap();
        let find = |q: &str| {
            let search = Search::new(q, [("t/t".to_owned(), "Рисовальщик".to_owned())]); // cyrillic-ok
            let filters = RunFilters { search, ..Default::default() };
            let (runs, _) = list_runs(&c, &Viewer::everything(), None, 10, &filters).unwrap();
            runs.into_iter().map(|r| r.run_id).collect::<Vec<_>>()
        };
        let all = [file.clone(), list.clone(), fox.clone()];
        assert_eq!(find("SNOW"), all);
        assert_eq!(find("лис snow"), [file.clone(), fox.clone()]); // cyrillic-ok
        assert_eq!(find("  \"ЛИСА\"  рыжая "), std::slice::from_ref(&fox)); // cyrillic-ok
        assert_eq!(find("night first"), std::slice::from_ref(&list));
        // the title, the id of the tool and of the run; one word from the text and another from the file
        assert_eq!(find("рисов t/t"), all); // cyrillic-ok
        assert_eq!(find(&fox), std::slice::from_ref(&fox));
        assert_eq!(find("рисов .png"), std::slice::from_ref(&file)); // cyrillic-ok
        // neither the names of the fields nor the ids of the files given, and no pattern of SQL
        for none in ["prompt", "upload_id", "first9", "sn%w", "firstsnow", "snow cat"] {
            assert!(find(none).is_empty(), "{none}");
        }
        assert_eq!(find("  "), all, "blank is no search");
    }

    #[test]
    fn a_search_pages_filters_and_hides_like_the_list() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let ids: Vec<String> = (0..7).map(|_| run(&mut c).run_id).collect();
        for (i, id) in ids.iter().enumerate() {
            let text = if i % 2 == 0 { "red fox" } else { "grey wolf" };
            c.execute("UPDATE runs SET input = json_object('p', ?2), status = 'failed' WHERE id = ?1", [id, text])
                .unwrap();
        }
        let search = |q| RunFilters { search: Search::new(q, []), ..Default::default() };
        let page = |viewer: &Viewer, filters: &RunFilters, before, limit| {
            let (runs, next) = list_runs(&c, viewer, before, limit, filters).unwrap();
            (runs.into_iter().map(|r| r.run_id).collect::<Vec<_>>(), next)
        };
        let all = &Viewer::everything();
        let (first, next) = page(all, &search("fox"), None, 2);
        assert_eq!(first, [ids[6].clone(), ids[4].clone()]);
        let (second, end) = page(all, &search("fox"), next, 2);
        assert_eq!((second, end), (vec![ids[2].clone(), ids[0].clone()], None));
        c.execute("UPDATE runs SET status = 'succeeded' WHERE id = ?1", [&ids[2]]).unwrap();
        let done = RunFilters { status: vec![RunStatus::Succeeded], ..search("fox") };
        assert_eq!(page(all, &done, None, 10).0, std::slice::from_ref(&ids[2]));
        let other = RunFilters { tool_id: Some("t/nope".into()), ..search("fox") };
        assert!(page(all, &other, None, 10).0.is_empty());
        // another device sees only its own, a deleted run is found by nobody
        c.execute("INSERT OR REPLACE INTO owners (id, device_id) VALUES (?1, 'dev_phone')", [&ids[4]]).unwrap();
        assert_eq!(
            page(&Viewer { all: false, owner: Some("dev_phone".into()) }, &search("fox"), None, 10).0,
            std::slice::from_ref(&ids[4])
        );
        c.execute("INSERT INTO removed_runs (run_id) VALUES (?1)", [&ids[4]]).unwrap();
        assert_eq!(page(all, &search("fox"), None, 10).0.len(), 3);
    }

    /// `cargo test --release -- --ignored --nocapture search_speed`: the worst case, a word nothing holds.
    #[test]
    #[ignore = "a measurement"]
    fn search_speed() {
        let c = conn();
        c.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10000) \
             INSERT INTO runs (id, tool_id, tool_version, input, status, created_at) \
             SELECT 'run_' || i, 't/t', '1.0.0', json_object('prompt', replace(printf('%040d', i), '0', 'Snow night ')), \
             'succeeded', i FROM n",
            [],
        )
        .unwrap();
        for q in ["giraffe", "snow"] {
            let filters = RunFilters { search: Search::new(q, []), ..Default::default() };
            let start = std::time::Instant::now();
            let found = list_runs(&c, &Viewer::everything(), None, 40, &filters).unwrap().0.len();
            println!("10000 runs, {q}: {found} found in {:?}", start.elapsed());
        }
    }

    #[test]
    fn filters_and_cursor_paging_agree() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let batch_id = batch(&mut c, 2);
        start_batch(&mut c, &batch_id, check).unwrap().unwrap();
        for _ in 0..3 {
            let other = run(&mut c).run_id;
            c.execute("UPDATE runs SET tool_id = 't/other' WHERE id = ?1", [&other]).unwrap();
        }
        let ids = |runs: Vec<Run>| runs.into_iter().map(|r| r.run_id).collect::<Vec<_>>();
        let tool = RunFilters { tool_id: Some("t/t".into()), ..Default::default() };
        let (all, end) = list_runs(&c, &Viewer::everything(), None, 10, &tool).unwrap();
        assert!(end.is_none());
        let mut cursor: Option<i64> = None;
        let mut pages: Vec<Vec<String>> = vec![];
        loop {
            let (runs, next) = list_runs(&c, &Viewer::everything(), cursor, 1, &tool).unwrap();
            assert!(!runs.is_empty(), "a page that points on holds a run");
            pages.push(ids(runs));
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(pages.concat(), ids(all));
        assert_eq!(pages.len(), 2, "of the five runs only the batch's two match");
        let none = RunFilters { tool_id: Some("t/nope".into()), ..Default::default() };
        let (empty, end) = list_runs(&c, &Viewer::everything(), None, 1, &none).unwrap();
        assert!(empty.is_empty() && end.is_none());
    }

    #[test]
    fn cancelling_depends_on_run_state() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let (first, second) = (run(&mut c), run(&mut c));
        claim_next(&mut c, None, true).unwrap();
        for _ in 0..2 {
            assert_eq!(cancel_run(&mut c, &first.run_id).unwrap().unwrap().status, RunStatus::Cancelling);
            assert_eq!(cancel_run(&mut c, &second.run_id).unwrap().unwrap().status, RunStatus::Cancelled);
        }
        assert!(claim_next(&mut c, None, true).unwrap().is_none());
        recover(&mut c).unwrap();
        assert_eq!(status(&c, &first.run_id), RunStatus::Cancelled);
        let done = run(&mut c);
        finish_run(&mut c, &done.run_id, &Finished::Succeeded(vec![], None)).unwrap();
        assert_eq!(cancel_run(&mut c, &done.run_id).unwrap().unwrap().status, RunStatus::Succeeded);
        assert!(cancel_run(&mut c, "run_none").unwrap().is_none());
    }

    #[test]
    fn a_started_batch_is_made_whole_or_not_at_all() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let phone = Viewer { owner: Some("dev_phone".into()), all: false };
        let refused = create_started_batch(&mut c, "Draw", &[task("u1")], "1", &phone).unwrap().unwrap_err();
        assert!(matches!(refused, Refusal::UploadMissing(_)), "a file the caller does not see");
        let mixed = [task("u1"), task("gone")];
        assert!(create_started_batch(&mut c, "Draw", &mixed, "1", &Viewer::everything()).unwrap().is_err());
        let left: i64 = c
            .query_row("SELECT (SELECT COUNT(*) FROM runs) + (SELECT COUNT(*) FROM batches)", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0, "a refused batch leaves nothing");
        let tasks = (0..3).map(|_| task("u1")).collect::<Vec<_>>();
        let made = create_started_batch(&mut c, "Draw", &tasks, "1", &Viewer::everything()).unwrap().unwrap();
        assert_eq!((made.status, made.progress.total, made.progress.queued), (BatchStatus::Active, 3, 3));
        assert_eq!(batch_wait_reason(&c, &made.batch_id).unwrap(), None);
        set_waits(&mut c, &[("t/t".into(), "1".into(), "engine_switch_needed")]).unwrap();
        assert_eq!(batch_wait_reason(&c, &made.batch_id).unwrap().as_deref(), Some("engine_switch_needed"));
        // Every run owes the chat back, so it does not matter which of them is the one that stopped it; a run of a
        // person beside them, or one that may not stop anything, owes none.
        let own = run(&mut c);
        allow_switch_run(&mut c, &own.run_id).unwrap();
        let tools = [("t/t".to_owned(), "1".to_owned()), (own.tool_id.clone(), own.tool_version.clone())];
        owe_chat(&c, &tools, "llm", Some("small")).unwrap();
        allow_switch_batch(&mut c, &made.batch_id).unwrap();
        let owed = |c: &Connection| c.query_row("SELECT COUNT(*) FROM then_start", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(owed(&c), 0, "without the consent");
        owe_chat(&c, &tools, "llm", Some("small")).unwrap();
        cancel_run(&mut c, &own.run_id).unwrap();
        cancel_batch(&mut c, &made.batch_id).unwrap();
        assert_eq!((owed(&c), due_then_starts(&c).unwrap().len()), (3, 3));
        assert!(due_then_starts(&c).unwrap().iter().all(|chat| chat.started), "their start stopped it already");
        // Another run takes the debt over, a later start knows better what it stops, a refused one stopped nothing.
        assert_eq!(owed_chat(&c).unwrap(), Some(("llm".into(), Some("small".into()))));
        let next = create_started_batch(&mut c, "Draw", &[task("u1")], "1", &Viewer::everything()).unwrap().unwrap();
        allow_switch_batch(&mut c, &next.batch_id).unwrap();
        owe_chat(&c, &tools, "llm", Some("small")).unwrap();
        owe_chat(&c, &tools, "llm", Some("big")).unwrap();
        assert_eq!((owed(&c), owed_chat(&c).unwrap()), (4, Some(("llm".into(), Some("big".into())))));
        forgive_chat(&c, &tools).unwrap();
        assert_eq!(owed(&c), 3, "the runs that are over still owe it");
    }

    #[test]
    fn batch_start_is_atomic_and_repeatable() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let id = batch(&mut c, 2);
        let refused = start_batch(&mut c, &id, |_, _| Err("no ffmpeg".into())).unwrap().unwrap_err();
        assert!(matches!(refused, Refusal::ToolUnavailable(_)));

        // The second item lost its file: the first item's run is not created either.
        upload(&c, "u2", 0);
        add_item(&mut c, &id, task("u2"), &keyed("u2", None)).unwrap().unwrap();
        c.execute("DELETE FROM uploads WHERE id = 'u2'", []).unwrap();
        assert!(matches!(start_batch(&mut c, &id, check).unwrap(), Err(Refusal::UploadMissing(_))));
        assert!(list_runs(&c, &Viewer::everything(), None, 10, &RunFilters::default()).unwrap().0.is_empty());
        assert_eq!(get_batch(&c, &id).unwrap().unwrap().status, BatchStatus::Draft);

        upload(&c, "u2", 0);
        let ids = |b: Batch| b.items.unwrap().into_iter().map(|i| i.run.unwrap().run_id).collect::<Vec<_>>();
        let first = ids(start_batch(&mut c, &id, check).unwrap().unwrap());
        let again = ids(start_batch(&mut c, &id, check).unwrap().unwrap());
        assert_eq!((first.len(), &first), (3, &again));
        assert_eq!(list_runs(&c, &Viewer::everything(), None, 10, &RunFilters::default()).unwrap().0.len(), 3);
        assert_eq!(add_item(&mut c, &id, task("u1"), &keyed("u1", None)).unwrap().unwrap_err(), Refusal::BatchStarted);

        // Outcomes are independent, the order is the order of adding.
        assert_eq!(claim_next(&mut c, None, true).unwrap().unwrap().run_id, first[0]);
        let error = RunError { code: "tool_failed".into(), message: String::new(), summary: None };
        finish_run(&mut c, &first[0], &Finished::Failed(error)).unwrap();
        finish_run(&mut c, &first[1], &Finished::Succeeded(vec![], None)).unwrap();
        assert_eq!(get_batch(&c, &id).unwrap().unwrap().status, BatchStatus::Active);
        let done = cancel_batch(&mut c, &id).unwrap().unwrap();
        assert_eq!(done.status, BatchStatus::Finished);
        assert_eq!((done.progress.failed, done.progress.succeeded, done.progress.cancelled), (1, 1, 1));
    }

    #[test]
    fn empty_and_cancelled_batches_do_not_start() {
        let mut c = conn();
        let id = batch(&mut c, 0);
        assert_eq!(start_batch(&mut c, &id, check).unwrap().unwrap_err(), Refusal::BatchEmpty);
        cancel_batch(&mut c, &id).unwrap();
        assert_eq!(start_batch(&mut c, &id, check).unwrap().unwrap_err(), Refusal::BatchCancelled);
        assert_eq!(start_batch(&mut c, "bat_none", check).unwrap().unwrap_err(), Refusal::BatchNotFound);
    }

    #[test]
    fn item_key_belongs_to_its_batch() {
        let mut c = conn();
        upload(&c, "u1", 0);
        let (one, two) = (batch(&mut c, 0), batch(&mut c, 0));
        let add = |c: &mut Connection, id: &str| add_item(c, id, task("u1"), &keyed("u1", Some("k"))).unwrap().unwrap();
        let Created::New(first) = add(&mut c, &one) else { panic!() };
        assert!(matches!(add(&mut c, &two), Created::New(_)));
        start_batch(&mut c, &one, check).unwrap().unwrap();
        let Created::Existing(again) = add(&mut c, &one) else { panic!() };
        assert_eq!(first.item_id, again.item_id);
    }

    /// One row per journal, at three times: the window falls on `requests.created_at` and on `at`.
    fn journal(c: &Connection) {
        for (id, at) in [("a", 1_000), ("b", 2_000), ("c", 3_000)] {
            c.execute(
                "INSERT INTO requests (id, device_id, images, duration_ms, outcome, created_at) \
                 VALUES (?1, 'dev_phone', 0, 1, 'ok', ?2)",
                params![id, at],
            )
            .unwrap();
            c.execute("INSERT INTO perf (at, cpu) VALUES (?1, 10)", [at]).unwrap();
            c.execute(
                "INSERT INTO switches (id, at, kind, target, actor, duration_ms, outcome) \
                 VALUES (?1, ?2, 'start', 'chat', 'server', 1, 'ok')",
                params![id, at],
            )
            .unwrap();
        }
    }

    #[test]
    fn an_older_database_gets_the_new_columns_and_keeps_its_rows() {
        let c = conn();
        journal(&c);
        c.execute_batch("ALTER TABLE requests DROP COLUMN client; ALTER TABLE requests DROP COLUMN read_ms; ALTER TABLE artifacts DROP COLUMN hidden").unwrap();
        c.execute_batch(SCHEMA).unwrap();
        add_columns(&c).unwrap();
        add_columns(&c).unwrap(); // every start runs it
        let mut c = c;
        let row = NewRequest {
            device_id: None,
            client: Some("pi".into()),
            model: None,
            stream: None,
            images: 0,
            prompt_tokens: None,
            completion_tokens: None,
            speed: crate::chat::Speed { read: Some((3000, 1250.5)), generated: None },
            duration_ms: 1,
            outcome: RequestOutcome::Ok,
            detail: None,
        };
        log_request(&mut c, &row).unwrap();
        let listed = list_requests(&c, None, 10, None, TimeWindow::default()).unwrap().0;
        let clients: Vec<_> = listed.iter().map(|r| r.client.as_deref()).collect();
        assert_eq!(clients, [Some("pi"), None, None, None]);
        let speeds: Vec<_> = listed.iter().map(|r| (r.read_tokens, r.read_ms, r.generated_tokens)).collect();
        assert_eq!(speeds[..2], [(Some(3000), Some(1250.5), None), (None, None, None)]);
        assert!(!hide_artifact(&mut c, "none").unwrap(), "the column is there");
    }

    #[test]
    fn the_time_window_narrows_the_three_journals() {
        let c = conn();
        journal(&c);
        let any = TimeWindow::default();
        let listed = |window: TimeWindow| {
            list_requests(&c, None, 10, None, window).unwrap().0.into_iter().map(|r| r.id).collect::<Vec<_>>()
        };
        assert_eq!(listed(any), ["c", "b", "a"]);
        assert_eq!(listed(TimeWindow { since: Some(2_000), ..any }), ["c", "b"], "`since` counts its own row");
        assert_eq!(listed(TimeWindow { until: Some(2_000), ..any }), ["a"], "`until` does not");
        assert_eq!(listed(TimeWindow { since: Some(2_000), until: Some(3_000) }), ["b"]);
        assert!(listed(TimeWindow { since: Some(4_000), ..any }).is_empty());

        let samples = |window: TimeWindow| list_perf(&c, None, 10, window).unwrap().0.len();
        assert_eq!((samples(any), samples(TimeWindow { since: Some(2_000), ..any })), (3, 2));
        assert_eq!(samples(TimeWindow { until: Some(2_000), ..any }), 1);
        assert_eq!(samples(TimeWindow { since: Some(2_000), until: Some(3_000) }), 1);

        let switches = |window: TimeWindow| {
            list_switches(&c, None, 10, window).unwrap().0.into_iter().map(|s| s.id).collect::<Vec<_>>()
        };
        assert_eq!(switches(any), ["c", "b", "a"]);
        assert_eq!(switches(TimeWindow { since: Some(2_000), ..any }), ["c", "b"]);
        assert_eq!(switches(TimeWindow { until: Some(2_000), ..any }), ["a"]);
        assert_eq!(switches(TimeWindow { since: Some(2_000), until: Some(3_000) }), ["b"]);
    }

    #[test]
    fn a_page_walks_only_the_window() {
        let c = conn();
        journal(&c);
        let window = TimeWindow { since: Some(1_000), until: Some(3_000) };
        let (mut cursor, mut seen) = (None, 0);
        loop {
            let (page, next) = list_perf(&c, cursor, 1, window).unwrap();
            assert_eq!(page.len(), 1);
            seen += 1;
            cursor = next;
            if next.is_none() {
                break;
            }
        }
        assert_eq!(seen, 2, "the row at `until` is out of the window");

        // A window and a device together: both filters, then the page inside them.
        c.execute(
            "INSERT INTO requests (id, device_id, images, duration_ms, outcome, created_at) \
             VALUES ('laptop', 'dev_laptop', 0, 1, 'ok', 2500)",
            [],
        )
        .unwrap();
        let count = |device: &str| list_requests(&c, None, 10, Some(device), window).unwrap().0.len();
        assert_eq!((count("dev_phone"), count("dev_laptop")), (2, 1));
        let (mut cursor, mut seen) = (None, 0);
        loop {
            let (page, next) = list_requests(&c, cursor, 1, Some("dev_phone"), window).unwrap();
            assert_eq!(page.len(), 1);
            seen += 1;
            cursor = next;
            if next.is_none() {
                break;
            }
        }
        assert_eq!(seen, 2, "the cursor stops at the edge of the window");
    }

    #[test]
    fn the_forecast_knows_the_past_of_tools_and_engines() {
        let mut c = conn();
        timed(&c, "a", "t/t", "succeeded", 1_000);
        timed(&c, "b", "t/t", "failed", 900_000);
        timed(&c, "c", "t/t", "succeeded", 3_000);
        timed(&c, "d", "t/other", "succeeded", 7_000);
        timed(&c, "e", "t/t", "succeeded", 5_000);
        c.execute("UPDATE runs SET finished_at = NULL WHERE id = 'e'", []).unwrap();
        let times = |past: Vec<PastRun>| past.into_iter().map(|r| r.ms).collect::<Vec<_>>();
        assert_eq!(times(past_runs(&mut c, "t/t").unwrap()), [3_000, 1_000], "the latest first, only what succeeded");
        assert!(past_runs(&mut c, "t/none").unwrap().is_empty());
        for (id, target, ms, outcome) in [
            ("1", "chat", 200, "ok"),
            ("2", "chat", 27_000, "ok"),
            ("3", "chat", 30_000, "ok"),
            ("4", "gpu", 9, "failed"),
        ] {
            c.execute(
                "INSERT INTO switches (id, at, kind, target, actor, duration_ms, outcome) \
                 VALUES (?1, 0, 'start', ?2, 'queue', ?3, ?4)",
                params![id, target, ms, outcome],
            )
            .unwrap();
        }
        assert_eq!(engine_starts(&mut c).unwrap(), [("chat".to_owned(), 27_000)].into());
    }

    #[test]
    fn clearing_two_journals_leaves_the_third_untouched() {
        let mut c = conn();
        journal(&c);
        let rows = |c: &Connection, table: &str| {
            c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get::<_, i64>(0)).unwrap()
        };
        assert_eq!(
            clear_journals(&mut c, &[Journal::Requests, Journal::Perf]).unwrap(),
            vec![(Journal::Requests, 3), (Journal::Perf, 3)]
        );
        assert_eq!((rows(&c, "requests"), rows(&c, "perf")), (0, 0));
        assert_eq!(rows(&c, "switches"), 3, "the journal not named keeps its rows");
        assert_eq!(clear_journals(&mut c, &[Journal::Switches]).unwrap(), vec![(Journal::Switches, 3)]);
        assert_eq!(rows(&c, "switches"), 0);
    }
}
