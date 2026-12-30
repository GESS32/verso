//! `/events`: the runs and pipelines the caller may see, as they change.
//!
//! No write announces itself: the database thread signals that a job wrote something, and each listener then reads what
//! is unfinished, new or was unfinished a moment ago, and sends what differs from what it sent before. So a change
//! made anywhere is seen, also of a field that follows from other tables, like `wait_reason`; and with nobody
//! listening the stream costs nothing.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::response::sse::Event;
use futures_util::{Stream, StreamExt, stream};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::App;
use crate::db::{self, Viewer};
use crate::forecast;
use crate::i18n::tell;

/// The shortest time between two readings: changes in between are sent as one.
const PAUSE: Duration = Duration::from_millis(250);
/// How often the estimates are looked at while something is not over.
const REFRESH: Duration = Duration::from_secs(10);
/// With thousands of queued runs a reading takes longer; it may hold the database this part of the time at most.
const SHARE: u32 = 20;

struct Listener {
    app: Arc<App>,
    viewer: Viewer,
    prefers: Vec<String>,
    changes: watch::Receiver<()>,
    /// The newest run and pipeline at the last reading; `None` before the first one.
    newest: Option<(i64, i64)>,
    /// The unfinished ones by id, as they were sent.
    runs: HashMap<String, Value>,
    pipelines: HashMap<String, Value>,
    next: Instant,
}

/// The first event is `snapshot`, all that is unfinished; then `run` and `pipeline` for each change. The stream ends
/// if the database cannot be read: the client connects again and starts from a new snapshot.
pub fn listen(app: Arc<App>, viewer: Viewer, prefers: Vec<String>) -> impl Stream<Item = Event> {
    let changes = app.db.changes();
    let (runs, pipelines) = Default::default();
    let listener = Listener { app, viewer, prefers, changes, newest: None, runs, pipelines, next: Instant::now() };
    stream::unfold(listener, |mut listener| async move {
        let events = listener.read().await?;
        Some((stream::iter(events), listener))
    })
    .flatten()
}

impl Listener {
    async fn read(&mut self) -> Option<Vec<Event>> {
        if self.newest.is_some() {
            let open = !self.runs.is_empty() || !self.pipelines.is_empty();
            tokio::select! {
                changed = self.changes.changed() => changed.ok()?,
                // Work that goes on longer than expected changes nothing but the estimates.
                _ = tokio::time::sleep(REFRESH), if open => {}
            }
            tokio::time::sleep_until(self.next).await;
        }
        // Marked before the reading: a change during it is read once more rather than missed.
        self.changes.borrow_and_update();
        let begun = Instant::now();
        let (viewer, newest) = (self.viewer.clone(), self.newest);
        let known = [&self.runs, &self.pipelines].map(|sent| sent.keys().cloned().collect::<Vec<_>>());
        let read = self.app.db.call(move |c| db::activity(c, &viewer, newest, &known)).await;
        let (mut found, newest) = read.map_err(|e| eprintln!("cannot read the changes for a listener: {e}")).ok()?;
        forecast::fill(&self.app, &mut found).await;
        self.next = Instant::now() + PAUSE.max(begun.elapsed() * SHARE);
        tell(&mut found, &self.prefers);
        let first = self.newest.replace(newest).is_none();
        let whole = first.then(|| event("snapshot", &found)).flatten();
        let runs = found.runs.iter().map(|r| (&r.run_id, r.status.is_final(), r));
        let mut events = changed("run", &mut self.runs, runs);
        let pipelines = found.pipelines.iter().map(|p| (&p.pipeline_id, p.finished_at.is_some(), p));
        events.extend(changed("pipeline", &mut self.pipelines, pipelines));
        Some(if first { vec![whole?] } else { events })
    }
}

fn event(name: &str, data: &impl Serialize) -> Option<Event> {
    Event::default().event(name).json_data(data).ok()
}

/// Events for the items that differ from what was `sent`; those that are over are not watched any more.
fn changed<'a, T: Serialize + 'a>(
    name: &str,
    sent: &mut HashMap<String, Value>,
    found: impl Iterator<Item = (&'a String, bool, &'a T)>,
) -> Vec<Event> {
    let (mut events, now) = (vec![], db::now_ms());
    for (id, over, item) in found {
        let Ok(mut value) = serde_json::to_value(item) else { continue };
        let last = sent.get(id);
        if let (Some(old), Some(new)) = (last.and_then(|v| v.get("estimate")), value.get_mut("estimate"))
            && forecast::close(old, new, now)
        {
            new.clone_from(old);
        }
        if last != Some(&value) {
            events.extend(event(name, &value));
        }
        if over {
            sent.remove(id);
        } else {
            sent.insert(id.clone(), value);
        }
    }
    events
}
