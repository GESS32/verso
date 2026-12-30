//! Engines added without writing settings by hand: the templates a client shows as a form (`engine-templates`), and
//! the settings of an engine made from the filled one (`engine-add`). The commands are written here and never come
//! from a client: it sends only the values of the declared fields.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use verso_api::{EngineChoice, EngineField, EngineTemplate};

use crate::comfyui::{self, Install};
use crate::{DRIVER, Output, argv, find_program, quick, strata};

/// Why the values make no engine: the field, and the reason. Reasons without data in them are fixed texts, so that a
/// client can translate them.
pub struct Wrong(pub &'static str, pub String);

/// The words tools and clients know an engine's purpose by (docs/engines.md); the window has the same names.
const KINDS: [(&str, &str); 10] = [
    ("chat", "Chat"),
    ("images", "Images"),
    ("3d", "3D models"),
    ("upscale", "Upscaling"),
    ("video", "Video"),
    ("voice", "Speech from text"),
    ("transcribe", "Text from speech"),
    ("music", "Music and sounds"),
    ("embeddings", "Search by meaning (embeddings)"),
    ("other", "Something else"),
];

fn field(id: &str, title: &str, kind: &str) -> EngineField {
    EngineField {
        field_id: id.into(),
        title: title.into(),
        kind: kind.into(),
        required: false,
        default: None,
        detail: None,
        choices: vec![],
    }
}

fn required(f: EngineField) -> EngineField {
    EngineField { required: true, ..f }
}

fn default(f: EngineField, value: &str) -> EngineField {
    EngineField { default: Some(value.into()), ..f }
}

fn detail(f: EngineField, text: &str) -> EngineField {
    EngineField { detail: Some(text.into()), ..f }
}

fn kind() -> EngineField {
    let choices = KINDS.map(|(id, title)| EngineChoice { choice_id: id.into(), title: title.into() }).to_vec();
    let field = detail(
        field("kind", "What it does", "choice"),
        "Tools find the engine by it. ComfyUI is Images, even if it makes video too",
    );
    EngineField { choices, ..default(field, "chat") }
}

fn gpu() -> EngineField {
    detail(
        default(field("gpu", "Uses the GPU", "switch"), "true"),
        "Starting it stops the other engines of the GPU, after a question",
    )
}

fn address() -> EngineField {
    detail(
        field("address", "Address when ready", "text"),
        "A page that answers once the engine is ready, such as http://127.0.0.1:8188/. Empty: ready as soon as it runs",
    )
}

/// What can be added on this machine: a template whose program is missing is not offered.
pub fn templates() -> Vec<EngineTemplate> {
    let mut list = vec![];
    if find_program("systemd-run").is_some() {
        let server = find_program("llama-server").map(|p| p.display().to_string());
        list.push(EngineTemplate {
            template_id: "llama-cpp".into(),
            title: "llama.cpp".into(),
            detail: Some("A chat model from a GGUF file".into()),
            fields: vec![
                default(required(field("title", "Name", "text")), "llama.cpp"),
                required(field("model", "Model file (GGUF)", "path")),
                EngineField { default: server, ..required(field("program", "Program llama-server", "path")) },
                detail(
                    default(required(field("port", "Port", "port")), "8080"),
                    "The chat of Verso talks to the address in the server's settings, usually port 8080",
                ),
                detail(
                    default(required(field("context", "Context, tokens", "number")), "8192"),
                    "A longer one takes more GPU memory; 0 is all the model can do",
                ),
            ],
        });
    }
    if find_program("systemd-run").is_some() && strata::program().is_some() {
        list.push(EngineTemplate {
            template_id: "strata".into(),
            title: "Strata".into(),
            detail: Some("Chat models saved as presets in Strata".into()),
            fields: vec![default(required(field("title", "Name", "text")), "Strata")],
        });
    }
    if find_program("systemd-run").is_some() || find_program("docker").is_some() {
        list.push(EngineTemplate {
            template_id: "comfyui".into(),
            title: "ComfyUI".into(),
            detail: Some("Pictures, video and sound by workflows, from the folder it is installed in".into()),
            fields: vec![
                default(required(field("title", "Name", "text")), "ComfyUI"),
                EngineField {
                    default: comfyui::usual_folder().map(|f| f.display().to_string()),
                    ..detail(
                        required(field("folder", "Folder of ComfyUI", "folder")),
                        "The one with main.py, or with the Compose file that runs it",
                    )
                },
                default(required(field("port", "Port", "port")), "8188"),
                detail(
                    field("python", "Python of ComfyUI", "path"),
                    "Empty: the environment .venv or venv in the folder",
                ),
                detail(field("options", "Startup options", "text"), "Added to main.py, such as --lowvram"),
            ],
        });
    }
    if find_program("docker").is_some() {
        list.push(EngineTemplate {
            template_id: "compose".into(),
            title: "Docker Compose".into(),
            detail: Some("An engine in containers, such as ComfyUI".into()),
            fields: vec![
                required(field("title", "Name", "text")),
                required(field("file", "Compose file", "path")),
                detail(field("service", "Service in the file", "text"), "Empty: all of them"),
                address(),
                kind(),
                gpu(),
            ],
        });
    }
    if find_program("systemctl").is_some() {
        list.push(EngineTemplate {
            template_id: "service".into(),
            title: "User service".into(),
            detail: Some("A systemd service of this user".into()),
            fields: vec![
                required(field("title", "Name", "text")),
                detail(required(field("unit", "Service", "text")), "As systemctl --user shows it"),
                address(),
                kind(),
                gpu(),
            ],
        });
    }
    list
}

/// The settings of the engine `id`, as one of `engines` in the settings file.
pub fn build(template: &EngineTemplate, id: &str, given: &BTreeMap<String, String>) -> Result<Value, Wrong> {
    let values = checked(template, given)?;
    let get = |name: &str| values.get(name).map(String::as_str).unwrap_or_default();
    let mut engine = match template.template_id.as_str() {
        "llama-cpp" => {
            let (model, program) = (file("model", get("model"))?, file("program", get("program"))?);
            if !crate::executable(&program) {
                return Err(Wrong("program", "This file is not a program".into()));
            }
            let (port, unit) = (get("port"), format!("verso-{id}.service"));
            json!({
                "kind": "chat", "ready": format!("http://127.0.0.1:{port}/health"),
                "up": ["systemctl", "--user", "is-active", "-q", unit],
                // a unit of its own: a restart of Verso leaves the engine running
                "start": ["systemd-run", "--user", "--quiet", "--collect", format!("--unit={unit}"), "--", program,
                          "--model", model, "--host", "127.0.0.1", "--port", port, "--ctx-size", get("context"),
                          "--n-gpu-layers", "99"],
                "stop": ["systemctl", "--user", "stop", unit],
                "match": [model],
            })
        }
        "strata" => {
            let program = strata::program().ok_or_else(|| Wrong("title", "Strata is not installed".into()))?;
            let saved = strata::saved().map_err(|why| Wrong("title", why))?;
            if strata::presets(&saved).is_empty() {
                let why = "Strata has no saved presets: start a model with strata launch and save it as a preset";
                return Err(Wrong("title", why.into()));
            }
            let own = |what: &str| json!([DRIVER, "strata", what]);
            json!({
                "kind": "chat", "ready": own("ready"), "up": own("up"), "preset": own("preset"),
                "presets_from": own("presets"), "speed": own("speed"),
                "update_check": own("update-check"), "update": own("update"),
                "start": strata::start(&program, "{preset}"),
                "stop": [program, "launch", "--stop"],
                "match": ["strata"], "ports": saved.iter().map(strata::Saved::port).collect::<BTreeSet<_>>(),
                // the first start of a preset may download the model or tune it
                "start_timeout_seconds": 840,
            })
        }
        "compose" => {
            let mut engine = compose("file", &file("file", get("file"))?, get("service"))?;
            engine["kind"] = get("kind").into();
            engine
        }
        "comfyui" => {
            let folder = folder("folder", get("folder"))?;
            let ready = comfyui::ready(get("port"));
            if !folder.join("main.py").is_file() {
                let names = ["compose.yaml", "compose.yml", "docker-compose.yaml", "docker-compose.yml"];
                let Some(path) = names.map(|n| folder.join(n)).into_iter().find(|p| p.is_file()) else {
                    return Err(Wrong("folder", "There is no ComfyUI in this folder".into()));
                };
                for name in ["python", "options"] {
                    if !get(name).is_empty() {
                        return Err(Wrong(name_of(name), "Set this in the Compose file".into()));
                    }
                }
                let mut engine = compose("folder", &path, "")?;
                engine["kind"] = "images".into();
                engine["ready"] = ready.into();
                engine
            } else {
                if find_program("systemd-run").is_none() {
                    return Err(Wrong("folder", "This computer has no systemd to run it".into()));
                }
                let install = Install {
                    python: python(&folder, get("python"))?,
                    unit: format!("verso-{id}.service"),
                    port: get("port").parse().expect("checked as a port"),
                    options: get("options").split_whitespace().map(str::to_owned).collect(),
                    folder,
                };
                if install.options.iter().any(|o| o == "--port" || o.starts_with("--port=")) {
                    return Err(Wrong("options", "The port has a field of its own".into()));
                }
                json!({
                    "kind": "images", "ready": ready, "up": ["systemctl", "--user", "is-active", "-q", install.unit],
                    "start": install.start(), "stop": install.stop(),
                    "update_check": [DRIVER, "comfyui", "update-check", install.folder],
                    "update": install.update_command(),
                    "match": [install.folder.join("main.py")],
                })
            }
        }
        _ => {
            let name = get("unit");
            let unit = if name.contains('.') { name.to_owned() } else { format!("{name}.service") };
            if unit.starts_with('-') || !quick(&argv(&["systemctl", "--user", "cat", &unit])).ok() {
                return Err(Wrong("unit", "This user has no such service".into()));
            }
            json!({
                "kind": get("kind"), "up": ["systemctl", "--user", "is-active", "-q", unit],
                "start": ["systemctl", "--user", "start", unit], "stop": ["systemctl", "--user", "stop", unit],
            })
        }
    };
    engine["engine_id"] = id.into();
    engine["title"] = get("title").into();
    if !get("address").is_empty() {
        engine["ready"] = web_address(get("address"))?.into();
    }
    if get("gpu") == "false" {
        engine["gpu"] = false.into();
    }
    Ok(engine)
}

/// An engine in containers, of the project file or one service of it; `field` is where the path came from.
fn compose(field: &'static str, path: &Path, service: &str) -> Result<Value, Wrong> {
    let services = quick(&argv(&["docker", "compose", "-f", &path.display().to_string(), "config", "--services"]));
    if !services.ok() {
        return Err(Wrong(field, why(&services, "Docker does not accept this file")));
    }
    if !service.is_empty() && !services.text.lines().any(|l| l.trim() == service) {
        return Err(Wrong("service", "There is no such service in the file".into()));
    }
    let compose = |verb: &[&str]| {
        let mut command = argv(&["docker", "compose", "-f", &path.display().to_string()]);
        command.extend(argv(verb));
        command.extend((!service.is_empty()).then(|| service.to_owned()));
        command
    };
    // by the labels: a plain `docker ps` is several times cheaper than `docker compose ps`, and it is asked often
    let script = "docker ps -q --filter \"label=com.docker.compose.project.working_dir=$1\" \
                  ${2:+--filter \"label=com.docker.compose.service=$2\"} | grep -q .";
    Ok(json!({
        "up": ["sh", "-c", script, "sh", path.parent().unwrap_or(Path::new("/")), service],
        "start": compose(&["up", "-d"]), "stop": compose(&["stop"]),
        // the first start may download the images
        "start_timeout_seconds": 600,
    }))
}

/// The Python that has ComfyUI's packages: the given one, or that of the environment in the folder.
fn python(folder: &Path, given: &str) -> Result<PathBuf, Wrong> {
    let path = if given.is_empty() {
        comfyui::usual_python(folder).ok_or_else(|| {
            Wrong("python", "There is no .venv or venv in the folder: name the Python ComfyUI is installed for".into())
        })?
    } else {
        // the link stays as it is: Python finds its environment by it
        let path = full("python", given)?;
        if !crate::executable(&path) {
            return Err(Wrong("python", "This file is not a program".into()));
        }
        path
    };
    let look = "import importlib.util as u, sys; sys.exit(not u.find_spec('torch'))";
    if !quick(&argv(&[&path.display().to_string(), "-c", look])).ok() {
        return Err(Wrong("python", "This Python has no PyTorch: name the one ComfyUI is installed for".into()));
    }
    Ok(path)
}

/// The values by the rules of the fields, with the defaults of those not given.
fn checked(template: &EngineTemplate, given: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, Wrong> {
    if let Some(name) = given.keys().find(|k| !template.fields.iter().any(|f| &f.field_id == *k)) {
        return Err(Wrong("title", format!("there is no field {name} in {}", template.template_id)));
    }
    let mut values = BTreeMap::new();
    for f in &template.fields {
        let value = given.get(&f.field_id).or(f.default.as_ref()).map(|v| v.trim().to_owned()).unwrap_or_default();
        let id = name_of(&f.field_id);
        let wrong = |why: &str| Err(Wrong(id, why.into()));
        if value.is_empty() && f.required {
            return wrong("Fill in this field");
        }
        if value.chars().any(char::is_control) || (value.starts_with('-') && id != "options") {
            return wrong("This value cannot be used");
        }
        match f.kind.as_str() {
            "port" if !value.parse::<u16>().is_ok_and(|p| p > 0) => return wrong("A port is a number from 1 to 65535"),
            "number" if value.parse::<u32>().is_err() => return wrong("This must be a whole number"),
            "switch" if value != "true" && value != "false" => return wrong("This value cannot be used"),
            "choice" if !f.choices.iter().any(|c| c.choice_id == value) => return wrong("This value cannot be used"),
            "text" if f.field_id == "title" && value.chars().count() > 80 => {
                return wrong("The name is longer than 80 characters");
            }
            _ => {}
        }
        values.insert(f.field_id.clone(), value);
    }
    Ok(values)
}

/// The ID of a field as a static text: every field is one of these.
fn name_of(id: &str) -> &'static str {
    let names = [
        "title", "model", "program", "port", "context", "file", "service", "address", "kind", "gpu", "unit", "folder",
        "python", "options",
    ];
    names.into_iter().find(|n| *n == id).unwrap_or("title")
}

fn full(field: &'static str, value: &str) -> Result<PathBuf, Wrong> {
    let path = match value.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
        None => PathBuf::from(value),
    };
    if path.is_absolute() { Ok(path) } else { Err(Wrong(field, "Give the full path".into())) }
}

/// A file by its full path, links resolved: the labels of Docker Compose carry the path a project was started by.
fn file(field: &'static str, value: &str) -> Result<PathBuf, Wrong> {
    let path = full(field, value)?.canonicalize().ok().filter(|p| p.is_file());
    path.ok_or_else(|| Wrong(field, "There is no such file".into()))
}

fn folder(field: &'static str, value: &str) -> Result<PathBuf, Wrong> {
    let path = full(field, value)?.canonicalize().ok().filter(|p| p.is_dir());
    path.ok_or_else(|| Wrong(field, "There is no such folder".into()))
}

/// `8188`, `localhost:8188/x` and a full address alike.
fn web_address(value: &str) -> Result<String, Wrong> {
    let full = match value.split_once("://") {
        Some(("http", _)) => value.to_owned(),
        Some(_) => return Err(Wrong("address", "Only http:// addresses are asked".into())),
        None if value.bytes().all(|b| b.is_ascii_digit()) => format!("http://127.0.0.1:{value}"),
        None => format!("http://{value}"),
    };
    let rest = &full["http://".len()..];
    let host = rest.split('/').next().unwrap_or_default();
    let (name, port) = host.rsplit_once(':').unwrap_or((host, "80"));
    if name.is_empty() || full.contains(char::is_whitespace) || !port.parse::<u16>().is_ok_and(|p| p > 0) {
        return Err(Wrong("address", "This is not an address".into()));
    }
    Ok(if rest.contains('/') { full } else { full + "/" })
}

fn why(out: &Output, otherwise: &str) -> String {
    Some(out.last_line()).filter(|l| !l.is_empty()).unwrap_or(otherwise).to_owned()
}

/// An ID for a new engine from its name. Never the name of a kind: a tool asks for an engine by its ID first and by
/// its kind after, so an engine called `chat` would take the place of the station's own chat.
pub fn new_id(title: &str, template: &str, taken: &[&str]) -> String {
    let slug: String =
        title.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(48).collect();
    let slug = slug.split('-').filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
    let base = if slug.is_empty() { template.to_owned() } else { slug };
    let free = |id: &str| !taken.contains(&id) && !KINDS.iter().any(|(k, _)| *k == id);
    (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") }).find(|id| free(id)).unwrap_or(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_made_from_the_name_and_is_never_a_kind() {
        assert_eq!(new_id("My  Model (32k)", "compose", &[]), "my-model-32k");
        assert_eq!(new_id("Chat", "compose", &[]), "chat-2");
        assert_eq!(new_id("LLM", "compose", &["llm", "llm-2"]), "llm-3");
        assert_eq!(new_id("\u{41c}\u{43e}\u{434}\u{435}\u{43b}\u{44c}", "compose", &[]), "compose");
    }

    #[test]
    fn an_address_is_completed_or_refused() {
        let ok = |v: &str| web_address(v).ok();
        assert_eq!(ok("8188").as_deref(), Some("http://127.0.0.1:8188/"));
        assert_eq!(ok("localhost:81/x").as_deref(), Some("http://localhost:81/x"));
        for bad in ["https://a/", "http://", "http://a:0/", "a b:1", "99999"] {
            assert!(ok(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_model_gets_a_unit_of_its_own_and_bad_values_name_their_field() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().canonicalize().unwrap().join("a b.gguf");
        std::fs::write(&model, "").unwrap();
        let model = model.display().to_string();
        let template = EngineTemplate {
            template_id: "llama-cpp".into(),
            title: String::new(),
            detail: None,
            fields: vec![
                required(field("title", "", "text")),
                required(field("model", "", "path")),
                required(field("program", "", "path")),
                default(field("port", "", "port"), "8080"),
                default(field("context", "", "number"), "8192"),
            ],
        };
        let values = |pairs: &[(&str, &str)]| {
            let mut v = BTreeMap::from([("title", "M"), ("model", &model), ("program", "/bin/sh")]);
            v.extend(pairs.iter().copied());
            v.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect::<BTreeMap<_, _>>()
        };
        let engine = build(&template, "m", &values(&[])).ok().unwrap();
        assert_eq!(engine["ready"], "http://127.0.0.1:8080/health");
        let start = engine["start"].as_array().unwrap();
        assert!(start.contains(&"--unit=verso-m.service".into()) && start.contains(&model.clone().into()));
        for (id, bad) in [
            ("title", " "),
            ("model", "/no/such.gguf"),
            ("model", "a.gguf"),
            ("program", &*model),
            ("port", "0"),
            ("context", "x"),
            ("title", "--yes"),
        ] {
            assert_eq!(build(&template, "m", &values(&[(id, bad)])).err().unwrap().0, id, "{bad}");
        }
        assert!(build(&template, "m", &values(&[("start", "rm")])).is_err(), "a field nobody declared");
    }
}
