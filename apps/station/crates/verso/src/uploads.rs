//! Files already sent for a request with an idempotency key. Repeating the command with the same key reuses them, so
//! the request stays the same and the server returns what it created the first time instead of a conflict.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::Failure;
use crate::client::Client;

/// Entries older than this are dropped; the server forgets its uploads sooner (a day by default).
const KEEP: Duration = Duration::from_secs(2 * 24 * 3600);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    server: String,
    /// The request the files are for, such as `runs` or `batches/ID/items`.
    target: String,
    key: String,
    field: String,
    file: PathBuf,
    size: u64,
    /// Modification time in nanoseconds: an edited file is sent again.
    modified: u64,
    upload_id: String,
    /// When the entry was written, in seconds since 1970.
    saved: u64,
}

/// One request: its server, target and key.
pub struct Request<'a> {
    pub client: &'a Client,
    pub target: String,
    pub key: &'a str,
}

fn path() -> PathBuf {
    crate::config::path().with_file_name("uploads.json")
}

fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// A missing or damaged file is an empty list: the cache only saves sending files again.
fn load() -> Vec<Entry> {
    let entries: Vec<Entry> =
        std::fs::read(path()).ok().and_then(|data| serde_json::from_slice(&data).ok()).unwrap_or_default();
    entries.into_iter().filter(|e| now().saturating_sub(e.saved) < KEEP.as_secs()).collect()
}

/// Losing the cache costs only a second upload, so a failure to write it is not an error.
fn save(entries: &[Entry]) {
    let path = path();
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        // Temporary files are created with access for the owner only.
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&serde_json::to_vec(entries)?)?;
        file.persist(&path)?;
        Ok(())
    };
    if let Err(e) = write() {
        eprintln!("warning: cannot remember the uploads in {}: {e}", path.display());
    }
}

impl Request<'_> {
    fn matches(&self, e: &Entry) -> bool {
        e.server == self.client.server() && e.target == self.target && e.key == self.key
    }

    /// Upload the files, or reuse the ones this key already sent. Returns `(field, upload_id)` pairs and whether any
    /// was reused.
    pub async fn send(&self, files: Vec<(String, PathBuf)>) -> Result<(Vec<(String, String)>, bool), Failure> {
        let (mut sent, mut reused) = (vec![], false);
        // Every path is checked before the first byte is sent: a wrong one stops the call at once.
        let mut checked = vec![];
        for (_, file) in &files {
            let absolute = std::path::absolute(file).unwrap_or_else(|_| file.clone());
            let meta = std::fs::metadata(&absolute)
                .map_err(|e| Failure::usage(format!("cannot read {}: {e}", file.display())))?;
            // A directory passes `metadata`, yet nothing can be uploaded from it.
            if !meta.is_file() {
                return Err(Failure::usage(format!("not a file: {}", file.display())));
            }
            checked.push((absolute, meta));
        }
        for ((field, file), (absolute, meta)) in files.into_iter().zip(checked) {
            let modified = meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
            let modified = modified.map_or(0, |d| d.as_nanos() as u64);
            let known = load().into_iter().find(|e| {
                self.matches(e)
                    && e.field == field
                    && e.file == absolute
                    && e.size == meta.len()
                    && e.modified == modified
            });
            let upload_id = match known {
                Some(entry) => {
                    eprintln!("already sent with this key: {}", file.display());
                    reused = true;
                    entry.upload_id
                }
                None => {
                    eprintln!("uploading {}", file.display());
                    let upload = self.client.upload(&file).await?;
                    let entry = Entry {
                        server: self.client.server().into(),
                        target: self.target.clone(),
                        key: self.key.into(),
                        field: field.clone(),
                        file: absolute.clone(),
                        size: meta.len(),
                        modified,
                        upload_id: upload.upload_id.clone(),
                        saved: now(),
                    };
                    let mut entries = load();
                    // A field may take several files.
                    entries.retain(|e| !(self.matches(e) && e.field == field && e.file == absolute));
                    entries.push(entry);
                    save(&entries);
                    upload.upload_id
                }
            };
            sent.push((field, upload_id));
        }
        Ok((sent, reused))
    }

    /// The server no longer has the files: the next `send` uploads them again.
    pub fn forget(&self) {
        let mut entries = load();
        entries.retain(|e| !self.matches(e));
        save(&entries);
    }
}
