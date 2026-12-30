//! What the server keeps of finished work, and how long.
//!
//! A task leaves the database only once it is finished, its id is in `removed_runs` and nothing else still
//! refers to it: its artifacts, its batch item and its pipeline step stay, and so do the files they name.
//! Only the bookkeeping around the task itself goes away.

use rusqlite::{Connection, OptionalExtension, Result, params};

/// The single row of `history_policy`; the administrator can change it but there is only ever one.
const POLICY_ROW: i64 = 1;

/// A day in milliseconds, the unit the retention is given in.
const DAY_MS: i64 = 24 * 3600 * 1000;

/// What the administrator chose. Every field is required: an unknown or missing key in the stored JSON is an
/// error rather than a silent default, so a policy written by another version is noticed.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Keep the journal of chat requests.
    pub requests: bool,
    /// Keep the performance samples.
    pub perf: bool,
    /// Keep the journal of station changes.
    pub switches: bool,
    /// How many days of journals to keep; `0` always keeps them all.
    pub journal_days: u32,
    /// After how many days a finished task is marked as removed; `0` marks none new, but the tasks already
    /// marked are still dropped.
    pub task_days: u32,
    /// After how many days the files of finished tasks are removed; `0` keeps every file.
    /// Absent in a policy written before this, so it defaults to `0` rather than refusing to start.
    #[serde(default)]
    pub file_days: u32,
}

/// The stored policy, or the defaults the command line asked for. Only a missing row falls back; a row that
/// cannot be read is an error, not a reason to forget what the administrator set.
pub fn read(c: &Connection, default_days: i64) -> Result<Policy> {
    let stored: Option<String> =
        c.query_row("SELECT policy FROM history_policy WHERE id = ?1", [POLICY_ROW], |r| r.get(0)).optional()?;
    match stored {
        Some(text) => serde_json::from_str(&text).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e))),
        None => Ok(Policy {
            requests: true,
            perf: true,
            switches: true,
            journal_days: clamp_days(default_days),
            task_days: 0,
            file_days: 0,
        }),
    }
}

/// Days cannot be negative and do not fit in an `i64`; anything outside becomes the closest end.
fn clamp_days(days: i64) -> u32 {
    days.clamp(0, u32::MAX as i64) as u32
}

/// Store the policy, replacing whatever was there.
pub fn write(c: &Connection, p: &Policy) -> Result<()> {
    let text = serde_json::to_string(p).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    c.execute(
        "INSERT INTO history_policy (id, policy) VALUES (?1, ?2) \
         ON CONFLICT (id) DO UPDATE SET policy = excluded.policy",
        params![POLICY_ROW, text],
    )?;
    Ok(())
}

/// What became of a `DELETE` on a task.
#[derive(Debug, PartialEq)]
pub enum Removal {
    /// No such task.
    Missing,
    /// The task is there and either still works or cannot be dropped yet.
    Active,
    /// The finished task is marked as removed; it leaves the database once nothing else refers to it, which
    /// may be never while its artifacts, batch item or pipeline step stay.
    Deleted,
}

/// Mark a finished task as removed and drop whatever can go at once. A task kept for its artifacts, its batch
/// item or its pipeline step counts as deleted too: it is remembered as removed and leaves later.
/// A task that is still queued, running or cancelling is left alone.
pub fn remove(c: &mut Connection, id: &str) -> Result<Removal> {
    let tx = c.transaction()?;
    let finished: Option<bool> =
        tx.query_row("SELECT finished_at IS NOT NULL FROM runs WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    let Some(true) = finished else {
        // Missing, or still working: neither is a change, so nothing is written.
        tx.commit()?;
        return Ok(if finished.is_none() { Removal::Missing } else { Removal::Active });
    };
    tx.execute("INSERT OR IGNORE INTO removed_runs (run_id) VALUES (?1)", [id])?;
    sweep(&tx)?;
    tx.commit()?;
    Ok(Removal::Deleted)
}

/// Remember every finished task older than `task_days` days, then drop the ones that can go. `0` marks no
/// task new but still drops those already marked. Returns how many tasks were really removed.
pub fn purge_tasks(c: &mut Connection, task_days: u32) -> Result<u64> {
    let tx = c.transaction()?;
    if task_days > 0 {
        let cutoff = crate::db::now_ms().saturating_sub(i64::from(task_days).saturating_mul(DAY_MS));
        tx.execute(
            "INSERT OR IGNORE INTO removed_runs (run_id) SELECT id FROM runs \
             WHERE finished_at IS NOT NULL AND finished_at < ?1",
            [cutoff],
        )?;
    }
    let removed = sweep(&tx)?;
    tx.commit()?;
    Ok(removed)
}

/// The tasks marked as removed of which nothing else is left: finished, without artifacts, batch items,
/// pipeline steps or idempotency keys pointing at them.
const SWEEPABLE: &str = "SELECT runs.id FROM runs JOIN removed_runs ON removed_runs.run_id = runs.id \
     WHERE runs.finished_at IS NOT NULL \
     AND NOT EXISTS (SELECT 1 FROM artifacts a WHERE a.run_id = runs.id) \
     AND NOT EXISTS (SELECT 1 FROM batch_items i WHERE i.run_id = runs.id) \
     AND NOT EXISTS (SELECT 1 FROM pipeline_nodes n WHERE n.run_id = runs.id) \
     AND NOT EXISTS (SELECT 1 FROM idempotency k WHERE k.resource_id = runs.id)";

/// Delete what belongs to the marked tasks and nothing else. Callers hold the transaction: the rows of a task
/// and the record of its removal are dropped together, or not at all. Artifacts and files are never touched.
fn sweep(c: &Connection) -> Result<u64> {
    let ids: Vec<String> = c.prepare_cached(SWEEPABLE)?.query_map([], |r| r.get(0))?.collect::<Result<_>>()?;
    let mut removed = 0;
    for id in &ids {
        // The uploads of the task, its engine consent and the chat it owes go with it; its owner row is the task
        // itself.
        c.execute("DELETE FROM run_uploads WHERE run_id = ?1", params![id])?;
        c.execute("DELETE FROM engine_switch WHERE run_id = ?1", params![id])?;
        c.execute("DELETE FROM then_start WHERE run_id = ?1", params![id])?;
        c.execute("DELETE FROM chat_back WHERE run_id = ?1", params![id])?;
        c.execute("DELETE FROM retries WHERE run_id = ?1", params![id])?;
        c.execute("DELETE FROM lost_files WHERE run_id = ?1", params![id])?;
        c.execute("DELETE FROM owners WHERE id = ?1", params![id])?;
        c.execute("DELETE FROM runs WHERE id = ?1", params![id])?;
        c.execute("DELETE FROM removed_runs WHERE run_id = ?1", params![id])?;
        removed += 1;
    }
    Ok(removed)
}
