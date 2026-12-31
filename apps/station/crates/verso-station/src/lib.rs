//! The server as a library: the API and state are shared by `verso-station` and `verso-mock`.

pub mod chat;
pub(crate) mod chat_loop;
pub mod comfyui;
pub mod db;
pub mod documents;
mod draft;
pub mod events;
pub mod executor;
pub mod files;
mod forecast;
pub mod history;
pub mod http;
pub mod i18n;
pub mod isolation;
pub(crate) mod llm;
mod mcp;
pub mod networks;
mod nvidia;
pub mod pipeline;
pub mod releases;
pub mod restart;
mod schedule;
pub mod station;
pub mod stats;
pub mod templates;
pub mod tls;
pub mod tools;
pub mod updates;
pub mod upgrade;
mod workdir;

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::sync::Notify;

/// A release answers with its plain version. A local build (`VERSO_BUILD` from `dev/update.sh`) is a prerelease of it with
/// the stamp as build metadata, so a client can tell which build answers: `0.0.1-dev+20261217185000.g5fe81d4`.
pub fn version() -> String {
    match option_env!("VERSO_BUILD") {
        Some(build) => format!("{}-dev+{build}", env!("CARGO_PKG_VERSION")),
        None => env!("CARGO_PKG_VERSION").into(),
    }
}

pub struct App {
    pub db: db::Db,
    pub dirs: Dirs,
    pub token: String,
    /// Allows everything the client token does, and managing tools.
    pub admin_token: String,
    /// For tools that work as an HTTP service.
    pub http: reqwest::Client,
    /// Packages are installed one at a time.
    pub install: tokio::sync::Mutex<()>,
    /// Wakes the executor when a run appears in the queue.
    pub wake: Arc<Notify>,
    /// Wakes the executor when a started run is asked to cancel.
    pub cancel: Arc<Notify>,
    /// Changes when a device is revoked, so that its transfers in progress are broken off.
    pub revoked: tokio::sync::watch::Sender<()>,
    /// Set when the server also listens on the network.
    pub https: Option<verso_api::HttpsAccess>,
    /// Addresses `/me` tells devices about: those of `https`, changed by the mock.
    pub addresses: Vec<String>,
    /// `None` if turned off by the administrator.
    pub isolation: Option<isolation::Isolation>,
    /// A run is stopped when less free space than this is left on the disk with the data or a writable directory.
    pub disk_reserve: u64,
    pub engines: Engines,
    /// Changed only on the database thread, together with the pairing codes.
    pub pairing_failures: Arc<std::sync::Mutex<http::PairingFailures>>,
    /// Pairing codes are stored hashed with this key.
    pub pairing_key: String,
    /// The shared sampler behind `/stats`: this machine's sensors, or simulated numbers in the mock.
    pub stats: stats::Hub,
    /// The latest station reading and the change in progress.
    pub station: station::Control,
    /// The private networks (Tailscale and the like) the administrator turned on, and the addresses they serve on.
    pub networks: networks::Networks,
    /// What the `/v1` journal keeps; set from the settings before the server starts serving.
    pub request_log: chat::RequestLog,
    /// How documents in chat requests are read (`--chat-documents`).
    pub documents: documents::Documents,
    /// Journal rows older than this many days are removed; 0 keeps them.
    pub journal_days: i64,
    /// Seconds between readings of the performance journal; 0 turns it off.
    pub perf_every: u64,
    /// Seconds after which a run whose tool said it is busy is tried again.
    pub busy_retry: u64,
    /// How much text the built-in tool `read_file` gives a model at once.
    pub read_limits: ReadLimits,
    /// How fresh a station reading is shared instead of asking the driver again, and how often the driver is asked
    /// while clients listen to `/station/stream` (a change around the server is seen within this time). Runs waiting
    /// for an engine ask again every two and a half of these.
    pub station_poll: std::time::Duration,
    /// How long the runs of one engine may go in a row while an allowed run waits for another; zero for no limit.
    pub engine_turn: std::time::Duration,
    /// The tool processes of running runs, by pid: the load report marks them as Verso's (`GET /api/v1/load`).
    pub run_pids: std::sync::Mutex<std::collections::HashMap<u32, String>>,
    /// When the last chat request through the server began, in Unix milliseconds: an automatic engine update waits
    /// for the chat to be quiet.
    pub chat_seen: std::sync::atomic::AtomicI64,
    /// Requests to the chat being answered now.
    pub chats_open: Arc<std::sync::atomic::AtomicUsize>,
    /// The latest forecast of the queue.
    pub(crate) forecast: forecast::Shared,
    /// The GPU's lane as the executor left it.
    pub(crate) gpu: std::sync::Mutex<forecast::Gpu>,
    /// The ready pipelines of this station (`--pipelines`).
    pub templates: templates::Templates,
    /// Wakes the update loop when the administrator changes the update policy.
    pub updates_wake: Notify,
    /// Notices a new version on the disk; set from main.rs, off in the mock.
    pub restart: restart::Watch,
    /// A newer release of the station, as of the last look (`releases`).
    pub new_version: std::sync::Mutex<Option<verso_api::NewVersion>>,
    /// Installs it, if the administrator allowed that; set from main.rs.
    pub upgrade: upgrade::Upgrade,
    /// The runs that were in progress when the last server stopped and are over now.
    pub interrupted: Vec<String>,
}

/// How much text the built-in tool `read_file` gives a model at once: the default and the largest portion in
/// Unicode characters, and the largest file in bytes. Set from the command line in main.rs.
#[derive(Debug, Clone, Copy)]
pub struct ReadLimits {
    /// The portion a call gets when it names no `max_chars`.
    pub chars: usize,
    /// The largest portion; a larger `max_chars` is lowered to it.
    pub max_chars: usize,
    /// The largest file the tool reads, in bytes; a larger file is refused by its size.
    pub max_bytes: u64,
}

impl Default for ReadLimits {
    fn default() -> Self {
        Self { chars: 6000, max_chars: 20_000, max_bytes: 8 * 1024 * 1024 }
    }
}

/// Engines the administrator runs; the server starts and stops them only through the station's driver.
#[derive(Default)]
pub struct Engines {
    /// The engine behind `/v1`, if chat is set up.
    pub chat: Option<chat::Engine>,
    /// Address of ComfyUI for tools that are its workflows, without a trailing slash.
    pub comfyui: Option<String>,
    /// The program that knows how this machine starts its engines (`--station-driver`).
    pub station: Option<Arc<dyn station::Driver>>,
}

pub struct Dirs {
    pub root: PathBuf,
    pub uploads: PathBuf,
    pub artifacts: PathBuf,
    pub tmp: PathBuf,
    pub tools: PathBuf,
}

impl App {
    /// Open the state in a data directory that only this process uses.
    pub async fn open(
        data: &Path,
        token: String,
        admin_token: String,
        https: Option<verso_api::HttpsAccess>,
        isolation: Option<isolation::Isolation>,
        disk_reserve: u64,
        engines: Engines,
    ) -> Result<Arc<Self>> {
        let dirs = Dirs {
            root: data.to_owned(),
            uploads: data.join("uploads"),
            artifacts: data.join("artifacts"),
            tmp: data.join("tmp"),
            tools: data.join("tools"),
        };
        workdir::remove(&dirs.tmp);
        for dir in [&dirs.uploads, &dirs.artifacts, &dirs.tmp, &dirs.tools] {
            fs::create_dir_all(dir)?;
        }
        let db = db::Db::open(&data.join("verso.db")).context("cannot open the database")?;
        let db::Recovered { again, failed, cancelled } = db.call(db::recover).await?;
        if !again.is_empty() {
            eprintln!("{} interrupted pipeline step(s) start again", again.len());
        }
        if !failed.is_empty() {
            eprintln!("marked {} interrupted run(s) as failed", failed.len());
        }
        remove_orphans(&dirs, db.call(db::known_files).await?)?;
        // For tools with an https address. Fails if a provider is already installed, which is fine.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let http = reqwest::Client::builder()
            .user_agent(concat!("verso-station/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .no_proxy()
            .build()?;
        Ok(Arc::new(Self {
            db,
            dirs,
            token,
            admin_token,
            http,
            install: tokio::sync::Mutex::new(()),
            wake: Arc::default(),
            cancel: Arc::default(),
            revoked: Default::default(),
            addresses: https.as_ref().map(|h| h.urls.clone()).unwrap_or_default(),
            https,
            isolation,
            disk_reserve,
            engines,
            pairing_failures: Default::default(),
            pairing_key: random_token(),
            stats: stats::Hub::new(stats::Source::System),
            station: Default::default(),
            networks: Default::default(),
            request_log: Default::default(),
            documents: Default::default(),
            journal_days: 30,
            perf_every: 0,
            busy_retry: 30,
            read_limits: Default::default(),
            station_poll: std::time::Duration::from_secs(2),
            engine_turn: std::time::Duration::from_secs(3600),
            run_pids: Default::default(),
            chat_seen: Default::default(),
            chats_open: Default::default(),
            forecast: Default::default(),
            gpu: Default::default(),
            templates: Default::default(),
            updates_wake: Notify::new(),
            restart: Default::default(),
            new_version: Default::default(),
            upgrade: Default::default(),
            interrupted: [failed, cancelled].concat(),
        }))
    }
}

impl App {
    /// A write that cancels work. It wakes the started runs to stop, and the executor: a run cancelled in the queue
    /// ends at once, and its pipeline or the chat it owes must not wait for whatever wakes the loop next.
    pub async fn cancel_with<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut rusqlite::Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> rusqlite::Result<T> {
        self.db.call(db::then_notify(&self.wake, db::then_notify_all(&self.cancel, f))).await
    }

    /// The isolation a tool runs in: none if it is off or the administrator trusts the tool.
    pub fn isolation_for(&self, tool_id: &str) -> Option<&isolation::Isolation> {
        self.isolation.as_ref().filter(|i| !i.trusted.contains(tool_id))
    }

    /// The tool runs without the sandbox (`--tool-trust`): managing it needs `tools.trust`.
    pub fn trusts(&self, tool_id: &str) -> bool {
        self.isolation.as_ref().is_some_and(|i| i.trusted.contains(tool_id))
    }
}

/// Once an hour: the expired uploads go, then the journals and the finished tasks the stored policy lets go.
pub async fn janitor(app: Arc<App>) {
    // The command line days, standing in while no policy is stored; copied in, so `app` stays outside.
    let defaults = app.journal_days;
    loop {
        match app.db.call(db::expire).await {
            Ok(ids) => {
                let dir = app.dirs.uploads.clone();
                let remove = move || ids.iter().for_each(|id| drop(fs::remove_file(dir.join(id))));
                let _ = tokio::task::spawn_blocking(remove).await;
            }
            Err(e) => eprintln!("cannot remove expired uploads: {e}"),
        }
        // What is kept comes from the stored policy; 0 days always keeps the journals. A policy that cannot be
        // read stops this round rather than guessing the days the administrator chose.
        match app.db.call(move |c| history::read(c, defaults)).await {
            Err(e) => eprintln!("cannot read the history policy: {e}"),
            Ok(policy) => {
                let journal_days = policy.journal_days;
                let task_days = policy.task_days;
                let file_days = policy.file_days;
                if journal_days > 0 {
                    let cutoff = db::now_ms() - i64::from(journal_days).saturating_mul(86_400_000);
                    match app.db.call(move |c| db::purge_journals(c, cutoff)).await {
                        Ok(0) => {}
                        Ok(removed) => {
                            eprintln!("the journals gave up {removed} rows older than {journal_days} days")
                        }
                        Err(e) => eprintln!("cannot purge the journals: {e}"),
                    }
                }
                // The files go first, so that a run whose files stayed keeps its rows.
                let files = app.dirs.artifacts.clone();
                match app.db.call(move |c| http::purge_files(c, &files, file_days)).await {
                    Ok(0) => {}
                    Ok(removed) => eprintln!("the artifacts gave up {removed} file(s) older than {file_days} days"),
                    Err(e) => eprintln!("cannot remove the old files: {e}"),
                }
                // Finished tasks are swept hourly even when `task_days` is 0: those already marked as removed
                // still go once nothing else refers to them.
                match app.db.call(move |c| history::purge_tasks(c, task_days)).await {
                    Ok(0) => {}
                    Ok(removed) => eprintln!("the finished tasks gave up {removed} rows"),
                    Err(e) => eprintln!("cannot remove finished tasks: {e}"),
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

/// The performance journal: one reading of the machine load every `every`, beside the on-demand `/stats` sampler.
/// The readings are cheap except the amdgpu ones, which wake the GPU; that is why the interval is minutes, not
/// seconds, and why 0 turns the journal off.
pub async fn perf_sampler(app: Arc<App>, every: Duration) {
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        match app.stats.latest().await {
            Some(stats) => {
                if let Err(e) = app.db.call(move |c| db::log_perf(c, &stats)).await {
                    eprintln!("cannot record the load: {e}");
                }
            }
            None => eprintln!("the load sampler stopped; the performance journal has no reading"),
        }
    }
}

/// A file without a database record remains only if the server was stopped between the rename and the write.
fn remove_orphans(dirs: &Dirs, known: Vec<String>) -> Result<()> {
    let known: HashSet<_> = known.into_iter().collect();
    for dir in [&dirs.uploads, &dirs.artifacts] {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if !entry.file_name().to_str().is_some_and(|n| known.contains(n)) {
                // A folder is not the server's: whoever put it there may need it, and the start does not depend on it.
                match entry.file_type()?.is_dir() {
                    true => eprintln!("{} is not a file of the station, left as it is", entry.path().display()),
                    false => fs::remove_file(entry.path())?,
                }
            }
        }
    }
    Ok(())
}

/// Free space for this user on the disk with `path`; `None` where unknown.
#[cfg(unix)]
pub fn free_space(path: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(path).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

#[cfg(not(unix))]
pub fn free_space(_: &Path) -> Option<u64> {
    None
}

/// 244 random bits.
pub fn random_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// Create a file only the owner can access. Fails if it exists. It appears whole or not at all: half a key would keep
/// the server from starting ever after.
pub fn write_private(path: &Path, text: &str) -> Result<()> {
    let write = || -> std::io::Result<()> {
        // Temporary files are created with access for the owner only.
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(path)?;
        Ok(())
    };
    write().with_context(|| format!("cannot create {}", path.display()))
}
