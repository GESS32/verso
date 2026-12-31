//! verso-station is Verso Station, the program on the station: it accepts files, executes tool runs and serves the results.

use std::fs::{self, File};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use verso_api::HttpsAccess;
use verso_station::chat::Engine;
use verso_station::isolation::Isolation;
use verso_station::{App, Engines, ReadLimits, executor, http, janitor, random_token, restart, tls, write_private};

#[derive(Parser)]
#[command(version, about = "Verso Station: runs AI jobs and tools on this computer")]
struct Args {
    /// Address for clients on this machine: plain HTTP, loopback only
    #[arg(long, env = "VERSO_LISTEN", default_value = "127.0.0.1:8790")]
    listen: SocketAddr,
    /// Also accept clients from the network over HTTPS on these addresses, for example 192.168.1.10:8443 at home and
    /// 100.101.102.103:8443 in a tailnet; [::]:8443 is every address, IPv4 and IPv6. An address whose interface is not
    /// up yet is taken once it appears
    #[arg(long, env = "VERSO_LISTEN_HTTPS", value_name = "ADDR", value_delimiter = ',')]
    listen_https: Vec<SocketAddr>,
    /// Names clients reach the server by, for pairing codes: pc.local, pc.tailnet-name.ts.net. By default the
    /// --listen-https addresses
    #[arg(long, env = "VERSO_ADDRESS", value_name = "HOST[:PORT]", value_delimiter = ',', requires = "listen_https")]
    address: Vec<String>,
    /// Your own certificate chain in PEM. By default clients verify the fingerprint of a key created by the server
    #[arg(long, env = "VERSO_TLS_CERT", value_name = "FILE", requires_all = ["tls_key", "listen_https"])]
    tls_cert: Option<PathBuf>,
    #[arg(long, env = "VERSO_TLS_KEY", value_name = "FILE", requires = "tls_cert")]
    tls_key: Option<PathBuf>,
    /// Directory for state and files
    #[arg(long, env = "VERSO_DATA_DIR", default_value_os_t = default_data_dir())]
    data_dir: PathBuf,
    /// Access token file, created on first start [default: DATA_DIR/token]
    #[arg(long, env = "VERSO_TOKEN_FILE")]
    token_file: Option<PathBuf>,
    /// Administrator token file: allows installing tools [default: DATA_DIR/admin-token]
    #[arg(long, env = "VERSO_ADMIN_TOKEN_FILE")]
    admin_token_file: Option<PathBuf>,
    /// Keep tools away from everything except system directories, their package, input files and a temporary directory
    #[arg(long, env = "VERSO_TOOL_ISOLATION", value_enum, default_value = "on")]
    tool_isolation: Switch,
    /// Run these tools without isolation, for example the machine's own scripts that manage services. Repeatable
    #[arg(long, env = "VERSO_TOOL_TRUST", value_name = "TOOL_ID", value_delimiter = ',')]
    tool_trust: Vec<String>,
    /// Let all tools read this directory too, for example one with models. Repeatable
    #[arg(long, env = "VERSO_TOOL_READ", value_name = "PATH", value_delimiter = ',')]
    tool_read: Vec<PathBuf>,
    /// Let all tools read and change this directory, for example a cache. Repeatable
    #[arg(long, env = "VERSO_TOOL_WRITE", value_name = "PATH", value_delimiter = ',')]
    tool_write: Vec<PathBuf>,
    /// Limit memory of one run with all its processes, without swap: bytes with K, M, G or T, or a percentage
    /// of RAM. Not limited by default. Limits need isolation and the user's systemd
    #[arg(long, env = "VERSO_TOOL_MEMORY", value_name = "SIZE")]
    tool_memory: Option<String>,
    /// Limit processes and threads of one run, for example 4096 against fork bombs. Not limited by default
    #[arg(long, env = "VERSO_TOOL_TASKS", value_name = "N")]
    tool_tasks: Option<u32>,
    /// Limit processor time of one run: 400% is four cores. Not limited by default
    #[arg(long, env = "VERSO_TOOL_CPU", value_name = "PERCENT")]
    tool_cpu: Option<String>,
    /// Stop a run when less than this many MiB are left on the disk with the data or a --tool-write directory.
    /// 0, the default, turns the check off
    #[arg(long, env = "VERSO_DISK_RESERVE", value_name = "MIB", default_value_t = 0)]
    disk_reserve: u64,
    /// OpenAI-compatible chat engine behind /v1, for example Strata on http://127.0.0.1:8080
    #[arg(long, env = "VERSO_CHAT_URL", value_name = "URL")]
    chat_url: Option<String>,
    /// File with the chat engine's own key, if it needs one. Clients' tokens are never passed to the engine
    #[arg(long, env = "VERSO_CHAT_KEY_FILE", value_name = "FILE", requires = "chat_url")]
    chat_key_file: Option<PathBuf>,
    /// Whether the chat engine may be given the station's tools (the server-side tool loop of /v1, header
    /// X-Verso-Tools); off for an engine without tool calls
    #[arg(long, env = "VERSO_CHAT_TOOLS", value_enum, default_value = "on")]
    chat_tools: Switch,
    /// Tool that reads the documents in chat requests, for example verso/document-text: the engine gets their text, and
    /// pictures of the pages without text. By default documents go to the engine as they came
    #[arg(long, env = "VERSO_CHAT_DOCUMENTS", value_name = "TOOL_ID", requires = "chat_url")]
    chat_documents: Option<String>,
    /// ComfyUI for tools that are its workflows, for example http://127.0.0.1:8188. Their runs wait while it is stopped
    #[arg(long, env = "VERSO_COMFYUI_URL", value_name = "URL")]
    comfyui_url: Option<String>,
    /// Program that starts and stops this machine's engines and runs its actions (docs/engines.md, station driver).
    /// It runs outside the sandbox. Without it clients see the engines but cannot control them
    #[arg(long, env = "VERSO_STATION_DRIVER", value_name = "PROGRAM")]
    station_driver: Option<PathBuf>,
    /// Program that tells which private networks, such as Tailscale, this computer is in (docs/tools.md, networks).
    /// By default verso-station-driver beside this program, if there is one. A network takes connections only after
    /// the administrator turns it on
    #[arg(long, env = "VERSO_NETWORK_DRIVER", value_name = "PROGRAM")]
    network_driver: Option<PathBuf>,
    /// Directory with this station's ready pipelines, JSON files that clients start by their form (docs/tools.md,
    /// pipelines). Repeatable
    #[arg(long, env = "VERSO_PIPELINES", value_name = "DIR", value_delimiter = ',')]
    pipelines: Vec<PathBuf>,
    /// What the /v1 journal keeps: the metadata of every request, or nothing
    #[arg(long, env = "VERSO_REQUEST_LOG", default_value = "metadata", value_parser = parse_request_log)]
    request_log: verso_station::chat::RequestLog,
    /// Journal rows older than this many days are removed hourly; 0 keeps them
    #[arg(long, env = "VERSO_JOURNAL_DAYS", default_value_t = 30)]
    journal_days: i64,
    /// Seconds between readings of the performance journal; 0 turns it off
    #[arg(long, env = "VERSO_PERF_EVERY", default_value_t = 60)]
    perf_every: u64,
    /// Seconds after which a run whose tool said it is busy (its busy_exit_code) is tried again,
    /// and a pipeline step whose service or engine went away; its second retry waits four times as long
    #[arg(long, env = "VERSO_BUSY_RETRY", default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=86_400))]
    busy_retry: u64,
    /// Characters of one portion the built-in tool read_file gives a model
    #[arg(long, env = "VERSO_READ_CHARS", default_value_t = 6000, value_parser = clap::value_parser!(u32).range(1..))]
    read_chars: u32,
    /// The largest portion read_file gives, in characters; a larger max_chars is lowered to it
    #[arg(long, env = "VERSO_READ_MAX_CHARS", default_value_t = 20000, value_parser = clap::value_parser!(u32).range(1..))]
    read_max_chars: u32,
    /// The largest file read_file reads, in bytes
    #[arg(long, env = "VERSO_READ_MAX_BYTES", default_value_t = 8_388_608, value_parser = clap::value_parser!(u64).range(1..))]
    read_max_bytes: u64,
    /// Milliseconds a station reading is shared and between readings for /station/stream; runs waiting for an engine
    /// ask again every 2.5 of these
    #[arg(long, env = "VERSO_STATION_POLL_MS", default_value_t = 2000, value_parser = clap::value_parser!(u64).range(50..=60_000))]
    station_poll_ms: u64,
    /// Minutes the runs of one station engine may go in a row while an allowed run waits for another engine; then the
    /// engines switch, and the stopped one comes back for the runs it left. 0 means no limit
    #[arg(long, env = "VERSO_ENGINE_TURN_MINUTES", default_value_t = 60, value_parser = clap::value_parser!(u64).range(0..=10_080))]
    engine_turn_minutes: u64,
    /// Look once a day at Verso's releases on GitHub and tell the clients about a newer station. Nothing is installed
    #[arg(long, env = "VERSO_UPDATE_CHECK", value_enum, default_value = "on")]
    update_check: Switch,
    /// Another place with the same list of releases, for a mirror and the checks
    #[arg(long, env = "VERSO_UPDATE_URL", value_name = "URL", default_value = verso_station::releases::RELEASES, hide = true)]
    update_url: String,
    /// The folder with the sockets of the update service, for the checks
    #[arg(long, env = "VERSO_UPGRADE_SOCKETS", value_name = "DIR", default_value = verso_station::upgrade::SOCKETS, hide = true)]
    upgrade_sockets: PathBuf,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Switch {
    On,
    Off,
}

/// `--request-log`: the metadata of every request, or nothing at all.
fn parse_request_log(text: &str) -> Result<verso_station::chat::RequestLog, String> {
    match text {
        "off" => Ok(verso_station::chat::RequestLog::Off),
        "metadata" => Ok(verso_station::chat::RequestLog::Metadata),
        other => Err(format!("expected off or metadata, got {other:?}")),
    }
}

fn default_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir).join("verso");
    }
    std::env::home_dir().unwrap_or_default().join(".local/share/verso")
}

fn main() -> Result<ExitCode> {
    // Before anything else: a package may come at any moment.
    let program = restart::Watch::this_program();
    // Before the runtime starts: the init of a tool's namespace must stay a single-threaded process.
    verso_station::isolation::init_if_asked();
    tokio::runtime::Runtime::new()?.block_on(serve(program))
}

async fn serve(program: restart::Watch) -> Result<ExitCode> {
    let args = Args::parse();
    if !args.listen.ip().is_loopback() {
        bail!("{} is not a loopback address: use --listen-https for network access", args.listen);
    }
    create_private_dir(&args.data_dir)?;
    let data = fs::canonicalize(&args.data_dir)?;

    // A second server on the same data would execute the same queue and treat the other's runs as interrupted.
    let lock = File::create(data.join("lock"))?;
    if lock.try_lock().is_err() {
        bail!("{} is already used by another verso-station", data.display());
    }

    let token_file = args.token_file.clone().unwrap_or_else(|| data.join("token"));
    let token = load_token(&token_file)?;
    let admin_token_file = args.admin_token_file.clone().unwrap_or_else(|| data.join("admin-token"));
    let admin_token = load_token(&admin_token_file)?;
    if token == admin_token {
        bail!("the client token and the administrator token must differ");
    }

    let isolation = isolation(&args, &[&data, &token_file, &admin_token_file])?;
    let identity = match (&args.listen_https[..], &args.tls_cert, &args.tls_key) {
        ([], _, _) => None,
        (_, Some(cert), Some(key)) => Some(tls::Identity::load(cert, key)?),
        _ => Some(tls::Identity::own(&data.join("tls-key.pem"))?),
    };
    let access = identity.as_ref().map(|identity| https_access(&args, identity));
    let engines = engines(&args)?;
    // The program beside this one is looked for once: a package update may leave `current_exe` naming the new version.
    let network_driver = network_driver(&args)?;
    let mut app = App::open(&data, token, admin_token, access, isolation, args.disk_reserve << 20, engines).await?;
    {
        let state = Arc::get_mut(&mut app).expect("the state is not shared yet");
        state.request_log = args.request_log;
        state.documents.tool = args.chat_documents.filter(|id| !id.is_empty());
        state.journal_days = args.journal_days.max(0);
        state.perf_every = args.perf_every;
        state.busy_retry = args.busy_retry;
        state.read_limits = ReadLimits {
            chars: args.read_chars as usize,
            max_chars: args.read_max_chars as usize,
            max_bytes: args.read_max_bytes,
        };
        state.templates = verso_station::templates::Templates::new(args.pipelines);
        state.station_poll = std::time::Duration::from_millis(args.station_poll_ms);
        state.engine_turn = std::time::Duration::from_secs(args.engine_turn_minutes * 60);
        state.restart = program;
        state.upgrade = verso_station::upgrade::Upgrade::sockets(args.upgrade_sockets);
        if let Some(program) = &network_driver {
            let driver = std::sync::Arc::new(verso_station::station::Command(program.clone()))
                as std::sync::Arc<dyn verso_station::station::Driver>;
            state.networks =
                verso_station::networks::Networks::new(driver, identity.clone(), args.listen_https.clone());
        }
    }
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("cannot listen on {}", args.listen))?;
    let address = format!("http://{}", listener.local_addr()?);
    eprintln!("verso-station {} on {address}", verso_station::version());
    // The CLI and dev/update.sh on this machine find the server here, whatever --listen says.
    std::fs::write(data.join("address"), format!("{address}\n"))?;
    restart::started();
    eprintln!("token file: {}", token_file.display());
    announce(&app);

    // Separate tasks: long work in the executor does not delay accepting connections.
    let mut executor = tokio::spawn(executor::run_loop(app.clone()));
    let mut janitor = tokio::spawn(janitor(app.clone()));
    // checks and installs engine updates by the administrator's policy; nothing without a station driver
    tokio::spawn(verso_station::updates::run(app.clone()));
    // nothing is opened here until the administrator turns a private network on
    tokio::spawn(verso_station::networks::run(app.clone()));
    if args.update_check == Switch::On {
        tokio::spawn(verso_station::releases::run(app.clone(), args.update_url));
    }
    let mut perf = (app.perf_every > 0).then(|| {
        tokio::spawn(verso_station::perf_sampler(app.clone(), std::time::Duration::from_secs(app.perf_every)))
    });
    let network = {
        let router = http::network_router(app.clone());
        let serve = args.listen_https.iter().filter_map(|&address| {
            let (identity, router, app) = (identity.clone()?, router.clone(), app.clone());
            Some(Box::pin(async move {
                let listener = app.restart.listener(listen(address, &identity).await);
                tls::serve(listener, router, tls::IDLE).await
            }))
        });
        let serve: Vec<_> = serve.collect();
        async move {
            match serve.is_empty() {
                true => std::future::pending().await,
                false => drop(futures_util::future::select_all(serve).await),
            }
        }
    };
    // Shutdown does not wait for open connections.
    let result = tokio::select! {
        r = axum::serve(app.restart.listener(listener), http::router(app.clone())) => r.map(|()| ExitCode::SUCCESS).map_err(Into::into),
        () = network => Ok(ExitCode::SUCCESS),
        r = &mut executor => match r {
            Ok(()) => {
                eprintln!("nothing is in progress: restarting into the new version");
                restart::reload_units().await;
                Ok(ExitCode::from(restart::EXIT_CODE))
            }
            Err(e) => Err(anyhow::anyhow!("the executor stopped: {e}")),
        },
        r = &mut janitor => Err(anyhow::anyhow!("the cleanup task stopped: {r:?}")),
        r = async {
            match &mut perf {
                Some(handle) => handle.await,
                None => std::future::pending().await,
            }
        } => Err(anyhow::anyhow!("the load journal stopped: {r:?}")),
        _ = stop_signal() => {
            eprintln!("stopping");
            Ok(ExitCode::SUCCESS)
        }
    };
    // The tool's process ends together with the executor.
    if !executor.is_finished() {
        executor.abort();
        let _ = executor.await;
    }
    result
}

/// Devices find a `.local` name by mDNS, which may give only an IPv6 address; the connection is then refused.
fn only_ipv4_for_local_names(listen: &[String], urls: &[String]) -> bool {
    let local = |url: &String| {
        let host = url.trim_start_matches("https://").rsplit_once(':').map_or("", |(host, _)| host);
        host.trim_end_matches('.').ends_with(".local")
    };
    listen.iter().any(|a| a.starts_with("0.0.0.0:"))
        && !listen.iter().any(|a| a.starts_with('['))
        && urls.iter().any(local)
}

/// An address on an interface that is not up yet, such as a VPN's, is taken once it appears; the rest work meanwhile.
async fn listen(address: SocketAddr, identity: &tls::Identity) -> tls::Listener {
    let mut warned = false;
    loop {
        match tls::Listener::bind(address, identity).await {
            Ok(listener) => {
                if warned {
                    eprintln!("now listening on {address}");
                }
                return listener;
            }
            Err(e) if !warned => {
                eprintln!("{e:#}; trying again every 10 s");
                warned = true;
            }
            Err(_) => {}
        }
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    }
}

/// The sandbox of tools, `None` with `--tool-isolation off`. `own_files` are the server's: no tool may read them.
fn isolation(args: &Args, own_files: &[&Path]) -> Result<Option<Isolation>> {
    // systemd resource properties of a run's cgroup.
    let mut limits = vec![];
    if let Some(memory) = &args.tool_memory {
        limits.extend([format!("MemoryMax={memory}"), "MemorySwapMax=0".into()]);
    }
    limits.extend(args.tool_tasks.map(|n| format!("TasksMax={n}")));
    limits.extend(args.tool_cpu.as_ref().map(|cpu| format!("CPUQuota={cpu}")));
    if args.tool_isolation == Switch::On {
        let mut secret = own_files.to_vec();
        secret.extend(args.tls_key.as_deref());
        secret.extend(args.chat_key_file.as_deref());
        let isolation = Isolation::new(&args.tool_read, &args.tool_write, &secret, &limits);
        let mut isolation = isolation.context("to run tools without isolation, start with --tool-isolation off")?;
        if !args.tool_trust.is_empty() {
            eprintln!("warning: these tools run without isolation: {}", args.tool_trust.join(", "));
        }
        isolation.trusted = args.tool_trust.iter().cloned().collect();
        Ok(Some(isolation))
    } else {
        if !limits.is_empty() {
            bail!("--tool-memory, --tool-tasks and --tool-cpu work only with tool isolation");
        }
        eprintln!(
            "warning: tools are not isolated and can read everything this user can, including the server's tokens"
        );
        Ok(None)
    }
}

/// Where clients of the network find the server.
fn https_access(args: &Args, identity: &tls::Identity) -> HttpsAccess {
    let port = args.listen_https[0].port();
    let urls = match &args.address[..] {
        [] => args
            .listen_https
            .iter()
            .filter(|a| !a.ip().is_unspecified())
            .map(|a| verso_api::https_url(&a.to_string(), port))
            .collect(),
        names => names.iter().map(|name| verso_api::https_url(name, port)).collect(),
    };
    HttpsAccess {
        listen: args.listen_https.iter().map(ToString::to_string).collect(),
        urls,
        fingerprint: identity.fingerprint.clone(),
    }
}

fn engines(args: &Args) -> Result<Engines> {
    let chat = match &args.chat_url {
        Some(url) => {
            check_url("--chat-url", url)?;
            let key = match &args.chat_key_file {
                Some(file) => Some(
                    fs::read_to_string(file)
                        .with_context(|| format!("cannot read {}", file.display()))?
                        .trim()
                        .to_owned(),
                ),
                None => None,
            };
            Some(Engine {
                url: url.trim_end_matches('/').trim_end_matches("/v1").to_owned(),
                key,
                tools: args.chat_tools == Switch::On,
            })
        }
        None => None,
    };
    if let Some(url) = &args.comfyui_url {
        check_url("--comfyui-url", url)?;
    }
    let comfyui = args.comfyui_url.as_ref().map(|url| url.trim_end_matches('/').to_owned());
    let station = match &args.station_driver {
        Some(path) => {
            let path = std::path::absolute(path)?;
            anyhow::ensure!(path.is_file(), "--station-driver: no such program {}", path.display());
            Some(std::sync::Arc::new(verso_station::station::Command(path))
                as std::sync::Arc<dyn verso_station::station::Driver>)
        }
        None => None,
    };
    Ok(Engines { chat, comfyui, station })
}

/// `--network-driver`: the program given, else `verso-station-driver` beside this one, when that file is there.
fn network_driver(args: &Args) -> Result<Option<PathBuf>> {
    if let Some(path) = &args.network_driver {
        let path = std::path::absolute(path)?;
        anyhow::ensure!(path.is_file(), "--network-driver: no such program {}", path.display());
        return Ok(Some(path));
    }
    let Ok(program) = std::env::current_exe() else { return Ok(None) };
    let Some(dir) = program.parent() else { return Ok(None) };
    let path = dir.join("verso-station-driver");
    Ok(path.is_file().then_some(path))
}

/// What is switched on, for the journal of the service.
fn announce(app: &App) {
    if let Some(https) = &app.https {
        eprintln!("network access on {}, key fingerprint {}", https.listen.join(", "), https.fingerprint);
        if !https.urls.is_empty() {
            eprintln!("clients reach the server by {}", https.urls.join(", "));
        }
        if only_ipv4_for_local_names(&https.listen, &https.urls) {
            eprintln!(
                "warning: 0.0.0.0 takes IPv4 connections only, and a .local name often leads to an IPv6 address: \
                 listen on [::]:PORT to take both"
            );
        }
    }
    if let Some(chat) = &app.engines.chat {
        eprintln!("chat on /v1 goes to {}", chat.url);
        if let Some(tool) = &app.documents.tool {
            eprintln!("documents in chat requests are read by {tool}");
        }
    }
    if let Some(comfyui) = &app.engines.comfyui {
        eprintln!("ComfyUI tools go to {comfyui}");
    }
    if app.engines.station.is_some() {
        eprintln!("the station is controlled by its driver, which runs outside the sandbox");
    }
    if !app.templates.dirs.is_empty() {
        eprintln!("{} ready pipeline(s)", app.templates.read().len());
    }
    if app.request_log == verso_station::chat::RequestLog::Off {
        eprintln!("the /v1 request journal is off");
    }
}

async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("cannot listen for SIGTERM");
        // The terminal was closed. The signal is not caught under nohup: the server must keep working.
        let mut hangup = (!hangup_ignored()).then(|| signal(SignalKind::hangup()).expect("cannot listen for SIGHUP"));
        let hangup = async {
            match &mut hangup {
                Some(signal) => drop(signal.recv().await),
                None => std::future::pending().await,
            }
        };
        tokio::select! { _ = term.recv() => {}, _ = hangup => {}, _ = tokio::signal::ctrl_c() => {} }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(unix)]
fn hangup_ignored() -> bool {
    // SAFETY: with a null new action sigaction only stores the current one in `current`.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut current) == 0 && current.sa_sigaction == libc::SIG_IGN
    }
}

fn create_private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path).with_context(|| format!("cannot create {}", path.display()))?;
    // One made beforehand with ordinary rights would show the database to every user of the machine.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)?.permissions().mode();
        if mode & 0o077 != 0 {
            match fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o700)) {
                Ok(()) => eprintln!("{} was open to other users, now only its owner reads it", path.display()),
                Err(e) => eprintln!("{} is open to other users and cannot be closed: {e}", path.display()),
            }
        }
    }
    Ok(())
}

fn check_url(option: &str, url: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(url).with_context(|| format!("{option} {url}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("{option} must be an http or https address");
    }
    Ok(())
}

/// Read the token; on first start, create a random one in a file only the owner can access.
fn load_token(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => bail!("token file {} is empty", path.display()),
        Ok(text) => return Ok(text.trim().to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
    let token = random_token();
    write_private(path, &format!("{token}\n"))?;
    Ok(token)
}
