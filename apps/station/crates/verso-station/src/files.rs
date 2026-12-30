//! The administrator's file manager behind `/admin/files` and `/admin/storage`: listing of result
//! files with search, filtering, sorting and pagination, restoring of hidden files, the storage
//! summary and the cleanup preview. Nothing here removes a file; the preview only counts what the
//! janitor would take, under the same guards (`purge_artifact` in `http.rs`).

use rusqlite::Connection;
use serde::Deserialize;

/// Query parameters of `GET /admin/files`.
#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    /// How many files one answer carries; clamped to `1..=MAX_LIMIT`, `DEFAULT_LIMIT` when absent.
    #[serde(default)]
    pub limit: Option<u32>,
    /// How many files of the list to skip; clamped so an offset past the end is an empty page.
    #[serde(default)]
    pub offset: Option<u32>,
    /// A substring of the name, matched case-insensitively in any script, Russian included.
    #[serde(default)]
    pub q: Option<String>,
    /// One category from [`file_kind`]; absent or `all` lists every category. An unknown one is
    /// refused by the route, so a typo is not silently an empty list.
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    /// `new` (default), `old`, `name`, `size_desc`, `size_asc`. An unknown one sorts as `new`.
    #[serde(default)]
    pub sort: Option<String>,
    /// `true` lists the hidden files instead of the visible ones; absent lists the visible.
    #[serde(default)]
    pub hidden: Option<bool>,
}

/// Body of `POST /admin/storage/preview`: the file horizon to count under, the stored one when absent.
#[derive(Debug, Default, Deserialize)]
pub struct PreviewBody {
    #[serde(default)]
    pub file_days: Option<u32>,
}

/// A page never carries more files than this, and the default page is this size.
pub const MAX_LIMIT: u32 = 200;
pub const DEFAULT_LIMIT: u32 = 50;
/// Every category the file manager knows; the storage summary lists them in this order.
pub const KINDS: [&str; 6] = ["image", "video", "audio", "document", "archive", "other"];

/// One stored result file as the file manager sees it, joined with its run while the run exists.
/// A file whose run was taken out of the history stays with `run_id: None` and sorts last.
#[derive(Debug)]
pub struct FileRow {
    pub artifact_id: String,
    pub run_id: Option<String>,
    pub tool_id: Option<String>,
    pub name: String,
    pub size: i64,
    pub media_type: String,
    pub hidden: bool,
    /// Position of the run in the whole history; the newest files come first under `sort: new`.
    pub seq: Option<i64>,
    /// The moment the file can be shown by: when its run finished, else when it started, else None.
    pub created_at: Option<i64>,
}

/// The category a media type belongs to. The same mapping the desktop pages use, so a filter and
/// the icons of a tile never disagree.
pub fn file_kind(media_type: &str) -> &'static str {
    let mime = media_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if mime.starts_with("image/") {
        "image"
    } else if mime.starts_with("video/") {
        "video"
    } else if mime.starts_with("audio/") {
        "audio"
    } else if mime.starts_with("text/")
        || mime == "application/json"
        || mime == "application/xml"
        || mime == "application/pdf"
    {
        "document"
    } else if matches!(
        mime.as_str(),
        "application/zip"
            | "application/gzip"
            | "application/x-tar"
            | "application/x-7z-compressed"
            | "application/x-bzip2"
            | "application/x-xz"
    ) {
        "archive"
    } else {
        "other"
    }
}

/// Whether a `type=` parameter names a real category; `all` and the empty string name none.
pub fn known_kind(kind: &str) -> bool {
    kind.is_empty() || kind == "all" || KINDS.contains(&kind)
}

/// Every stored file with its run, newest first. One read: the lists are small — they are what a
/// retention policy keeps — and the search and the categories are settled here, in Rust, so a
/// Russian substring matches whatever script the name is written in.
pub fn rows(c: &mut Connection) -> rusqlite::Result<Vec<FileRow>> {
    let mut stmt = c.prepare(
        "SELECT a.id, a.run_id, r.seq, r.tool_id, a.name, a.size, a.media_type, a.hidden, \
                r.finished_at, r.created_at \
         FROM artifacts a LEFT JOIN runs r ON r.id = a.run_id \
         ORDER BY r.seq DESC NULLS LAST, a.id",
    )?;
    let out = stmt
        .query_map([], |row| {
            let seq: Option<i64> = row.get(2)?;
            let finished: Option<i64> = row.get(8)?;
            let created: Option<i64> = row.get(9)?;
            Ok(FileRow {
                artifact_id: row.get(0)?,
                run_id: row.get(1)?,
                tool_id: row.get(3)?,
                name: row.get(4)?,
                size: row.get(5)?,
                media_type: row.get(6)?,
                hidden: row.get::<_, i64>(7)? != 0,
                seq,
                created_at: finished.or(created),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(out)
}

/// The files the query keeps, in the order it asks for: the hidden flag and the category first,
/// then the name search, then the sort, so a page is a slice of this list.
pub fn pick<'a>(rows: &'a [FileRow], query: &ListQuery) -> Vec<&'a FileRow> {
    let want = query.hidden.unwrap_or(false);
    let needle = query.q.as_deref().map(str::to_lowercase);
    let kind = query.kind.as_deref().filter(|k| known_kind(k) && *k != "all" && !k.is_empty());
    let mut out: Vec<&FileRow> = rows
        .iter()
        .filter(|r| r.hidden == want)
        .filter(|r| kind.is_none_or(|k| file_kind(&r.media_type) == k))
        .filter(|r| needle.as_ref().is_none_or(|n| r.name.to_lowercase().contains(n)))
        .collect();
    match query.sort.as_deref() {
        // the rows already arrive newest first; the others are told apart by the id, so a page
        // never shuffles between two reads that saw the same files
        Some("old") => out.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.artifact_id.cmp(&b.artifact_id))),
        // the lowered name is made once per file, not once per comparison: that was most of the time
        Some("name") => out.sort_by_cached_key(|r| (r.name.to_lowercase(), &r.artifact_id)),
        Some("size_desc") => out.sort_by(|a, b| b.size.cmp(&a.size).then(a.artifact_id.cmp(&b.artifact_id))),
        Some("size_asc") => out.sort_by(|a, b| a.size.cmp(&b.size).then(a.artifact_id.cmp(&b.artifact_id))),
        _ => {}
    }
    out
}

/// The page of an already picked list the query asks for: `limit` clamped to `1..=MAX_LIMIT`, `offset` clamped to
/// the end of the list, so an offset past the last file is an empty page and never a panic.
pub fn page<'a, 'b>(picked: &'b [&'a FileRow], query: &ListQuery) -> &'b [&'a FileRow] {
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
    let offset = (query.offset.unwrap_or(0) as usize).min(picked.len());
    &picked[offset..(offset + limit).min(picked.len())]
}

/// What the storage summary and the preview share: the number and the size of the files the janitor would take under
/// `file_days` — the artifacts of runs finished longer ago, hidden ones included, exactly the rows `purge_files`
/// walks — and whether it leaves some of them because an unfinished pipeline may still read them. `0` keeps everything
/// and counts nothing.
pub fn purge_estimate(c: &mut Connection, file_days: u32) -> rusqlite::Result<(u64, u64, bool)> {
    if file_days == 0 {
        return Ok((0, 0, false));
    }
    let day = i64::try_from(u64::from(file_days) * 86_400_000).unwrap_or(i64::MAX);
    let before = crate::db::now_ms().saturating_sub(day);
    let in_use = crate::db::artifacts_in_use(c)?;
    let mut stmt = c.prepare(
        "SELECT a.id, a.size FROM artifacts a JOIN runs r ON r.id = a.run_id \
         WHERE r.finished_at IS NOT NULL AND r.finished_at < ?1",
    )?;
    let (mut files, mut bytes, mut blocked) = (0, 0, false);
    let mut rows = stmt.query([before])?;
    while let Some(row) = rows.next()? {
        if in_use.contains(row.get_ref(0)?.as_str()?) {
            blocked = true;
            continue;
        }
        files += 1;
        bytes += row.get::<_, i64>(1)?.max(0) as u64;
    }
    Ok((files, bytes, blocked))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, name: &str, size: i64, mime: &str, hidden: bool, seq: Option<i64>) -> FileRow {
        FileRow {
            artifact_id: id.into(),
            run_id: seq.map(|_| "r".into()),
            tool_id: None,
            name: name.into(),
            size,
            media_type: mime.into(),
            hidden,
            seq,
            created_at: None,
        }
    }

    fn sample() -> Vec<FileRow> {
        vec![
            row("a4", "Отчёт.docx", 300, "application/pdf", false, Some(4)), // cyrillic-ok
            row("a3", "Клип.MOV", 900, "video/quicktime", false, Some(3)),   // cyrillic-ok
            row("a2", "alpha.png", 100, "image/png", false, Some(2)),
            row("a1", "Alpha voice.WAV", 500, "audio/wav", true, Some(1)),
            row("a0", "beta.zip", 700, "application/zip", false, None),
        ]
    }

    #[test]
    fn kinds_follow_the_media_type_and_fall_back() {
        assert_eq!(file_kind("image/png"), "image");
        assert_eq!(file_kind("VIDEO/MP4"), "video");
        assert_eq!(file_kind("audio/wav"), "audio");
        assert_eq!(file_kind("text/plain; charset=utf-8"), "document");
        assert_eq!(file_kind("application/pdf"), "document");
        assert_eq!(file_kind("application/gzip"), "archive");
        assert_eq!(file_kind(""), "other");
        assert_eq!(file_kind("application/x-unknown"), "other");
        assert!(known_kind("image") && known_kind("all") && known_kind(""));
        assert!(!known_kind("pictures"));
    }

    #[test]
    fn search_is_case_insensitive_in_any_script() {
        let rows = sample();
        let q = |s: &str| ListQuery { q: Some(s.into()), ..Default::default() };
        // the hidden one is out of the visible list either way
        assert_eq!(pick(&rows, &q("ALPHA")).iter().map(|r| r.artifact_id.clone()).collect::<Vec<_>>(), ["a2"]);
        assert_eq!(
            pick(&rows, &ListQuery { hidden: Some(true), q: Some("alpha".into()), ..Default::default() }).len(),
            1
        );
        assert_eq!(pick(&rows, &q("отчёт")).len(), 1); // cyrillic-ok
        assert!(pick(&rows, &q("нет такого")).is_empty()); // cyrillic-ok
    }

    #[test]
    fn the_hidden_flag_splits_the_lists_and_never_mixes() {
        let rows = sample();
        let hidden = ListQuery { hidden: Some(true), ..Default::default() };
        assert_eq!(pick(&rows, &hidden).iter().map(|r| r.artifact_id.clone()).collect::<Vec<_>>(), ["a1"]);
        let shown = pick(&rows, &ListQuery::default());
        assert_eq!(shown.len(), 4);
        assert!(shown.iter().all(|r| !r.hidden));
    }

    #[test]
    fn categories_narrow_and_unknown_ones_are_refused_by_the_route() {
        let rows = sample();
        let k = |kind: &str| ListQuery { kind: Some(kind.into()), ..Default::default() };
        assert_eq!(pick(&rows, &k("video")).iter().map(|r| r.artifact_id.clone()).collect::<Vec<_>>(), ["a3"]);
        assert_eq!(pick(&rows, &k("document")).iter().map(|r| r.artifact_id.clone()).collect::<Vec<_>>(), ["a4"]);
        assert!(pick(&rows, &k("other")).is_empty());
        assert_eq!(pick(&rows, &k("all")).len(), 4); // the hidden one is out either way
    }

    #[test]
    fn sorts_keep_their_order_and_tell_similar_files_apart_by_id() {
        let rows = sample();
        let s = |sort: &str| ListQuery { sort: Some(sort.into()), ..Default::default() };
        let ids = |q: &ListQuery| pick(&rows, q).iter().map(|r| r.artifact_id.clone()).collect::<Vec<_>>();
        // rows() brings them newest first already; "new" keeps that order and "old" reverses it
        assert_eq!(ids(&s("new")), ["a4", "a3", "a2", "a0"]);
        assert_eq!(ids(&s("old")), ["a0", "a2", "a3", "a4"]); // the orphan (no run) sorts first when oldest
        assert_eq!(ids(&s("name")), ["a2", "a0", "a3", "a4"]); // case-insensitive, Latin before Cyrillic
        assert_eq!(ids(&s("size_desc")), ["a3", "a0", "a4", "a2"]);
        assert_eq!(ids(&s("size_asc")), ["a2", "a4", "a0", "a3"]);
        // an unknown sort name sorts as "new", the default
        assert_eq!(ids(&s("whatever")), ids(&s("new")));
    }

    #[test]
    fn pagination_clamps_and_a_page_past_the_end_is_empty() {
        let rows = sample();
        let all = pick(&rows, &ListQuery::default());
        let p = |limit: u32, offset: u32| {
            page(&all, &ListQuery { limit: Some(limit), offset: Some(offset), ..Default::default() })
        };
        assert_eq!(p(2, 0).len(), 2);
        assert_eq!(p(2, 4).len(), 0); // past the end: empty, not a panic
        assert_eq!(page(&all, &ListQuery { limit: Some(0), ..Default::default() }).len(), 1);
        assert_eq!(page(&all, &ListQuery::default()).len(), 4); // fewer than the default page
        let many: Vec<FileRow> = (0..(MAX_LIMIT + 50))
            .map(|i| row(&format!("m{i}"), "f", 1, "image/png", false, Some(i64::from(i))))
            .collect();
        let many = pick(&many, &ListQuery::default());
        assert_eq!(page(&many, &ListQuery::default()).len(), DEFAULT_LIMIT as usize); // clamped
        assert_eq!(page(&many, &ListQuery { limit: Some(u32::MAX), ..Default::default() }).len(), MAX_LIMIT as usize);
    }
}
