//! verso-station-driver — the station driver for any machine (docs/engines.md, the general station driver). Engines
//! and actions are described in a settings file instead of code: how to start and stop each engine, how to tell it
//! answers, its presets, and the commands of the station's modes. The rules are the driver's own: one engine on the
//! GPU at a time, nothing that runs is stopped without `--yes`, a busy station refuses every change.
//!
//!   verso-station-driver status | load | start ENGINE [--preset P] [--yes] | stop ENGINE [--yes] | action ACTION [--yes]
//!                        | update-check ENGINE | update ENGINE [--yes]
//!   verso-station-driver engine-templates | engine-add TEMPLATE VALUES-JSON | engine-remove ENGINE
//!   verso-station-driver strata ready | up | preset | presets | speed | update-check | update
//!                        commands of an engine that is Strata
//!   verso-station-driver networks   the private networks of this machine (Tailscale), as JSON; reads only
//!   verso-station-driver comfyui update-check FOLDER | update FOLDER PYTHON UNIT PORT [OPTION…]
//!                        updates of a ComfyUI that lives in a folder
//!   verso-station-driver check [FILE]   for the owner of the machine: every problem of the settings, nothing is run
//!
//! Settings: `VERSO_STATION_CONFIG`, else `~/.config/verso/station.json`; the engines added by `engine-add` are in
//! `station-engines.json` beside it, so the owner's file is never rewritten. Exit codes as the driver protocol says:
//! 0 done, 1 failure, 2 usage, 3 refused (the reason is the last line on stderr), 4 unknown engine, preset or action.

mod comfyui;
mod network;
mod strata;
mod templates;

use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::collections::BTreeSet;
use std::io::{Read, Seek, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
#[cfg(target_os = "linux")]
use verso_api::OtherClient;
use verso_api::{
    DriverStatus, Engine, EngineSpeed, EngineState, EngineUpdate, LoadList, LoadProcess, Preset, StationAction,
    StationGroup, Titles,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    engines: Vec<EngineConfig>,
    #[serde(default)]
    actions: Vec<ActionConfig>,
    /// The groups the actions belong to, with their names; the server resolves them for the client's language.
    #[serde(default)]
    groups: Vec<GroupConfig>,
    /// Exits 0 and prints why the station refuses changes now (a task queue holds the GPU); prints nothing or fails —
    /// not busy.
    #[serde(default)]
    busy: Option<Vec<String>>,
    /// Report other programs holding the GPU while no engine of the GPU runs.
    #[serde(default = "yes")]
    gpu_others: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineConfig {
    engine_id: String,
    title: String,
    /// Other language names (`language code → name`); `title` is English.
    #[serde(default)]
    titles: Titles,
    kind: String,
    /// The engine needs the GPU: starting it stops the other GPU engines.
    #[serde(default = "yes")]
    gpu: bool,
    /// Ready to answer: an `http://` address that answers 2xx, or a command that exits 0.
    #[serde(default)]
    ready: Option<Probe>,
    /// Exits 0 while the engine's process exists; with `ready` it tells a starting engine from a stopped one.
    #[serde(default)]
    up: Option<Vec<String>>,
    /// `{preset}` in an argument is replaced by the preset ID; the preset's `env` is added to the environment.
    start: Vec<String>,
    stop: Vec<String>,
    /// What stopping the engine cuts off: the refusal without `--yes` of a stop, of another preset and of an engine
    /// that takes its GPU, so the text names the engine.
    #[serde(default)]
    stop_confirm: Option<String>,
    /// `stop_confirm` in other languages, as `titles`; the refusal on stderr stays English.
    #[serde(default)]
    stop_confirms: Titles,
    /// Exits 0 and prints the running preset ID; without it the driver remembers the preset it started.
    #[serde(default)]
    preset: Option<Vec<String>>,
    /// Prints the last answer as JSON: `tokens_per_second`, `tokens`, and optionally `prompt_tokens`, `read_tokens`,
    /// `read_tokens_per_second`.
    #[serde(default)]
    speed: Option<Vec<String>>,
    #[serde(default)]
    presets: Vec<PresetConfig>,
    /// Prints `presets` as JSON, for an engine that keeps them itself; used when `presets` is empty.
    #[serde(default)]
    presets_from: Option<Vec<String>>,
    /// Command-line substrings that mark a process as this engine's, for the load report (`status` → `load`).
    #[serde(default, rename = "match")]
    matches: Vec<String>,
    /// TCP ports the engine serves on, for the load report: a connection to one of them is a client of the engine.
    /// Without it the port of an `http://` `ready` address is taken, and with a command as `ready` there is none.
    #[serde(default)]
    ports: Option<Vec<u16>>,
    #[serde(default = "start_timeout")]
    start_timeout_seconds: u64,
    /// Prints JSON `{"current": "…", "available": "…" | null, "detail": "…"}`: the installed version and a newer one
    /// to install. Without it the engine is not updated by the station.
    #[serde(default)]
    update_check: Option<Vec<String>>,
    /// Installs the update. It may stop the engine and must leave it as it found it: started again with the same
    /// preset (`VERSO_PRESET`) if it ran (`VERSO_ENGINE_RUNNING=1`). Exit 3 — refused, the reason last on stderr.
    #[serde(default)]
    update: Option<Vec<String>>,
    /// Described in the file of the added engines, not in the owner's settings.
    #[serde(skip)]
    added: bool,
}

/// `station-engines.json`: what `engine-add` wrote, in the form of the settings.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddedEngines {
    engines: Vec<EngineConfig>,
}

#[derive(Deserialize)]
#[serde(untagged, expecting = "expected an http:// address or a command as a list of strings")]
enum Probe {
    Address(String),
    Command(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetConfig {
    preset_id: String,
    title: String,
    #[serde(default)]
    titles: Titles,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    requires_mode: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionConfig {
    action_id: String,
    title: String,
    #[serde(default)]
    titles: Titles,
    #[serde(default)]
    detail: Option<String>,
    /// `detail` in other languages, as `titles`.
    #[serde(default)]
    details: Titles,
    /// Actions of one group exclude each other, such as modes; `active` exits 0 for the current one.
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    active: Option<Vec<String>>,
    run: Vec<String>,
    /// Without `--yes` the action is refused with this question.
    #[serde(default)]
    confirm: Option<String>,
    /// `confirm` in other languages, as `titles`; the refusal on stderr stays English.
    #[serde(default)]
    confirms: Titles,
    /// The action cannot be taken back from a client (power off): clients set it apart.
    #[serde(default)]
    danger: bool,
    /// Stop the running engines first, so that they end cleanly (power off).
    #[serde(default)]
    stop_engines: bool,
}

fn yes() -> bool {
    true
}

/// A named group of actions; see `Config::groups`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupConfig {
    group_id: String,
    title: String,
    #[serde(default)]
    titles: Titles,
}

fn start_timeout() -> u64 {
    300
}

/// The server waits 15 minutes for any change: an update that downloads files, a mode switch, a slow start.
const CHANGE_SECONDS: u64 = 14 * 60;
const UPDATE_CHECK_TIMEOUT: Duration = Duration::from_secs(120);

fn rfc3339_now() -> String {
    jiff::Timestamp::now().round(jiff::Unit::Second).unwrap_or_else(|_| jiff::Timestamp::now()).to_string()
}

/// How a command ended: its exit code (`None` — killed or timed out) and what it printed, both streams together.
struct Output {
    code: Option<i32>,
    text: String,
    timed_out: bool,
}

impl Output {
    fn ok(&self) -> bool {
        self.code == Some(0)
    }
    /// The answer of a command that is a question.
    fn told(&self) -> Told {
        match (self.timed_out, self.ok()) {
            (true, _) => Told::Nothing,
            (_, true) => Told::Yes,
            _ => Told::No,
        }
    }
    /// The answer of a command that changes something: with 3 it refuses, and its last line says why.
    fn done(&self, failed: &str) -> Result<(), Fail> {
        match self.code {
            Some(0) => Ok(()),
            Some(3) => Err(Fail(3, self.last_line().to_owned())),
            _ => Err(Fail(1, format!("{failed}: {}", self.last_line()))),
        }
    }
    fn last_line(&self) -> &str {
        self.text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim()
    }
}

/// What a check says. One that does not answer in time says nothing: a slow machine is not a stopped engine.
#[derive(Clone, Copy, PartialEq)]
enum Told {
    Yes,
    No,
    Nothing,
}

/// The state by the answers to `ready` and `up`, `None` — the engine has no such check.
fn state_by(ready: Option<Told>, up: Option<Told>) -> EngineState {
    match (ready, up) {
        (Some(Told::Yes), _) | (None, Some(Told::Yes)) => EngineState::Running,
        (_, Some(Told::Yes)) => EngineState::Starting,
        (_, Some(Told::Nothing)) | (Some(Told::Nothing), None) => EngineState::Unknown,
        _ => EngineState::Stopped,
    }
}

/// Run a command. Its output goes to a file, not a pipe: an engine it leaves running would otherwise hold the pipe
/// and the driver would wait for it forever.
fn run(argv: &[String], env: &BTreeMap<String, String>, timeout: Duration) -> Output {
    let failed = |text: String| Output { code: None, text, timed_out: false };
    // `~/` is the home folder, as in a shell: settings files are shared between machines
    let home = std::env::var("HOME").unwrap_or_default();
    let argv: Vec<String> =
        argv.iter().map(|a| a.strip_prefix("~/").map_or_else(|| a.clone(), |rest| format!("{home}/{rest}"))).collect();
    let Some((program, args)) = argv.split_first() else { return failed("an empty command".into()) };
    // the driver's own commands work wherever it is installed
    let own = (program == DRIVER).then(|| std::env::current_exe().ok()).flatten();
    let program = &own.map_or_else(|| program.clone(), |p| p.display().to_string());
    let mut file = match tempfile::tempfile() {
        Ok(f) => f,
        Err(e) => return failed(format!("no temporary file: {e}")),
    };
    let (out, err) = match (file.try_clone(), file.try_clone()) {
        (Ok(a), Ok(b)) => (a, b),
        _ => return failed("no temporary file".into()),
    };
    let child = Command::new(program).args(args).envs(env).stdin(Stdio::null()).stdout(out).stderr(err).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return failed(format!("{program}: {e}")),
    };
    let until = Instant::now() + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let mut bytes = vec![];
    let _ = file.rewind().and_then(|()| file.read_to_end(&mut bytes));
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    let timed_out = code.is_none() && Instant::now() >= until;
    if timed_out {
        text.push_str(&format!("\n{program}: no answer within {} s", timeout.as_secs()));
    }
    Output { code, text, timed_out }
}

fn quick(argv: &[String]) -> Output {
    run(argv, &BTreeMap::new(), Duration::from_secs(10))
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

/// GET an `http://` address of this machine or the network: 2xx within the time limit.
fn answers(url: &str, timeout: Duration) -> bool {
    ask(url, timeout).is_some()
}

/// The body of such an answer, up to a megabyte.
fn get(url: &str, timeout: Duration) -> Option<String> {
    let mut rest = String::new();
    ask(url, timeout)?.take(1 << 20).read_to_string(&mut rest).ok()?;
    rest.split_once("\r\n\r\n").map(|(_, body)| body.to_owned())
}

/// The connection after the status line of a 2xx answer.
fn ask(url: &str, timeout: Duration) -> Option<TcpStream> {
    // ponytail: plain HTTP only, engines listen locally; TLS needs an HTTP client crate here.
    let rest = url.strip_prefix("http://")?;
    let (host, path) = rest.split_once('/').map_or((rest, "/".to_owned()), |(h, p)| (h, format!("/{p}")));
    let address = if host.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) {
        host.to_owned()
    } else {
        format!("{host}:80")
    };
    let addr = address.to_socket_addrs().ok()?.next()?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    // one write: a request in pieces may reach a simple server as several reads
    let request = format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut head = [0u8; 12];
    stream.read_exact(&mut head).ok()?;
    (head.starts_with(b"HTTP/1.") && head[9] == b'2').then_some(stream)
}

fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"));
    base.join("verso/station")
}

fn config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("VERSO_STATION_CONFIG") {
        return path.into();
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("verso/station.json")
}

/// The engines added by the driver itself: beside the settings, by the path they are read by and not the one a link
/// leads to.
fn added_path(config: &Path) -> PathBuf {
    config.with_file_name("station-engines.json")
}

fn load(path: &Path) -> Result<Config, String> {
    let text = match std::fs::read_to_string(path) {
        // a new station: nothing is described by hand yet, engines are added
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && std::env::var_os("VERSO_STATION_CONFIG").is_none() => {
            "{}".into()
        }
        read => read.map_err(|e| format!("{}: {e}", path.display()))?,
    };
    let mut config: Config = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let beside = added_path(path);
    match std::fs::read_to_string(&beside) {
        Ok(text) => {
            let more: AddedEngines = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", beside.display()))?;
            for mut e in more.engines {
                // the owner's own description of the same engine wins
                if !config.engines.iter().any(|o| o.engine_id == e.engine_id) {
                    e.added = true;
                    config.engines.push(e);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", beside.display())),
    }
    for e in &config.engines {
        let path = if e.added { &beside } else { path };
        if e.ready.is_none() && e.up.is_none() {
            return Err(format!("{}: engine {} needs `ready` or `up`", path.display(), e.engine_id));
        }
        if matches!(&e.ready, Some(Probe::Address(u)) if !u.starts_with("http://")) {
            return Err(format!("{}: engine {}: `ready` must be an http:// address", path.display(), e.engine_id));
        }
        if e.update.is_some() != e.update_check.is_some() {
            return Err(format!("{}: engine {}: `update` and `update_check` go together", path.display(), e.engine_id));
        }
    }
    // language keys are matched against the Accept-Language tags, which arrive in any case
    for e in &mut config.engines {
        lower_keys(&mut e.titles);
        lower_keys(&mut e.stop_confirms);
        for p in &mut e.presets {
            lower_keys(&mut p.titles);
        }
    }
    for a in &mut config.actions {
        lower_keys(&mut a.titles);
        lower_keys(&mut a.details);
        lower_keys(&mut a.confirms);
    }
    for g in &mut config.groups {
        lower_keys(&mut g.titles);
    }
    Ok(config)
}

/// Every problem of settings that `load` accepted, for `check`. They do not stop `status`: an engine with a typo must
/// not hide the others. Nothing is run; programs are looked up as this process would find them.
fn problems(config: &Config) -> Vec<String> {
    let mut found = vec![];
    let mut ids = |what: String, list: Vec<&str>| {
        for (i, id) in list.iter().enumerate() {
            if !valid_id(id) {
                found.push(format!(
                    "{what} `{id}`: an ID is 1-64 letters, digits, `.`, `_`, `-`, the first a letter or a digit"
                ));
            }
            if list[..i].contains(id) {
                found.push(format!("{what} `{id}` is described twice"));
            }
        }
    };
    ids("engine".into(), config.engines.iter().map(|e| e.engine_id.as_str()).collect());
    ids("action".into(), config.actions.iter().map(|a| a.action_id.as_str()).collect());
    ids("group".into(), config.groups.iter().map(|g| g.group_id.as_str()).collect());
    for e in &config.engines {
        ids(format!("engine {}: preset", e.engine_id), e.presets.iter().map(|p| p.preset_id.as_str()).collect());
    }

    for e in &config.engines {
        let id = &e.engine_id;
        let ready = match &e.ready {
            Some(Probe::Command(c)) => Some(c),
            Some(Probe::Address(url)) => {
                let host = url.trim_start_matches("http://").split('/').next().unwrap_or("");
                let (name, port) = host.rsplit_once(':').unwrap_or((host, "80"));
                if name.is_empty() || !port.parse::<u16>().is_ok_and(|p| p > 0) {
                    found.push(format!("engine {id}: `ready`: no host and port in {url}"));
                }
                None
            }
            None => None,
        };
        let commands = [
            ("ready", ready),
            ("up", e.up.as_ref()),
            ("start", Some(&e.start)),
            ("stop", Some(&e.stop)),
            ("preset", e.preset.as_ref()),
            ("speed", e.speed.as_ref()),
            ("presets_from", e.presets_from.as_ref()),
            ("update_check", e.update_check.as_ref()),
            ("update", e.update.as_ref()),
        ];
        for (field, command) in commands {
            found.extend(command.and_then(|c| bad_command(c)).map(|why| format!("engine {id}: `{field}`: {why}")));
        }
        if e.presets.is_empty() && e.presets_from.is_none() && e.start.iter().any(|a| a.contains("{preset}")) {
            found.push(format!("engine {id}: `start` has {{preset}}, but there are no `presets`"));
        }
        if !(1..=CHANGE_SECONDS).contains(&e.start_timeout_seconds) {
            found.push(format!("engine {id}: `start_timeout_seconds` must be from 1 to {CHANGE_SECONDS}"));
        }
        for p in &e.presets {
            let Some(mode) = &p.requires_mode else { continue };
            let what = format!("engine {id}: preset {}: `requires_mode`", p.preset_id);
            match config.actions.iter().find(|a| &a.action_id == mode) {
                None => found.push(format!("{what}: there is no action `{mode}`")),
                Some(a) if a.active.is_none() => {
                    found.push(format!("{what}: action `{mode}` has no `active`, so the preset never starts"));
                }
                Some(_) => {}
            }
        }
    }
    for a in &config.actions {
        for (field, command) in [("run", Some(&a.run)), ("active", a.active.as_ref())] {
            found.extend(
                command.and_then(|c| bad_command(c)).map(|why| format!("action {}: `{field}`: {why}", a.action_id)),
            );
        }
        if let Some(group) = &a.group
            && !config.groups.iter().any(|g| &g.group_id == group)
        {
            found.push(format!("action {}: group `{group}` has no name in `groups`", a.action_id));
        }
    }
    found.extend(config.busy.as_ref().and_then(|c| bad_command(c)).map(|why| format!("`busy`: {why}")));
    found
}

/// The server's rule for IDs in its paths (`station_id`): others can be seen but never started.
fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Why a command cannot run at all: it is empty or its program is not there.
fn bad_command(argv: &[String]) -> Option<String> {
    let Some(program) = argv.first().filter(|p| !p.is_empty()) else { return Some("the command is empty".into()) };
    find_program(program).is_none().then(|| format!("no program {program}"))
}

/// The program as this process would find it.
fn find_program(program: &str) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    if program == DRIVER {
        std::env::current_exe().ok()
    } else if let Some(rest) = program.strip_prefix("~/") {
        Some(home.join(rest)).filter(|p| executable(p))
    } else if program.contains('/') {
        Some(PathBuf::from(program)).filter(|p| executable(p))
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path).map(|dir| dir.join(program)).find(|p| executable(p))
    }
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file() || path.with_extension("exe").is_file()
    }
}

/// `check`: the problems of the settings, one a line, or what they describe.
fn check(path: &Path) -> Result<String, Fail> {
    let config = load(path).map_err(|e| Fail(1, e))?;
    let found = problems(&config);
    if found.is_empty() {
        let (engines, actions) = (config.engines.len(), config.actions.len());
        return Ok(format!("{}: ok, engines: {engines}, actions: {actions}", path.display()));
    }
    Err(Fail(1, format!("{}:\n  {}", path.display(), found.join("\n  "))))
}

fn lower_keys(titles: &mut Titles) {
    let lowered: Titles = titles.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.clone())).collect();
    *titles = lowered;
}

/// How the settings name this program, wherever it is installed.
const DRIVER: &str = "verso-station-driver";
/// How long the presets an engine keeps itself are used without asking it again; a start always asks.
const PRESETS_KEEP: Duration = Duration::from_secs(60);

/// An engine that should be starting and has had no process for this long is not coming.
const GONE: Duration = if cfg!(test) { Duration::from_secs(1) } else { Duration::from_secs(15) };

struct Driver {
    config: Config,
    state: PathBuf,
}

impl Driver {
    fn state_of(&self, e: &EngineConfig) -> EngineState {
        let ready = e.ready.as_ref().map(|probe| match probe {
            Probe::Address(url) if answers(url, Duration::from_secs(2)) => Told::Yes,
            Probe::Address(_) => Told::No,
            Probe::Command(command) => quick(command).told(),
        });
        let up = || e.up.as_ref().map(|c| quick(c).told());
        // two engines on one port, one at a time: the answer there says nothing about which of them gave it
        match ready {
            Some(Told::Yes) if self.shares_port(e) && up() == Some(Told::No) => EngineState::Stopped,
            Some(Told::Yes) => EngineState::Running,
            _ => state_by(ready, up()),
        }
    }

    /// Wait for an engine whose start has been given. One whose process is gone will not answer: a model that does not
    /// fit into memory ends at once, and its long limit is not waited for.
    fn wait_running(&self, e: &EngineConfig, until: Instant) -> Result<(), String> {
        let mut gone: Option<Instant> = None;
        loop {
            match self.state_of(e) {
                EngineState::Running => return Ok(()),
                EngineState::Stopped if e.up.is_some() => {
                    if gone.get_or_insert_with(Instant::now).elapsed() >= GONE {
                        return Err("stopped right after its start, its own log tells why".into());
                    }
                }
                _ => gone = None,
            }
            if Instant::now() >= until {
                return Err("did not answer in time".into());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn shares_port(&self, e: &EngineConfig) -> bool {
        let ports = ports_of(e);
        self.config.engines.iter().any(|o| o.engine_id != e.engine_id && ports_of(o).iter().any(|p| ports.contains(p)))
    }

    /// Write a file of the state folder; the driver works without it.
    fn keep(&self, file: &Path, text: &str) {
        let _ = std::fs::create_dir_all(&self.state).and_then(|()| std::fs::write(file, text));
    }

    fn remembered(&self, e: &EngineConfig) -> PathBuf {
        self.state.join(format!("{}.preset", e.engine_id))
    }

    fn checked(&self, e: &EngineConfig) -> PathBuf {
        self.state.join(format!("{}.update.json", e.engine_id))
    }

    /// Read the presets of the engines that keep them themselves. The last list is kept: `status` is asked often, and
    /// an engine that does not answer now has not lost its presets. The one to start is always asked.
    fn read_presets(&mut self, starting: Option<&str>) {
        for e in self.config.engines.iter_mut().filter(|e| e.presets.is_empty()) {
            let Some(command) = &e.presets_from else { continue };
            let kept = self.state.join(format!("{}.presets.json", e.engine_id));
            let age = kept.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if starting == Some(e.engine_id.as_str()) || age.is_none_or(|a| a >= PRESETS_KEEP) {
                let out = quick(command);
                if out.ok() && serde_json::from_str::<Vec<PresetConfig>>(&out.text).is_ok() {
                    let _ = std::fs::create_dir_all(&self.state).and_then(|()| std::fs::write(&kept, out.text));
                }
            }
            let text = std::fs::read_to_string(&kept).unwrap_or_default();
            e.presets = serde_json::from_str(&text).unwrap_or_default();
            e.presets.iter_mut().for_each(|p| lower_keys(&mut p.titles));
        }
    }

    /// The last check of an updatable engine, or an empty one before the first; `None` — not updatable.
    fn update_of(&self, e: &EngineConfig) -> Option<EngineUpdate> {
        e.update_check.as_ref()?;
        let text = std::fs::read_to_string(self.checked(e)).unwrap_or_default();
        Some(serde_json::from_str(&text).unwrap_or_default())
    }

    fn preset_of(&self, e: &EngineConfig) -> Option<String> {
        let id = match &e.preset {
            Some(command) => {
                Some(quick(command)).filter(Output::ok).map(|o| o.text.trim().to_owned()).unwrap_or_default()
            }
            None => std::fs::read_to_string(self.remembered(e)).unwrap_or_default().trim().to_owned(),
        };
        (!id.is_empty()).then_some(id)
    }

    /// All engines with their states, checked at once: each check may wait for an answer.
    fn states(&self) -> Vec<EngineState> {
        std::thread::scope(|s| {
            let checks: Vec<_> = self.config.engines.iter().map(|e| s.spawn(|| self.state_of(e))).collect();
            checks.into_iter().map(|c| c.join().unwrap_or(EngineState::Unknown)).collect()
        })
    }

    fn active(&self, action: &ActionConfig) -> bool {
        action.active.as_ref().is_some_and(|c| quick(c).ok())
    }

    fn busy(&self) -> Option<String> {
        // a check that fails says nothing: the commands it guards keep their own rules
        let out = Some(quick(self.config.busy.as_ref()?)).filter(Output::ok)?;
        let reason = out.text.trim();
        (!reason.is_empty()).then(|| reason.to_owned())
    }

    fn status(&self) -> DriverStatus {
        let states = self.states();
        let engines = self
            .config
            .engines
            .iter()
            .zip(&states)
            .map(|(e, &state)| {
                let on = state != EngineState::Stopped;
                let preset = if on { self.preset_of(e) } else { None };
                let detail = preset.as_ref().and_then(|p| e.presets.iter().find(|x| &x.preset_id == p)?.detail.clone());
                let speed = match (&e.speed, state) {
                    (Some(command), EngineState::Running) => {
                        serde_json::from_str::<EngineSpeed>(quick(command).text.trim()).ok()
                    }
                    _ => None,
                };
                Engine {
                    engine_id: e.engine_id.clone(),
                    title: e.title.clone(),
                    titles: e.titles.clone(),
                    kind: e.kind.clone(),
                    state,
                    preset,
                    presets: e
                        .presets
                        .iter()
                        .map(|p| Preset {
                            preset_id: p.preset_id.clone(),
                            title: p.title.clone(),
                            titles: p.titles.clone(),
                            detail: p.detail.clone(),
                            requires_mode: p.requires_mode.clone(),
                        })
                        .collect(),
                    detail,
                    stop_confirm: e.stop_confirm.clone(),
                    stop_confirms: e.stop_confirms.clone(),
                    speed,
                    update: self.update_of(e),
                    address: comfyui_address(e),
                    removable: e.added,
                }
            })
            .collect();
        let gpu_busy = self.config.engines.iter().zip(&states).any(|(e, s)| e.gpu && *s != EngineState::Stopped);
        DriverStatus {
            engines,
            actions: self
                .config
                .actions
                .iter()
                .map(|a| StationAction {
                    action_id: a.action_id.clone(),
                    title: a.title.clone(),
                    titles: a.titles.clone(),
                    detail: a.detail.clone(),
                    details: a.details.clone(),
                    confirm: a.confirm.clone(),
                    confirms: a.confirms.clone(),
                    danger: a.danger,
                    group: a.group.clone(),
                    active: self.active(a),
                })
                .collect(),
            groups: self
                .config
                .groups
                .iter()
                .map(|g| StationGroup {
                    group_id: g.group_id.clone(),
                    title: g.title.clone(),
                    titles: g.titles.clone(),
                })
                .collect(),
            busy: self.busy(),
            gpu_others: if self.config.gpu_others && !gpu_busy { gpu_holders() } else { vec![] },
            // the load is its own call (`load`): `status` is polled often, the load costs a measurement window
            load: None,
        }
    }

    fn engine(&self, id: &str) -> Result<&EngineConfig, Fail> {
        self.config.engines.iter().find(|e| e.engine_id == id).ok_or_else(|| Fail(4, format!("unknown engine: {id}")))
    }

    fn not_busy(&self) -> Result<(), Fail> {
        match self.busy() {
            Some(reason) => Err(Fail(3, reason)),
            None => Ok(()),
        }
    }

    fn stop_engine(&self, e: &EngineConfig) -> Result<(), Fail> {
        let out = run(&e.stop, &BTreeMap::new(), Duration::from_secs(120));
        strata::forget();
        if !out.ok() {
            return Err(Fail(1, format!("{} did not stop: {}", e.title, out.last_line())));
        }
        let _ = std::fs::remove_file(self.remembered(e));
        Ok(())
    }

    fn start(&self, id: &str, preset: Option<&str>, yes: bool) -> Result<String, Fail> {
        self.not_busy()?;
        let e = self.engine(id)?;
        let states = self.states();
        let state = |e: &EngineConfig| {
            let i = self.config.engines.iter().position(|x| x.engine_id == e.engine_id).unwrap();
            states[i]
        };
        let on = state(e) != EngineState::Stopped;
        let current = if on { self.preset_of(e) } else { None };
        // no preset: a running engine stays as it is, a stopped one takes the first preset
        let wanted = match preset {
            Some(p) => Some(
                e.presets
                    .iter()
                    .find(|x| x.preset_id == p)
                    .ok_or_else(|| Fail(4, format!("unknown preset of {id}: {p}")))?,
            ),
            None if on => return Ok(format!("{} is already running", e.title)),
            None => e.presets.first(),
        };
        if let Some(mode) = wanted.and_then(|p| p.requires_mode.as_deref()) {
            let action = self.config.actions.iter().find(|a| a.action_id == mode);
            if !action.is_some_and(|a| self.active(a)) {
                let title = action.map_or(mode, |a| a.title.as_str());
                let preset = &wanted.unwrap().title;
                return Err(Fail(
                    3,
                    format!("{preset}: only in {title}, turn it on first: verso station action {mode}"),
                ));
            }
        }
        let wanted_id = wanted.map(|p| p.preset_id.as_str());
        if on && (wanted_id.is_none() || current.as_deref() == wanted_id) {
            return Ok(format!("{} is already running", e.title));
        }
        if on && !yes {
            let title = wanted.map_or(e.title.as_str(), |p| p.title.as_str());
            return Err(Fail(
                3,
                e.stop_confirm.clone().unwrap_or_else(|| {
                    format!("{} is running: switching it to {title} cuts off work in progress", e.title)
                }),
            ));
        }
        let others: Vec<&EngineConfig> = if e.gpu {
            self.config
                .engines
                .iter()
                .filter(|o| o.gpu && o.engine_id != e.engine_id && state(o) != EngineState::Stopped)
                .collect()
        } else {
            vec![]
        };
        if !others.is_empty() && !yes {
            // the owner's text is about one engine
            if let [only] = others[..]
                && let Some(question) = &only.stop_confirm
            {
                return Err(Fail(3, question.clone()));
            }
            let names: Vec<_> = others.iter().map(|o| o.title.as_str()).collect();
            return Err(Fail(3, format!("{} holds the GPU: starting {} stops it", names.join(", "), e.title)));
        }
        for o in others {
            self.stop_engine(o)?;
        }
        if on {
            self.stop_engine(e)?;
        }
        if e.gpu {
            wait_vram_free();
        }
        let mut env = wanted.map(|p| p.env.clone()).unwrap_or_default();
        if let Some(p) = wanted_id {
            env.insert("VERSO_PRESET".into(), p.into());
        }
        let argv: Vec<String> = e.start.iter().map(|a| a.replace("{preset}", wanted_id.unwrap_or(""))).collect();
        let timeout = Duration::from_secs(e.start_timeout_seconds);
        let until = Instant::now() + timeout;
        if let Some(p) = wanted_id {
            self.keep(&self.remembered(e), p);
        }
        let out = run(&argv, &env, timeout);
        strata::forget();
        if !out.ok() {
            let _ = std::fs::remove_file(self.remembered(e));
            return Err(Fail(1, format!("{} did not start: {}", e.title, out.last_line())));
        }
        self.wait_running(e, until).map_err(|why| Fail(1, format!("{} {why}", e.title)))?;
        Ok(format!("{} is ready", e.title))
    }

    fn stop(&self, id: &str, yes: bool) -> Result<String, Fail> {
        self.not_busy()?;
        let e = self.engine(id)?;
        if self.state_of(e) == EngineState::Stopped {
            return Ok(format!("{} is already stopped", e.title));
        }
        if !yes {
            return Err(Fail(
                3,
                e.stop_confirm.clone().unwrap_or_else(|| format!("stopping {} cuts off work in progress", e.title)),
            ));
        }
        self.stop_engine(e)?;
        Ok(format!("{} stopped", e.title))
    }

    /// Ask the engine for its version and a newer one; the answer is kept for `status` and printed.
    fn update_check(&self, id: &str) -> Result<String, Fail> {
        let e = self.engine(id)?;
        let Some(command) = &e.update_check else {
            return Err(Fail(4, format!("{} is not updated by the station", e.title)));
        };
        #[derive(Deserialize)]
        struct Found {
            current: Option<String>,
            available: Option<String>,
            #[serde(default)]
            detail: Option<String>,
        }
        let out = run(command, &BTreeMap::new(), UPDATE_CHECK_TIMEOUT);
        let found = if out.ok() {
            serde_json::from_str::<Found>(out.text.trim())
                .map_err(|err| format!("{}: the update check printed no valid JSON: {err}", e.title))
        } else {
            Err(format!("{}: the update check failed: {}", e.title, out.last_line()))
        };
        // a failed check keeps the versions known so far and says why
        let mut update = self.update_of(e).unwrap_or_default();
        update.checked_at = Some(rfc3339_now());
        let result = match found {
            Ok(f) => {
                update.current = f.current.filter(|v| !v.is_empty());
                update.available = f.available.filter(|v| !v.is_empty());
                update.detail = f.detail.filter(|v| !v.is_empty());
                Ok(())
            }
            Err(why) => {
                update.detail = Some(why.clone());
                Err(Fail(1, why))
            }
        };
        let text = serde_json::to_string(&update).expect("the update serializes");
        self.keep(&self.checked(e), &text);
        result.map(|()| text)
    }

    /// Install the engine's update. A running engine is stopped by the update, so it needs `--yes`; the update
    /// brings it back with its preset, and the driver waits until it answers again.
    fn update(&self, id: &str, yes: bool) -> Result<String, Fail> {
        self.not_busy()?;
        let e = self.engine(id)?;
        let Some(command) = &e.update else {
            return Err(Fail(4, format!("{} is not updated by the station", e.title)));
        };
        let was = self.state_of(e);
        let running = was != EngineState::Stopped;
        if running && !yes {
            return Err(Fail(
                3,
                format!("{} is running: the update restarts it and cuts off work in progress", e.title),
            ));
        }
        let mut env = BTreeMap::from([("VERSO_ENGINE_RUNNING".to_owned(), if running { "1" } else { "0" }.to_owned())]);
        if let Some(p) = self.preset_of(e).filter(|_| running) {
            env.insert("VERSO_PRESET".into(), p);
        }
        let out = run(command, &env, Duration::from_secs(CHANGE_SECONDS));
        let result = out.done(&format!("{}: the update failed", e.title));
        // what is installed now, whatever the update did
        let _ = self.update_check(id);
        result?;
        if running {
            let until = Instant::now() + Duration::from_secs(e.start_timeout_seconds);
            self.wait_running(e, until).map_err(|why| Fail(1, format!("after the update {} {why}", e.title)))?;
        }
        let now = self.update_of(e).and_then(|u| u.current).unwrap_or_default();
        Ok(format!("{} is updated {now}", e.title).trim_end().to_owned())
    }

    /// Add an engine made from a template; the last line of a refusal is `FIELD: reason`.
    fn add(&self, config: &Path, template: &str, values: &str) -> Result<String, Fail> {
        let values: BTreeMap<String, String> = serde_json::from_str(values)
            .map_err(|e| Fail(2, format!("the values are no JSON object of strings: {e}")))?;
        let templates = templates::templates();
        let template = templates
            .iter()
            .find(|t| t.template_id == template)
            .ok_or_else(|| Fail(4, format!("unknown template: {template}")))?;
        let taken: Vec<&str> = self.config.engines.iter().map(|e| e.engine_id.as_str()).collect();
        let title = values.get("title").map(String::as_str).unwrap_or(&template.title);
        let id = templates::new_id(title, &template.template_id, &taken);
        let refuse = |field: &str, why: String| Fail(3, format!("{field}: {why}"));
        let engine = templates::build(template, &id, &values).map_err(|w| refuse(w.0, w.1))?;
        // two of them would each take the other's model for its own
        let strata = |e: &EngineConfig| e.start.iter().any(|a| a.ends_with("/strata") || a == "strata");
        if template.template_id == "strata" && self.config.engines.iter().any(strata) {
            return Err(refuse("title", "Strata is already on this station".into()));
        }
        let new: EngineConfig = serde_json::from_value(engine.clone()).map_err(|e| Fail(1, e.to_string()))?;
        let ports = ports_of(&new);
        let clash = self.config.engines.iter().find(|o| {
            // engines of the GPU never run together, so they may share a port, such as the one the chat talks to
            !(o.gpu && new.gpu) && ports_of(o).iter().any(|p| ports.contains(p))
        });
        if let Some(other) = clash {
            let field = if values.contains_key("port") { "port" } else { "address" };
            return Err(refuse(field, format!("{} already answers on this port", other.title)));
        }
        let title = new.title.clone();
        change_added(config, |engines| engines.push(engine))?;
        Ok(format!("{title} is added as {id}"))
    }

    /// Take an added engine off the station; its program, models and containers stay where they are.
    fn remove(&self, config: &Path, id: &str) -> Result<String, Fail> {
        let e = self.engine(id)?;
        if !e.added {
            return Err(Fail(3, format!("{} is described in {}: remove it there", e.title, config.display())));
        }
        if self.state_of(e) != EngineState::Stopped {
            return Err(Fail(3, format!("{} is running: stop it first", e.title)));
        }
        change_added(config, |engines| engines.retain(|x| x["engine_id"] != id))?;
        let _ = std::fs::remove_file(self.remembered(e));
        let _ = std::fs::remove_file(self.state.join(format!("{id}.presets.json")));
        let _ = std::fs::remove_file(self.checked(e));
        Ok(format!("{} is removed", e.title))
    }

    fn action(&self, id: &str, yes: bool) -> Result<String, Fail> {
        self.not_busy()?;
        let a = self
            .config
            .actions
            .iter()
            .find(|a| a.action_id == id)
            .ok_or_else(|| Fail(4, format!("unknown action: {id}")))?;
        if let Some(question) = &a.confirm
            && !yes
        {
            return Err(Fail(3, question.clone()));
        }
        if a.stop_engines {
            for (e, s) in self.config.engines.iter().zip(self.states()) {
                if s != EngineState::Stopped {
                    self.stop_engine(e)?;
                }
            }
        }
        run(&a.run, &BTreeMap::new(), Duration::from_secs(CHANGE_SECONDS)).done(&a.title)?;
        Ok(format!("{}: done", a.title))
    }
}

/// Rewrite the file of the added engines at once, so a reader never meets half of it. What was written by hand there
/// is kept as it is.
fn change_added(config: &Path, change: impl FnOnce(&mut Vec<serde_json::Value>)) -> Result<(), Fail> {
    let path = added_path(config);
    let path = path.canonicalize().unwrap_or(path);
    let fail = |e: String| Fail(1, format!("{}: {e}", path.display()));
    let mut all = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| fail(e.to_string()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({ "engines": [] }),
        Err(e) => return Err(fail(e.to_string())),
    };
    change(all["engines"].as_array_mut().ok_or_else(|| fail("no list of engines".into()))?);
    let dir = path.parent().unwrap_or(Path::new("."));
    let write = || {
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        writeln!(file, "{all:#}")?;
        file.as_file().sync_all()?;
        file.persist(&path)?;
        Ok(())
    };
    write().map_err(|e: std::io::Error| fail(e.to_string()))
}

/// The address of an engine that is ComfyUI, known by what it is asked: the server sends the workflows there when its
/// own settings name no address.
fn comfyui_address(e: &EngineConfig) -> Option<String> {
    let Some(Probe::Address(url)) = &e.ready else { return None };
    url.strip_suffix("/system_stats").filter(|_| e.kind == "images").map(str::to_owned)
}

/// The busiest processes of the machine for the load report, with the connections to the engines whose client the
/// driver cannot see, or `None` where the driver cannot read them (off Linux). CPU is a difference of two readings
/// over a short window; memory, at the second reading. An engine's `match` rules say which process belongs to it: a
/// command line holding a rule.
fn proc_load(engines: &[EngineConfig]) -> Option<LoadList> {
    #[cfg(target_os = "linux")]
    {
        Some(load_linux(engines))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = engines;
        None
    }
}

/// How long the two readings of CPU are taken apart, and how many of the busiest to report.
const LOAD_WINDOW: Duration = Duration::from_millis(300);
const LOAD_BUSY: usize = 10;
const LOAD_MEMORY: usize = 5;
/// How many holders of video memory to show besides those, biggest first: a model waiting for a request is idle.
const LOAD_VRAM: usize = 5;
/// Linux counts memory in 4 KiB pages on the stations Verso runs on; a 64 KiB-page kernel would overstate RSS.
const PAGE_BYTES: u64 = 4096;
/// `01` in `/proc/net/tcp`: the only state that is a connection to an engine.
const TCP_ESTABLISHED: u8 = 0x01;

/// A process talking to an engine's port directly, and the local end of that connection.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
struct Client {
    pid: u32,
    engine_id: String,
    local: (String, u16),
}

/// One line of `/proc/net/tcp` or `/proc/net/tcp6`.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
struct Socket {
    local: (String, u16),
    remote: (String, u16),
    state: u8,
    inode: u64,
}

/// The TCP ports every engine serves on, by the engine serving them; an engine listed twice keeps its first port.
#[cfg(target_os = "linux")]
fn engine_ports(engines: &[EngineConfig]) -> BTreeMap<u16, String> {
    let mut ports: BTreeMap<u16, String> = BTreeMap::new();
    for e in engines {
        for port in ports_of(e) {
            ports.entry(port).or_insert_with(|| e.engine_id.clone());
        }
    }
    ports
}

/// The ports of an engine: those it names, else the one of its `ready` address.
fn ports_of(engine: &EngineConfig) -> Vec<u16> {
    engine.ports.clone().unwrap_or_else(|| ready_port(engine).into_iter().collect())
}

/// The port of an `http://` `ready` address; a command as `ready` says nothing about ports.
fn ready_port(engine: &EngineConfig) -> Option<u16> {
    let rest = match &engine.ready {
        Some(Probe::Address(url)) => url.strip_prefix("http://")?,
        _ => return None,
    };
    let host = rest.split('/').next()?;
    host.rsplit_once(':').and_then(|(_, port)| port.parse::<u16>().ok())
}

#[cfg(target_os = "linux")]
fn load_linux(engines: &[EngineConfig]) -> LoadList {
    let ports = engine_ports(engines);
    let sockets = tcp_sockets();
    let wanted: BTreeSet<u64> = sockets.iter().filter(|s| is_client(s, &ports)).map(|s| s.inode).collect();
    let clients = engine_clients(&sockets, &ports, &socket_owners(&wanted));
    let others = other_clients(&sockets, &ports, &clients);
    let first = read_procs();
    std::thread::sleep(LOAD_WINDOW);
    let mut procs: Vec<_> = read_procs()
        .into_iter()
        .filter_map(|(pid, name, cmdline, ticks, memory)| {
            let before = first.iter().find(|(p, ..)| *p == pid).map(|(_, _, _, t, _)| *t)?;
            let seconds = LOAD_WINDOW.as_secs_f64();
            let cpu = (ticks.saturating_sub(before)) as f64 / 100.0 / seconds * 100.0;
            let engine_id = engines
                .iter()
                .find(|e| e.matches.iter().any(|rule| cmdline.contains(rule.as_str())))
                .map(|e| e.engine_id.clone());
            Some(LoadProcess {
                pid,
                name,
                cpu_percent: (cpu * 10.0).round() / 10.0,
                memory_bytes: memory,
                engine_id,
                run_id: None,
                client_of: None,
                // read once after the CPU window, below: reading `/proc` while the window is open costs a sample
                vram_bytes: None,
            })
        })
        .collect();
    let vram = vram_of(&procs.iter().map(|p| p.pid).collect::<Vec<_>>());
    for p in &mut procs {
        p.vram_bytes = vram.get(&p.pid).copied();
    }
    LoadList { processes: pick_processes(procs, &clients), other_clients: others, updated_at: None }
}

/// What the load report shows of these processes: the busiest, then the memory holders the busy ones missed, then
/// the clients of the engines that are still missing — talking to an engine's port directly is worth showing
/// whatever their CPU is. The holders of video memory come last, for the same reason. Every client is marked with
/// `client_of` where it is, except an engine talking to its own port, which is not a bypass.
#[cfg(target_os = "linux")]
fn pick_processes(mut procs: Vec<LoadProcess>, clients: &[Client]) -> Vec<LoadProcess> {
    for p in &mut procs {
        p.client_of = clients.iter().find(|c| c.pid == p.pid).map(|c| c.engine_id.clone());
        if p.client_of.as_deref() == p.engine_id.as_deref() {
            p.client_of = None;
        }
    }
    // The busy first, then the memory holders the busy ones missed.
    procs.sort_by(|a, b| b.cpu_percent.total_cmp(&a.cpu_percent).then(b.memory_bytes.cmp(&a.memory_bytes)));
    let mut kept: Vec<_> = procs.iter().filter(|p| p.cpu_percent > 0.5).take(LOAD_BUSY).cloned().collect();
    for p in procs.iter().filter(|p| p.memory_bytes > 0) {
        if kept.len() >= LOAD_BUSY + LOAD_MEMORY {
            break;
        }
        if !kept.iter().any(|k| k.pid == p.pid) {
            kept.push(p.clone());
        }
    }
    let mut shown: BTreeSet<u32> = kept.iter().map(|p| p.pid).collect();
    for p in procs.iter().filter(|p| p.client_of.is_some()) {
        if shown.insert(p.pid) {
            kept.push(p.clone());
        }
    }
    // And the biggest holders of video memory, whatever their CPU is: an idle engine still owns the GPU.
    let mut holders: Vec<&LoadProcess> = procs.iter().filter(|p| p.vram_bytes.unwrap_or(0) > 0).collect();
    holders.sort_by_key(|a| std::cmp::Reverse(a.vram_bytes));
    for p in holders.into_iter().take(LOAD_VRAM) {
        if shown.insert(p.pid) {
            kept.push(p.clone());
        }
    }
    kept
}

/// Every TCP socket of the machine, from both address families.
#[cfg(target_os = "linux")]
fn tcp_sockets() -> Vec<Socket> {
    let mut sockets = vec![];
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        sockets.extend(parse_tcp(&std::fs::read_to_string(path).unwrap_or_default()));
    }
    sockets
}

/// A client socket: established, to an engine's port, from a port of its own.
#[cfg(target_os = "linux")]
fn is_client(socket: &Socket, ports: &BTreeMap<u16, String>) -> bool {
    socket.state == TCP_ESTABLISHED
        && socket.inode != 0
        && ports.contains_key(&socket.remote.1)
        && !ports.contains_key(&socket.local.1)
}

/// The process holding each of these socket inodes; the fds of other users are unreadable and are skipped.
#[cfg(target_os = "linux")]
fn socket_owners(inodes: &BTreeSet<u64>) -> BTreeMap<u64, u32> {
    let mut owners = BTreeMap::new();
    if inodes.is_empty() {
        return owners;
    }
    for dir in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = dir.file_name().to_string_lossy().parse::<u32>() else { continue };
        let Ok(fds) = std::fs::read_dir(dir.path().join("fd")) else { continue };
        for fd in fds.flatten() {
            let target = std::fs::read_link(fd.path()).unwrap_or_default();
            let Some(inode) = target
                .to_string_lossy()
                .strip_prefix("socket:[")
                .and_then(|rest| rest.strip_suffix(']'))
                .and_then(|rest| rest.parse::<u64>().ok())
            else {
                continue;
            };
            if inodes.contains(&inode) {
                owners.entry(inode).or_insert(pid);
            }
        }
    }
    owners
}

/// Which engine each client socket belongs to, and the process holding it where the driver can see one.
#[cfg(target_os = "linux")]
fn engine_clients(sockets: &[Socket], ports: &BTreeMap<u16, String>, owners: &BTreeMap<u64, u32>) -> Vec<Client> {
    sockets
        .iter()
        .filter(|s| is_client(s, ports))
        .filter_map(|s| {
            Some(Client {
                pid: *owners.get(&s.inode)?,
                engine_id: ports.get(&s.remote.1)?.clone(),
                local: s.local.clone(),
            })
        })
        .collect()
}

/// Connections to an engine's port whose client process the driver cannot see: another machine, or a local process
/// of another user. Counted by the peer address and the engine.
#[cfg(target_os = "linux")]
fn other_clients(sockets: &[Socket], ports: &BTreeMap<u16, String>, clients: &[Client]) -> Vec<OtherClient> {
    // the local end of every connection whose client the driver saw
    let seen: BTreeSet<(String, u16)> = clients.iter().map(|c| c.local.clone()).collect();
    let mut counts: BTreeMap<(String, String), u32> = BTreeMap::new();
    for s in sockets.iter().filter(|s| s.state == TCP_ESTABLISHED) {
        // the engine's half of a connection: counted unless its client is already a process in the list
        if !ports.contains_key(&s.local.1) || seen.contains(&s.remote) {
            continue;
        }
        let count = counts.entry((s.remote.0.clone(), ports[&s.local.1].clone())).or_default();
        *count += 1;
    }
    counts
        .into_iter()
        .map(|((address, engine_id), connections)| OtherClient { address, engine_id, connections })
        .collect()
}

/// The lines of `/proc/net/tcp` and `/proc/net/tcp6`: addresses and ports in hex, the address in little-endian
/// 32-bit words, the state `01` established, the inode of the socket in its own column.
#[cfg(target_os = "linux")]
fn parse_tcp(text: &str) -> Vec<Socket> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (local, remote) = (endpoint(fields.get(1)?)?, endpoint(fields.get(2)?)?);
            Some(Socket {
                local,
                remote,
                state: u8::from_str_radix(fields.get(3)?, 16).ok()?,
                inode: fields.get(9)?.parse().ok()?,
            })
        })
        .collect()
}

/// `0100007F:1F90` or a 32-digit IPv6 address; an IPv4-mapped one is printed as the IPv4 address.
#[cfg(target_os = "linux")]
fn endpoint(text: &str) -> Option<(String, u16)> {
    let (address, port) = text.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    if !matches!(address.len(), 8 | 32) {
        return None;
    }
    let mut bytes = [0u8; 16];
    for (word, chunk) in address.as_bytes().chunks(8).enumerate() {
        let value = hex_word(chunk)?;
        // each 32-bit word is little-endian in the file
        bytes[word * 4..word * 4 + 4].copy_from_slice(&[value[3], value[2], value[1], value[0]]);
    }
    let mapped = std::net::Ipv6Addr::from(bytes).to_ipv4_mapped();
    let address = match mapped
        .or_else(|| (address.len() == 8).then_some(std::net::Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3])))
    {
        Some(v4) => v4.to_string(),
        None => std::net::Ipv6Addr::from(bytes).to_string(),
    };
    Some((address, port))
}

/// Four hex digits as the bytes they hold.
#[cfg(target_os = "linux")]
fn hex_word(chunk: &[u8]) -> Option<[u8; 4]> {
    let (pairs, rest) = chunk.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let mut value = [0u8; 4];
    for (byte, [high, low]) in value.iter_mut().zip(pairs) {
        *byte = (hex_digit(*high)? << 4) | hex_digit(*low)?;
    }
    Some(value)
}

#[cfg(target_os = "linux")]
fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `(pid, name, command line, CPU ticks, resident bytes)` of every process of the machine.
#[cfg(target_os = "linux")]
fn read_procs() -> Vec<(u32, String, String, u64, u64)> {
    let mut out = vec![];
    for dir in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = dir.file_name().to_string_lossy().parse::<u32>() else { continue };
        // The name is in parentheses and may hold spaces and parentheses: the numbers start after the last `)`.
        let Some(stat) = std::fs::read_to_string(dir.path().join("stat")).ok() else { continue };
        let Some((comm, rest)) = stat.rsplit_once(')') else { continue };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let ticks = fields
            .get(11)
            .and_then(|v| v.parse::<u64>().ok())
            .zip(fields.get(12).and_then(|v| v.parse::<u64>().ok()))
            .map_or(0, |(user, system)| user + system);
        let memory = std::fs::read_to_string(dir.path().join("statm"))
            .ok()
            .and_then(|s| s.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()))
            .map_or(0, |pages| pages * PAGE_BYTES);
        let cmdline = std::fs::read_to_string(dir.path().join("cmdline"))
            .unwrap_or_default()
            .replace('\0', " ")
            .trim()
            .to_owned();
        out.push((pid, comm.rsplit_once('(').map_or(comm, |(_, name)| name).to_owned(), cmdline, ticks, memory));
    }
    out
}

/// The video memory of each of these processes that the driver can read: AMD from its DRM fds, NVIDIA from
/// `nvidia-smi`, both added up when a process shows in both (unlikely).
#[cfg(target_os = "linux")]
fn vram_of(pids: &[u32]) -> BTreeMap<u32, u64> {
    let mut vram: BTreeMap<u32, u64> = BTreeMap::new();
    for pid in pids {
        if let Some(bytes) = process_vram(*pid) {
            vram.insert(*pid, bytes);
        }
    }
    let query = argv(&["nvidia-smi", "--query-compute-apps=pid,used_memory", "--format=csv,noheader,nounits"]);
    let nvidia = quick(&query);
    if nvidia.ok() {
        for (pid, bytes) in nvidia_vram(&nvidia.text) {
            *vram.entry(pid).or_default() += bytes;
        }
    }
    vram
}

/// The video memory of one process, from the fds it holds on a DRM device; `None` when it holds none or the driver
/// reads nothing from them.
#[cfg(target_os = "linux")]
fn process_vram(pid: u32) -> Option<u64> {
    let mut fdinfos = vec![];
    let dir = PathBuf::from(format!("/proc/{pid}"));
    let fds = std::fs::read_dir(dir.join("fd")).ok()?;
    for fd in fds.flatten() {
        let name = std::fs::read_link(fd.path()).unwrap_or_default();
        let name = name.to_string_lossy();
        if !(name.starts_with("/dev/dri/renderD") || name.starts_with("/dev/dri/card")) {
            continue;
        }
        // the memory of a device is in its `fdinfo/<n>`, whose name is the number of the fd; an fd of another user
        // is unreadable and so is a device that keeps no memory of it
        let Ok(text) = std::fs::read_to_string(dir.join("fdinfo").join(fd.file_name())) else { continue };
        fdinfos.push(parse_fdinfo(&text));
    }
    let total = sum_vram(&fdinfos);
    (total > 0).then_some(total)
}

/// The DRM client of an fd and the video memory it holds, from the text of its `/proc/<pid>/fdinfo/<n>`
/// (`drm-client-id:` and `drm-memory-vram:`); `None` when either is missing or the unit is unknown.
#[cfg(target_os = "linux")]
fn parse_fdinfo(text: &str) -> Option<(String, u64)> {
    let (mut client, mut vram) = (None, None);
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        match key.trim() {
            "drm-client-id" => client = Some(value.trim().to_owned()),
            "drm-memory-vram" => vram = memory_bytes(value).or(vram),
            _ => {}
        }
    }
    Some((client?, vram?))
}

/// `123456 KiB`, `2048 MiB`, `512 B` or `2 GiB` as bytes.
#[cfg(target_os = "linux")]
fn memory_bytes(text: &str) -> Option<u64> {
    // the value of the line begins with a tab or a space: `\t123456 KiB`
    let text = text.trim();
    let digits = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (number, unit) = text.split_at(digits);
    let count: u64 = number.trim().parse().ok()?;
    match unit.trim() {
        "B" => Some(count),
        "KiB" => count.checked_mul(1024),
        "MiB" => count.checked_mul(1024 * 1024),
        "GiB" => count.checked_mul(1024 * 1024 * 1024),
        _ => None,
    }
}

/// The video memory of a process over the fds it holds: several fds of one process may share a DRM client, and the
/// memory of a client is counted once.
#[cfg(target_os = "linux")]
fn sum_vram(fdinfos: &[Option<(String, u64)>]) -> u64 {
    let mut clients: BTreeMap<&str, u64> = BTreeMap::new();
    for (client, bytes) in fdinfos.iter().flatten() {
        clients.entry(client).and_modify(|known| *known = (*known).max(*bytes)).or_insert(*bytes);
    }
    clients.values().sum()
}

/// `pid, used_memory` in MiB of every compute process of `nvidia-smi`; a line it did not mean is skipped.
#[cfg(target_os = "linux")]
fn nvidia_vram(text: &str) -> Vec<(u32, u64)> {
    text.lines()
        .filter_map(|line| {
            let (pid, mib) = line.split_once(',')?;
            Some((pid.trim().parse().ok()?, (mib.trim().parse::<f64>().ok()? * 1048576.0) as u64))
        })
        .collect()
}

/// Programs holding the GPU for compute: `/dev/kfd` users on Linux (AMD ROCm), named by their Docker container if
/// they run in one, and NVIDIA compute processes from `nvidia-smi`.
fn gpu_holders() -> Vec<String> {
    let mut names: Vec<String> = vec![];
    let mut add = |name: String| {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    };
    for dir in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let p = dir.path();
        if !p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        let Ok(fds) = std::fs::read_dir(p.join("fd")) else { continue };
        if !fds.flatten().any(|fd| std::fs::read_link(fd.path()).is_ok_and(|t| t.as_os_str() == "/dev/kfd")) {
            continue;
        }
        let cgroup = std::fs::read_to_string(p.join("cgroup")).unwrap_or_default();
        let container = cgroup.split_once("docker-").and_then(|(_, r)| r.split_once(".scope")).map(|(id, _)| id);
        let name = container
            .map(|id| quick(&argv(&["docker", "inspect", "-f", "{{.Name}}", id])))
            .filter(Output::ok)
            .map(|o| format!("docker: {}", o.text.trim().trim_start_matches('/')));
        add(name.unwrap_or_else(|| std::fs::read_to_string(p.join("comm")).unwrap_or_default().trim().to_owned()));
    }
    let nvidia = quick(&argv(&["nvidia-smi", "--query-compute-apps=process_name", "--format=csv,noheader"]));
    if nvidia.ok() {
        nvidia.text.lines().map(|l| l.trim().rsplit('/').next().unwrap_or("").to_owned()).for_each(&mut add);
    }
    names
}

/// What counts as free GPU memory, and how long a start waits for it.
const VRAM_FREE_SHARE: f64 = 0.2;
const VRAM_WAIT: Duration = Duration::from_secs(60);

/// The memory of a stopped engine is freed a while after its process ends: after a large model it took 20 s on
/// the PC (2026-12-18), and ComfyUI started meanwhile failed for lack of memory. A GPU engine starts once less than
/// a fifth of the memory is in use, or after a minute anyway.
/// ponytail: a fixed share; make it a setting if a desktop or another program keeps more of the memory.
fn wait_vram_free() {
    let until = Instant::now() + VRAM_WAIT;
    while let Some(share) = vram_used_share().filter(|s| *s > VRAM_FREE_SHARE) {
        if Instant::now() >= until {
            eprintln!("{:.0}% of the GPU memory is still in use, starting anyway", share * 100.0);
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// The share of memory in use on the GPU with the most memory: AMD from sysfs, NVIDIA from nvidia-smi. Both are asked, as
/// a processor by AMD brings a small GPU of its own, which says nothing about the one the engines use.
fn vram_used_share() -> Option<f64> {
    let mut best: Option<(u64, u64)> = None;
    for card in std::fs::read_dir("/sys/class/drm").into_iter().flatten().flatten() {
        let read =
            |name: &str| std::fs::read_to_string(card.path().join("device").join(name)).ok()?.trim().parse().ok();
        if let (Some(total), Some(used)) = (read("mem_info_vram_total"), read("mem_info_vram_used"))
            && total > best.map_or(0, |(t, _)| t)
        {
            best = Some((total, used));
        }
    }
    let out = quick(&argv(&["nvidia-smi", "--query-gpu=memory.total,memory.used", "--format=csv,noheader,nounits"]));
    let nvidia = out.ok().then(|| nvidia_memory(&out.text)).flatten();
    best.into_iter().chain(nvidia).max_by_key(|(total, _)| *total).map(|(total, used)| used as f64 / total as f64)
}

/// `total, used` in bytes of the GPU with the most memory in nvidia-smi's CSV, which has them in MiB.
fn nvidia_memory(text: &str) -> Option<(u64, u64)> {
    let bytes = |mib: &str| mib.trim().parse::<u64>().ok()?.checked_mul(1 << 20);
    text.lines()
        .filter_map(|line| {
            let (total, used) = line.split_once(',')?;
            Some((bytes(total).filter(|t| *t > 0)?, bytes(used)?))
        })
        .max_by_key(|(total, _)| *total)
}

struct Fail(i32, String);

fn main() {
    std::process::exit(match main_with(std::env::args().skip(1).collect()) {
        Ok(text) => {
            if !text.is_empty() {
                println!("{text}");
            }
            0
        }
        Err(Fail(code, text)) => {
            eprintln!("{text}");
            code
        }
    })
}

fn main_with(args: Vec<String>) -> Result<String, Fail> {
    let yes = args.iter().any(|a| a == "--yes");
    let args: Vec<&str> = args.iter().map(String::as_str).filter(|a| *a != "--yes").collect();
    match args.as_slice() {
        ["check"] => return check(&config_path()),
        ["check", file] => return check(Path::new(file)),
        // no settings are read for this one: it works on a station that has none yet
        ["networks"] => return network::command(),
        ["strata", what] => return strata::command(what),
        ["comfyui", rest @ ..] => return comfyui::command(rest),
        _ => {}
    }
    let known = matches!(
        args.as_slice(),
        ["status"]
            | ["load"]
            | ["start", _]
            | ["start", _, "--preset", _]
            | ["stop", _]
            | ["action", _]
            | ["update-check", _]
            | ["update", _]
            | ["engine-templates"]
            | ["engine-add", _, _]
            | ["engine-remove", _]
    );
    if !known {
        let usage = "usage: verso-station-driver status | load | start ENGINE [--preset P] | stop ENGINE | action ACTION \
                     | update-check ENGINE | update ENGINE [--yes] | engine-templates | engine-add TEMPLATE VALUES-JSON \
                     | engine-remove ENGINE | strata COMMAND | comfyui COMMAND | networks | check [FILE]";
        return Err(Fail(2, usage.into()));
    }
    let path = config_path();
    let mut driver = Driver { config: load(&path).map_err(|e| Fail(1, e))?, state: state_dir() };
    match args.as_slice() {
        ["status"] => driver.read_presets(None),
        ["start", engine, ..] => driver.read_presets(Some(engine)),
        _ => {}
    }
    match args.as_slice() {
        ["status"] => Ok(serde_json::to_string(&driver.status()).expect("the status serializes")),
        // A separate call: `status` is polled every 2 s by the server's watcher, and the load costs a 300 ms window.
        ["load"] => Ok(serde_json::to_string(&proc_load(&driver.config.engines)).expect("the load serializes")),
        ["start", engine] => driver.start(engine, None, yes),
        ["start", engine, "--preset", preset] => driver.start(engine, Some(*preset), yes),
        ["stop", engine] => driver.stop(engine, yes),
        ["action", action] => driver.action(action, yes),
        ["update-check", engine] => driver.update_check(engine),
        ["update", engine] => driver.update(engine, yes),
        ["engine-templates"] => {
            let list = verso_api::EngineTemplateList { templates: templates::templates() };
            Ok(serde_json::to_string(&list).expect("the templates serialize"))
        }
        ["engine-add", template, values] => driver.add(&path, template, values),
        ["engine-remove", engine] => driver.remove(&path, engine),
        _ => unreachable!("checked above"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn nvidia_memory_is_read() {
        assert_eq!(nvidia_memory("16376, 512\n8192, 0\n"), Some((16376 << 20, 512 << 20)));
        assert_eq!(nvidia_memory("8192, 0\n16376, 512\n"), Some((16376 << 20, 512 << 20)), "not the larger one");
        assert_eq!(nvidia_memory("0, 0"), None);
        assert_eq!(nvidia_memory("[N/A], 1"), None);
    }

    #[test]
    fn an_address_answers_only_with_2xx() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let serve = std::thread::spawn(move || {
            for (reply, stream) in ["200 OK", "503 Busy"].into_iter().zip(listener.incoming()) {
                let mut stream = stream.unwrap();
                let mut request = [0u8; 256];
                let n = stream.read(&mut request).unwrap();
                assert!(String::from_utf8_lossy(&request[..n]).starts_with("GET /v1/models HTTP/1.0"));
                // one write: write! sends the pieces separately, and the client closes after the first 12 bytes,
                // so a later piece would meet a reset
                stream.write_all(format!("HTTP/1.1 {reply}\r\n\r\n").as_bytes()).unwrap();
            }
        });
        let url = format!("http://127.0.0.1:{port}/v1/models");
        assert!(answers(&url, Duration::from_secs(2)));
        assert!(!answers(&url, Duration::from_secs(2)));
        serve.join().unwrap();
        assert!(!answers(&url, Duration::from_secs(1)), "nobody listens any more");
        assert!(!answers("https://127.0.0.1:1/", Duration::from_secs(1)));
    }

    #[test]
    fn a_command_is_timed_out_and_keeps_both_streams() {
        let sh = |script: &str| argv(&["sh", "-c", script]);
        let out = run(&sh("echo one; echo two >&2; exit 3"), &BTreeMap::new(), Duration::from_secs(5));
        assert_eq!((out.code, out.last_line()), (Some(3), "two"));
        // an engine left running in the background must not hold the driver
        let started = Instant::now();
        let out = run(&sh("sleep 30 & echo $!"), &BTreeMap::new(), Duration::from_secs(5));
        assert!(out.ok() && started.elapsed() < Duration::from_secs(3), "{:?}", out.text);
        // the check of the whole server looks for leftover sleep processes
        Command::new("kill").arg(out.last_line()).status().unwrap();
        let out = run(&sh("exec sleep 30"), &BTreeMap::new(), Duration::from_millis(300));
        assert!(out.code.is_none() && out.text.contains("no answer"));
        let env = BTreeMap::from([("X".to_owned(), "y".to_owned())]);
        assert_eq!(run(&sh("echo $X"), &env, Duration::from_secs(5)).last_line(), "y");
        let home = std::env::var("HOME").unwrap();
        assert_eq!(
            run(&argv(&["echo", "~/x", "a~/b"]), &env, Duration::from_secs(5)).last_line(),
            format!("{home}/x a~/b")
        );
    }

    #[test]
    fn a_check_without_an_answer_is_not_a_stopped_engine() {
        use Told::{No, Nothing, Yes};
        for (ready, up, state) in [
            (Some(Yes), None, EngineState::Running),
            (None, Some(Yes), EngineState::Running),
            (Some(No), Some(Yes), EngineState::Starting),
            (Some(Nothing), Some(Yes), EngineState::Starting),
            (Some(Nothing), Some(Nothing), EngineState::Unknown),
            (Some(No), Some(Nothing), EngineState::Unknown),
            (Some(Nothing), None, EngineState::Unknown),
            (Some(Nothing), Some(No), EngineState::Stopped),
            (Some(No), None, EngineState::Stopped),
        ] {
            assert_eq!(state_by(ready, up), state);
        }
        // a program that is not there answers: such an engine does not run
        assert!(quick(&argv(&["no-such-program"])).told() == No);
    }

    #[test]
    fn an_engine_that_ends_at_once_is_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let config = serde_json::json!({ "engines": [{
            "engine_id": "llm", "title": "Model", "kind": "chat", "gpu": false, "ready": ["false"], "up": ["false"],
            "start": ["true"], "stop": ["sh", "-c", "printf 'broken \\377'; exit 1"],
        }] });
        let driver = Driver { config: serde_json::from_value(config).unwrap(), state: dir.path().into() };
        let started = Instant::now();
        let Err(Fail(1, why)) = driver.start("llm", None, false) else { panic!("it cannot start") };
        assert!(why.contains("stopped right after its start") && started.elapsed() < Duration::from_secs(10), "{why}");
        // a stop that failed leaves the engine and its preset; its words are kept even when they are not UTF-8
        let e = driver.engine("llm").ok().unwrap();
        std::fs::write(driver.remembered(e), "big").unwrap();
        let Err(Fail(1, why)) = driver.stop_engine(e) else { panic!("it cannot stop") };
        assert!(why.contains("did not stop: broken"), "{why}");
        assert_eq!(driver.preset_of(e).as_deref(), Some("big"));
    }

    /// The settings of one engine, as a file would hold it: the helper puts it in `engines`.
    #[cfg(target_os = "linux")]
    fn engines(engine: &str) -> Vec<EngineConfig> {
        serde_json::from_str::<Config>(&format!(r#"{{"engines": [{engine}]}}"#)).unwrap().engines
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_engine_takes_its_port_from_ready_or_from_ports() {
        let address = engines(
            r#"{"engine_id": "img", "title": "I", "kind": "images", "start": [], "stop": [], "up": ["true"],
                 "ready": "http://127.0.0.1:8188/system_stats"}"#,
        );
        assert_eq!(engine_ports(&address).keys().copied().collect::<Vec<_>>(), [8188]);
        assert_eq!(engine_ports(&address).values().cloned().collect::<Vec<_>>(), ["img"]);
        // a command as `ready` says nothing: only `ports` tells
        let command = engines(
            r#"{"engine_id": "llm", "title": "L", "kind": "chat", "start": [], "stop": [], "ready": ["true"],
                 "ports": [8080]}"#,
        );
        assert_eq!(engine_ports(&command).keys().copied().collect::<Vec<_>>(), [8080]);
        let none = engines(
            r#"{"engine_id": "tts", "title": "V", "kind": "voice", "start": [], "stop": [], "ready": ["true"]}"#,
        );
        assert!(engine_ports(&none).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_engine_ports_show_who_talks_to_them() {
        // 0100007F is 127.0.0.1, 1F90 is 8080, 0200A8C0 is 192.168.0.2. A loopback connection is two lines, the
        // client's and the engine's; a connection from another machine has its engine's line only; the last line is
        // not established.
        const TCP: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
            0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11111 1 0 10 0\n\
            1: 0100007F:C014 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 22222 1 0 10 0\n\
            2: 0100007F:1F90 0100007F:C014 01 00000000:00000000 00:00000000 00000000  1000        0 22223 1 0 10 0\n\
            3: 0100007F:C016 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 33333 1 0 10 0\n\
            4: 0100007F:1F90 0100007F:C016 01 00000000:00000000 00:00000000 00000000  1000        0 33334 1 0 10 0\n\
            5: 0100007F:1F90 0200A8C0:C018 01 00000000:00000000 00:00000000 00000000  1000        0 44444 1 0 10 0\n\
            6: 0100007F:C019 0200A8C0:1F90 06 00000000:00000000 00:00000000 00000000  1000        0 55555 1 0 10 0";
        let sockets = parse_tcp(TCP);
        assert_eq!(sockets.len(), 7);
        assert_eq!(sockets[1].local, ("127.0.0.1".to_owned(), 49172));
        assert_eq!(sockets[5].remote, ("192.168.0.2".to_owned(), 49176));
        // the line that is not established is neither a client nor a connection to the engine
        let ports = BTreeMap::from([(8080u16, "llm".to_owned())]);
        assert!(!is_client(&sockets[6], &ports) && !is_client(&sockets[0], &ports));
        // 33333 belongs to another user, so its owner is not readable
        let owners = BTreeMap::from([(22222u64, 500u32)]);
        let clients = engine_clients(&sockets, &ports, &owners);
        assert_eq!(clients, [Client { pid: 500, engine_id: "llm".into(), local: ("127.0.0.1".into(), 49172) }]);
        // the engine's half of the first connection is not counted; the other two are, one each
        assert_eq!(
            other_clients(&sockets, &ports, &clients),
            [
                OtherClient { address: "127.0.0.1".into(), engine_id: "llm".into(), connections: 1 },
                OtherClient { address: "192.168.0.2".into(), engine_id: "llm".into(), connections: 1 },
            ]
        );
    }

    #[cfg(target_os = "linux")]
    fn process(pid: u32, name: &str, cpu: f64, memory: u64, vram: Option<u64>, engine: Option<&str>) -> LoadProcess {
        LoadProcess {
            pid,
            name: name.to_owned(),
            cpu_percent: cpu,
            memory_bytes: memory,
            engine_id: engine.map(str::to_owned),
            run_id: None,
            client_of: None,
            vram_bytes: vram,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_holder_of_video_memory_is_shown_even_when_idle() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let procs = vec![
            process(10, "strata", 0.1, 0, Some(20 * GIB), None),
            process(11, "strata-vision", 0.1, 0, Some(2 * GIB), None),
            process(12, "firefox", 0.1, 0, None, None),
            process(9, "cargo", 90.0, 0, None, None),
        ];
        let kept = pick_processes(procs, &[]);
        let pids: Vec<u32> = kept.iter().map(|p| p.pid).collect();
        // the busy first, then the video memory holders biggest first; a stranger of nobody stays out
        assert_eq!(pids, [9, 10, 11]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_video_memory_of_a_drm_fd_is_read() {
        let info = "pos:\t0\nfdinfo:\t0\ndrm-client-id:\t7\ndrm-memory-vram:\t123456 KiB\n";
        assert_eq!(parse_fdinfo(info), Some(("7".to_owned(), 123456 * 1024)));
        assert_eq!(
            parse_fdinfo("drm-client-id:\t7\ndrm-memory-vram:\t2048 MiB\n"),
            Some(("7".to_owned(), 2048 * 1024 * 1024))
        );
        // no client id, no key at all, or a unit the driver does not know
        assert_eq!(parse_fdinfo("drm-memory-vram:\t123456 KiB\n"), None);
        assert_eq!(parse_fdinfo("pos:\t0\n"), None);
        assert_eq!(parse_fdinfo("drm-client-id:\t7\ndrm-memory-vram:\t12 lots\n"), None);
        // the number and the unit of a line as fdinfo writes them, with their blanks
        assert_eq!(memory_bytes("\t123456 KiB"), Some(123456 * 1024));
        assert_eq!(memory_bytes("  2048 MiB  "), Some(2048 * 1024 * 1024));
        assert_eq!(memory_bytes("512 B"), Some(512));
        // two fds of one client count once, two clients do not
        let one = || Some(("7".to_owned(), 1024));
        assert_eq!(sum_vram(&[one(), one()]), 1024);
        assert_eq!(sum_vram(&[one(), Some(("8".to_owned(), 512))]), 1536);
        assert_eq!(sum_vram(&[None, None]), 0);
    }

    #[test]
    fn the_video_memory_of_nvidia_processes_is_read() {
        assert_eq!(nvidia_vram("1234, 5678\n4321, 1024\n"), [(1234, 5678 * 1048576), (4321, 1024 * 1048576)]);
        // no NVIDIA, or a line that is not a pid and a number: nothing is read from it
        assert!(nvidia_vram("").is_empty());
        assert!(nvidia_vram("No running processes found\n").is_empty());
        assert!(nvidia_vram("x, 1\n1234, [N/A]\n").is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_client_keeps_its_mark_whichever_place_it_has() {
        let clients = [
            Client { pid: 12, engine_id: "llm".into(), local: ("127.0.0.1".into(), 49172) },
            Client { pid: 34, engine_id: "llm".into(), local: ("127.0.0.1".into(), 49174) },
            Client { pid: 10, engine_id: "llm".into(), local: ("127.0.0.1".into(), 49180) },
        ];
        let procs = vec![
            process(12, "python3", 103.3, 0, None, None),
            process(10, "strata", 90.0, 0, None, Some("llm")),
            process(34, "curl", 0.1, 0, None, None),
            process(55, "firefox", 0.1, 0, None, None),
        ];
        let kept = pick_processes(procs, &clients);
        let pids: Vec<u32> = kept.iter().map(|p| p.pid).collect();
        // the busy client keeps its mark, the idle one is shown for it, and the engine itself has none
        assert_eq!(pids, [12, 10, 34], "a stranger of nobody is not shown");
        assert_eq!(kept[0].client_of.as_deref(), Some("llm"));
        assert_eq!(kept[1].client_of, None, "an engine talking to its own port is not a bypass");
        assert_eq!(kept[2].client_of.as_deref(), Some("llm"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_ipv6_line_is_read_and_a_mapped_address_is_an_ipv4_one() {
        const TCP6: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
            0: 00000000000000000000000001000000:1F90 00000000000000000000000001000000:C014 01 00000000:00000000 \
            00:00000000 00000000  1000        0 66666 1 0 10 0";
        let sockets = parse_tcp(TCP6);
        assert_eq!(sockets[0].local, ("::1".to_owned(), 8080));
        assert_eq!(sockets[0].remote, ("::1".to_owned(), 49172));
        let mapped = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
            0: 0000000000000000FFFF00000100007F:C014 00000000000000000000000000000000:1F90 01 00000000:00000000 \
            00:00000000 00000000  1000        0 77777 1 0 10 0";
        assert_eq!(parse_tcp(mapped)[0].local, ("127.0.0.1".to_owned(), 49172));
    }

    #[test]
    fn settings_need_a_way_to_tell_the_engine_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("station.json");
        std::fs::write(
            &path,
            r#"{"engines": [{"engine_id": "a", "title": "A", "kind": "chat", "start": ["true"], "stop": ["true"]}]}"#,
        )
        .unwrap();
        assert!(load(&path).err().unwrap().contains("needs `ready` or `up`"));
        std::fs::write(&path, r#"{"engines": [], "typo": 1}"#).unwrap();
        assert!(load(&path).err().unwrap().contains("typo"));
        let ready = r#"{"engines": [{"engine_id": "a", "title": "A", "kind": "chat", "ready": 8080, "start": [], "stop": []}]}"#;
        std::fs::write(&path, ready).unwrap();
        assert!(load(&path).err().unwrap().contains("expected an http:// address or a command"));
    }

    #[test]
    fn check_names_every_problem_at_once() {
        let of = |text: &str| problems(&serde_json::from_str::<Config>(text).unwrap());
        let good = r#"{"engines": [{"engine_id": "a", "title": "A", "kind": "chat", "ready": "http://127.0.0.1:8080/v1",
            "start": ["sh", "-c", "{preset}"], "stop": ["/bin/sh"], "presets": [{"preset_id": "p", "title": "P", "requires_mode": "m"}]}],
            "actions": [{"action_id": "m", "title": "M", "group": "g", "active": ["sh"], "run": ["sh"]}],
            "groups": [{"group_id": "g", "title": "G"}]}"#;
        assert_eq!(of(good), Vec::<String>::new());
        let bad = r#"{"engines": [
            {"engine_id": "a", "title": "A", "kind": "chat", "ready": "http://127.0.0.1:port/", "start": ["no-such-program"],
             "stop": [], "start_timeout_seconds": 0, "presets": [{"preset_id": "p", "title": "P", "requires_mode": "server"},
             {"preset_id": "p", "title": "Q", "requires_mode": "m"}]},
            {"engine_id": "a", "title": "B", "kind": "chat", "up": ["~/no/such/file"], "start": ["sh", "{preset}"], "stop": ["sh"]}],
            "actions": [{"action_id": "my mode", "title": "X", "run": ["sh"]}, {"action_id": "m", "title": "M", "group": "g", "run": ["sh"]}],
            "busy": ["/etc/passwd"]}"#;
        let found = of(bad).join("\n");
        for part in [
            "engine `a` is described twice",
            "action `my mode`: an ID is",
            "engine a: preset `p` is described twice",
            "`ready`: no host and port",
            "engine a: `start`: no program no-such-program",
            "`stop`: the command is empty",
            "`start_timeout_seconds` must be",
            "there is no action `server`",
            "action `m` has no `active`",
            "`up`: no program ~/no/such/file",
            "but there are no `presets`",
            "group `g` has no name",
            "`busy`: no program /etc/passwd",
        ] {
            assert!(found.contains(part), "{part} is not in:\n{found}");
        }
        assert_eq!(of(bad).len(), 13, "{found}");
    }
}
