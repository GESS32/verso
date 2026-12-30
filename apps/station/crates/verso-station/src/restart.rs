//! The way into a new version. A package manager only puts files in place: the station notices that its program on the
//! disk is another one, takes nothing more from the queue, finishes what runs and exits with `EXIT_CODE`, for which
//! systemd starts it again, the new version this time. The unit says that it does (`VERSO_RESTARTS`). Started some other
//! way, it only waits to be restarted: nobody would bring it back.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime};

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::http::header;
use axum::middleware::Next;
use axum::response::Response;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// `RestartForceExitStatus` of dist/verso-station.service.
pub const EXIT_CODE: u8 = 75;
/// The new program stays the same for this long before it counts: the package's other files come at about the same time.
const SETTLE: Duration = Duration::from_secs(5);
/// How long answers and transfers in progress may hold up the restart. Some never end by themselves: an answer whose
/// tool call waits in the queue waits for this very restart.
const PATIENCE: Duration = Duration::from_secs(5 * 60);

/// Tells systemd (`Type=notify` of the unit) that the station takes requests from now on: `systemctl start` returns after
/// this, not before, so the next command of the user finds the station. Started some other way, it has nobody to tell.
pub fn started() {
    #[cfg(target_os = "linux")]
    if let Some(socket) = std::env::var_os("NOTIFY_SOCKET") {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::net::{SocketAddr, UnixDatagram};
        let address = match socket.as_bytes() {
            [b'@', name @ ..] => SocketAddr::from_abstract_name(name),
            _ => SocketAddr::from_pathname(&socket),
        };
        if let Err(e) = address.and_then(|to| UnixDatagram::unbound()?.send_to_addr(b"READY=1", &to)) {
            eprintln!("cannot tell systemd that the station has started: {e}");
        }
    }
}

/// What tells one file from another under the same name.
#[derive(Debug, Clone, PartialEq)]
struct Identity {
    file: (u64, u64),
    len: u64,
    modified: Option<SystemTime>,
}

impl Identity {
    /// Through symbolic links: Homebrew puts the new version beside the old one and moves a link.
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(not(unix))]
        let file = (0, 0);
        Some(Self { file, len: meta.len(), modified: meta.modified().ok() })
    }
}

/// Watches the program of this process. The default one watches nothing: the mock, tests.
#[derive(Default)]
pub struct Watch {
    /// The path it was started by, and what was there.
    program: Option<(PathBuf, Identity)>,
    /// The process that started this one starts it again after `EXIT_CODE`.
    supervised: bool,
    /// Requests whose answer is not over yet, and connections with something of an answer still to send.
    busy: Arc<AtomicUsize>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The new program and when it was first seen like this.
    seen: Option<(Identity, Instant)>,
    /// Since when only answers and transfers are left.
    drained: Option<Instant>,
    announced: bool,
    /// Foreign processes in the service were already complained about.
    warned: bool,
}

impl Watch {
    /// The program of this process, as it is on the disk now.
    pub fn this_program() -> Self {
        let program = launched_by().or_else(|| std::env::current_exe().ok());
        let program = program.and_then(|path| Identity::of(&path).map(|id| (path, id)));
        // systemd puts there the process it started itself, so the shells and programs under a service do not match.
        let own = std::env::var("SYSTEMD_EXEC_PID").is_ok_and(|pid| pid == std::process::id().to_string());
        let promised = std::env::var("VERSO_RESTARTS").is_ok_and(|v| v == "1");
        Self { program, supervised: own && promised, ..Self::default() }
    }

    /// The program on the disk is not the one that runs, or is gone: a tool in the sandbox cannot start any more, it
    /// needs the server's own binary as its init. Queued runs wait for the new server instead of failing.
    pub fn replaced(&self) -> bool {
        let Some((path, own)) = &self.program else { return false };
        let now = Identity::of(path);
        // The name was given to another file before `this_program` looked: Linux says so itself.
        let deleted = cfg!(target_os = "linux") && std::env::current_exe().is_ok_and(|exe| !exe.exists());
        if now.as_ref() == Some(own) && !deleted {
            self.state().seen = None;
            return false;
        }
        let mut state = self.state();
        state.seen = match (now, state.seen.take()) {
            (Some(now), Some((id, since))) if id == now => Some((id, since)),
            (Some(now), _) => Some((now, Instant::now())),
            // a removed package: nothing to start
            (None, _) => None,
        };
        if !std::mem::replace(&mut state.announced, true) {
            let then = if self.supervised { "the station restarts after the work in progress" } else { "restart it" };
            eprintln!("verso-station was replaced on disk: queued runs wait, {then}");
        }
        true
    }

    /// The new version is on the disk, and this process will not make way for it by itself.
    pub fn by_hand(&self) -> bool {
        self.replaced() && (!self.supervised || !foreign().is_empty())
    }

    /// No run, engine start or anything else of the executor is left: whether to exit now.
    pub fn due(&self) -> bool {
        self.due_at(Instant::now())
    }

    fn due_at(&self, now: Instant) -> bool {
        let mut state = self.state();
        let settled = state.seen.as_ref().is_some_and(|(_, since)| now.duration_since(*since) >= SETTLE);
        if !self.supervised || !settled {
            state.drained = None;
            return false;
        }
        let drained = *state.drained.get_or_insert(now);
        if self.busy.load(Ordering::SeqCst) > 0 && now.duration_since(drained) < PATIENCE {
            return false;
        }
        // systemd ends everything in the service with it. An engine someone started inside is not ours to stop.
        let others = foreign();
        if !others.is_empty() && !std::mem::replace(&mut state.warned, true) {
            eprintln!(
                "the restart waits: it would stop other processes of this service: {others:?}. Restart it yourself"
            );
        }
        others.is_empty()
    }

    /// The runs or engine starts are not over: the wait for the answers begins after them.
    pub fn working(&self) {
        self.state().drained = None;
    }

    /// The same listener, but its connections count while they have something to send.
    pub fn listener<L>(&self, inner: L) -> Listener<L> {
        Listener { inner, busy: self.busy.clone() }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The path in the command line, or the one the shell found by name: `current_exe` has the links resolved.
fn launched_by() -> Option<PathBuf> {
    let name = PathBuf::from(std::env::args_os().next()?);
    let path = if name.components().count() > 1 {
        std::path::absolute(name).ok()?
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(&name)).find(|path| path.is_file())?
    };
    path.is_file().then_some(path)
}

/// The processes of the systemd service this one runs in that it did not start, or that were left on their own to go
/// on without it, as an engine is; none outside of a service. What still hangs below this process, such as a question
/// to the station driver, ends with it.
fn foreign() -> Vec<u32> {
    let own = std::process::id();
    let read = || {
        let groups = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        let group = groups.lines().find_map(|line| line.strip_prefix("0::/")).filter(|g| g.ends_with(".service"))?;
        std::fs::read_to_string(Path::new("/sys/fs/cgroup").join(group).join("cgroup.procs")).ok()
    };
    read().unwrap_or_default().lines().filter_map(|pid| pid.parse().ok()).filter(|pid| !descends(*pid, own)).collect()
}

/// Whether the process is `from` or was started below it; one that has just ended counts too.
fn descends(mut pid: u32, from: u32) -> bool {
    while pid != from {
        // "PID (NAME) STATE PARENT …", and the name may have brackets of its own
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return true };
        let parent = stat.rsplit(')').next().and_then(|rest| rest.split_whitespace().nth(1)?.parse().ok());
        match parent {
            Some(parent) if parent > 1 => pid = parent,
            _ => return false,
        }
    }
    true
}

/// The unit may have come with the new version too; without this systemd would start the new program by the old one.
pub async fn reload_units() {
    let reload = tokio::process::Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .status();
    match tokio::time::timeout(Duration::from_secs(10), reload).await {
        Ok(Ok(status)) if status.success() => {}
        other => eprintln!("cannot reload the units of systemd: {other:?}"),
    }
}

/// Counts the requests whose answer is not over: a chat being written, a file on its way.
pub async fn count(
    axum::extract::State(app): axum::extract::State<std::sync::Arc<crate::App>>,
    request: Request,
    next: Next,
) -> Response {
    // A call of an agent's tool waits for a run, and the run for the restart. The run is kept, the agent finds it.
    if request.uri().path() == "/mcp" {
        return next.run(request).await;
    }
    let chat = request.uri().path().starts_with("/v1/");
    let guard = Busy::new(&app.restart.busy);
    let response = next.run(request).await;
    // The streams of events last as long as their client, which connects again after a restart.
    let events =
        response.headers().get(header::CONTENT_TYPE).is_some_and(|t| t.as_bytes().starts_with(b"text/event-stream"));
    if events && !chat { response } else { response.map(|inner| Body::new(Counted { inner, _guard: guard })) }
}

struct Busy(Arc<AtomicUsize>);

impl Busy {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Counted {
    inner: Body,
    _guard: Busy,
}

impl HttpBody for Counted {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// See `Watch::listener`.
pub struct Listener<L> {
    inner: L,
    busy: Arc<AtomicUsize>,
}

impl<L: axum::serve::Listener> axum::serve::Listener for Listener<L> {
    type Io = Connection<L::Io>;
    type Addr = L::Addr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (inner, address) = self.inner.accept().await;
        (Connection { inner, busy: self.busy.clone(), unsent: None }, address)
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// The body of an answer is over as soon as the server has read it. When the network is slow, its end is still in the
/// memory of this process then, and would be lost with it. So a connection counts from a write until all is handed over
/// to the system, which delivers it even after the exit.
pub struct Connection<S> {
    inner: S,
    busy: Arc<AtomicUsize>,
    unsent: Option<Busy>,
}

impl<S> Connection<S> {
    fn writes(&mut self) -> &mut S {
        self.unsent.get_or_insert_with(|| Busy::new(&self.busy));
        &mut self.inner
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Connection<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Connection<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(self.writes()).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(self.writes()).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    /// hyper asks for it whenever its own buffer is empty.
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let result = Pin::new(&mut self.inner).poll_flush(cx);
        if result.is_ready() {
            self.unsent = None;
        }
        result
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn watch(path: &Path) -> Watch {
        Watch { program: Some((path.to_owned(), Identity::of(path).unwrap())), supervised: true, ..Watch::default() }
    }

    /// As dpkg does it: the new file is written beside the old one and takes its name.
    fn replace(path: &Path, text: &str) {
        let new = path.with_extension("new");
        std::fs::write(&new, text).unwrap();
        std::fs::rename(&new, path).unwrap();
    }

    #[test]
    fn exits_only_for_a_settled_new_program() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("program");
        std::fs::write(&program, "one").unwrap();
        let watch = watch(&program);
        let later = || Instant::now() + SETTLE;
        assert!(!watch.replaced() && !watch.due_at(later()));
        replace(&program, "two");
        assert!(watch.replaced() && !watch.due(), "it may not be complete yet");
        assert!(watch.due_at(later()));
        // removed: the queue is held, but there is nothing to restart into
        std::fs::remove_file(&program).unwrap();
        assert!(watch.replaced() && !watch.due_at(later()));
    }

    #[test]
    fn follows_the_link_it_was_started_by() {
        let dir = tempfile::tempdir().unwrap();
        for version in ["1", "2"] {
            std::fs::write(dir.path().join(version), version).unwrap();
        }
        let link = dir.path().join("program");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("1", &link).unwrap();
            let watch = watch(&link);
            assert!(!watch.replaced());
            std::os::unix::fs::symlink("2", dir.path().join("next")).unwrap();
            std::fs::rename(dir.path().join("next"), &link).unwrap();
            assert!(watch.replaced(), "the old version is still there, the link leads to the new one");
        }
    }

    #[test]
    fn answers_in_progress_hold_the_restart_only_so_long() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("program");
        std::fs::write(&program, "one").unwrap();
        let watch = watch(&program);
        replace(&program, "two");
        assert!(watch.replaced());
        watch.busy.store(1, Ordering::SeqCst);
        let start = Instant::now() + SETTLE;
        assert!(!watch.due_at(start) && !watch.due_at(start + PATIENCE / 2));
        watch.working();
        assert!(!watch.due_at(start + PATIENCE), "a run in between starts the wait anew");
        assert!(watch.due_at(start + PATIENCE * 2));
        watch.busy.store(0, Ordering::SeqCst);
        watch.working();
        assert!(watch.due_at(start + PATIENCE * 3));
    }

    #[tokio::test]
    async fn the_end_of_an_answer_waits_for_a_slow_client() {
        let watch = Watch::default();
        let busy = || watch.busy.load(Ordering::SeqCst);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        // far more than the buffers of the system take, and handed to hyper at once
        let size = 50_000_000;
        let router = axum::Router::new().route("/", axum::routing::get(move || async move { vec![7u8; size] }));
        let server = tokio::spawn(axum::serve(watch.listener(listener), router).into_future());
        let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
        client.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        client.readable().await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(busy(), 1, "the client has not read it");
        let mut read = 0;
        let mut part = vec![0; 1 << 20];
        while read < size {
            read += client.read(&mut part).await.unwrap();
        }
        for _ in 0..100 {
            if busy() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(busy(), 0, "an open connection with nothing to send holds nothing up");
        server.abort();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_is_ours_and_one_left_on_its_own_is_not() {
        let own = std::process::id();
        let mut child = std::process::Command::new("sleep").arg("5").spawn().unwrap();
        assert!(descends(child.id(), own) && !descends(own, child.id()));
        child.kill().unwrap();
        child.wait().unwrap();
        // its shell is gone, so another process has taken it over
        let left = std::process::Command::new("sh").args(["-c", "sleep 5 >/dev/null 2>&1 & echo $!"]).output().unwrap();
        let left = String::from_utf8(left.stdout).unwrap().trim().parse().unwrap();
        assert!(!descends(left, own));
    }

    #[test]
    fn nobody_would_start_an_unsupervised_station_again() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("program");
        std::fs::write(&program, "one").unwrap();
        let watch = Watch { supervised: false, ..watch(&program) };
        replace(&program, "two");
        assert!(watch.replaced() && !watch.due_at(Instant::now() + PATIENCE * 2));
    }
}
