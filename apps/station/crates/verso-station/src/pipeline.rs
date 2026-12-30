//! Pipelines (docs/tools.md, pipelines): steps that pass results to each other. A step becomes an ordinary run
//! once the steps it refers to have succeeded, so the queue groups the steps of all pipelines by engine like any
//! other runs. A plan step adds steps from its result: they live in a branch named after it (`@check`), may reuse
//! the ids of earlier steps and then refer to their own new versions, which is how a plan repeats a step. A `foreach`
//! step runs its own steps once for every item of a list, each item in a branch of its own (`scenes#1`).
//!
//! `decide` is pure: from the definition and the started steps it tells what to start now. `advance` applies it;
//! the executor calls it on every turn, so a restart loses nothing.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use serde_json::{Map, Value, json};
use verso_api::manifest::{FieldType, file_values, file_values_mut};
use verso_api::{CreatePipeline, PipelineStep, Run, RunStatus};

use crate::db::{self, NewTask, Viewer};
use crate::{App, llm, tools};

pub const DEFAULT_MAX_STEPS: u32 = 50;
pub const MAX_STEPS: u32 = 1000;
/// How deep lists may be in one another. A copied step (`like`) brings what is inside of it, so a short definition
/// could otherwise grow without end.
const MAX_DEPTH: usize = 8;
/// `{{input.field}}`: a value the pipeline was created with. The name is taken only in a pipeline that has `input`.
pub(crate) const INPUT: &str = "input";
/// `{{item}}`, `{{item.field}}`: the item of the list a `foreach` step is at. Taken only inside of such a step.
pub(crate) const ITEM: &str = "item";
/// A step's own id and the ids of the steps it waits for: lowercase letters, digits, `-` and `_`.
const MAX_ID: usize = 64;

/// A step with `like` expanded.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub id: String,
    pub tool_id: String,
    pub input: Map<String, Value>,
    pub after: Vec<String>,
    pub plan: bool,
    pub template: bool,
    /// A `foreach` step: it has no tool of its own.
    pub each: Option<Each>,
}

/// The list of a `foreach` step and the steps that run for every item of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Each {
    pub list: Value,
    pub steps: Vec<Arc<Step>>,
}

impl Step {
    /// The values that may hold references of the step itself.
    fn values(&self) -> impl Iterator<Item = &Value> {
        self.input.values().chain(self.each.iter().map(|e| &e.list))
    }

    /// Call `f` for every reference of the step itself, not of the steps inside of it.
    fn refs(&self, f: &mut impl FnMut(&Ref) -> Result<(), String>) -> Result<(), String> {
        self.values().try_for_each(|v| strings(v, &mut |text| refs(text)?.iter().try_for_each(|(_, r)| f(r))))
    }

    /// Steps it waits for: the ones its input or list refers to and the ones in `after`.
    fn deps(&self) -> Result<Vec<String>, String> {
        let mut deps = self.after.clone();
        self.refs(&mut |r| {
            deps.push(r.step.to_owned());
            Ok(())
        })?;
        deps.dedup();
        Ok(deps)
    }

    /// The steps this one stands for with those inside of it, and how deep its lists are in one another.
    fn extent(&self) -> (usize, usize) {
        let Some(each) = &self.each else { return (1, 0) };
        let inside = each.steps.iter().map(|s| s.extent());
        let (count, depth) = inside.fold((0, 0), |(count, depth), (c, d)| (count + c, depth.max(d)));
        (count + 1, depth + 1)
    }

    /// The step and the steps inside of it, to any depth.
    pub fn flat(&self) -> Vec<&Step> {
        let inside = self.each.iter().flat_map(|e| &e.steps).flat_map(|s| s.flat());
        std::iter::once(self).chain(inside).collect()
    }
}

/// A step visible in a branch, and the branch its node lives in: an earlier branch for inherited steps.
#[derive(Clone, Debug)]
struct Entry {
    step: Arc<Step>,
    home: Arc<str>,
}

/// A started step as the database knows it.
#[derive(Debug, Clone)]
pub struct Node {
    pub step_id: String,
    pub branch: String,
    pub run: Option<Run>,
    pub error: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    /// Start a run. A file field may hold `{"artifact_id": ...}`: the file a step made.
    Start { step_id: String, branch: String, tool_id: String, input: Map<String, Value> },
    /// The step cannot start: its input could not be made.
    Fail { step_id: String, branch: String, tool_id: String, error: String },
    /// The plan step succeeded, but the steps it added are refused.
    PlanRefused { step_id: String, branch: String, error: String },
}

#[derive(Debug, Default)]
pub struct Decision {
    pub actions: Vec<Action>,
    /// `Some(succeeded)` once nothing runs and nothing more can start.
    pub finished: Option<bool>,
}

/// What is left of an unfinished pipeline, as far as it is known.
#[derive(Debug, Default)]
pub struct Outlook {
    /// The steps without a run yet, those a step waits for before it.
    pub steps: Vec<Ahead>,
    /// More steps may come: from a plan, or from a list that is not known yet.
    pub open: bool,
}

/// A step that has not started.
#[derive(Debug)]
pub struct Ahead {
    pub tool_id: String,
    /// What is known of the input; null for a value an earlier step will give.
    pub input: Map<String, Value>,
    pub after: Vec<Wait>,
    /// It stands for the items of a list that is not known yet.
    pub open: bool,
}

/// What a step waits for: a run by its id, or a step by its place in the outlook.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Wait {
    Run(String),
    Step(usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Done,
    Pending,
    Failed,
}

fn valid_id(id: &str) -> bool {
    let good = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
    id.len() <= MAX_ID && id.starts_with(|c: char| c.is_ascii_lowercase()) && id.chars().all(good)
}

/// A reference `{{step.path}}` inside a string; the path is empty only in `{{item}}`.
#[derive(Debug, PartialEq)]
pub(crate) struct Ref<'a> {
    pub step: &'a str,
    pub path: Vec<&'a str>,
}

/// References with their byte ranges.
pub(crate) fn refs(text: &str) -> Result<Vec<(std::ops::Range<usize>, Ref<'_>)>, String> {
    let mut found = vec![];
    let mut at = 0;
    while let Some(open) = text[at..].find("{{").map(|i| at + i) {
        let close = text[open..].find("}}").map(|i| open + i).ok_or(format!("unclosed {{{{ in {text:?}"))?;
        let inner = text[open + 2..close].trim();
        let mut parts = inner.split('.');
        let step = parts.next().unwrap_or_default();
        let path: Vec<&str> = parts.collect();
        if !valid_id(step) || (path.is_empty() && step != ITEM) || path.iter().any(|p| p.is_empty()) {
            return Err(format!("{{{{{inner}}}}} must look like {{{{step.field}}}}"));
        }
        found.push((open..close + 2, Ref { step, path }));
        at = close + 2;
    }
    Ok(found)
}

/// Call `f` for every string in a JSON value.
fn strings(value: &Value, f: &mut impl FnMut(&str) -> Result<(), String>) -> Result<(), String> {
    match value {
        Value::String(text) => f(text),
        Value::Array(items) => items.iter().try_for_each(|v| strings(v, f)),
        Value::Object(map) => map.values().try_for_each(|v| strings(v, f)),
        _ => Ok(()),
    }
}

/// Whether the input refers to other steps.
pub fn has_refs(input: &Map<String, Value>) -> bool {
    input.values().any(|v| strings(v, &mut |t| if t.contains("{{") { Err(String::new()) } else { Ok(()) }).is_err())
}

/// The value a reference stands for: a result field or, for `file`, the step's first file.
fn lookup(run: &Run, path: &[&str]) -> Result<Value, String> {
    if path == ["file"] {
        let file = run.artifacts.first().ok_or(format!("{} made no file, or it was removed", run.tool_id))?;
        return Ok(json!({ "artifact_id": file.artifact_id }));
    }
    let value = run.result.as_ref().ok_or(format!("{} returned no result", run.tool_id))?;
    inside(value, path).ok_or(format!("the result of {} has no {}", run.tool_id, path.join(".")))
}

/// The value at a path of fields and positions.
fn inside(value: &Value, path: &[&str]) -> Option<Value> {
    let part = path.iter().try_fold(value, |value, part| match value {
        Value::Object(map) => map.get(*part),
        Value::Array(items) => part.parse::<usize>().ok().and_then(|i| items.get(i)),
        _ => None,
    });
    part.cloned()
}

/// The last successful run of each step in the branches of one item.
type ItemRuns<'a> = HashMap<&'a str, &'a Run>;

/// `{{scenes.shot.field}}` below a `foreach` step: the field of that step for every item, as a list.
fn gather(items: &[ItemRuns], r: &Ref) -> Result<Value, String> {
    let (step, path) = (r.path[0], &r.path[1..]);
    let one = |(n, runs): (usize, &ItemRuns)| {
        let run = runs.get(step).ok_or(format!("{}#{} has no step {step} that succeeded", r.step, n + 1))?;
        lookup(run, path).map_err(|e| format!("{}#{}: {e}", r.step, n + 1))
    };
    items.iter().enumerate().map(one).collect::<Result<_, String>>().map(Value::Array)
}

/// Whether the reference to a `foreach` step can be followed: a field or the file of one of its steps.
fn check_gather(r: &Ref, each: &Each) -> Result<(), String> {
    let (whole, step) = (format!("{{{{{}.{}}}}}", r.step, r.path.join(".")), r.path[0]);
    if r.path.len() < 2 {
        return Err(format!("{whole} must name a field of a step inside: {{{{{}.step.field}}}}", r.step));
    }
    // A plan inside may add steps nobody knows yet.
    let known = each.steps.iter().any(|s| s.plan || (s.id == step && s.each.is_none()));
    if known { Ok(()) } else { Err(format!("{whole}: {} has no step {step} inside", r.step)) }
}

/// The items of a `foreach` step: a list, or the lines of a text. Nothing given is nothing to do.
fn items(list: &Value, find: &impl Fn(&Ref) -> Result<Value, String>) -> Result<Vec<Value>, String> {
    match resolve(list, find)? {
        Value::Array(items) => Ok(items),
        Value::String(text) => {
            Ok(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| Value::String(l.into())).collect())
        }
        Value::Null => Ok(vec![]),
        other => Err(format!("foreach needs a list or a text, not {}", llm::shorten(&other.to_string(), 80))),
    }
}

/// The value of the pipeline's own input; null if it was not given.
fn given(input: &Map<String, Value>, path: &[&str]) -> Value {
    let mut found = path.first().and_then(|name| input.get(*name));
    for part in path.iter().skip(1) {
        found = found.and_then(|value| value.get(*part));
    }
    found.cloned().unwrap_or_default()
}

/// The fields of the pipeline's input that a step refers to.
fn input_refs(step: &Step) -> Vec<String> {
    let mut names = vec![];
    let _ = step.refs(&mut |r| {
        names.extend((r.step == INPUT).then(|| r.path[0].to_owned()));
        Ok(())
    });
    names
}

/// The input of a step with its references replaced. A field that is only a value the pipeline was not given is left
/// out, so an optional field of a template stays unset in the tool.
fn resolve_input(
    input: &Map<String, Value>,
    has_input: bool,
    find: &impl Fn(&Ref) -> Result<Value, String>,
) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for (name, value) in input {
        let new = resolve(value, find)?;
        let own_ref = |text: &str| matches!(refs(text).as_deref(), Ok([(_, r)]) if has_input && r.step == INPUT);
        if new.is_null() && value.as_str().is_some_and(own_ref) {
            continue;
        }
        out.insert(name.clone(), new);
    }
    Ok(out)
}

/// Replace the references in a value. A string that is one reference becomes the referred value itself.
fn resolve(value: &Value, find: &impl Fn(&Ref) -> Result<Value, String>) -> Result<Value, String> {
    match value {
        Value::String(text) => {
            let found = refs(text)?;
            if let [(range, r)] = found.as_slice()
                && *range == (0..text.len())
            {
                return find(r);
            }
            let mut out = String::new();
            let mut at = 0;
            for (range, r) in found {
                out.push_str(&text[at..range.start]);
                match find(&r)? {
                    value if is_file(&value) => {
                        let whole = &text[range];
                        return Err(format!("{whole} must be the whole value of a file field"));
                    }
                    Value::String(s) => out.push_str(&s),
                    Value::Null if r.step == INPUT => {}
                    other => out.push_str(&other.to_string()),
                }
                at = range.end;
            }
            out.push_str(&text[at..]);
            Ok(Value::String(out))
        }
        Value::Array(items) => items.iter().map(|v| resolve(v, find)).collect::<Result<_, _>>().map(Value::Array),
        Value::Object(map) => {
            map.iter().map(|(k, v)| Ok((k.clone(), resolve(v, find)?))).collect::<Result<_, _>>().map(Value::Object)
        }
        other => Ok(other.clone()),
    }
}

/// A file, or a list of files.
fn is_file(value: &Value) -> bool {
    let one = |v: &Value| {
        v.as_object().is_some_and(|o| o.len() == 1 && (o.contains_key("artifact_id") || o.contains_key("upload_id")))
    };
    !file_values(value).is_empty() && file_values(value).iter().all(one)
}

/// The files of a `files` field in one list: a file and the files of a `foreach` step may stand side by side, and an
/// input the pipeline was not given adds none.
fn flat(value: Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items.into_iter().flat_map(flat).collect(),
        Value::Null => vec![],
        file => vec![file],
    }
}

/// Expand `like`: the copied step comes from `find`, fields given here replace its own.
fn expand(given: &PipelineStep, find: &dyn Fn(&str) -> Option<Arc<Step>>) -> Result<Step, String> {
    let id = given.id.clone().or_else(|| given.like.clone()).ok_or("a step needs an id")?;
    if !valid_id(&id) {
        return Err(format!("step id {id:?} must use lowercase letters, digits, - and _"));
    }
    let base = match &given.like {
        Some(like) => Some(find(like).ok_or(format!("step {id}: like {like:?} is not a known step"))?),
        None => None,
    };
    let copied = base.as_ref().and_then(|b| b.each.as_ref()).filter(|_| given.tool_id.is_none());
    let each = expand_each(&id, given, copied, find)?;
    let same_tool = |b: &Arc<Step>| given.tool_id.as_ref().is_none_or(|t| *t == b.tool_id) && each.is_none();
    let mut input = base.as_ref().filter(|b| same_tool(b)).map(|b| b.input.clone()).unwrap_or_default();
    input.extend(given.input.clone());
    let tool_id = match (&each, &given.tool_id, &base) {
        (Some(_), ..) => String::new(),
        (None, Some(tool), _) => tool.clone(),
        (None, None, Some(base)) => base.tool_id.clone(),
        (None, None, None) => return Err(format!("step {id} needs tool_id or like")),
    };
    let after = match &base {
        Some(base) if given.after.is_empty() => base.after.clone(),
        _ => given.after.clone(),
    };
    let plan = given.plan || (each.is_none() && base.is_some_and(|b| b.plan));
    let step = Step { id, tool_id, input, after, plan, template: given.template, each };
    for dep in &step.after {
        if !valid_id(dep) {
            return Err(format!("step {}: after {dep:?} is not a step id", step.id));
        }
    }
    step.deps().map_err(|e| format!("step {}: {e}", step.id))?;
    Ok(step)
}

/// The list and the steps of a `foreach` step: its own, else those of the one it copies.
fn expand_each(
    id: &str,
    given: &PipelineStep,
    copied: Option<&Each>,
    find: &dyn Fn(&str) -> Option<Arc<Step>>,
) -> Result<Option<Each>, String> {
    let Some(list) = given.foreach.clone().or_else(|| copied.map(|c| c.list.clone())) else {
        return if given.steps.is_empty() { Ok(None) } else { Err(format!("step {id}: steps go with foreach")) };
    };
    if given.tool_id.is_some() || !given.input.is_empty() || given.plan {
        return Err(format!("step {id}: a foreach step has no tool_id, input and plan: they belong to its steps"));
    }
    if !(list.is_array() || list.is_string()) {
        return Err(format!("step {id}: foreach takes a list or a reference to one, like \"{{{{step.field}}}}\""));
    }
    let mut steps: Vec<Arc<Step>> = vec![];
    for g in &given.steps {
        let find = |id: &str| steps.iter().rev().find(|s| s.id == id).cloned().or_else(|| find(id));
        let step = expand(g, &find)?;
        steps.push(Arc::new(step));
    }
    if steps.is_empty() {
        steps = copied.map(|c| c.steps.clone()).unwrap_or_default();
    }
    if steps.iter().all(|s| s.template) {
        return Err(format!("step {id}: foreach has no steps to run"));
    }
    // Every step is checked as it is made, so what is counted here is small already.
    let extent = steps.iter().map(|s| s.extent());
    let (count, depth) = extent.fold((0, 0), |(count, depth), (c, d)| (count + c, depth.max(d)));
    if depth >= MAX_DEPTH {
        return Err(format!("step {id}: at most {MAX_DEPTH} lists may be in one another"));
    }
    if count > MAX_STEPS as usize {
        return Err(format!("step {id}: foreach has more than {MAX_STEPS} steps inside"));
    }
    Ok(Some(Each { list, steps }))
}

/// The step a running step at position `before` of `entries` means by `id`: the latest non-template one before it.
fn visible<'a>(entries: &'a [Entry], before: usize, id: &str) -> Option<&'a Entry> {
    entries[..before].iter().rev().find(|e| e.step.id == id && !e.step.template)
}

/// What a pipeline allows: its tools, and the names that are not steps.
struct Rules<'a> {
    allowed: &'a [String],
    has_input: bool,
}

impl Rules<'_> {
    /// Expand and check steps added to a branch after the `inherited` ones. `library` is what `like` may copy.
    fn add_steps(
        &self,
        given: &[PipelineStep],
        inherited: &[Entry],
        library: Option<&Library>,
        home: &str,
        in_item: bool,
    ) -> Result<Vec<Entry>, String> {
        let home: Arc<str> = home.into();
        let mut entries = inherited.to_vec();
        for g in given {
            let added = &entries[inherited.len()..];
            let find = |id: &str| {
                let new = added.iter().rev().map(|e| &e.step).find(|s| s.id == id);
                new.or_else(|| library?.find(id)).cloned()
            };
            let step = Arc::new(expand(g, &find)?);
            self.add(&mut entries, inherited.len(), step, &home, in_item)?;
        }
        Ok(entries)
    }

    /// Check a step and put it after `entries`, whose new ones begin at `from`.
    fn add(
        &self,
        entries: &mut Vec<Entry>,
        from: usize,
        step: Arc<Step>,
        home: &Arc<str>,
        in_item: bool,
    ) -> Result<(), String> {
        if entries[from..].iter().any(|e| e.step.id == step.id) {
            return Err(format!("step id {} is used twice", step.id));
        }
        self.check(&step, entries, in_item, step.template)?;
        entries.push(Entry { step, home: home.clone() });
        Ok(())
    }

    /// `loose`: a template, or a step inside of one, may refer to steps the plan that copies it will add.
    fn check(&self, step: &Step, before: &[Entry], in_item: bool, loose: bool) -> Result<(), String> {
        let id = &step.id;
        if self.has_input && id == INPUT {
            return Err("a step cannot be called input: that is the input of the pipeline".into());
        }
        if in_item && id == ITEM {
            return Err("a step inside of foreach cannot be called item: that is the item of the list".into());
        }
        if step.each.is_none() && !self.allowed.contains(&step.tool_id) {
            return Err(format!("step {id}: tool {} is not allowed in this pipeline", step.tool_id));
        }
        if !loose {
            let named = |name: &str| (self.has_input && name == INPUT) || (in_item && name == ITEM);
            for dep in step.deps()?.iter().filter(|d| !named(d)) {
                visible(before, before.len(), dep)
                    .ok_or(format!("step {id} refers to {dep}, which is not an earlier step"))?;
            }
            step.refs(&mut |r| match visible(before, before.len(), r.step) {
                _ if named(r.step) => Ok(()),
                _ if r.path.is_empty() => {
                    Err(format!("step {id}: {{{{item}}}} is only for the steps inside of foreach"))
                }
                Some(Entry { step: of, .. }) => {
                    of.each.as_ref().map_or(Ok(()), |each| check_gather(r, each)).map_err(|e| format!("step {id}: {e}"))
                }
                None => Ok(()),
            })?;
        }
        let Some(each) = &step.each else { return Ok(()) };
        let mut inside = before.to_vec();
        for s in &each.steps {
            if inside[before.len()..].iter().any(|e| e.step.id == s.id) {
                return Err(format!("step id {} is used twice in {id}", s.id));
            }
            self.check(s, &inside, true, loose || s.template)?;
            inside.push(Entry { step: s.clone(), home: "".into() });
        }
        Ok(())
    }
}

/// Tools the pipeline may run: those of its steps and of `tools`.
pub fn allowed_tools(def: &CreatePipeline) -> Vec<String> {
    fn of(steps: &[PipelineStep], tools: &mut Vec<String>) {
        for step in steps {
            tools.extend(step.tool_id.clone());
            of(&step.steps, tools);
        }
    }
    let mut tools = def.tools.clone();
    of(&def.steps, &mut tools);
    tools.sort();
    tools.dedup();
    tools
}

/// The steps an item of a `foreach` step counts for. One that holds only other lists is not free: a list in a list
/// would multiply past any limit before the first step.
fn per_item(steps: &[Arc<Step>]) -> usize {
    counted(steps.iter()).max(1)
}

/// Steps of these that become runs once each: a `foreach` step is none by itself.
fn counted<'a>(steps: impl Iterator<Item = &'a Arc<Step>>) -> usize {
    steps.filter(|s| !s.template && s.each.is_none()).count()
}

/// Check a new pipeline; the result is its steps with `like` expanded. How many steps a `foreach` makes is known only
/// when it runs.
pub fn validate(def: &CreatePipeline) -> Result<Vec<Step>, String> {
    let max = def.max_steps.unwrap_or(DEFAULT_MAX_STEPS);
    if !(1..=MAX_STEPS).contains(&max) {
        return Err(format!("max_steps must be from 1 to {MAX_STEPS}"));
    }
    let rules = Rules { allowed: &allowed_tools(def), has_input: def.input.is_some() };
    let entries = rules.add_steps(&def.steps, &[], None, "", false)?;
    if entries.iter().all(|e| e.step.template) {
        return Err("the pipeline has no steps to run".into());
    }
    if counted(entries.iter().map(|e| &e.step)) > max as usize {
        return Err(format!("the pipeline has more steps than max_steps ({max})"));
    }
    Ok(entries.into_iter().map(|e| Arc::unwrap_or_clone(e.step)).collect())
}

/// The steps of a draft one by one: each expanded, or why it cannot be. A wrong step keeps its place as an empty one
/// of the same tool, so that the steps after it are told of their own mistakes and not of its.
pub fn each_step(def: &CreatePipeline) -> Vec<Result<Step, String>> {
    let rules = Rules { allowed: &allowed_tools(def), has_input: true };
    let mut kept: Vec<PipelineStep> = vec![];
    let mut out = vec![];
    for given in &def.steps {
        kept.push(given.clone());
        let checked = rules.add_steps(&kept, &[], None, "", false);
        out.push(checked.map(|mut entries| Arc::unwrap_or_clone(entries.remove(entries.len() - 1).step)));
        if matches!(out.last(), Some(Err(_))) {
            kept.pop();
            let id = given.id.clone().or_else(|| given.like.clone());
            let mut empty = PipelineStep { id, tool_id: given.tool_id.clone(), ..Default::default() };
            if given.foreach.is_some() {
                // Its steps by their names: what is below may refer to them.
                let bare = |s: &PipelineStep| PipelineStep {
                    id: s.id.clone().or_else(|| s.like.clone()),
                    tool_id: s.tool_id.clone(),
                    ..Default::default()
                };
                (empty.foreach, empty.steps) = (Some(json!([])), given.steps.iter().map(bare).collect());
            }
            kept.push(empty);
            if rules.add_steps(&kept, &[], None, "", false).is_err() {
                kept.pop();
            }
        }
    }
    out
}

/// The first `{{input.field}}` of the steps that names no field of the input.
pub fn unknown_input(steps: &[Step], known: impl Fn(&str) -> bool) -> Option<String> {
    let steps = steps.iter().flat_map(Step::flat);
    let mut wrong = steps.flat_map(|s| input_refs(s).into_iter().map(move |name| (s, name)));
    wrong.find(|(_, name)| !known(name)).map(|(s, name)| format!("step {}: the input has no field {name}", s.id))
}

fn branch_of(parent: &str, name: String) -> String {
    if parent.is_empty() { name } else { format!("{parent}/{name}") }
}

/// What to do now with a pipeline whose started steps are `nodes`.
pub fn decide(def: &CreatePipeline, nodes: &[Node]) -> Decision {
    let allowed = allowed_tools(def);
    let Some((state, walk)) = walk(def, &allowed, nodes, None) else {
        return Decision { finished: Some(false), ..Default::default() };
    };
    Decision { actions: walk.actions, finished: (state != State::Pending).then_some(state == State::Done) }
}

/// What is left to do in a pipeline whose started steps are `nodes`, for the estimate of its end.
pub fn outlook(def: &CreatePipeline, nodes: &[Node]) -> Outlook {
    let allowed = allowed_tools(def);
    let Some(Foresight { steps, open, groups, .. }) =
        walk(def, &allowed, nodes, Some(Foresight::default())).and_then(|(_, walk)| walk.foresight)
    else {
        return Outlook::default();
    };
    let runs = nodes.iter().filter_map(|n| Some((n, n.run.as_ref().filter(|r| !r.status.is_final())?)));
    let known: HashMap<(&str, &str), Wait> = runs
        .map(|(n, run)| ((n.step_id.as_str(), n.branch.as_str()), Wait::Run(run.run_id.clone())))
        .chain(steps.iter().enumerate().map(|(i, (key, ..))| ((key.0.as_str(), &*key.1), Wait::Step(i))))
        .collect();
    // A `foreach` step stands for all the steps inside of it.
    fn follow<'a>(
        key: &'a Key,
        known: &HashMap<(&str, &str), Wait>,
        groups: &'a HashMap<Key, Vec<Key>>,
        seen: &mut HashSet<&'a Key>,
        out: &mut Vec<Wait>,
    ) {
        if seen.insert(key) {
            out.extend(known.get(&(key.0.as_str(), &*key.1)).cloned());
            groups.get(key).into_iter().flatten().for_each(|inside| follow(inside, known, groups, seen, out));
        }
    }
    let waits = |keys: &[Key]| {
        let (mut seen, mut out) = (HashSet::new(), vec![]);
        keys.iter().for_each(|key| follow(key, &known, &groups, &mut seen, &mut out));
        out
    };
    let after: Vec<_> = steps.iter().map(|(_, _, keys)| waits(keys)).collect();
    let steps = steps.into_iter().zip(after).map(|((_, step, _), after)| Ahead { after, ..step }).collect();
    Outlook { steps, open }
}

/// Go through the pipeline; `None` if its definition is not valid.
fn walk<'a>(
    def: &'a CreatePipeline,
    allowed: &'a [String],
    nodes: &'a [Node],
    foresight: Option<Foresight>,
) -> Option<(State, Walk<'a>)> {
    let rules = Rules { allowed, has_input: def.input.is_some() };
    let root = rules.add_steps(&def.steps, &[], None, "", false).ok()?;
    let mut walk = Walk {
        rules,
        own: def.input.as_ref(),
        max: def.max_steps.unwrap_or(DEFAULT_MAX_STEPS) as usize,
        nodes: nodes.iter().map(|n| ((n.step_id.as_str(), n.branch.as_str()), n)).collect(),
        begun: nodes.iter().map(|n| n.branch.as_str()).collect(),
        planned: counted(root.iter().map(|e| &e.step)),
        states: HashMap::new(),
        lists: HashMap::new(),
        actions: vec![],
        foresight,
    };
    let (state, _) =
        walk.branch(Branch { name: "".into(), entries: root.into(), library: None, item: None, held: None });
    Some((state, walk))
}

/// What `like` may copy besides the steps a plan adds: those of the branch it is in, then of the branches around it.
/// Linked and not copied, for a plan may be inside of hundreds of others.
struct Library {
    entries: Arc<[Entry]>,
    outer: Option<Arc<Library>>,
}

impl Library {
    /// The latest step of this name.
    fn find(&self, id: &str) -> Option<&Arc<Step>> {
        let mut around = std::iter::successors(Some(self), |library| library.outer.as_deref());
        around.find_map(|library| library.entries.iter().rev().map(|e| &e.step).find(|s| s.id == id))
    }
}

struct Branch {
    name: Arc<str>,
    entries: Arc<[Entry]>,
    library: Option<Arc<Library>>,
    /// The item of the list, in a branch of a `foreach` step and in those of the plans in it.
    item: Option<Arc<Value>>,
    /// Only in an outlook: the branch of a `foreach` step that itself waits.
    held: Option<Arc<Held>>,
}

struct Held {
    /// What that step waits for.
    after: Vec<Key>,
    /// Its list is not known yet, and the branch stands for all the items.
    open: bool,
}

/// The id of a step and its branch.
type Key = (String, Arc<str>);

/// What an outlook collects on the way.
#[derive(Default)]
struct Foresight {
    /// The steps without a run, each with what it waits for.
    steps: Vec<(Key, Ahead, Vec<Key>)>,
    open: bool,
    /// Steps of the lists so far, for `max`: a list in a list multiplies.
    listed: usize,
    /// Every step passed so far.
    passed: Vec<Key>,
    /// What has to end before a `foreach` step is done.
    groups: HashMap<Key, Vec<Key>>,
}

struct Walk<'a> {
    rules: Rules<'a>,
    own: Option<&'a Map<String, Value>>,
    max: usize,
    nodes: HashMap<(&'a str, &'a str), &'a Node>,
    /// Branches with a started step.
    begun: HashSet<&'a str>,
    /// Steps known so far, for `max`.
    planned: usize,
    states: HashMap<Key, State>,
    /// The runs of every item of a `foreach` step that is done.
    lists: HashMap<Key, Vec<ItemRuns<'a>>>,
    actions: Vec<Action>,
    foresight: Option<Foresight>,
}

impl<'a> Walk<'a> {
    /// A branch and those its plans added: how it stands as a whole, and the last successful run of each step.
    fn branch(&mut self, first: Branch) -> (State, ItemRuns<'a>) {
        let mut runs = ItemRuns::new();
        let mut all = vec![];
        let mut queue = VecDeque::from([first]);
        while let Some(b) = queue.pop_front() {
            for at in 0..b.entries.len() {
                let Entry { step, home } = &b.entries[at];
                if *home != b.name || step.template {
                    continue;
                }
                let state = match self.nodes.get(&(step.id.as_str(), &*b.name)).copied() {
                    Some(node) => {
                        let mut state = match (&node.error, node.run.as_ref().map(|r| r.status)) {
                            (Some(_), _) | (None, None) => State::Failed,
                            (None, Some(RunStatus::Succeeded)) => State::Done,
                            (None, Some(s)) if s.is_final() => State::Failed,
                            _ => State::Pending,
                        };
                        if let (State::Done, Some(run)) = (state, &node.run) {
                            let added = run.result.as_ref().and_then(|r| r.get("steps")).filter(|_| step.plan);
                            match added.map(|added| self.plan(&b, at, added)).transpose() {
                                Ok(child) => {
                                    queue.extend(child);
                                    runs.insert(&node.step_id, run);
                                }
                                Err(error) => {
                                    let (step_id, branch) = (step.id.clone(), b.name.to_string());
                                    self.actions.push(Action::PlanRefused { step_id, branch, error });
                                    state = State::Failed;
                                }
                            }
                        }
                        state
                    }
                    None => self.start(&b, at),
                };
                let key = (step.id.clone(), b.name.clone());
                if let Some(foresight) = &mut self.foresight {
                    foresight.open |= step.plan && state == State::Pending;
                    foresight.passed.push(key.clone());
                }
                self.states.insert(key, state);
                all.push(state);
            }
        }
        let whole = [State::Pending, State::Failed].into_iter().find(|s| all.contains(s)).unwrap_or(State::Done);
        (whole, runs)
    }

    /// The branch with the steps the plan at `at` added.
    fn plan(&mut self, b: &Branch, at: usize, added: &Value) -> Result<Branch, String> {
        let name = branch_of(&b.name, format!("@{}", b.entries[at].step.id));
        let given: Vec<PipelineStep> =
            serde_json::from_value(added.clone()).map_err(|e| format!("the plan's steps are not valid: {e}"))?;
        let library = b.library_inside();
        let entries = self.rules.add_steps(&given, &b.entries[..=at], Some(&library), &name, b.item.is_some())?;
        self.count(counted(entries[at + 1..].iter().map(|e| &e.step)), self.begun.contains(name.as_str()))
            .map_err(|max| format!("the plan exceeds max_steps ({max})"))?;
        Ok(Branch {
            name: name.into(),
            entries: entries.into(),
            library: Some(library),
            item: b.item.clone(),
            held: None,
        })
    }

    /// More steps than allowed are refused before the first of them starts: what runs is not left without its pipeline.
    fn count(&mut self, more: usize, begun: bool) -> Result<(), usize> {
        self.planned += more;
        if self.planned > self.max && !begun { Err(self.max) } else { Ok(()) }
    }

    /// A step without a node: it starts once all it refers to is done.
    fn start(&mut self, b: &Branch, at: usize) -> State {
        let step = &b.entries[at].step;
        let deps = step.deps().unwrap_or_default();
        let deps: Vec<(Key, State)> = deps
            .iter()
            .filter(|d| !(self.own.is_some() && *d == INPUT) && !(b.item.is_some() && *d == ITEM))
            .filter_map(|d| visible(&b.entries, at, d))
            .map(|e| (e.step.id.clone(), e.home.clone()))
            .map(|key| (key.clone(), *self.states.get(&key).unwrap_or(&State::Pending)))
            .collect();
        if deps.iter().any(|(_, s)| *s == State::Failed) {
            return State::Failed;
        }
        let mut waits: Vec<Key> = deps.into_iter().filter(|(_, s)| *s == State::Pending).map(|(key, _)| key).collect();
        if !waits.is_empty() || b.held.is_some() {
            waits.extend(b.held.iter().flat_map(|held| held.after.clone()));
            self.foresee(b, at, waits);
            return State::Pending;
        }
        if step.each.is_none() {
            self.foresee(b, at, vec![]);
        }
        let find = |r: &Ref| self.find(b, at, r);
        let (step_id, branch, tool_id) = (step.id.clone(), b.name.to_string(), step.tool_id.clone());
        let error = match &step.each {
            None => match resolve_input(&step.input, self.own.is_some(), &find) {
                Ok(input) => {
                    self.actions.push(Action::Start { step_id, branch, tool_id, input });
                    return State::Pending;
                }
                Err(error) => error,
            },
            Some(each) => match items(&each.list, &find).and_then(|items| self.each(b, at, each, items)) {
                Ok(state) => return state,
                Err(error) => error,
            },
        };
        self.actions.push(Action::Fail { step_id, branch, tool_id, error });
        State::Failed
    }

    /// In an outlook: note a step that starts later, or the steps inside of a `foreach` step that does.
    fn foresee(&mut self, b: &Branch, at: usize, after: Vec<Key>) {
        if self.foresight.is_none() {
            return;
        }
        let step = &b.entries[at].step;
        let key = (step.id.clone(), b.name.clone());
        let mut open = b.held.as_ref().is_some_and(|held| held.open);
        let find = |r: &Ref| self.find(b, at, r);
        let Some(each) = &step.each else {
            let input = step.input.iter().map(|(k, v)| (k.clone(), resolve(v, &find).unwrap_or_default())).collect();
            let ahead = Ahead { tool_id: step.tool_id.clone(), input, after: vec![], open };
            if let Some(foresight) = &mut self.foresight {
                foresight.steps.push((key, ahead, after));
            }
            return;
        };
        let list = items(&each.list, &find).ok();
        let unknown = list.is_none();
        open |= unknown;
        let mut items: Vec<_> = list.map_or(vec![None], |list| list.into_iter().map(|i| Some(Arc::new(i))).collect());
        if let Some(foresight) = &mut self.foresight {
            let more = items.len() * per_item(&each.steps);
            if foresight.listed + more > self.max {
                // It will be refused.
                items.clear();
            } else {
                foresight.listed += more;
            }
        }
        let passed = self.foresight.as_ref().map_or(0, |f| f.passed.len());
        let (library, held) = (b.library_inside(), Arc::new(Held { after: after.clone(), open }));
        for (n, item) in items.into_iter().enumerate() {
            let name = branch_of(&b.name, format!("{}#{}", step.id, n + 1)).into();
            let branch = each.branch(b, at, name, library.clone(), item, Some(held.clone()));
            self.branch(branch);
        }
        if let Some(foresight) = &mut self.foresight {
            foresight.open |= unknown;
            let inside = foresight.passed[passed..].iter().cloned().chain(after).collect();
            foresight.groups.insert(key, inside);
        }
    }

    /// Walk the branches of the items; the steps below wait for all of them.
    fn each(&mut self, b: &Branch, at: usize, each: &Each, items: Vec<Value>) -> Result<State, String> {
        let id = &b.entries[at].step.id;
        let names: Vec<Arc<str>> = (1..=items.len()).map(|n| branch_of(&b.name, format!("{id}#{n}")).into()).collect();
        let more = items.len() * per_item(&each.steps);
        let begun = names.iter().any(|name| self.begun.contains(&**name));
        self.count(more, begun).map_err(|max| {
            format!(
                "{} items make {more} more steps, and with them the pipeline exceeds max_steps ({max})",
                items.len()
            )
        })?;
        let library = b.library_inside();
        let (mut states, mut lists) = (vec![], vec![]);
        let passed = self.foresight.as_ref().map_or(0, |f| f.passed.len());
        for (name, item) in names.into_iter().zip(items) {
            let branch = each.branch(b, at, name, library.clone(), Some(Arc::new(item)), None);
            let (state, runs) = self.branch(branch);
            states.push(state);
            lists.push(runs);
        }
        if let Some(foresight) = &mut self.foresight {
            let inside = foresight.passed[passed..].to_vec();
            foresight.groups.insert((id.clone(), b.name.clone()), inside);
        }
        self.lists.insert((id.clone(), b.name.clone()), lists);
        Ok([State::Pending, State::Failed].into_iter().find(|s| states.contains(s)).unwrap_or(State::Done))
    }

    /// What a reference of the step at `at` stands for.
    fn find(&self, b: &Branch, at: usize, r: &Ref) -> Result<Value, String> {
        match (self.own, &b.item) {
            (Some(own), _) if r.step == INPUT => return Ok(given(own, &r.path)),
            (_, Some(item)) if r.step == ITEM => {
                return inside(item, &r.path).ok_or(format!("the item has no {}", r.path.join(".")));
            }
            _ => {}
        }
        let missing = || format!("step {} has not run", r.step);
        let entry = visible(&b.entries, at, r.step).ok_or_else(missing)?;
        if entry.step.each.is_some() {
            return gather(self.lists.get(&(entry.step.id.clone(), entry.home.clone())).ok_or_else(missing)?, r);
        }
        let node = self.nodes.get(&(entry.step.id.as_str(), &*entry.home));
        lookup(node.and_then(|n| n.run.as_ref()).ok_or_else(missing)?, &r.path)
    }
}

impl Each {
    /// The branch of one item: the steps inside, below those the `foreach` step at `at` of `b` sees.
    fn branch(
        &self,
        b: &Branch,
        at: usize,
        name: Arc<str>,
        library: Arc<Library>,
        item: Option<Arc<Value>>,
        held: Option<Arc<Held>>,
    ) -> Branch {
        let own = self.steps.iter().map(|step| Entry { step: step.clone(), home: name.clone() });
        let entries = b.entries[..at].iter().cloned().chain(own).collect();
        Branch { name, entries, library: Some(library), item, held }
    }
}

impl Branch {
    /// What `like` may copy in a branch that starts from this one.
    fn library_inside(&self) -> Arc<Library> {
        Arc::new(Library { entries: self.entries.clone(), outer: self.library.clone() })
    }
}

/// Start what the pipelines can start now and close the finished ones. `false` if the database did not let it: nothing
/// else would wake the executor for a pipeline whose last run is over.
#[must_use]
pub async fn advance(app: &App) -> bool {
    let active = match app.db.call(db::active_pipelines).await {
        Ok(active) => active,
        Err(e) => {
            eprintln!("cannot read pipelines: {e}");
            return false;
        }
    };
    let mut whole = true;
    for (pipeline_id, def, owner) in active {
        let id = pipeline_id.clone();
        // Without its definition nobody can tell what is left to do, so it has not succeeded; what runs goes on.
        let def = match def {
            Ok(def) => def,
            Err(e) => {
                eprintln!("pipeline {pipeline_id}: failed, its definition cannot be read: {e}");
                if let Err(e) = app.db.call(move |c| db::finish_pipeline(c, &id, false)).await {
                    eprintln!("cannot finish pipeline {pipeline_id}: {e}");
                    whole = false;
                }
                continue;
            }
        };
        let nodes = match app.db.call(move |c| db::pipeline_nodes(c, &id)).await {
            Ok(nodes) => nodes,
            Err(e) => {
                eprintln!("cannot read pipeline {pipeline_id}: {e}");
                whole = false;
                continue;
            }
        };
        let decision = decide(&def, &nodes);
        for action in decision.actions {
            let (id, owner) = (pipeline_id.clone(), owner.clone());
            let saved = match action {
                Action::Start { step_id, branch, tool_id, input } => {
                    let task = task(app, &tool_id, input, owner.as_deref()).await;
                    let linked: Vec<_> = task
                        .iter()
                        .flat_map(|(.., files)| files)
                        .map(|f| app.dirs.uploads.join(&f.upload_id))
                        .collect();
                    let made = app
                        .db
                        .call(db::then_notify(&app.wake, move |c| {
                            db::add_node(c, &id, &step_id, &branch, &tool_id, task, owner.as_deref())
                        }))
                        .await;
                    // The pipeline was cancelled in the meantime, or the step refused.
                    if !matches!(made, Ok(true)) {
                        linked.iter().for_each(|file| drop(std::fs::remove_file(file)));
                    }
                    made.map(drop)
                }
                Action::Fail { step_id, branch, tool_id, error } => {
                    let task = Err(error);
                    app.db.call(move |c| db::add_node(c, &id, &step_id, &branch, &tool_id, task, None).map(drop)).await
                }
                Action::PlanRefused { step_id, branch, error } => {
                    app.db.call(move |c| db::refuse_plan(c, &id, &step_id, &branch, &error)).await
                }
            };
            if let Err(e) = saved {
                eprintln!("cannot save a step of pipeline {pipeline_id}: {e}");
                whole = false;
            }
        }
        if let Some(succeeded) = decision.finished {
            let id = pipeline_id.clone();
            match app.db.call(move |c| close(c, &id, &def, succeeded)).await {
                Ok(true) => eprintln!("pipeline {pipeline_id}: {}", if succeeded { "succeeded" } else { "failed" }),
                Ok(false) => {}
                Err(e) => {
                    eprintln!("cannot finish pipeline {pipeline_id}: {e}");
                    whole = false;
                }
            }
        }
    }
    whole
}

/// Finish the pipeline if that is still how it stands: since its steps were read it may have been cancelled and gone on
/// with (`resume`), and then its failed steps are to start again.
pub(crate) fn close(
    c: &mut rusqlite::Connection,
    id: &str,
    def: &CreatePipeline,
    succeeded: bool,
) -> rusqlite::Result<bool> {
    if decide(def, &db::pipeline_nodes(c, id)?).finished != Some(succeeded) {
        return Ok(false);
    }
    db::finish_pipeline(c, id, succeeded)?;
    Ok(true)
}

/// The step's run: the active tool version checks the input. A file made by an earlier step becomes an upload of
/// its own, a hard link to the artifact.
async fn task(
    app: &App,
    tool_id: &str,
    mut input: Map<String, Value>,
    owner: Option<&str>,
) -> Result<(NewTask, String, Vec<db::LinkedFile>), String> {
    let manifest = match tools::find(app, tool_id, None).await {
        Ok(Some(manifest)) => manifest,
        Ok(None) => return Err(format!("tool {tool_id} is not installed")),
        Err(e) => return Err(format!("cannot read tool {tool_id}: {e}")),
    };
    // Whether its service answers is found out by the run, which is tried again if it does not.
    if let Some(reason) = tools::unfit(app, &manifest).await {
        return Err(format!("tool {tool_id} is unavailable: {reason}"));
    }
    let of = owner.map(str::to_owned);
    let viewer = app.db.call(move |c| Viewer::of(c, of.as_deref())).await;
    let viewer = viewer.map_err(|e| format!("cannot read the owner of the pipeline: {e}"))?;
    for field in manifest.input.iter().filter(|f| f.kind == FieldType::Files) {
        if let Some(value) = input.get_mut(&field.name) {
            *value = Value::Array(flat(value.take()));
        }
    }
    let mut linked = vec![];
    let made = async {
        for value in input.values_mut().flat_map(file_values_mut) {
            let Some(artifact_id) = value.get("artifact_id").and_then(Value::as_str) else { continue };
            let (upload_id, file) = link_artifact(app, artifact_id, &viewer).await?;
            *value = json!({ "upload_id": upload_id });
            linked.push(file);
        }
        // A list or an object a text field gets is its JSON, as inside a longer text.
        for field in manifest.input.iter().filter(|f| f.kind == FieldType::String) {
            if let Some(value) = input.get_mut(&field.name).filter(|v| v.is_array() || v.is_object()) {
                *value = Value::String(value.to_string());
            }
        }
        manifest.check_input(&Value::Object(input)).map_err(|e| format!("{tool_id}: {e}"))
    };
    match made.await {
        Ok(valid) => {
            let task = NewTask {
                tool_id: manifest.id.clone(),
                input: valid.value.to_string(),
                uploads: valid.uploads,
                switch: false,
            };
            Ok((task, manifest.version.to_string(), linked))
        }
        Err(e) => {
            for file in linked {
                let _ = std::fs::remove_file(app.dirs.uploads.join(file.upload_id));
            }
            Err(e)
        }
    }
}

/// The file of an artifact as the input of a run: linked into the uploads directory under a new id, a copy when the
/// link does not work across file systems. The row of the upload is the caller's business, with its own expiry.
/// A file `viewer` does not see is as good as gone: the id may come from anyone, a model included.
pub(crate) async fn link_artifact(
    app: &App,
    artifact_id: &str,
    viewer: &Viewer,
) -> Result<(String, db::LinkedFile), String> {
    let (id, by) = (artifact_id.to_owned(), viewer.clone());
    let find = move |c: &mut rusqlite::Connection| match db::get_artifact(c, &id)? {
        Some(artifact) if by.sees(c, &artifact.run_id)? => Ok(Some(artifact)),
        _ => Ok(None),
    };
    let artifact = app.db.call(find).await.ok().flatten();
    let artifact = artifact.ok_or(format!("the file {artifact_id} is gone"))?;
    let upload_id = db::new_id("upl");
    let (from, to) = (app.dirs.artifacts.join(artifact_id), app.dirs.uploads.join(&upload_id));
    if std::fs::hard_link(&from, &to).is_err() {
        std::fs::copy(&from, &to).map_err(|e| {
            let _ = std::fs::remove_file(&to);
            format!("cannot pass on the file {artifact_id}: {e}")
        })?;
    }
    let file = db::LinkedFile {
        upload_id: upload_id.clone(),
        name: artifact.name,
        size: artifact.size,
        owner: viewer.owner.clone(),
    };
    Ok((upload_id, file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use verso_api::Artifact;

    #[test]
    fn files_are_gathered_in_one_list() {
        let file = |id: &str| json!({ "artifact_id": id });
        let find = |r: &Ref| match r.path.as_slice() {
            ["file"] => Ok(file("one")),
            ["img", "file"] => Ok(json!([file("a"), file("b")])),
            _ => Ok(Value::Null),
        };
        let resolved = |value: Value| resolve(&value, &find);
        assert_eq!(resolved(json!("{{pet.img.file}}")).unwrap(), json!([file("a"), file("b")]));
        let mixed = resolved(json!(["{{intro.file}}", "{{pet.img.file}}", "{{input.none}}"])).unwrap();
        assert_eq!(flat(mixed), [file("one"), file("a"), file("b")]);
        assert_eq!(flat(file("one")), [file("one")]);
        for text in ["see {{pet.img.file}}", "see {{intro.file}}"] {
            assert!(resolved(json!(text)).unwrap_err().contains("must be the whole value"), "{text}");
        }
    }

    /// Each step copies the one before it into a list of its own, so what is written once grows with every step.
    #[test]
    fn lists_in_lists_have_a_limit() {
        let built = |count: usize, copies: &[&str]| {
            let mut steps = vec![step("s0", "t/x", json!({}))];
            for n in 1..=count {
                let like = |id: &&str| PipelineStep {
                    id: Some((*id).into()),
                    like: Some(format!("s{}", n - 1)),
                    ..Default::default()
                };
                steps.push(PipelineStep {
                    id: Some(format!("s{n}")),
                    foreach: Some(json!(["one"])),
                    steps: copies.iter().map(like).collect(),
                    ..Default::default()
                });
            }
            CreatePipeline { steps, max_steps: Some(MAX_STEPS), ..Default::default() }
        };
        assert!(validate(&built(MAX_DEPTH, &["a"])).is_ok());
        assert!(validate(&built(MAX_DEPTH + 1, &["a"])).unwrap_err().contains("in one another"));
        assert!(validate(&built(900, &["a"])).is_err());
        let wide = ["a", "b", "c", "d"];
        assert!(validate(&built(4, &wide)).is_ok());
        assert!(validate(&built(MAX_DEPTH, &wide)).unwrap_err().contains("steps inside"));
    }

    fn step(id: &str, tool: &str, input: Value) -> PipelineStep {
        PipelineStep {
            id: Some(id.into()),
            tool_id: Some(tool.into()),
            input: input.as_object().cloned().unwrap_or_default(),
            ..Default::default()
        }
    }

    fn done(step_id: &str, branch: &str, result: Value) -> Node {
        let run = Run {
            run_id: format!("run_{step_id}"),
            batch_id: None,
            pipeline_id: None,
            tool_id: "t/x".into(),
            tool_version: "1.0.0".into(),
            status: RunStatus::Succeeded,
            wait_reason: None,
            wait_summary: None,
            input: json!({}),
            progress: None,
            result: Some(result),
            error: None,
            artifacts: vec![Artifact {
                artifact_id: format!("art_{step_id}{branch}"),
                run_id: format!("run_{step_id}"),
                name: "x.png".into(),
                size: 1,
                media_type: "image/png".into(),
            }],
            created_at: String::new(),
            started_at: None,
            finished_at: None,
            allow_engine_switch: false,
            retries: 0,
            estimate: None,
        };
        Node { step_id: step_id.into(), branch: branch.into(), run: Some(run), error: None }
    }

    fn starts(d: &Decision) -> Vec<(String, String, Value)> {
        d.actions
            .iter()
            .filter_map(|a| match a {
                Action::Start { step_id, branch, input, .. } => {
                    Some((step_id.clone(), branch.clone(), Value::Object(input.clone())))
                }
                _ => None,
            })
            .collect()
    }

    fn chain() -> CreatePipeline {
        CreatePipeline {
            steps: vec![
                step("idea", "t/ask", json!({"prompt": "a prompt for a fox"})),
                step("img", "t/image", json!({"prompt": "{{idea.answer}}", "seed": "{{idea.seed}}"})),
                step(
                    "post",
                    "t/ask",
                    json!({"prompt": "post about {{idea.answer}} ({{idea.seed}})", "image": "{{img.file}}"}),
                ),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn steps_run_in_order_and_pass_results() {
        let def = chain();
        validate(&def).unwrap();
        let d = decide(&def, &[]);
        assert_eq!(starts(&d), vec![("idea".into(), "".into(), json!({"prompt": "a prompt for a fox"}))]);
        assert_eq!(d.finished, None);

        let idea = done("idea", "", json!({"answer": "red fox", "seed": 7}));
        let d = decide(&def, std::slice::from_ref(&idea));
        // one whole reference keeps the type, references inside text become text
        assert_eq!(starts(&d), vec![("img".into(), "".into(), json!({"prompt": "red fox", "seed": 7}))]);

        let d = decide(&def, &[idea.clone(), done("img", "", json!({}))]);
        let input = json!({"prompt": "post about red fox (7)", "image": {"artifact_id": "art_img"}});
        assert_eq!(starts(&d), vec![("post".into(), "".into(), input)]);

        let d = decide(&def, &[idea, done("img", "", json!({})), done("post", "", json!({}))]);
        assert!(d.actions.is_empty());
        assert_eq!(d.finished, Some(true));
    }

    #[test]
    fn a_failed_step_stops_the_ones_after_it() {
        let def = chain();
        let mut idea = done("idea", "", json!({"answer": "x"}));
        idea.run.as_mut().unwrap().status = RunStatus::Failed;
        let d = decide(&def, &[idea]);
        assert!(d.actions.is_empty());
        assert_eq!(d.finished, Some(false));
        // a missing result field fails the step that needs it
        let d = decide(&def, &[done("idea", "", json!({"answer": "x"}))]);
        assert!(
            matches!(&d.actions[..], [Action::Fail { step_id, error, .. }] if step_id == "img" && error.contains("seed"))
        );
    }

    #[test]
    fn the_input_of_the_pipeline_reaches_the_steps_as_it_is() {
        let own = |v: Value| v.as_object().cloned();
        let mut def = CreatePipeline {
            steps: vec![step(
                "a",
                "t/a",
                json!({"file": "{{input.video}}", "n": "{{input.n}}", "text": "say: {{input.text}}{{input.hint}}",
                       "hint": "{{input.hint}}"}),
            )],
            input: own(json!({"video": {"upload_id": "u"}, "n": 3, "text": "{{b.answer}} {{"})),
            ..Default::default()
        };
        let steps = validate(&def).unwrap();
        // the braces a person typed are text, not references; what was not given is left out
        let input = json!({"file": {"upload_id": "u"}, "n": 3, "text": "say: {{b.answer}} {{"});
        assert_eq!(starts(&decide(&def, &[])), vec![("a".into(), "".into(), input)]);
        assert_eq!(unknown_input(&steps, |n| n != "hint").unwrap(), "step a: the input has no field hint");
        assert_eq!(unknown_input(&steps, |_| true), None);
        // steps a plan adds see it too
        def.steps[0].plan = true;
        let plan = json!({"steps": [{"id": "b", "tool_id": "t/a", "input": {"n": "{{input.n}}"}}]});
        assert_eq!(starts(&decide(&def, &[done("a", "", plan)])), vec![("b".into(), "@a".into(), json!({"n": 3}))]);
        def.steps.push(step("input", "t/a", json!({})));
        assert!(validate(&def).unwrap_err().contains("cannot be called input"));
        // without an input the name is free, as it was
        let old = vec![step("input", "t/a", json!({})), step("b", "t/a", json!({"p": "{{input.x}}"}))];
        validate(&CreatePipeline { steps: old, ..Default::default() }).unwrap();
        let none = CreatePipeline { steps: vec![step("b", "t/a", json!({"p": "{{input.x}}"}))], ..Default::default() };
        assert!(validate(&none).unwrap_err().contains("not an earlier step"));
    }

    fn checked() -> CreatePipeline {
        let mut check = step("check", "t/ask", json!({"prompt": "is it a fox?", "image": "{{img.file}}"}));
        check.plan = true;
        let mut post = step("post", "t/ask", json!({"prompt": "post", "image": "{{img.file}}"}));
        post.template = true;
        CreatePipeline {
            steps: vec![step("img", "t/image", json!({"prompt": "a fox"})), check, post],
            tools: vec!["t/edit".into()],
            max_steps: Some(6),
            ..Default::default()
        }
    }

    #[test]
    fn a_plan_repeats_steps_in_its_branch_and_then_uses_a_template() {
        let def = checked();
        validate(&def).unwrap();
        let retry = json!({"steps": [{"like": "img", "input": {"prompt": "a red fox"}}, {"like": "check"}]});
        let mut nodes = vec![done("img", "", json!({})), done("check", "", retry)];
        let d = decide(&def, &nodes);
        assert_eq!(starts(&d), vec![("img".into(), "@check".into(), json!({"prompt": "a red fox"}))]);
        assert_eq!(d.finished, None);

        nodes.push(done("img", "@check", json!({})));
        let d = decide(&def, &nodes);
        // the repeated check looks at the new picture
        let image = json!({"prompt": "is it a fox?", "image": {"artifact_id": "art_img@check"}});
        assert_eq!(starts(&d), vec![("check".into(), "@check".into(), image)]);

        // image to image with another tool, then the template
        let edit = json!({"steps": [{"id": "img", "tool_id": "t/edit", "input": {"image": "{{img.file}}"}}, {"like": "post"}]});
        nodes.push(done("check", "@check", edit));
        let d = decide(&def, &nodes);
        let edit = json!({"image": {"artifact_id": "art_img@check"}});
        assert_eq!(starts(&d), vec![("img".into(), "@check/@check".into(), edit)]);

        nodes.push(done("img", "@check/@check", json!({})));
        nodes.push(done("post", "@check/@check", json!({})));
        let d = decide(&def, &nodes);
        assert!(d.actions.is_empty());
        assert_eq!(d.finished, Some(true));

        // an empty plan ends the branch
        let d = decide(&def, &[done("img", "", json!({})), done("check", "", json!({"steps": []}))]);
        assert_eq!(d.finished, Some(true));
    }

    #[tokio::test]
    async fn a_pipeline_this_server_cannot_read_has_not_succeeded() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::open(dir.path(), "t".into(), "a".into(), None, None, 0, Default::default()).await.unwrap();
        let id = app.db.call(|c| {
            let Ok(db::Created::New(p)) = db::create_pipeline(c, &chain(), &[], None, None, &Viewer::everything())?
            else {
                panic!("not created")
            };
            c.execute("UPDATE pipelines SET definition = json_set(definition, '$.a_later_field', 1)", [])?;
            Ok(p.pipeline_id)
        });
        let id = id.await.unwrap();
        assert!(advance(&app).await);
        let seen = app.db.call(move |c| db::get_pipeline(c, &id)).await.unwrap().unwrap();
        assert_eq!(seen.status, verso_api::PipelineStatus::Failed);
    }

    /// An idea with a list of scenes, a picture and a text for each, and a summary of the texts.
    fn scenes() -> CreatePipeline {
        of(json!({"max_steps": 9, "steps": [
            {"id": "idea", "tool_id": "t/ask", "input": {"prompt": "scenes"}},
            {"id": "scene", "foreach": "{{idea.list}}", "steps": [
                {"id": "img", "tool_id": "t/image", "input": {"prompt": "{{item.what}}, {{idea.style}}", "n": "{{item.n}}"}},
                {"id": "text", "tool_id": "t/ask", "input": {"prompt": "about {{item}}", "image": "{{img.file}}"}}]},
            {"id": "sum", "tool_id": "t/ask", "input": {"prompt": "All: {{scene.text.answer}}", "list": "{{scene.text.answer}}"}}]}))
    }

    fn of(definition: Value) -> CreatePipeline {
        serde_json::from_value(definition).unwrap()
    }

    fn idea(list: Value) -> Node {
        done("idea", "", json!({"list": list, "style": "oil"}))
    }

    /// Why a `foreach` step cannot start.
    fn refusal(d: &Decision) -> String {
        match &d.actions[..] {
            [Action::Fail { step_id, error, tool_id, .. }] if tool_id.is_empty() => format!("{step_id}: {error}"),
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn foreach_runs_its_steps_for_every_item_and_gathers_their_results() {
        let def = scenes();
        let steps = validate(&def).unwrap();
        assert_eq!(steps[1].flat().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["scene", "img", "text"]);
        assert_eq!(allowed_tools(&def), ["t/ask", "t/image"]);
        assert_eq!(starts(&decide(&def, &[])).len(), 1);

        let mut nodes = vec![idea(json!([{"what": "a {{fox}}", "n": 1}, {"what": "an owl", "n": 2}]))];
        let img = |n: usize, what: &str| {
            ("img".to_owned(), format!("scene#{n}"), json!({"prompt": format!("{what}, oil"), "n": n}))
        };
        assert_eq!(starts(&decide(&def, &nodes)), vec![img(1, "a {{fox}}"), img(2, "an owl")]);

        // each item goes on by itself, with its own picture
        nodes.push(done("img", "scene#2", json!({})));
        let (prompt, image) = (r#"about {"what":"an owl","n":2}"#, json!({"artifact_id": "art_imgscene#2"}));
        let text = ("text".into(), "scene#2".into(), json!({"prompt": prompt, "image": image}));
        assert_eq!(starts(&decide(&def, &nodes)), vec![img(1, "a {{fox}}"), text]);

        nodes.push(done("text", "scene#2", json!({"answer": "two"})));
        nodes.push(done("img", "scene#1", json!({})));
        assert_eq!(starts(&decide(&def, &nodes)).len(), 1);
        nodes.push(done("text", "scene#1", json!({"answer": "one"})));
        let sum = json!({"prompt": r#"All: ["one","two"]"#, "list": ["one", "two"]});
        assert_eq!(starts(&decide(&def, &nodes)), vec![("sum".into(), "".into(), sum)]);
        nodes.push(done("sum", "", json!({})));
        assert_eq!(decide(&def, &nodes).finished, Some(true));

        // one item failed: the others go on, what is below does not start
        nodes.retain(|n| n.step_id != "sum" && (n.step_id != "text" || n.branch != "scene#2"));
        nodes.iter_mut().find(|n| n.step_id == "text").unwrap().run.as_mut().unwrap().status = RunStatus::Failed;
        let d = decide(&def, &nodes);
        assert_eq!((starts(&d).len(), d.finished), (1, None));
        nodes.push(done("text", "scene#2", json!({"answer": "two"})));
        let d = decide(&def, &nodes);
        assert_eq!((d.actions.len(), d.finished), (0, Some(false)));
    }

    #[test]
    fn the_outlook_lists_the_steps_that_have_not_started() {
        // An idea makes a list, every item becomes a picture and an icon, and a letter gathers them.
        let def = of(json!({ "name": "p", "steps": [
            { "id": "idea", "tool_id": "t/ask", "input": { "prompt": "three" } },
            { "id": "scenes", "foreach": "{{idea.list}}", "steps": [
                { "id": "img", "tool_id": "t/draw", "input": { "prompt": "{{item}}", "size": 512 } },
                { "id": "icon", "tool_id": "t/scale", "input": { "image": "{{img.file}}" } }
            ] },
            { "id": "letter", "tool_id": "t/mail", "input": { "text": "done" }, "after": ["scenes"] }
        ] }));
        let steps = |o: &Outlook| -> Vec<(String, Vec<Wait>, bool)> {
            o.steps.iter().map(|s| (s.tool_id.clone(), s.after.clone(), s.open)).collect()
        };
        use Wait::{Run as R, Step as N};
        let tool = |id: &str| id.to_owned();

        let before = outlook(&def, &[]);
        assert!(before.open, "nobody knows the list");
        assert_eq!(
            steps(&before),
            [
                (tool("t/ask"), vec![], false),
                (tool("t/draw"), vec![N(0)], true),
                (tool("t/scale"), vec![N(1), N(0)], true),
                (tool("t/mail"), vec![N(1), N(2), N(0)], false),
            ]
        );
        assert_eq!(before.steps[1].input, json!({ "prompt": null, "size": 512 }).as_object().cloned().unwrap());

        let mut asking = done("idea", "", json!({}));
        asking.run.as_mut().unwrap().status = RunStatus::Running;
        let id = asking.run.as_ref().unwrap().run_id.clone();
        assert_eq!(outlook(&def, &[asking]).steps[0].after, [R(id)]);

        // Two items: the pictures are about to start.
        let mut nodes = vec![done("idea", "", json!({ "list": ["a", "b"] }))];
        let known = outlook(&def, &nodes);
        assert!(!known.open);
        assert_eq!(
            steps(&known),
            [
                (tool("t/draw"), vec![], false),
                (tool("t/scale"), vec![N(0)], false),
                (tool("t/draw"), vec![], false),
                (tool("t/scale"), vec![N(2)], false),
                (tool("t/mail"), vec![N(0), N(1), N(2), N(3)], false),
            ]
        );
        assert_eq!(known.steps[2].input["prompt"], json!("b"));
        nodes.extend(["scenes#1", "scenes#2"].into_iter().flat_map(|b| ["img", "icon"].map(|s| done(s, b, json!({})))));
        assert_eq!(steps(&outlook(&def, &nodes)), [(tool("t/mail"), vec![], false)]);
    }

    #[test]
    fn a_plan_that_has_not_run_leaves_the_outlook_open() {
        let def = checked();
        assert!(outlook(&def, &[]).open);
        let starts = decide(&def, &[]).actions.len();
        assert!(starts > 0 && outlook(&def, &[]).steps.len() >= starts);
    }

    #[test]
    fn foreach_takes_a_list_or_the_lines_of_a_text() {
        let over = |list: Value, input: Value| {
            let def = of(json!({"input": input, "steps": [
                {"id": "x", "foreach": list, "steps": [{"id": "a", "tool_id": "t/a", "input": {"v": "{{item}}"}}]},
                {"id": "end", "tool_id": "t/a", "input": {"all": "{{x.a.answer}}"}}]}));
            validate(&def).unwrap();
            decide(&def, &[])
        };
        let values = |d: Decision| starts(&d).into_iter().map(|(_, _, mut i)| i["v"].take()).collect::<Vec<_>>();
        let file = json!({"upload_id": "u"});
        assert_eq!(values(over(json!([1, "b", file]), json!({}))), [json!(1), json!("b"), file.clone()]);
        let lines = over(json!("{{input.list}}"), json!({"list": "one\n\n  two \n"}));
        assert_eq!(values(lines), [json!("one"), json!("two")]);
        let inside = over(json!(["{{input.a}}!", "{{input.b}}"]), json!({"a": "x", "b": [2]}));
        assert_eq!(values(inside), [json!("x!"), json!([2])]);
        // nothing given is nothing to do, and what is below goes on with an empty list
        for empty in [json!(null), json!([]), json!(" ")] {
            let d = over(json!("{{input.list}}"), json!({ "list": empty }));
            assert_eq!(starts(&d), vec![("end".into(), "".into(), json!({"all": []}))]);
        }
        assert!(refusal(&over(json!("{{input.list}}"), json!({"list": 3}))).contains("needs a list"));
        let mut def = scenes();
        let d = decide(&def, &[idea(json!([{"n": 1}]))]);
        let [Action::Fail { branch, error, .. }] = &d.actions[..] else { panic!("{d:?}") };
        assert_eq!((branch.as_str(), error.as_str()), ("scene#1", "the item has no what"));
        def.steps[1].foreach = Some(json!("{{idea.nothing}}"));
        assert!(refusal(&decide(&def, &[idea(json!([]))])).contains("no nothing"));
    }

    #[test]
    fn foreach_is_limited_before_it_starts() {
        let def = scenes();
        let many = |n: usize| idea(Value::Array(vec![json!({"what": "x", "n": 1}); n]));
        assert_eq!(starts(&decide(&def, &[many(3)])).len(), 3);
        let error = refusal(&decide(&def, &[many(4)]));
        assert!(error.starts_with("scene: 4 items make 8 more steps") && error.contains("max_steps (9)"), "{error}");
        // the refusal is recorded and ends the pipeline
        let refused = Node { step_id: "scene".into(), branch: "".into(), run: None, error: Some(error) };
        let d = decide(&def, &[many(4), refused]);
        assert_eq!((d.actions.len(), d.finished), (0, Some(false)));
        // a list of lists has no steps of its own to count, and still does not grow without a limit
        let inner = json!({"id": "y", "foreach": "{{item}}", "steps": [{"id": "z", "tool_id": "t/z"}]});
        let nested = |size: usize| {
            let list = vec![vec![1; size]; size];
            of(json!({"max_steps": 9, "steps": [{"id": "x", "foreach": list, "steps": [inner]}]}))
        };
        assert_eq!(starts(&decide(&nested(2), &[])).len(), 4);
        let error = refusal(&decide(&nested(10), &[]));
        assert!(error.contains("10 items make 10 more steps"), "{error}");
        // what has started is not left alone, whatever was counted since
        let d = decide(&def, &[many(4), done("img", "scene#1", json!({}))]);
        assert_eq!((starts(&d).len(), d.finished), (4, None));
    }

    #[test]
    fn foreach_holds_plans_and_other_foreach_steps() {
        let def = of(json!({"steps": [
            {"id": "post", "tool_id": "t/post", "template": true, "input": {"text": "{{item}}", "image": "{{img.file}}"}},
            {"id": "x", "foreach": ["fox", "owl"], "steps": [
                {"id": "img", "tool_id": "t/image", "input": {"prompt": "{{item}}"}},
                {"id": "check", "tool_id": "t/ask", "plan": true, "input": {"image": "{{img.file}}"}}]},
            {"id": "all", "tool_id": "t/a", "input": {"seeds": "{{x.img.seed}}"}}]}));
        validate(&def).unwrap();
        let again = json!({"steps": [{"like": "img", "input": {"prompt": "sharp {{item}}"}}, {"like": "post"}]});
        let mut nodes = vec![
            done("img", "x#1", json!({"seed": 1})),
            done("check", "x#1", json!({"steps": []})),
            done("img", "x#2", json!({"seed": 2})),
            done("check", "x#2", again),
        ];
        let next = starts(&decide(&def, &nodes));
        assert_eq!(next, vec![("img".into(), "x#2/@check".into(), json!({"prompt": "sharp owl"}))]);
        nodes.push(done("img", "x#2/@check", json!({"seed": 3})));
        let post = json!({"text": "owl", "image": {"artifact_id": "art_imgx#2/@check"}});
        assert_eq!(starts(&decide(&def, &nodes)), vec![("post".into(), "x#2/@check".into(), post)]);
        nodes.push(done("post", "x#2/@check", json!({})));
        // the picture drawn again is the one that counts
        assert_eq!(starts(&decide(&def, &nodes)), vec![("all".into(), "".into(), json!({"seeds": [1, 3]}))]);

        // a list of lists, started by a plan, over its own list or another one
        let def = of(json!({"steps": [
            {"id": "x", "foreach": [["a", "b"], ["c"]], "template": true, "steps": [
                {"id": "y", "foreach": "{{item}}", "steps": [{"id": "z", "tool_id": "t/z", "input": {"v": "{{item}}"}}]},
                {"id": "end", "tool_id": "t/z", "input": {"v": "{{y.z.n}}"}}]},
            {"id": "plan", "tool_id": "t/ask", "plan": true}]}));
        validate(&def).unwrap();
        let plan = |steps: Value| done("plan", "", json!({ "steps": steps }));
        let next = starts(&decide(&def, &[plan(json!([{"like": "x"}]))]));
        let branches: Vec<_> = next.iter().map(|(_, branch, _)| branch.as_str()).collect();
        assert_eq!(branches, ["@plan/x#1/y#1", "@plan/x#1/y#2", "@plan/x#2/y#1"]);
        let other = plan(json!([{"like": "x", "id": "w", "foreach": [["d"]]}]));
        let d = decide(&def, &[other, done("z", "@plan/w#1/y#1", json!({"n": 5}))]);
        assert_eq!(starts(&d), vec![("end".into(), "@plan/w#1".into(), json!({"v": [5]}))]);
    }

    #[test]
    fn foreach_definitions_are_checked() {
        let cases: [(&str, Value, &str); 15] = [
            ("/1/foreach", json!("{{sum.list}}"), "not an earlier step"),
            ("/1/foreach", json!(3), "takes a list"),
            ("/1/tool_id", json!("t/a"), "has no tool_id"),
            ("/1/plan", json!(true), "has no tool_id"),
            ("/1/steps", json!([]), "no steps to run"),
            ("/0/steps", json!([{"id": "a", "tool_id": "t/a"}]), "go with foreach"),
            ("/1/steps/1/id", json!("img"), "used twice in scene"),
            ("/1/steps/1/id", json!("item"), "cannot be called item"),
            ("/1/steps/0/input", json!({"p": "{{sum.x}}"}), "not an earlier step"),
            ("/2/input", json!({"p": "{{item}}"}), "not an earlier step"),
            ("/2/input", json!({"p": "{{img.answer}}"}), "not an earlier step"),
            ("/2/input", json!({"p": "{{scene.nope.answer}}"}), "no step nope"),
            ("/2/input", json!({"p": "{{scene.text}}"}), "must name a field"),
            ("/2/input", json!({"p": "{{scene.file}}"}), "must name a field"),
            ("/2/input", json!({"p": "{{idea}}"}), "step.field"),
        ];
        for (at, value, why) in cases {
            let mut steps = serde_json::to_value(scenes().steps).unwrap();
            let (parent, field) = at.rsplit_once('/').unwrap();
            steps.pointer_mut(parent).unwrap()[field] = value;
            let e = validate(&of(json!({ "steps": steps }))).unwrap_err();
            assert!(e.contains(why), "{at}: {why}: {e}");
        }
    }

    #[test]
    fn a_plan_inside_of_many_others_copies_the_latest_step_and_the_first_template() {
        let def = CreatePipeline { max_steps: Some(MAX_STEPS), ..checked() };
        let retry =
            |n: usize| json!({"steps": [{"like": "img", "input": {"prompt": format!("fox {n}")}}, {"like": "check"}]});
        let depth = 200;
        let name = |n: usize| vec!["@check"; n].join("/");
        let mut nodes: Vec<_> = (0..depth)
            .flat_map(|n| [done("img", &name(n), json!({})), done("check", &name(n), retry(n + 1))])
            .collect();
        let d = decide(&def, &nodes);
        assert_eq!(starts(&d), vec![("img".into(), name(depth), json!({"prompt": format!("fox {depth}")}))]);

        nodes.push(done("img", &name(depth), json!({})));
        nodes.push(done("check", &name(depth), json!({"steps": [{"like": "img"}, {"like": "post"}]})));
        let d = decide(&def, &nodes);
        assert_eq!(starts(&d), vec![("img".into(), name(depth + 1), json!({"prompt": format!("fox {depth}")}))]);
        nodes.push(done("img", &name(depth + 1), json!({})));
        assert_eq!(starts(&decide(&def, &nodes))[0].0, "post");
    }

    #[test]
    fn plans_are_limited() {
        let def = checked();
        let img = done("img", "", json!({}));
        let refused = |result: Value| {
            let d = decide(&def, &[img.clone(), done("check", "", result)]);
            match &d.actions[..] {
                [Action::PlanRefused { error, .. }] => error.clone(),
                other => panic!("not refused: {other:?}"),
            }
        };
        assert!(refused(json!({"steps": [{"id": "x", "tool_id": "t/other"}]})).contains("not allowed"));
        assert!(
            refused(json!({"steps": [{"id": "x", "tool_id": "t/edit", "input": {"a": "{{nope.file}}"}}]}))
                .contains("nope")
        );
        assert!(refused(json!({"steps": [{"like": "img"}, {"like": "img"}]})).contains("twice"));
        assert!(refused(json!({"steps": "run more"})).contains("not valid"));
        let many: Vec<_> = (0..5).map(|i| json!({"id": format!("s{i}"), "tool_id": "t/edit"})).collect();
        assert!(refused(json!({ "steps": many })).contains("max_steps"));
        // a refused plan counts as a failure once it is recorded
        let mut check = done("check", "", json!({"steps": "x"}));
        check.error = Some("refused".into());
        assert_eq!(decide(&def, &[img, check]).finished, Some(false));
    }

    #[test]
    fn definitions_are_checked() {
        let bad = |steps: Vec<PipelineStep>| validate(&CreatePipeline { steps, ..Default::default() }).unwrap_err();
        assert!(bad(vec![]).contains("no steps"));
        assert!(bad(vec![step("Bad", "t/a", json!({}))]).contains("lowercase"));
        assert!(
            bad(vec![step("a", "t/a", json!({"p": "{{b.answer}}"})), step("b", "t/a", json!({}))]).contains("earlier")
        );
        assert!(bad(vec![step("a", "t/a", json!({"p": "{{a}}"}))]).contains("step.field"));
        assert!(bad(vec![step("a", "t/a", json!({"p": "{{a.x"}))]).contains("unclosed"));
        assert!(bad(vec![step("a", "t/a", json!({})), step("a", "t/a", json!({}))]).contains("twice"));
        let mut after = step("b", "t/a", json!({}));
        after.after = vec!["zzz".into()];
        assert!(bad(vec![step("a", "t/a", json!({})), after]).contains("zzz"));
        let def = CreatePipeline { steps: vec![step("a", "t/a", json!({}))], max_steps: Some(0), ..Default::default() };
        assert!(validate(&def).unwrap_err().contains("max_steps"));
        // a file reference inside text cannot become a file
        let def = CreatePipeline {
            steps: vec![step("a", "t/a", json!({})), step("b", "t/a", json!({"p": "see {{a.file}}"}))],
            ..Default::default()
        };
        let d = decide(&def, &[done("a", "", json!({}))]);
        assert!(matches!(&d.actions[..], [Action::Fail { error, .. }] if error.contains("whole value")));
    }
}
