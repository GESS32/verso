//! Isolation of tool processes. A tool runs as the same user as the server, so without it any installed tool
//! could read the server's key and tokens, the user's files and the data of other runs.
//!
//! bubblewrap gives the tool its own PID namespace and its own /dev/shm. Inside, verso-station itself is the init:
//! it starts the tool and, once the tool's process group is gone, exits, and the kernel kills whatever escaped the
//! group. Outside processes have no PID there, so the tool cannot signal them.
//!
//! Landlock limits the file system to an allow-list. It does not cover Unix sockets, through which a process could ask
//! Docker or the user's systemd to act outside the sandbox, so seccomp forbids creating them. Both are entered by the
//! tool itself: a process under Landlock cannot mount, so bubblewrap must come first.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// The first argument of verso-station when it runs as the init of a tool's namespace.
const INIT: &str = "--tool-init";

/// Programs, libraries and settings readable by every user of the system.
const SYSTEM: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/opt",
    "/etc",
    "/nix/store",
    "/proc",
    "/sys",
    // The target of /etc/resolv.conf.
    "/run/systemd/resolve",
    "/run/NetworkManager",
    "/var/cache/fontconfig",
];

/// Devices by the beginning of the name: GPUs and the harmless standard ones. Terminals and disks are not included.
/// `shm` is the run's own: bubblewrap mounts an empty one.
#[cfg(target_os = "linux")]
const DEVICES: &[&str] = &["null", "zero", "full", "random", "urandom", "shm", "dri", "kfd", "nvidia", "accel"];
/// The GPU part of `DEVICES`: a light tool does not get it.
#[cfg(target_os = "linux")]
const GPU_DEVICES: &[&str] = &["dri", "kfd", "nvidia", "accel"];

/// Environment variables passed to a tool; a name ending with `_` is a prefix.
const ENVIRONMENT: &[&str] = &[
    "PATH",
    "LANG",
    "LANGUAGE",
    "LC_",
    "TZ",
    "LD_LIBRARY_PATH",
    "OMP_",
    "CUDA_",
    "NVIDIA_",
    "HIP_",
    "HSA_",
    "ROCR_",
    "VK_",
];

pub struct Isolation {
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
    bwrap: PathBuf,
    /// The systemd-run command that puts a tool into a cgroup with limits; empty without systemd.
    limits: Vec<String>,
    /// Tools the administrator lets run without isolation, such as the machine's own scripts.
    pub trusted: std::collections::HashSet<String>,
}

/// What the init inside the namespace needs: the allow-lists and the command.
#[derive(Serialize, Deserialize)]
struct Plan {
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
    program: String,
    args: Vec<String>,
    /// Whether the GPU devices are open.
    gpu: bool,
}

impl Isolation {
    /// `secret` paths must stay out of reach of tools. Fails if the system cannot enforce the isolation.
    /// `limits` are systemd resource properties of each run's cgroup, such as `MemoryMax=8G`; none means no cgroup.
    pub fn new(read: &[PathBuf], write: &[PathBuf], secret: &[&Path], limits: &[String]) -> Result<Self> {
        let real = |path: &PathBuf| path.canonicalize().with_context(|| format!("cannot find {}", path.display()));
        let mut allowed = read.iter().map(real).collect::<Result<Vec<_>>>()?;
        allowed.extend(SYSTEM.iter().filter_map(|p| Path::new(p).canonicalize().ok()));
        let write = write.iter().map(real).collect::<Result<Vec<_>>>()?;
        for path in secret {
            let path = real(&path.to_path_buf())?;
            if let Some(open) = allowed.iter().chain(&write).find(|p| path.starts_with(p) || p.starts_with(&path)) {
                bail!("{} must be separate from {}, which tools can access", path.display(), open.display());
            }
        }
        #[cfg(not(target_os = "linux"))]
        bail!("tools can be isolated only on Linux");
        #[cfg(target_os = "linux")]
        {
            linux::ruleset(&allowed, &write, true)
                .context("this kernel cannot isolate tools, Linux 6.2 or newer with Landlock is needed")?;
            Ok(Self {
                read: allowed,
                write,
                bwrap: linux::bubblewrap()?,
                limits: linux::limits(limits)?,
                trusted: Default::default(),
            })
        }
    }

    /// Directories tools can change besides their run directory.
    pub fn writable(&self) -> &[PathBuf] {
        &self.write
    }

    pub fn can_read(&self, path: &Path) -> bool {
        let real = path.canonicalize();
        real.is_ok_and(|path| self.read.iter().chain(&self.write).any(|allowed| path.starts_with(allowed)))
    }

    /// The command that runs `program` isolated. Besides the common lists, the tool reads `read`
    /// and writes only `home`. Without `network` it has only a loopback of its own; with it, the returned `Network`
    /// must be connected right after the command starts. Without `gpu` the GPU devices are closed.
    #[allow(clippy::too_many_arguments)]
    pub fn command(
        &self,
        program: &str,
        args: &[String],
        read: &[PathBuf],
        network: bool,
        gpu: bool,
        home: &Path,
        work: &Path,
    ) -> Result<(tokio::process::Command, Option<Network>)> {
        let plan = Plan {
            read: self.read.iter().chain(read).cloned().collect(),
            write: self.write.iter().cloned().chain([home.to_path_buf()]).collect(),
            program: program.into(),
            args: args.into(),
            gpu,
        };
        let mut command = match self.limits.split_first() {
            Some((program, args)) => {
                let mut command = tokio::process::Command::new(program);
                command.args(args).arg(&self.bwrap);
                command
            }
            None => tokio::process::Command::new(&self.bwrap),
        };
        // systemd-run finds the user's systemd through these; the tool does not get them.
        for name in SYSTEMD {
            command.args(["--unsetenv", name]);
        }
        command.args(NAMESPACES);
        #[cfg(unix)]
        let network = if network { Some(Network::prepare(&mut command, home)?) } else { None };
        #[cfg(not(unix))]
        let network: Option<Network> = network.then(|| unreachable!("tools are isolated only on Linux"));
        for path in &plan.write {
            command.arg("--bind").arg(path).arg(path);
        }
        command.arg("--chdir").arg(work).arg("--");
        // Linux reports a replaced binary as "path (deleted)", and a newer one may not understand this plan.
        let exe = std::env::current_exe()?;
        if !exe.exists() {
            bail!("verso-station was replaced on disk, restart it to run tools");
        }
        // A file, not an argument: one argument is limited to 128 KiB. The tool cannot reach it before it starts.
        let plan_file = home.join("plan.json");
        std::fs::write(&plan_file, serde_json::to_vec(&plan)?)?;
        command.arg(exe).arg(INIT).arg(plan_file);
        // bubblewrap outside the namespace must outlive SIGTERM to the group: with --die-with-parent its death would
        // kill the tool at once, while the tool deserves time to finish. SIGKILL still ends everything.
        #[cfg(unix)]
        // SAFETY: `signal` is allowed between `fork` and `exec`.
        unsafe {
            command.pre_exec(|| {
                libc::signal(libc::SIGTERM, libc::SIG_IGN);
                Ok(())
            });
        }
        command.env_clear();
        for (name, value) in std::env::vars_os() {
            let text = name.to_string_lossy();
            let systemd = !self.limits.is_empty() && SYSTEMD.contains(&&*text);
            if systemd || ENVIRONMENT.iter().any(|e| *e == text || (e.ends_with('_') && text.starts_with(e))) {
                command.env(name, value);
            }
        }
        command.env("HOME", work).env("TMPDIR", work);
        Ok((command, network))
    }
}

/// The network of a tool that asked for one: slirp4netns connects its namespace to the internet and the local
/// network, but not to the services on the loopback of the server's machine. Those often have no password:
/// Strata, ComfyUI, the server itself.
#[cfg(not(unix))]
pub struct Network;

#[cfg(not(unix))]
impl Network {
    pub async fn connect(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(unix)]
pub struct Network {
    /// bubblewrap reports the namespace's PID here, then waits for a byte in `release` before starting the tool.
    info: std::io::PipeReader,
    release: std::io::PipeWriter,
    /// The other ends belong to bubblewrap and are closed here once it has started.
    theirs: Vec<std::os::fd::OwnedFd>,
    slirp: Option<tokio::process::Child>,
}

/// The DNS server slirp4netns provides inside the namespace.
#[cfg(unix)]
const SLIRP_DNS: &str = "nameserver 10.0.2.3\n";

#[cfg(unix)]
impl Network {
    fn prepare(command: &mut tokio::process::Command, home: &Path) -> Result<Self> {
        use std::os::fd::AsRawFd;
        let (info, info_theirs) = std::io::pipe()?;
        let (release_theirs, release) = std::io::pipe()?;
        let fds = [info_theirs.as_raw_fd(), release_theirs.as_raw_fd()];
        command.arg("--info-fd").arg(fds[0].to_string()).arg("--block-fd").arg(fds[1].to_string());
        // The machine's resolver is usually on its loopback, which the tool cannot reach.
        let resolv = home.join("resolv.conf");
        std::fs::write(&resolv, SLIRP_DNS)?;
        command.arg("--ro-bind").arg(resolv).arg("/etc/resolv.conf");
        inherit(command, fds);
        Ok(Self { info, release, theirs: vec![info_theirs.into(), release_theirs.into()], slirp: None })
    }

    /// Connect the namespace and let the tool start. slirp4netns lives as long as this value.
    pub async fn connect(&mut self) -> Result<()> {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        self.theirs.clear();
        let mut info = self.info.try_clone()?;
        let pid = tokio::task::spawn_blocking(move || child_pid(&mut info)).await??;
        let (mut ready, ready_theirs) = std::io::pipe()?;
        let fd = ready_theirs.as_raw_fd();
        let mut slirp = tokio::process::Command::new("slirp4netns");
        slirp
            .args(["--configure", "--mtu=65520", "--disable-host-loopback", "--netns-type=path"])
            .arg(format!("--ready-fd={fd}"))
            .arg(format!("--userns-path=/proc/{pid}/ns/user"))
            .args([format!("/proc/{pid}/ns/net"), "tap0".into()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        inherit(&mut slirp, [fd]);
        self.slirp = Some(slirp.spawn().context("cannot start slirp4netns")?);
        drop(ready_theirs);
        let wait = tokio::task::spawn_blocking(move || ready.read(&mut [0]));
        if !matches!(tokio::time::timeout(std::time::Duration::from_secs(10), wait).await, Ok(Ok(Ok(1)))) {
            bail!("slirp4netns could not connect the tool's network");
        }
        self.release.write_all(b"1")?;
        Ok(())
    }
}

/// The PID bubblewrap reports as JSON once the namespaces exist.
#[cfg(unix)]
fn child_pid(info: &mut impl std::io::Read) -> Result<i32> {
    let mut text = Vec::new();
    let mut chunk = [0; 1024];
    while !text.contains(&b'}') {
        let n = info.read(&mut chunk)?;
        if n == 0 {
            bail!("bubblewrap stopped before creating the namespaces");
        }
        text.extend_from_slice(&chunk[..n]);
    }
    let value: serde_json::Value = serde_json::from_slice(&text)?;
    let pid = value["child-pid"].as_i64().context("bubblewrap did not report the PID")?;
    Ok(pid as i32)
}

/// Let the started program inherit these descriptors.
#[cfg(unix)]
fn inherit<const N: usize>(command: &mut tokio::process::Command, fds: [std::os::fd::RawFd; N]) {
    // SAFETY: after `fork` the closure only makes system calls.
    unsafe {
        command.pre_exec(move || {
            for fd in fds {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

/// The whole file system read-only, so that permissions and times of files cannot change either: Landlock does not
/// cover them. Devices as they are, an empty /dev/shm, a new /proc for the new PID namespace, no network. The user
/// namespace is what lets an ordinary user create the others; seccomp keeps the tool from making its own. The init of
/// the namespace is verso-station, not bubblewrap's own, which would wait for escaped processes.
const NAMESPACES: &[&str] = &[
    // The tool ends with the server, even when the server is killed.
    "--die-with-parent",
    "--unshare-user",
    "--unshare-net",
    "--unshare-pid",
    // System V shared memory, semaphores and message queues of other programs of this user.
    "--unshare-ipc",
    "--as-pid-1",
    "--ro-bind",
    "/",
    "/",
    "--dev-bind",
    "/dev",
    "/dev",
    "--tmpfs",
    "/dev/shm",
    "--proc",
    "/proc",
];

const SYSTEMD: [&str; 2] = ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"];

/// Call first in `main`: if this process is the init of a tool's namespace, it never returns.
pub fn init_if_asked() {
    let mut args = std::env::args();
    if args.nth(1).as_deref() != Some(INIT) {
        return;
    }
    #[cfg(target_os = "linux")]
    {
        linux::die_with_parent();
        let result = args.next().context("no plan").and_then(|path| {
            let plan = std::fs::read(&path)?;
            let _ = std::fs::remove_file(&path);
            Ok(serde_json::from_slice(&plan)?)
        });
        let code = match result.and_then(linux::start) {
            Ok(tool) => linux::init(tool),
            Err(e) => {
                eprintln!("cannot start the tool: {e:#}");
                127
            }
        };
        std::process::exit(code);
    }
    #[cfg(not(target_os = "linux"))]
    std::process::exit(127);
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::time::Duration;

    use landlock::{
        ABI, Access, AccessFs, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreated,
        RulesetCreatedAttr, RulesetError, Scope,
    };
    use libc::{BPF_ABS, BPF_ALU, BPF_AND, BPF_JEQ, BPF_JGE, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, sock_filter};

    use super::*;

    /// The first version that also protects files from being truncated.
    const REQUIRED: ABI = ABI::V3;
    const LATEST: ABI = ABI::V6;

    /// Everything not listed here is inaccessible to the process that enters the ruleset.
    pub fn ruleset(read: &[PathBuf], write: &[PathBuf], gpu: bool) -> Result<OwnedFd> {
        let all = AccessFs::from_all(LATEST);
        let mut rules = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(AccessFs::from_all(REQUIRED))?
            .set_compatibility(CompatLevel::BestEffort)
            .handle_access(all)?
            .scope(Scope::from_all(LATEST))?
            .create()?;
        for path in read {
            rules = allow(rules, path, AccessFs::from_read(LATEST))?;
        }
        for path in write {
            rules = allow(rules, path, all)?;
        }
        for entry in std::fs::read_dir("/dev")?.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let open = |list: &[&str]| list.iter().any(|d| name.starts_with(d));
            if open(DEVICES) && (gpu || !open(GPU_DEVICES)) {
                rules = allow(rules, &entry.path(), all)?;
            }
        }
        Option::<OwnedFd>::from(rules).context("Landlock is turned off")
    }

    fn allow(rules: RulesetCreated, path: &Path, access: landlock::BitFlags<AccessFs>) -> Result<RulesetCreated> {
        let target = PathFd::new(path).with_context(|| format!("cannot open {}", path.display()))?;
        // Rights that make sense only for directories cannot be given to a file.
        let access = if path.is_dir() { access } else { access & AccessFs::from_file(LATEST) };
        rules.add_rule(PathBeneath::new(target, access)).map_err(|e: RulesetError| e.into())
    }

    /// Find bubblewrap and make sure it can create the namespaces here.
    pub fn bubblewrap() -> Result<PathBuf> {
        let hint = "install bubblewrap (apt install bubblewrap)";
        let path = std::env::var_os("PATH").unwrap_or_default();
        let bwrap = std::env::split_paths(&path).map(|d| d.join("bwrap")).find(|p| p.is_file());
        let bwrap = bwrap.with_context(|| format!("bwrap was not found, {hint}"))?;
        let out = std::process::Command::new(&bwrap).args(NAMESPACES).args(["--", "true"]).output()?;
        if !out.status.success() {
            let text = String::from_utf8_lossy(&out.stderr);
            bail!("bubblewrap cannot create namespaces: {}. User namespaces may be disabled or blocked", text.trim());
        }
        Ok(bwrap)
    }

    /// The systemd-run command that puts each run into a cgroup of the user's systemd with these properties.
    /// A limit the administrator asked for is never dropped silently: without systemd the server does not start.
    pub fn limits(properties: &[String]) -> Result<Vec<String>> {
        if properties.is_empty() {
            return Ok(vec![]);
        }
        let mut limits = ["systemd-run", "--user", "--scope", "--quiet", "--collect"].map(String::from).to_vec();
        // Without OOMPolicy=continue systemd would stop the whole scope with SIGTERM and hide the reason.
        for property in properties.iter().cloned().chain(["OOMPolicy=continue".into()]) {
            limits.extend(["-p".into(), property]);
        }
        let out = std::process::Command::new(&limits[0]).args(&limits[1..]).arg("true").output();
        let error = match out {
            Ok(out) if out.status.success() => return Ok(limits),
            Ok(out) => String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            Err(e) => e.to_string(),
        };
        bail!("cannot limit tools ({}) through the user's systemd: {error}", properties.join(", "))
    }

    /// Start the tool in its own process group under Landlock and seccomp. Returns its PID.
    pub fn start(plan: Plan) -> Result<i32> {
        let rules = ruleset(&plan.read, &plan.write, plan.gpu)?;
        let filter = filter();
        let mut command = std::process::Command::new(&plan.program);
        command.args(&plan.args);
        // SAFETY: after `fork` the closure only makes system calls and does not allocate memory.
        unsafe {
            command.pre_exec(move || {
                let program = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_ptr().cast_mut() };
                // The server's bubblewrap ignores SIGTERM, and ignored signals are inherited.
                for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGUSR1] {
                    libc::signal(signal, libc::SIG_DFL);
                }
                libc::prctl(libc::PR_SET_PDEATHSIG, 0);
                check(libc::setpgid(0, 0).into())?;
                check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
                check(libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0))?;
                check(libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program).into())
            });
        }
        let child = command.spawn().with_context(|| format!("cannot start {}", plan.program))?;
        Ok(child.id() as i32)
    }

    extern "C" fn parent_died(_: libc::c_int) {
        // SAFETY: `_exit` is async-signal-safe. The kernel then kills everything left in the namespace.
        unsafe { libc::_exit(137) };
    }

    /// End the namespace when bubblewrap outside it dies, and with it the server. --die-with-parent cannot do it
    /// for the init: a namespace's init gets only the signals it handles.
    /// ponytail: if bubblewrap dies before this call, the tool runs until it finishes; closing that needs a pidfd.
    pub fn die_with_parent() {
        // SAFETY: the handler only calls `_exit`.
        unsafe {
            libc::signal(libc::SIGUSR1, parent_died as *const () as libc::sighandler_t);
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGUSR1);
        }
    }

    static TOOL: AtomicI32 = AtomicI32::new(0);
    /// Set once the server asks the tool to stop: then the server decides how long its processes may take.
    static STOPPING: AtomicBool = AtomicBool::new(false);
    /// How long processes of the group may outlive the tool when it finishes on its own.
    const LINGER: Duration = Duration::from_secs(1);

    extern "C" fn forward(signal: libc::c_int) {
        STOPPING.store(true, Ordering::Relaxed);
        // SAFETY: `kill` is async-signal-safe.
        unsafe { libc::kill(-TOOL.load(Ordering::Relaxed), signal) };
    }

    /// The init's work: pass the server's signals to the tool's group, reap orphans, and return the tool's exit code
    /// once the group is gone. Processes that left the group die with this process.
    pub fn init(tool: i32) -> i32 {
        TOOL.store(tool, Ordering::Relaxed);
        // The init of a namespace gets a signal from outside only if it has a handler.
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            // SAFETY: the handler only calls `kill`.
            unsafe { libc::signal(signal, forward as *const () as libc::sighandler_t) };
        }
        let mut code = None;
        let mut finished = None;
        loop {
            let mut status = 0;
            // SAFETY: plain system calls.
            unsafe {
                loop {
                    let pid = libc::waitpid(-1, &mut status, libc::WNOHANG);
                    if pid <= 0 {
                        break;
                    }
                    if pid == tool {
                        let signaled = libc::WIFSIGNALED(status);
                        code = Some(if signaled { 128 + libc::WTERMSIG(status) } else { libc::WEXITSTATUS(status) });
                        finished = Some(std::time::Instant::now());
                    }
                }
                // A background process left in the group would otherwise keep the run going forever.
                if finished.is_some_and(|t| t.elapsed() > LINGER) && !STOPPING.load(Ordering::Relaxed) {
                    libc::kill(-tool, libc::SIGKILL);
                }
                if let Some(code) = code
                    && libc::kill(-tool, 0) != 0
                {
                    if out_of_memory() {
                        eprintln!("The tool ran out of memory: the limit for a run is set by --tool-memory");
                    }
                    return code;
                }
            }
            // ponytail: polling, as no system call waits for a process group; 50 ms per run is negligible.
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Whether the kernel killed a process of this run's cgroup for exceeding its memory limit.
    fn out_of_memory() -> bool {
        let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let Some(path) = cgroup.trim().strip_prefix("0::") else { return false };
        let events = std::fs::read_to_string(format!("/sys/fs/cgroup{path}/memory.events")).unwrap_or_default();
        events.lines().any(|line| line.strip_prefix("oom_kill ").is_some_and(|n| n != "0"))
    }

    fn check(result: libc::c_long) -> io::Result<()> {
        if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    }

    #[cfg(target_arch = "x86_64")]
    const ARCHITECTURE: u32 = 0xC000_003E;
    #[cfg(target_arch = "aarch64")]
    const ARCHITECTURE: u32 = 0xC000_00B7;

    /// Refuse Unix sockets and the ways around the refusal: other system call tables and io_uring.
    fn filter() -> Vec<sock_filter> {
        // Offsets in `seccomp_data`; the low half of an argument comes first on little-endian machines.
        const NUMBER: u32 = 0;
        const ARCH: u32 = 4;
        const ARGUMENT: [u32; 2] = [16, 24];
        let op = |code: u32, k: u32| sock_filter { code: code as u16, jt: 0, jf: 0, k };
        let load = |offset| op(BPF_LD | BPF_W | BPF_ABS, offset);
        let refuse = |error: i32| op(BPF_RET | BPF_K, libc::SECCOMP_RET_ERRNO | error as u32);
        // Skip `skip` operations unless the condition holds.
        let unless = |condition: u32, k: u32, skip: u8| sock_filter { jf: skip, ..op(BPF_JMP | condition | BPF_K, k) };
        vec![
            load(ARCH),
            sock_filter { jt: 1, ..op(BPF_JMP | BPF_JEQ | BPF_K, ARCHITECTURE) },
            refuse(libc::EPERM),
            // The x32 table on x86_64; other architectures have no such numbers.
            load(NUMBER),
            unless(BPF_JGE, 0x4000_0000, 1),
            refuse(libc::EPERM),
            unless(BPF_JEQ, libc::SYS_io_uring_setup as u32, 1),
            refuse(libc::EPERM),
            // Kernel interfaces tools do not need and attacks on the kernel often use. ENOSYS lets programs fall back.
            unless(BPF_JEQ, libc::SYS_bpf as u32, 1),
            refuse(libc::ENOSYS),
            unless(BPF_JEQ, libc::SYS_perf_event_open as u32, 1),
            refuse(libc::ENOSYS),
            unless(BPF_JEQ, libc::SYS_userfaultfd as u32, 1),
            refuse(libc::ENOSYS),
            unless(BPF_JEQ, libc::SYS_keyctl as u32, 1),
            refuse(libc::ENOSYS),
            unless(BPF_JEQ, libc::SYS_add_key as u32, 1),
            refuse(libc::ENOSYS),
            unless(BPF_JEQ, libc::SYS_request_key as u32, 1),
            refuse(libc::ENOSYS),
            // Nested user namespaces are a usual way to reach kernel bugs. clone3 keeps its flags in memory, which
            // the filter cannot read; on ENOSYS the C library falls back to clone.
            unless(BPF_JEQ, libc::SYS_clone3 as u32, 1),
            refuse(libc::ENOSYS),
            sock_filter { jt: 1, ..op(BPF_JMP | BPF_JEQ | BPF_K, libc::SYS_unshare as u32) },
            unless(BPF_JEQ, libc::SYS_clone as u32, 4),
            load(ARGUMENT[0]),
            op(BPF_ALU | BPF_AND | BPF_K, libc::CLONE_NEWUSER as u32),
            unless(BPF_JEQ, libc::CLONE_NEWUSER as u32, 1),
            refuse(libc::EPERM),
            load(NUMBER),
            unless(BPF_JEQ, libc::SYS_socket as u32, 3),
            load(ARGUMENT[0]),
            unless(BPF_JEQ, libc::AF_UNIX as u32, 1),
            refuse(libc::EACCES),
            // A datagram socket from a pair can still be connected elsewhere, a stream one cannot. Only stream types
            // pass: the kernel turns SOCK_RAW of AF_UNIX into SOCK_DGRAM.
            load(NUMBER),
            unless(BPF_JEQ, libc::SYS_socketpair as u32, 5),
            load(ARGUMENT[1]),
            op(BPF_ALU | BPF_AND | BPF_K, 0xF),
            sock_filter { jt: 2, ..op(BPF_JMP | BPF_JEQ | BPF_K, libc::SOCK_STREAM as u32) },
            sock_filter { jt: 1, ..op(BPF_JMP | BPF_JEQ | BPF_K, libc::SOCK_SEQPACKET as u32) },
            refuse(libc::EACCES),
            op(BPF_RET | BPF_K, libc::SECCOMP_RET_ALLOW),
        ]
    }
}
