//! Strata (github.com/Niko1221/Strata) as an engine: what its own command and server say, as the commands of an engine
//! in the settings — `verso-station-driver strata ready | up | preset | presets | speed | update-check | update`. The
//! form `strata` writes them (templates.rs), and an owner may write them by hand.
//!
//! Whether a model is ready is asked from `strata launch --status`, not from its port: a model busy with a long answer
//! may not reply within seconds.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use verso_api::EngineSpeed;

use crate::{Fail, Output, find_program, get, quick, run};

/// One reading of the station asks two or three of these commands in a row, and each question starts Strata's Python:
/// its answer serves them all. Shorter than any stop or start of a model.
const KEEP: Duration = Duration::from_secs(1);
/// Answers and prompts too short to tell a speed.
const ANSWER_MIN: u64 = 16;
const READ_MIN: u64 = 2048;
/// Where Strata answers unless told otherwise.
const PORT: u16 = 8080;
/// The error code of `strata update --check` without a network, and how long to wait for one: the station checks right
/// after boot, before Wi-Fi is up, and then not again for hours.
const OFFLINE: i64 = 6;
const ONLINE_WAIT: Duration = Duration::from_secs(50);
/// The whole of `update`, within the driver's own limit, and what is left of it for the start of the model.
const UPDATE: Duration = Duration::from_secs(12 * 60);
const RESTART: Duration = Duration::from_secs(5 * 60);

/// The command of Strata. Its installer puts it into `~/.local/bin`, which the PATH of a service often lacks.
pub fn program() -> Option<PathBuf> {
    find_program("strata").or_else(|| find_program("~/.local/bin/strata"))
}

pub fn command(what: &str) -> Result<String, Fail> {
    let running = |l: &Launch| l.state == "ready";
    let exit = |yes: bool| if yes { Ok(String::new()) } else { Err(Fail(1, "no".into())) };
    match what {
        "ready" => exit(launch().as_ref().is_some_and(running)),
        "up" => exit(launch().is_some()),
        "preset" => Ok(launch().map(|l| l.name).unwrap_or_default()),
        "presets" => match saved() {
            Ok(list) => Ok(Value::from(presets(&list)).to_string()),
            Err(why) => Err(Fail(1, why)),
        },
        "speed" => {
            let status = launch().filter(running).and_then(|l| get(&format!("{}/v1/status", l.url), KEEP * 2));
            let speed = status.and_then(|text| speed(&serde_json::from_str(&text).ok()?));
            Ok(speed.map(|s| serde_json::to_string(&s).expect("the speed serializes")).unwrap_or_default())
        }
        "update-check" => update_check().map_err(|why| Fail(1, why)),
        // never 3, a refusal: the station would try it again every minute
        "update" => update().map_err(|why| Fail(1, why)),
        _ => {
            let usage =
                "usage: verso-station-driver strata ready | up | preset | presets | speed | update-check | update";
            Err(Fail(2, usage.into()))
        }
    }
}

fn words(program: &Path, args: &[&str]) -> Vec<String> {
    std::iter::once(program.display().to_string()).chain(args.iter().map(|a| (*a).to_owned())).collect()
}

/// The command that starts a preset. A scope of its own: a restart of Verso leaves the model running.
pub fn start(program: &Path, preset: &str) -> Vec<String> {
    let scope = ["--user", "--scope", "--quiet", "--collect", "--"];
    let mut command = words(Path::new("systemd-run"), &scope);
    command.extend(words(program, &["launch", "--preset", preset, "--yes", "--no-tui"]));
    command
}

/// `update_check` of an engine: the installed Strata and what `strata update` would bring.
fn update_check() -> Result<String, String> {
    let strata = program().ok_or("there is no program strata")?;
    let version = quick(&words(&strata, &["--version"]));
    let current = version.text.split_once("strata ").and_then(|(_, rest)| rest.split_whitespace().next());
    let until = Instant::now() + ONLINE_WAIT;
    loop {
        let command = words(&strata, &["update", "--check", "--output", "json"]);
        let out = run(&command, &BTreeMap::new(), Duration::from_secs(50));
        let report = answer(&out.text);
        match report {
            Some(report) if out.ok() => return Ok(found(&report, current).to_string()),
            Some(report) if report["error"]["code"] == OFFLINE && Instant::now() < until => {
                std::thread::sleep(Duration::from_secs(5));
            }
            _ => return Err(reason(&out)),
        }
    }
}

/// The JSON of `strata update`: one line, the last one when an update of Strata itself was carried on by the new one.
fn answer(text: &str) -> Option<Value> {
    text.lines().rev().find_map(|l| serde_json::from_str(l.trim()).ok().filter(Value::is_object))
}

/// Why a command of Strata failed, in its own words.
fn reason(out: &Output) -> String {
    let Some(answer) = answer(&out.text) else { return out.last_line().to_owned() };
    let failed = answer["results"].as_array().into_iter().flatten().filter_map(|r| r["error"].as_str());
    let why: Vec<&str> = answer["error"]["message"].as_str().into_iter().chain(failed).collect();
    if why.is_empty() { format!("strata ended with code {}", out.code.unwrap_or(-1)) } else { why.join("; ") }
}

/// The parts with a newer version. Strata's own `status` is asked, not the numbers: it does not offer again a version that
/// failed its test start here.
fn found(report: &Value, current: Option<&str>) -> Value {
    let mut parts = vec![];
    let mut part = |name: &str, status: &Value, installed: &Value, offered: &Value| {
        if let ("available" | "install", Some(new)) = (status.as_str().unwrap_or_default(), offered.as_str()) {
            let old = installed.as_str().map(|v| format!("{v} -> ")).unwrap_or_default();
            parts.push(format!("{name} {old}{new}"));
        }
    };
    let (control, engine) = (&report["control"], &report["engine"]);
    part("Control", &control["status"], &control["installed"], &control["offered"]);
    part("engine", &engine["status"], &engine["installed"]["version"], &engine["offered"]["version"]);
    for e in report["shape_engines"].as_array().into_iter().flatten() {
        part(e["title"].as_str().unwrap_or("engine"), &e["status"], &e["installed"], &e["offered"]);
    }
    // the owner went back to an older engine: an update would undo that
    if engine["person_chose"] == true {
        parts.clear();
    }
    if parts.is_empty() {
        let told = !matches!(engine["status"].as_str(), Some("current" | "not-used"));
        return json!({ "current": current, "available": null, "detail": engine["note"].as_str().filter(|_| told) });
    }
    let version = report["app"]["offered"].as_str().or(current).unwrap_or("a new version");
    json!({ "current": current, "available": format!("{version} ({})", parts.join(", ")), "detail": parts.join("; ") })
}

/// `update` of an engine. Strata downloads while the model answers, lets the answers in progress end, tests the new
/// engine and keeps the old one if the test fails. The model it stopped is started again here and not by its
/// `--start-again`, which would put the model into the service of Verso.
fn update() -> Result<String, String> {
    let strata = program().ok_or("there is no program strata")?;
    let preset = std::env::var("VERSO_PRESET").ok().filter(|p| !p.is_empty());
    let running = std::env::var("VERSO_ENGINE_RUNNING").is_ok_and(|v| v == "1");
    let until = Instant::now() + UPDATE;
    let limit = if running { UPDATE - RESTART } else { UPDATE };
    // an interrupted Strata keeps what it has downloaded and goes on from there the next time
    let mut command: Vec<String> = ["timeout", "--signal=INT", "--kill-after=20"].map(str::to_owned).into();
    command.push(limit.as_secs().to_string());
    command.extend(words(&strata, &["update", "--yes", "--output", "json"]));
    command.extend(running.then(|| "--stop-model".to_owned()));
    let out = run(&command, &BTreeMap::new(), limit + Duration::from_secs(30));
    let updated = match out.code {
        Some(0) => Ok(()),
        Some(124 | 137) => {
            Err(format!("not finished in {} min, the next update goes on from there", limit.as_secs() / 60))
        }
        _ => Err(reason(&out)),
    };
    forget();
    if running && launch().is_none() {
        let preset = preset.ok_or("the model was stopped for the update; start it again")?;
        let out = run(&start(&strata, &preset), &BTreeMap::new(), until.saturating_duration_since(Instant::now()));
        forget();
        if !out.ok() {
            let first = updated.err().unwrap_or_else(|| "Strata is updated".into());
            return Err(format!("{first}; {preset} did not start again: {}", out.last_line()));
        }
    }
    updated.map(|()| String::new())
}

/// A model started by `strata launch`; its name is the ID of the preset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Launch {
    name: String,
    state: String,
    url: String,
}

fn kept() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(|d| Path::new(&d).join("verso-strata.json"))
}

/// An engine has been started or stopped: the kept answer is about what was before.
pub fn forget() {
    let _ = kept().map(std::fs::remove_file);
}

/// The first launch that is ready or starting.
fn launch() -> Option<Launch> {
    let kept = kept();
    if let Some(path) = &kept
        && path.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age < KEEP))
        && let Some(now) = std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok())
    {
        return now;
    }
    let now = ask::<Launch>("--status", "running").ok().and_then(first);
    if let Some(path) = kept {
        // at once, so that a reader never sees half of it; without the file the next command only asks again
        let write = || {
            let file = tempfile::NamedTempFile::new_in(path.parent()?).ok()?;
            serde_json::to_writer(&file, &now).ok()?;
            file.persist(&path).ok()
        };
        write();
    }
    now
}

fn first(launches: Vec<Launch>) -> Option<Launch> {
    launches.into_iter().find(|l| l.state == "ready" || l.state == "starting")
}

/// A preset as `strata launch --list-presets` tells it: the choices of the launch, most of them optional.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Saved {
    name: Option<String>,
    model: Option<String>,
    model_path: Option<String>,
    custom_label: Option<String>,
    context: Option<u64>,
    port: Option<u16>,
    access: Option<String>,
    /// Never the key itself: `set` or nothing.
    api_key: Option<String>,
    no_key: bool,
}

impl Saved {
    pub fn port(&self) -> u16 {
        self.port.unwrap_or(PORT)
    }
}

/// The presets saved in Strata, the last used first: that one starts when none is named.
pub fn saved() -> Result<Vec<Saved>, String> {
    ask("--list-presets", "presets")
}

/// The same as `presets` of an engine.
pub fn presets(saved: &[Saved]) -> Vec<Value> {
    saved.iter().filter_map(preset).collect()
}

fn preset(p: &Saved) -> Option<Value> {
    let name = p.name.as_deref()?;
    let id = slug(name);
    // cut in the middle of a dash: Strata itself would not find it by this ID
    if slug(&id) != id {
        return None;
    }
    let file = p.model_path.as_deref().and_then(|m| Path::new(m).file_name()?.to_str());
    let model = p.custom_label.as_deref().or(p.model.as_deref()).or(file);
    let local = p.access.as_deref().is_none_or(|a| a == "local");
    let detail: Vec<String> = [
        model.map(str::to_owned),
        p.context.filter(|c| *c > 0).map(context),
        // these two decide whether the chat of Verso reaches it
        (p.port() != PORT).then(|| format!("port {}", p.port())),
        (p.api_key.is_some() || !(local || p.no_key)).then(|| "API key".to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let detail = (!detail.is_empty()).then(|| detail.join(" · "));
    Some(json!({ "preset_id": id, "title": name, "detail": detail }))
}

/// The size of a context as Strata writes it.
fn context(tokens: u64) -> String {
    match tokens {
        t if t.is_multiple_of(1 << 20) => format!("{}M", t >> 20),
        t if t.is_multiple_of(1 << 10) => format!("{}K", t >> 10),
        t => t.to_string(),
    }
}

/// Strata's name of a preset in files and in `--status`: lowercase letters, digits, `-` and `_`, a letter first.
/// `--preset` takes it as well as the full name.
fn slug(name: &str) -> String {
    let mut id = String::new();
    for c in name.to_lowercase().chars() {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' { c } else { '-' };
        if c != '-' || !id.ends_with('-') {
            id.push(c);
        }
    }
    let id = id.trim_matches(['-', '_']);
    let id = if id.is_empty() { "launch" } else { id };
    let letter = if id.starts_with(|c: char| c.is_ascii_lowercase()) { "" } else { "l" };
    format!("{letter}{id}").chars().take(48).collect()
}

/// The last answer from the `last_timings` of Strata's `/v1/status`.
fn speed(status: &Value) -> Option<EngineSpeed> {
    let last = status.get("last_timings")?;
    let count = |name: &str| last.get(name).and_then(Value::as_u64);
    let (tokens, read) = (count("predicted_n").filter(|n| *n >= ANSWER_MIN)?, count("prompt_n"));
    let long = read.filter(|n| *n >= READ_MIN);
    Some(EngineSpeed {
        tokens_per_second: last.get("predicted_per_second")?.as_f64()?,
        tokens,
        prompt_tokens: read.map(|n| n + count("cache_n").unwrap_or(0)),
        read_tokens: long,
        read_tokens_per_second: long.and(last.get("prompt_per_second")).and_then(Value::as_f64),
    })
}

/// The list `name` of what `strata launch WHAT` answers.
fn ask<T: DeserializeOwned>(what: &str, name: &str) -> Result<Vec<T>, String> {
    let strata = program().ok_or("there is no program strata")?;
    let out = quick(&[&strata.display().to_string(), "launch", what, "--output", "json"].map(str::to_owned));
    list(&out.text, name).ok_or_else(|| format!("strata launch {what}: {}", out.last_line()))
}

/// Strata may print lines around its JSON: the first object that has the list is taken.
fn list<T: DeserializeOwned>(text: &str, name: &str) -> Option<Vec<T>> {
    let objects = text
        .match_indices('{')
        .filter_map(|(at, _)| serde_json::Deserializer::from_str(&text[at..]).into_iter::<Value>().next()?.ok());
    let items = objects.filter_map(|mut o| Some(o.get_mut(name)?.take())).find_map(|list| match list {
        Value::Array(items) => Some(items),
        _ => None,
    })?;
    // one that is not understood does not hide the others
    Some(items.into_iter().filter_map(|i| serde_json::from_value(i).ok()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_is_what_strata_itself_offers() {
        let mut report = json!({
            "ok": true, "app": { "offered": "0.2.45" },
            "control": { "status": "available", "installed": "0.1.96", "offered": "0.1.97" },
            "engine": { "status": "current", "installed": { "version": "0.1.94" }, "offered": { "version": "0.1.94" } },
            "shape_engines": [
                { "title": "Lite", "status": "available", "installed": "0.1.94", "offered": "0.1.97" },
                { "title": "Other", "status": "none-for-this-pc", "installed": null, "offered": null }],
        });
        let new = found(&report, Some("0.2.44"));
        assert_eq!(new["current"], "0.2.44");
        assert_eq!(new["available"], "0.2.45 (Control 0.1.96 -> 0.1.97, Lite 0.1.94 -> 0.1.97)");
        assert_eq!(new["detail"], "Control 0.1.96 -> 0.1.97; Lite 0.1.94 -> 0.1.97");

        report["engine"] = json!({ "status": "available", "person_chose": true, "note": "you went back to 0.1.94",
            "installed": { "version": "0.1.94" }, "offered": { "version": "0.1.97" } });
        let back = json!({ "current": "0.2.44", "available": null, "detail": "you went back to 0.1.94" });
        assert_eq!(found(&report, Some("0.2.44")), back, "the owner's choice stays");

        let failed = json!({ "engine": { "status": "failed-before", "note": "0.1.97 failed its test start",
            "installed": { "version": "0.1.94" }, "offered": { "version": "0.1.97" } } });
        assert_eq!(found(&failed, None)["available"], Value::Null);
        assert_eq!(found(&failed, None)["detail"], "0.1.97 failed its test start");
        let first = json!({ "engine": { "status": "install", "installed": null, "offered": { "version": "0.1.97" } } });
        assert_eq!(found(&first, Some("0.2.44"))["available"], "0.2.44 (engine 0.1.97)");
        let current = json!({ "engine": { "status": "current", "note": "older in the feed" } });
        assert_eq!(found(&current, None), json!({ "current": null, "available": null, "detail": null }));
    }

    #[test]
    fn a_failed_update_says_why() {
        let why = |text: &str| reason(&Output { code: Some(6), text: text.into(), timed_out: false });
        assert_eq!(why(r#"{"ok": false, "error": {"code": 6, "message": "no internet"}}"#), "no internet");
        let results = r#"{"ok": false, "results": [{"component": "control", "status": "updated"}, {"error": "test start failed"}]}"#;
        assert_eq!(why(&format!("a note\n{results}\n")), "test start failed");
        assert_eq!(why(r#"{"ok": false}"#), "strata ended with code 6");
        assert_eq!(why("Traceback\nKeyError: 'x'\n"), "KeyError: 'x'");
    }

    #[test]
    fn a_launch_is_found_among_other_lines() {
        let row = |name: &str, state: &str| json!({ "name": name, "state": state, "url": "http://127.0.0.1:8080", "port": 8080 });
        let answer = |rows: Value| format!("a note {{not json}}\n{}\n", json!({ "ok": true, "running": rows }));
        let found = |text: &str| list::<Launch>(text, "running").and_then(first).map(|l| (l.name, l.state));
        assert_eq!(found(&answer(json!([]))), None);
        assert_eq!(
            found(&answer(json!([row("old", "stopping"), row("a", "starting")]))),
            Some(("a".into(), "starting".into()))
        );
        assert_eq!(found(&answer(json!([{ "name": 1 }, row("b", "ready")]))), Some(("b".into(), "ready".into())));
        assert!(list::<Launch>("strata: something broke", "running").is_none());
        assert!(list::<Launch>(r#"{"ok": false, "error": {"code": 2}}"#, "running").is_none());
    }

    #[test]
    fn presets_carry_what_tells_them_apart() {
        let of = |v: Value| preset(&serde_json::from_value(v).unwrap());
        let plain = json!({ "name": "IQ3_XXS 128K", "model": "IQ3_XXS", "context": 131072, "port": 8080, "access": "local", "extra": {} });
        assert_eq!(
            of(plain).unwrap(),
            json!({ "preset_id": "iq3_xxs-128k", "title": "IQ3_XXS 128K", "detail": "IQ3_XXS · 128K" })
        );
        let own =
            json!({ "name": "Own", "model_path": "/m/My.gguf", "context": 1048576, "port": 8081, "access": "lan" });
        assert_eq!(of(own).unwrap()["detail"], "My.gguf · 1M · port 8081 · API key");
        let open = json!({ "name": "Open", "access": "lan", "no_key": true, "context": null });
        assert_eq!(of(open).unwrap()["detail"], Value::Null);
        assert!(of(json!({ "model": "x" })).is_none(), "no name");
    }

    #[test]
    fn a_name_becomes_the_id_strata_gives_it() {
        for (name, id) in [
            ("Office", "office"),
            ("Q4 / 64k  (fast)", "q4-64k-fast"),
            ("8-bit", "l8-bit"),
            ("_x-", "x"),
            ("\u{41e}\u{444}\u{438}\u{441}", "launch"),
        ] {
            assert_eq!(slug(name), id, "{name}");
        }
        assert_eq!(slug(&"a".repeat(60)).len(), 48);
        let cut = format!("{} b", "a".repeat(47));
        assert!(preset(&Saved { name: Some(cut), ..Saved::default() }).is_none(), "an ID Strata would not find");
    }

    #[test]
    fn the_speed_is_that_of_the_last_long_answer() {
        let of = |v: Value| {
            speed(&json!({ "service": "strata", "last_timings": v })).map(|s| serde_json::to_value(s).unwrap())
        };
        assert_eq!(of(Value::Null), None);
        assert_eq!(of(json!({ "predicted_n": 8, "predicted_per_second": 88.0 })), None);
        assert_eq!(of(json!({ "predicted_n": 80, "predicted_per_second": null })), None);
        let mut last = json!({ "cache_n": 42278, "prompt_n": 3074, "prompt_per_second": 2410.0, "predicted_n": 965, "predicted_per_second": 97.8 });
        let long = json!({ "tokens_per_second": 97.8, "tokens": 965, "prompt_tokens": 45352, "read_tokens": 3074, "read_tokens_per_second": 2410.0 });
        assert_eq!(of(last.clone()), Some(long));
        last["prompt_n"] = 100.into();
        let short = of(last).unwrap();
        assert_eq!((&short["prompt_tokens"], &short["read_tokens_per_second"]), (&42378.into(), &Value::Null));
    }
}
