//! Which queued runs may start now and which station engine to start for the others: a decision without I/O, taken by
//! the loop in `executor` for the server and for `verso-mock`.
//!
//! A run goes to one of three lanes. Light tools and tools without the GPU (`light` and `"gpu": false` in the
//! manifest, or a setting it names) run beside the GPU's lane, which takes one run at a time. There the runs of a running engine go first, so
//! that engines are switched rarely, and the others wait. A turn has a limit: once the lane has worked that long, it
//! takes no more runs, and the engine of the oldest run that may have the station is started. The engine stopped by
//! that is started again for the runs it left, without a new consent: they were not the ones to ask for the switch.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::time::Instant;
use verso_api::manifest::Manifest;
use verso_api::{Engine, EngineState, Station};

/// A start that failed or was refused is tried again after this time even if the station looks the same.
const START_RETRY: Duration = Duration::from_secs(60);

/// The engine is being started, or its start is the next thing the free lane does.
pub const STARTING: &str = "engine_starting";
/// Other runs or the start of another engine go first.
pub const EXECUTOR_BUSY: &str = "executor_busy";
pub const NEEDS_CONSENT: &str = "engine_switch_needed";
pub const BUSY: &str = "station_busy";
pub const UNAVAILABLE: &str = "engine_unavailable";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lane {
    Light,
    /// Heavy work that leaves the GPU alone.
    Cpu,
    /// The GPU, with the engine the tool needs, by id or by kind.
    Gpu(Option<String>),
}

impl Lane {
    /// The lane of a tool with the settings stored for it.
    pub fn of(manifest: Option<&Manifest>, settings: &Map<String, Value>) -> Self {
        match manifest {
            Some(m) if m.light => Self::Light,
            Some(m) if !m.uses_gpu(settings) => Self::Cpu,
            m => Self::Gpu(m.and_then(|m| m.needs_engine()).map(Into::into)),
        }
    }
}

/// A tool version with queued runs.
#[derive(Debug, Clone)]
pub struct Queued {
    pub id: String,
    pub version: String,
    pub lane: Lane,
    /// Whether one of its runs may stop other work.
    pub switch: bool,
}

impl Queued {
    fn key(&self) -> String {
        format!("{} {}", self.id, self.version)
    }

    pub fn engine(&self) -> Option<&str> {
        if let Lane::Gpu(Some(engine)) = &self.lane { Some(engine) } else { None }
    }
}

/// Whether the decision depends on the station at all.
pub fn needs_station(queue: &[Queued]) -> bool {
    queue.iter().any(|q| q.engine().is_some())
}

/// The station as the decision sees it.
pub enum Look<'a> {
    /// It is being read: the GPU's lane waits, the lanes beside it go on.
    Reading,
    /// `None` when it cannot be read, or when no queued run needs an engine.
    Seen(Option<&'a Station>),
}

/// The last start of an engine: the station it was tried on, whether it could switch engines, and the outcome as a
/// wait reason. While the station stays the same, the start is not repeated: the driver would refuse again.
struct Attempt {
    station: String,
    switch: bool,
    at: Instant,
    reason: &'static str,
}

/// What the decisions of one server's life leave for the next ones. Nothing of it survives a restart.
#[derive(Default)]
pub struct Memory {
    attempts: HashMap<String, Attempt>,
    /// The engines a start of the queue stopped while they had queued runs, with the preset each ran.
    stopped: HashMap<String, Option<String>>,
    /// The engines that may be stopped to bring those back: the queue started them, or they ran when it did.
    /// Anything else was started by the owner.
    ours: HashSet<String>,
    /// When the GPU's lane began to work without a pause or a switch.
    turn: Option<Instant>,
    /// Whether the GPU's lane is taken now, so that no engine can be started; the loop says so before each decision.
    pub taken: bool,
    /// The engine being started now.
    pub starting: Option<String>,
    waits: Vec<Wait>,
}

/// A queued tool version that cannot start now, with the reason.
pub type Wait = (String, String, &'static str);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub engine: String,
    /// Only for an engine that comes back; another one starts with the driver's default.
    pub preset: Option<String>,
    /// Whether it may stop other work.
    pub switch: bool,
    /// The engines running now, with the preset and whether queued runs need them.
    running: Vec<(String, Option<String>, bool)>,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub waits: Vec<Wait>,
    /// The tool versions that can start now, as `id version`, by lane.
    pub light: Vec<String>,
    pub cpu: Vec<String>,
    pub gpu: Vec<String>,
    /// The engine to start once the GPU's lane has nothing to take.
    pub start: Option<Start>,
    /// The turn is over: `gpu` is empty for the sake of `start`.
    pub turn_over: bool,
    /// Queued runs still need the GPU, beside those that wait for the user's consent.
    pub gpu_left: bool,
}

/// The part of the station that decides whether a start can succeed: speeds and details change all the time.
pub fn fingerprint(station: &Station) -> String {
    let engines = station.engines.iter().map(|e| format!("{}={:?}/{:?}", e.engine_id, e.state, e.preset));
    format!("{:?} {}", station.busy, engines.collect::<Vec<_>>().join(" "))
}

/// A tool names an engine by id or by kind (`chat`); the station's own id is what the driver starts.
pub fn find<'a>(station: &'a Station, name: &str) -> Option<&'a Engine> {
    let engines = &station.engines;
    engines.iter().find(|e| e.engine_id == name).or_else(|| engines.iter().find(|e| e.kind == name))
}

/// It runs, or nobody can say that it does not: such an engine is not stopped without a consent either.
fn active(engine: &Engine) -> bool {
    engine.state != EngineState::Stopped
}

/// `queue` has the tool version with the oldest run first; `limit` is the longest turn, zero for none.
pub fn plan(queue: &[Queued], look: &Look, memory: &mut Memory, limit: Duration, now: Instant) -> Plan {
    let mut plan = Plan::default();
    let station = match look {
        Look::Reading => None,
        Look::Seen(station) => *station,
    };
    if let Some(station) = station {
        memory.observe(queue, station);
    }
    let seen = station.map(fingerprint).unwrap_or_default();
    // The engines that could be started, that of the oldest run first.
    let mut starts: Vec<Start> = vec![];
    // The waits that depend on which of them it is, as places in `plan.waits`, with the engine each needs.
    let mut in_turn: Vec<(usize, String)> = vec![];
    for q in queue {
        let name = match &q.lane {
            Lane::Light => {
                plan.light.push(q.key());
                continue;
            }
            Lane::Cpu => {
                plan.cpu.push(q.key());
                continue;
            }
            Lane::Gpu(None) => {
                plan.gpu.push(q.key());
                continue;
            }
            Lane::Gpu(Some(name)) => name,
        };
        let reason = match (look, station.and_then(|s| Some((s, find(s, name)?)))) {
            // The reasons stay as they were until the station is known again.
            (Look::Reading, _) => match memory.waits.iter().find(|(id, v, _)| *id == q.id && *v == q.version) {
                Some((.., reason)) => reason,
                None => continue,
            },
            (_, None) => UNAVAILABLE,
            (_, Some((_, e))) if e.state == EngineState::Running => {
                plan.gpu.push(q.key());
                continue;
            }
            (_, Some((_, e))) if e.state == EngineState::Starting => STARTING,
            (_, Some((s, _))) if !s.controllable => UNAVAILABLE,
            (_, Some((s, _))) if s.busy.is_some() => BUSY,
            (_, Some((s, e))) => {
                let start = memory.start_of(queue, s, &e.engine_id);
                let same = |a: &&Attempt| a.station == seen && a.switch == start.switch;
                let last = memory.attempts.get(&start.engine).filter(same);
                if last.is_none_or(|a| now - a.at >= START_RETRY) && !starts.contains(&start) {
                    starts.push(start);
                }
                // A refusal stands until the station changes, though the start is due again: it may be an hour away,
                // and the user has to see that a consent is wanted.
                last.map_or_else(
                    || {
                        in_turn.push((plan.waits.len(), e.engine_id.clone()));
                        EXECUTOR_BUSY
                    },
                    |a| a.reason,
                )
            }
        };
        plan.waits.push((q.id.clone(), q.version.clone(), reason));
    }
    plan.gpu_left = !plan.gpu.is_empty() || plan.waits.iter().any(|(.., reason)| *reason != NEEDS_CONSENT);
    if matches!(look, Look::Reading) {
        plan.gpu.clear();
    }
    // A run without consent gets one try a turn too: the engine may not need the others stopped, and if it does, the
    // refusal is what lets the user be asked.
    let next = memory.turn.filter(|t| !limit.is_zero() && now - *t >= limit).and_then(|turn| {
        let tried = |s: &Start| memory.attempts.get(&s.engine).is_some_and(|a| a.at >= turn);
        starts.iter().find(|s| s.switch).or_else(|| starts.iter().find(|s| !tried(s)))
    });
    if let Some(start) = next {
        plan.turn_over = true;
        plan.gpu.clear();
        plan.start = Some(start.clone());
    } else {
        plan.start = starts.into_iter().next();
    }
    let free = !memory.taken && plan.gpu.is_empty();
    let next = plan.start.as_ref().filter(|_| free).map(|s| &s.engine);
    if let Some(starts) = memory.starting.as_ref().or(next) {
        for (i, _) in in_turn.iter().filter(|(_, engine)| engine == starts) {
            plan.waits[*i].2 = STARTING;
        }
    }
    memory.waits.clone_from(&plan.waits);
    plan
}

impl Memory {
    pub fn turn(&self) -> Option<Instant> {
        self.turn
    }

    /// The GPU's lane took a run.
    pub fn took(&mut self, now: Instant) {
        self.turn.get_or_insert(now);
    }

    /// The GPU's lane has nothing to take: the next run begins a new turn.
    pub fn idle(&mut self) {
        self.turn = None;
    }

    /// A start is over. `station` is the fingerprint after it, `reason` why the engine's runs wait if it did not start.
    pub fn started(&mut self, start: Start, station: String, reason: Option<&'static str>, now: Instant) {
        // One without consent that was refused changed nothing: the turn goes on, and others may end it.
        if start.switch || reason.is_none() {
            self.turn = None;
        }
        if reason.is_none() {
            self.stopped.remove(&start.engine);
            if start.switch {
                for (engine, preset, needed) in &start.running {
                    self.ours.insert(engine.clone());
                    if *needed {
                        self.stopped.entry(engine.clone()).or_insert_with(|| preset.clone());
                    }
                }
            }
            self.ours.insert(start.engine.clone());
        }
        let attempt = Attempt { station, switch: start.switch, at: now, reason: reason.unwrap_or(STARTING) };
        self.attempts.insert(start.engine, attempt);
    }

    /// Forget what the station no longer bears out: an engine that runs again or has no runs left does not have to come
    /// back, and one that stopped is the owner's if it is seen running later.
    fn observe(&mut self, queue: &[Queued], station: &Station) {
        let needed = needed(queue, station);
        let engine = |id: &str| station.engines.iter().find(|e| e.engine_id == id);
        self.stopped.retain(|id, _| needed.contains(id) && engine(id).is_some_and(|e| e.state != EngineState::Running));
        self.ours.retain(|id| engine(id).is_some_and(active));
        if self.stopped.is_empty() {
            self.ours.clear();
        }
    }

    fn start_of(&self, queue: &[Queued], station: &Station, id: &str) -> Start {
        let needed = needed(queue, station);
        let resolve = |name: &str| find(station, name).map(|e| e.engine_id.as_str());
        // A start may switch engines if any run of that engine allows it.
        let allowed = queue.iter().any(|q| q.switch && q.engine().and_then(resolve) == Some(id));
        let others = || station.engines.iter().filter(|e| e.engine_id != id && active(e));
        let back = self.stopped.get(id).filter(|_| others().all(|e| self.ours.contains(&e.engine_id)));
        Start {
            engine: id.into(),
            preset: back.cloned().flatten(),
            switch: allowed || back.is_some(),
            running: others().map(|e| (e.engine_id.clone(), e.preset.clone(), needed.contains(&e.engine_id))).collect(),
        }
    }
}

/// The station's engines that queued runs need.
fn needed(queue: &[Queued], station: &Station) -> HashSet<String> {
    queue.iter().filter_map(|q| Some(find(station, q.engine()?)?.engine_id.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    fn station(engines: &[(&str, EngineState)]) -> Station {
        let engine = |(id, state): &(&str, EngineState)| Engine {
            engine_id: (*id).into(),
            title: (*id).into(),
            titles: Default::default(),
            kind: format!("kind-{id}"),
            state: *state,
            preset: (*state == EngineState::Running).then(|| format!("{id}-preset")),
            presets: vec![],
            detail: None,
            stop_confirm: None,
            stop_confirms: Default::default(),
            speed: None,
            update: None,
            removable: false,
            address: None,
        };
        Station {
            controllable: true,
            engines: engines.iter().map(engine).collect(),
            actions: vec![],
            groups: vec![],
            busy: None,
            gpu_others: vec![],
            updated_at: String::new(),
        }
    }

    /// The engine `up` runs, the other two are stopped.
    fn only(up: &str) -> Station {
        let state = |id| if id == up { EngineState::Running } else { EngineState::Stopped };
        station(&["llm", "img", "voice"].map(|id| (id, state(id))))
    }

    fn tool(id: &str, lane: Lane, switch: bool) -> Queued {
        Queued { id: id.into(), version: "1".into(), lane, switch }
    }

    fn on(engine: &str, switch: bool) -> Queued {
        tool(&format!("t/{engine}"), Lane::Gpu(Some(engine.into())), switch)
    }

    fn reason<'a>(plan: &'a Plan, id: &str) -> Option<&'a str> {
        plan.waits.iter().find(|w| w.0 == id).map(|w| w.2)
    }

    #[test]
    fn a_tool_takes_the_lane_its_manifest_names() {
        let lane = |extra: serde_json::Value| {
            let mut m = serde_json::json!({ "schema_version": 1, "id": "t/t", "version": "1.0.0", "title": "T",
                "summary": "s", "executor": { "type": "process", "command": "true" } });
            m.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let m = Manifest::parse(&m.to_string()).unwrap();
            Lane::of(Some(&m), serde_json::json!({ "own": false }).as_object().unwrap())
        };
        assert_eq!(lane(serde_json::json!({ "light": true, "timeout_seconds": 60 })), Lane::Light);
        assert_eq!(lane(serde_json::json!({ "gpu": false })), Lane::Cpu);
        let by_setting = |name: &str| {
            let settings = serde_json::json!([{ "name": name, "type": "boolean", "default": true }]);
            lane(serde_json::json!({ "gpu": format!("{{setting.{name}}}"), "settings": settings }))
        };
        assert_eq!((by_setting("own"), by_setting("other")), (Lane::Cpu, Lane::Gpu(None)));
        // A tool that says nothing may use the GPU itself, as a speech recognizer does.
        assert_eq!(lane(serde_json::json!({})), Lane::Gpu(None));
        assert_eq!(lane(serde_json::json!({ "engine": "img" })), Lane::Gpu(Some("img".into())));
        assert_eq!(Lane::of(None, &Map::new()), Lane::Gpu(None), "it fails in its turn");
    }

    #[test]
    fn the_running_engine_goes_first_and_the_oldest_waiting_one_starts_next() {
        let queue = [on("voice", false), on("kind-img", true), on("llm", false), on("nope", true)];
        let plan = plan(&queue, &Look::Seen(Some(&only("llm"))), &mut Memory::default(), HOUR, Instant::now());
        assert_eq!(plan.gpu, ["t/llm 1"]);
        let start = plan.start.as_ref().unwrap();
        assert_eq!((start.engine.as_str(), start.switch, plan.turn_over), ("voice", false, false));
        assert_eq!(reason(&plan, "t/kind-img"), Some(EXECUTOR_BUSY));
        assert_eq!(reason(&plan, "t/nope"), Some(UNAVAILABLE));
    }

    #[test]
    fn only_the_engine_that_starts_is_said_to_start() {
        let (station, now) = (only("llm"), Instant::now());
        let look = Look::Seen(Some(&station));
        let mut memory = Memory::default();
        let mut reasons = |queue: &[Queued], taken: bool, starting: Option<&str>| {
            (memory.taken, memory.starting) = (taken, starting.map(Into::into));
            let plan = plan(queue, &look, &mut memory, HOUR, now);
            ["t/voice", "t/img"].map(|id| plan.waits.iter().find(|w| w.0 == id).unwrap().2)
        };
        let queue = [on("voice", true), on("img", true), on("llm", false)];
        assert_eq!(reasons(&queue, false, None), [EXECUTOR_BUSY; 2], "the runs of the running engine go first");
        assert_eq!(reasons(&queue[..2], true, None), [EXECUTOR_BUSY; 2], "the last of them still works");
        assert_eq!(reasons(&queue[..2], false, None), [STARTING, EXECUTOR_BUSY], "the oldest one is next");
        assert_eq!(reasons(&queue[..2], false, Some("img")), [EXECUTOR_BUSY, STARTING], "the start under way");
    }

    #[test]
    fn while_the_station_is_read_only_the_gpu_waits() {
        let queue =
            [on("img", false), on("llm", false), tool("t/l", Lane::Light, false), tool("t/c", Lane::Cpu, false)];
        let (mut memory, now) = (Memory::default(), Instant::now());
        plan(&queue, &Look::Seen(None), &mut memory, HOUR, now);
        let blind = plan(&queue, &Look::Reading, &mut memory, HOUR, now);
        assert_eq!((blind.light.len(), blind.cpu.len(), blind.gpu.len()), (1, 1, 0));
        assert!(blind.start.is_none() && blind.gpu_left);
        assert_eq!(reason(&blind, "t/img"), Some(UNAVAILABLE), "the last known reason stays");
        // A run that came meanwhile has no reason yet, and it is not free to go either.
        let late = plan(&[on("voice", false)], &Look::Reading, &mut memory, HOUR, now);
        assert!(late.waits.is_empty() && late.gpu.is_empty());
    }

    #[test]
    fn a_turn_ends_for_an_engine_that_may_have_the_station() {
        let (station, begun) = (only("img"), Instant::now());
        let queue = [on("img", false), on("voice", false), on("llm", true), tool("t/gpu", Lane::Gpu(None), false)];
        let look = Look::Seen(Some(&station));
        let mut memory = Memory::default();
        memory.took(begun);
        let before = plan(&queue, &look, &mut memory, HOUR, begun + HOUR - Duration::from_secs(1));
        assert_eq!((before.gpu.len(), before.turn_over), (2, false));
        // Consent goes before age: a start without it would most likely be refused.
        let after = plan(&queue, &look, &mut memory, HOUR, begun + HOUR);
        assert!(after.gpu.is_empty() && after.turn_over && after.gpu_left);
        assert_eq!(after.start.unwrap().engine, "llm");
        let unlimited = plan(&queue, &look, &mut memory, Duration::ZERO, begun + HOUR * 100);
        assert_eq!((unlimited.gpu.len(), unlimited.turn_over), (2, false));
        // Nobody else waits: the turn just goes on.
        let alone = plan(&queue[..1], &look, &mut memory, HOUR, begun + HOUR * 2);
        assert_eq!((alone.gpu.len(), alone.turn_over), (1, false));
    }

    #[test]
    fn a_run_without_consent_is_tried_once_a_turn() {
        let (station, begun) = (only("img"), Instant::now());
        let queue = [on("img", false), on("voice", false)];
        let look = Look::Seen(Some(&station));
        let mut memory = Memory::default();
        memory.took(begun);
        let over = plan(&queue, &look, &mut memory, HOUR, begun + HOUR);
        assert!(over.turn_over);
        memory.started(over.start.unwrap(), fingerprint(&station), Some(NEEDS_CONSENT), begun + HOUR);
        let refused = plan(&queue, &look, &mut memory, HOUR, begun + HOUR);
        assert_eq!((refused.gpu.len(), reason(&refused, "t/voice")), (1, Some(NEEDS_CONSENT)));
        // The refusal is old, and still it does not hold up the lane again.
        let later = plan(&queue, &look, &mut memory, HOUR, begun + HOUR + START_RETRY);
        assert_eq!((later.gpu.len(), later.turn_over), (1, false));
        assert_eq!(reason(&later, "t/voice"), Some(NEEDS_CONSENT), "the user still sees what it waits for");
        // The consent counts at once.
        let queue = [on("img", false), on("voice", true)];
        assert!(plan(&queue, &look, &mut memory, HOUR, begun + HOUR + START_RETRY).turn_over);
    }

    #[test]
    fn a_failed_switch_leaves_the_next_turn_to_the_running_engine() {
        let (station, begun) = (only("img"), Instant::now());
        let queue = [on("img", false), on("voice", true)];
        let look = Look::Seen(Some(&station));
        let mut memory = Memory::default();
        memory.took(begun);
        let start = plan(&queue, &look, &mut memory, HOUR, begun + HOUR).start.unwrap();
        memory.started(start, fingerprint(&station), Some(BUSY), begun + HOUR);
        memory.took(begun + HOUR);
        let soon = plan(&queue, &look, &mut memory, HOUR, begun + HOUR + START_RETRY * 2);
        assert_eq!((soon.gpu.len(), soon.turn_over), (1, false));
        assert!(plan(&queue, &look, &mut memory, HOUR, begun + HOUR * 2).turn_over);
        assert!(memory.stopped.is_empty(), "nothing was stopped");
    }

    /// The images were stopped in favour of the voice with runs left.
    fn after_a_switch(now: Instant) -> Memory {
        let mut memory = Memory::default();
        let queue = [on("img", false), on("voice", true)];
        memory.took(now - HOUR);
        let start = plan(&queue, &Look::Seen(Some(&only("img"))), &mut memory, HOUR, now).start.unwrap();
        memory.started(start, fingerprint(&only("voice")), None, now);
        memory
    }

    #[test]
    fn the_stopped_engine_comes_back_with_its_preset() {
        let now = Instant::now();
        let mut memory = after_a_switch(now);
        // The voice has its own turn, and then the images are started without a new consent.
        memory.took(now);
        let queue = [on("img", false), on("voice", false)];
        let voice = plan(&queue, &Look::Seen(Some(&only("voice"))), &mut memory, HOUR, now);
        assert_eq!((voice.gpu.len(), voice.turn_over, reason(&voice, "t/img")), (1, false, Some(EXECUTOR_BUSY)));
        let back = plan(&queue[..1], &Look::Seen(Some(&only("voice"))), &mut memory, HOUR, now).start.unwrap();
        assert_eq!((back.engine.as_str(), back.preset.as_deref(), back.switch), ("img", Some("img-preset"), true));
        let turns = plan(&queue, &Look::Seen(Some(&only("voice"))), &mut memory, HOUR, now + HOUR);
        assert!(turns.turn_over, "a long flow of the voice gives the station back too");
        memory.started(back, fingerprint(&only("img")), None, now);
        // Its return is over: the next one needs a consent as ever.
        let next = plan(&queue[..1], &Look::Seen(Some(&only("llm"))), &mut memory, HOUR, now).start.unwrap();
        assert!(!next.switch);
    }

    #[test]
    fn the_stopped_engine_does_not_push_out_the_owners_work() {
        let now = Instant::now();
        let queue = [on("img", false)];
        // The owner started the chat after the switch.
        let start = plan(&queue, &Look::Seen(Some(&only("llm"))), &mut after_a_switch(now), HOUR, now).start.unwrap();
        assert_eq!((start.engine.as_str(), start.switch), ("img", false));
        // The voice stopped and was started again: it is the owner's now.
        let mut memory = after_a_switch(now);
        plan(&queue, &Look::Seen(Some(&only(""))), &mut memory, HOUR, now);
        assert!(!plan(&queue, &Look::Seen(Some(&only("voice"))), &mut memory, HOUR, now).start.unwrap().switch);
        // Without runs of its own left there is nothing to come back for.
        let mut memory = after_a_switch(now);
        plan(&[on("voice", false)], &Look::Seen(Some(&only("voice"))), &mut memory, HOUR, now);
        assert!(memory.stopped.is_empty());
    }

    #[test]
    fn gpu_work_left_is_all_but_consent_and_the_other_lanes() {
        let station = only("llm");
        let look = Look::Seen(Some(&station));
        let (mut memory, now) = (Memory::default(), Instant::now());
        let left = |queue: &[Queued], memory: &mut Memory| plan(queue, &look, memory, HOUR, now).gpu_left;
        let beside = [tool("t/l", Lane::Light, false), tool("t/c", Lane::Cpu, false)];
        assert!(!left(&beside, &mut memory));
        assert!(left(&[tool("t/gpu", Lane::Gpu(None), false)], &mut memory));
        assert!(left(&[on("llm", false)], &mut memory) && left(&[on("img", false)], &mut memory));
        let start = plan(&[on("img", false)], &look, &mut memory, HOUR, now).start.unwrap();
        memory.started(start, fingerprint(&station), Some(NEEDS_CONSENT), now);
        assert!(!left(&[on("img", false)], &mut memory), "a run that waits for consent holds nothing back");
    }
}
