//! Packs a tool directory for sending to the server.

use std::fs::{self, File};
use std::path::Path;

use verso_api::manifest::{MAX_PACKAGE_BYTES, MAX_PACKAGE_FILES};
use verso_api::signature::Signature;

use crate::Failure;

/// Service files that are not part of a package. The signature travels next to the package it signs.
const SKIP: [&str; 4] = [".git", ".DS_Store", "__pycache__", verso_api::signature::FILE];

/// The package's signature from its directory, checked against the packed archive.
pub fn signature(dir: &Path, package: &File) -> Result<Option<Signature>, Failure> {
    let path = dir.join(verso_api::signature::FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let signature: Signature =
        serde_json::from_str(&text).map_err(|e| Failure::usage(format!("{}: {e}", path.display())))?;
    let digest = verso_api::signature::digest(package)?;
    let mut package = package;
    std::io::Seek::rewind(&mut package)?;
    signature.verify(&digest).map_err(|e| Failure::usage(format!("{e}: sign it again after changes")))?;
    Ok(Some(signature))
}

/// Build a tar. Order and metadata are constant: the same contents give the same archive,
/// and the server recognizes a repeated installation.
pub fn pack(dir: &Path) -> Result<File, Failure> {
    let mut tar = tar::Builder::new(tempfile::tempfile()?);
    let mut count = (0, 0);
    add(&mut tar, dir, Path::new(""), &mut count)?;
    let mut file = tar.into_inner()?;
    if file.metadata()?.len() > MAX_PACKAGE_BYTES {
        return Err(too_large());
    }
    std::io::Seek::rewind(&mut file)?;
    Ok(file)
}

fn too_large() -> Failure {
    Failure::usage(format!("the package is larger than {} MiB", MAX_PACKAGE_BYTES >> 20))
}

/// `count`: the entries and their bytes so far. A folder of models put in by mistake is refused before it is copied.
fn add(tar: &mut tar::Builder<File>, root: &Path, inside: &Path, count: &mut (usize, u64)) -> Result<(), Failure> {
    let here = root.join(inside);
    let mut entries = fs::read_dir(&here)
        .map_err(|e| Failure::usage(format!("cannot read {}: {e}", here.display())))?
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if entry.file_name().to_str().is_some_and(|n| SKIP.contains(&n)) {
            continue;
        }
        count.0 += 1;
        if count.0 > MAX_PACKAGE_FILES {
            return Err(Failure::usage(format!("the package has more than {MAX_PACKAGE_FILES} files and directories")));
        }
        let (path, kind) = (inside.join(entry.file_name()), entry.file_type()?);
        if kind.is_dir() {
            // A separate entry keeps empty directories too.
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            header.set_mode(0o755);
            header.set_mtime(0);
            tar.append_data(&mut header, &path, std::io::empty())?;
            add(tar, root, &path, count)?;
        } else if kind.is_file() {
            let mut file = File::open(entry.path())?;
            let meta = file.metadata()?;
            count.1 += meta.len();
            if count.1 > MAX_PACKAGE_BYTES {
                return Err(too_large());
            }
            let mut header = tar::Header::new_gnu();
            header.set_size(meta.len());
            header.set_mode(if executable(&meta) { 0o755 } else { 0o644 });
            header.set_mtime(0);
            tar.append_data(&mut header, &path, &mut file)?;
        } else {
            return Err(Failure::usage(format!("{}: only regular files and directories are allowed", path.display())));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn executable(meta: &fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    false
}
