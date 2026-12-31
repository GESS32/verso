//! Station control through a driver: a program the machine's owner sets up (`--station-driver`), which knows how
//! engines are started on this machine. The server knows nothing about the machine itself. The protocol
//! (docs/engines.md, the station driver section):
//!
//!   DRIVER status                              JSON `DriverStatus` on stdout
//!   DRIVER start ENGINE [--preset P] [--yes]   start an engine, also switching its preset
//!   DRIVER stop ENGINE [--yes]
//!   DRIVER action ACTION [--yes]
//!   DRIVER update-check ENGINE                 check for a newer version; `status` shows the result
//!   DRIVER update ENGINE [--yes]               install it
//!   DRIVER engine-templates                    JSON `EngineTemplateList`: what can be added on this machine
//!   DRIVER engine-add TEMPLATE VALUES          add an engine; VALUES is a JSON object of strings
//!   DRIVER engine-remove ENGINE                forget an added engine
//!   DRIVER networks                            JSON `DriverNetworks`: the private networks and their addresses
//!
//! Exit code 0 is success, 3 a refusal (it would stop other work, or the station is busy; the reason on stderr),
//! 4 an unknown engine, preset or action; anything else a failure. `--yes` is passed only when the user agreed.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::sync::{Notify, watch};
use verso_api::manifest::COMFYUI_ENGINE;
use verso_api::{DriverStatus, Engine, EngineState, Station};

use crate::App;

/// A long start, such as loading a model into the GPU, is waited for this long.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const STATUS_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Reply {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

pub type Pending = Pin<Box<dyn Future<Output = std::io::Result<Reply>> + Send>>;

/// Runs one driver command. On a station it is a program; the mock simulates one in memory.
pub trait Driver: Send + Sync {
    fn run(&self, args: Vec<String>) -> Pending;
}

/// The driver program. It runs outside the sandbox with the server's environment, like `--tool-trust` tools.
pub struct Command(pub PathBuf);

impl Driver for Command {
    fn run(&self, args: Vec<String>) -> Pending {
        let program = self.0.clone();
        Box::pin(async move {
            let mut command = tokio::process::Command::new(&program);
            command.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
            // A reading nobody waits for any more ends with everything it runs. A change is never cut off halfway.
            let reading =
                matches!(args.first().map(String::as_str), Some("status" | "load" | "engine-templates" | "networks"));
            command.kill_on_drop(reading);
            #[cfg(unix)]
            if reading {
                command.process_group(0);
            }
            let mut child = command.spawn()?;
            #[cfg(unix)]
            let mut group = Group(child.id().filter(|_| reading));
            let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            let (read_out, read_err, status) =
                tokio::join!(out.read_to_end(&mut stdout), err.read_to_end(&mut stderr), child.wait());
            #[cfg(unix)]
            group.0.take(); // it has ended: the number may belong to another process by now
            read_out?;
            read_err?;
            let stderr = String::from_utf8_lossy(&stderr).trim().to_owned();
            Ok(Reply { code: status?.code().unwrap_or(-1), stdout, stderr })
        })
    }
}

/// The process group of a reading, killed with it: killing the driver alone would leave its hung command behind.
#[cfg(unix)]
struct Group(Option<u32>);

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, kill_process_group};
        if let Some(group) = self.0.and_then(|id| Pid::from_raw(id as i32)) {
            let _ = kill_process_group(group, Signal::KILL);
        }
    }
}

/// State shared by the requests: the latest reading and the change in progress.
pub struct Control {
    latest: tokio::sync::Mutex<Option<(Instant, Station)>>,
    /// One change at a time: two clients must not start two engines at once.
    pub changing: Arc<tokio::sync::Mutex<()>>,
    /// The station for `/station/stream`: a new value only when something but the time changed. `None` while
    /// nobody listens and the watcher is not running.
    feed: watch::Sender<Option<Station>>,
    /// Whether the watcher runs; it checks for listeners and exits under this lock.
    watching: std::sync::Mutex<bool>,
    /// A change finished: the watcher reads the station at once instead of at its next turn.
    poke: Notify,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            latest: Default::default(),
            changing: Default::default(),
            feed: watch::Sender::new(None),
            watching: std::sync::Mutex::new(false),
            poke: Notify::new(),
        }
    }
}

impl Control {
    pub async fn forget(&self) {
        *self.latest.lock().await = None;
        self.poke.notify_one();
    }
}

/// The station now and after every change; the watcher starts with the first listener and stops after the last.
pub fn subscribe(app: &Arc<App>) -> watch::Receiver<Option<Station>> {
    let receiver = app.station.feed.subscribe();
    let mut watching = app.station.watching.lock().unwrap_or_else(|e| e.into_inner());
    if !*watching {
        *watching = true;
        tokio::spawn(watch_station(app.clone()));
    }
    receiver
}

async fn watch_station(app: Arc<App>) {
    loop {
        match status(&app).await {
            Ok(station) => {
                app.station.feed.send_if_modified(|seen| {
                    let changed = seen.as_ref().is_none_or(|old| !same(old, &station));
                    if changed {
                        *seen = Some(station);
                    }
                    changed
                });
            }
            // the driver failed this time: listeners keep the last state, the next turn tries again
            Err(e) => eprintln!("station: cannot read the station for the stream: {e:?}"),
        }
        tokio::select! {
            _ = tokio::time::sleep(app.station_poll) => {}
            _ = app.station.poke.notified() => {}
        }
        let mut watching = app.station.watching.lock().unwrap_or_else(|e| e.into_inner());
        if app.station.feed.receiver_count() == 0 {
            app.station.feed.send_replace(None);
            *watching = false;
            return;
        }
    }
}

/// The same station but for the time it was read.
fn same(a: &Station, b: &Station) -> bool {
    let value = |s: &Station| {
        let mut v = serde_json::to_value(s).unwrap_or_default();
        v.as_object_mut().map(|o| o.remove("updated_at"));
        v
    };
    value(a) == value(b)
}

#[derive(Debug)]
pub enum Failure {
    /// No driver is set up.
    Unavailable,
    /// Exit code 3: the reason from the driver.
    Refused(String),
    /// Exit code 4.
    Unknown(String),
    Failed(String),
}

/// What a failure says, for the journal of switches.
fn describe(f: &Failure) -> String {
    match f {
        Failure::Unavailable => "no station driver is set up".into(),
        Failure::Refused(why) | Failure::Unknown(why) | Failure::Failed(why) => why.clone(),
    }
}

/// The shared reading while it is fresh; `None` when the station has to be read, or is being read, with [`status`].
pub fn recent(app: &App) -> Option<Station> {
    let latest = app.station.latest.try_lock().ok()?;
    latest.as_ref().filter(|(at, _)| at.elapsed() < app.station_poll).map(|(_, station)| station.clone())
}

/// The station as it was read within `age`, or read now; `None` if it cannot be.
pub async fn lately(app: &App, age: Duration) -> Option<Station> {
    if let Some((at, station)) = app.station.latest.lock().await.as_ref()
        && at.elapsed() < age
    {
        return Some(station.clone());
    }
    status(app).await.ok()
}

/// Where ComfyUI is: the address from the settings, else that of the station's own engine, a running one first.
pub async fn comfyui(app: &App) -> Option<String> {
    if app.engines.comfyui.is_some() || app.engines.station.is_none() {
        return app.engines.comfyui.clone();
    }
    let engines = lately(app, Duration::from_secs(60)).await?.engines;
    let mut known: Vec<_> = engines.into_iter().filter(|e| e.address.is_some()).collect();
    known.sort_by_key(|e| e.state == EngineState::Stopped);
    known.into_iter().next()?.address
}

/// The station as the driver reports it, or the engines from the server's settings without one. Titles are as the
/// driver named them; [`localized`] resolves the requester's language before the answer goes out.
pub async fn status(app: &App) -> Result<Station, Failure> {
    let mut latest = app.station.latest.lock().await;
    if let Some((at, station)) = latest.as_ref()
        && at.elapsed() < app.station_poll
    {
        return Ok(station.clone());
    }
    let station = match &app.engines.station {
        Some(driver) => {
            let reply = call(driver.as_ref(), vec!["status".into()], STATUS_TIMEOUT).await?;
            let status: DriverStatus = serde_json::from_slice(&reply.stdout)
                .map_err(|e| Failure::Failed(format!("the station driver printed no valid status: {e}")))?;
            Station {
                controllable: true,
                engines: status.engines,
                actions: status.actions,
                groups: status.groups,
                busy: status.busy,
                gpu_others: status.gpu_others,
                updated_at: crate::db::rfc3339(crate::db::now_ms()),
            }
        }
        None => Station {
            controllable: false,
            engines: configured(app).await,
            actions: vec![],
            groups: vec![],
            busy: None,
            gpu_others: vec![],
            updated_at: crate::db::rfc3339(crate::db::now_ms()),
        },
    };
    *latest = Some((Instant::now(), station.clone()));
    Ok(station)
}

/// Puts into `title`, the English name, the first language of `prefers` that `titles` has — an `en` in the list ends
/// the search, it does not skip over it.
pub fn name_for(title: &mut String, titles: &verso_api::Titles, prefers: &[String]) {
    if let Some(found) = prefers.iter().take_while(|p| *p != "en").find_map(|p| titles.get(p)) {
        title.clone_from(found);
    }
}

/// The labels, hints and list values of a form in the client's language: `name_for` for each.
pub fn name_fields(fields: &mut [verso_api::manifest::Field], prefers: &[String]) {
    for field in fields {
        for (text, translations) in [(&mut field.title, &field.titles), (&mut field.description, &field.descriptions)] {
            if let Some(text) = text {
                name_for(text, translations, prefers);
            }
        }
        for titles in field.enum_titles.values_mut() {
            // The schema takes the English title of a value: the chosen one goes in its place.
            if let Some(mut title) = titles.get("en").cloned() {
                name_for(&mut title, titles, prefers);
                titles.insert("en".into(), title);
            }
        }
    }
}

/// The station with every title, action detail and question resolved for the client: the first language of `prefers` a name has, the English
/// `title` otherwise — an `en` in the list ends the search, it does not skip over it. The driver's language maps
/// are dropped: the contract carries one name per thing.
pub fn localized(station: &Station, prefers: &[String]) -> Station {
    let pick = |title: &mut String, titles: &mut verso_api::Titles| {
        name_for(title, titles, prefers);
        titles.clear();
    };
    let mut s = station.clone();
    for group in &mut s.groups {
        pick(&mut group.title, &mut group.titles);
    }
    for action in &mut s.actions {
        pick(&mut action.title, &mut action.titles);
        // a translation of a text the station does not give in English has nothing to stand in for
        for (text, texts) in [(&mut action.detail, &mut action.details), (&mut action.confirm, &mut action.confirms)] {
            match text {
                Some(text) => pick(text, texts),
                None => texts.clear(),
            }
        }
    }
    for engine in &mut s.engines {
        pick(&mut engine.title, &mut engine.titles);
        engine.address = None;
        match &mut engine.stop_confirm {
            Some(text) => pick(text, &mut engine.stop_confirms),
            None => engine.stop_confirms.clear(),
        }
        for preset in &mut engine.presets {
            pick(&mut preset.title, &mut preset.titles);
        }
    }
    s
}

/// The driver refuses in English; when its reason is a text the station also has in the client's language, that one.
pub fn localized_reason(station: &Station, reason: &str, prefers: &[String]) -> Option<String> {
    let own = |text: &Option<String>| text.as_deref() == Some(reason);
    let mut named = localized(station, prefers);
    if let Some(i) = station.actions.iter().position(|a| own(&a.confirm)) {
        return named.actions.swap_remove(i).confirm;
    }
    let i = station.engines.iter().position(|e| own(&e.stop_confirm))?;
    named.engines.swap_remove(i).stop_confirm
}

/// The busiest processes of the station's machine with this server's runs marked, and the connections to the engines
/// whose client the station cannot see; `None` without a driver, and empty lists when the driver has no way to read
/// them (not Linux). The driver's own `load` call, not `status`: the watcher polls the status every 2 s, and the load
/// costs the driver a measurement window.
pub async fn load(app: &App) -> Result<Option<verso_api::LoadList>, Failure> {
    let Some(driver) = &app.engines.station else { return Ok(None) };
    let reply = call(driver.as_ref(), vec!["load".into()], STATUS_TIMEOUT).await?;
    let report: Option<verso_api::LoadList> = serde_json::from_slice(&reply.stdout)
        .map_err(|e| Failure::Failed(format!("the station driver printed no valid load: {e}")))?;
    let mut report = report.unwrap_or_default();
    let own = std::process::id();
    let pids = app.run_pids.lock().unwrap_or_else(|e| e.into_inner());
    mark(&mut report.processes, own, |pid| pids.get(&pid).cloned());
    Ok(Some(report))
}

/// What the server knows of the driver's report: the run a process belongs to, and that its own connections to an
/// engine are Verso's proxying and not a bypass — `client_of` goes for this server's process and for a run's.
fn mark(processes: &mut [verso_api::LoadProcess], own_pid: u32, run_of: impl Fn(u32) -> Option<String>) {
    for p in processes {
        p.run_id = run_of(p.pid);
        if p.pid == own_pid || p.run_id.is_some() {
            p.client_of = None;
        }
    }
}

/// What can be added on this station; an empty list without a driver, and with one that adds nothing.
pub async fn templates(app: &App) -> Result<verso_api::EngineTemplateList, Failure> {
    let Some(driver) = &app.engines.station else { return Ok(Default::default()) };
    let reply = match call(driver.as_ref(), vec!["engine-templates".into()], STATUS_TIMEOUT).await {
        // a driver of the owner's own need not know the command
        Err(Failure::Failed(why)) => {
            eprintln!("station: the driver offers no engine templates: {why}");
            return Ok(Default::default());
        }
        reply => reply?,
    };
    serde_json::from_slice(&reply.stdout)
        .map_err(|e| Failure::Failed(format!("the station driver printed no valid templates: {e}")))
}

/// Run a change; it goes on even if the client disconnects, since the driver may be halfway through. `actor` is
/// who asked (a device id, `executor` for a run's engine): every change lands in the journal of switches, with its
/// time and outcome — how long the engine took to come up is what the journal is for.
pub async fn change(app: Arc<App>, actor: &str, args: Vec<String>) -> Result<(), Failure> {
    if app.engines.station.is_none() {
        return Err(Failure::Unavailable);
    }
    // The executor holds it for a moment to take a run: that is no reason to refuse.
    let held = tokio::time::timeout(Duration::from_millis(500), app.station.changing.clone().lock_owned()).await;
    let Ok(_held) = held else {
        let why = "another change of the station is in progress";
        journal_switch(&app, actor, &args, Instant::now(), &Err(Failure::Refused(why.into())));
        return Err(Failure::Refused(why.into()));
    };
    Change { _held }.run(app, actor, args).await
}

/// The right to change the station: one at a time, and nothing starts on the GPU meanwhile.
pub struct Change {
    _held: tokio::sync::OwnedMutexGuard<()>,
}

impl Change {
    pub fn begin(app: &App) -> Option<Self> {
        app.station.changing.clone().try_lock_owned().ok().map(|_held| Self { _held })
    }

    pub async fn run(self, app: Arc<App>, actor: &str, args: Vec<String>) -> Result<(), Failure> {
        let Some(driver) = app.engines.station.clone() else { return Err(Failure::Unavailable) };
        let (started, actor) = (Instant::now(), actor.to_owned());
        // All of it in a task of its own, the journal too: the client may be gone before the engine is up.
        let task = tokio::spawn(async move {
            let outcome = call(driver.as_ref(), args.clone(), CONTROL_TIMEOUT).await;
            app.station.forget().await;
            drop(self);
            // The runs that waited for the change to end.
            app.wake.notify_one();
            journal_switch(&app, &actor, &args, started, &outcome);
            outcome.map(|_| ())
        });
        task.await.unwrap_or_else(|e| Err(Failure::Failed(e.to_string())))
    }
}

/// The change and its outcome for the journal; a failure to record it must not fail the change.
fn journal_switch(app: &Arc<App>, actor: &str, args: &[String], started: Instant, outcome: &Result<Reply, Failure>) {
    let (kind, target) = match (args.first(), args.get(1)) {
        (Some(what), Some(target)) if ["start", "stop", "action", "update"].contains(&what.as_str()) => {
            (what.clone(), target.clone())
        }
        _ => return,
    };
    let preset = args.iter().position(|a| a == "--preset").and_then(|i| args.get(i + 1)).cloned();
    let (outcome, detail) = match outcome {
        Ok(_) => (verso_api::SwitchOutcome::Ok, None),
        Err(Failure::Refused(why)) => (verso_api::SwitchOutcome::Refused, Some(why.clone())),
        Err(other) => (verso_api::SwitchOutcome::Failed, Some(describe(other))),
    };
    let row = crate::db::NewSwitch {
        kind,
        target,
        preset,
        actor: actor.into(),
        duration_ms: started.elapsed().as_millis() as u64,
        outcome,
        detail: detail.filter(|d| !d.is_empty()),
    };
    let app = app.clone();
    tokio::spawn(async move {
        if let Err(e) = app.db.call(move |c| crate::db::log_switch(c, &row)).await {
            eprintln!("cannot record the station change: {e}");
        }
    });
}

/// A driver call that changes nothing on the station but needs its own time limit, such as an update check.
pub async fn call_driver(app: &App, args: Vec<String>, timeout: Duration) -> Result<(), Failure> {
    let Some(driver) = &app.engines.station else { return Err(Failure::Unavailable) };
    call(driver.as_ref(), args, timeout).await.map(|_| ())
}

pub(crate) async fn call(driver: &dyn Driver, args: Vec<String>, timeout: Duration) -> Result<Reply, Failure> {
    let what = args.first().cloned().unwrap_or_default();
    let reply = match tokio::time::timeout(timeout, driver.run(args)).await {
        Err(_) => return Err(Failure::Failed(format!("the station driver did not finish {what} in {timeout:?}"))),
        Ok(Err(e)) => return Err(Failure::Failed(format!("cannot run the station driver: {e}"))),
        Ok(Ok(reply)) => reply,
    };
    let reason = || last_line(&reply.stderr).unwrap_or_else(|| format!("{what}: exit code {}", reply.code));
    match reply.code {
        0 => Ok(reply),
        3 => Err(Failure::Refused(reason())),
        4 => Err(Failure::Unknown(reason())),
        _ => Err(Failure::Failed(format!("the station driver failed: {}", reason()))),
    }
}

fn last_line(text: &str) -> Option<String> {
    text.lines().map(str::trim).rfind(|l| !l.is_empty()).map(Into::into)
}

/// Without a driver: the engines the server is set up with, running if they answer.
async fn configured(app: &App) -> Vec<Engine> {
    let mut engines = Vec::new();
    let probe = |url: String| async move {
        let answer = app.http.get(&url).timeout(Duration::from_secs(2)).send().await;
        if answer.is_ok_and(|r| r.status().is_success()) { EngineState::Running } else { EngineState::Stopped }
    };
    if let Some(chat) = &app.engines.chat {
        let mut request = app.http.get(format!("{}/v1/models", chat.url)).timeout(Duration::from_secs(2));
        if let Some(key) = &chat.key {
            request = request.bearer_auth(key);
        }
        let running = request.send().await.is_ok_and(|r| r.status().is_success());
        engines.push(engine("chat", "Chat", "chat", if running { EngineState::Running } else { EngineState::Stopped }));
    }
    if let Some(url) = &app.engines.comfyui {
        engines.push(engine(COMFYUI_ENGINE, "ComfyUI", "images", probe(format!("{url}/system_stats")).await));
    }
    engines
}

fn engine(id: &str, title: &str, kind: &str, state: EngineState) -> Engine {
    Engine {
        engine_id: id.into(),
        title: title.into(),
        titles: Default::default(),
        kind: kind.into(),
        state,
        preset: None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use verso_api::{StationAction, Titles};

    fn titles(ru: &str) -> Titles {
        [("ru".to_owned(), ru.to_owned())].into_iter().collect()
    }

    /// A driver that hangs in a command of its own: after the timeout a reading leaves nothing, a change goes on.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_abandoned_reading_ends_with_its_commands_and_a_change_does_not() {
        use rustix::process::{Pid, Signal, kill_process, test_kill_process};
        let dir = std::env::temp_dir().join(format!("verso-driver-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&dir).unwrap();
        let program = dir.join("driver");
        std::fs::write(&program, "#!/bin/sh\nsleep 30 &\necho $! > \"$0.$1\"\nwait\n").unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let driver = Command(program);
        for (what, survives) in [("status", false), ("start", true)] {
            assert!(call(&driver, vec![what.into()], Duration::from_secs(1)).await.is_err());
            let id = std::fs::read_to_string(dir.join(format!("driver.{what}"))).unwrap();
            let pid = Pid::from_raw(id.trim().parse().unwrap()).unwrap();
            // a killed orphan is gone once init has reaped it; in a container without one it stays as a zombie
            let alive = || {
                let stat = std::fs::read_to_string(format!("/proc/{}/stat", id.trim())).unwrap_or_default();
                test_kill_process(pid).is_ok() && !stat.contains(") Z ")
            };
            for _ in 0..40 {
                if !alive() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert_eq!(alive(), survives, "{what}");
            let _ = kill_process(pid, Signal::KILL);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Answers a change once `gate` opens.
    struct Gated(Arc<tokio::sync::Semaphore>);

    impl Driver for Gated {
        fn run(&self, _: Vec<String>) -> Pending {
            let gate = self.0.clone();
            Box::pin(async move {
                let _open = gate.acquire().await;
                Ok(Reply { code: 0, stdout: b"{}".to_vec(), stderr: String::new() })
            })
        }
    }

    #[tokio::test]
    async fn a_change_whose_client_left_is_in_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let engines = crate::Engines { station: Some(Arc::new(Gated(gate.clone()))), ..Default::default() };
        let app = App::open(dir.path(), "t".into(), "a".into(), None, None, 0, engines).await.unwrap();
        let asked = change(app.clone(), "dev_1", vec!["start".into(), "llm".into()]);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), asked).await.is_err(),
            "it did not wait for the driver"
        );
        gate.add_permits(1);
        let row = async {
            loop {
                let window = crate::db::TimeWindow { since: None, until: None };
                let (rows, _) = app.db.call(move |c| crate::db::list_switches(c, None, 5, window)).await.unwrap();
                if let Some(row) = rows.into_iter().next() {
                    return row;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let row = tokio::time::timeout(Duration::from_secs(5), row).await.expect("the start is not in the journal");
        assert_eq!((row.target.as_str(), row.actor.as_str()), ("llm", "dev_1"));
    }

    #[test]
    fn the_server_clears_client_of_for_its_own_processes() {
        let process = |pid: u32| verso_api::LoadProcess {
            pid,
            name: "python3".into(),
            cpu_percent: 1.0,
            memory_bytes: 0,
            engine_id: None,
            run_id: None,
            client_of: Some("chat".into()),
            vram_bytes: None,
        };
        let mut processes = vec![process(std::process::id()), process(7), process(999)];
        let runs = std::collections::HashMap::from([(7u32, "run-7".to_owned())]);
        mark(&mut processes, std::process::id(), |pid| runs.get(&pid).cloned());
        // Verso's own proxying to the engine is not a bypass, and neither is a run's
        assert_eq!(processes[0].client_of, None);
        assert_eq!((processes[1].client_of.as_deref(), processes[1].run_id.as_deref()), (None, Some("run-7")));
        assert_eq!(processes[2].client_of.as_deref(), Some("chat"), "a stranger keeps the mark");
    }

    #[test]
    fn localized_picks_the_first_language_and_stops_at_english() {
        // cyrillic-ok: Russian test names
        let station = Station {
            controllable: true,
            engines: vec![Engine {
                engine_id: "chat".into(),
                title: "Chat".into(),
                titles: titles("Чат"), // cyrillic-ok
                kind: "chat".into(),
                state: EngineState::Stopped,
                preset: None,
                presets: vec![],
                detail: None,
                stop_confirm: Some("Chats are cut off".into()),
                stop_confirms: titles("Чаты оборвутся"), // cyrillic-ok
                speed: None,
                update: None,
                removable: false,
                address: None,
            }],
            actions: vec![StationAction {
                action_id: "free".into(),
                title: "Free up".into(),
                titles: titles("Освободить"), // cyrillic-ok
                detail: None,
                details: titles("Лишнее"), // cyrillic-ok
                confirm: Some("Close the apps?".into()),
                confirms: titles("Закрыть программы?"), // cyrillic-ok
                danger: false,
                group: None,
                active: false,
            }],
            groups: vec![],
            busy: None,
            gpu_others: vec![],
            updated_at: String::new(),
        };
        let s = |lang: &str| localized(&station, &[lang.to_owned()]);
        assert_eq!(s("ru").actions[0].title, "Освободить"); // cyrillic-ok
        // an English preference before others keeps English, past a language the name has not
        assert_eq!(s("en").actions[0].title, "Free up");
        // an English preference before a language the name has keeps English (take_while, not a skip)
        assert_eq!(localized(&station, &["en".into(), "ru".into()]).actions[0].title, "Free up");
        assert_eq!(localized(&station, &["de".into(), "ru".into()]).engines[0].title, "Чат"); // cyrillic-ok
        assert_eq!(s("ru").actions[0].confirm.as_deref(), Some("Закрыть программы?")); // cyrillic-ok
        assert_eq!(s("de").actions[0].confirm.as_deref(), Some("Close the apps?"));
        assert_eq!(s("ru").actions[0].detail, None, "a translation alone is no text");
        assert_eq!(s("ru").engines[0].stop_confirm.as_deref(), Some("Чаты оборвутся")); // cyrillic-ok
        let reason = |text: &str| localized_reason(&station, text, &["ru".into()]);
        assert_eq!(reason("Chats are cut off").as_deref(), Some("Чаты оборвутся")); // cyrillic-ok
        assert_eq!(reason("Close the apps?").as_deref(), Some("Закрыть программы?")); // cyrillic-ok
        assert_eq!(reason("another change of the station is in progress"), None);
        // the maps never go to the client
        assert!(s("ru").actions[0].titles.is_empty() && s("ru").engines[0].titles.is_empty());
        let json = serde_json::to_value(s("ru")).unwrap();
        assert!(json["engines"][0].get("stop_confirms").is_none());
        assert!(["titles", "details", "confirms"].iter().all(|k| json["actions"][0].get(k).is_none()));
    }
}
