//! A simulated station driver: three engines sharing one GPU, modes, freeing the GPU and powering off. It speaks the
//! same protocol as a driver program (`verso_station::station`), so the server's parsing and errors are exercised.

use std::sync::Mutex;

use serde_json::json;
use verso_api::NetworkState;
use verso_station::station::{Driver, Pending, Reply};

pub struct Sim {
    state: Mutex<State>,
}

struct State {
    /// The engine holding the GPU and its preset.
    running: Option<(String, String)>,
    /// The engines added through the server: ID and title.
    added: Vec<(String, String)>,
    desktop: bool,
    /// The `busy` scenario: a task queue holds the GPU.
    busy: bool,
    /// What `networks` reports for the one private network of the mock.
    network_state: NetworkState,
    /// The chat engine's version, and when it was last checked for an update (`update-check`).
    chat_version: &'static str,
    checked_at: Option<String>,
}

/// The version the chat engine can be updated to, once checked.
const POWER_OFF: &str = "power off the station? Confirm to go on";
const NEWER: &str = "1.5.0";
/// What the station says before it stops the chat engine; the other engines have no such text.
const STOP_CHAT: &str = "Answers of the chat model in progress are cut off";

/// The one private network the mock's driver knows, and how the station is reached in it.
pub(crate) const NETWORK_ID: &str = "tailscale";
const NETWORK_ADDRESS: &str = "100.101.102.103";
const NETWORK_NAME: &str = "station.example.ts.net";
const NETWORK_HINT: &str = "Turn on Tailscale on this device, signed in to the same account";
/// The same hint in Russian, as the other translated strings of the mock (cyrillic-ok).
const NETWORK_HINT_RU: &str = "Включите Tailscale на этом устройстве и войдите в тот же аккаунт"; // cyrillic-ok

/// What is wrong on the station, in words a person acts on; `None` while all is well.
fn network_detail(state: NetworkState) -> Option<&'static str> {
    match state {
        NetworkState::Down => Some("Tailscale is turned off on this computer: run `tailscale up` there"),
        NetworkState::SignedOut => Some("Tailscale waits for a sign-in: run `tailscale up` on this computer"),
        NetworkState::Missing => Some("Tailscale is not installed on this computer"),
        NetworkState::Up | NetworkState::Unknown => None,
    }
}

/// ID, title, kind and presets (ID, title).
type EngineSpec = (&'static str, &'static str, &'static str, &'static [(&'static str, &'static str)]);

const ENGINES: [EngineSpec; 3] = [
    ("chat", "Chat model", "chat", &[("fast", "Fast · 32k"), ("long", "Long context · 256k")]),
    ("images", "Image generation", "images", &[("fast", "Fast start"), ("series", "Series")]),
    ("3d", "Image to 3D", "3d", &[]),
];

impl Default for Sim {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                running: Some(("chat".into(), "fast".into())),
                added: vec![],
                desktop: false,
                busy: false,
                network_state: NetworkState::Up,
                chat_version: "1.4.0",
                checked_at: None,
            }),
        }
    }
}

impl Sim {
    pub fn reset(&self, busy: bool) {
        *self.state.lock().unwrap() = State { busy, ..Self::default().state.into_inner().unwrap() };
    }

    /// What `networks` reports from now on, as `/_mock/networks/{network_id}` sets it.
    pub fn set_network_state(&self, state: NetworkState) {
        self.state.lock().unwrap().network_state = state;
    }

    fn answer(&self, args: &[String]) -> Reply {
        let mut state = self.state.lock().unwrap();
        let yes = args.iter().any(|a| a == "--yes");
        let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or_default();
        let refuse = |code, text: String| Reply { code, stdout: vec![], stderr: text };
        let changes = matches!(arg(0), "start" | "stop" | "action" | "update");
        if changes && state.busy {
            return refuse(3, "the task queue holds the GPU: wait until it finishes".into());
        }
        match arg(0) {
            "status" => {}
            "load" => {
                let chat = ENGINES.iter().find(|e| e.2 == "chat").map(|e| e.0).unwrap_or("chat");
                // the busiest processes: the engine when it runs, strangers that are nobody's, and one talking to the
                // engine's port directly; plus connections from a client the station cannot see
                let processes: Vec<_> = [
                    state.running.is_some().then(|| {
                        json!({
                            "pid": 4321, "name": "strata", "cpu_percent": 214.6, "memory_bytes": 12884901888u64,
                            "vram_bytes": 21474836480u64,
                            "engine_id": state.running.as_ref().map(|(id, _)| id.clone()),
                        })
                    }),
                    Some(json!({
                        "pid": 987, "name": "strata-vision", "cpu_percent": 137.2, "memory_bytes": 2147483648u64,
                        "vram_bytes": 2147483648u64, "engine_id": null,
                    })),
                    Some(json!({
                        "pid": 555, "name": "firefox", "cpu_percent": 12.4, "memory_bytes": 1073741824u64,
                        "engine_id": null,
                    })),
                    Some(json!({
                        "pid": 2468, "name": "python3", "cpu_percent": 3.1, "memory_bytes": 268435456u64,
                        "engine_id": null, "client_of": chat,
                    })),
                ]
                .into_iter()
                .flatten()
                .collect();
                let load = json!({
                    "processes": processes,
                    "other_clients": [
                        json!({ "address": "192.168.0.42", "engine_id": chat, "connections": 3 }),
                    ],
                });
                return Reply { code: 0, stdout: load.to_string().into_bytes(), stderr: String::new() };
            }
            "start" => {
                let id = arg(1);
                let presets = match ENGINES.iter().find(|e| e.0 == id) {
                    Some(e) => e.3,
                    None if state.added.iter().any(|a| a.0 == id) => &[],
                    None => return refuse(4, format!("unknown engine: {id}")),
                };
                let preset = match args.iter().position(|a| a == "--preset") {
                    Some(i) => arg(i + 1).to_owned(),
                    None => presets.first().map(|p| p.0.to_owned()).unwrap_or_default(),
                };
                if !preset.is_empty() && !presets.iter().any(|p| p.0 == preset) {
                    return refuse(4, format!("unknown preset of {id}: {preset}"));
                }
                if id == "chat" && preset == "long" && state.desktop {
                    return refuse(
                        3,
                        "Long context · 256k: server mode only — not enough VRAM with the desktop".into(),
                    );
                }
                if let Some((other, current)) = &state.running
                    && (*other != id || *current != preset)
                    && !yes
                {
                    if other == "chat" {
                        return refuse(3, STOP_CHAT.into());
                    }
                    return refuse(3, format!("{other} is running: starting {id} stops it, confirm to go on"));
                }
                state.running = Some((id.into(), preset));
            }
            "stop" => {
                if !ENGINES.iter().any(|e| e.0 == arg(1)) && !state.added.iter().any(|a| a.0 == arg(1)) {
                    return refuse(4, format!("unknown engine: {}", arg(1)));
                }
                if state.running.as_ref().is_some_and(|r| r.0 == arg(1)) {
                    if !yes && arg(1) == "chat" {
                        return refuse(3, STOP_CHAT.into());
                    }
                    if !yes {
                        return refuse(3, format!("stopping {} cuts work in progress, confirm to go on", arg(1)));
                    }
                    state.running = None;
                }
            }
            "action" => match arg(1) {
                "mode.server" | "mode.desktop" => {
                    if !yes && state.running.is_some() {
                        return refuse(3, "switching the mode stops the running engine, confirm to go on".into());
                    }
                    state.running = None;
                    state.desktop = arg(1) == "mode.desktop";
                }
                "free" => state.running = None,
                "poweroff" if !yes => return refuse(3, POWER_OFF.into()),
                "poweroff" => return refuse(1, "the mock station does not power off".into()),
                other => return refuse(4, format!("unknown action: {other}")),
            },
            // The one private network: only an `up` one has addresses and a name, the rest say what to do.
            "networks" => {
                let up = state.network_state == NetworkState::Up;
                let networks = json!({ "networks": [json!({
                    "network_id": NETWORK_ID, "title": "Tailscale", "state": state.network_state,
                    "detail": network_detail(state.network_state),
                    "addresses": if up { vec![NETWORK_ADDRESS] } else { vec![] },
                    "names": if up { vec![NETWORK_NAME] } else { vec![] },
                    "hint": NETWORK_HINT,
                    "hints": { "ru": NETWORK_HINT_RU },
                })] });
                return Reply { code: 0, stdout: networks.to_string().into_bytes(), stderr: String::new() };
            }
            "engine-templates" => {
                let templates = json!({ "templates": [{
                    "template_id": "service", "title": "User service", "detail": "A systemd service of this user",
                    "fields": [
                        { "field_id": "title", "title": "Name", "kind": "text", "required": true },
                        { "field_id": "port", "title": "Port", "kind": "port", "required": true, "default": "8080" },
                        { "field_id": "gpu", "title": "Uses the GPU", "kind": "switch", "default": "true" },
                    ],
                }] });
                return Reply { code: 0, stdout: templates.to_string().into_bytes(), stderr: String::new() };
            }
            "engine-add" => {
                if arg(1) != "service" {
                    return refuse(4, format!("unknown template: {}", arg(1)));
                }
                let values: serde_json::Value = serde_json::from_str(arg(2)).unwrap_or_default();
                let Some(title) = values["title"].as_str().filter(|t| !t.trim().is_empty()) else {
                    return refuse(3, "title: Fill in this field".into());
                };
                let id = (1..).map(|n| format!("added-{n}")).find(|id| state.added.iter().all(|a| &a.0 != id));
                state.added.push((id.unwrap_or_default(), title.into()));
            }
            "engine-remove" => {
                let Some(at) = state.added.iter().position(|a| a.0 == arg(1)) else {
                    return refuse(3, format!("{} is described in the settings: remove it there", arg(1)));
                };
                if state.running.as_ref().is_some_and(|r| r.0 == arg(1)) {
                    return refuse(3, format!("{} is running: stop it first", state.added[at].1));
                }
                state.added.remove(at);
            }
            // only the chat engine is updated by the mock station
            "update-check" | "update" if arg(1) != "chat" => {
                return refuse(4, format!("{} is not updated by the station", arg(1)));
            }
            "update-check" => state.checked_at = Some(verso_station::db::rfc3339(verso_station::db::now_ms())),
            "update" => {
                if state.running.as_ref().is_some_and(|r| r.0 == "chat") && !yes {
                    return refuse(3, "chat is running: the update restarts it, confirm to go on".into());
                }
                state.chat_version = NEWER;
            }
            other => return refuse(2, format!("unknown command: {other}")),
        }
        let added = state.added.iter().map(|(id, title)| {
            let running = state.running.as_ref().is_some_and(|r| &r.0 == id);
            json!({ "engine_id": id, "title": title, "kind": "other", "removable": true,
                    "state": if running { "running" } else { "stopped" } })
        });
        let engines: Vec<_> = ENGINES
            .iter()
            .map(|&(id, title, kind, presets)| {
                let running = state.running.as_ref().filter(|r| r.0 == id);
                // the long-context preset needs the whole GPU, so it asks for the mode without the desktop
                let preset = |&(p, t): &(&str, &str)| match (id, p) {
                    ("chat", "long") => json!({ "preset_id": p, "title": t, "titles": { "ru": "Длинный контекст" }, "detail": "server mode only", "requires_mode": "mode.server" }),  // cyrillic-ok
                    _ => json!({ "preset_id": p, "title": t }),
                };
                json!({
                    "engine_id": id, "title": title, "titles": engine_titles(id), "kind": kind,
                    "state": if running.is_some() { "running" } else { "stopped" },
                    "preset": running.map(|r| r.1.clone()).filter(|p| !p.is_empty()),
                    "presets": presets.iter().map(preset).collect::<Vec<_>>(),
                    "stop_confirm": (id == "chat").then_some(STOP_CHAT),
                    "stop_confirms": if id == "chat" { json!({ "ru": "Начатые ответы модели чата оборвутся" }) } else { json!({}) }, // cyrillic-ok
                    "speed": (running.is_some() && id == "chat").then(|| json!({
                        "tokens_per_second": 112.4, "tokens": 512, "prompt_tokens": 46000,
                        "read_tokens": 3074, "read_tokens_per_second": 2410.0,
                    })),
                    "update": (id == "chat").then(|| json!({
                        "current": state.checked_at.as_ref().map(|_| state.chat_version),
                        "available": state.checked_at.as_ref().filter(|_| state.chat_version != NEWER).map(|_| NEWER),
                        "checked_at": state.checked_at,
                    })),
                })
            })
            .chain(added)
            .collect();
        let mode = |id, title, ru, active| json!({ "action_id": id, "title": title, "titles": { "ru": ru }, "group": "mode", "active": active });
        let status = json!({
            "engines": engines,
            // Russian test names below for the language resolution (cyrillic-ok)
            "actions": [
                mode("mode.server", "Server mode", "Серверный режим", !state.desktop), // cyrillic-ok
                mode("mode.desktop", "Desktop", "Рабочий стол", state.desktop),        // cyrillic-ok
                { "action_id": "free", "title": "Free up the GPU", "titles": { "ru": "Освободить видеокарту" }, // cyrillic-ok
                  "detail": "Stops the running engine", "details": { "ru": "Остановит работающий движок" } }, // cyrillic-ok
                { "action_id": "poweroff", "title": "Power off", "titles": { "ru": "Выключить станцию" }, "danger": true, // cyrillic-ok
                  "detail": "Only the power button turns it back on",
                  "details": { "ru": "Включить снова можно только кнопкой" }, // cyrillic-ok
                  "confirm": POWER_OFF, "confirms": { "ru": "Выключить станцию?" } }, // cyrillic-ok
            ],
            "groups": [
                { "group_id": "mode", "title": "Mode", "titles": { "ru": "Режим" } }, // cyrillic-ok
            ],
            "busy": state.busy.then_some("the task queue is running"),
            // on the desktop with no engine running an app of the desktop holds the GPU
            "gpu_others": if state.running.is_none() && state.desktop { vec!["docker: other-model"] } else { vec![] },
        });
        Reply { code: 0, stdout: status.to_string().into_bytes(), stderr: String::new() }
    }
}

/// Russian test names of the engines, so the mock shows a translation like a station does (cyrillic-ok).
fn engine_titles(id: &str) -> serde_json::Value {
    match id {
        "chat" => json!({ "ru": "Модель чата" }),          // cyrillic-ok
        "images" => json!({ "ru": "Генерация картинок" }), // cyrillic-ok
        _ => json!({}),
    }
}

impl Driver for Sim {
    fn run(&self, args: Vec<String>) -> Pending {
        let reply = self.answer(&args);
        Box::pin(async move { Ok(reply) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(sim: &Sim, args: &str) -> Reply {
        sim.answer(&args.split(' ').map(Into::into).collect::<Vec<_>>())
    }

    #[test]
    fn engines_share_the_gpu_and_ask_before_stopping_work() {
        let sim = Sim::default();
        assert_eq!(run(&sim, "start images").code, 3);
        assert_eq!(run(&sim, "start images --preset series --yes").code, 0);
        let status: verso_api::DriverStatus = serde_json::from_slice(&run(&sim, "status").stdout).unwrap();
        let running: Vec<_> = status.engines.iter().filter(|e| e.state == verso_api::EngineState::Running).collect();
        assert_eq!((running.len(), running[0].preset.as_deref()), (1, Some("series")));
        assert_eq!(run(&sim, "start nope").code, 4);
        assert!(status.gpu_others.is_empty() && running[0].speed.is_none());
        assert_eq!(run(&sim, "action mode.desktop --yes").code, 0);
        assert_eq!(run(&sim, "start chat --preset long --yes").code, 3);
        let status: verso_api::DriverStatus = serde_json::from_slice(&run(&sim, "status").stdout).unwrap();
        assert_eq!(status.gpu_others, ["docker: other-model"]);
        let long = &status.engines[0].presets[1];
        assert_eq!(long.requires_mode.as_deref(), Some("mode.server"));
        assert_eq!(run(&sim, "action mode.server --yes").code, 0);
        assert_eq!(run(&sim, "start chat --preset long --yes").code, 0);
        let status: verso_api::DriverStatus = serde_json::from_slice(&run(&sim, "status").stdout).unwrap();
        assert!(status.engines[0].speed.as_ref().is_some_and(|s| s.tokens == 512));
        assert_eq!(run(&sim, "action free").code, 0);
        sim.reset(true);
        assert_eq!(run(&sim, "action free --yes").code, 3);
    }

    #[test]
    fn an_engine_is_added_started_and_removed() {
        let sim = Sim::default();
        let add = |values: &str| sim.answer(&["engine-add".into(), "service".into(), values.into()]).code;
        assert_eq!((add("{}"), add(r#"{"title": "Mine"}"#)), (3, 0));
        assert_eq!(run(&sim, "start added-1 --yes").code, 0);
        assert_eq!(run(&sim, "engine-remove added-1").code, 3, "it runs");
        assert_eq!(run(&sim, "stop added-1 --yes").code, 0);
        let count =
            || serde_json::from_slice::<verso_api::DriverStatus>(&run(&sim, "status").stdout).unwrap().engines.len();
        assert_eq!(count(), 4);
        assert_eq!((run(&sim, "engine-remove added-1").code, count()), (0, 3));
        assert_eq!(run(&sim, "engine-remove chat").code, 3);
    }

    #[test]
    fn the_chat_engine_is_checked_and_updated() {
        let sim = Sim::default();
        let update = |sim: &Sim| {
            let status: verso_api::DriverStatus = serde_json::from_slice(&run(sim, "status").stdout).unwrap();
            assert!(status.engines[1].update.is_none(), "only chat is updated");
            status.engines[0].update.clone().unwrap()
        };
        assert_eq!(update(&sim), verso_api::EngineUpdate::default());
        assert_eq!(run(&sim, "update-check chat").code, 0);
        assert_eq!(update(&sim).available.as_deref(), Some(NEWER));
        assert_eq!(run(&sim, "update chat").code, 3, "the running engine restarts only with consent");
        assert_eq!(run(&sim, "update chat --yes").code, 0);
        let after = update(&sim);
        assert_eq!((after.current.as_deref(), after.available), (Some(NEWER), None));
        assert_eq!(run(&sim, "update images").code, 4);
    }

    #[test]
    fn the_driver_offers_one_private_network_and_it_can_go_down() {
        let sim = Sim::default();
        let answer = |sim: &Sim| {
            let reply = run(sim, "networks").stdout;
            serde_json::from_slice::<verso_api::DriverNetworks>(&reply).unwrap()
        };
        let up = answer(&sim).networks.into_iter().next().unwrap();
        assert_eq!((up.network_id.as_str(), up.state), (NETWORK_ID, NetworkState::Up));
        assert_eq!(up.addresses, vec![NETWORK_ADDRESS.to_owned()]);
        assert_eq!(up.names, vec![NETWORK_NAME.to_owned()]);
        assert_eq!(up.hint.as_deref(), Some(NETWORK_HINT));
        sim.set_network_state(NetworkState::SignedOut);
        let out = answer(&sim).networks.into_iter().next().unwrap();
        assert!(out.addresses.is_empty() && out.names.is_empty(), "no address while it is not up");
        assert!(out.detail.is_some(), "and a reason in English");
    }
}
