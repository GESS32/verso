//! Drafts of pipelines (docs/tools.md, pipelines): what is wrong with one before it is started, and the tools a
//! model may build one of. Starting reports the first mistake and leaves the rest to the moment a step runs; a draft
//! is told everything at once, because a model corrects it by the list and a person must not start a broken one.

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use verso_api::manifest::{self, Executor, Field, FieldType, Manifest, check_fields, check_form, file_values};
use verso_api::{CreatePipeline, DraftCheck, DraftProblem, DraftTool, PipelineDraft, PipelineStep};

use crate::pipeline::{self, INPUT, ITEM, Ref, Step, refs};
use crate::{App, llm, station, tools};

/// A draft is made by hand or by a model: nobody writes more steps than this.
const MAX_DRAFT_STEPS: usize = 100;

/// A tool of a draft, or why it cannot be used.
type Tools = HashMap<String, Result<Manifest, String>>;

/// What the references of a step may stand for.
#[derive(Clone, Copy)]
struct Scope<'a> {
    form: &'a [Field],
    /// The steps before this one.
    before: &'a [Step],
    tools: &'a Tools,
    /// The type of `{{item}}`, if it is known.
    item: Option<FieldType>,
}

/// Check a draft against `active`, the tools the caller may use in it.
pub async fn check(app: &App, active: Vec<Manifest>, draft: &PipelineDraft, prefers: &[String]) -> DraftCheck {
    let ids = pipeline::allowed_tools(&definition(draft));
    let mut active: HashMap<String, Manifest> = active.into_iter().map(|m| (m.id.clone(), m)).collect();
    let mut known: Tools = HashMap::new();
    for id in &ids {
        let tool = match active.remove(id) {
            None => Err(format!("the tool {id} is not available")),
            Some(m) => match tools::unavailable_reason(app, &m).await {
                Some(reason) => Err(format!("the tool {id} is not available: {reason}")),
                None => Ok(m),
            },
        };
        known.insert(id.clone(), tool);
    }
    let problems = problems(draft, &known);
    let used = ids.iter().filter_map(|id| known.get(id)?.as_ref().ok());
    let (mut titles, mut engines) = (vec![], vec![]);
    for tool in used {
        let mut title = tool.title.clone();
        station::name_for(&mut title, &tool.titles, prefers);
        titles.push(DraftTool { tool_id: tool.id.clone(), title });
        if let Some(engine) = tool.needs_engine().map(str::to_owned)
            && !engines.contains(&engine)
        {
            engines.push(engine);
        }
    }
    let station = if engines.is_empty() { None } else { station::status(app).await.ok() };
    let chat_unavailable = station.as_ref().is_some_and(|now| {
        engines.iter().any(|name| {
            let engine = llm::engine_of(Some(now), name).map(|e| e.engine_id.as_str());
            llm::chat_unavailable(now, engine)
        })
    });
    DraftCheck {
        valid: problems.is_empty(),
        problems,
        input_schema: manifest::schema(&draft.input),
        tools: titles,
        engines,
        chat_unavailable,
    }
}

fn definition(draft: &PipelineDraft) -> CreatePipeline {
    CreatePipeline {
        name: draft.name.clone(),
        input: Some(Map::new()),
        steps: draft.steps.clone(),
        tools: draft.tools.clone(),
        max_steps: draft.max_steps,
        ..Default::default()
    }
}

fn count(steps: &[PipelineStep]) -> usize {
    steps.iter().map(|s| 1 + count(&s.steps)).sum()
}

/// Everything wrong with the draft, in the order of its steps.
fn problems(draft: &PipelineDraft, tools: &Tools) -> Vec<DraftProblem> {
    let mut found = vec![];
    let mut whole = |message: String| found.push(DraftProblem { step: None, field: None, message });
    if count(&draft.steps) > MAX_DRAFT_STEPS {
        whole(format!("a draft has at most {MAX_DRAFT_STEPS} steps"));
        return found;
    }
    if let Err(e) = check_form(&draft.input) {
        whole(e);
    }
    for id in &draft.tools {
        if let Some(Err(reason)) = tools.get(id) {
            whole(reason.clone());
        }
    }
    let def = definition(draft);
    // The steps that are good so far: what a reference may stand for.
    let mut before: Vec<Step> = vec![];
    for (given, step) in draft.steps.iter().zip(pipeline::each_step(&def)) {
        match step {
            Ok(step) => {
                check_step(&step, Scope { form: &draft.input, before: &before, tools, item: None }, &mut found);
                before.push(step);
            }
            Err(message) => {
                let step = given.id.clone().or_else(|| given.like.clone());
                found.push(DraftProblem { step, field: None, message });
            }
        }
    }
    // What is wrong with the whole only when every step is right by itself: max_steps, nothing to run.
    if found.is_empty()
        && let Err(message) = pipeline::validate(&def)
    {
        found.push(DraftProblem { step: None, field: None, message });
    }
    found
}

/// What is wrong with a step and with the steps inside of it.
fn check_step(step: &Step, scope: Scope, found: &mut Vec<DraftProblem>) {
    let mut tell = |field: Option<&str>, message: String| {
        let message = format!("step {}: {message}", step.id);
        found.push(DraftProblem { step: Some(step.id.clone()), field: field.map(Into::into), message });
    };
    if let Some(each) = &step.each {
        let item = check_list(&each.list, scope).unwrap_or_else(|e| {
            tell(Some("foreach"), format!("foreach: {e}"));
            None
        });
        let mut before = scope.before.to_vec();
        for inner in &each.steps {
            check_step(inner, Scope { before: &before, item, ..scope }, found);
            before.push(Step::clone(inner));
        }
        return;
    }
    match scope.tools.get(&step.tool_id) {
        Some(Ok(tool)) => {
            for (field, message) in step_problems(step, tool, scope) {
                tell(Some(&field), format!("{field}: {message}"));
            }
        }
        Some(Err(reason)) => tell(None, reason.clone()),
        None => tell(None, format!("the tool {} is not available", step.tool_id)),
    }
}

/// The list of a `foreach`: what it refers to may be a list or a text. The type of its items, if they are files.
fn check_list(list: &Value, scope: Scope) -> Result<Option<FieldType>, String> {
    let mut item = None;
    for text in file_values(list).iter().filter_map(Value::as_str) {
        for (_, r) in refs(text)? {
            match kind_of(&r, scope)? {
                None | Some(FieldType::String) => {}
                Some(FieldType::Files) if list.is_string() => item = Some(FieldType::File),
                Some(FieldType::File) if list.is_array() => item = Some(FieldType::File),
                Some(kind) => {
                    return Err(format!("{{{{{}.{}}}}} is {}, not a list", r.step, r.path.join("."), a(kind)));
                }
            }
        }
    }
    Ok(item)
}

/// The wrong fields of a step and what is wrong with each.
fn step_problems(step: &Step, tool: &Manifest, scope: Scope) -> Vec<(String, String)> {
    let mut out = vec![];
    for (name, value) in &step.input {
        let wrong = match tool.input.iter().find(|f| f.name == *name) {
            None => {
                let has = tool.input.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ");
                Err(format!("{} has no such input; it has: {has}", tool.id))
            }
            Some(field) => check_value(field, value, scope),
        };
        out.extend(wrong.err().map(|e| (name.clone(), e)));
    }
    // A plan fills in what a template leaves out.
    for field in tool.input.iter().filter(|f| f.required && f.default.is_none() && !step.template) {
        if !step.input.contains_key(&field.name) {
            out.push((field.name.clone(), format!("{} needs it", tool.id)));
        }
    }
    out
}

fn check_value(field: &Field, value: &Value, scope: Scope) -> Result<(), String> {
    // Every place of the list is a file or a list of files.
    if let (FieldType::Files, Value::Array(places)) = (field.kind, value) {
        return places.iter().try_for_each(|place| check_value(field, place, scope));
    }
    let text = value.as_str().unwrap_or_default();
    let found = refs(text)?;
    if let [(range, r)] = found.as_slice()
        && *range == (0..text.len())
    {
        let kind = kind_of(r, scope)?;
        return match (kind, field.kind) {
            (None, FieldType::File | FieldType::Files) if r.step == ITEM => {
                Err("an item of the list is not a file: a file comes from a step, {{step.file}}".into())
            }
            // What a result field holds is known only when the step has run.
            (None, FieldType::File | FieldType::Files) => {
                Err(format!("a file is needed here: {{{{{}.file}}}}", r.step))
            }
            (Some(FieldType::File), FieldType::Files) => Ok(()),
            (None, _) => Ok(()),
            (Some(given), wanted) if given == wanted => Ok(()),
            (Some(FieldType::Integer), FieldType::Number) => Ok(()),
            (Some(given), wanted) => Err(format!(
                "{{{{{}.{}}}}} is {}, and the field takes {}",
                r.step,
                r.path.join("."),
                a(given),
                a(wanted)
            )),
        };
    }
    for (_, r) in &found {
        if kind_of(r, scope)?.is_some_and(FieldType::is_file) {
            return Err(format!("{{{{{}.{}}}}} is a file: it cannot stand inside a text", r.step, r.path.join(".")));
        }
    }
    if !found.is_empty() {
        return match field.kind {
            FieldType::String => Ok(()),
            kind => Err(format!("a text with a reference inside is not {}", a(kind))),
        };
    }
    if field.kind.is_file() {
        return Err(format!(
            "a file comes from an earlier step, {{{{step.file}}}}, or from an input of the pipeline of type {}, \
             {{{{input.name}}}}",
            if field.kind == FieldType::Files { "file or files" } else { "file" }
        ));
    }
    let one = Field { required: false, ..field.clone() };
    let checked = check_fields(std::slice::from_ref(&one), &json!({ &field.name: value }));
    // The name of the field is told by the caller.
    let prefix = format!("{}: ", field.name);
    checked.map(drop).map_err(|e| e.strip_prefix(&prefix).unwrap_or(&e).to_owned())
}

/// The type of what a reference stands for; `None` is a field of a result, which has no declared type.
fn kind_of(r: &Ref, scope: Scope) -> Result<Option<FieldType>, String> {
    let Scope { form, before, tools, item } = scope;
    if r.step == INPUT {
        let own = form.iter().find(|f| f.name == r.path[0]);
        return match own {
            Some(field) if r.path.len() == 1 => Ok(Some(field.kind)),
            _ => Err(format!("the pipeline has no input {}: declare it in input", r.path.join("."))),
        };
    }
    // The item of a list: often only the step that made the list knows what it is.
    if r.step == ITEM {
        return Ok(item.filter(|_| r.path.is_empty()));
    }
    if r.path == ["file"] {
        return Ok(Some(FieldType::File));
    }
    // An unknown step or tool is told as the mistake of that step.
    let Some(step) = before.iter().rev().find(|s| s.id == r.step && !s.template) else { return Ok(None) };
    if let Some(each) = &step.each {
        // The field of a step inside, for every item. A step a plan adds is not known here.
        let Some(inner) = each.steps.iter().find(|s| s.id == r.path[0]) else { return Ok(None) };
        if r.path.len() < 2 {
            return Err(format!(
                "{{{{{}.{}}}}} names a step inside, and one of its fields is needed",
                r.step, inner.id
            ));
        }
        let one = Ref { step: &inner.id, path: r.path[1..].to_vec() };
        let inside: Vec<Step> = each.steps.iter().map(|s| Step { template: false, ..Step::clone(s) }).collect();
        // A list of what one item gives.
        let kind = kind_of(&one, Scope { before: &inside, item: None, ..scope })?;
        return Ok(kind.filter(|kind| *kind == FieldType::File).map(|_| FieldType::Files));
    }
    let Some(Ok(tool)) = tools.get(&step.tool_id) else { return Ok(None) };
    let known = result_fields(tool);
    let asked_for_json = match &tool.executor {
        // The answer is JSON of the model's own then: its fields are what the prompt asks for.
        Executor::Chat { json: Some(json), .. } => step.input.get(json) == Some(&Value::Bool(true)),
        _ => false,
    };
    if asked_for_json || step.plan || known.contains_key(r.path[0]) {
        return Ok(None);
    }
    let has = known.keys().cloned().collect::<Vec<_>>().join(", ");
    Err(match has.as_str() {
        "" => format!("step {} gives no {}: {} gives only a file, {{{{{}.file}}}}", r.step, r.path[0], tool.id, r.step),
        _ => format!("step {} gives no {}; {} gives: {has}, file", r.step, r.path[0], tool.id),
    })
}

/// The fields of a tool's result a step may refer to. The answer of a chat tool is the server's own.
fn result_fields(tool: &Manifest) -> Map<String, Value> {
    let mut out: Map<String, Value> = tool.output.result.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    if matches!(tool.executor, Executor::Chat { .. }) {
        out.entry("answer").or_insert_with(|| json!("The model's answer as text"));
    }
    out
}

fn kind_name(kind: FieldType) -> &'static str {
    match kind {
        FieldType::String => "string",
        FieldType::Integer => "integer",
        FieldType::Number => "number",
        FieldType::Boolean => "boolean",
        FieldType::File => "file",
        FieldType::Files => "list of files",
        FieldType::Path => "path",
    }
}

fn a(kind: FieldType) -> String {
    let name = kind_name(kind);
    format!("{} {name}", if name.starts_with('i') { "an" } else { "a" })
}

/// A tool in the list a model picks steps from: what it does and what it gives. The inputs are asked for by id, so
/// that forty tools do not fill the context.
pub fn brief(tool: &Manifest) -> Value {
    let mut gives: Vec<String> = result_fields(tool).keys().cloned().collect();
    if makes_file(tool) {
        gives.push("file".into());
    }
    json!({ "tool_id": tool.id, "does": llm::shorten(&tool.summary, 140), "gives": gives })
}

/// One tool in full: its inputs, its result fields and the kind of its files.
pub fn full(tool: &Manifest) -> Value {
    let omitted = tool.llm.as_ref().map(|llm| llm.omit.as_slice()).unwrap_or_default();
    let input: Map<String, Value> = tool
        .input
        .iter()
        .filter(|f| !omitted.contains(&f.name))
        .map(|f| {
            let mut line = match &f.options {
                Some(options) => format!("one of {}", options.join(", ")),
                None => kind_name(f.kind).to_owned(),
            };
            if f.required && f.default.is_none() {
                line.push_str(", required");
            }
            if let Some(default) = &f.default {
                line.push_str(&format!(", {default} by default"));
            }
            if let Some(about) = f.description.as_ref().or(f.title.as_ref()) {
                line.push_str(&format!(": {}", llm::shorten(about, 160)));
            }
            (f.name.clone(), json!(line))
        })
        .collect();
    let mut out = json!({ "tool_id": tool.id, "does": tool.summary, "input": input });
    let result = result_fields(tool);
    if !result.is_empty() {
        out["result"] = Value::Object(result);
    }
    if makes_file(tool) {
        out["file"] = json!(tool.output.media_types.join(", "));
    }
    out
}

fn makes_file(tool: &Manifest) -> bool {
    !tool.output.media_types.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(id: &str, input: Value, output: Value, executor: Value) -> (String, Result<Manifest, String>) {
        let text = json!({
            "schema_version": 1, "id": id, "version": "1.0.0", "title": "T", "summary": "Does it.",
            "input": input, "output": output, "executor": executor
        });
        (id.to_owned(), Ok(Manifest::parse(&text.to_string()).unwrap()))
    }

    fn known() -> Tools {
        let program = json!({ "type": "process", "command": "true" });
        HashMap::from([
            tool(
                "t/ask",
                json!([{ "name": "prompt", "type": "string", "required": true }, { "name": "image", "type": "file" },
                       { "name": "json", "type": "boolean" }]),
                json!({ "media_types": ["text/plain"] }),
                json!({ "type": "chat", "prompt": "prompt", "files": ["image"], "json": "json" }),
            ),
            tool(
                "t/draw",
                json!([{ "name": "prompt", "type": "string", "required": true },
                       { "name": "width", "type": "integer", "minimum": 64, "default": 512 },
                       { "name": "style", "type": "string", "enum": ["ink", "oil"] }]),
                json!({ "media_types": ["image/png"] }),
                program.clone(),
            ),
            tool(
                "t/join",
                json!([{ "name": "clips", "type": "files", "required": true }]),
                json!({ "media_types": ["video/mp4"] }),
                program.clone(),
            ),
            tool("t/search", json!([]), json!({ "result": { "results": "Pages" } }), program),
            ("t/off".to_owned(), Err("the tool t/off is not available: no ffmpeg".to_owned())),
        ])
    }

    fn told(draft: Value) -> Vec<String> {
        let draft: PipelineDraft = serde_json::from_value(draft).unwrap();
        problems(&draft, &known()).into_iter().map(|p| p.message).collect()
    }

    #[test]
    fn a_good_draft_has_no_problems() {
        let draft = json!({
            "name": "Picture and post",
            "input": [{ "name": "topic", "type": "string", "required": true }, { "name": "width", "type": "integer" },
                      { "name": "photo", "type": "file" }],
            "steps": [
                { "id": "find", "tool_id": "t/search" },
                { "id": "idea", "tool_id": "t/ask", "input": { "prompt": "{{input.topic}}: {{find.results}}" } },
                { "id": "img", "tool_id": "t/draw", "input": { "prompt": "{{idea.answer}}", "width": "{{input.width}}" } },
                { "id": "post", "tool_id": "t/ask", "input": { "prompt": "A post", "image": "{{img.file}}", "json": true } },
                { "id": "own", "tool_id": "t/ask", "input": { "prompt": "{{post.title}}", "image": "{{input.photo}}" } },
            ]
        });
        assert_eq!(told(draft), Vec::<String>::new());
    }

    #[test]
    fn every_mistake_is_told_at_once_and_where_it_is() {
        let draft = json!({
            "input": [{ "name": "topic", "type": "string" }],
            "steps": [
                { "id": "idea", "tool_id": "t/ask", "input": { "promt": "x" } },
                { "id": "img", "tool_id": "t/draw",
                  "input": { "prompt": "{{idea.text}}", "width": "{{input.topic}}", "style": "chalk" } },
                { "id": "bad", "tool_id": "t/draw", "input": { "prompt": "{{later.answer}}" } },
                { "id": "post", "tool_id": "t/ask",
                  "input": { "prompt": "about {{img.file}}", "image": { "upload_id": "attachment:1" } } },
                { "id": "last", "tool_id": "t/ask", "input": { "prompt": "{{bad.url}} {{input.theme}}", "image": "{{idea.answer}}" } },
                { "id": "off", "tool_id": "t/off" },
            ]
        });
        let told = told(draft);
        let expected = [
            "step idea: promt: t/ask has no such input; it has: prompt, image, json",
            "step idea: prompt: t/ask needs it",
            "step img: prompt: step idea gives no text; t/ask gives: answer, file",
            "step img: width: {{input.topic}} is a string, and the field takes an integer",
            "step img: style: must be one of: ink, oil",
            "step bad refers to later, which is not an earlier step",
            "step post: prompt: {{img.file}} is a file: it cannot stand inside a text",
            "step post: image: a file comes from an earlier step",
            "step last: prompt: the pipeline has no input theme",
            "step last: image: a file is needed here: {{idea.file}}",
            "step off: the tool t/off is not available: no ffmpeg",
        ];
        assert_eq!(told.len(), expected.len(), "{told:#?}");
        for (told, expected) in told.iter().zip(expected) {
            assert!(told.starts_with(expected), "{told}\n{expected}");
        }
    }

    #[test]
    fn foreach_is_checked_with_the_steps_inside_of_it() {
        let draft = |list: &str, image: &str, below: &str| {
            json!({ "input": [{ "name": "topics", "type": "string" }, { "name": "n", "type": "integer" }], "steps": [
                { "id": "idea", "tool_id": "t/ask", "input": { "prompt": "scenes", "json": true } },
                { "id": "scene", "foreach": list, "steps": [
                    { "id": "img", "tool_id": "t/draw", "input": { "prompt": "{{item.what}}", "width": "{{item.w}}" } },
                    { "id": "text", "tool_id": "t/ask", "input": { "prompt": "about {{item}}", "image": image } }] },
                { "id": "sum", "tool_id": "t/ask", "input": { "prompt": below } }] })
        };
        for list in ["{{idea.list}}", "{{input.topics}}"] {
            assert_eq!(told(draft(list, "{{img.file}}", "{{scene.text.answer}}")), Vec::<String>::new());
        }
        assert_eq!(
            told(draft("{{input.n}}", "{{item}}", "{{scene.text.words}}")),
            [
                "step scene: foreach: {{input.n}} is an integer, not a list",
                "step text: image: an item of the list is not a file: a file comes from a step, {{step.file}}",
                "step sum: prompt: step text gives no words; t/ask gives: answer, file",
            ]
        );
        // Files: a list of them from the form or from the steps inside, and one of them as the item.
        let files = |list: &str, clips: Value, image: &str| {
            json!({ "input": [{ "name": "photos", "type": "files" }, { "name": "intro", "type": "file" }], "steps": [
                { "id": "scene", "foreach": list, "steps": [
                    { "id": "img", "tool_id": "t/ask", "input": { "prompt": "x", "image": "{{item}}" } }] },
                { "id": "all", "tool_id": "t/join", "input": { "clips": clips } },
                { "id": "one", "tool_id": "t/ask", "input": { "prompt": "x", "image": image } }] })
        };
        for clips in
            [json!("{{scene.img.file}}"), json!("{{input.intro}}"), json!(["{{input.intro}}", "{{input.photos}}"])]
        {
            assert_eq!(told(files("{{input.photos}}", clips, "{{input.intro}}")), Vec::<String>::new());
        }
        assert_eq!(
            told(files("{{input.intro}}", json!(["{{input.photos}}", 1]), "{{scene.img.file}}")),
            [
                "step scene: foreach: {{input.intro}} is a file, not a list",
                "step img: image: an item of the list is not a file: a file comes from a step, {{step.file}}",
                "step all: clips: a file comes from an earlier step, {{step.file}}, or from an input of the pipeline of \
                 type file or files, {{input.name}}",
                "step one: image: {{scene.img.file}} is a list of files, and the field takes a file",
            ]
        );
        // a wrong step inside does not make the ones below wrong
        let mut wrong = draft("{{idea.list}}", "{{img.file}}", "{{scene.text.answer}} {{input.none}}");
        wrong["steps"][1]["steps"][0]["input"]["prompt"] = json!("{{sum.answer}}");
        assert_eq!(
            told(wrong),
            [
                "step img refers to sum, which is not an earlier step",
                "step sum: prompt: the pipeline has no input none: declare it in input",
            ]
        );
    }

    /// Nothing checks a template before this: a plan may add what it refers to.
    #[test]
    fn a_template_that_names_a_step_without_a_field_is_told() {
        let draft = json!({ "steps": [
            { "id": "scene", "foreach": ["a"], "steps": [
                { "id": "img", "tool_id": "t/draw", "input": { "prompt": "{{item}}" } }] },
            { "id": "say", "tool_id": "t/ask", "template": true, "input": { "prompt": "{{scene.img}}" } },
        ] });
        assert_eq!(
            told(draft),
            ["step say: prompt: {{scene.img}} names a step inside, and one of its fields is needed"]
        );
    }

    #[test]
    fn a_result_a_tool_does_not_describe_is_refused() {
        let steps = |field: &str| {
            json!({ "steps": [{ "id": "img", "tool_id": "t/draw", "input": { "prompt": "a" } },
                              { "id": "say", "tool_id": "t/ask", "input": { "prompt": field } }] })
        };
        assert_eq!(
            told(steps("{{img.url}}")),
            ["step say: prompt: step img gives no url: t/draw gives only a file, {{img.file}}"]
        );
        assert_eq!(told(json!({ "steps": [] })), ["the pipeline has no steps to run"]);
        assert!(
            told(json!({ "input": [{ "name": "a", "type": "path" }], "steps": [] }))[0].contains("a path is a setting")
        );
    }

    #[test]
    fn a_tool_is_told_in_two_sizes() {
        let tools = known();
        let ask = tools["t/ask"].as_ref().unwrap();
        assert_eq!(brief(ask), json!({ "tool_id": "t/ask", "does": "Does it.", "gives": ["answer", "file"] }));
        let draw = full(tools["t/draw"].as_ref().unwrap());
        assert_eq!(draw["input"]["prompt"], json!("string, required"));
        assert_eq!(draw["input"]["width"], json!("integer, 512 by default"));
        assert_eq!(draw["input"]["style"], json!("one of ink, oil"));
        assert_eq!((draw.get("result"), &draw["file"]), (None, &json!("image/png")));
    }
}
