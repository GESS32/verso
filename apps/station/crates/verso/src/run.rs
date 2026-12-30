//! `verso run` and `verso pipelines run`: one command from the fields to the files here. The same steps are separate
//! commands under `verso runs` (create, wait, download) and `verso pipelines` (start, wait, download).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};
use verso_api::{Artifact, CreateRun, Pipeline, PipelineStatus, Run, RunStatus, Tool};

use crate::client::Client;
use crate::{
    Failure, TaskArgs, check_fields, create_directory, download, fields, is_file, is_file_list, needs_consent, next,
    own_name, parse_duration, parse_file, pipeline_failure, pipeline_pending, pipeline_text, print, read_input,
    run_failure, run_pending, send_files, split_tool, template, wait, wants_directory, with_files,
};

#[derive(clap::Args)]
pub struct RunArgs {
    #[command(flatten)]
    task: TaskArgs,
    /// Fields of the tool, as `tools view TOOL_ID` lists them; for a file field the value is a path here
    #[arg(value_name = "FIELD=VALUE", value_parser = parse_field)]
    fields: Vec<(String, String)>,
    /// Where the results go. A directory, created if missing: they keep their names, and a name already taken there gets
    /// a number, cat-2.png. Or a file name with an extension, cat.png, which must not exist yet; a result of another
    /// type keeps its own extension. A slash at the end always means a directory
    #[arg(long, short = 'o', alias = "output-dir", value_name = "DIR|FILE", default_value = ".")]
    output: PathBuf,
    /// For example 30s, 2m30s or 2h. The run continues on the station after a timeout
    #[arg(long, value_parser = parse_duration)]
    timeout: Option<Duration>,
    /// Let the run stop other work on the station, which may be the user's, to start the engine its tool needs
    /// (station.control). Ask the user first. Without it the command exits with code 3 when that is needed
    #[arg(long)]
    allow_engine_switch: bool,
}

#[derive(clap::Args)]
pub struct PipelineArgs {
    /// One of `pipelines templates`
    template_id: String,
    /// Fields of the pipeline, as `pipelines templates TEMPLATE_ID` lists them; for a file field the value is a path here
    #[arg(value_name = "FIELD=VALUE", value_parser = parse_field)]
    fields: Vec<(String, String)>,
    /// Fields that are not files, as a JSON object from a file, or from stdin with "-" (read until it closes, EOF)
    #[arg(long, value_name = "FILE")]
    input: Option<PathBuf>,
    /// A file field: upload the file and pass it as this field, repeatable
    #[arg(long = "file", value_name = "FIELD=PATH", value_parser = parse_file)]
    files: Vec<(String, PathBuf)>,
    #[command(flatten)]
    output: StepFiles,
    /// For example 30s, 2m30s or 2h. The pipeline continues on the station after a timeout
    #[arg(long, value_parser = parse_duration)]
    timeout: Option<Duration>,
    /// Let the steps stop other work on the station, which may be the user's, to start their engines
    /// (station.control). Ask the user first. Without it the command exits with code 3 when that is needed; a pipeline
    /// with several engines always needs it
    #[arg(long)]
    allow_engine_switch: bool,
    /// Repeating the same command with the same key does not create a duplicate, as in `runs create`
    #[arg(long)]
    idempotency_key: Option<String>,
}

/// Where the files of a pipeline go.
#[derive(clap::Args)]
pub struct StepFiles {
    /// The directory for the results, created if missing; the files of each step go into a directory of its name. A
    /// name already taken there gets a number: cat-2.png
    #[arg(long, short = 'o', default_value = ".")]
    output_dir: PathBuf,
    /// Only the files of this step; repeatable. The beginning of a name takes every such step: dub is dub-en and dub-de,
    /// unless there is a step dub. Without it, the files of every step, also what they passed on
    #[arg(long = "step", value_name = "STEP")]
    steps: Vec<String>,
}

fn parse_field(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((name, value)) if !name.is_empty() => Ok((name.into(), value.into())),
        _ => Err("expected FIELD=VALUE, such as prompt=\"a red fox\"".into()),
    }
}

/// Splits FIELD=VALUE by the schema of the tool: values of their types into `input`, paths into `files`.
fn sort_fields(
    id: &str,
    schema: &Value,
    given: Vec<(String, String)>,
    input: &mut Map<String, Value>,
    files: &mut Vec<(String, PathBuf)>,
) -> Result<(), Failure> {
    let known = fields(schema);
    let invalid = |text: String| Failure::usage(text).with_code("invalid_input");
    for (name, text) in given {
        let Some((_, field)) = known.iter().find(|(n, _)| *n == name) else {
            let names: Vec<_> = known.iter().map(|(n, _)| *n).collect();
            return Err(invalid(format!("{id} has no field {name}; its fields: {}", names.join(", "))));
        };
        let again = files.iter().any(|(n, _)| *n == name) && !is_file_list(field);
        if input.contains_key(&name) || again {
            return Err(Failure::usage(format!("field is set twice: {name}")));
        }
        if is_file(field) {
            files.push((name, text.into()));
            continue;
        }
        let value = match field["type"].as_str() {
            Some(kind @ ("integer" | "number" | "boolean" | "array" | "object")) => serde_json::from_str(&text)
                .map_err(|_| invalid(format!("{name}={text}: this field is of type {kind}")))?,
            _ => Value::String(text),
        };
        input.insert(name, value);
    }
    Ok(())
}

/// The path itself, or with a number before the extension when it is taken: a finished run is not lost over a name.
fn free_path(path: PathBuf) -> PathBuf {
    let taken = |p: &Path| p.symlink_metadata().is_ok();
    if !taken(&path) {
        return path;
    }
    let part = |s: Option<&std::ffi::OsStr>| s.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, ext) = (part(path.file_stem()), part(path.extension()));
    let ext = if ext.is_empty() { ext } else { format!(".{ext}") };
    (2..).map(|n| path.with_file_name(format!("{stem}-{n}{ext}"))).find(|p| !taken(p)).unwrap_or(path)
}

/// Where `verso run` puts the files.
#[derive(Debug, PartialEq)]
enum Target {
    /// They keep their own names here.
    Directory(PathBuf),
    /// They are named after this file.
    File(PathBuf),
}

impl Target {
    /// `artifacts download --output` takes any new path for a file. Here most tools make files whose names are not
    /// known before, so a new path is a directory unless it has an extension.
    fn new(output: PathBuf) -> Self {
        match wants_directory(&output) || output.extension().is_none() {
            true => Target::Directory(output),
            false => Target::File(output),
        }
    }

    /// Before the work: a taken name or a directory that cannot be made would otherwise show only after the whole run.
    fn prepare(&self) -> Result<(), Failure> {
        match self {
            Target::Directory(dir) => create_directory(dir),
            Target::File(path) if path.symlink_metadata().is_ok() => Err(Failure::usage(format!(
                "{} already exists: name another file or a directory in -o",
                path.display()
            ))),
            Target::File(path) => match path.parent() {
                Some(dir) if !dir.as_os_str().is_empty() => create_directory(dir),
                _ => Ok(()),
            },
        }
    }

    /// The path of a file whose own name is `name`. Its extension stays: a WAV is not an MP3 because of its name.
    fn path(&self, name: &Path) -> PathBuf {
        match self {
            Target::Directory(dir) => dir.join(name),
            Target::File(path) => match (name.extension(), path.extension()) {
                (Some(own), Some(asked)) if !own.eq_ignore_ascii_case(asked) => path.with_extension(own),
                _ => path.clone(),
            },
        }
    }
}

/// What a run without files has to say: the text itself when that is all there is, else the result as JSON.
fn result_text(result: Option<&Value>) -> String {
    match result {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(map)) if map.len() == 1 && map.values().all(Value::is_string) => {
            map.values().filter_map(Value::as_str).collect()
        }
        Some(other) => other.to_string(),
    }
}

/// The input and the files of a command, checked by the schema before anything is sent: a wrong field would otherwise
/// show only after a long upload.
async fn checked(
    id: &str,
    schema: &Value,
    input: Option<PathBuf>,
    given: Vec<(String, String)>,
    mut files: Vec<(String, PathBuf)>,
) -> Result<(Value, Vec<(String, PathBuf)>), Failure> {
    let Value::Object(mut input) = read_input(input).await? else {
        return Err(Failure::usage("--input must contain a JSON object"));
    };
    sort_fields(id, schema, given, &mut input, &mut files)?;
    if let Some((field, _)) = files.iter().find(|(field, _)| input.contains_key(field)) {
        return Err(Failure::usage(format!("field is set twice: {field}")));
    }
    check_fields(id, schema, &input, &files)?;
    Ok((Value::Object(input), files))
}

/// Downloads the files to the target; returns what was saved, for JSON and for the list of paths.
async fn save(client: &Client, artifacts: &[Artifact], to: &Target) -> Result<Vec<Value>, Failure> {
    let mut saved = vec![];
    for a in artifacts {
        let path = free_path(to.path(&own_name(a)));
        let size = download(client, &a.artifact_id, &path, false, Some(a.size)).await?;
        saved.push(json!({ "artifact_id": a.artifact_id, "output": path, "size": size }));
    }
    Ok(saved)
}

fn paths(saved: &[Value]) -> Vec<String> {
    saved.iter().filter_map(|f| f["output"].as_str()).map(str::to_owned).collect()
}

/// The directory of a step: its name, and in a `foreach` the number of the item too, `img-2`.
fn step_directory(node: &verso_api::PipelineNode) -> String {
    let numbers = node.branch.split('/').filter_map(|part| part.split_once('#')).map(|(_, n)| format!("-{n}"));
    let name = Path::new(&node.step_id).file_name().unwrap_or_default().to_string_lossy();
    // The name comes from the server: a branch adds digits only.
    name.into_owned() + &numbers.filter(|n| n[1..].bytes().all(|b| b.is_ascii_digit())).collect::<String>()
}

/// Downloads the files of the steps that succeeded, each step into a directory of its name.
async fn save_steps(client: &Client, pipeline: &Pipeline, to: &StepFiles) -> Result<Vec<Value>, Failure> {
    let with_files = || {
        let nodes = pipeline.nodes.iter().flatten();
        nodes.filter_map(|n| Some((n, n.run.as_ref()?))).filter(|(_, run)| !run.artifacts.is_empty())
    };
    let exact = |step: &str| pipeline.nodes.iter().flatten().any(|n| n.step_id == step);
    let asked = |step: &str, id: &str| if exact(step) { id == step } else { id.starts_with(step) };
    if let Some(step) = to.steps.iter().find(|s| !with_files().any(|(n, _)| asked(s, &n.step_id))) {
        let mut names: Vec<_> = with_files().map(|(n, _)| n.step_id.as_str()).collect();
        names.dedup();
        let names = if names.is_empty() { "none".into() } else { names.join(", ") };
        return Err(Failure::usage(format!(
            "step {step} has no files; steps with files: {names}. They stay on the station: verso pipelines download {}",
            pipeline.pipeline_id
        )));
    }
    let mut saved = vec![];
    for (node, run) in
        with_files().filter(|(n, _)| to.steps.is_empty() || to.steps.iter().any(|s| asked(s, &n.step_id)))
    {
        let dir = to.output_dir.join(step_directory(node));
        create_directory(&dir)?;
        for mut file in save(client, &run.artifacts, &Target::Directory(dir)).await? {
            file["step"] = json!(node.step_id);
            if !node.branch.is_empty() {
                file["branch"] = json!(node.branch);
            }
            saved.push(file);
        }
    }
    Ok(saved)
}

/// Saves the files of a finished pipeline and prints them; one that did not succeed keeps what its steps made.
async fn finish(client: &Client, pipeline: &Pipeline, to: &StepFiles, json: bool) -> Result<(), Failure> {
    let failed = pipeline.status != PipelineStatus::Succeeded;
    if failed && !json {
        eprintln!("{}", pipeline_text(pipeline));
    }
    let saved = match save_steps(client, pipeline, to).await {
        // The failure of the pipeline says why the step has no files.
        Err(_) if failed => vec![],
        saved => saved?,
    };
    let lines = paths(&saved);
    if !json && lines.is_empty() {
        eprintln!("the pipeline made no files; its results: verso pipelines view {} --json", pipeline.pipeline_id);
    }
    if json || !lines.is_empty() {
        print(json, &json!({ "pipeline": pipeline, "files": saved }), lines.join("\n"))?;
    }
    if failed { Err(pipeline_failure(pipeline)) } else { Ok(()) }
}

pub async fn pipeline(
    connect: impl Fn(bool) -> Result<Client, Failure>,
    args: PipelineArgs,
    json: bool,
) -> Result<(), Failure> {
    let PipelineArgs { template_id, fields, input, files, output, timeout, allow_engine_switch, idempotency_key } =
        args;
    let client = connect(allow_engine_switch)?;
    let found = template(&client, &template_id).await?;
    let (input, files) = checked(&template_id, &found.input_schema, input, fields, files).await?;
    create_directory(&output.output_dir)?;
    let body = |sent| json!({ "template_id": template_id, "input": with_files(&input, sent), "allow_engine_switch": allow_engine_switch });
    let created: Pipeline = send_files(&client, &["pipelines"], files, idempotency_key, body).await?;
    let id = created.pipeline_id;
    let later = format!("{} && {}", next(&format!("pipelines wait {id}")), next(&format!("pipelines download {id}")));
    eprintln!("{id} started; if this command stops, it continues on the station: {later}");
    let fetch = async || client.get::<Pipeline>(&["pipelines", &id], &[]).await;
    let (pipeline, blocked) = wait(&id, timeout, fetch, pipeline_pending).await?;
    if blocked {
        let allow = format!("{} && {later}", next(&format!("pipelines allow-engine-switch {id}")));
        return Err(needs_consent(&format!("pipeline {id}"), &allow));
    }
    finish(&client, &pipeline, &output, json).await
}

pub async fn pipeline_download(client: Client, id: &str, output: StepFiles, json: bool) -> Result<(), Failure> {
    let pipeline: Pipeline = client.get(&["pipelines", id], &[]).await?;
    if pipeline.status == PipelineStatus::Running {
        let text =
            format!("pipeline {id} is still running: wait for it with {}", next(&format!("pipelines wait {id}")));
        return Err(Failure::usage(text).with_code("pipeline_unfinished"));
    }
    finish(&client, &pipeline, &output, json).await
}

pub async fn run(connect: impl Fn(bool) -> Result<Client, Failure>, args: RunArgs, json: bool) -> Result<(), Failure> {
    let RunArgs { task, fields, output, timeout, allow_engine_switch } = args;
    let TaskArgs { tool_id, input, files, idempotency_key } = task;
    // Switching engines is station control: the administrator token, as for `runs create`.
    let client = connect(allow_engine_switch)?;
    let (namespace, name) = split_tool(&tool_id)?;
    let tool: Tool = client.get(&["tools", namespace, name], &[]).await?;
    let (input, files) = checked(&tool_id, &tool.input_schema, input, fields, files).await?;
    let target = Target::new(output);
    target.prepare()?;

    let body = |sent| CreateRun { tool_id: tool_id.clone(), input: with_files(&input, sent), allow_engine_switch };
    let created: Run = send_files(&client, &["runs"], files, idempotency_key, body).await?;
    let id = created.run_id;
    let later = format!("{} && {}", next(&format!("runs wait {id}")), next(&format!("runs download {id}")));
    eprintln!("{id} started; if this command stops, it continues on the station: {later}");
    let fetch = async || client.get::<Run>(&["runs", &id], &[]).await;
    let (run, blocked) = wait(&id, timeout, fetch, run_pending).await?;
    if blocked {
        let allow = format!("{} && {later}", next(&format!("runs allow-engine-switch {id}")));
        return Err(needs_consent(&format!("run {id}"), &allow));
    }
    if run.status != RunStatus::Succeeded {
        return Err(run_failure(&run));
    }
    let saved = save(&client, &run.artifacts, &target).await?;
    let mut lines = paths(&saved);
    let said = result_text(run.result.as_ref());
    match (lines.is_empty(), said.is_empty()) {
        (true, _) => {
            if let Target::File(path) = &target {
                eprintln!("the run made no files, so there is no {}", path.display());
            }
            lines.push(said);
        }
        // stdout stays a list of paths, for `| xargs open` and the like.
        (false, false) if !json => eprintln!("result: {said}"),
        (false, _) => {}
    }
    print(json, &json!({ "run": run, "files": saved }), lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The input as JSON and the number of files.
    fn sorted(given: &[(&str, &str)]) -> Result<(Value, usize), Failure> {
        let schema = json!({ "properties": {
            "prompt": { "type": "string" }, "width": { "type": "integer" }, "loud": { "type": "boolean" },
            "image": { "type": "object", "format": "verso-upload" },
            "clips": { "type": "array", "items": { "type": "object", "format": "verso-upload" } },
        } });
        let (mut input, mut files) = (Map::new(), vec![]);
        let given = given.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
        sort_fields("a/b", &schema, given, &mut input, &mut files).map(|()| (Value::Object(input), files.len()))
    }

    #[test]
    fn fields_get_the_types_of_the_schema() {
        let (input, files) =
            sorted(&[("prompt", "12"), ("width", "512"), ("loud", "true"), ("image", "a.png")]).unwrap();
        assert_eq!((input, files), (json!({ "prompt": "12", "width": 512, "loud": true }), 1));
        assert_eq!(sorted(&[("clips", "a.mp4"), ("clips", "b.mp4")]).unwrap(), (json!({}), 2), "a list is repeated");
        assert!(sorted(&[("image", "a.png"), ("image", "b.png")]).err().unwrap().message.contains("twice"));
        assert_eq!(parse_field("prompt=a=b").unwrap(), ("prompt".into(), "a=b".into()));
        assert!(parse_field("prompt").is_err() && parse_field("=x").is_err());
        for (given, said) in [
            (vec![("width", "wide")], "type integer"),
            (vec![("size", "1")], "its fields:"),
            (vec![("width", "1"), ("width", "2")], "twice"),
        ] {
            let failure = sorted(&given).err().unwrap();
            assert!(failure.exit == 2 && failure.message.contains(said), "{}", failure.message);
        }
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cat.png");
        assert_eq!(free_path(path.clone()), path);
        std::fs::write(&path, "").unwrap();
        std::fs::write(dir.path().join("cat-2.png"), "").unwrap();
        assert_eq!(free_path(path), dir.path().join("cat-3.png"));
        std::fs::write(dir.path().join("LICENSE"), "").unwrap();
        assert_eq!(free_path(dir.path().join("LICENSE")), dir.path().join("LICENSE-2"));
    }

    #[test]
    fn the_output_is_a_directory_or_a_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let at = |p: &str| dir.path().join(p);
        for p in ["", "new", "new.v2/", ".hidden"] {
            assert_eq!(Target::new(at(p)), Target::Directory(at(p)), "{p}");
        }
        let file = Target::new(at("sub/out.mp4"));
        assert_eq!(file, Target::File(at("sub/out.mp4")));
        for (own, saved) in [("a.mp4", "out.mp4"), ("a.MP4", "out.mp4"), ("a.wav", "out.wav"), ("LICENSE", "out.mp4")] {
            assert_eq!(file.path(Path::new(own)), at("sub").join(saved), "{own}");
        }
        file.prepare().ok().unwrap();
        assert!(at("sub").is_dir());
        std::fs::write(at("sub/out.mp4"), "").unwrap();
        assert_eq!(file.prepare().unwrap_err().exit, 2, "a taken name is refused before the run");
        std::fs::create_dir(at("dir.d")).unwrap();
        assert_eq!(Target::new(at("dir.d")), Target::Directory(at("dir.d")), "a directory that is there");
    }

    #[test]
    fn a_result_without_files_is_printed() {
        assert_eq!(result_text(Some(&json!({ "answer": "Paris" }))), "Paris");
        assert_eq!(result_text(Some(&json!({ "a": 1, "b": "x" }))), r#"{"a":1,"b":"x"}"#);
        assert_eq!(result_text(None), "");
    }
}
