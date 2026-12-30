//! The `verso.json` tool manifest (docs/tools.md): parsing, validation, run input and launch arguments.
//! The CLI (`tools validate`) and the server share this code, so they always agree about a package.

use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path};

use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const MANIFEST_FILE: &str = "verso.json";
pub const SCHEMA_VERSION: u32 = 1;
/// A Linux file name is at most 255 bytes, and many letters take two. The rest is left for the tool's suffix and extension.
const MAX_STEM_BYTES: usize = 180;
/// Package limits: the whole archive and the number of files and directories.
pub const MAX_PACKAGE_BYTES: u64 = 64 << 20;
pub const MAX_PACKAGE_FILES: usize = 2000;
/// The engine id a station driver gives ComfyUI, and the one the server reports without a driver.
pub const COMFYUI_ENGINE: &str = "comfyui";
/// The kinds of engines the built-in executors need when a manifest names none: a chat question waits for a `chat`
/// engine, a ComfyUI workflow for an `images` one; the work itself goes to `--chat-url` / `--comfyui-url` either way.
pub const CHAT_ENGINE: &str = "chat";
pub const IMAGES_ENGINE: &str = "images";

/// The most files a field of type `files` takes.
pub const MAX_FILES: usize = 100;

/// The longest `timeout_seconds` of a light tool.
pub const LIGHT_TIMEOUT: u64 = 300;

/// Semantic version in the JSON Schema of the manifest: `1.0.0`, `2.1.0-beta.1`.
#[cfg(feature = "schema")]
const SEMVER_PATTERN: &str =
    r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$";

/// A tool package manifest, `verso.json`. The JSON Schema made from these types (`shared/api/manifest.schema.json`) helps
/// an editor; the full check is `verso tools validate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = "Verso tool manifest (verso.json)"))]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// The JSON Schema for editors; the server ignores it.
    #[serde(default, rename = "$schema", skip_serializing)]
    pub schema: Option<String>,
    /// The manifest format: 1.
    #[cfg_attr(feature = "schema", schemars(extend("const" = 1)))]
    pub schema_version: u32,
    /// `author/tool`: lowercase letters, digits and hyphens.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"^[a-z0-9][a-z0-9-]{0,63}/[a-z0-9][a-z0-9-]{0,63}$")))]
    pub id: String,
    /// Semantic version: `1.0.0`.
    #[cfg_attr(feature = "schema", schemars(with = "String", regex(pattern = SEMVER_PATTERN)))]
    pub version: Version,
    /// Name in the catalog.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"\S")))]
    pub title: String,
    /// `title` in other languages (`language code → name`, the code in lowercase): the server gives a client the one
    /// its `Accept-Language` asks for.
    #[serde(default, skip_serializing_if = "crate::Titles::is_empty")]
    pub titles: crate::Titles,
    /// One line about what the tool does.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"\S")))]
    pub summary: String,
    /// `summary` in other languages, as `titles`.
    #[serde(default, skip_serializing_if = "crate::Titles::is_empty")]
    pub summaries: crate::Titles,
    /// The operating systems the tool runs on; an empty list means any.
    #[serde(default)]
    pub platforms: Vec<Platform>,
    /// The oldest server version the tool works with.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>", regex(pattern = SEMVER_PATTERN)))]
    pub min_server_version: Option<Version>,
    /// Input fields; their order is the order in client forms.
    #[serde(default)]
    pub input: Vec<Field>,
    /// What the user gets.
    #[serde(default)]
    pub output: Output,
    /// Time limit of a run; none means no limit.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub timeout_seconds: Option<u64>,
    /// The station engine the tool needs (`engine_id` in `/station`): the server starts it through the station
    /// driver before a run. A ComfyUI workflow needs an engine of the kind `images`, a chat question one of the kind
    /// `chat`, without saying so.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"^[A-Za-z0-9._-]{1,64}$")))]
    pub engine: Option<String>,
    /// A light tool, such as a web search: its runs go beside the queue instead of waiting behind long work, up to
    /// a few at once. It takes a process or an HTTP service, no station engine and `timeout_seconds` of at most
    /// [`LIGHT_TIMEOUT`]; an isolated process gets no GPU.
    #[serde(default)]
    pub light: bool,
    /// `false` for a heavy tool that leaves the GPU alone, such as cutting a video on the processor: its runs go
    /// beside the work on the GPU, one at a time, and an isolated process gets no GPU. Not with a station engine.
    /// `"{setting.NAME}"` leaves it to a boolean setting: a speech recognizer may work on either.
    #[serde(default)]
    pub gpu: Gpu,
    /// The tool for models: the server offers it at `/mcp` (Model Context Protocol) under this name and in the chat
    /// loop of `/v1`. A heavy tool may take files: the model gives one by the `artifact_id` of an earlier result.
    #[serde(default)]
    pub llm: Option<Llm>,
    /// Values of this machine, such as model files: the administrator sets them on the server, clients do not see
    /// them. Each has a default or is required; a required one makes the tool unavailable until it is set.
    #[serde(default)]
    pub settings: Vec<Field>,
    /// How the server runs the tool.
    pub executor: Executor,
}

/// How a model sees the tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Llm {
    /// The tool name the model calls, such as `web_search`: lowercase letters, digits and underscores.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"^[a-z][a-z0-9_]{0,63}$")))]
    pub name: String,
    /// What the tool does and when to call it, for the model, in English; the summary when absent.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(length(max = 400)))]
    pub description: Option<String>,
    /// The group a client switches on and off, such as `web`; `station` is reserved for the built-in tools.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"^[a-z][a-z0-9_-]{0,31}$")))]
    pub group: String,
    /// Name of the group in clients, for a group the server does not name itself; the first tool of the group that
    /// gives one names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"\S")))]
    pub group_title: Option<String>,
    /// `group_title` in other languages, as `titles`.
    #[serde(default, skip_serializing_if = "crate::Titles::is_empty")]
    pub group_titles: crate::Titles,
    /// What a client asks a person before switching the group on, such as whose rules the tool may break.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"\S")))]
    pub confirm: Option<String>,
    /// `confirm` in other languages, as `titles`.
    #[serde(default, skip_serializing_if = "crate::Titles::is_empty")]
    pub confirms: crate::Titles,
    /// Whether models see the tool after installation; the station owner can change it later.
    #[serde(default = "default_true", rename = "default")]
    pub visible_by_default: bool,
    /// The part of the result the model gets; the whole result when absent.
    #[serde(default)]
    pub result: Option<LlmResult>,
    /// Names of the inputs a model is not shown: an upscaler that takes `image2` … `image8` offers one of them to a
    /// model and the rest are dropped from the declaration it sees. Each is an input of the tool that is not
    /// required, since a model must be able to leave it out.
    #[serde(default)]
    pub omit: Vec<String>,
}

fn default_true() -> bool {
    true
}

/// A shorter result for a model, whose context is dear: a search engine answers with 30 KB, the model needs 5 KB.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LlmResult {
    /// The keys of the result object to keep; all when empty.
    #[serde(default)]
    pub keep: Vec<String>,
    /// Lists in the result keep at most this many items.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub limit: Option<usize>,
    /// Objects in those lists keep only these keys; all when empty.
    #[serde(default)]
    pub item_keys: Vec<String>,
    /// Longer strings are cut to this many characters.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub max_chars: Option<usize>,
}

impl LlmResult {
    /// The result as the model gets it.
    pub fn shorten(&self, result: Value) -> Value {
        let Value::Object(map) = result else { return self.clip(result) };
        let kept = map.into_iter().filter(|(k, _)| self.keep.is_empty() || self.keep.contains(k));
        Value::Object(
            kept.map(|(k, v)| {
                let v = match v {
                    Value::Array(items) => Value::Array(
                        items.into_iter().take(self.limit.unwrap_or(usize::MAX)).map(|i| self.item(i)).collect(),
                    ),
                    v => v,
                };
                (k, self.clip(v))
            })
            .collect(),
        )
    }

    fn item(&self, item: Value) -> Value {
        match item {
            Value::Object(map) if !self.item_keys.is_empty() => {
                Value::Object(map.into_iter().filter(|(k, _)| self.item_keys.contains(k)).collect())
            }
            item => item,
        }
    }

    fn clip(&self, value: Value) -> Value {
        let Some(max) = self.max_chars else { return value };
        match value {
            Value::String(s) if s.chars().count() > max => {
                Value::String(s.chars().take(max).collect::<String>() + "\u{2026}")
            }
            Value::Array(items) => Value::Array(items.into_iter().map(|v| self.clip(v)).collect()),
            Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, self.clip(v))).collect()),
            v => v,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Linux,
    Macos,
    Windows,
}

/// Whether a tool works on the GPU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Gpu {
    Fixed(bool),
    /// `{setting.NAME}`: as the administrator of the station sets it.
    Setting(#[cfg_attr(feature = "schema", schemars(regex(pattern = r"^\{setting\.[^{}]+\}$")))] String),
}

impl Default for Gpu {
    fn default() -> Self {
        Self::Fixed(true)
    }
}

impl FieldType {
    pub fn is_file(self) -> bool {
        matches!(self, Self::File | Self::Files)
    }
}

impl Gpu {
    fn setting(&self) -> Option<&str> {
        let Self::Setting(text) = self else { return None };
        text.strip_prefix("{setting.")?.strip_suffix('}')
    }
}

/// An input field or a setting.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// Lowercase letters, digits and underscores, starting with a letter.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"^[a-z][a-z0-9_]*$")))]
    pub name: String,
    #[serde(rename = "type")]
    pub kind: FieldType,
    /// Label in client forms.
    #[serde(default)]
    pub title: Option<String>,
    /// `title` in other languages, as `titles` of the manifest; a model always gets the English one.
    #[serde(default, skip_serializing_if = "crate::Titles::is_empty")]
    pub titles: crate::Titles,
    /// Hint under the field.
    #[serde(default)]
    pub description: Option<String>,
    /// `description` in other languages.
    #[serde(default, skip_serializing_if = "crate::Titles::is_empty")]
    pub descriptions: crate::Titles,
    #[serde(default)]
    pub required: bool,
    /// A value of the field's type; a file has none. A setting needs a default or `"required": true`.
    #[serde(default)]
    pub default: Option<Value>,
    /// Allowed values of a string field.
    #[serde(default, rename = "enum")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub options: Option<Vec<String>>,
    /// What client forms show instead of a value of `enum`: `value → language code → text`, the English one is
    /// required. A value without a title is shown as it is; a model always gets the values.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub enum_titles: BTreeMap<String, crate::Titles>,
    /// Lower bound of a number field; of a `files` field, how many files it needs at least.
    #[serde(default)]
    pub minimum: Option<f64>,
    /// Upper bound of a number field; of a `files` field, how many files it takes, 100 if not set.
    #[serde(default)]
    pub maximum: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    String,
    Integer,
    Number,
    Boolean,
    /// An uploaded file: input fields only.
    File,
    /// Several uploaded files in their order: input fields only.
    Files,
    /// An absolute path on the server: settings only.
    Path,
}

/// How an HTTP tool sends its input to the service.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Encoding {
    /// POST with a JSON body.
    #[default]
    Json,
    /// POST with an `application/x-www-form-urlencoded` body.
    Form,
    /// GET with the input fields added to the query string of `url`.
    Query,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Output {
    /// What the result is.
    #[serde(default)]
    pub description: Option<String>,
    /// Media types of the result files, such as `image/png`.
    #[serde(default)]
    pub media_types: Vec<String>,
    /// Fields of `result` and what each of them is, for pipelines: a step refers to one as `{{step.field}}`, and a
    /// draft that names a field not listed here is refused.
    #[serde(default)]
    pub result: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Executor {
    /// A program on the server's machine, in a sandbox.
    Process {
        /// A program from PATH or `{package}/...`.
        command: String,
        /// Arguments with placeholders: `{input.name}`, `{input.name.stem}`, `{output}`, `{package}`, `{setting.name}`.
        #[serde(default)]
        args: Vec<Arg>,
        /// Other programs the tool cannot work without.
        #[serde(default)]
        requires: Vec<String>,
        /// The tool reaches the internet and the local network, but not the services on the loopback of the
        /// server's machine. Without it the tool has only a loopback of its own.
        #[serde(default)]
        network: bool,
        /// The program exits with this code when something it needs is busy, such as the GPU: the run goes back
        /// to the queue and is tried again later.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(range(min = 1, max = 255)))]
        busy_exit_code: Option<i32>,
    },
    /// An HTTP service: the input goes as JSON in a POST, or as a form or query parameters (`encoding`).
    Http {
        /// `http://` or `https://` address of the service. Constant parameters can be in its query string.
        #[cfg_attr(feature = "schema", schemars(regex(pattern = "^https?://")))]
        url: String,
        /// How the input is sent.
        #[serde(default)]
        encoding: Encoding,
        /// Result file name if the service responds with something other than JSON.
        #[serde(default)]
        filename: Option<String>,
    },
    /// A ComfyUI workflow in the API format, sent to the server's ComfyUI (`--comfyui-url`).
    Comfyui {
        /// A JSON file in the package.
        workflow: String,
        /// Input field → `node.input` in the workflow. A file is uploaded to ComfyUI as an image.
        #[serde(default)]
        inputs: BTreeMap<String, String>,
        /// `node.input` that get a random number if no input field set them, such as a sampler's seed.
        #[serde(default)]
        random: Vec<String>,
        /// Setting → `node.input`, such as the model file of a loader.
        #[serde(default)]
        settings: BTreeMap<String, String>,
    },
    /// One question to the server's chat engine (`--chat-url`): the answer becomes `answer.txt` and `result.answer`.
    Chat {
        /// The string field with the question.
        prompt: String,
        /// File fields sent along: pictures as images, PDF as a file, anything else as text.
        #[serde(default)]
        files: Vec<String>,
        /// A string field with the system instruction.
        #[serde(default)]
        system: Option<String>,
        /// A boolean field: when true, the answer must be a JSON object and its fields join the result.
        #[serde(default)]
        json: Option<String>,
        /// The longest answer, reasoning included.
        #[serde(default)]
        max_tokens: Option<u32>,
    },
}

/// The nodes of a ComfyUI workflow, also from a file saved with a `prompt` wrapper.
pub fn comfyui_nodes(mut workflow: Value) -> Result<Map<String, Value>, String> {
    if workflow.get("prompt").is_some_and(Value::is_object) {
        workflow = workflow["prompt"].take();
    }
    match workflow {
        Value::Object(nodes) if nodes.values().all(|n| n["inputs"].is_object()) => Ok(nodes),
        _ => Err("the workflow must be in the ComfyUI API format: an object of nodes with inputs".into()),
    }
}

/// `node.input` → the node and the input name.
pub fn comfyui_target(target: &str) -> Option<(&str, &str)> {
    target.split_once('.').filter(|(node, input)| !node.is_empty() && !input.is_empty())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub enum Arg {
    /// One argument, with placeholders.
    Plain(String),
    /// Arguments added if the field is set and is not `false`, or if it equals `equals`.
    When(When),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct When {
    /// The input field.
    #[serde(rename = "if")]
    pub field: String,
    /// The value the field must have; without it, the field must be set and not `false`.
    #[serde(default)]
    pub equals: Option<Value>,
    /// The arguments to add.
    pub args: Vec<String>,
}

/// Validated input with the defaults filled in.
#[derive(Debug)]
pub struct ValidInput {
    pub value: Value,
    pub uploads: Vec<String>,
}

/// An uploaded file as the tool sees it.
#[derive(Debug, Clone, Serialize)]
pub struct InputFile {
    pub path: String,
    pub name: String,
}

/// What a file field holds: a file, or the list of a `files` field.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum InputFiles {
    One(InputFile),
    Many(Vec<InputFile>),
}

impl InputFiles {
    pub fn all(&self) -> &[InputFile] {
        match self {
            Self::One(file) => std::slice::from_ref(file),
            Self::Many(files) => files,
        }
    }
}

/// The values of a file field one by one: the items of a list, or the value itself.
pub fn file_values(value: &Value) -> &[Value] {
    match value {
        Value::Array(items) => items,
        value => std::slice::from_ref(value),
    }
}

/// [`file_values`] to change in place.
pub fn file_values_mut(value: &mut Value) -> &mut [Value] {
    match value {
        Value::Array(items) => items,
        value => std::slice::from_mut(value),
    }
}

pub struct Context<'a> {
    pub input: &'a Value,
    /// Every setting with its value, see `Manifest::settings_values`.
    pub settings: &'a Value,
    pub files: &'a BTreeMap<String, InputFiles>,
    pub output: &'a str,
    pub package: &'a str,
}

enum Part<'a> {
    Text(&'a str),
    Output,
    Package,
    Input(&'a str),
    Stem(&'a str),
    Setting(&'a str),
}

impl Platform {
    pub fn current() -> Option<Self> {
        match std::env::consts::OS {
            "linux" => Some(Self::Linux),
            "macos" => Some(Self::Macos),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }
}

/// Split `namespace/name`. Both parts become directory names, so the character set is narrow.
pub fn split_id(id: &str) -> Option<(&str, &str)> {
    let good = |s: &str| {
        (1..=64).contains(&s.len())
            && s.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    id.split_once('/').filter(|(namespace, name)| good(namespace) && good(name))
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        let manifest: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Read a package from a directory and check the files the manifest refers to.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(MANIFEST_FILE);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read {MANIFEST_FILE}: {e}"))?;
        let manifest = Self::parse(&text).map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
        manifest.check_files(dir).map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
        Ok(manifest)
    }

    /// The command and arguments written entirely as `{package}/path` must exist in the package.
    fn check_files(&self, dir: &Path) -> Result<(), String> {
        if let Executor::Comfyui { workflow, inputs, random, settings } = &self.executor {
            let text =
                std::fs::read_to_string(dir.join(workflow)).map_err(|e| format!("cannot read {workflow}: {e}"))?;
            let nodes = comfyui_nodes(serde_json::from_str(&text).map_err(|e| format!("{workflow}: {e}"))?)?;
            for target in inputs.values().chain(random).chain(settings.values()) {
                let (node, _) = comfyui_target(target).unwrap_or_default();
                if !nodes.contains_key(node) {
                    return Err(format!("{workflow} has no node {node:?} for {target}"));
                }
            }
            return Ok(());
        }
        let Executor::Process { command, args, .. } = &self.executor else { return Ok(()) };
        if let Some(program) = command.strip_prefix("{package}/") {
            let meta = std::fs::metadata(dir.join(program)).ok().filter(|m| m.is_file());
            let meta = meta.ok_or_else(|| format!("the package has no file {program}"))?;
            if !executable(&meta) {
                return Err(format!(
                    "{program} is not executable: run chmod +x or start it with an interpreter from PATH"
                ));
            }
        }
        for arg in args {
            let Arg::Plain(text) = arg else { continue };
            let Some(path) = text.strip_prefix("{package}/").filter(|p| !p.contains(['{', '}'])) else { continue };
            if !dir.join(path).exists() {
                return Err(format!("the package has no file or directory {path}"));
            }
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(format!("unsupported schema_version {}, expected {SCHEMA_VERSION}", self.schema_version));
        }
        split_id(&self.id).ok_or("id must look like author/tool: lowercase letters, digits and hyphens")?;
        if self.version.to_string().len() > 64 {
            return Err("version is too long".into());
        }
        if self.title.trim().is_empty() || self.summary.trim().is_empty() {
            return Err("title and summary must not be empty".into());
        }
        check_translations("titles", &self.titles)?;
        check_translations("summaries", &self.summaries)?;
        if self.timeout_seconds == Some(0) {
            return Err("timeout_seconds must be positive".into());
        }
        if self.gpu != Gpu::Fixed(true) && self.needs_engine().is_some() {
            return Err("gpu must not be false or a setting for a tool with a station engine".into());
        }
        if let Gpu::Setting(text) = &self.gpu {
            let setting = self.gpu.setting().and_then(|name| self.settings.iter().find(|f| f.name == name));
            if setting.is_none_or(|f| f.kind != FieldType::Boolean) {
                return Err(format!("gpu: {text:?} must be true, false or \"{{setting.NAME}}\" of a boolean setting"));
            }
            if self.light {
                return Err("gpu must not be a setting for a light tool: it gets no GPU".into());
            }
        }
        if self.light {
            if !matches!(self.executor, Executor::Process { .. } | Executor::Http { .. })
                || self.needs_engine().is_some()
            {
                return Err("a light tool must be a process or an HTTP service without a station engine".into());
            }
            if !self.timeout_seconds.is_some_and(|t| t <= LIGHT_TIMEOUT) {
                return Err(format!("a light tool needs timeout_seconds of at most {LIGHT_TIMEOUT}"));
            }
        }
        if let Some(llm) = &self.llm {
            let good = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
            if !(1..=64).contains(&llm.name.len())
                || !llm.name.starts_with(|c: char| c.is_ascii_lowercase())
                || !llm.name.chars().all(good)
            {
                return Err("llm.name must be up to 64 lowercase letters, digits and underscores".into());
            }
            if llm.group == "station" {
                return Err("llm.group must not be station: it is reserved for the built-in tools".into());
            }
            let group_good = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
            if !llm.group.starts_with(|c: char| c.is_ascii_lowercase())
                || llm.group.len() > 32
                || !llm.group.chars().all(group_good)
            {
                return Err("llm.group must be up to 32 lowercase letters, digits, hyphens or underscores".into());
            }
            for (field, text) in [("group_title", &llm.group_title), ("confirm", &llm.confirm)] {
                if text.as_ref().is_some_and(|t| t.trim().is_empty()) {
                    return Err(format!("llm.{field} must not be empty"));
                }
            }
            check_translations("llm.group_titles", &llm.group_titles)?;
            check_translations("llm.confirms", &llm.confirms)?;
            if llm.description.as_ref().is_some_and(|d| d.chars().count() > 400) {
                return Err("llm.description must be at most 400 characters".into());
            }
            if llm.result.as_ref().is_some_and(|r| r.limit == Some(0) || r.max_chars == Some(0)) {
                return Err("llm.result.limit and max_chars must be positive".into());
            }
            let mut omitted = HashSet::new();
            for name in &llm.omit {
                let field = self.field(name).ok_or(format!("llm.omit: unknown input field {name:?}"))?;
                if field.required {
                    return Err(format!("llm.omit: {name:?} is required, a model must still give it"));
                }
                if !omitted.insert(name) {
                    return Err(format!("llm.omit: {name:?} is listed twice"));
                }
            }
        }
        let good = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        if self.engine.as_ref().is_some_and(|e| e.is_empty() || e.len() > 64 || !e.chars().all(good)) {
            return Err("engine must be 1 to 64 letters, digits, hyphens, dots or underscores".into());
        }
        let mut names = HashSet::new();
        for field in &self.input {
            field.validate().map_err(|e| format!("input field {:?}: {e}", field.name))?;
            if field.kind == FieldType::Path {
                return Err(format!("input field {:?}: the path type is only for settings", field.name));
            }
            if !names.insert(&field.name) {
                return Err(format!("input field {:?} is declared twice", field.name));
            }
        }
        let mut names = HashSet::new();
        for field in &self.settings {
            field.validate().map_err(|e| format!("setting {:?}: {e}", field.name))?;
            if field.kind.is_file() {
                return Err(format!("setting {:?}: use the path type for a file on the server", field.name));
            }
            if !field.required && field.default.is_none() {
                return Err(format!("setting {:?} needs a default or \"required\": true", field.name));
            }
            if !names.insert(&field.name) {
                return Err(format!("setting {:?} is declared twice", field.name));
            }
        }
        match &self.executor {
            Executor::Process { command, args, busy_exit_code, .. } => {
                if command.is_empty() {
                    return Err("executor.command must not be empty".into());
                }
                if busy_exit_code.is_some_and(|code| !(1..=255).contains(&code)) {
                    return Err("executor.busy_exit_code must be from 1 to 255".into());
                }
                let local = command.strip_prefix("{package}/");
                let valid = match local {
                    // No placeholders here: otherwise the file could not be checked before launch.
                    Some(path) => {
                        !path.is_empty()
                            && !path.contains(['{', '}', '\\'])
                            && Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
                    }
                    None => !command.contains(['/', '\\', '{', '}']),
                };
                if !valid {
                    return Err("executor.command must be a program name or {package}/path without placeholders".into());
                }
                for arg in args {
                    self.validate_arg(arg)?;
                }
            }
            Executor::Http { url, filename, .. } => {
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    return Err("executor.url must start with http:// or https://".into());
                }
                let good = |f: &str| {
                    !f.contains(|c: char| c == '/' || c == '\\' || c.is_control())
                        && matches!(Path::new(f).components().next(), Some(Component::Normal(_)))
                };
                if !filename.as_deref().is_none_or(good) {
                    return Err("executor.filename must be a file name".into());
                }
                if let Some(file) = self.input.iter().find(|f| f.kind.is_file()) {
                    return Err(format!("input field {:?}: http tools do not support files yet", file.name));
                }
            }
            Executor::Chat { prompt, files, system, json, .. } => {
                let kind = |name: &str, kind: FieldType, what: &str| match self.field(name) {
                    Some(f) if f.kind == kind => Ok(()),
                    _ => Err(format!("executor.{what}: {name:?} must be an input field of type {kind:?}")),
                };
                kind(prompt, FieldType::String, "prompt")?;
                let file = |name: &String| self.field(name).is_some_and(|f| f.kind.is_file());
                if let Some(name) = files.iter().find(|name| !file(name)) {
                    return Err(format!("executor.files: {name:?} must be an input field of type file or files"));
                }
                system.iter().try_for_each(|f| kind(f, FieldType::String, "system"))?;
                json.iter().try_for_each(|f| kind(f, FieldType::Boolean, "json"))?;
            }
            Executor::Comfyui { workflow, inputs, random, settings } => {
                let plain = !workflow.contains(['{', '}', '\\'])
                    && Path::new(workflow).components().all(|c| matches!(c, Component::Normal(_)));
                if workflow.is_empty() || !plain {
                    return Err("executor.workflow must be a path in the package".into());
                }
                for (field, target) in inputs {
                    let known = self.field(field).ok_or(format!("executor.inputs: unknown input field {field:?}"))?;
                    if known.kind == FieldType::Files {
                        return Err(format!("executor.inputs.{field}: an input of a workflow takes one file"));
                    }
                    comfyui_target(target).ok_or(format!("executor.inputs.{field} must look like node.input"))?;
                }
                for (name, target) in settings {
                    self.setting(name).ok_or(format!("executor.settings: unknown setting {name:?}"))?;
                    comfyui_target(target).ok_or(format!("executor.settings.{name} must look like node.input"))?;
                }
                if let Some(target) = random.iter().find(|t| comfyui_target(t).is_none()) {
                    return Err(format!("executor.random: {target:?} must look like node.input"));
                }
            }
        }
        Ok(())
    }

    fn validate_arg(&self, arg: &Arg) -> Result<(), String> {
        let (texts, guarded) = match arg {
            Arg::Plain(text) => (std::slice::from_ref(text), None),
            Arg::When(when) => {
                let field = self.field(&when.field).ok_or(format!("args: unknown input field {:?}", when.field))?;
                if let Some(value) = &when.equals {
                    field.check(value).map_err(|e| format!("args: \"equals\" for {:?}: {e}", when.field))?;
                }
                (when.args.as_slice(), Some(when.field.as_str()))
            }
        };
        for text in texts {
            for part in parse_template(text)? {
                if let Part::Setting(name) = part {
                    self.setting(name).ok_or(format!("args: unknown setting in {text:?}"))?;
                    continue;
                }
                let (Part::Input(name) | Part::Stem(name)) = part else { continue };
                let field = self.field(name).ok_or(format!("args: unknown input field in {text:?}"))?;
                if matches!(part, Part::Stem(_)) && field.kind != FieldType::File {
                    return Err(format!("args: {text:?}: only files have a stem"));
                }
                if field.kind == FieldType::Files && *text != format!("{{input.{name}}}") {
                    return Err(format!("args: {text:?}: a list of files must be an argument of its own"));
                }
                if !field.required && field.default.is_none() && guarded != Some(name) {
                    return Err(format!(
                        "args: {name:?} is optional, use it inside {{\"if\": {name:?}, \"args\": [...]}}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// The station engine a run of this tool needs: an `engine_id`, or else the kind of engine, such as `chat`.
    pub fn needs_engine(&self) -> Option<&str> {
        match (&self.engine, &self.executor) {
            (Some(engine), _) => Some(engine),
            (None, Executor::Comfyui { .. }) => Some(IMAGES_ENGINE),
            (None, Executor::Chat { .. }) => Some(CHAT_ENGINE),
            _ => None,
        }
    }

    fn field(&self, name: &str) -> Option<&Field> {
        self.input.iter().find(|f| f.name == name)
    }

    fn setting(&self, name: &str) -> Option<&Field> {
        self.settings.iter().find(|f| f.name == name)
    }

    /// Check new values from the administrator; `null` resets a setting to its default.
    pub fn check_settings(&self, values: &Map<String, Value>) -> Result<(), String> {
        for (name, value) in values {
            let field = self.setting(name).ok_or(format!("unknown setting: {name}"))?;
            if !value.is_null() {
                field.check(value).map_err(|e| format!("{name}: {e}"))?;
            }
        }
        Ok(())
    }

    /// Every setting with its value: the stored one or the default. Stored values of settings the manifest does not
    /// declare are ignored, so they survive a version that drops them.
    pub fn settings_values(&self, stored: &Map<String, Value>) -> Result<Value, String> {
        let mut values = Map::new();
        for field in &self.settings {
            let value = stored.get(&field.name).or(field.default.as_ref());
            let value = value.ok_or(format!("the setting {} is not set, see verso tools settings", field.name))?;
            field.check(value).map_err(|e| format!("the setting {}: {e}", field.name))?;
            values.insert(field.name.clone(), value.clone());
        }
        Ok(values.into())
    }

    /// Whether a run works on the GPU with these stored settings.
    pub fn uses_gpu(&self, stored: &Map<String, Value>) -> bool {
        let value = |name: &str| stored.get(name).or(self.settings.iter().find(|f| f.name == name)?.default.as_ref());
        match &self.gpu {
            Gpu::Fixed(gpu) => *gpu,
            // Without a value the tool does not start; until then it is as any other.
            setting => setting.setting().and_then(value) != Some(&Value::Bool(false)),
        }
    }

    /// The settings as a schema, in the format of `input_schema`.
    pub fn settings_schema(&self) -> Value {
        schema(&self.settings)
    }

    pub fn check_input(&self, input: &Value) -> Result<ValidInput, String> {
        check_fields(&self.input, input)
    }

    /// The file fields the input has and the IDs of their uploads.
    pub fn files<'a>(&'a self, input: &'a Value) -> impl Iterator<Item = (&'a Field, Vec<&'a str>)> {
        let given = |f: &'a Field| Some((f, input.get(&f.name).filter(|v| !v.is_null())?));
        let ids = |value: &'a Value| file_values(value).iter().filter_map(|v| v["upload_id"].as_str()).collect();
        self.input.iter().filter(|f| f.kind.is_file()).filter_map(given).map(move |(f, value)| (f, ids(value)))
    }

    /// Schema for client forms: a subset of JSON Schema 2020-12.
    pub fn input_schema(&self) -> Value {
        schema(&self.input)
    }
}

/// The input checked against the fields, with their defaults filled in.
pub fn check_fields(fields: &[Field], input: &Value) -> Result<ValidInput, String> {
    let given = input.as_object().ok_or("input must be an object")?;
    if let Some(extra) = given.keys().find(|k| fields.iter().all(|f| f.name != **k)) {
        return Err(format!("unknown field: {extra}"));
    }
    let (mut value, mut uploads) = (Map::new(), vec![]);
    for field in fields {
        let Some(v) = given.get(&field.name).or(field.default.as_ref()) else {
            if field.required {
                return Err(format!("{} is required", field.name));
            }
            continue;
        };
        // One file is a list of one.
        let one = (field.kind == FieldType::Files && v.is_object()).then(|| json!([v]));
        let v = one.as_ref().unwrap_or(v);
        // An empty list gives nothing, such as the files of a `foreach` that had no items.
        if field.kind == FieldType::Files && !field.required && v.as_array().is_some_and(Vec::is_empty) {
            continue;
        }
        field.check(v).map_err(|e| format!("{}: {e}", field.name))?;
        if field.kind.is_file() {
            uploads.extend(file_values(v).iter().filter_map(|v| v["upload_id"].as_str()).map(String::from));
        }
        value.insert(field.name.clone(), v.clone());
    }
    Ok(ValidInput { value: value.into(), uploads })
}

/// A ready pipeline of the station: the steps of `CreatePipeline`, and the form a person fills in to start it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateFile {
    /// `author/name`, as the ID of a tool.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub titles: crate::Titles,
    pub summary: String,
    #[serde(default)]
    pub summaries: crate::Titles,
    /// The steps refer to these fields as `{{input.name}}`.
    #[serde(default)]
    pub input: Vec<Field>,
    pub steps: Vec<crate::PipelineStep>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub max_steps: Option<u32>,
}

impl TemplateFile {
    /// Everything but the steps, which the server checks as those of any pipeline.
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        split_id(&file.id).ok_or("id must look like author/name: lowercase letters, digits and hyphens")?;
        if file.title.trim().is_empty() || file.summary.trim().is_empty() {
            return Err("title and summary must not be empty".into());
        }
        check_translations("titles", &file.titles)?;
        check_translations("summaries", &file.summaries)?;
        check_form(&file.input)?;
        Ok(file)
    }

    pub fn input_schema(&self) -> Value {
        schema(&self.input)
    }
}

/// A translation map of a manifest: `language code → text`, the code as the server compares it with a client's.
fn check_translations(field: &str, texts: &crate::Titles) -> Result<(), String> {
    let wrong = |(code, text): &(&String, &String)| {
        code.is_empty() || code.bytes().any(|b| b.is_ascii_uppercase()) || text.trim().is_empty()
    };
    match texts.iter().find(wrong) {
        Some((code, _)) => Err(format!("{field}.{code}: a lowercase language code and a text that is not empty")),
        None => Ok(()),
    }
}

/// The form a person fills in to start a pipeline, before it has any values.
pub fn check_form(fields: &[Field]) -> Result<(), String> {
    for (at, field) in fields.iter().enumerate() {
        field.validate().map_err(|e| format!("input {}: {e}", field.name))?;
        if field.kind == FieldType::Path {
            return Err(format!("input {}: a path is a setting, not an input", field.name));
        }
        if fields[..at].iter().any(|f| f.name == field.name) {
            return Err(format!("input {} is declared twice", field.name));
        }
    }
    Ok(())
}

/// The key of a field's schema with the titles of its `enum` values, `value → title`: for client forms only.
pub const ENUM_TITLES: &str = "x-verso-enum-titles";

pub fn schema(fields: &[Field]) -> Value {
    let properties: Map<_, _> = fields.iter().map(|f| (f.name.clone(), f.schema())).collect();
    let required: Vec<_> = fields.iter().filter(|f| f.required).map(|f| &f.name).collect();
    let order: Vec<_> = fields.iter().map(|f| &f.name).collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": properties,
        "required": required,
        "x-verso-order": order,
    })
}

impl Field {
    fn validate(&self) -> Result<(), String> {
        let good = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        if !self.name.starts_with(|c: char| c.is_ascii_lowercase()) || !self.name.chars().all(good) {
            return Err("the name must use lowercase letters, digits and underscores".into());
        }
        let translated = [
            ("title", &self.title, "titles", &self.titles),
            ("description", &self.description, "descriptions", &self.descriptions),
        ];
        for (field, text, translations, texts) in translated {
            check_translations(translations, texts)?;
            if text.is_none() && !texts.is_empty() {
                return Err(format!("{translations} translate {field}, which is absent"));
            }
        }
        if self.options.is_some() && self.kind != FieldType::String {
            return Err("enum is supported only for strings".into());
        }
        if self.options.as_ref().is_some_and(Vec::is_empty) {
            return Err("enum must not be empty".into());
        }
        for (value, texts) in &self.enum_titles {
            if !self.options.iter().flatten().any(|option| option == value) {
                return Err(format!("enum_titles.{value}: enum has no such value"));
            }
            check_translations(&format!("enum_titles.{value}"), texts)?;
            if !texts.contains_key("en") {
                return Err(format!("enum_titles.{value}: the English title, en, is required"));
            }
        }
        let bounded = matches!(self.kind, FieldType::Integer | FieldType::Number | FieldType::Files);
        if (self.minimum.is_some() || self.maximum.is_some()) && !bounded {
            return Err("minimum and maximum are supported only for numbers and files".into());
        }
        if self.kind == FieldType::Files {
            let whole = |n: f64| n.fract() == 0.0 && (1.0..=MAX_FILES as f64).contains(&n);
            let (min, max) = self.count();
            if !self.minimum.into_iter().chain(self.maximum).all(whole) || min > max {
                return Err(format!("minimum and maximum of files must be whole numbers from 1 to {MAX_FILES}"));
            }
        }
        match &self.default {
            Some(_) if self.kind.is_file() => Err("a file cannot have a default".into()),
            Some(value) => self.check(value).map_err(|e| format!("default: {e}")),
            None => Ok(()),
        }
    }

    /// How many files a `files` field takes.
    fn count(&self) -> (usize, usize) {
        let whole = |n: Option<f64>| n.map(|n| n as usize);
        (whole(self.minimum).unwrap_or(self.required.into()), whole(self.maximum).unwrap_or(MAX_FILES))
    }

    fn check(&self, value: &Value) -> Result<(), String> {
        match self.kind {
            FieldType::Path => {
                let text = value.as_str().ok_or("must be a string")?;
                if text.contains('\0') || !Path::new(text).is_absolute() {
                    return Err("must be an absolute path".into());
                }
                Ok(())
            }
            FieldType::String => {
                let text = value.as_str().ok_or("must be a string")?;
                if text.contains('\0') {
                    return Err("must not contain NUL characters".into());
                }
                match &self.options {
                    Some(options) if !options.iter().any(|o| o == text) => {
                        Err(format!("must be one of: {}", options.join(", ")))
                    }
                    _ => Ok(()),
                }
            }
            FieldType::Boolean => value.as_bool().map(drop).ok_or("must be true or false".into()),
            FieldType::Integer | FieldType::Number => {
                if self.kind == FieldType::Integer && !value.is_i64() && !value.is_u64() {
                    return Err("must be an integer".into());
                }
                let number = value.as_f64().ok_or("must be a number")?;
                if self.minimum.is_some_and(|m| number < m) || self.maximum.is_some_and(|m| number > m) {
                    let bound = |b: Option<f64>| b.map_or("any".into(), |v| v.to_string());
                    return Err(format!("must be from {} to {}", bound(self.minimum), bound(self.maximum)));
                }
                Ok(())
            }
            FieldType::File => is_upload(value).then_some(()).ok_or("must be {\"upload_id\": \"...\"}".into()),
            FieldType::Files => {
                let files = value.as_array().filter(|files| files.iter().all(is_upload));
                let given = files.ok_or("must be a list of files: [{\"upload_id\": \"...\"}]")?.len();
                match self.count() {
                    (min, max) if given < min || given > max => {
                        Err(format!("must be from {min} to {max} files, not {given}"))
                    }
                    _ => Ok(()),
                }
            }
        }
    }

    fn schema(&self) -> Value {
        let mut schema = match self.kind {
            FieldType::File => upload_schema(),
            FieldType::Files => {
                let (min, max) = self.count();
                json!({ "type": "array", "items": upload_schema(), "minItems": min, "maxItems": max })
            }
            FieldType::Path => json!({ "type": "string", "format": "path" }),
            kind => json!({ "type": kind }),
        };
        let optional = [
            ("title", json!(self.title)),
            ("description", json!(self.description)),
            ("default", json!(self.default)),
            ("enum", json!(self.options)),
            ("minimum", json!(self.minimum.filter(|_| !self.kind.is_file()))),
            ("maximum", json!(self.maximum.filter(|_| !self.kind.is_file()))),
        ];
        for (key, value) in optional.into_iter().filter(|(_, v)| !v.is_null()) {
            schema[key] = value;
        }
        let titles: Map<_, _> =
            self.enum_titles.iter().filter_map(|(value, t)| Some((value.clone(), json!(t.get("en")?)))).collect();
        if !titles.is_empty() {
            schema[ENUM_TITLES] = json!(titles);
        }
        schema
    }
}

fn is_upload(value: &Value) -> bool {
    value.as_object().is_some_and(|o| o.len() == 1 && o.get("upload_id").is_some_and(Value::is_string))
}

fn upload_schema() -> Value {
    json!({
        "type": "object",
        "format": "verso-upload",
        "additionalProperties": false,
        "properties": { "upload_id": { "type": "string" } },
        "required": ["upload_id"],
    })
}

#[cfg(unix)]
fn executable(meta: &std::fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &std::fs::Metadata) -> bool {
    true
}

/// Equality for `equals`: `1` and `1.0` are the same number in JSON.
fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) if a.is_f64() || b.is_f64() => x == y,
        _ => a == b,
    }
}

/// At most `max` bytes of UTF-8 without splitting a character.
fn truncate(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Parse `{...}`; `{{` and `}}` are literal braces.
fn parse_template(text: &str) -> Result<Vec<Part<'_>>, String> {
    let (mut parts, mut rest) = (vec![], text);
    while let Some(at) = rest.find(['{', '}']) {
        parts.push(Part::Text(&rest[..at]));
        let tail = &rest[at..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            parts.push(Part::Text(&tail[..1]));
            rest = &tail[2..];
            continue;
        }
        let end =
            tail.find('}').filter(|_| tail.starts_with('{')).ok_or(format!("args: unbalanced braces in {text:?}"))?;
        let name = &tail[1..end];
        parts.push(match (name, name.strip_prefix("input.")) {
            ("output", _) => Part::Output,
            ("package", _) => Part::Package,
            (_, Some(field)) => field.strip_suffix(".stem").map_or(Part::Input(field), Part::Stem),
            _ => match name.strip_prefix("setting.") {
                Some(setting) => Part::Setting(setting),
                None => return Err(format!("args: unknown placeholder {{{name}}} in {text:?}")),
            },
        });
        rest = &tail[end + 1..];
    }
    parts.push(Part::Text(rest));
    Ok(parts)
}

impl Context<'_> {
    pub fn args(&self, args: &[Arg]) -> Result<Vec<String>, String> {
        let mut result = vec![];
        // A list of files becomes an argument for each.
        let list = |text: &str| match self.files.get(text.strip_prefix("{input.")?.strip_suffix('}')?)? {
            InputFiles::Many(files) => Some(files.iter().map(|f| f.path.clone())),
            InputFiles::One(_) => None,
        };
        let mut push = |text: &str| -> Result<(), String> {
            match list(text) {
                Some(paths) => result.extend(paths),
                None => result.push(self.expand(text)?),
            }
            Ok(())
        };
        for arg in args {
            match arg {
                Arg::Plain(text) => push(text)?,
                Arg::When(when) => {
                    let value = &self.input[&when.field];
                    let active = match &when.equals {
                        Some(expected) => same(value, expected),
                        None => !value.is_null() && value != &Value::Bool(false),
                    };
                    if active {
                        for text in &when.args {
                            push(text)?;
                        }
                    }
                }
            }
        }
        Ok(result)
    }

    pub fn expand(&self, text: &str) -> Result<String, String> {
        let mut result = String::new();
        for part in parse_template(text)? {
            match part {
                Part::Text(t) => result.push_str(t),
                Part::Output => result.push_str(self.output),
                Part::Package => result.push_str(self.package),
                Part::Input(name) => match (self.files.get(name), &self.input[name]) {
                    (Some(InputFiles::One(file)), _) => result.push_str(&file.path),
                    (Some(InputFiles::Many(_)), _) => return Err(format!("{name} is a list of files")),
                    (None, Value::String(s)) => result.push_str(s),
                    (None, value) => result.push_str(&value.to_string()),
                },
                Part::Setting(name) => match &self.settings[name] {
                    Value::String(s) => result.push_str(s),
                    Value::Null => return Err(format!("no value for the setting {name}")),
                    value => result.push_str(&value.to_string()),
                },
                Part::Stem(name) => {
                    let Some(InputFiles::One(file)) = self.files.get(name) else {
                        return Err(format!("no file for {name}"));
                    };
                    let stem = Path::new(&file.name).file_stem().and_then(|s| s.to_str());
                    result.push_str(truncate(stem.unwrap_or("file"), MAX_STEM_BYTES));
                }
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(change: impl FnOnce(&mut Value)) -> Result<Manifest, String> {
        let mut value = json!({
            "schema_version": 1,
            "id": "author/tool",
            "version": "1.0.0",
            "title": "T",
            "summary": "S",
            "input": [
                { "name": "video", "type": "file", "required": true },
                { "name": "format", "type": "string", "enum": ["wav", "mp3"], "default": "wav" },
                { "name": "seed", "type": "integer", "minimum": 0 },
                { "name": "fast", "type": "boolean", "default": false }
            ],
            "executor": {
                "type": "process",
                "command": "tool",
                "args": [
                    "{input.video}",
                    { "if": "seed", "args": ["--seed={input.seed}"] },
                    { "if": "fast", "args": ["--fast"] },
                    { "if": "format", "equals": "mp3", "args": ["-q"] },
                    "{{x}}",
                    "{output}/{input.video.stem}.{input.format}"
                ]
            }
        });
        change(&mut value);
        Manifest::parse(&value.to_string())
    }

    #[test]
    fn arguments_follow_input() {
        let m = manifest(|_| {}).unwrap();
        let Executor::Process { args, .. } = &m.executor else { panic!() };
        let file = InputFiles::One(InputFile { path: "/u/1".into(), name: "το κλιπ.v2.mp4".into() });
        let files = BTreeMap::from([("video".to_string(), file)]);
        let expand = |input: Value| {
            let input = m.check_input(&input).unwrap().value;
            Context { input: &input, settings: &json!({}), files: &files, output: "/o", package: "/p" }
                .args(args)
                .unwrap()
        };
        assert_eq!(expand(json!({"video": {"upload_id": "u"}})), ["/u/1", "{x}", "/o/το κλιπ.v2.wav"]);
        assert_eq!(
            expand(json!({"video": {"upload_id": "u"}, "seed": 0, "fast": true, "format": "mp3"})),
            ["/u/1", "--seed=0", "--fast", "-q", "{x}", "/o/το κλιπ.v2.mp3"]
        );
    }

    #[test]
    fn a_field_takes_several_files() {
        let with = |field: Value, args: Value| {
            manifest(|v| {
                v["input"] = json!([field]);
                v["executor"]["args"] = args;
            })
        };
        let clips = |more: Value| {
            let mut field = json!({ "name": "clips", "type": "files", "required": true });
            field.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            field
        };
        let m = with(clips(json!({ "minimum": 2, "maximum": 3 })), json!(["-o", "{output}", "{input.clips}"])).unwrap();
        let of = |ids: &[&str]| json!({ "clips": ids.iter().map(|i| json!({ "upload_id": i })).collect::<Vec<_>>() });
        let given = m.check_input(&of(&["b", "a"])).unwrap();
        assert_eq!((given.uploads, &given.value), (vec!["b".to_owned(), "a".to_owned()], &of(&["b", "a"])));
        for bad in
            [of(&["a"]), of(&["a", "b", "c", "d"]), json!({ "clips": ["a", "b"] }), json!({}), json!({ "clips": null })]
        {
            assert!(m.check_input(&bad).is_err(), "{bad}");
        }
        let schema = &m.input_schema()["properties"]["clips"];
        assert_eq!(
            (&schema["type"], &schema["minItems"], &schema["maxItems"]),
            (&json!("array"), &json!(2), &json!(3))
        );
        assert_eq!((&schema["items"]["format"], schema.get("minimum")), (&json!("verso-upload"), None));

        let file = |path: &str| InputFile { path: path.into(), name: "x.mp4".into() };
        let files = BTreeMap::from([("clips".to_owned(), InputFiles::Many(vec![file("/u/b"), file("/u/a")]))]);
        let Executor::Process { args, .. } = &m.executor else { panic!() };
        let input = of(&["b", "a"]);
        let context = Context { input: &input, settings: &json!({}), files: &files, output: "/o", package: "/p" };
        assert_eq!(context.args(args).unwrap(), ["-o", "/o", "/u/b", "/u/a"]);

        // One file is a list of one, and an empty list of an optional field is no value.
        let any =
            with(json!({ "name": "clips", "type": "files" }), json!([{ "if": "clips", "args": ["{input.clips}"] }]));
        let any = any.unwrap();
        assert_eq!(any.check_input(&json!({ "clips": { "upload_id": "a" } })).unwrap().value, of(&["a"]));
        assert_eq!(any.check_input(&of(&[])).unwrap().value, json!({}));
        for (field, args) in [
            (clips(json!({})), json!(["-i={input.clips}"])),
            (clips(json!({})), json!(["{input.clips.stem}"])),
            (clips(json!({ "minimum": 0 })), json!([])),
            (clips(json!({ "minimum": 1.5 })), json!([])),
            (clips(json!({ "minimum": 3, "maximum": 2 })), json!([])),
            (clips(json!({ "maximum": 101 })), json!([])),
            (clips(json!({ "default": [] })), json!([])),
        ] {
            assert!(with(field.clone(), args.clone()).is_err(), "{field} {args}");
        }
    }

    #[test]
    fn settings_fill_arguments() {
        let with_settings = |settings: Value| {
            manifest(|v| {
                v["settings"] = settings;
                v["executor"]["args"] = json!(["-m", "{setting.model}", "-t={setting.threads}"]);
            })
        };
        let m = with_settings(json!([
            { "name": "model", "type": "path", "required": true },
            { "name": "threads", "type": "integer", "minimum": 1, "default": 4 }
        ]))
        .unwrap();
        let Executor::Process { args, .. } = &m.executor else { panic!() };
        assert!(m.settings_values(&Map::new()).unwrap_err().contains("model is not set"));
        let stored = json!({"model": "/m/ggml.bin", "old": 1});
        let settings = m.settings_values(stored.as_object().unwrap()).unwrap();
        assert_eq!(settings, json!({"model": "/m/ggml.bin", "threads": 4}));
        let context =
            Context { input: &json!({}), settings: &settings, files: &BTreeMap::new(), output: "/o", package: "/p" };
        assert_eq!(context.args(args).unwrap(), ["-m", "/m/ggml.bin", "-t=4"]);
        assert!(m.check_settings(json!({"model": null, "threads": 8}).as_object().unwrap()).is_ok());
        for bad in [json!({"model": "m.bin"}), json!({"threads": 0}), json!({"other": 1})] {
            assert!(m.check_settings(bad.as_object().unwrap()).is_err(), "{bad}");
        }
        for bad in [
            json!([{ "name": "model", "type": "path" }]),
            json!([{ "name": "model", "type": "file", "required": true }]),
            json!([{ "name": "model", "type": "path", "default": "relative" }]),
            json!([{ "name": "other", "type": "string", "default": "x" }]),
        ] {
            assert!(with_settings(bad.clone()).is_err(), "{bad}");
        }
        assert!(manifest(|v| v["input"][1] = json!({"name": "format", "type": "path"})).is_err());
    }

    #[test]
    fn equal_numbers_match_regardless_of_notation() {
        assert!(same(&json!(1), &json!(1.0)) && same(&json!("a"), &json!("a")));
        assert!(!same(&json!(1), &json!(1.5)) && !same(&json!("1"), &json!(1)) && !same(&json!(null), &json!(0)));
        assert!(!same(&json!(9007199254740993u64), &json!(9007199254740992u64)));
    }

    #[test]
    fn long_names_leave_room_for_a_suffix() {
        let file = InputFiles::One(InputFile { path: "/u/1".into(), name: format!("α{}.mp4", "λ".repeat(150)) });
        let files = BTreeMap::from([("video".to_string(), file)]);
        let context = Context { input: &json!({}), settings: &json!({}), files: &files, output: "/o", package: "/p" };
        let name = context.expand("{input.video.stem}-words.csv").unwrap();
        assert!(name.starts_with("αλ") && name.len() <= 255 && name.len() > 180, "{name}");
        assert_eq!(truncate("aλ", 2), "a");
    }

    /// A user value is not parsed as a template and stays a single argument.
    #[test]
    fn values_are_not_templates() {
        let m = manifest(|v| {
            v["input"][1] = json!({"name": "format", "type": "string", "required": true});
            v["executor"]["args"] = json!(["{input.format}"]);
        })
        .unwrap();
        let Executor::Process { args, .. } = &m.executor else { panic!() };
        let input = json!({"format": "{output} --x $(id)"});
        let context =
            Context { input: &input, settings: &json!({}), files: &BTreeMap::new(), output: "/o", package: "/p" };
        assert_eq!(context.args(args).unwrap(), ["{output} --x $(id)"]);
    }

    #[test]
    fn bad_inputs_are_rejected() {
        let m = manifest(|_| {}).unwrap();
        let video = json!({"upload_id": "u"});
        for bad in [
            json!(null),
            json!({}),
            json!({"video": "u"}),
            json!({"video": {"upload_id": "u", "path": "/etc/passwd"}}),
            json!({"video": video, "format": "exe"}),
            json!({"video": video, "seed": -1}),
            json!({"video": video, "seed": 1.5}),
            json!({"video": video, "fast": "yes"}),
            json!({"video": video, "args": []}),
        ] {
            assert!(m.check_input(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn bad_manifests_are_rejected() {
        let changes: [fn(&mut Value); 39] = [
            |v| v["titles"] = json!({"RU": "x"}),
            |v| v["titles"] = json!({"ru": " "}),
            |v| v["summaries"] = json!({"RU": "x"}),
            |v| v["input"][0]["titles"] = json!({"ru": " "}),
            |v| (v["input"][0]["description"], v["input"][0]["descriptions"]) = (Value::Null, json!({"ru": "x"})),
            |v| v["schema_version"] = json!(2),
            |v| v["id"] = json!("../tool"),
            |v| v["id"] = json!("author/Tool"),
            |v| v["version"] = json!("1"),
            |v| v["sumary"] = json!("typo"),
            |v| v["input"][1]["default"] = json!("exe"),
            |v| v["input"][2]["name"] = json!("video"),
            |v| v["input"][2]["enum"] = json!(["1"]),
            |v| v["input"][1]["enum_titles"] = json!({"ogg": {"en": "Ogg"}}),
            |v| v["input"][1]["enum_titles"] = json!({"wav": {"ru": "x"}}),
            |v| v["input"][1]["enum_titles"] = json!({"wav": {"en": " "}}),
            |v| v["executor"]["command"] = json!("/bin/sh"),
            |v| v["executor"]["command"] = json!("{package}/{platform}/run"),
            |v| v["executor"]["command"] = json!("{package}/../run"),
            |v| v["executor"]["command"] = json!("{package}/"),
            |v| v["executor"]["args"] = json!(["{input.none}"]),
            |v| v["executor"]["args"] = json!(["{input.seed}"]),
            |v| v["executor"]["args"] = json!(["{home}"]),
            |v| v["executor"]["args"] = json!(["{output"]),
            |v| v["executor"] = json!({"type": "http", "url": "http://localhost:1"}),
            |v| v["executor"] = json!({"type": "http", "url": "http://localhost:1", "encoding": "xml"}),
            |v| v["light"] = json!(true),
            |v| (v["light"], v["timeout_seconds"]) = (json!(true), json!(301)),
            |v| (v["light"], v["timeout_seconds"], v["engine"]) = (json!(true), json!(60), json!("llm")),
            |v| (v["gpu"], v["engine"]) = (json!(false), json!("llm")),
            |v| v["gpu"] = json!("no"),
            |v| v["gpu"] = json!("{setting.gpu}"),
            |v| {
                (v["gpu"], v["settings"]) =
                    (json!("{setting.gpu}"), json!([{"name": "gpu", "type": "integer", "default": 1}]))
            },
            |v| (v["gpu"], v["settings"], v["engine"]) = (json!("{setting.gpu}"), gpu_setting(), json!("llm")),
            |v| {
                (v["gpu"], v["settings"]) = (json!("{setting.gpu}"), gpu_setting());
                (v["light"], v["timeout_seconds"]) = (json!(true), json!(60));
            },
            |v| llm(v, true, json!([]), "Extract-Audio", "web", None),
            |v| llm(v, true, json!([]), "extract", "station", None),
            |v| llm(v, true, json!([]), "extract", "Web", None),
            |v| llm(v, true, json!([]), "extract", "web", Some("x".repeat(401))),
        ];
        fn gpu_setting() -> Value {
            json!([{"name": "gpu", "type": "boolean", "default": true}])
        }
        fn llm(v: &mut Value, light: bool, input: Value, name: &str, group: &str, description: Option<String>) {
            (v["light"], v["timeout_seconds"], v["input"]) = (json!(light), json!(60), input);
            v["executor"] = json!({"type": "http", "url": "http://localhost:1"});
            v["llm"] = json!({ "name": name, "group": group, "description": description });
        }
        for (name, good) in
            [("card.svg", true), ("", false), (".", false), ("..", false), ("a/b", false), ("a\n", false)]
        {
            let http = json!({"type": "http", "url": "http://localhost:1", "filename": name});
            let parsed = manifest(|v| {
                v["input"] = json!([]);
                v["executor"] = http;
            });
            assert_eq!(parsed.is_ok(), good, "{name:?}");
        }
        for (i, change) in changes.into_iter().enumerate() {
            assert!(manifest(change).is_err(), "change {i}");
        }
        assert!(manifest(|v| (v["light"], v["timeout_seconds"]) = (json!(true), json!(300))).is_ok());
        let uses = |gpu: Value, stored: Value| {
            let m = manifest(|v| (v["gpu"], v["settings"]) = (gpu, gpu_setting())).unwrap();
            m.uses_gpu(stored.as_object().unwrap())
        };
        assert!(manifest(|_| ()).unwrap().uses_gpu(&Map::new()) && !uses(json!(false), json!({"gpu": true})));
        assert!(uses(json!("{setting.gpu}"), json!({})) && uses(json!("{setting.gpu}"), json!({"gpu": true})));
        assert!(!uses(json!("{setting.gpu}"), json!({"gpu": false})));
        assert!(manifest(|v| llm(v, true, json!([]), "extract_audio", "web", None)).is_ok());
        // A tool for models need not be light, and it may take a file: the model gives one by its `artifact_id`.
        let heavy = manifest(|v| {
            llm(v, false, v["input"].clone(), "extract_audio", "web", None);
            v["timeout_seconds"] = json!(900);
            v["executor"] = json!({ "type": "process", "command": "tool", "args": ["{input.video}"] });
        })
        .unwrap();
        assert!(heavy.llm.is_some() && !heavy.light, "a heavy tool with a file field is offered to models");
        assert!(manifest(|v| llm(v, true, json!([]), "extract_audio", "web", Some("x".repeat(400)))).is_ok());
        let visible = manifest(|v| llm(v, true, json!([]), "extract_audio", "web", None)).unwrap();
        assert!(visible.llm.as_ref().is_some_and(|l| l.visible_by_default));
        let hidden = manifest(|v| {
            llm(v, true, json!([]), "extract_audio", "web", None);
            v["llm"]["default"] = json!(false);
        })
        .unwrap();
        assert!(hidden.llm.as_ref().is_some_and(|l| !l.visible_by_default));
    }

    #[test]
    fn a_model_is_not_shown_the_omitted_inputs() {
        let with_omitted =
            |omit: Value| manifest(|v| v["llm"] = json!({ "name": "upscale", "group": "images", "omit": omit }));
        assert!(with_omitted(json!([])).is_ok(), "a tool may omit nothing");
        assert!(with_omitted(json!("image")).is_err(), "a name is a list, not a string");
        assert!(with_omitted(json!(["nope"])).unwrap_err().contains("unknown input field"));
        assert!(with_omitted(json!(["video"])).unwrap_err().contains("is required"));
        assert!(with_omitted(json!(["seed", "seed"])).unwrap_err().contains("listed twice"));
        let m = with_omitted(json!(["format", "seed"])).unwrap();
        assert_eq!(m.llm.as_ref().unwrap().omit, ["format".to_string(), "seed".to_string()]);
        // The ordinary schema keeps every field: only the declaration for models loses the omitted ones.
        assert!(m.input_schema()["properties"]["format"].is_object());
    }

    #[test]
    fn a_model_gets_a_short_result() {
        let r = LlmResult {
            keep: vec!["results".into(), "query".into()],
            limit: Some(2),
            item_keys: vec!["title".into()],
            max_chars: Some(3),
        };
        let long = json!({"query": "abcdef", "results": [{"title": "t1", "x": 1}, {"title": "t2"}, {"title": "t3"}],
                          "engines": ["a"]});
        assert_eq!(r.shorten(long), json!({"query": "abc\u{2026}", "results": [{"title": "t1"}, {"title": "t2"}]}));
        assert_eq!(LlmResult::default().shorten(json!({"a": [1, 2]})), json!({"a": [1, 2]}));
    }
}
