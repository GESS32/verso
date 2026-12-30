//! ComfyUI (github.com/Comfy-Org/ComfyUI) from its own folder, a Git checkout with a Python environment: the commands
//! of the form `comfyui` (templates.rs), and its updates — `verso-station-driver comfyui update-check FOLDER` and
//! `comfyui update FOLDER PYTHON UNIT PORT [OPTION…]`.
//!
//! The station follows the releases and never goes back. A release with a patch number is often made beside the main
//! branch, so a plain `git clone` may be ahead of it: such a release is not offered, the next one that contains the
//! installed commit is.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{Fail, Output, answers, find_program, get, quick, run};

/// The whole of `update`, within the driver's own limit, and what must be left of it when the packages are in: the
/// trial, a start that fails, the return to the old version and its start.
const UPDATE: Duration = Duration::from_secs(13 * 60);
const RETURN: Duration = Duration::from_secs(400);
/// ComfyUI with many nodes of others takes a while to start.
const START: Duration = Duration::from_secs(120);
const TRIAL: Duration = Duration::from_secs(90);
/// One of them at a time, and the trial brings its own.
const VRAM: [&str; 6] = ["--gpu-only", "--highvram", "--normalvram", "--lowvram", "--novram", "--cpu"];
const TORCH: [&str; 3] = ["torch", "torchvision", "torchaudio"];
const USAGE: &str =
    "usage: verso-station-driver comfyui update-check FOLDER | update FOLDER PYTHON UNIT PORT [OPTION…]";

pub fn command(args: &[&str]) -> Result<String, Fail> {
    match args {
        ["update-check", folder] => {
            let current = version(Path::new(folder)).map_err(|why| Fail(1, why))?;
            let (new, detail) = newer(Path::new(folder), &current).map_err(|why| Fail(1, why))?;
            Ok(json!({ "current": current, "available": new, "detail": detail }).to_string())
        }
        ["update", folder, python, unit, port, options @ ..] => {
            let port = port.parse().map_err(|_| Fail(2, USAGE.into()))?;
            let options = options.iter().map(|o| (*o).to_owned()).collect();
            Install { folder: folder.into(), python: python.into(), unit: (*unit).into(), port, options }.update()
        }
        _ => Err(Fail(2, USAGE.into())),
    }
}

/// Where people usually have it: by the README of ComfyUI, and by its installer comfy-cli.
pub fn usual_folder() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    ["ComfyUI", "comfyui", "comfy/ComfyUI"].map(|f| home.join(f)).into_iter().find(|f| f.join("main.py").is_file())
}

/// The Python of the environment beside `main.py`. The link is not followed: Python finds its environment by it.
pub fn usual_python(folder: &Path) -> Option<PathBuf> {
    let places = [".venv", "venv", "../.venv", "../venv"].map(|v| folder.join(v).join("bin/python"));
    places.into_iter().find(|p| crate::executable(p))
}

/// What asks ComfyUI whether it is ready.
pub fn ready(port: &str) -> String {
    format!("http://127.0.0.1:{port}/system_stats")
}

pub struct Install {
    pub folder: PathBuf,
    pub python: PathBuf,
    pub unit: String,
    pub port: u16,
    pub options: Vec<String>,
}

impl Install {
    /// The same words as the settings keep, so that an update starts what the station starts.
    pub fn start(&self) -> Vec<String> {
        let unit = format!("--unit={}", self.unit);
        let folder = format!("--working-directory={}", self.folder.display());
        let mut words = argv(&["systemd-run", "--user", "--quiet", "--collect", &unit, &folder, "--"]);
        words.extend([self.python.display().to_string(), self.folder.join("main.py").display().to_string()]);
        words.extend(argv(&["--listen", "127.0.0.1", "--port", &self.port.to_string(), "--disable-auto-launch"]));
        words.extend(self.options.iter().cloned());
        words
    }

    pub fn stop(&self) -> Vec<String> {
        argv(&["systemctl", "--user", "stop", &self.unit])
    }

    pub fn update_command(&self) -> Vec<String> {
        let (folder, python) = (self.folder.display().to_string(), self.python.display().to_string());
        let port = self.port.to_string();
        let mut words = argv(&[crate::DRIVER, "comfyui", "update", &folder, &python, &self.unit, &port]);
        words.extend(self.options.iter().cloned());
        words
    }

    fn update(&self) -> Result<String, Fail> {
        let failed = |why: String| Fail(1, why);
        let until = Instant::now() + UPDATE;
        let running = std::env::var("VERSO_ENGINE_RUNNING").is_ok_and(|v| v == "1");
        let old = version(&self.folder).map_err(failed)?;
        // the release is downloaded here, while ComfyUI works
        let new = match newer(&self.folder, &old).map_err(failed)? {
            (Some(new), _) => new,
            (None, Some(why)) => return Err(failed(why)),
            (None, None) => return Ok(format!("ComfyUI {old} is up to date")),
        };
        if running {
            if !quick(&argv(&["systemctl", "--user", "is-active", "-q", &self.unit])).ok() {
                return Err(failed("ComfyUI was not started by the station: stop it first".into()));
            }
            // its editor queues work the station does not know about
            let queued = get(&format!("http://127.0.0.1:{}/queue", self.port), Duration::from_secs(5));
            let jobs = queued.map_or(0, |q| jobs(&q));
            if jobs > 0 {
                return Err(Fail(3, format!("ComfyUI has {jobs} job(s) in its queue")));
            }
            let out = run(&self.stop(), &BTreeMap::new(), Duration::from_secs(60));
            if !out.ok() {
                return Err(failed(format!("ComfyUI did not stop: {}", out.last_line())));
            }
        }
        let result = self.switch(&old, &new, running, until);
        if running && result.is_err() && !self.answers() {
            self.launch().map_err(|why| failed(format!("{}; {why}", result.as_ref().unwrap_err())))?;
        }
        result.map(|()| format!("ComfyUI {old} -> {new}")).map_err(failed)
    }

    /// Put the release in place and try it; whatever fails, the version before is back.
    fn switch(&self, old: &str, new: &str, running: bool, until: Instant) -> Result<(), String> {
        let left = || until.saturating_duration_since(Instant::now()).saturating_sub(RETURN);
        // the branch, when there is one: a return leaves the folder as it was
        let branch = git(&self.folder, &["symbolic-ref", "--short", "-q", "HEAD"]);
        let place = if branch.ok() { branch } else { git(&self.folder, &["rev-parse", "HEAD"]) };
        let place = place.text.trim().to_owned();
        let torch = self.torch()?;
        // nodes that do not load today are not the fault of the new version
        let broken = self.trial(TRIAL)?;
        let tag = format!("v{new}");
        let go = || {
            // the packages first: if the computer goes off between the two, the next check offers the update again
            self.packages(&tag, &torch, left())?;
            checkout(&self.folder, &tag)?;
            let lost: Vec<_> = self.trial(TRIAL)?.difference(&broken).cloned().collect();
            if !lost.is_empty() {
                return Err(format!("these nodes do not load in it: {}", lost.join(", ")));
            }
            if running { self.launch() } else { Ok(()) }
        };
        let Err(why) = go() else { return Ok(()) };
        let _ = quick(&self.stop());
        let back = checkout(&self.folder, &place).and_then(|()| self.packages("HEAD", &torch, RETURN / 4));
        Err(match back {
            Ok(()) => format!("ComfyUI {new} does not work here, {old} is back: {why}"),
            Err(more) => format!("ComfyUI {new} does not work here: {why}. The return to {old} failed too: {more}"),
        })
    }

    /// The build of PyTorch is for this very card, and a package must not bring another one.
    fn torch(&self) -> Result<String, String> {
        let code = "import importlib.metadata as m, sys\nfor p in sys.argv[1:]:\n  try: print(f'{p}=={m.version(p)}')\n  \
                    except m.PackageNotFoundError: pass";
        let python = self.python.display().to_string();
        let mut words = argv(&[&python, "-c", code]);
        words.extend(argv(&TORCH));
        let out = quick(&words);
        if out.ok() { Ok(out.text) } else { Err(format!("Python does not start: {}", out.last_line())) }
    }

    /// The packages the version `at` asks for.
    fn packages(&self, at: &str, torch: &str, limit: Duration) -> Result<(), String> {
        let wanted = git(&self.folder, &["show", &format!("{at}:requirements.txt")]);
        if !wanted.ok() {
            return Err(wanted.last_line().to_owned());
        }
        let dir = tempfile::tempdir().map_err(|e| format!("no temporary folder: {e}"))?;
        let (list, pins) = (dir.path().join("requirements.txt"), dir.path().join("torch.txt"));
        std::fs::write(&list, &wanted.text).and_then(|()| std::fs::write(&pins, torch)).map_err(|e| e.to_string())?;
        let (python, list, pins) = (self.python.display().to_string(), list.display().to_string(), pins.display());
        let pins = pins.to_string();
        // an environment made by uv has no pip of its own
        let uv = find_program("uv").or_else(|| find_program("~/.local/bin/uv")).map(|p| p.display().to_string());
        let command = match uv {
            _ if quick(&argv(&[&python, "-m", "pip", "--version"])).ok() => {
                argv(&[&python, "-m", "pip", "install", "--disable-pip-version-check", "-q", "-r", &list, "-c", &pins])
            }
            Some(uv) => argv(&[&uv, "pip", "install", "-q", "--python", &python, "-r", &list, "-c", &pins]),
            None => return Err("this Python has no pip".into()),
        };
        let out = run(&command, &BTreeMap::new(), limit);
        if out.ok() { Ok(()) } else { Err(format!("its packages were not installed: {}", problem(&out))) }
    }

    /// Start ComfyUI without the GPU up to the point where it would serve; the nodes that did not load.
    fn trial(&self, limit: Duration) -> Result<BTreeSet<String>, String> {
        let main = self.folder.join("main.py").display().to_string();
        // Python has to find the folder's own files; the port is not opened
        let mut words = argv(&["env", "-C", &self.folder.display().to_string(), &self.python.display().to_string()]);
        words.extend(argv(&[&main, "--quick-test-for-ci", "--disable-auto-launch", "--cpu"]));
        words.extend(self.options.iter().filter(|o| !VRAM.contains(&o.as_str())).cloned());
        let out = run(&words, &BTreeMap::new(), limit);
        if out.ok() { Ok(not_loaded(&out.text)) } else { Err(format!("it does not start: {}", problem(&out))) }
    }

    fn answers(&self) -> bool {
        answers(&ready(&self.port.to_string()), Duration::from_secs(2))
    }

    fn launch(&self) -> Result<(), String> {
        let out = run(&self.start(), &BTreeMap::new(), Duration::from_secs(30));
        if !out.ok() {
            return Err(format!("ComfyUI did not start: {}", out.last_line()));
        }
        let until = Instant::now() + START;
        while !self.answers() {
            if Instant::now() >= until {
                return Err(format!("ComfyUI did not answer within {} s", START.as_secs()));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        Ok(())
    }
}

fn argv(words: &[&str]) -> Vec<String> {
    crate::argv(words)
}

fn git_for(folder: &Path, args: &[&str], limit: Duration) -> Output {
    let mut words = argv(&["git", "-C", &folder.display().to_string()]);
    words.extend(argv(args));
    // a repository that wants a password is an error, not a question
    run(&words, &BTreeMap::from([("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())]), limit)
}

fn git(folder: &Path, args: &[&str]) -> Output {
    git_for(folder, args, Duration::from_secs(20))
}

fn checkout(folder: &Path, place: &str) -> Result<(), String> {
    // a clone without old files downloads them now
    let out = git_for(folder, &["-c", "advice.detachedHead=false", "checkout", "-q", place], Duration::from_secs(30));
    if out.ok() { Ok(()) } else { Err(format!("git checkout {place}: {}", problem(&out))) }
}

fn version(folder: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(folder.join("comfyui_version.py")).unwrap_or_default();
    let line = text.lines().find_map(|l| l.strip_prefix("__version__ = "));
    line.map(|v| v.trim().trim_matches('"').to_owned())
        .filter(|v| number(v).is_some())
        .ok_or_else(|| format!("{} names no version of ComfyUI", folder.display()))
}

/// `0.50.1`; anything else is no release.
fn number(version: &str) -> Option<[u32; 3]> {
    let parts = version.split('.').map(|p| p.parse().ok()).collect::<Option<Vec<u32>>>()?;
    parts.try_into().ok()
}

/// The releases newer than `current` in a list of tags, the newest first.
fn releases(tags: &str, current: &str) -> Vec<String> {
    let tags = tags.lines().filter_map(|l| l.rsplit('/').next()?.strip_prefix('v'));
    let mut newer: Vec<_> = tags.filter_map(|v| Some((number(v)?, v.to_owned()))).collect();
    newer.retain(|(n, _)| Some(*n) > number(current));
    newer.sort();
    newer.dedup();
    newer.into_iter().rev().map(|(_, v)| v).collect()
}

/// The release to install, already downloaded into the repository; without one, why this folder is not updated.
fn newer(folder: &Path, current: &str) -> Result<(Option<String>, Option<String>), String> {
    if !folder.join(".git").exists() {
        return Ok((None, Some("ComfyUI is not a Git checkout: update it the way you installed it".into())));
    }
    let changed = git(folder, &["status", "--porcelain", "--untracked-files=no"]);
    if !changed.ok() {
        return Err(problem(&changed));
    }
    if let Some(file) = changed.text.lines().next() {
        let file = file.get(3..).unwrap_or(file);
        return Ok((None, Some(format!("files of ComfyUI were changed here, such as {file}: it is not updated"))));
    }
    let shallow = git(folder, &["rev-parse", "--is-shallow-repository"]).text.trim() == "true";
    let limit = Duration::from_secs(90);
    if shallow {
        // all the tags would bring the whole history
        let out = git_for(folder, &["ls-remote", "--tags", "--refs", "origin", "v*"], limit);
        if !out.ok() {
            return Err(problem(&out));
        }
        let Some(new) = releases(&out.text, current).into_iter().next() else { return Ok((None, None)) };
        let tag = format!("+refs/tags/v{new}:refs/tags/v{new}");
        let out = git_for(folder, &["fetch", "-q", "--depth", "1", "--no-tags", "origin", &tag], limit);
        return if out.ok() { Ok((Some(new), None)) } else { Err(problem(&out)) };
    }
    let out = git_for(folder, &["fetch", "-q", "--no-tags", "origin", "+refs/tags/v*:refs/tags/v*"], limit);
    if !out.ok() {
        return Err(problem(&out));
    }
    let list = releases(&git(folder, &["tag", "--list", "v*"]).text, current);
    // a release goes to any later one; another commit only to a release that has it
    let same = format!("v{current}^{{commit}}");
    let release = git(folder, &["rev-parse", "-q", "--verify", &same]).text == git(folder, &["rev-parse", "HEAD"]).text;
    let has = |v: &String| release || git(folder, &["merge-base", "--is-ancestor", "HEAD", &format!("v{v}")]).ok();
    Ok((list.into_iter().find(has), None))
}

fn jobs(queue: &str) -> usize {
    let queue: Value = serde_json::from_str(queue).unwrap_or_default();
    ["queue_running", "queue_pending"].iter().filter_map(|k| Some(queue[k].as_array()?.len())).sum()
}

/// The folders and files of nodes ComfyUI says it could not import.
fn not_loaded(log: &str) -> BTreeSet<String> {
    let failed = log.lines().filter_map(|l| l.split_once("IMPORT FAILED")?.1.split_once(": ").map(|(_, name)| name));
    failed.filter_map(|name| Some(Path::new(name.trim()).file_name()?.to_str()?.to_owned())).collect()
}

/// The line that says what went wrong: tools print advice after it.
fn problem(out: &Output) -> String {
    let named = |l: &&str| ["ERROR:", "error:", "fatal:"].iter().any(|w| l.trim_start().starts_with(w));
    out.text.lines().find(named).map_or_else(|| out.last_line(), str::trim).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_later_releases_are_offered() {
        let tags = "a\trefs/tags/v0.5.1\nb\trefs/tags/v0.50.0\nv0.50.1\nv0.51.0-rc1\nlatest\nv0.49.3\nv0.50.0\n";
        assert_eq!(releases(tags, "0.49.3"), ["0.50.1", "0.50.0"]);
        assert!(releases(tags, "0.50.1").is_empty());
    }

    #[test]
    fn the_log_names_the_nodes_that_did_not_load() {
        let log = "Import times for custom nodes:\n   0.0 seconds: /c/custom_nodes/good\n   \
                   0.1 seconds (IMPORT FAILED): /c/custom_nodes/My Nodes\nIMPORT FAILED: nodes_x.py\n";
        assert_eq!(not_loaded(log).into_iter().collect::<Vec<_>>(), ["My Nodes", "nodes_x.py"]);
        assert_eq!(jobs(r#"{"queue_running": [[1]], "queue_pending": [[2], [3]]}"#), 3);
        assert_eq!(jobs("no JSON"), 0);
    }

    #[test]
    fn a_failure_is_told_by_its_first_error() {
        let out = |text: &str| Output { code: Some(1), text: text.into(), timed_out: false };
        assert_eq!(problem(&out("x\nERROR: no match for a==1\nnotice: a new pip\n")), "ERROR: no match for a==1");
        assert_eq!(problem(&out("Traceback\nImportError: y\n")), "ImportError: y");
    }
}
