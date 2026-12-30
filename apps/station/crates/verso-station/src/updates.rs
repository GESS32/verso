//! Engine updates. The station's driver knows how an engine is checked and updated (`update-check`, `update`); the
//! server only decides when: it checks every `check_hours`, and with `auto` installs what it found once the station
//! is idle (the engines in `manual` are left to the user) — no tasks, no chat requests through the server for `idle_minutes`, nothing that makes the station busy.
//! The policy is the station's local administrator's (`/api/v1/admin/updates`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Result, params};
use verso_api::{Station, UpdatePolicy};

use crate::App;
use crate::station::{self, Failure};

const POLICY_ROW: i64 = 1;
/// Who the journal of switches names for an update the server started by itself.
pub const ACTOR: &str = "updater";

pub fn read(c: &Connection) -> Result<UpdatePolicy> {
    let stored: Option<String> =
        c.query_row("SELECT policy FROM update_policy WHERE id = ?1", [POLICY_ROW], |r| r.get(0)).optional()?;
    match stored {
        Some(text) => serde_json::from_str(&text).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e))),
        None => Ok(UpdatePolicy::default()),
    }
}

pub fn write(c: &Connection, p: &UpdatePolicy) -> Result<()> {
    let text = serde_json::to_string(p).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    c.execute(
        "INSERT INTO update_policy (id, policy) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET policy = excluded.policy",
        params![POLICY_ROW, text],
    )?;
    Ok(())
}

/// Ask the driver to check one engine; the next station reading shows what it found.
pub async fn check(app: &App, engine: &str) -> Result<(), Failure> {
    let result = station::call_driver(app, vec!["update-check".into(), engine.into()], CHECK_TIMEOUT).await;
    app.station.forget().await;
    result
}

const CHECK_TIMEOUT: Duration = Duration::from_secs(3 * 60);

/// How often the loop looks at the station; `VERSO_UPDATE_TICK_MS` shortens it for the checks.
fn tick() -> Duration {
    let ms = std::env::var("VERSO_UPDATE_TICK_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(60_000);
    Duration::from_millis(ms)
}

/// The loop behind the policy; it runs for the server's life and does nothing without a driver.
pub async fn run(app: Arc<App>) {
    if app.engines.station.is_none() {
        return;
    }
    // An automatic update that failed is not tried again for the same version until the next scheduled check: a
    // broken update must not restart the engine every minute. A refusal (the station is busy) is tried again.
    let mut tried: HashMap<String, String> = HashMap::new();
    loop {
        if let Err(e) = turn(&app, &mut tried).await {
            eprintln!("updates: {e}");
        }
        tokio::select! {
            _ = tokio::time::sleep(tick()) => {}
            _ = app.updates_wake.notified() => {}
        }
    }
}

async fn turn(app: &Arc<App>, tried: &mut HashMap<String, String>) -> anyhow::Result<()> {
    let policy = app.db.call(|c| read(c)).await?;
    let station = station::status(app).await.map_err(|f| anyhow::anyhow!("cannot read the station: {f:?}"))?;
    let due: Vec<String> = station
        .engines
        .iter()
        .filter(|e| e.update.as_ref().is_some_and(|u| check_due(u.checked_at.as_deref(), policy.check_hours)))
        .map(|e| e.engine_id.clone())
        .collect();
    for id in &due {
        tried.remove(id);
        if let Err(f) = check(app, id).await {
            eprintln!("updates: the check of {id} failed: {f:?}");
        }
    }
    if !policy.auto {
        return Ok(());
    }
    let station =
        if due.is_empty() { station } else { station::status(app).await.map_err(|f| anyhow::anyhow!("{f:?}"))? };
    for engine in &station.engines {
        if policy.manual.contains(&engine.engine_id) {
            continue;
        }
        let Some(version) = engine.update.as_ref().and_then(|u| u.available.clone()) else { continue };
        if tried.get(&engine.engine_id) == Some(&version) {
            continue;
        }
        let engine_id = engine.engine_id.clone();
        let version = version.clone();
        // From here on the executor starts nothing on the GPU, so what is found idle stays so until the driver is asked.
        let Some(change) = station::Change::begin(app) else { return Ok(()) };
        // The reading above may be cached from before the station became busy: drop it and read again, so
        // not_idle decides on the station as it is now and the driver does not refuse what looked idle.
        app.station.forget().await;
        let fresh = station::status(app).await.map_err(|f| anyhow::anyhow!("{f:?}"))?;
        let Some(engine) = fresh.engines.iter().find(|e| e.engine_id == engine_id) else { continue };
        // the user may have turned it off since the turn began, while the driver was asked
        let policy = app.db.call(|c| read(c)).await?;
        if !policy.auto || policy.manual.contains(&engine_id) {
            continue;
        }
        let running = engine.state != verso_api::EngineState::Stopped;
        if let Some(why) = not_idle(app, &fresh, &policy, running).await? {
            eprintln!("updates: {} {version} waits: {why}", engine.engine_id);
            return Ok(());
        }
        tried.insert(engine.engine_id.clone(), version.clone());
        eprintln!("updates: installing {} {version}", engine.engine_id);
        let args = vec!["update".into(), engine.engine_id.clone(), "--yes".into()];
        match change.run(app.clone(), ACTOR, args).await {
            Ok(()) => {}
            // the station became busy since it was read: try again at the next turn
            Err(Failure::Refused(why)) => {
                eprintln!("updates: {} {version} waits: {why}", engine.engine_id);
                tried.remove(&engine.engine_id);
            }
            Err(f) => eprintln!("updates: the update of {} failed: {f:?}", engine.engine_id),
        }
        // one update a turn: the next one sees the station after it
        return Ok(());
    }
    Ok(())
}

/// A check is due when there was none or the last is older than `hours`; `0` hours — only on request.
fn check_due(checked_at: Option<&str>, hours: u32) -> bool {
    if hours == 0 {
        return false;
    }
    let Some(at) = checked_at.and_then(|t| t.parse::<jiff::Timestamp>().ok()) else { return true };
    let age = jiff::Timestamp::now().as_millisecond() - at.as_millisecond();
    age >= i64::from(hours) * 3600 * 1000
}

/// Why an automatic update must wait now, or `None` when the station is idle. A stopped engine needs no quiet chat.
async fn not_idle(
    app: &App,
    station: &Station,
    policy: &UpdatePolicy,
    running: bool,
) -> anyhow::Result<Option<String>> {
    if let Some(busy) = &station.busy {
        return Ok(Some(busy.clone()));
    }
    let active: i64 = app
        .db
        .call(|c| {
            c.query_row("SELECT COUNT(*) FROM runs WHERE status IN ('queued', 'running', 'cancelling')", [], |r| {
                r.get(0)
            })
        })
        .await?;
    if active > 0 {
        return Ok(Some(format!("{active} task(s) not finished")));
    }
    if running && app.chats_open.load(Ordering::Relaxed) > 0 {
        return Ok(Some("the chat is answering".into()));
    }
    let quiet_ms = crate::db::now_ms() - app.chat_seen.load(Ordering::Relaxed);
    let need_ms = i64::from(policy.idle_minutes) * 60_000;
    if running && quiet_ms < need_ms {
        return Ok(Some(format!("a chat request {} s ago", quiet_ms / 1000)));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_is_due_by_age() {
        assert!(check_due(None, 6));
        assert!(!check_due(None, 0));
        let now = jiff::Timestamp::now();
        let ago = |h: i64| (now - jiff::SignedDuration::from_hours(h)).to_string();
        assert!(!check_due(Some(&ago(1)), 6));
        assert!(check_due(Some(&ago(7)), 6));
        assert!(check_due(Some("not a time"), 6));
    }

    #[test]
    fn the_policy_is_stored_whole() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE update_policy (id INTEGER PRIMARY KEY CHECK (id = 1), policy TEXT NOT NULL) STRICT",
        )
        .unwrap();
        assert_eq!(read(&c).unwrap(), UpdatePolicy::default());
        let p = UpdatePolicy { auto: true, check_hours: 1, idle_minutes: 5, manual: vec!["img".into()] };
        write(&c, &p).unwrap();
        assert_eq!(read(&c).unwrap(), p);
        // a policy saved before `manual` keeps its settings
        c.execute(r#"UPDATE update_policy SET policy = '{"auto":true,"check_hours":1,"idle_minutes":5}'"#, []).unwrap();
        assert_eq!(read(&c).unwrap(), UpdatePolicy { manual: vec![], ..p });
    }
}
