//! The ready pipelines of this station (docs/tools.md, pipelines): JSON files in the directories of `--pipelines`.
//! They are read on every request, so an edited file works at once; a file that is wrong is told in the log and left
//! out, and does not take the others with it.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;

use verso_api::manifest::TemplateFile;
use verso_api::{CreatePipeline, PipelineTemplate, Tool};

use crate::{i18n, pipeline};

#[derive(Default)]
pub struct Templates {
    pub dirs: Vec<PathBuf>,
    /// What was told already: a wrong file is read again and again.
    told: Mutex<HashSet<String>>,
}

impl Templates {
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        Self { dirs, told: Default::default() }
    }

    fn tell(&self, message: String) {
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        if !told.contains(&message) {
            eprintln!("{message}");
            told.insert(message);
        }
    }

    /// The templates of every directory, by file name; of two with one ID the first is taken.
    pub fn read(&self) -> Vec<TemplateFile> {
        let mut found: Vec<TemplateFile> = vec![];
        for dir in &self.dirs {
            let mut paths: Vec<_> = match std::fs::read_dir(dir) {
                Ok(entries) => entries.filter_map(|e| Some(e.ok()?.path())).collect(),
                Err(e) => {
                    self.tell(format!("cannot read the pipelines in {}: {e}", dir.display()));
                    continue;
                }
            };
            paths.retain(|p| p.extension().is_some_and(|e| e == "json"));
            paths.sort();
            for path in paths {
                let text = std::fs::read_to_string(&path).map_err(|e| e.to_string());
                match text.and_then(|text| parse(&text)) {
                    Ok(t) if found.iter().any(|f| f.id == t.id) => {
                        self.tell(format!("pipeline {}: {} is taken by another file", path.display(), t.id));
                    }
                    Ok(t) => found.push(t),
                    Err(e) => self.tell(format!("pipeline {}: {e}", path.display())),
                }
            }
        }
        found
    }
}

/// A template with its steps checked, so that a mistake shows when it is written and not when it is started.
fn parse(text: &str) -> Result<TemplateFile, String> {
    let file = TemplateFile::parse(text)?;
    let steps = pipeline::validate(&definition(&file))?;
    match pipeline::unknown_input(&steps, |name| file.input.iter().any(|f| f.name == name)) {
        Some(wrong) => Err(wrong),
        None => Ok(file),
    }
}

/// The pipeline a template stands for, with an empty input.
pub fn definition(file: &TemplateFile) -> CreatePipeline {
    CreatePipeline {
        name: file.title.clone(),
        template_id: Some(file.id.clone()),
        input: Some(Default::default()),
        steps: file.steps.clone(),
        tools: file.tools.clone(),
        max_steps: file.max_steps,
        allow_engine_switch: false,
        return_chat: false,
    }
}

/// Told to a person whose template names a tool the station does not offer.
pub(crate) const TOOL_OFF: &str = "A tool of this pipeline is not turned on";

/// The template as clients see it; `tools` is the catalog of the station.
pub fn describe(mut file: TemplateFile, tools: &[Tool], prefers: &[String]) -> PipelineTemplate {
    crate::station::name_for(&mut file.title, &file.titles, prefers);
    crate::station::name_for(&mut file.summary, &file.summaries, prefers);
    crate::station::name_fields(&mut file.input, prefers);
    let used = pipeline::allowed_tools(&definition(&file));
    let (mut engines, mut reason) = (vec![], None);
    for id in &used {
        let tool = tools.iter().find(|t| t.tool_id == *id);
        let wrong = match tool {
            None => Some((format!("the tool {id} is not turned on"), i18n::tr(TOOL_OFF, prefers))),
            Some(t) if !t.available => Some((
                format!("{id}: {}", t.unavailable_reason.as_deref().unwrap_or("not available")),
                format!("{}: {}", t.title, t.unavailable_summary.as_deref().unwrap_or_default()),
            )),
            Some(_) => None,
        };
        reason = reason.or(wrong);
        engines.extend(tool.and_then(|t| t.engine.clone()).filter(|e| !engines.contains(e)));
    }
    let (reason, said) = reason.unzip();
    PipelineTemplate {
        available: reason.is_none(),
        unavailable_reason: reason,
        unavailable_summary: said,
        input_schema: file.input_schema(),
        template_id: file.id,
        title: file.title,
        summary: file.summary,
        tools: used,
        engines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{"id": "a/b", "title": "T", "summary": "s",
        "input": [{"name": "video", "type": "file", "required": true}],
        "steps": [{"id": "x", "tool_id": "t/x", "input": {"video": "{{input.video}}"}}]}"#;

    #[test]
    fn a_wrong_template_is_refused_with_the_reason() {
        parse(GOOD).unwrap();
        for (from, to, why) in [
            ("a/b", "b", "author/name"),
            ("\"s\"", "\" \"", "summary"),
            ("{{input.video}}", "{{input.vidio}}", "no field vidio"),
            ("{{input.video}}", "{{y.file}}", "not an earlier step"),
            ("\"file\"", "\"path\"", "setting"),
            ("\"id\": \"x\"", "\"id\": \"input\"", "cannot be called input"),
            ("\"steps\"", "\"stepz\"", "stepz"),
        ] {
            let e = parse(&GOOD.replace(from, to)).unwrap_err();
            assert!(e.contains(why), "{to}: {e}");
        }
    }

    #[test]
    fn a_broken_file_does_not_take_the_others_with_it() {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [("1.json", "{"), ("2.json", GOOD), ("3.json", GOOD), ("readme.md", "x")] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let templates = Templates::new(vec![dir.path().join("none"), dir.path().into()]);
        assert_eq!(templates.read().len(), 1);
        templates.read();
        assert_eq!(templates.told.lock().unwrap().len(), 3);
    }
}
