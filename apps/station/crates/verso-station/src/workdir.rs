//! Temporary directories of runs and their removal.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// A run's directory; removed when the value is dropped.
pub struct WorkDir(PathBuf);

impl WorkDir {
    pub fn new(parent: &Path) -> io::Result<Self> {
        Ok(Self(tempfile::Builder::new().prefix("run-").tempdir_in(parent)?.keep()))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

/// Remove a directory. The tool may have left directories without write permission in it, so permissions are restored first.
/// A failure does not affect the server: names of temporary directories are never reused.
pub fn remove(dir: &Path) {
    if fs::remove_dir_all(dir).is_ok() || !dir.exists() {
        return;
    }
    let _ = make_writable(dir);
    if let Err(e) = fs::remove_dir_all(dir) {
        eprintln!("cannot remove temporary files in {}: {e}", dir.display());
    }
}

#[cfg(unix)]
fn make_writable(dir: &Path) -> io::Result<()> {
    allow(dir, 0o700);
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        // The type without following links: permissions of other directories do not change.
        if entry.file_type()?.is_dir() {
            let _ = make_writable(&entry.path());
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn make_writable(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Change permissions of a file the tool may still be swapping for a link. A link is never followed, and a failure
/// shows up in the next operation on the file.
#[cfg(target_os = "linux")]
pub fn allow(path: &Path, mode: u32) {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    // O_PATH holds the file itself, so swapping the path afterwards changes nothing; this is how glibc does it.
    let flags = libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let Ok(file) = fs::OpenOptions::new().read(true).custom_flags(flags).open(path) else { return };
    if file.metadata().is_ok_and(|m| !m.is_symlink()) {
        let _ = fs::set_permissions(format!("/proc/self/fd/{}", file.as_raw_fd()), fs::Permissions::from_mode(mode));
    }
}

/// Tools are not isolated here, so they can reach everything anyway.
#[cfg(all(unix, not(target_os = "linux")))]
pub fn allow(path: &Path, mode: u32) {
    if fs::symlink_metadata(path).is_ok_and(|m| !m.is_symlink()) {
        let _ = fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode));
    }
}

#[cfg(not(unix))]
pub fn allow(_: &Path, _: u32) {}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn allow_does_not_follow_links() {
        let dir = tempfile::tempdir().unwrap();
        let (target, link, file) = (dir.path().join("target"), dir.path().join("link"), dir.path().join("file"));
        fs::create_dir(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        fs::write(&file, "x").unwrap();
        allow(&link, 0o700);
        allow(&file, 0o600);
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
