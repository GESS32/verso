//! The server's tools: installed from packages, their availability and installation.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use futures_util::future::join_all;
use reqwest::Url;
use sha2::{Digest, Sha256};
use verso_api::manifest::{Executor, FieldType, Gpu, MAX_PACKAGE_FILES, Manifest, Platform};
use verso_api::signature::Signature;
use verso_api::{Tool, ToolVersion};

use crate::i18n::tr;
use crate::schedule::Lane;
use crate::{App, Dirs, db};

fn parse_stored(text: &str) -> Option<Manifest> {
    Manifest::parse(text).inspect_err(|e| eprintln!("skipping an installed tool: {e}")).ok()
}

pub async fn active(app: &App) -> rusqlite::Result<Vec<Manifest>> {
    let stored = app.db.call(|c| db::active_manifests(c)).await?;
    Ok(stored.iter().filter_map(|t| parse_stored(t)).collect())
}

/// The tool for a new run (`version` is not given) or the version pinned to a run.
pub async fn find(app: &App, id: &str, version: Option<&str>) -> rusqlite::Result<Option<Manifest>> {
    let (id, version) = (id.to_owned(), version.map(str::to_owned));
    let text = app.db.call(move |c| db::manifest(c, &id, version.as_deref())).await?;
    Ok(text.and_then(|t| parse_stored(&t)))
}

/// Where the runs of a tool go, by its manifest and, if that says so, by its settings.
pub async fn lane(app: &App, manifest: Option<&Manifest>) -> rusqlite::Result<Lane> {
    let stored = match manifest.filter(|m| matches!(m.gpu, Gpu::Setting(_))).map(|m| m.id.clone()) {
        Some(id) => app.db.call(move |c| db::tool_settings(c, &id)).await?,
        None => Default::default(),
    };
    Ok(Lane::of(manifest, &stored))
}

/// The tools offered now, named in the client's language: `prefers` is its `Accept-Language`, best first.
pub async fn catalog(app: &App, prefers: &[String]) -> rusqlite::Result<Vec<Tool>> {
    Ok(join_all(active(app).await?.into_iter().map(|m| describe(app, m, prefers))).await)
}

pub async fn describe(app: &App, mut m: Manifest, prefers: &[String]) -> Tool {
    crate::station::name_for(&mut m.title, &m.titles, prefers);
    crate::station::name_for(&mut m.summary, &m.summaries, prefers);
    crate::station::name_fields(&mut m.input, prefers);
    let reason = unavailable_reason(app, &m).await;
    let engine = m.needs_engine().map(str::to_owned);
    Tool {
        available: reason.is_none(),
        unavailable_summary: reason.as_ref().map(|r| tr(r.lack.text(), prefers)),
        unavailable_reason: reason.map(|r| r.reason),
        input_schema: m.input_schema(),
        output_schema: serde_json::json!({
            "description": m.output.description, "media_types": m.output.media_types, "result": m.output.result,
        }),
        engine,
        tool_id: m.id,
        version: m.version.to_string(),
        title: m.title,
        summary: m.summary,
    }
}

/// What a tool lacks to work on this station: each kind has a sentence for a person, `apps/station/i18n` translates it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lack {
    Platform,
    Settings,
    Program,
    Sandbox,
    Chat,
    Comfyui,
    Service,
}

impl Lack {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 7] =
        [Self::Platform, Self::Settings, Self::Program, Self::Sandbox, Self::Chat, Self::Comfyui, Self::Service];

    pub fn text(self) -> &'static str {
        match self {
            Self::Platform => "The tool does not run on the station's operating system",
            Self::Settings => "The tool is not set up on the station",
            Self::Program => "A program the tool needs is not installed on the station",
            Self::Sandbox => "The station does not let the tool use a program it needs",
            Self::Chat => "Chat is not set up on this station",
            Self::Comfyui => "ComfyUI is not set up on this station",
            Self::Service => "The tool's service does not answer",
        }
    }

    fn because(self, reason: impl Into<String>) -> Unavailable {
        Unavailable { lack: self, reason: reason.into() }
    }
}

/// Why a tool cannot start: the kind for a person and the technical reason for whoever sets the station up.
#[derive(Debug, Clone)]
pub struct Unavailable {
    pub lack: Lack,
    pub reason: String,
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

/// Why the tool cannot start right now: what `unfit` finds, or its HTTP service does not answer.
pub async fn unavailable_reason(app: &App, m: &Manifest) -> Option<Unavailable> {
    if let Some(reason) = unfit(app, m).await {
        return Some(reason);
    }
    let Executor::Http { url, .. } = &m.executor else { return None };
    let (host, port) = address(url)?;
    let connect = tokio::net::TcpStream::connect((host.as_str(), port));
    match tokio::time::timeout(Duration::from_secs(1), connect).await {
        Ok(Ok(_)) => None,
        _ => Some(Lack::Service.because(format!("the tool service does not respond at {host}:{port}"))),
    }
}

fn address(url: &str) -> Option<(String, u16)> {
    let url = Url::parse(url).ok()?;
    Some((url.host_str()?.trim_matches(['[', ']']).to_owned(), url.port_or_known_default()?))
}

/// Why the tool cannot work on this server until somebody sets it up: the OS, programs in PATH, settings.
pub async fn unfit(app: &App, m: &Manifest) -> Option<Unavailable> {
    if !m.platforms.is_empty() && !Platform::current().is_some_and(|p| m.platforms.contains(&p)) {
        return Some(Lack::Platform.because(format!("the tool does not support {}", std::env::consts::OS)));
    }
    if let Err(reason) = settings(app, m).await {
        return Some(Lack::Settings.because(reason));
    }
    match &m.executor {
        Executor::Process { network: true, .. }
            if app.isolation_for(&m.id).is_some() && find_program("slirp4netns").is_none() =>
        {
            Some(
                Lack::Program
                    .because("tools with network access need slirp4netns on the server (apt install slirp4netns)"),
            )
        }
        Executor::Process { command, requires, .. } => std::iter::once(command)
            .filter(|c| !c.starts_with("{package}/"))
            .chain(requires)
            .find_map(|program| match find_program(program) {
                None => Some(Lack::Program.because(format!("{program} was not found in PATH on the server"))),
                Some(path) if app.isolation_for(&m.id).is_some_and(|i| !i.can_read(&path)) => Some(
                    Lack::Sandbox
                        .because(format!("{program} is outside the directories tools can read, see --tool-read")),
                ),
                Some(_) => None,
            }),
        Executor::Chat { .. } if app.engines.chat.is_none() => {
            Some(Lack::Chat.because("the server has no chat engine, see --chat-url"))
        }
        // Its runs wait while the chat engine is stopped.
        Executor::Chat { .. } => None,
        Executor::Comfyui { .. } if crate::station::comfyui(app).await.is_none() => {
            Some(Lack::Comfyui.because("the station has no ComfyUI: add it as an engine, or see --comfyui-url"))
        }
        // Its runs wait while ComfyUI is stopped.
        Executor::Comfyui { .. } => None,
        Executor::Http { url, .. } => {
            address(url).is_none().then(|| Lack::Settings.because("the tool service address is invalid"))
        }
    }
}

/// The tool's settings with their values. A path must exist and be readable by the sandboxed tool.
pub async fn settings(app: &App, m: &Manifest) -> Result<serde_json::Value, String> {
    if m.settings.is_empty() {
        return Ok(serde_json::json!({}));
    }
    let id = m.id.clone();
    let stored = app.db.call(move |c| db::tool_settings(c, &id)).await.map_err(|e| e.to_string())?;
    let values = m.settings_values(&stored)?;
    for field in m.settings.iter().filter(|f| f.kind == FieldType::Path) {
        let path = Path::new(values[&field.name].as_str().unwrap_or_default());
        if !path.exists() {
            return Err(format!("the setting {}: {} does not exist on the server", field.name, path.display()));
        }
        if app.isolation_for(&m.id).is_some_and(|i| !i.can_read(path)) {
            return Err(format!(
                "the setting {}: {} is outside the directories tools can read, see --tool-read",
                field.name,
                path.display()
            ));
        }
    }
    Ok(values)
}

pub fn find_program(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(&file)).find(|p| p.is_file())
}

pub fn package_dir(dirs: &Dirs, id: &str, version: &str) -> PathBuf {
    dirs.tools.join(id).join(version)
}

pub enum ImportError {
    Invalid(String),
    /// The signature is missing, wrong or made with another key than the namespace is pinned to.
    Signature(String),
    VersionExists(String),
    /// The tool runs without the sandbox and the caller lacks `tools.trust`.
    Trusted(String),
    /// The executor is an HTTP service and the caller lacks `tools.trust`.
    Http(String),
    Internal(String),
}

impl<E: std::error::Error> From<E> for ImportError {
    fn from(e: E) -> Self {
        Self::Internal(e.to_string())
    }
}

/// Install a package next to the other versions without activating it. An installed version is immutable:
/// runs may be pinned to it. Installing the same contents again is safe.
/// A signed package is checked against the key pinned for its namespace, and the first one pins it.
/// `may_trust`: the caller has `tools.trust`; without it a tool the server trusts cannot be replaced, nor one whose
/// executor posts to an address from its manifest.
pub async fn import(
    app: &App,
    package: File,
    signature: Option<Signature>,
    may_trust: bool,
) -> Result<ToolVersion, ImportError> {
    let _one_at_a_time = app.install.lock().await;
    let tmp = app.dirs.tmp.clone();
    let (dir, digest, manifest) = tokio::task::spawn_blocking(move || {
        let dir = tempfile::Builder::new().prefix("tool-").tempdir_in(tmp)?;
        let digest = unpack(package, dir.path())?;
        let manifest = Manifest::load(dir.path()).map_err(ImportError::Invalid)?;
        Ok::<_, ImportError>((dir, digest, manifest))
    })
    .await??;

    let (id, version) = (manifest.id.clone(), manifest.version.to_string());
    if !may_trust && app.trusts(&id) {
        return Err(ImportError::Trusted(id));
    }
    // The server itself sends the request, outside any sandbox, to whatever address the manifest names.
    if !may_trust && matches!(manifest.executor, Executor::Http { .. }) {
        return Err(ImportError::Http(manifest.id));
    }
    let server = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
    if let Some(min) = manifest.min_server_version.as_ref().filter(|min| **min > server) {
        return Err(ImportError::Invalid(format!("the tool needs verso-station {min} or newer, this is {server}")));
    }
    let namespace = id.split('/').next().unwrap_or_default().to_owned();
    if let Some(signature) = &signature {
        signature.verify(&digest).map_err(ImportError::Signature)?;
    }
    let pinned = app.db.call({
        let namespace = namespace.clone();
        move |c| db::pinned_key(c, &namespace)
    });
    match (pinned.await?, &signature) {
        (Some(pinned), Some(signature)) if pinned != signature.key => {
            return Err(ImportError::Signature(format!(
                "{namespace}/* is pinned to key {pinned}, this package is signed with {}",
                signature.key
            )));
        }
        (Some(_), None) => {
            return Err(ImportError::Signature(format!("{namespace}/* is signed, this package is not")));
        }
        _ => {}
    }
    let key = (id.clone(), version.clone());
    let result = ToolVersion { tool_id: id.clone(), version: version.clone() };
    match app.db.call(move |c| db::similar_version(c, &key.0, &key.1)).await? {
        // On macOS and Windows disks such versions would share one directory.
        Some((known, _)) if known != version => {
            return Err(ImportError::VersionExists(format!(
                "{id} {known} is already installed and differs only by letter case, change the version"
            )));
        }
        Some((_, known)) if known == digest => {
            let target = package_dir(&app.dirs, &id, &version);
            if !same_files(dir.path(), &target).unwrap_or(false) {
                eprintln!("{id} {version}: its files were missing or changed, installed again");
                replace_dir(dir, &target)?;
            }
            // The same contents signed later: the signature is not part of the archive.
            if let Some(key) = signature.map(|s| s.key) {
                app.db.call(move |c| db::pin_key(c, &namespace, &key)).await?;
            }
            return Ok(result);
        }
        Some(_) => {
            return Err(ImportError::VersionExists(format!(
                "{id} {version} is already installed with different content, change the version"
            )));
        }
        None => {}
    }
    let target = package_dir(&app.dirs, &id, &version);
    // A directory without a database record is left over from an interrupted installation.
    replace_dir(dir, &target)?;
    let text = serde_json::to_string(&manifest)?;
    let pin = signature.map(|s| (namespace, s.key));
    app.db
        .call(move |c| {
            let pin = pin.as_ref().map(|(n, k)| (n.as_str(), k.as_str()));
            db::insert_tool(c, &id, &version, &digest, &text, pin)
        })
        .await?;
    Ok(result)
}

fn replace_dir(dir: tempfile::TempDir, target: &Path) -> io::Result<()> {
    if target.exists() {
        fs::remove_dir_all(target)?;
    }
    let parent = target.parent().expect("the package path has a parent");
    fs::create_dir_all(parent)?;
    fs::rename(dir.keep(), target)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

/// Whether every file of `dir` is in `other` with the same contents.
fn same_files(dir: &Path, other: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let (one, two) = (entry.path(), other.join(entry.file_name()));
        let same = match entry.file_type()?.is_dir() {
            true => two.is_dir() && same_files(&one, &two)?,
            false => two.is_file() && fs::read(&one)? == fs::read(&two)?,
        };
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Remove the tool with all its versions, see `db::delete_tool`. A directory that could not be removed is only logged:
/// without a record nothing uses it, and installing the version again replaces it.
pub async fn remove(app: &App, id: &str) -> rusqlite::Result<Option<u64>> {
    let _one_at_a_time = app.install.lock().await;
    let key = id.to_owned();
    let left = app.db.call(move |c| db::delete_tool(c, &key)).await?;
    if left == Some(0) {
        let dir = app.dirs.tools.join(id);
        if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
            eprintln!("cannot remove {}: {e}", dir.display());
        }
    }
    Ok(left)
}

/// Unpack a tar: only regular files and directories with paths inside the package. Returns the archive's SHA-256.
fn unpack(mut package: File, dir: &Path) -> Result<String, ImportError> {
    let bad = |e: io::Error| ImportError::Invalid(format!("cannot read the package: {e}"));
    let mut hash = Sha256::new();
    package.rewind()?;
    io::copy(&mut package, &mut hash)?;
    package.rewind()?;
    for (count, entry) in tar::Archive::new(package).entries().map_err(bad)?.enumerate() {
        let mut entry = entry.map_err(bad)?;
        let path = entry.path().map_err(bad)?.into_owned();
        let refuse = |why: &str| Err(ImportError::Invalid(format!("{}: {why}", path.display())));
        if count >= MAX_PACKAGE_FILES {
            return refuse(&format!("a package can have at most {MAX_PACKAGE_FILES} files"));
        }
        if !path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
            return refuse("the path leads outside the package");
        }
        let target = dir.join(&path);
        match entry.header().entry_type() {
            tar::EntryType::Directory => fs::create_dir_all(&target)?,
            tar::EntryType::Regular => {
                fs::create_dir_all(target.parent().unwrap_or(dir))?;
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    let executable = entry.header().mode().map_err(bad)? & 0o100 != 0;
                    std::os::unix::fs::OpenOptionsExt::mode(&mut options, if executable { 0o755 } else { 0o644 });
                }
                let Ok(mut file) = options.open(&target) else { return refuse("cannot create the file") };
                let size = entry.size();
                io::copy(&mut entry.by_ref().take(size), &mut file).map_err(bad)?;
                // The database says "installed" for good: the files must be on the disk before it does.
                file.sync_all()?;
            }
            _ => return refuse("only regular files and directories are allowed"),
        }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(write: impl FnOnce(&mut tar::Builder<&File>)) -> File {
        let file = tempfile::tempfile().unwrap();
        let mut tar = tar::Builder::new(&file);
        write(&mut tar);
        tar.finish().unwrap();
        drop(tar);
        file
    }

    #[test]
    fn unpack_refuses_links_and_outside_paths() {
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o4755);
        let good = package(|t| t.append_data(&mut header.clone(), "bin/run", &b"x"[..]).unwrap());
        let dir = tempfile::tempdir().unwrap();
        assert!(unpack(good, dir.path()).is_ok());
        assert_eq!(fs::read(dir.path().join("bin/run")).unwrap(), b"x");

        let outside = package(|t| {
            let mut h = header.clone();
            h.as_old_mut().name[..9].copy_from_slice(b"../escape");
            h.set_cksum();
            t.append(&h, &b"x"[..]).unwrap();
        });
        let link = package(|t| {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Symlink);
            h.set_size(0);
            t.append_link(&mut h, "link", "/etc").unwrap();
        });
        for bad in [outside, link] {
            let dir = tempfile::tempdir().unwrap();
            assert!(matches!(unpack(bad, dir.path()), Err(ImportError::Invalid(_))));
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }
}
