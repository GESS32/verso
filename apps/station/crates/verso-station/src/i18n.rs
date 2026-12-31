//! What the server itself says to a person, in the client's language. The code holds only English; the other languages
//! are flat maps `English text → translation` in `apps/station/i18n/`, one file per language. A package translates its own
//! texts in its manifest.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use axum::Json;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use verso_api::permissions::Role;
use verso_api::{Activity, Batch, BatchItem, BatchList, Pipeline, PipelineList, Run, RunList, Titles};

static TRANSLATIONS: LazyLock<BTreeMap<&str, Titles>> = LazyLock::new(|| {
    // clients ask for Simplified Chinese as `zh-Hans` or `zh-CN`: the short code takes both (`http::accept_languages`)
    [("ru", include_str!("../../../i18n/ru.json")), ("zh", include_str!("../../../i18n/zh-CN.json"))]
        .map(|(language, text)| (language, serde_json::from_str(text).expect("apps/station/i18n holds flat JSON maps")))
        .into()
});

/// Names of the groups of `llm.group` that packages commonly use. A package names a group of its own itself.
const GROUPS: &[(&str, &str)] = &[
    ("audio", "Audio"),
    ("code", "Code"),
    ("documents", "Documents"),
    ("images", "Pictures"),
    ("media", "Media files"),
    ("models3d", "3D models"),
    ("music", "Music"),
    ("pipelines", "Pipelines"),
    ("station", "Station"),
    ("voice", "Voice"),
    ("web", "Web search"),
];

/// Codes of errors that one sentence explains to a person. A code is left out when its detail says what the sentence
/// could not: which field is wrong, what else would stop.
const ERRORS: &[(&str, &str)] = &[
    ("artifact_in_use", "An unfinished pipeline may still use this file"),
    ("artifact_missing", "The result file is gone from the station"),
    ("chat_disabled", "Chat is not set up on this station"),
    ("disk_full", "The station's disk filled up during the run"),
    ("engine_unavailable", "The chat model does not answer: it is stopped or still loading"),
    ("execution_interrupted", "The run was interrupted by a Verso Station restart"),
    ("input_missing", "An input file of the run is gone"),
    ("internal_error", "Verso Station failed; its log has the details"),
    ("not_found", "Not found on the station"),
    ("pairing_expired", "The code has expired. Create a new one on the station."),
    ("pairing_invalid", "The code is wrong or already used"),
    ("pairing_locked", "Too many wrong codes. Create a new code on the station."),
    ("run_active", "The run is still active, cancel it first"),
    ("station_control_unavailable", "This station cannot be controlled: its driver is not set up"),
    ("storage_full", "The station's disk is nearly full: free some space on it"),
    ("timed_out", "The tool ran out of time"),
    ("tool_failed", "The tool finished with an error"),
    ("tool_unavailable", "The tool is not available on the station"),
    ("update_unavailable", "This station cannot install its new versions by itself: that is turned on there once"),
    ("upload_interrupted", "The upload was interrupted, try again"),
    ("upload_not_found", "The uploaded file has expired on the station, attach it again"),
    ("upload_too_large", "The file is larger than Verso Station accepts"),
];

/// Why a queued run does not start. Apart from the errors: `engine_unavailable` is in both and means other things.
const WAITS: &[(&str, &str)] = &[
    ("engine_starting", "Starting the engine on the station"),
    ("engine_switch_needed", "Needs another engine: the station runs a different one, switching needs consent"),
    ("engine_unavailable", "Waiting for the engine: it does not answer, and the station cannot start it"),
    ("executor_busy", "Waiting for the previous run to finish"),
    ("resource_busy", "Waiting: the GPU is busy with another service, trying again in 30 s"),
    ("retrying", "The tool's service did not answer, trying again soon"),
    ("station_busy", "Waiting: the station is busy"),
];

/// What a role is called and what a device with it may do.
const fn role_texts(role: Role) -> [&'static str; 2] {
    match role {
        Role::Client => ["Client", "Runs tools, sees all runs, chats and sees the load. Cannot start or stop engines."],
        Role::Admin => ["Administrator", "Everything a client can, plus managing engines, tools and devices."],
    }
}

tokio::task_local! {
    static PREFERS: Vec<String>;
}

/// Runs the handling of one request: every answer made inside speaks the languages of its client.
pub async fn speaking<F: Future>(prefers: Vec<String>, handling: F) -> F::Output {
    PREFERS.scope(prefers, handling).await
}

/// The languages of the client whose request is handled now; none outside of a request.
pub fn prefers() -> Vec<String> {
    PREFERS.try_with(Clone::clone).unwrap_or_default()
}

/// The text in the first language of `prefers` it is translated to; an `en` in the list ends the search.
pub fn tr(text: &str, prefers: &[String]) -> String {
    let known = |language: &String| TRANSLATIONS.get(language.as_str())?.get(text);
    prefers.iter().take_while(|p| *p != "en").find_map(known).map_or(text, String::as_str).to_owned()
}

fn by_code(table: &[(&str, &str)], code: &str, prefers: &[String]) -> Option<String> {
    table.iter().find(|(known, _)| *known == code).map(|(_, text)| tr(text, prefers))
}

pub fn group_title(id: &str, prefers: &[String]) -> Option<String> {
    by_code(GROUPS, id, prefers)
}

/// The title and the summary of a role, for the client whose request is handled now.
pub fn role(role: Role) -> (String, String) {
    let [title, summary] = role_texts(role).map(|text| tr(text, &prefers()));
    (title, summary)
}

/// The sentence of an error code, for the client whose request is handled now.
pub fn error_summary(code: &str) -> Option<String> {
    by_code(ERRORS, code, &prefers())
}

/// A piece of an answer that something is added to right before it leaves.
pub enum Part<'a> {
    Run(&'a mut Run),
    Batch(&'a mut Batch),
    Pipeline(&'a mut Pipeline),
}

/// A response body and the runs, batches and pipelines in it.
pub trait Parts {
    fn parts(&mut self, f: &mut dyn FnMut(Part));
}

impl Parts for Run {
    fn parts(&mut self, f: &mut dyn FnMut(Part)) {
        f(Part::Run(self));
    }
}

impl<T: Parts> Parts for Option<T> {
    fn parts(&mut self, f: &mut dyn FnMut(Part)) {
        self.iter_mut().for_each(|t| t.parts(f));
    }
}

impl<T: Parts> Parts for Vec<T> {
    fn parts(&mut self, f: &mut dyn FnMut(Part)) {
        self.iter_mut().for_each(|t| t.parts(f));
    }
}

impl Parts for RunList {
    fn parts(&mut self, f: &mut dyn FnMut(Part)) {
        self.runs.parts(f);
    }
}

impl Parts for BatchItem {
    fn parts(&mut self, f: &mut dyn FnMut(Part)) {
        self.run.parts(f);
    }
}

impl Parts for Batch {
    fn parts(&mut self, f: &mut dyn FnMut(Part)) {
        self.items.parts(f);
        f(Part::Batch(self));
    }
}

impl Parts for BatchList {
    fn parts(&mut self, f: &mut dyn FnMut(Part)) {
        self.batches.parts(f);
    }
}

impl Parts for Pipeline {
    fn parts(&mut self, f: &mut dyn FnMut(Part)) {
        for node in self.nodes.iter_mut().flatten() {
            node.run.parts(f);
        }
        f(Part::Pipeline(self));
    }
}

impl Parts for PipelineList {
    fn parts(&mut self, f: &mut dyn FnMut(Part)) {
        self.pipelines.parts(f);
    }
}

impl Parts for Activity {
    fn parts(&mut self, f: &mut dyn FnMut(Part)) {
        self.runs.parts(f);
        self.pipelines.parts(f);
    }
}

/// Put the codes into words: the database keeps only the codes.
pub fn tell(answer: &mut impl Parts, prefers: &[String]) {
    answer.parts(&mut |part| {
        let Part::Run(run) = part else { return };
        run.wait_summary = run.wait_reason.as_deref().and_then(|reason| by_code(WAITS, reason, prefers));
        if let Some(error) = &mut run.error {
            error.summary = by_code(ERRORS, &error.code, prefers);
        }
    });
}

/// `Json` for a body with codes to put into words.
pub struct Told<T>(pub T);

impl<T: Parts + Serialize> IntoResponse for Told<T> {
    fn into_response(mut self) -> Response {
        tell(&mut self.0, &prefers());
        Json(self.0).into_response()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// A sentence without a translation, or a translation nothing uses, is found here and not by a person.
    #[test]
    fn every_text_is_translated_and_every_translation_used() {
        let used: BTreeSet<&str> = [GROUPS, ERRORS, WAITS]
            .iter()
            .flat_map(|table| table.iter().map(|(_, text)| *text))
            .chain(crate::llm::BUILTIN_TITLES.iter().copied())
            .chain(crate::tools::Lack::ALL.map(crate::tools::Lack::text))
            .chain([crate::templates::TOOL_OFF, crate::networks::CANNOT_LISTEN])
            .chain(Role::ALL.into_iter().flat_map(role_texts))
            .collect();
        for (language, texts) in TRANSLATIONS.iter() {
            let translated: BTreeSet<&str> = texts.keys().map(String::as_str).collect();
            assert_eq!(used, translated, "{language}");
            assert!(texts.values().all(|t| !t.trim().is_empty()), "{language}: an empty translation");
        }
    }

    #[test]
    fn a_text_follows_the_languages_of_the_client() {
        let prefers = |list: &[&str]| list.iter().map(|l| l.to_string()).collect::<Vec<_>>();
        let russian = tr("Station", &prefers(&["de", "ru"]));
        assert_ne!(russian, "Station");
        assert_eq!(tr("Station", &prefers(&["en", "ru"])), "Station");
        assert_eq!(tr("Station", &[]), "Station");
        assert_eq!(tr("No such text", &prefers(&["ru"])), "No such text");
        assert_eq!(group_title("station", &prefers(&["ru"])), Some(russian));
        assert_eq!(group_title("own-group", &prefers(&["ru"])), None);
    }

    #[tokio::test]
    async fn an_error_speaks_the_language_of_the_request() {
        let english = error_summary("not_found").unwrap();
        let russian = speaking(vec!["ru".into()], async { error_summary("not_found").unwrap() }).await;
        assert_ne!(english, russian);
        assert_eq!(error_summary("invalid_input"), None, "its detail says more");
    }
}
