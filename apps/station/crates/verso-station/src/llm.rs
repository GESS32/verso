//! The tools a model may call, in one place (docs/coding-agents.md): `/mcp` uses them now, the chat loop of `/v1`
//! later. A tool of an installed package and a tool of the server itself share one list, one catalogue and one way
//! to call, so a model never has to know where a tool comes from. A package tool's call is a run, answered when it
//! ends; a built-in answers at once and reads only what the caller may already read.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt;
use tokio::time::{Instant, sleep};
use verso_api::RunStatus;
use verso_api::manifest::{CHAT_ENGINE, LIGHT_TIMEOUT, Manifest, file_values, file_values_mut};
use verso_api::permissions::Permission;
use verso_api::{EngineState, LlmCatalog, LlmGroup, LlmTool, PipelineDraft, Titles, Upload};

use crate::db::{self, Created, Keyed};
use crate::http::{Caller, UPLOAD_TTL_SECONDS, check_task, ready_tool};
use crate::{App, ReadLimits, draft, i18n, pipeline, station, tools};

/// The group of the tools the server itself provides; `llm.group` of a package may not use it.
pub const STATION_GROUP: &str = "station";

/// Every name a tool of the station takes. A package may never have one of them, for any caller: the built-ins are
/// offered or not by the caller's rights, but their names stay reserved whatever those rights are.
const BUILTIN_NAMES: &[&str] =
    &["station_status", "station_load", "my_runs", RUN_STATUS, "read_file", LIST_TOOLS, DRAFT_PIPELINE, SAVE_FILE];
/// The one tool of the stdio bridge `verso mcp`, which it adds to the list of the station: the name is not a package's.
const SAVE_FILE: &str = verso_api::BRIDGE_SAVE_FILE;
pub(crate) const RUN_STATUS: &str = "run_status";

/// The group of the tools that make pipelines by a description.
const PIPELINES_GROUP: &str = "pipelines";
const LIST_TOOLS: &str = "list_tools";
const DRAFT_PIPELINE: &str = "draft_pipeline";
/// Told to a model that can draft pipelines, before it calls anything.
const PIPELINE_ADVICE: &str = "When the work takes several steps and any of them uses the GPU, do not call the tools \
                               one by one: the steps after a GPU tool cannot see its files in the same answer. Call \
                               list_tools, then draft_pipeline with all the steps: the user starts it once and it \
                               runs to the end by itself. ";
/// Told to a model whose draft is right.
const DRAFT_NOTE: &str = "The draft is ready and the user sees it with a button to start it; nothing runs yet. Say \
                          in a sentence or two what it does and what the user fills in. Do not call its steps \
                          yourself.";
/// The same for a client of `/mcp`, which has no such button.
const DRAFT_NOTE_MCP: &str = "The draft is right, but nothing is stored or started, and the user has not seen it. Show \
                              it to them as JSON: `verso pipelines create FILE` or POST /api/v1/pipelines starts it, \
                              with the values of the form in `input`.";

/// The advice about pipelines for an agent, which can go on by itself from one step to the next.
const PIPELINE_ADVICE_AGENT: &str = "Steps of one job can be called one after another; when several of them need the \
                                     GPU, draft_pipeline checks them as one plan that the user starts, and allows, \
                                     once. ";

/// How often a call looks at its run.
const POLL: Duration = Duration::from_millis(100);
/// Beyond the tool's own time limit: a light run may wait for a free slot.
const GRACE: Duration = Duration::from_secs(30);
/// A heavy run longer than this is not held by a call any more: the model is told of it and may ask later.
const HEAVY_WAIT: Duration = Duration::from_secs(300);
/// The wait reason of a heavy run whose engine cannot start without stopping other work.
const CONSENT_REASON: &str = "engine_switch_needed";
/// The wait reasons of a heavy run before its engine is tried: it is being started now, or waits for its turn. Whether
/// the start needs the user's consent is not known until then, so a call waits rather than telling the model of it.
const UNTRIED_REASONS: [&str; 2] = [crate::schedule::STARTING, crate::schedule::EXECUTOR_BUSY];
/// Told to a model whose heavy run waits for the owner's consent to switch the engine.
const CONSENT_NOTE: &str = "The run needs the user's consent to switch the GPU engine. Tell the user what will run \
                           and roughly how long; when chat_unavailable is true, warn that this chat is unavailable \
                           until the run ends. The user allows it with a button after your answer: do not call the \
                           tool again for it.";
/// The same for a client of `/mcp`: no button follows its answer, and the consent stays the user's.
const CONSENT_NOTE_MCP: &str = "The run waits for the user's consent: it needs another GPU engine, and starting that \
                                stops the one that works now. Tell the user what will run and roughly how long; when \
                                chat_unavailable is true, the station's chat model stops until the run ends. The user \
                                allows it in a Verso app, or tells you yes: only then run `verso runs \
                                allow-engine-switch RUN_ID` (`verso batches allow-engine-switch BATCH_ID` for a \
                                batch_id). After that follow it with run_status, and do not call the tool again.";
/// Told to a model whose heavy run is queued behind other work, with no reason of its own.
const QUEUED_NOTE: &str = "Waiting behind other work on the station; check it later with run_status.";
/// Told to a model whose heavy run is still going.
const STILL_RUNNING_NOTE: &str = "Still running; check it later with run_status.";
/// The two inputs the server adds to every heavy tool, so that a hundred runs are one call and one short answer.
/// A tool that has an input of that name keeps its own.
const COUNT: &str = "count";
pub(crate) const ITEMS: &str = "items";
/// How long a call waits to learn whether its new run or batch starts, waits or needs the consent.
const SETTLE: Duration = Duration::from_secs(5);
/// Told to a model whose batch is queued or going.
const BATCH_NOTE: &str = "The runs go one after another on their own: tell the user, and do not call the tool again \
                          for them. run_status with this batch_id as run_id shows the progress and the files.";
/// How often `run_status` looks again while it waits, and the longest it may be asked to: less than the minute after
/// which a client such as Codex gives a call up.
const FOLLOW_POLL: Duration = Duration::from_secs(1);
pub const MAX_FOLLOW: u64 = 50;
/// How many files and errors of a batch `run_status` lists.
const BATCH_FILES: usize = 20;
const BATCH_ERRORS: usize = 3;
/// A call that names a file the caller may not read.
const NO_FILE: &str = "The file ID is not available";
/// The instructions a model is given stay under this many characters: its context is dear.
const MAX_INSTRUCTIONS: usize = 6000;
/// The same for an agent: its client may cut a longer text, and the bridge `verso mcp` adds its own lines.
const MAX_AGENT_INSTRUCTIONS: usize = 3000;
/// The result `run_status` tells of a tool that is not for models is at most this many characters of JSON.
const RESULT_CHARS: usize = 2000;
/// How many runs `my_runs` reports at most, and how many processes `station_load`.
const MAX_RUNS: i64 = 20;
const DEFAULT_RUNS: i64 = 10;
const MAX_LOAD: usize = 10;

/// The groups the client switched on. A client that names none gets every group: hiding one is a choice of the
/// client, while a tool the owner hid is never offered at all (see `catalog`).
/// Beside the every-group and the named-list kinds there is a third one: the default groups, every group but
/// `OFF_BY_DEFAULT`, which the chat loop of `/v1` starts with when the client says nothing.
/// A piece with `-` in front leaves out one tool by its model name, whatever group it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Groups {
    /// `None` is every group, or with `defaults` every group but `OFF_BY_DEFAULT`.
    chosen: Option<HashSet<String>>,
    /// The third kind: `wants` then asks `group_default` instead of reading a list.
    defaults: bool,
    /// Tools left out by their model name; an unknown name simply never matches.
    without: HashSet<String>,
    /// Whether `run_status` comes with the tools of packages, whatever groups were chosen.
    follow: bool,
}

impl Groups {
    pub fn all() -> Self {
        Self { chosen: None, defaults: false, without: HashSet::new(), follow: false }
    }

    /// From a comma list such as `web,station,-web_read`; empty pieces and spaces do not count, unknown ids are
    /// simply ignored. `default` stands for the default groups and may stand beside other pieces; with no group
    /// named, or with only exclusions, every group is on.
    pub fn parse(given: Option<&str>) -> Self {
        let mut groups = Self::all();
        for piece in given.unwrap_or_default().split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match piece.strip_prefix('-') {
                Some(name) => {
                    groups.without.insert(name.trim().to_owned());
                }
                None if piece == "default" => groups.defaults = true,
                None => {
                    groups.chosen.get_or_insert_with(HashSet::new).insert(piece.to_owned());
                }
            }
        }
        groups
    }

    /// From the `X-Verso-Tools` header of a chat request: nothing, `default`, or only exclusions is the default
    /// groups of the chat loop, every group but `OFF_BY_DEFAULT`; anything else is a list of group ids, which
    /// `default` and exclusions may stand beside.
    pub fn from_header(value: &str) -> Self {
        let mut groups = Self::parse(Some(value));
        if groups.chosen.is_none() {
            groups.defaults = true;
        }
        groups
    }

    /// For a client that must follow long runs by itself: a call that outlasts it names a run, and without
    /// `run_status` its result would be lost. Only naming that tool as an exclusion leaves it out.
    pub fn with_run_status(self) -> Self {
        Self { follow: true, ..self }
    }

    /// Leave only the tools that are offered.
    fn choose(&self, tools: &mut Vec<ModelTool>) {
        let follow = self.follow && tools.iter().any(|t| !t.is_builtin() && self.takes(t));
        tools.retain(|t| self.takes(t) || (follow && t.name == RUN_STATUS && !self.without.contains(RUN_STATUS)));
    }

    pub fn wants(&self, group: &str) -> bool {
        match &self.chosen {
            Some(chosen) => chosen.contains(group) || (self.defaults && group_default(group)),
            None => !self.defaults || group_default(group),
        }
    }

    /// Whether a tool is offered: its group is on and its name is not one of the exclusions.
    pub fn takes(&self, tool: &ModelTool) -> bool {
        self.wants(&tool.group) && !self.without.contains(&tool.name)
    }
}

/// Where a tool comes from: only this module decides, a client cannot name a tool by its package.
#[derive(Clone)]
enum Kind {
    Package { id: String },
    Builtin,
}

/// One tool a model may call.
#[derive(Clone)]
pub struct ModelTool {
    pub name: String,
    pub title: String,
    pub description: String,
    pub group: String,
    pub input_schema: Value,
    /// What its package says to a person; empty for a built-in, whose title the server translates itself.
    names: Names,
    kind: Kind,
}

impl ModelTool {
    /// Whether the server itself provides it: such a tool only reads.
    pub fn is_builtin(&self) -> bool {
        matches!(self.kind, Kind::Builtin)
    }
}

/// The texts of a package for people, beside the English title.
#[derive(Clone, Default)]
struct Names {
    titles: Titles,
    group: Option<(String, Titles)>,
    confirm: Option<(String, Titles)>,
}

/// Titles of the built-in tools, as their declarations below give them: `apps/station/i18n` translates each.
#[cfg(test)]
pub(crate) const BUILTIN_TITLES: &[&str] = &[
    "Station status",
    "Station load",
    "My runs",
    "Read file",
    "Tools for pipelines",
    "Draft a pipeline",
    "Run status",
];

/// Every tool the caller may call now, by group and name. A tool that is hidden, forbidden, not available now or in
/// a group the client left out is not in the list, and a call to it is refused.
pub async fn catalog(app: &App, caller: &Caller, groups: &Groups) -> Vec<ModelTool> {
    let mut out = package_tools(app, caller).await;
    out.extend(builtin_tools(app, caller));
    groups.choose(&mut out);
    out.sort_by(|a, b| a.group.cmp(&b.group).then(a.name.cmp(&b.name)));
    out
}

/// Groups the chat loop starts with off when the client chose nothing: a web search spends the owner's terms of a
/// search engine, so only `web` is off and every other group is on.
pub(crate) const OFF_BY_DEFAULT: &[&str] = &["web"];

/// Whether this group is on in the chat loop while the client chose nothing.
pub(crate) fn group_default(id: &str) -> bool {
    !OFF_BY_DEFAULT.contains(&id)
}

/// The catalogue as a client shows it, in its languages: the groups in the order the tools come, and the instructions
/// of those tools.
pub(crate) fn catalogue_view(tools: &[ModelTool], today: &str, prefers: &[String]) -> LlmCatalog {
    let groups = tools.chunk_by(|a, b| a.group == b.group).map(|tools| group_view(tools, prefers)).collect();
    LlmCatalog { groups, instructions: instructions(tools, today) }
}

/// One group with its tools. Its texts come from the first tool whose package gives them.
fn group_view(tools: &[ModelTool], prefers: &[String]) -> LlmGroup {
    let id = tools[0].group.clone();
    let said = |(text, translated): &(String, Titles)| {
        let mut text = text.clone();
        station::name_for(&mut text, translated, prefers);
        text
    };
    LlmGroup {
        title: (tools.iter().find_map(|t| t.names.group.as_ref()).map(said))
            .or_else(|| i18n::group_title(&id, prefers))
            .unwrap_or_else(|| id.clone()),
        confirm: tools.iter().find_map(|t| t.names.confirm.as_ref()).map(said),
        default: group_default(&id),
        tools: tools.iter().map(|t| tool_view(t, prefers)).collect(),
        id,
    }
}

fn tool_view(t: &ModelTool, prefers: &[String]) -> LlmTool {
    let mut title = t.title.clone();
    match t.kind {
        Kind::Builtin => title = i18n::tr(&title, prefers),
        Kind::Package { .. } => station::name_for(&mut title, &t.names.titles, prefers),
    }
    LlmTool { name: t.name.clone(), title, description: t.description.clone() }
}

/// The tools of the installed packages.
///
/// Of two with the same name, the first by id wins, and a package never takes the name of a built-in: those belong
/// to the station and cannot be replaced by a package, whoever calls — so every name in `BUILTIN_NAMES` is taken,
/// not only the built-ins this caller is offered. A model should not be offered a search whose service is down either.
async fn package_tools(app: &App, caller: &Caller) -> Vec<ModelTool> {
    let taken: HashSet<&str> = BUILTIN_NAMES.iter().copied().collect();
    // The owner's choices, read once for the whole list. When the database does not answer, no tool is offered:
    // a tool the owner hid must never come back by a failed read.
    let chosen = match app.db.call(|c| db::all_tool_llm(c)).await {
        Ok(chosen) => chosen,
        Err(e) => {
            eprintln!("llm: cannot read what models may see: {e}");
            return Vec::new();
        }
    };
    let mut active: Vec<Manifest> = tools::active(app).await.unwrap_or_default();
    active.sort_by(|a, b| a.id.cmp(&b.id));
    let (mut names, mut out) = (HashSet::new(), vec![]);
    for m in active {
        let visible = m.llm.as_ref().is_some_and(|llm| chosen.get(&m.id).copied().unwrap_or(llm.visible_by_default));
        if !visible || !caller.can_run(&m.id) {
            continue;
        }
        let Some(llm) = m.llm.clone() else { continue };
        if !names.insert(llm.name.clone()) || tools::unavailable_reason(app, &m).await.is_some() {
            continue;
        }
        let mut schema = model_declaration(&m.input_schema(), &llm.omit);
        if !m.light {
            offer_many(&mut schema);
        }
        let tool = ModelTool {
            name: llm.name.clone(),
            title: m.title.clone(),
            description: llm.description.clone().unwrap_or_else(|| m.summary.clone()),
            group: llm.group.clone(),
            input_schema: schema,
            names: Names {
                titles: m.titles.clone(),
                group: llm.group_title.map(|title| (title, llm.group_titles)),
                confirm: llm.confirm.map(|question| (question, llm.confirms)),
            },
            kind: Kind::Package { id: m.id.clone() },
        };
        if taken.contains(tool.name.as_str()) {
            eprintln!("llm: {} is not offered: the built-in tool is already named {}", m.id, tool.name);
            continue;
        }
        out.push(tool);
    }
    out
}

/// What the model is told of a file field: a file of an earlier result, or a file it uploaded itself.
const FILE_NOTE: &str = verso_api::MODEL_FILE_NOTE;

/// What the model is told of `upload_id`: a file it uploaded, or one the user attached to the chat.
const UPLOAD_NOTE: &str = "An id of a file you uploaded for this tool, or \"attachment:N\", a file the user attached \
                          to this chat.";

/// The file field of the manifest schema (`format: verso-upload`) as a model can fill it: exactly one of the two ids.
fn model_file_field(field: &Value) -> Value {
    let mut schema = json!({
        "type": "object",
        "description": FILE_NOTE,
        "additionalProperties": false,
        "minProperties": 1,
        "maxProperties": 1,
        "properties": {
            "artifact_id": { "type": "string", "description": "A file an earlier tool result made." },
            "upload_id": { "type": "string", "description": UPLOAD_NOTE },
        },
    });
    // What the manifest says of the field is kept, with the note added to it.
    if let Some(title) = field.get("title").filter(|title| title.is_string()) {
        schema["title"] = title.clone();
    }
    if let Some(text) = field.get("description").and_then(Value::as_str).filter(|d| !d.trim().is_empty()) {
        schema["description"] = json!(format!("{text} {FILE_NOTE}"));
    }
    schema
}

/// A list of files in the same way: each of its items is a file as above.
fn model_files_field(field: &Value) -> Value {
    let mut schema = field.clone();
    schema["items"] = model_file_field(&field["items"]);
    schema
}

/// The input schema as the model is given: only a file field is changed, the rest stays as the client's form reads it.
fn model_schema(schema: &Value) -> Value {
    let mut out = schema.clone();
    let Some(properties) = out["properties"].as_object_mut() else { return out };
    for field in properties.values_mut() {
        if field["format"].as_str() == Some("verso-upload") {
            let replaced = model_file_field(field);
            *field = replaced;
        } else if field["items"]["format"].as_str() == Some("verso-upload") {
            *field = model_files_field(field);
        }
    }
    out
}

/// The declaration a model is given: the inputs `llm.omit` names are gone — a manifest may not omit a required one,
/// so none of them can be in `required` — and the order of the client's form goes with them. The form of the user
/// and the check of a call's arguments still see every field.
fn model_declaration(schema: &Value, omit: &[String]) -> Value {
    let mut out = model_schema(schema);
    // The keys of the client's form go: a model fills in the values themselves.
    if let Some(top) = out.as_object_mut() {
        top.remove("x-verso-order");
    }
    let Some(properties) = out["properties"].as_object_mut() else { return out };
    properties.retain(|name, _| !omit.iter().any(|omitted| omitted == name));
    for field in properties.values_mut().filter_map(Value::as_object_mut) {
        field.remove(verso_api::manifest::ENUM_TITLES);
    }
    out
}

/// A heavy tool may be asked for many runs in one call. `required` stays as it is: the plain call is the common one,
/// and what `items` gives replaces the inputs beside it anyway.
fn offer_many(schema: &mut Value) {
    let Some(properties) = schema["properties"].as_object_mut() else { return };
    properties.entry(COUNT).or_insert_with(|| {
        json!({
            "type": "integer", "minimum": 1, "maximum": db::MAX_BATCH_ITEMS,
            "description": "How many runs to make with the same inputs; leave out for one."
        })
    });
    properties.entry(ITEMS).or_insert_with(|| {
        json!({
            "type": "array", "items": { "type": "object" }, "maxItems": db::MAX_BATCH_ITEMS,
            "description": "Different runs in one call: an object of inputs for each run, replacing the inputs given \
                            beside items."
        })
    });
}

/// The inputs of every run a call asks for: one, unless `count` or `items` says otherwise. Each of `items` is laid
/// over the inputs beside it, and `count` repeats what comes out. A model may fill in what it leaves out with null.
fn inputs_of(manifest: &Manifest, input: Value) -> Result<Vec<Value>, String> {
    let mut shared = match input {
        Value::Object(shared) if !manifest.light => shared,
        Value::Object(mut only) => {
            only.retain(|_, given| !given.is_null());
            return Ok(vec![only.into()]);
        }
        Value::Null => return inputs_of(manifest, json!({})),
        other => return Ok(vec![other]),
    };
    let schema = manifest.input_schema();
    let mut take = |name: &str| match schema["properties"].get(name) {
        Some(_) => None,
        None => shared.remove(name).filter(|given| !given.is_null()),
    };
    let count = match take(COUNT) {
        None => 1,
        Some(given) => given
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("Invalid arguments: {COUNT} must be an integer of at least 1"))?,
    };
    let wrong = || format!("Invalid arguments: {ITEMS} must be a list of objects, one for each run");
    let items = match take(ITEMS) {
        None => vec![Map::new()],
        Some(Value::Array(given)) if !given.is_empty() => given
            .into_iter()
            .map(|item| match item {
                Value::Object(fields) => Ok(fields),
                _ => Err(wrong()),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(wrong()),
    };
    // Counted before anything is built: a huge `count` must not cost memory.
    if count.saturating_mul(items.len() as u64) > db::MAX_BATCH_ITEMS {
        return Err(format!("Invalid arguments: one call makes at most {} runs", db::MAX_BATCH_ITEMS));
    }
    let mut out = Vec::new();
    for item in items {
        let mut input = shared.clone();
        input.extend(item);
        input.retain(|_, given| !given.is_null());
        out.extend(std::iter::repeat_n(Value::Object(input), count as usize));
    }
    Ok(out)
}

/// What one call answers: the compact JSON text for the model, the files the call made, if any, and the consent a
/// heavy run waits for, which the client turns into a button.
#[derive(Default)]
pub struct Answer {
    pub text: String,
    pub files: Vec<verso_api::Artifact>,
    /// Set only when a heavy run waits for the user to allow an engine switch.
    pub consent: Option<Consent>,
    /// A pipeline the model made, already checked: the client shows it with a button to start it.
    pub draft: Option<PipelineDraft>,
}

/// What a heavy call made: one run, or a batch of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    Run(String),
    Batch { id: String, runs: u64 },
}

impl Work {
    pub fn id(&self) -> &str {
        match self {
            Self::Run(id) | Self::Batch { id, .. } => id,
        }
    }

    /// The start of an answer about this work.
    fn told(&self) -> Value {
        match self {
            Self::Run(id) => json!({ "run_id": id }),
            Self::Batch { id, runs } => json!({ "batch_id": id, "runs": runs }),
        }
    }
}

/// Heavy work that waits for the user's consent to switch the GPU engine: one consent for a whole batch.
#[derive(Debug, Clone)]
pub struct Consent {
    pub work: Work,
    /// The tool as the model called it, not its id.
    pub tool: String,
    /// For all the runs of the work together.
    pub estimate_seconds: Option<u64>,
    pub chat_unavailable: bool,
}

/// One call: a package tool as a run waited for, a built-in answered at once. Built-ins make no files. `hold` is the
/// longest the client can wait for the answer: a run that takes longer, light or not, goes on and is told of.
pub async fn call(
    app: &Arc<App>,
    caller: &Caller,
    groups: &Groups,
    name: &str,
    args: Value,
    hold: Option<Duration>,
) -> Result<Answer, String> {
    // By the catalogue, so that a tool the caller may not use answers as a tool that does not exist.
    let found = catalog(app, caller, groups).await.into_iter().find(|t| t.name == name);
    match found.map(|t| t.kind) {
        Some(Kind::Package { id }) => package(app, caller, &id, name, args, hold).await,
        Some(Kind::Builtin) if name == DRAFT_PIPELINE => draft_pipeline(app, caller, groups, args).await,
        Some(Kind::Builtin) if name == LIST_TOOLS => {
            list_tools(app, caller, groups, &args).await.map(|text| Answer { text, ..Answer::default() })
        }
        Some(Kind::Builtin) => builtin(app, caller, name, &args).await.map(|text| Answer { text, ..Answer::default() }),
        None => Err(format!("The station has no tool {name}")),
    }
}

/// One call of a package tool: a run is made and waited for, and the answer is the result, shortened as the
/// manifest says, with the files of the run beside it. A light call ends with its run — when the time is out or the
/// caller hangs up, the run is cancelled; a heavy one leaves its run alone and tells of it instead, and so does
/// any run that outlasts `hold`.
async fn package(
    app: &Arc<App>,
    caller: &Caller,
    tool_id: &str,
    name: &str,
    input: Value,
    hold: Option<Duration>,
) -> Result<Answer, String> {
    let manifest = ready_tool(app, tool_id).await.map_err(|e| e.detail().to_owned())?;
    let mut inputs = inputs_of(&manifest, input)?;
    if inputs.len() > 1 {
        return batch(app, caller, &manifest, name, inputs, hold).await;
    }
    let input = inputs.pop().unwrap_or_default();
    // A file of an earlier result becomes an upload of this run, and must be dropped again if no run is made.
    let mut linked = Linked::new(app);
    let input = upload_files(app, caller, &mut linked, &input).await?;
    let (task, version) = check_task(&manifest, &input).map_err(|e| {
        linked.discard();
        format!("Invalid arguments: {e}")
    })?;
    let keyed = Keyed { key: None, request: format!("{tool_id}\n{input}"), viewer: caller.viewer() };
    let created = app
        .db
        .call(db::then_notify(&app.wake, move |c| {
            let made = db::create_run(c, task, &version, &keyed)?;
            if let Ok(Created::New(run)) = &made {
                db::gives_chat_back(c, &run.run_id)?;
            }
            Ok(made)
        }))
        .await
        .map_err(|e| {
            linked.discard();
            e.to_string()
        })?
        .map_err(|e| {
            linked.discard();
            format!("{e:?}")
        })?;
    // The run exists: those files are its inputs now, and the janitor takes care of them like any upload.
    linked.taken();
    let (Created::New(run) | Created::Existing(run)) = created;
    let mut guard = CancelOnDrop { app: app.clone(), work: Some(Work::Run(run.run_id.clone())) };
    let limit = Duration::from_secs(manifest.timeout_seconds.unwrap_or(LIGHT_TIMEOUT)) + GRACE;
    let begun = Instant::now();
    let (end, waiting) = (begun + limit, begun + heavy_wait(hold));
    loop {
        let id = run.run_id.clone();
        // A run that cannot be read now is no reason to stop it: a heavy one must survive, and only the caller
        // going away cancels it, which is the `Drop` of the guard when this future is dropped.
        let read = move |c: &mut rusqlite::Connection| {
            let Some(run) = db::get_run(c, &id)? else { return Ok(None) };
            // Until the queue has looked at a new run, it seems to wait behind other work like any other.
            let engine = begun.elapsed() < SETTLE || db::waits_for_engine(c, &run)?;
            Ok(Some((run, engine)))
        };
        let polled = app.db.call(read).await.map_err(|e| e.to_string());
        let (now, for_engine) = match polled {
            Ok(Some(read)) => read,
            Ok(None) => {
                if !manifest.light {
                    guard.work = None;
                }
                return Err("The run is gone".to_string());
            }
            Err(e) => {
                if !manifest.light {
                    guard.work = None;
                }
                return Err(e);
            }
        };
        match now.status {
            RunStatus::Succeeded => {
                guard.work = None;
                let result = shaped(&manifest, now.result.unwrap_or_else(|| json!({})));
                let files = now.artifacts;
                let text = result_with_files(result, &files).to_string();
                return Ok(Answer { text, files, ..Answer::default() });
            }
            RunStatus::Failed | RunStatus::Cancelled => {
                guard.work = None;
                return Err(now.error.map_or_else(|| "The run was cancelled".into(), |e| e.message));
            }
            // A heavy run waits behind long work or for the owner's consent: the model is told of it at once, and
            // the run stays where it is, so that a consent given later still starts it. One with no reason of its
            // own, and one whose engine was not tried yet (that may turn into a consent), are left to the checks
            // below, and every arm that returns nothing sleeps.
            RunStatus::Queued
                if !manifest.light
                    && now.wait_reason.as_deref().is_some_and(|r| !for_engine || !UNTRIED_REASONS.contains(&r)) =>
            {
                guard.work = None;
                let reason = now.wait_reason.as_deref();
                if reason == Some(CONSENT_REASON) {
                    return Ok(consent_answer(app, &manifest, name, Work::Run(run.run_id)).await);
                }
                return Ok(waiting_answer(&run.run_id, &now.status, reason));
            }
            _ if (!manifest.light || hold.is_some()) && Instant::now() > waiting => {
                guard.work = None;
                return Ok(waiting_answer(&run.run_id, &now.status, now.wait_reason.as_deref()));
            }
            _ if manifest.light && Instant::now() > end => {
                return Err(format!("{tool_id} did not finish in {} s", limit.as_secs()));
            }
            _ => sleep(POLL).await,
        }
    }
}

/// The result of a tool as its package wants a model to see it.
fn shaped(manifest: &Manifest, result: Value) -> Value {
    match manifest.llm.as_ref().and_then(|llm| llm.result.as_ref()) {
        Some(shape) => shape.shorten(result),
        None => result,
    }
}

/// How long a call holds a run that is not over: as long as its client can wait, and never beyond `HEAVY_WAIT`.
fn heavy_wait(hold: Option<Duration>) -> Duration {
    hold.map_or(HEAVY_WAIT, |hold| hold.min(HEAVY_WAIT))
}

/// `run_status` for a client that follows a run by calls alone: it answers when the run or batch ends or needs the
/// user, or after `wait`, so that the client need not ask over and over. A wait for the consent is told only after
/// `SETTLE`: a run that was just allowed still shows it until the queue looks again.
pub async fn follow(
    app: &Arc<App>,
    caller: &Caller,
    groups: &Groups,
    args: Value,
    wait: Duration,
) -> Result<Answer, String> {
    let begun = Instant::now();
    loop {
        let answer = call(app, caller, groups, RUN_STATUS, args.clone(), None).await?;
        let Ok(mut seen) = serde_json::from_str::<Value>(&answer.text) else { return Ok(answer) };
        let consent = seen["wait_reason"] == CONSENT_REASON;
        let over = !going(&seen) || (consent && begun.elapsed() >= SETTLE.min(wait));
        if !over && begun.elapsed() < wait {
            sleep(FOLLOW_POLL.min(wait.saturating_sub(begun.elapsed()))).await;
            continue;
        }
        if !consent {
            return Ok(answer);
        }
        // What a call that ends with `needs_consent` tells: the consent may be needed only after the call was over.
        let manifest = match seen["tool_id"].as_str() {
            Some(tool_id) => tools::find(app, tool_id, None).await.ok().flatten(),
            None => None,
        };
        let id = seen["batch_id"].as_str().or(seen["run_id"].as_str()).unwrap_or_default();
        let (estimate, unavailable) = consent_facts(app, manifest.as_ref(), id).await;
        if let Some(seconds) = estimate {
            seen["estimate_seconds"] = json!(seconds);
        }
        seen["chat_unavailable"] = json!(unavailable);
        seen["note"] = json!(CONSENT_NOTE_MCP);
        return Ok(Answer { text: seen.to_string(), ..answer });
    }
}

/// Whether a run or a batch, as `run_status` tells of it, may still change on its own.
fn going(seen: &Value) -> bool {
    matches!(seen["status"].as_str(), Some("queued" | "running" | "cancelling" | "active"))
}

/// One call that makes many runs: a started batch, answered as soon as it is known whether it goes, waits or needs
/// the user's consent. Its runs are never waited for, and their results are not in the answer: a hundred of them
/// would fill the model's context.
async fn batch(
    app: &Arc<App>,
    caller: &Caller,
    manifest: &Manifest,
    name: &str,
    inputs: Vec<Value>,
    hold: Option<Duration>,
) -> Result<Answer, String> {
    let mut linked = Linked::new(app);
    let mut tasks = Vec::with_capacity(inputs.len());
    for (i, input) in inputs.iter().enumerate() {
        let input = upload_files(app, caller, &mut linked, input).await?;
        let (task, _) = check_task(manifest, &input).map_err(|e| {
            linked.discard();
            format!("Invalid arguments of run {}: {e}", i + 1)
        })?;
        tasks.push(task);
    }
    let (title, version, viewer) = (manifest.title.clone(), manifest.version.to_string(), caller.viewer());
    let create = move |c: &mut rusqlite::Connection| db::create_started_batch(c, &title, &tasks, &version, &viewer);
    let made = app.db.call(db::then_notify(&app.wake, create)).await;
    let made = made.map_err(|e| e.to_string()).and_then(|made| made.map_err(|e| format!("{e:?}")));
    let made = made.inspect_err(|_| linked.discard())?;
    linked.taken();
    let work = Work::Batch { id: made.batch_id, runs: made.progress.total };
    let mut guard = CancelOnDrop { app: app.clone(), work: Some(work.clone()) };
    let begun = Instant::now();
    loop {
        let id = work.id().to_owned();
        let read =
            move |c: &mut rusqlite::Connection| Ok((db::get_batch_summary(c, &id)?, db::batch_wait_reason(c, &id)?));
        // As with one heavy run: only the caller going away cancels the batch, not a failed read.
        let (now, reason) = match app.db.call(read).await {
            Ok((Some(now), reason)) => (now, reason),
            Ok((None, _)) => {
                guard.work = None;
                return Err("The batch is gone".to_string());
            }
            Err(e) => {
                guard.work = None;
                return Err(e.to_string());
            }
        };
        let begins = now.progress.queued < now.progress.total;
        let untried = reason.as_deref().is_some_and(|r| UNTRIED_REASONS.contains(&r));
        let limit = if untried { heavy_wait(hold) } else { SETTLE };
        let known = reason.is_some() && !untried;
        if !begins && !known && begun.elapsed() < limit {
            sleep(POLL).await;
            continue;
        }
        guard.work = None;
        if !begins && reason.as_deref() == Some(CONSENT_REASON) {
            return Ok(consent_answer(app, manifest, name, work).await);
        }
        let mut out = work.told();
        out["status"] = json!(if begins { "running" } else { "queued" });
        if let (false, Some(reason)) = (begins, reason) {
            out["wait_reason"] = json!(reason);
        }
        out["note"] = json!(BATCH_NOTE);
        return Ok(Answer { text: out.to_string(), ..Answer::default() });
    }
}

/// Why a heavy run waits for a reason other than the consent: it clears itself later on its own.
fn wait_note(reason: &str) -> String {
    format!("The run waits: {reason}. It starts later on its own; check it with run_status.")
}

/// The answer of a heavy call whose run is queued or still going: the run itself is left as it is.
fn waiting_answer(run_id: &str, status: &RunStatus, wait_reason: Option<&str>) -> Answer {
    let text = match (status, wait_reason) {
        (RunStatus::Queued, Some(reason)) => json!({
            "run_id": run_id,
            "status": "queued",
            "wait_reason": reason,
            "note": wait_note(reason),
        }),
        (RunStatus::Queued, None) => json!({ "run_id": run_id, "status": "queued", "note": QUEUED_NOTE }),
        _ => json!({ "run_id": run_id, "status": "running", "note": STILL_RUNNING_NOTE }),
    };
    Answer { text: text.to_string(), ..Answer::default() }
}

/// What the user decides by: how long the work takes, and whether it stops the chat engine that runs now.
async fn consent_facts(app: &App, manifest: Option<&Manifest>, id: &str) -> (Option<u64>, bool) {
    // A database that does not answer only drops the estimate, and a station that cannot be read says nothing of
    // the chat: neither is a reason to hold the answer up.
    let estimate = crate::forecast::current(app).await.of(id).and_then(|e| e.seconds);
    let station = station::status(app).await.ok();
    let tool_engine = manifest.and_then(Manifest::needs_engine).and_then(|name| engine_of(station.as_ref(), name));
    let tool_engine = tool_engine.map(|e| e.engine_id.clone());
    let unavailable = station.as_ref().is_some_and(|s| chat_unavailable(s, tool_engine.as_deref()));
    (estimate, unavailable)
}

/// Heavy work that waits for the user's consent to switch the engine: it stays where it is, and the model is told
/// what will run and for how long. A chat engine that stops for it comes back after: `db::owe_chat`.
async fn consent_answer(app: &Arc<App>, manifest: &Manifest, tool: &str, work: Work) -> Answer {
    let (estimate, unavailable) = consent_facts(app, Some(manifest), work.id()).await;
    Answer {
        text: consent_text(&work, estimate, unavailable, CONSENT_NOTE),
        consent: Some(Consent {
            work,
            tool: tool.to_owned(),
            estimate_seconds: estimate,
            chat_unavailable: unavailable,
        }),
        ..Answer::default()
    }
}

/// What the model is told of work that waits for the consent: the estimate is left out when the tool has no run yet.
fn consent_text(work: &Work, estimate_seconds: Option<u64>, chat_unavailable: bool, note: &str) -> String {
    let mut out = work.told();
    out["status"] = json!("needs_consent");
    out["chat_unavailable"] = json!(chat_unavailable);
    out["note"] = json!(note);
    if let Some(seconds) = estimate_seconds {
        out["estimate_seconds"] = json!(seconds);
    }
    out.to_string()
}

/// The same work told to a client of `/mcp`.
pub fn consent_text_for_mcp(consent: &Consent) -> String {
    consent_text(&consent.work, consent.estimate_seconds, consent.chat_unavailable, CONSENT_NOTE_MCP)
}

/// The engine a run of a tool goes to, as the executor resolves it: by id first, then by kind.
pub(crate) fn engine_of<'a>(station: Option<&'a verso_api::Station>, name: &str) -> Option<&'a verso_api::Engine> {
    let station = station?;
    station.engines.iter().find(|e| e.engine_id == name).or_else(|| station.engines.iter().find(|e| e.kind == name))
}

/// The chat engine running now, the one a switch of the engine would stop.
pub(crate) fn running_chat(station: &verso_api::Station) -> Option<&verso_api::Engine> {
    station.engines.iter().find(|e| e.kind == CHAT_ENGINE && e.state == EngineState::Running)
}

/// The chat engine running now and its preset, for a pipeline that gives the chat back.
pub(crate) async fn chat_to_return(app: &App) -> Option<(String, Option<String>)> {
    let station = station::status(app).await.ok()?;
    running_chat(&station).map(|chat| (chat.engine_id.clone(), chat.preset.clone()))
}

/// Whether this chat is unavailable until the run ends: a chat engine runs now and it is not the one the tool
/// itself goes to.
pub(crate) fn chat_unavailable(station: &verso_api::Station, tool_engine: Option<&str>) -> bool {
    running_chat(station).is_some_and(|chat| Some(chat.engine_id.as_str()) != tool_engine)
}

/// The result as the model reads it, with the files of the run beside it: they join a result object, and a result
/// that is no object keeps its own place under `result`.
fn result_with_files(result: Value, files: &[verso_api::Artifact]) -> Value {
    if files.is_empty() {
        return result;
    }
    let listed = files
        .iter()
        .map(|f| json!({ "artifact_id": f.artifact_id, "name": f.name, "type": f.media_type, "size": f.size }))
        .collect::<Vec<_>>();
    match result {
        Value::Object(mut map) => {
            map.insert("files".into(), Value::Array(listed));
            Value::Object(map)
        }
        other => json!({ "result": other, "files": listed }),
    }
}

/// The files a call links for its run, dropped again when the call ends before the run was made.
struct Linked {
    app: Arc<App>,
    ids: Vec<String>,
    /// The upload each file became: a file given to every run of a batch is linked once.
    made: HashMap<String, String>,
}

impl Linked {
    fn new(app: &Arc<App>) -> Self {
        Self { app: app.clone(), ids: vec![], made: HashMap::new() }
    }

    /// Remember a linked file: the run may still not be made.
    fn push(&mut self, artifact_id: String, upload_id: String) {
        self.ids.push(upload_id.clone());
        self.made.insert(artifact_id, upload_id);
    }

    /// The run was made, so these files are its inputs and stay.
    fn taken(&mut self) {
        self.ids.clear();
    }

    /// Nothing will read them: the files of this call are removed and its rows go with them. The rows are dropped
    /// on their own task, as a cancellation is, since this happens on the way out of a failed call.
    fn discard(&mut self) {
        if self.ids.is_empty() {
            return;
        }
        let ids = std::mem::take(&mut self.ids);
        for id in &ids {
            let _ = std::fs::remove_file(self.app.dirs.uploads.join(id));
        }
        let app = self.app.clone();
        tokio::spawn(async move {
            let drop = move |c: &mut rusqlite::Connection| ids.iter().try_for_each(|id| db::delete_upload(c, id));
            if let Err(e) = app.db.call(drop).await {
                eprintln!("llm: cannot remove the uploads of a call that ended: {e}");
            }
        });
    }
}

/// The file if this caller may read it, as `GET /artifacts/{id}` in http.rs does: its own run must be visible.
async fn readable(app: &Arc<App>, caller: &Caller, artifact_id: &str) -> Result<Option<verso_api::Artifact>, String> {
    let (viewer, id) = (caller.viewer(), artifact_id.to_owned());
    let read = move |c: &mut rusqlite::Connection| {
        Ok(db::get_artifact(c, &id)?.filter(|a| viewer.sees(c, &a.run_id).unwrap_or(false)))
    };
    app.db.call(read).await.map_err(|e| e.to_string())
}

/// A file value `{"artifact_id": ID}` becomes an upload the run reads: the file is linked into the uploads
/// directory and a row is added for it, as `POST /uploads` does. `{"upload_id": ...}` stays as it is. Every file is
/// looked at first, and the ones already linked are dropped again when anything fails.
async fn upload_files(app: &Arc<App>, caller: &Caller, linked: &mut Linked, input: &Value) -> Result<Value, String> {
    if !input.is_object() {
        return Ok(input.clone());
    }
    for given in input.as_object().into_iter().flat_map(Map::values).flat_map(file_values) {
        if let Some(artifact_id) = given.get("artifact_id").and_then(Value::as_str)
            && readable(app, caller, artifact_id).await?.is_none()
        {
            linked.discard();
            return Err(NO_FILE.to_owned());
        }
    }
    let (mut value, owner) = (input.clone(), caller.device_id());
    for given in value.as_object_mut().into_iter().flat_map(Map::values_mut).flat_map(file_values_mut) {
        let Some(artifact_id) = given.get("artifact_id").and_then(Value::as_str).map(str::to_owned) else { continue };
        if let Some(upload_id) = linked.made.get(&artifact_id) {
            *given = json!({ "upload_id": upload_id });
            continue;
        }
        let (upload_id, file) = match pipeline::link_artifact(app, &artifact_id, &caller.viewer()).await {
            Ok(added) => added,
            Err(e) => {
                linked.discard();
                return Err(e);
            }
        };
        let row = Upload { upload_id: upload_id.clone(), name: file.name, size: file.size, expires_at: String::new() };
        let expires_at = db::now_ms() + UPLOAD_TTL_SECONDS as i64 * 1000;
        // The loop goes on to the next file, and a closure takes what it captures: each row gets its own owner.
        let owner = owner.clone();
        let saved = app.db.call(move |c| db::register_upload(c, &row, expires_at, owner.as_deref())).await;
        if let Err(e) = saved {
            let _ = std::fs::remove_file(app.dirs.uploads.join(&upload_id));
            linked.discard();
            return Err(e.to_string());
        }
        linked.push(artifact_id, upload_id.clone());
        *given = json!({ "upload_id": upload_id });
    }
    Ok(value)
}

/// A call that ends before its work (the caller hung up, the time is out) cancels the run or the whole batch.
struct CancelOnDrop {
    app: Arc<App>,
    work: Option<Work>,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let Some(work) = self.work.take() else { return };
        let app = self.app.clone();
        tokio::spawn(async move {
            let cancel = move |c: &mut rusqlite::Connection| match &work {
                Work::Run(id) => db::cancel_run(c, id).map(drop),
                Work::Batch { id, .. } => db::cancel_batch(c, id).map(drop),
            };
            if let Err(e) = app.cancel_with(cancel).await {
                eprintln!("llm: cannot cancel the work of a call: {e}");
            }
        });
    }
}

/// What a model is told of the station and of the tools it may call, in plain English and short.
pub fn instructions(tools: &[ModelTool], today: &str) -> String {
    let head = concat!(
        "You are the chat model of a Verso station: a computer with a GPU that runs local models and tools for its ",
        "owner. You can call the station's tools. A tool call starts a run on the station and answers when it ends; ",
        "results are shortened. A result lists its files by `artifact_id`, and a tool takes one as ",
        "{\"artifact_id\": \"...\"}; you never see what is inside a file. A GPU tool may answer needs_consent: ",
        "tell the user what will run and for how long, and that this chat is unavailable meanwhile when ",
        "chat_unavailable is true; the user allows it with a button, so do not retry. For many results of a tool ",
        "that takes `count` or `items`, make one call with them, not many calls. When no tool does what the user ",
        "asks for, say so before you start and offer what the tools can do; do not imitate it with other tools ",
        "unasked. "
    );
    // Only for a model that has the tool: work done call by call stops the chat and asks for consent at every GPU step.
    let steps = if tools.iter().any(|t| t.name == DRAFT_PIPELINE) { PIPELINE_ADVICE } else { "" };
    with_groups(&format!("{head}{steps}Today is {today} (UTC).\n\n"), tools, MAX_INSTRUCTIONS)
}

/// The same for an agent that connects to `/mcp`: it works for the user elsewhere, and the station is one of its
/// tools. The first sentences stand by themselves, for a client that shows its model no more than those.
pub fn agent_instructions(tools: &[ModelTool], today: &str) -> String {
    let head = concat!(
        "Tools of a Verso station: the user's own computer with a GPU, which runs AI models and tools for them. A ",
        "call starts a run on the station and answers when it ends; one that takes long answers with a run_id and ",
        "goes on: follow it with run_status, and do not call the tool again. A result lists its files by ",
        "artifact_id, and another tool takes one as {\"artifact_id\": \"...\"}. The GPU holds one engine at a time: a ",
        "tool that needs another one answers needs_consent, and only the user may allow it. For many results of a ",
        "tool that takes `count` or `items`, make one call with them, not many calls. "
    );
    let steps = if tools.iter().any(|t| t.name == DRAFT_PIPELINE) { PIPELINE_ADVICE_AGENT } else { "" };
    with_groups(&format!("{head}{steps}Today is {today} (UTC).\n\n"), tools, MAX_AGENT_INSTRUCTIONS)
}

/// `head` and a line for each group of tools, in at most `limit` characters.
fn with_groups(head: &str, tools: &[ModelTool], limit: usize) -> String {
    if tools.is_empty() {
        return format!("{head}No tools are available now.");
    }
    // One line per group, in the order the groups first come.
    let mut lines: Vec<String> = Vec::new();
    for t in tools {
        match lines.last_mut().filter(|line| line.starts_with(&format!("Group {}: ", t.group))) {
            Some(last) => {
                last.push_str(", ");
                last.push_str(&t.name);
            }
            _ => lines.push(format!("Group {}: {}", t.group, t.name)),
        }
    }
    let more = "More tools are available; see the tool list.";
    let all = format!("{head}{}", lines.join("\n"));
    if all.chars().count() <= limit {
        return all;
    }
    // Not every group fits: the longest prefix that fits together with the closing line is kept, so the model is
    // always told that there is more.
    let mut keep = lines.len();
    while keep > 0 {
        let text = format!("{head}{}\n{more}", lines[..keep].join("\n"));
        if text.chars().count() <= limit {
            return text;
        }
        keep -= 1;
    }
    format!("{head}{more}")
}

/// Today, as YYYY-MM-DD in UTC.
pub fn today_utc() -> String {
    let secs =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default();
    civil((secs / 86_400) as i64)
}

/// The day `days` after 1970-01-01 as YYYY-MM-DD (Howard Hinnant's civil from days).
fn civil(days: i64) -> String {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

/// The tools of [`STATION_GROUP`]: every one reads what its caller may already read through the API, and none
/// changes anything on the station. `station_load` is offered only with the `stats` right, as the route is, and a
/// built-in the caller denies with `tools.deny:station/NAME` is left out.
fn builtin_tools(app: &App, caller: &Caller) -> Vec<ModelTool> {
    let mut out = vec![
        status_tool(),
        runs_tool(),
        run_status_tool(),
        read_file_tool(&app.read_limits),
        list_tools_tool(),
        draft_tool(),
    ];
    if caller.has(Permission::Stats) {
        out.push(load_tool());
    }
    out.retain(|t| !caller.denied(&format!("station/{}", t.name)));
    out
}

fn status_tool() -> ModelTool {
    ModelTool {
        name: "station_status".into(),
        title: "Station status".into(),
        description: "The station now, without starting or stopping anything: the engines with their id, title, kind, \
                      state and running preset, whether the station is busy, and the other programs that hold the \
                      GPU. Call it before planning work that needs the GPU."
            .into(),
        group: STATION_GROUP.into(),
        input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        names: Names::default(),
        kind: Kind::Builtin,
    }
}

fn load_tool() -> ModelTool {
    ModelTool {
        name: "station_load".into(),
        title: "Station load".into(),
        description: "The busiest processes of the station's machine, at most 10: pid, name, CPU percent, memory, the \
                      engine, run and the engine each talks to directly, plus `other_clients` the station cannot see. \
                      Call it to see who holds the machine now."
            .into(),
        group: STATION_GROUP.into(),
        input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        names: Names::default(),
        kind: Kind::Builtin,
    }
}

fn runs_tool() -> ModelTool {
    ModelTool {
        name: "my_runs".into(),
        title: "My runs".into(),
        description: "Your own runs, newest first: id, tool, state, time, why it waits and the files it made. An \
                      optional `limit` from 1 to 20, 10 by default. Call it to see what is queued or finished."
            .into(),
        group: STATION_GROUP.into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "limit": { "type": "integer", "minimum": 1, "maximum": MAX_RUNS }
            },
            "additionalProperties": false
        }),
        names: Names::default(),
        kind: Kind::Builtin,
    }
}

/// The `read_file` tool: its description names the portion ceiling, so it is built from the limits in `App`.
fn read_file_tool(limits: &ReadLimits) -> ModelTool {
    ModelTool {
        name: "read_file".into(),
        title: "Read file".into(),
        description: format!(
            "The text of a file you may read, by `artifact_id`, in portions of at most {} characters ({} by \
             default): read a transcript, subtitles or another text result a while at a time and continue from \
             `next_offset`.",
            limits.max_chars, limits.chars
        ),
        group: STATION_GROUP.into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "artifact_id": { "type": "string", "minLength": 1 },
                "offset": { "type": "integer", "minimum": 0, "default": 0 },
                "max_chars": { "type": "integer", "minimum": 1, "maximum": limits.max_chars }
            },
            "required": ["artifact_id"],
            "additionalProperties": false
        }),
        names: Names::default(),
        kind: Kind::Builtin,
    }
}

fn list_tools_tool() -> ModelTool {
    ModelTool {
        name: LIST_TOOLS.into(),
        title: "Tools for pipelines".into(),
        description: "The tools a pipeline may be made of, more than you can call yourself: id, what each does and \
                      gives. With `tool_ids`: the inputs of those tools. Call it before draft_pipeline: first the \
                      whole list, then the inputs of the ones you chose."
            .into(),
        group: PIPELINES_GROUP.into(),
        input_schema: json!({
            "type": "object",
            "properties": { "tool_ids": { "type": "array", "items": { "type": "string" } } },
            "additionalProperties": false
        }),
        names: Names::default(),
        kind: Kind::Builtin,
    }
}

fn draft_tool() -> ModelTool {
    ModelTool {
        name: DRAFT_PIPELINE.into(),
        title: "Draft a pipeline".into(),
        description: "Drafts a pipeline: tools that run one after another and pass results on. Use it for work of \
                      several steps when any of them uses the GPU, and when the user asks for a pipeline. In a \
                      step's input `{{step.file}}` is the file an earlier step made and must be the whole value; \
                      `{{step.field}}` is a field of its result; `{{input.name}}` is a value the user fills in \
                      before the start, declared in `input`. To do the same for every item of a list, use a step \
                      with `foreach` and `steps` in place of `tool_id` and `input`: {\"id\": \"scenes\", \"foreach\": \
                      \"{{idea.list}}\", \"steps\": [...]}; its steps call the item `{{item}}`, and a step below gets \
                      the results of all items as `{{scenes.step.field}}` and their files, for an input that is a \
                      list of files, as `{{scenes.step.file}}`. Nothing runs: the answer lists the problems to fix, \
                      then call it again with the whole draft; a right one is shown to the user, who starts it."
            .into(),
        group: PIPELINES_GROUP.into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "A short name in the user's language" },
                "input": {
                    "type": "array",
                    "description": "What the user fills in before the start",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "description": "Lowercase letters, digits, _" },
                            "type": { "type": "string", "enum": ["string", "integer", "number", "boolean", "file", "files"] },
                            "title": { "type": "string", "description": "In the user's language" },
                            "required": { "type": "boolean" }
                        },
                        "required": ["name", "type", "title"]
                    }
                },
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "description": "Lowercase letters, digits, - and _" },
                            "tool_id": { "type": "string", "description": "An id from list_tools" },
                            "input": { "type": "object" },
                            "after": {
                                "type": "array", "items": { "type": "string" },
                                "description": "Steps to wait for without taking their results"
                            },
                            "foreach": {
                                "type": ["string", "array"],
                                "description": "A reference to a list, or to a text: its lines are the items then"
                            },
                            "steps": {
                                "type": "array", "items": { "type": "object" },
                                "description": "Only with foreach: the steps of one item, each like a step here"
                            }
                        },
                        "required": ["id"]
                    }
                }
            },
            "required": ["name", "steps"],
            "additionalProperties": false
        }),
        names: Names::default(),
        kind: Kind::Builtin,
    }
}

/// The tools a model may put into a pipeline: those the caller may run and that are available now. One the owner
/// hides from models or the client left out is not among them; one without an `llm` section is, because a pipeline is
/// started by the user and not by the model.
async fn pipeline_tools(app: &App, caller: &Caller, groups: &Groups) -> Result<Vec<Manifest>, String> {
    let failed = |_| "The tools cannot be read now".to_string();
    let chosen = app.db.call(|c| db::all_tool_llm(c)).await.map_err(failed)?;
    let mut active = tools::active(app).await.map_err(failed)?;
    active.retain(|m| {
        let offered = m.llm.as_ref().is_none_or(|llm| {
            chosen.get(&m.id).copied().unwrap_or(llm.visible_by_default)
                && groups.wants(&llm.group)
                && !groups.without.contains(&llm.name)
        });
        offered && caller.can_run(&m.id)
    });
    active.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(active)
}

async fn list_tools(app: &App, caller: &Caller, groups: &Groups, args: &Value) -> Result<String, String> {
    let Args::Tools(ids) = check_args(LIST_TOOLS, args)? else { return Err("Invalid arguments".to_string()) };
    let mut tools = vec![];
    for tool in pipeline_tools(app, caller, groups).await? {
        if (ids.is_empty() || ids.contains(&tool.id)) && tools::unavailable_reason(app, &tool).await.is_none() {
            tools.push(tool);
        }
    }
    if let Some(unknown) = ids.iter().find(|id| tools.iter().all(|t| t.id != **id)) {
        return Err(format!("The tool {unknown} is not available"));
    }
    let listed = tools.iter().map(if ids.is_empty() { draft::brief } else { draft::full }).collect::<Vec<_>>();
    Ok(json!({ "tools": listed }).to_string())
}

/// The answer about a right draft where no client shows it to the user.
pub fn draft_text_for_mcp() -> String {
    json!({ "valid": true, "note": DRAFT_NOTE_MCP }).to_string()
}

/// A pipeline by the model: checked, and given to the client only when nothing is wrong with it. Nothing is stored
/// or started. A wrong one is an answer and not a failure: correcting it is how the model works.
async fn draft_pipeline(app: &App, caller: &Caller, groups: &Groups, args: Value) -> Result<Answer, String> {
    let made: PipelineDraft = serde_json::from_value(args).map_err(|e| format!("Invalid arguments: {e}"))?;
    let check = draft::check(app, pipeline_tools(app, caller, groups).await?, &made, &[]).await;
    if check.valid {
        let text = json!({ "valid": true, "note": DRAFT_NOTE }).to_string();
        return Ok(Answer { text, draft: Some(made), ..Answer::default() });
    }
    let problems = check.problems.into_iter().map(|p| p.message).collect::<Vec<_>>();
    Ok(Answer { text: json!({ "valid": false, "problems": problems }).to_string(), ..Answer::default() })
}

fn run_status_tool() -> ModelTool {
    ModelTool {
        name: RUN_STATUS.into(),
        title: "Run status".into(),
        description: "One run you may see: state, tool, times, why it waits, the error when it failed, its result \
                      and the files it made. With a batch_id as run_id: the progress of the batch, its \
                      latest files and errors. Call it to follow a run a tool started for you."
            .into(),
        group: STATION_GROUP.into(),
        input_schema: json!({
            "type": "object",
            "properties": { "run_id": { "type": "string", "minLength": 1 } },
            "required": ["run_id"],
            "additionalProperties": false
        }),
        names: Names::default(),
        kind: Kind::Builtin,
    }
}

/// What the arguments of a built-in call turned out to be.
#[derive(Debug, PartialEq, Eq)]
enum Args {
    None,
    Limit(i64),
    Run(String),
    Tools(Vec<String>),
    Read { artifact_id: String, offset: usize, max_chars: Option<usize> },
}

/// The keys one built-in tool takes; a call with any other is refused before it reads anything.
fn known_keys(name: &str) -> &'static [&'static str] {
    match name {
        "station_status" | "station_load" => &[],
        "my_runs" => &["limit"],
        RUN_STATUS => &["run_id"],
        "read_file" => &["artifact_id", "offset", "max_chars"],
        LIST_TOOLS => &["tool_ids"],
        _ => &[],
    }
}

/// A required text argument.
fn text_arg(map: &Map<String, Value>, key: &str) -> Result<String, String> {
    match map.get(key).map(|v| v.as_str().map(str::trim)) {
        Some(Some("")) => Err(format!("Invalid arguments: {key} must not be empty")),
        Some(Some(text)) => Ok(text.to_owned()),
        _ => Err(format!("Invalid arguments: {key} is required")),
    }
}

/// An optional whole number that is not below `least`.
fn whole_arg(map: &Map<String, Value>, key: &str, least: usize) -> Result<Option<usize>, String> {
    let Some(value) = map.get(key) else { return Ok(None) };
    match value.as_u64().map(|n| n as usize).filter(|n| *n >= least) {
        None => Err(format!("Invalid arguments: {key} must be an integer of at least {least}")),
        some => Ok(some),
    }
}

/// The arguments of one built-in call, checked without touching the station: `null` counts as `{}`.
fn check_args(name: &str, args: &Value) -> Result<Args, String> {
    let none = json!({});
    let args = if args.is_null() { &none } else { args };
    let Value::Object(map) = args else {
        return Err("Invalid arguments: expected a JSON object".to_string());
    };
    if let Some(extra) = map.keys().find(|key| !known_keys(name).contains(&key.as_str())) {
        return Err(format!("Invalid arguments: unknown key {extra}"));
    }
    match name {
        "station_status" | "station_load" => Ok(Args::None),
        "my_runs" => {
            let limit = match map.get("limit") {
                None => DEFAULT_RUNS,
                Some(Value::Number(n)) if n.is_i64() => n.as_i64().unwrap_or_default(),
                Some(_) => return Err("Invalid arguments: limit must be an integer".to_string()),
            };
            if !(1..=MAX_RUNS).contains(&limit) {
                return Err(format!("Invalid arguments: limit must be between 1 and {MAX_RUNS}"));
            }
            Ok(Args::Limit(limit))
        }
        LIST_TOOLS => {
            let ids = match map.get("tool_ids") {
                None | Some(Value::Null) => Some(vec![]),
                Some(given) => serde_json::from_value(given.clone()).ok(),
            };
            Ok(Args::Tools(ids.ok_or("Invalid arguments: tool_ids must be a list of ids")?))
        }
        RUN_STATUS => Ok(Args::Run(text_arg(map, "run_id")?)),
        "read_file" => {
            let artifact_id = text_arg(map, "artifact_id")?;
            let offset = whole_arg(map, "offset", 0)?.unwrap_or(0);
            let max_chars = whole_arg(map, "max_chars", 1)?;
            Ok(Args::Read { artifact_id, offset, max_chars })
        }
        _ => Err(format!("The station has no tool {name}")),
    }
}

/// A short English reason when the station did not answer; the driver's own words stay in the log.
fn station_why(failure: station::Failure) -> String {
    match failure {
        station::Failure::Unavailable => "The station is not set up on this server".to_string(),
        station::Failure::Refused(_) => "The station refused".to_string(),
        station::Failure::Unknown(_) => "The station knows nothing of it".to_string(),
        station::Failure::Failed(_) => "The station did not answer".to_string(),
    }
}

/// One built-in call: the answer is compact JSON text, of what this caller may already read.
async fn builtin(app: &Arc<App>, caller: &Caller, name: &str, args: &Value) -> Result<String, String> {
    let given = check_args(name, args)?;
    match name {
        "station_status" => {
            let station = station::localized(&station::status(app).await.map_err(station_why)?, &[]);
            let engines = station
                .engines
                .iter()
                .map(|e| {
                    json!({
                        "id": e.engine_id,
                        "title": e.title,
                        "kind": e.kind,
                        "state": serde_json::to_value(e.state).unwrap_or_default(),
                        "preset": e.preset,
                    })
                })
                .collect::<Vec<_>>();
            Ok(json!({
                "engines": engines,
                "busy": station.busy,
                "gpu_others": station.gpu_others,
                "updated_at": station.updated_at,
            })
            .to_string())
        }
        "station_load" => {
            if !caller.has(Permission::Stats) {
                return Err("This call needs the stats right".to_string());
            }
            let report = station::load(app).await.map_err(station_why)?.unwrap_or_default();
            let processes = report
                .processes
                .into_iter()
                .take(MAX_LOAD)
                .map(|p| {
                    json!({
                        "pid": p.pid,
                        "name": p.name,
                        "cpu_percent": p.cpu_percent,
                        "memory_bytes": p.memory_bytes,
                        "engine": p.engine_id,
                        "run_id": p.run_id,
                        "client_of": p.client_of,
                    })
                })
                .collect::<Vec<_>>();
            let other_clients = report
                .other_clients
                .into_iter()
                .map(|o| json!({ "address": o.address, "engine": o.engine_id, "connections": o.connections }))
                .collect::<Vec<_>>();
            Ok(json!({ "processes": processes, "other_clients": other_clients }).to_string())
        }
        "my_runs" => {
            let Args::Limit(limit) = given else { return Err("Invalid arguments".to_string()) };
            let viewer = caller.viewer();
            let filters = db::RunFilters::default();
            let read = move |c: &mut rusqlite::Connection| {
                db::list_runs(c, &viewer, None, u32::try_from(limit).unwrap_or(MAX_RUNS as u32), &filters)
            };
            let (runs, _) = app.db.call(read).await.map_err(|_| "The runs cannot be read now".to_string())?;
            let runs = runs.iter().map(short_run).collect::<Vec<_>>();
            Ok(json!({ "runs": runs }).to_string())
        }
        RUN_STATUS => {
            let Args::Run(run_id) = given else { return Err("Invalid arguments".to_string()) };
            let viewer = caller.viewer();
            let id = run_id.clone();
            let found = app
                .db
                .call(move |c| db::run_for(c, &viewer, &id))
                .await
                .map_err(|_| "The runs cannot be read now".to_string())?;
            let Some(run) = found else {
                return match batch_status(app, caller, &run_id).await? {
                    Some(batch) => Ok(batch.to_string()),
                    None => Err(format!("No run {run_id}")),
                };
            };
            let mut out = json!({
                "run_id": run.run_id,
                "tool_id": run.tool_id,
                "status": serde_json::to_value(run.status).unwrap_or_default(),
                "created_at": run.created_at,
                "started_at": run.started_at,
                "finished_at": run.finished_at,
                "wait_reason": run.wait_reason,
                "error": run.error.map(|e| e.message),
                "artifacts": run.artifacts.iter().map(|a| json!({ "artifact_id": a.artifact_id, "name": a.name })).collect::<Vec<_>>(),
            });
            if !run.status.is_final()
                && let Some(estimate) = crate::forecast::current(app).await.of(&run.run_id)
            {
                out["estimate"] = json!(estimate);
            }
            if let Some(result) = &run.result {
                // As the call itself would have answered, had it waited for the end.
                let manifest = tools::find(app, &run.tool_id, Some(&run.tool_version)).await.ok().flatten();
                out["result"] = match manifest.filter(|m| m.llm.is_some()) {
                    Some(manifest) => shaped(&manifest, result.clone()),
                    None => json!(shorten(&result.to_string(), RESULT_CHARS)),
                };
            }
            Ok(out.to_string())
        }
        "read_file" => {
            let Args::Read { artifact_id, offset, max_chars } = given else {
                return Err("Invalid arguments".to_string());
            };
            let artifact = readable(app, caller, &artifact_id).await?.ok_or(NO_FILE)?;
            is_text(&artifact.media_type)?;
            if artifact.size > app.read_limits.max_bytes {
                return Err(too_big(artifact.size, app.read_limits.max_bytes));
            }
            let file = tokio::fs::File::open(app.dirs.artifacts.join(&artifact.artifact_id))
                .await
                .map_err(|_| "The file is no longer stored on the server")?;
            let mut bytes = Vec::new();
            file.take(app.read_limits.max_bytes.saturating_add(1))
                .read_to_end(&mut bytes)
                .await
                .map_err(|e| format!("The file cannot be read: {e}"))?;
            if bytes.len() as u64 > app.read_limits.max_bytes {
                return Err(too_big(bytes.len() as u64, app.read_limits.max_bytes));
            }
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| "not a text file: the content is not UTF-8 text")?
                .trim_start_matches('\u{feff}')
                .to_string();
            if text.contains('\0') {
                return Err("not a text file: the content is not UTF-8 text".to_string());
            }
            // A portion longer than the ceiling is lowered to it, the default portion included.
            let max = max_chars.unwrap_or(app.read_limits.chars).min(app.read_limits.max_chars);
            let (total, slice, next) = portion(&text, offset, max);
            Ok(json!({
                "name": artifact.name,
                "type": artifact.media_type,
                "total_chars": total,
                "offset": offset,
                "text": slice,
                "next_offset": next,
            })
            .to_string())
        }
        _ => Err(format!("The station has no tool {name}")),
    }
}

/// One portion of `text` from `offset`, counted in Unicode characters: the total number of characters, the portion
/// itself, and the offset to continue from, which is `None` once the end is reached. An offset past the end gives an
/// empty portion and no next offset.
fn portion(text: &str, offset: usize, max: usize) -> (usize, String, Option<usize>) {
    let total = text.chars().count();
    let end = offset.saturating_add(max).min(total);
    let slice: String = text.chars().skip(offset).take(end.saturating_sub(offset)).collect();
    let next = (end < total).then_some(end);
    (total, slice, next)
}

/// Whether the media type is text a model can read: `text/*`, the named application types, or any type ending in
/// `+json` or `+xml`. Parameters after `;` are ignored and the match is case-insensitive; the error names the type,
/// with a hint for the two document types a model often meets first.
fn is_text(media_type: &str) -> Result<(), String> {
    let kind = media_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let ok = kind.starts_with("text/")
        || matches!(
            kind.as_str(),
            "application/json" | "application/x-subrip" | "application/xml" | "application/yaml" | "application/x-yaml"
        )
        || kind.ends_with("+json")
        || kind.ends_with("+xml");
    if ok {
        return Ok(());
    }
    let document = matches!(
        kind.as_str(),
        "application/pdf" | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    );
    let hint = if document { "; turn it into text with a tool first" } else { "" };
    Err(format!("not a text file: {media_type}{hint}"))
}

/// The error of a file over the byte limit, naming its size and the limit.
fn too_big(size: impl std::fmt::Display, limit: u64) -> String {
    format!("The file is too big: {size} bytes, the limit is {limit} bytes")
}

/// A batch as `run_status` tells of it, `None` when the caller sees no such batch. The files and the errors are the
/// latest few: a batch may have a thousand of them, and the counters say the rest.
async fn batch_status(app: &Arc<App>, caller: &Caller, id: &str) -> Result<Option<Value>, String> {
    let (viewer, id) = (caller.viewer(), id.to_owned());
    let read = move |c: &mut rusqlite::Connection| match viewer.sees(c, &id)? {
        true => Ok(db::get_batch(c, &id)?.map(|batch| (batch, db::batch_wait_reason(c, &id)))),
        false => Ok(None),
    };
    let found = app.db.call(read).await.map_err(|_| "The runs cannot be read now".to_string())?;
    Ok(found.map(|(batch, reason)| batch_view(&batch, reason.ok().flatten().as_deref())))
}

fn batch_view(batch: &verso_api::Batch, wait_reason: Option<&str>) -> Value {
    let runs = batch.items.iter().flatten().rev().filter_map(|item| item.run.as_ref()).collect::<Vec<_>>();
    let mut files = runs.iter().flat_map(|run| &run.artifacts);
    let listed = files
        .by_ref()
        .take(BATCH_FILES)
        .map(|a| json!({ "artifact_id": a.artifact_id, "name": a.name }))
        .collect::<Vec<_>>();
    let mut errors = runs.iter().filter_map(|run| run.error.as_ref()).map(|e| e.message.as_str()).collect::<Vec<_>>();
    errors.dedup();
    errors.truncate(BATCH_ERRORS);
    // Which tool, when it is one: runs of several tools share a batch only when a client put them there.
    let mut tool = runs.first().map(|run| run.tool_id.as_str());
    if runs.iter().any(|run| Some(run.tool_id.as_str()) != tool) {
        tool = None;
    }
    json!({
        "batch_id": batch.batch_id,
        "tool_id": tool,
        "status": serde_json::to_value(batch.status).unwrap_or_default(),
        "progress": serde_json::to_value(batch.progress).unwrap_or_default(),
        "wait_reason": wait_reason,
        "errors": errors,
        "artifacts": listed,
        "more_artifacts": files.count(),
    })
}

/// A run as a model needs it: which tool, what state, when, and what it left behind — never its input.
fn short_run(run: &verso_api::Run) -> Value {
    json!({
        "run_id": run.run_id,
        "tool_id": run.tool_id,
        "status": serde_json::to_value(run.status).unwrap_or_default(),
        "created_at": run.created_at,
        "wait_reason": run.wait_reason,
        "artifacts": run.artifacts.iter().map(|a| a.name.clone()).collect::<Vec<_>>(),
    })
}

/// `text` in at most `chars` characters, with an ellipsis when a part of it was left out.
pub(crate) fn shorten(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_string();
    }
    let cut: String = text.chars().take(chars).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, group: &str) -> ModelTool {
        ModelTool {
            name: name.into(),
            title: name.into(),
            description: String::new(),
            group: group.into(),
            input_schema: json!({ "type": "object" }),
            names: Names::default(),
            kind: Kind::Builtin,
        }
    }

    #[test]
    fn groups_none_and_empty_are_every_group() {
        assert!(Groups::all().wants("web"));
        assert!(Groups::parse(None).wants("station"));
        let given = Groups::parse(Some(""));
        assert!(given.wants("web") && given.wants("station"));
    }

    #[test]
    fn groups_parse_trims_pieces() {
        let given = Groups::parse(Some(" web , station ,"));
        assert!(given.wants("web"));
        assert!(given.wants("station"));
        assert!(!given.wants("images"));
    }

    #[test]
    fn defaults_leave_the_web_out() {
        let groups = Groups::from_header("");
        assert!(groups.wants(STATION_GROUP) && groups.wants("images"), "every group but the web");
        assert!(!groups.wants("web"), "a search spends the owner's terms");
        // the two other kinds are untouched by it
        assert!(Groups::all().wants("web"));
        assert!(!Groups::parse(Some("web")).wants(STATION_GROUP));
    }

    #[test]
    fn from_header_reads_default_or_a_list() {
        for value in ["default", " ", ""] {
            let groups = Groups::from_header(value);
            assert!(groups.wants(STATION_GROUP) && !groups.wants("web"), "{value:?}");
        }
        let given = Groups::from_header("web");
        assert!(given.wants("web") && !given.wants(STATION_GROUP), "a list is its own kind");
    }

    #[test]
    fn a_piece_with_a_dash_leaves_out_one_tool() {
        let given = Groups::parse(Some("web,-web_read"));
        assert!(given.takes(&tool("search", "web")), "the group is on and the tool is not taken out");
        assert!(!given.takes(&tool("web_read", "web")), "left out by its model name");
        assert!(!given.takes(&tool("station_status", "station")), "a named list is its own groups only");
        // an unknown name is ignored
        assert!(Groups::parse(Some("-nope")).takes(&tool("search", "web")));
    }

    #[test]
    fn only_exclusions_leave_every_group_on() {
        let given = Groups::parse(Some("-web_read, -station_load"));
        assert!(given.wants("web") && given.wants("station"));
        assert!(!given.takes(&tool("web_read", "web")));
        assert!(!given.takes(&tool("station_load", "station")));
        assert!(given.takes(&tool("search", "web")));
    }

    #[test]
    fn default_stands_beside_other_pieces() {
        // the same in parse and in the header
        for value in ["default,web", "web,default"] {
            let given = Groups::parse(Some(value));
            assert!(given.wants("web") && given.wants(STATION_GROUP), "{value}");
        }
        // `default` alone leaves the web out, and an exclusion beside it changes nothing
        for value in ["default", "default,-web_read"] {
            let given = Groups::parse(Some(value));
            assert!(!given.wants("web") && given.wants(STATION_GROUP), "{value}");
        }
        // only exclusions in the header are the default groups, exclusions and all
        let header = Groups::from_header("-station_load");
        assert!(header.wants(STATION_GROUP) && !header.wants("web"));
        assert!(!header.takes(&tool("station_load", STATION_GROUP)));
        assert!(header.takes(&tool("station_status", STATION_GROUP)));
        // the header's plain list stays its own kind
        let header = Groups::from_header("web");
        assert!(header.wants("web") && !header.wants(STATION_GROUP));
        assert!(header.takes(&tool("search", "web")));
    }

    fn drawing(light: bool, input: Value) -> Manifest {
        Manifest::parse(
            &json!({
                "schema_version": 1, "id": "test/draw", "version": "1.0.0", "title": "Draw", "summary": "Draws.",
                "input": input, "output": { "description": "A picture", "media_types": ["image/png"] },
                "timeout_seconds": 60, "light": light,
                "executor": { "type": "process", "command": "true", "args": [] }
            })
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn one_call_asks_for_many_runs() {
        let prompt = json!([{ "name": "prompt", "type": "string", "title": "Prompt", "required": true }]);
        let heavy = drawing(false, prompt.clone());
        let runs = |input: Value| inputs_of(&heavy, input);
        assert_eq!(runs(json!({ "prompt": "a" })).unwrap(), vec![json!({ "prompt": "a" })]);
        assert_eq!(runs(json!({ "prompt": "a", "count": 3 })).unwrap(), vec![json!({ "prompt": "a" }); 3]);
        assert_eq!(
            runs(json!({ "prompt": "a", "size": 1, "items": [{ "prompt": "b" }, {}], "count": 2 })).unwrap(),
            vec![
                json!({ "prompt": "b", "size": 1 }),
                json!({ "prompt": "b", "size": 1 }),
                json!({ "prompt": "a", "size": 1 }),
                json!({ "prompt": "a", "size": 1 }),
            ],
            "an item is laid over the inputs beside it, and count repeats every item"
        );
        assert_eq!(runs(json!({ "prompt": "a", "count": null, "items": null })).unwrap().len(), 1);
        assert_eq!(runs(json!({ "prompt": "a", "size": null })).unwrap(), vec![json!({ "prompt": "a" })]);
        assert_eq!(runs(Value::Null).unwrap(), vec![json!({})]);
        for wrong in [json!(0), json!(-1), json!("3"), json!(1.5)] {
            assert!(runs(json!({ "prompt": "a", "count": wrong })).unwrap_err().contains("count must be"));
        }
        for wrong in [json!([]), json!({}), json!(["b"])] {
            assert!(runs(json!({ "prompt": "a", "items": wrong })).unwrap_err().contains("items must be"));
        }
        assert!(runs(json!({ "count": u64::MAX, "items": [{}, {}] })).unwrap_err().contains("at most 1000 runs"));
        // A light tool answers with its result, so it is called once for each; a tool keeps an input of its own.
        let light = json!({ "prompt": "a", "count": 3 });
        let one = drawing(true, prompt);
        assert_eq!(inputs_of(&one, light.clone()).unwrap(), vec![light]);
        assert_eq!(inputs_of(&one, json!({ "prompt": "a", "size": null })).unwrap(), vec![json!({ "prompt": "a" })]);
        let own = drawing(false, json!([{ "name": "count", "type": "integer", "title": "Count" }]));
        assert_eq!(inputs_of(&own, json!({ "count": 3 })).unwrap(), vec![json!({ "count": 3 })]);
        let mut schema = own.input_schema();
        offer_many(&mut schema);
        assert_eq!(schema["properties"]["count"], own.input_schema()["properties"]["count"]);
        assert_eq!(schema["properties"]["items"]["type"], json!("array"));
    }

    #[test]
    fn a_batch_that_waits_for_the_consent_is_told_as_one() {
        let work = Work::Batch { id: "bat_1".into(), runs: 100 };
        let value: Value = serde_json::from_str(&consent_text(&work, Some(900), true, CONSENT_NOTE)).unwrap();
        assert_eq!((&value["batch_id"], &value["runs"]), (&json!("bat_1"), &json!(100)));
        assert_eq!((&value["status"], &value["estimate_seconds"]), (&json!("needs_consent"), &json!(900)));
        assert!(value.get("run_id").is_none());
    }

    #[test]
    fn instructions_without_tools() {
        let text = instructions(&[], "2024-10-04");
        assert!(text.starts_with("You are the chat model of a Verso station"), "{text}");
        assert!(text.ends_with("Today is 2024-10-04 (UTC).\n\nNo tools are available now."), "{text}");
    }

    #[test]
    fn instructions_lists_groups_in_order() {
        let tools = [tool("search", "web"), tool("images", "web"), tool("restart", "station")];
        let text = instructions(&tools, "2024-10-04");
        let lines: Vec<&str> = text.lines().filter(|l| l.starts_with("Group ")).collect();
        assert_eq!(lines, vec!["Group web: search, images", "Group station: restart"]);
    }

    #[test]
    fn instructions_advise_a_pipeline_only_when_the_model_can_draft_one() {
        let without = instructions(&[tool("draw", "images")], "2024-10-04");
        assert!(!without.contains(DRAFT_PIPELINE), "{without}");
        let with = instructions(&[tool("draw", "images"), draft_tool()], "2024-10-04");
        assert!(with.contains(PIPELINE_ADVICE), "{with}");
    }

    #[test]
    fn instructions_stay_under_the_cap() {
        let tools: Vec<ModelTool> =
            (0..400).map(|i| tool(&format!("tool_{i:04}_{}", "x".repeat(20)), &format!("g{i}"))).collect();
        let text = instructions(&tools, "2024-10-04");
        assert!(text.chars().count() <= MAX_INSTRUCTIONS, "{} characters", text.chars().count());
        assert!(text.ends_with("More tools are available; see the tool list."), "{text}");
    }

    #[test]
    fn an_agent_is_not_told_that_it_is_the_chat_of_the_station() {
        let tools = [tool("draw", "images"), draft_tool()];
        let text = agent_instructions(&tools, "2024-10-04");
        assert!(text.starts_with("Tools of a Verso station"), "{text}");
        assert!(text.contains("Group images: draw") && text.contains(PIPELINE_ADVICE_AGENT), "{text}");
        assert!(!text.contains("button") && !text.contains("You are"), "{text}");
        let many: Vec<ModelTool> = (0..400).map(|i| tool(&format!("tool_{i:04}"), &format!("g{i}"))).collect();
        let text = agent_instructions(&many, "2024-10-04");
        assert!(text.chars().count() <= MAX_AGENT_INSTRUCTIONS, "{} characters", text.chars().count());
        let consent = Consent {
            work: Work::Run("run_1".into()),
            tool: "draw".into(),
            estimate_seconds: Some(42),
            chat_unavailable: true,
        };
        let told: Value = serde_json::from_str(&consent_text_for_mcp(&consent)).unwrap();
        assert_eq!((&told["status"], &told["note"]), (&json!("needs_consent"), &json!(CONSENT_NOTE_MCP)));
    }

    #[test]
    fn a_client_that_follows_runs_keeps_run_status_in_any_groups() {
        let package = |name: &str, group: &str| ModelTool {
            kind: Kind::Package { id: format!("test/{name}") },
            ..tool(name, group)
        };
        let names = |given: &str| {
            let mut tools =
                vec![package("draw", "images"), tool(RUN_STATUS, STATION_GROUP), tool("my_runs", STATION_GROUP)];
            Groups::parse(Some(given)).with_run_status().choose(&mut tools);
            tools.into_iter().map(|t| t.name).collect::<Vec<_>>()
        };
        assert_eq!(names("images"), ["draw", RUN_STATUS]);
        assert_eq!(names("images,-run_status"), ["draw"]);
        assert!(names("web").is_empty(), "nothing to follow");
        let mut tools = vec![package("draw", "images"), tool(RUN_STATUS, STATION_GROUP)];
        Groups::parse(Some("images")).choose(&mut tools);
        assert_eq!(tools.len(), 1, "the chat loop offers only the groups it was given");
    }

    #[test]
    fn a_call_holds_no_longer_than_its_client_can_wait() {
        assert_eq!(heavy_wait(None), HEAVY_WAIT);
        assert_eq!(heavy_wait(Some(Duration::from_secs(45))), Duration::from_secs(45));
        assert_eq!(heavy_wait(Some(Duration::from_secs(9999))), HEAVY_WAIT);
        for (status, more) in [("queued", true), ("active", true), ("succeeded", false), ("finished", false)] {
            assert_eq!(going(&json!({ "status": status })), more, "{status}");
        }
    }

    #[test]
    fn catalogue_groups_carry_their_defaults() {
        let tools = [tool("search", "web"), tool("restart", STATION_GROUP)];
        let view = catalogue_view(&tools, "2024-10-04", &[]);
        assert_eq!(view.groups.len(), 2, "one group per name, in the order the tools come");
        assert_eq!((view.groups[0].id.as_str(), view.groups[0].default), ("web", false));
        assert_eq!((view.groups[1].id.as_str(), view.groups[1].default), (STATION_GROUP, true));
        assert_eq!(view.groups[0].tools[0].name, "search");
        assert_eq!(view.groups[1].tools[0].title, "restart");
        // the instructions are the ones the chat loop is given
        assert_eq!(view.instructions, instructions(&tools, "2024-10-04"));
        assert!(!group_default("web"));
        assert!(group_default(STATION_GROUP));
    }

    #[test]
    fn catalogue_speaks_the_language_of_the_client() {
        let ru = |text: &str| Titles::from([("ru".to_string(), text.to_string())]);
        let mut search = tool("search", "web");
        search.kind = Kind::Package { id: "a/search".into() };
        search.names = Names { titles: ru("S"), group: None, confirm: Some(("Sure?".into(), ru("C"))) };
        let mut own = tool("own", "zoo");
        own.names.group = Some(("Zoo".into(), ru("Z")));
        let (tools, prefers) = ([search, own, tool("other", "zoo2")], ["ru".to_string()]);
        let view = catalogue_view(&tools, "2024-10-04", &prefers).groups;
        assert_eq!(view[0].title, i18n::group_title("web", &prefers).unwrap(), "the server names a known group");
        assert_eq!((view[0].tools[0].title.as_str(), view[0].confirm.as_deref()), ("S", Some("C")));
        assert_eq!((view[1].title.as_str(), view[1].confirm.as_deref()), ("Z", None), "a package names its own");
        assert_eq!(view[2].title, "zoo2", "the id when nobody names the group");
        let english = catalogue_view(&tools, "2024-10-04", &[]).groups;
        assert_eq!((english[0].title.as_str(), english[0].confirm.as_deref()), ("Web search", Some("Sure?")));
        assert_eq!(english[1].title, "Zoo");
    }

    #[test]
    fn civil_days() {
        assert_eq!(civil(0), "1970-01-01");
        assert_eq!(civil(20_000), "2024-10-04");
        assert_eq!(civil(-1), "1969-12-31");
    }

    #[test]
    fn check_args_defaults_the_limit() {
        assert_eq!(check_args("station_status", &json!({})).unwrap(), Args::None);
        // no arguments at all is the same as an empty object
        assert_eq!(check_args("station_status", &Value::Null).unwrap(), Args::None);
        assert_eq!(check_args("station_load", &Value::Null).unwrap(), Args::None);
        assert_eq!(check_args("my_runs", &json!({})).unwrap(), Args::Limit(DEFAULT_RUNS));
        assert_eq!(check_args("my_runs", &json!({ "limit": 5 })).unwrap(), Args::Limit(5));
        assert_eq!(check_args("run_status", &json!({ "run_id": "run_1" })).unwrap(), Args::Run("run_1".into()));
    }

    #[test]
    fn check_args_refuses_wrong_arguments() {
        for bad in [json!({ "limit": 0 }), json!({ "limit": 21 }), json!({ "limit": "5" }), json!({ "limit": null })] {
            assert!(check_args("my_runs", &bad).is_err(), "{bad}");
        }
        assert!(check_args("run_status", &json!({})).is_err(), "run_id is required");
        assert!(check_args("run_status", &Value::Null).is_err());
        assert!(check_args("run_status", &json!({ "run_id": "  " })).is_err(), "an empty id is no run");
        assert_eq!(
            check_args("my_runs", &json!({ "cursor": "c1" })).unwrap_err(),
            "Invalid arguments: unknown key cursor"
        );
        // every tool takes only its own keys, not the keys of another
        assert!(check_args("my_runs", &json!({ "run_id": "run_1" })).is_err(), "run_id is no key of my_runs");
        assert!(check_args("station_status", &json!({ "limit": 5 })).is_err(), "station_status takes nothing");
        for bad in [json!([]), json!("x"), json!(7)] {
            assert!(check_args("my_runs", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn builtin_tools_are_short_and_strict() {
        let tools =
            [status_tool(), load_tool(), runs_tool(), run_status_tool(), read_file_tool(&ReadLimits::default())];
        for t in &tools {
            assert!(t.description.chars().count() <= 300, "{} is too long", t.name);
            assert_eq!(t.group, STATION_GROUP);
            assert!(matches!(t.kind, Kind::Builtin));
            assert_eq!(t.input_schema["type"], json!("object"), "{}", t.name);
            assert_eq!(t.input_schema["additionalProperties"], json!(false), "{}", t.name);
            assert!(t.input_schema["properties"].is_object(), "{}", t.name);
        }
        assert_eq!(runs_tool().input_schema["properties"]["limit"]["maximum"], json!(MAX_RUNS));
        assert_eq!(run_status_tool().input_schema["required"], json!(["run_id"]));
        assert_eq!(read_file_tool(&ReadLimits::default()).input_schema["required"], json!(["artifact_id"]));
        assert_eq!(
            read_file_tool(&ReadLimits::default()).input_schema["properties"]["max_chars"]["maximum"],
            json!(20_000)
        );
        // every name is reserved against packages, so the two lists cannot drift apart
        for t in &tools {
            assert!(BUILTIN_NAMES.contains(&t.name.as_str()), "{}", t.name);
        }
    }

    /// A `Caller` needs a device and its grants, so the reserved names are checked against the tools themselves:
    /// every built-in name is reserved, and no other name is.
    #[test]
    fn every_builtin_title_is_in_the_list_for_translation() {
        let limits = ReadLimits::default();
        let titles = [
            status_tool(),
            load_tool(),
            runs_tool(),
            read_file_tool(&limits),
            list_tools_tool(),
            draft_tool(),
            run_status_tool(),
        ]
        .map(|t| t.title);
        assert_eq!(titles.as_slice(), BUILTIN_TITLES);
    }

    #[test]
    fn every_builtin_name_is_reserved_for_every_caller() {
        let read_file = read_file_tool(&ReadLimits::default());
        let mut names: Vec<String> =
            [status_tool(), load_tool(), runs_tool(), run_status_tool(), read_file, list_tools_tool(), draft_tool()]
                .map(|t| t.name)
                .to_vec();
        // The one name that is not the server's own: the bridge of the CLI adds that tool.
        names.push(SAVE_FILE.into());
        let mut reserved: Vec<String> = BUILTIN_NAMES.iter().map(|n| (*n).to_string()).collect();
        names.sort();
        reserved.sort();
        assert_eq!(names, reserved, "a package could take the name of a built-in");
    }

    #[test]
    fn check_args_read_file_defaults_and_validates() {
        let given = check_args("read_file", &json!({ "artifact_id": "art_1" })).unwrap();
        assert_eq!(given, Args::Read { artifact_id: "art_1".into(), offset: 0, max_chars: None });
        let given =
            check_args("read_file", &json!({ "artifact_id": " art_1 ", "offset": 5, "max_chars": 10 })).unwrap();
        assert_eq!(given, Args::Read { artifact_id: "art_1".into(), offset: 5, max_chars: Some(10) });
        assert_eq!(check_args("read_file", &Value::Null).unwrap_err(), "Invalid arguments: artifact_id is required");
        assert!(check_args("read_file", &json!({ "artifact_id": "  " })).is_err(), "a blank id is no file");
        assert!(check_args("read_file", &json!({ "artifact_id": 7 })).is_err(), "a number is no id");
        assert!(check_args("read_file", &json!({ "artifact_id": "art_1", "offset": -1 })).is_err());
        assert!(check_args("read_file", &json!({ "artifact_id": "art_1", "offset": "5" })).is_err());
        assert!(check_args("read_file", &json!({ "artifact_id": "art_1", "max_chars": 0 })).is_err());
        assert!(check_args("read_file", &json!({ "artifact_id": "art_1", "max_chars": null })).is_err());
        assert_eq!(
            check_args("read_file", &json!({ "artifact_id": "art_1", "limit": 5 })).unwrap_err(),
            "Invalid arguments: unknown key limit"
        );
        assert!(check_args("read_file", &json!([])).is_err());
    }

    #[test]
    fn portion_counts_characters_and_reports_the_next_offset() {
        let text = "\u{438}\u{437}\u{44A}\u{435}\u{43B}\u{43E}"; // six two-byte letters
        let (total, slice, next) = portion(text, 0, 2);
        assert_eq!((total, slice.as_str(), next), (6, "\u{438}\u{437}", Some(2)));
        let (total, slice, next) = portion(text, 2, 10);
        assert_eq!((total, slice.as_str(), next), (6, "\u{44A}\u{435}\u{43B}\u{43E}", None));
        // an offset past the end gives empty text and no next offset
        let (total, slice, next) = portion(text, 99, 2);
        assert_eq!((total, slice.as_str(), next), (6, "", None));
        let (total, slice, next) = portion("", 0, 2);
        assert_eq!((total, slice.as_str(), next), (0, "", None));
        // an offset between characters is still counted by characters
        let (total, slice, next) = portion("caf\u{e9}s", 3, 1);
        assert_eq!((total, slice.as_str(), next), (5, "\u{e9}", Some(4)));
    }

    #[test]
    fn is_text_takes_text_types_only() {
        for good in [
            "text/plain",
            "text/markdown; charset=utf-8",
            "TEXT/HTML",
            "application/json",
            "application/x-subrip",
            "application/xml",
            "application/yaml",
            "application/x-yaml",
            "image/svg+xml",
            "application/vnd.api+json",
        ] {
            assert!(is_text(good).is_ok(), "{good}");
        }
        for bad in ["image/png", "application/octet-stream", "video/mp4"] {
            assert_eq!(is_text(bad).unwrap_err(), format!("not a text file: {bad}"));
        }
        let hint = "; turn it into text with a tool first";
        assert_eq!(is_text("application/pdf").unwrap_err(), format!("not a text file: application/pdf{hint}"));
        assert_eq!(
            is_text("application/vnd.openxmlformats-officedocument.wordprocessingml.document").unwrap_err(),
            format!("not a text file: application/vnd.openxmlformats-officedocument.wordprocessingml.document{hint}")
        );
    }

    #[test]
    fn a_cut_result_keeps_an_ellipsis() {
        assert_eq!(shorten("abc", 5), "abc");
        assert_eq!(shorten("abcdef", 3), "abc…");
        // the cut is by characters, not by bytes
        assert_eq!(shorten("абвг", 2), "аб…"); // cyrillic-ok
    }

    #[test]
    fn a_file_field_becomes_an_id_for_the_model() {
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "prompt": { "type": "string" },
                "image": {
                    "type": "object",
                    "format": "verso-upload",
                    "title": "Picture",
                    "additionalProperties": false,
                    "properties": { "upload_id": { "type": "string" } },
                    "required": ["upload_id"]
                }
            },
            "required": ["prompt", "image"]
        });
        let model = model_schema(&schema);
        assert_eq!(
            model["properties"]["image"],
            json!({
                "type": "object",
                "title": "Picture",
                "description": FILE_NOTE,
                "additionalProperties": false,
                "minProperties": 1,
                "maxProperties": 1,
                "properties": {
                    "artifact_id": { "type": "string", "description": "A file an earlier tool result made." },
                    "upload_id": { "type": "string", "description": UPLOAD_NOTE }
                }
            })
        );
        assert_eq!(model["properties"]["prompt"], json!({ "type": "string" }), "another field is left as it is");
        assert_eq!(model["required"], json!(["prompt", "image"]), "the field is still required");
        assert_eq!(schema["properties"]["image"]["format"], json!("verso-upload"), "not the manifest's schema");
        let list = json!({ "type": "array", "minItems": 2, "items": schema["properties"]["image"] });
        let list = model_schema(&json!({ "properties": { "clips": list } }))["properties"]["clips"].clone();
        assert_eq!((&list["minItems"], &list["items"]), (&json!(2), &model["properties"]["image"]), "each of a list");
    }

    #[test]
    fn an_omitted_input_leaves_the_declaration_of_a_model() {
        let m = Manifest::parse(
            r#"{
                "schema_version": 1,
                "id": "author/upscale",
                "version": "1.0.0",
                "title": "Upscale",
                "summary": "S",
                "input": [
                    { "name": "image", "type": "string" },
                    { "name": "image2", "type": "string" },
                    { "name": "scale", "type": "integer", "default": 2 },
                    { "name": "look", "type": "string", "enum": ["a"], "enum_titles": { "a": { "en": "A look" } } }
                ],
                "executor": { "type": "http", "url": "http://localhost:1" },
                "llm": { "name": "upscale_image", "group": "images", "omit": ["image2"] }
            }"#,
        )
        .unwrap();
        let omit = m.llm.as_ref().map(|l| l.omit.clone()).unwrap_or_default();
        let schema = model_declaration(&m.input_schema(), &omit);
        assert!(schema["properties"]["image2"].is_null(), "the model is not told of it");
        assert!(!schema["properties"]["image"].is_null() && !schema["properties"]["scale"].is_null());
        assert!(schema.get("x-verso-order").is_none());
        assert_eq!(schema["properties"]["look"], json!({ "type": "string", "enum": ["a"] }), "values without titles");
        assert_eq!(m.input_schema()["properties"]["look"]["x-verso-enum-titles"], json!({ "a": "A look" }));
        assert_eq!(schema["required"], json!([]), "an omitted input is never required");
        assert!(m.input_schema()["properties"]["image2"].is_object(), "the form of the user keeps it");
    }

    fn artifact(id: &str) -> verso_api::Artifact {
        verso_api::Artifact {
            artifact_id: id.into(),
            run_id: "run_1".into(),
            name: "a.png".into(),
            size: 4,
            media_type: "image/png".into(),
        }
    }

    #[test]
    fn the_files_of_a_run_are_added_to_the_result() {
        let listed = json!([
            { "artifact_id": "art_1", "name": "a.png", "type": "image/png", "size": 4 }
        ]);
        assert_eq!(
            result_with_files(json!({ "answer": "a fox" }), &[artifact("art_1")]),
            json!({ "answer": "a fox", "files": listed })
        );
        // A result that is no object keeps its place under `result`.
        assert_eq!(
            result_with_files(json!("plain"), &[artifact("art_1")]),
            json!({ "result": "plain", "files": listed })
        );
        // Without files the result is as it came.
        assert_eq!(result_with_files(json!({ "answer": "a fox" }), &[]), json!({ "answer": "a fox" }));
        assert_eq!(result_with_files(json!(null), &[]), json!(null));
    }

    #[test]
    fn a_wait_is_told_by_its_reason() {
        assert_eq!(
            wait_note("station_busy"),
            "The run waits: station_busy. It starts later on its own; check it with run_status."
        );
    }

    #[test]
    fn a_consent_answer_names_the_run_and_the_chat() {
        let value: Value =
            serde_json::from_str(&consent_text(&Work::Run("run_1".into()), None, true, CONSENT_NOTE)).unwrap();
        assert_eq!(
            value,
            json!({
                "run_id": "run_1",
                "status": "needs_consent",
                "chat_unavailable": true,
                "note": CONSENT_NOTE
            }),
            "no estimate is left out rather than shown as null"
        );
        let value: Value =
            serde_json::from_str(&consent_text(&Work::Run("run_1".into()), Some(42), false, CONSENT_NOTE)).unwrap();
        assert_eq!(value["estimate_seconds"], json!(42));
        assert_eq!(value["chat_unavailable"], json!(false));
        assert_eq!(value["note"], json!(CONSENT_NOTE));
    }

    fn engine(id: &str, kind: &str, state: EngineState) -> verso_api::Engine {
        verso_api::Engine {
            engine_id: id.into(),
            title: id.into(),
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

    fn station(engines: Vec<verso_api::Engine>) -> verso_api::Station {
        verso_api::Station {
            controllable: true,
            engines,
            actions: vec![],
            groups: vec![],
            busy: None,
            gpu_others: vec![],
            updated_at: String::new(),
        }
    }

    #[test]
    fn the_chat_is_unavailable_only_when_another_engine_takes_the_gpu() {
        let running = station(vec![engine("chat", "chat", EngineState::Running)]);
        assert!(chat_unavailable(&running, None), "the tool goes to another engine");
        assert!(!chat_unavailable(&running, Some("chat")), "the tool is the chat engine itself");
        assert!(chat_unavailable(&running, Some("llama")));
        // A stopped chat engine frees the GPU, and a tool without a chat engine at all changes nothing here.
        let stopped = station(vec![engine("chat", "chat", EngineState::Stopped)]);
        assert!(!chat_unavailable(&stopped, None));
        assert!(!chat_unavailable(&station(vec![engine("comfyui", "images", EngineState::Running)]), None));
        // The engine of a tool is found by id or by kind, as the executor finds it.
        assert_eq!(engine_of(Some(&running), "chat").map(|e| e.engine_id.as_str()), Some("chat"));
        assert!(engine_of(Some(&running), "nope").is_none() && engine_of(None, "chat").is_none());
    }

    #[test]
    fn a_heavy_run_is_answered_by_its_state() {
        let queued = waiting_answer("run_1", &RunStatus::Queued, Some("station_busy"));
        let value: Value = serde_json::from_str(&queued.text).unwrap();
        assert_eq!(value["status"], json!("queued"));
        assert_eq!(value["wait_reason"], json!("station_busy"));
        assert!(queued.files.is_empty() && queued.consent.is_none());
        // No reason: it waits behind other work, and nothing is said of a consent.
        let queued = waiting_answer("run_1", &RunStatus::Queued, None);
        assert_eq!(
            serde_json::from_str::<Value>(&queued.text).unwrap(),
            json!({
                "run_id": "run_1", "status": "queued", "note": QUEUED_NOTE
            })
        );
        let running = waiting_answer("run_1", &RunStatus::Running, None);
        assert_eq!(
            serde_json::from_str::<Value>(&running.text).unwrap(),
            json!({
                "run_id": "run_1", "status": "running", "note": STILL_RUNNING_NOTE
            })
        );
    }
}
