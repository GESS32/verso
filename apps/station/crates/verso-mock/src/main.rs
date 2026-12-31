//! verso-mock: the real Verso API and state with simulated runs, for developing and testing clients.
//! Routes, validation and the database come from `verso-station`; only execution is replaced. See README.md.

mod chat;
mod control;
mod scenario;
mod simulate;
mod station;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use verso_station::App;

use crate::control::Mock;
use crate::scenario::Scenario;

const TOKEN: &str = "mock-token";
const ADMIN_TOKEN: &str = "mock-admin-token";

#[derive(Parser)]
#[command(version, about = "Mock Verso Station for testing clients")]
struct Args {
    /// Address to listen on. The tokens are public, so use other addresses only in a trusted network
    #[arg(long, default_value = "127.0.0.1:8792")]
    listen: SocketAddr,
    /// Initial state
    #[arg(long, value_enum, default_value_t)]
    scenario: Scenario,
    /// How long an ordinary run takes
    #[arg(long, default_value = "3", value_parser = seconds)]
    run_seconds: Duration,
    /// Do not print requests
    #[arg(long)]
    quiet: bool,
    /// The fake chat engine answers only in the OpenAI contract, without the llama.cpp extensions
    /// (`context_length`, `timings`, `reasoning_content`): a client that passes the mock does not need them
    #[arg(long)]
    pure_openai: bool,
    /// The fake chat engine may call tools. `off` stands for an engine without tool calls: the loop of
    /// `X-Verso-Tools` then sends a `tools_unavailable` event and the engine gets no tools
    #[arg(long, value_enum, default_value_t)]
    chat_tools: Tools,
    /// A newer station is out: `/status` tells the clients of this version
    #[arg(long, value_name = "VERSION")]
    update_available: Option<String>,
    /// That station cannot install it by itself: the administrator did not turn it on
    #[arg(long)]
    no_one_step: bool,
}

#[derive(clap::ValueEnum, Clone, Copy, PartialEq, Default)]
enum Tools {
    #[default]
    On,
    Off,
}

fn seconds(text: &str) -> Result<Duration, String> {
    let value: f64 = text.parse().map_err(|_| "expected a number of seconds")?;
    Duration::try_from_secs_f64(value).map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let data = tempfile::Builder::new().prefix("verso-mock-").tempdir()?;
    let station = Arc::new(station::Sim::default());
    let chat = verso_station::chat::Engine {
        url: chat::start(args.pure_openai).await?,
        key: None,
        tools: args.chat_tools == Tools::On,
    };
    let engines = verso_station::Engines { chat: Some(chat), station: Some(station.clone()), ..Default::default() };
    let mut app = App::open(data.path(), TOKEN.into(), ADMIN_TOKEN.into(), None, None, 0, engines).await?;
    // The machine running the mock has no server GPU: `/stats` shows a changing made-up load.
    let state = Arc::get_mut(&mut app).expect("the state is not shared yet");
    state.new_version = std::sync::Mutex::new(args.update_available.map(|version| verso_api::NewVersion {
        url: format!("https://github.com/GESS32/verso/releases/tag/station-v{version}"),
        version,
        package_manager: Some("apt".into()),
        one_step: false,
    }));
    if !args.no_one_step {
        state.upgrade = verso_station::upgrade::Upgrade::simulated(args.run_seconds);
    }
    state.stats = verso_station::stats::Hub::new(verso_station::stats::Source::Simulated);
    // The performance journal fills with the simulated load and announces itself, as on a real server.
    state.perf_every = 5;
    // `/me` tells clients this address and one more name of the same mock, as a station at home and in a tailnet.
    let port = args.listen.port();
    state.addresses = vec![format!("http://127.0.0.1:{port}"), format!("http://localhost:{port}")];
    // The same simulated driver answers `networks` too, and nothing is bound: the mock has no second listener.
    state.networks = verso_station::networks::Networks::simulated(station.clone());
    let mock = Arc::new(Mock::new(app.clone(), args.scenario, args.quiet, station));
    scenario::load(&app, &mock.frozen, &mock.station, args.scenario).await?;

    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("cannot listen on {}", args.listen))?;
    eprintln!("verso-mock on http://{}, token {TOKEN}, administrator token {ADMIN_TOKEN}", listener.local_addr()?);
    tokio::spawn(verso_station::perf_sampler(app.clone(), std::time::Duration::from_secs(5)));
    tokio::spawn(verso_station::updates::run(app.clone()));
    tokio::spawn(verso_station::networks::run(app.clone()));
    let work = simulate::Simulated { frozen: mock.frozen.clone(), run_time: args.run_seconds };
    tokio::select! {
        r = axum::serve(listener, control::router(mock.clone())) => r?,
        _ = verso_station::executor::work_loop(app.clone(), work) => {}
        _ = stop_signal() => {}
    }
    Ok(())
}

/// The temporary directory is removed only on an orderly exit.
async fn stop_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("cannot listen for SIGTERM");
        tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
