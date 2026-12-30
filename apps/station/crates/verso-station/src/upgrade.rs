//! A newer version of the station in one step. The server has no rights to install packages, and gets none: the package
//! brings a small system service (`dist/upgrade`) that brings its own package up to date and does nothing else. The
//! administrator turns it on for one user, and then that user may knock at its socket. Nothing is sent there, so
//! whoever takes over the server can only install what Verso's repository has signed.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use verso_api::StationUpdate;

use crate::App;

/// Where `dist/verso-station-upgrade@.socket` puts a socket for each user it is turned on for.
pub const SOCKETS: &str = "/run/verso-station";
/// A slow line and another apt at work; after this the server stops waiting, the service itself goes on.
const PATIENCE: Duration = Duration::from_secs(30 * 60);
/// The answer is one line.
const MAX_ANSWER: u64 = 4096;

#[derive(Default)]
pub struct Upgrade {
    way: Way,
    state: Mutex<Option<StationUpdate>>,
}

#[derive(Default)]
enum Way {
    #[default]
    None,
    Sockets(PathBuf),
    /// The mock: takes this long, and there is no newer version any more.
    Simulated(Duration),
}

impl Upgrade {
    pub fn sockets(dir: PathBuf) -> Self {
        Self { way: Way::Sockets(dir), ..Self::default() }
    }

    pub fn simulated(time: Duration) -> Self {
        Self { way: Way::Simulated(time), ..Self::default() }
    }

    /// Looked up each time: the administrator turns it on while the server runs.
    pub fn ready(&self) -> bool {
        match &self.way {
            Way::None => false,
            Way::Sockets(dir) => own_socket(dir).is_some(),
            Way::Simulated(_) => true,
        }
    }

    pub fn state(&self) -> Option<StationUpdate> {
        self.lock().clone()
    }

    fn lock(&self) -> MutexGuard<'_, Option<StationUpdate>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Starts the update unless it runs already or is done and waits for the restart. False — not turned on here.
pub fn start(app: &Arc<App>) -> bool {
    if app.restart.replaced() {
        return true;
    }
    if !app.upgrade.ready() {
        return false;
    }
    {
        let mut state = app.upgrade.lock();
        if state.as_ref().is_some_and(|s| s.running) {
            return true;
        }
        *state = Some(StationUpdate { running: true, error: None });
    }
    let app = app.clone();
    tokio::spawn(async move {
        let outcome = match &app.upgrade.way {
            Way::None => Ok(()),
            Way::Sockets(dir) => knock(dir).await,
            Way::Simulated(time) => {
                tokio::time::sleep(*time).await;
                *app.new_version.lock().unwrap_or_else(|e| e.into_inner()) = None;
                Ok(())
            }
        };
        match &outcome {
            Ok(()) => eprintln!("a new version of the station is installed"),
            Err(e) => eprintln!("the station was not updated: {e}"),
        }
        *app.upgrade.lock() = Some(StationUpdate { running: false, error: outcome.err() });
    });
    true
}

/// The socket this user may use: systemd gives each one to its user.
#[cfg(unix)]
fn own_socket(dir: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let own = rustix::process::geteuid().as_raw();
    std::fs::read_dir(dir).ok()?.flatten().map(|entry| entry.path()).find(|path| {
        std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket() && meta.uid() == own)
    })
}

#[cfg(not(unix))]
fn own_socket(_: &Path) -> Option<PathBuf> {
    None
}

/// The connection itself is the request; the answer comes when the work is over.
#[cfg(unix)]
async fn knock(dir: &Path) -> Result<(), String> {
    use tokio::io::AsyncReadExt;
    let path = own_socket(dir).ok_or("updates in one step were turned off")?;
    let answer = async {
        let mut stream = tokio::net::UnixStream::connect(&path).await?.take(MAX_ANSWER);
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await?;
        std::io::Result::Ok(String::from_utf8_lossy(&answer).trim().to_owned())
    };
    match tokio::time::timeout(PATIENCE, answer).await {
        Err(_) => Err("the update takes too long, see the system journal".into()),
        Ok(Err(e)) => Err(format!("the update service does not answer: {e}")),
        Ok(Ok(answer)) => match answer.strip_prefix("ok") {
            Some(_) => Ok(()),
            None if answer.is_empty() => {
                Err("the update service said nothing: another update may be running, or see the system journal".into())
            }
            None => Err(answer),
        },
    }
}

#[cfg(not(unix))]
async fn knock(_: &Path) -> Result<(), String> {
    Err("not on this system".into())
}
