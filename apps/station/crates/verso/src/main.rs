//! verso is the public CLI (docs/cli.md). Data goes to stdout, progress and errors to stderr.
//! Exit codes are listed in `exit_codes!`, the help shows them.

mod client;
mod config;
mod mcp;
mod package;
mod run;
mod trust;
mod uploads;

use std::ffi::OsString;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use futures_util::StreamExt;
use reqwest::Method;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use verso_api::manifest::{Executor, Manifest};
use verso_api::permissions::{Grants, Permission, Role};
use verso_api::signature::Signature;
use verso_api::{
    ActivateTool, AddEngine, Artifact, Batch, BatchItem, BatchList, BatchStatus, Capabilities, ChatRequestList,
    Confirm, CreateBatch, CreateDevice, CreatePairing, CreatePipeline, CreateRun, CreatedDevice, Device, DeviceList,
    EngineState, EngineSwitchList, EngineTemplate, EngineTemplateList, Estimate, InstalledTool, InstalledToolList,
    LlmCatalog, LoadList, Me, Network, NetworkList, NetworkState, Pairing, PerfList, Pipeline, PipelineList,
    PipelineNode, PipelineStatus, PipelineTemplate, PipelineTemplateList, RedeemPairing, ResumePipeline, RevokedDevice,
    Run, RunList, RunStatus, ServerStats, StartBatch, StartEngine, Station, Status, Tool, ToolList, ToolLlm,
    ToolSettings, ToolVersion, UpdateDevice, UpdateNetwork, UpdatePolicy, UpdateToolLlm, UpdateToolSettings,
};

use client::Client;
use config::{Config, Learned, Profile};

/// What each exit code means; scripts and agents branch on them. A macro, so that `concat!` can put it into the help.
macro_rules! exit_codes {
    () => {
        "Exit codes:
  0    done
  1    the work did not succeed (a failed run, a refusal such as tool_unavailable or idempotency_conflict)
  2    wrong arguments or input, or an ID the station does not know: fix the command
  3    a person must decide: other work would stop, or something would be deleted (an agent adds --yes or
       --allow-engine-switch only after asking its user), or the station is busy
  4    no access: the token, a permission or the station's key
  5    the station did not answer or failed: the outcome is unknown. Check with `view`, or repeat the command
       with the same --idempotency-key
  124  --timeout passed. A job goes on on the station; a chat or api request is dropped
  130  interrupted (143: terminated), the same
With --json, an error is one JSON object on the last line of stderr:
  {\"error\": {\"exit_code\": 2, \"code\": \"invalid_input\", \"message\": \"...\"}}"
    };
}

#[derive(Parser)]
#[command(
    version,
    about = "Run tools, ask the chat model and manage engines on your Verso Station\n\n\
             Start here:\n  \
             verso tools list                                      # what this station can do\n  \
             verso run verso/extract-audio video=clip.mp4 -o out   # run a tool and save the result\n  \
             verso chat \"QUESTION\"                                 # ask the station's chat model",
    after_help = concat!(
        "The same run in steps:\n  verso tools view verso/extract-audio        # its fields and a command to start it\n  \
         RUN=$(verso runs create verso/extract-audio --file video=clip.mp4)\n  \
         verso runs wait \"$RUN\" --timeout 5m --json   # the run with its artifacts\n  \
         verso artifacts download ARTIFACT_ID --output clip.wav\n\n",
        exit_codes!()
    )
)]
struct Cli {
    /// Connection profile
    #[arg(long, global = true, env = "VERSO_PROFILE")]
    profile: Option<String>,
    /// Print one JSON document to stdout; `api` prints the body of the answer as it is
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a tool and save its files here: starts, waits and downloads. Prints the paths, one per line, or the
    /// result when the tool makes no files: verso run verso/extract-audio video=clip.mp4 -o results
    Run(Box<run::RunArgs>),
    /// Browse tools available on the station
    #[command(subcommand)]
    Tools(ToolsCommand),
    /// One question to the station's chat model (OpenAI-compatible /v1)
    Chat {
        /// The question; "-" reads stdin (read until it closes, EOF)
        prompt: PathBuf,
        /// The model to ask; without it, the first one the server offers
        #[arg(long, value_name = "MODEL")]
        model: Option<String>,
        /// Words the model hears before the question, such as "answer briefly"
        #[arg(long, value_name = "TEXT")]
        system: Option<String>,
        /// Most tokens the answer may take
        #[arg(long)]
        max_tokens: Option<u32>,
        /// Give up after this long (90, 1.5s, 5m); without it, wait as long as the server takes
        #[arg(long, value_parser = parse_duration)]
        timeout: Option<Duration>,
        /// Let the model use the station's tools (the server runs the calls): `default` — every group but web, or
        /// groups such as station,web, and `-NAME` leaves one tool out; one beginning with `-` is given as `--tools=-NAME`
        #[arg(long, value_name = "GROUPS", num_args = 0..=1, default_missing_value = "default")]
        tools: Option<String>,
    },
    /// Show the station's version, its queue and updates
    Status,
    /// Start and track runs
    #[command(subcommand)]
    Runs(RunsCommand),
    /// Collect runs and start them together
    #[command(subcommand)]
    Batches(BatchesCommand),
    /// Run tools one after another, each step taking the results of earlier ones
    #[command(subcommand)]
    Pipelines(PipelinesCommand),
    /// Get results
    #[command(subcommand)]
    Artifacts(ArtifactsCommand),
    /// Engines and actions of the station: start and stop models, switch modes
    #[command(subcommand)]
    Station(StationCommand),
    /// The station's load now: memory, GPU, temperatures, power
    Stats,
    /// What loads the station's machine now: the busiest processes and whose they are
    Load,
    /// Check the connection to the station: addresses, the pinned key, the token, the API
    Doctor,
    /// The journal of chat requests: who asked the model, when, and how it went
    Requests {
        /// Only the requests of one device
        #[arg(long, value_name = "DEVICE")]
        device: Option<String>,
        #[command(flatten)]
        page: Page,
        #[command(flatten)]
        window: Window,
    },
    /// The machine load over time: the performance journal of the station
    Perf {
        #[command(flatten)]
        page: Page,
        #[command(flatten)]
        window: Window,
    },
    /// The journal of station changes: engine starts and stops, how long they took
    Switches {
        #[command(flatten)]
        page: Page,
        #[command(flatten)]
        window: Window,
    },
    /// Tools a model of this device is offered: groups, tools, and the instructions the model gets
    Llm {
        /// Only these groups of tools, comma-separated, `-NAME` leaves one tool out; all when absent
        #[arg(long, value_name = "LIST", allow_hyphen_values = true)]
        groups: Option<String>,
        /// Print only the instructions the model gets
        #[arg(long)]
        instructions: bool,
    },
    /// Serve Verso's MCP tools on stdio for an agent: claude mcp add verso -- verso mcp, codex mcp add verso -- verso mcp
    ///
    /// The agent gives a file of this computer as {"path": "/absolute/path"} and saves a result with the save_file tool,
    /// so it can send any file you can read. Only the tools made for models are listed, see `verso llm`; the others
    /// run through `verso run`
    Mcp {
        /// Only these groups of tools, comma-separated, `-NAME` leaves one tool out; all when absent
        #[arg(long, value_name = "LIST", allow_hyphen_values = true)]
        groups: Option<String>,
    },
    /// Give other devices access to the station (administrator)
    #[command(subcommand)]
    Devices(DevicesCommand),
    /// Manage connection profiles
    #[command(subcommand)]
    Profile(ProfileCommand),
    /// Sign in to the station of the profile
    #[command(subcommand)]
    Auth(AuthCommand),
    /// A raw authenticated request: prints the response body as is; PATH without a slash is under /api/v1
    Api {
        /// Such as /api/v1/runs, /v1/chat/completions, /health or runs?status=queued
        path: String,
        /// GET, or POST when --input is given
        #[arg(short = 'X', long = "method", value_name = "METHOD")]
        method: Option<String>,
        /// Send this file as the body; "-" reads stdin (read until it closes, EOF)
        #[arg(long, value_name = "FILE")]
        input: Option<PathBuf>,
        /// Use the administrator token
        #[arg(long)]
        admin: bool,
        /// Give up after this long (90, 1.5s, 5m); without it, wait as long as the server takes
        #[arg(long, value_parser = parse_duration)]
        timeout: Option<Duration>,
    },
}

#[derive(Subcommand)]
enum ProfileCommand {
    /// Save a connection
    Add {
        name: String,
        /// Server address; repeat for the same server reached otherwise, such as at home and in a tailnet
        #[arg(long = "url", required = true)]
        urls: Vec<String>,
        /// Key fingerprint printed by the server, for https without a public certificate
        #[arg(long, value_parser = trust::parse_fingerprint)]
        fingerprint: Option<String>,
        /// Read the token from this file on every call (for a server on this machine)
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// Read the administrator token from this file to manage tools
        #[arg(long)]
        admin_token_file: Option<PathBuf>,
    },
    /// List saved profiles
    List,
    /// Add the addresses the station is reached by that the profile does not have yet, such as a new tailnet one
    Refresh {
        /// The profile; without it, the selected one
        name: Option<String>,
    },
    /// Choose the default profile
    Use { name: String },
}

#[derive(Subcommand)]
enum AuthCommand {
    /// Check a token with the station and save it for the profile
    Login {
        /// Read the token from stdin until it closes (EOF)
        #[arg(long, required = true)]
        with_token: bool,
    },
    /// Exchange a pairing code from `verso devices pair` for a token of this profile
    Pair { code: String },
    /// Check that the station accepts the token of the profile
    Status,
}

#[derive(Subcommand)]
enum DevicesCommand {
    /// Create a token for a device. It is shown only once
    Add {
        name: String,
        #[command(flatten)]
        grant: GrantArgs,
    },
    /// Create a one-time code that a device exchanges for its own token; also printed as a link and a QR code
    Pair {
        name: String,
        #[command(flatten)]
        grant: GrantArgs,
        /// Address the device reaches the server by, such as 192.168.1.10 or pc.tailnet-name.ts.net, instead of the
        /// server's own list; repeat for several
        #[arg(long = "address")]
        addresses: Vec<String>,
    },
    /// List devices with their permissions and last use
    List,
    /// Change a device's permissions; they work from its next request
    Edit {
        device_id: String,
        /// Add a permission, such as tools.run:media/* or devices.manage
        #[arg(long = "allow", value_name = "PERMISSION")]
        allow: Vec<String>,
        /// Remove a permission exactly as `devices list` shows it
        #[arg(long = "deny", value_name = "PERMISSION")]
        deny: Vec<String>,
    },
    /// Make the device's token invalid at once, and those of the devices it added
    Revoke {
        device_id: String,
        /// Leave the devices it added; only the station's own administrator can
        #[arg(long)]
        keep_added: bool,
    },
}

/// What a new device may do: a role, permissions, or a role with more permissions.
#[derive(clap::Args)]
struct GrantArgs {
    /// client: run tools, see and cancel the runs of all devices, chat, stats; admin: also manage tools and devices and
    /// control engines. Default: client
    #[arg(long, value_parser = ["client", "admin"])]
    role: Option<String>,
    /// A permission: tools.run:* | tools.run:NAMESPACE/* | tools.run:NAMESPACE/NAME | runs.all | chat | stats |
    /// tools.manage | tools.trust | devices.manage | station.control (start and stop engines, allow switches, update),
    /// or tools.deny:PATTERN to take those tools away from the device. Without --role the device gets only these
    #[arg(long = "allow", value_name = "PERMISSION")]
    allow: Vec<String>,
}

impl GrantArgs {
    /// `role` and `permissions` of a request: the station fills in a role, a list is sent whole.
    fn request(self) -> Result<(Option<Role>, Option<Vec<String>>), Failure> {
        let role = self.role.map(|r| if r == "admin" { Role::Admin } else { Role::Client });
        if self.allow.is_empty() {
            return Ok((role, None));
        }
        let mut list: Vec<Permission> = role.map(|r| Grants::role(r).iter().cloned().collect()).unwrap_or_default();
        list.extend(Grants::parse(&self.allow).map_err(Failure::usage)?.iter().cloned());
        Ok((None, Some(Grants::new(list).strings())))
    }
}

#[derive(Subcommand)]
enum ToolsCommand {
    /// List tools ready for new runs; JSON leaves out the schemas of each tool, --full keeps them
    List {
        /// Print the server's objects unchanged
        #[arg(long)]
        full: bool,
    },
    /// Show how to start a tool: its fields (files go in --file, the rest in --input), its result and a command
    View {
        /// Such as verso/extract-audio, see `tools list`
        tool_id: String,
    },
    /// Check a tool package in a local directory, without a station
    Validate { dir: PathBuf },
    /// Copy a tool package to the station. The catalog changes only after activate
    Install { dir: PathBuf },
    /// Create an Ed25519 key for signing your tool packages. Keep it private: it proves the packages are yours
    Keygen {
        #[arg(long)]
        output: PathBuf,
    },
    /// Sign a tool package in a directory: writes verso.sig next to verso.json. Sign again after every change
    Sign {
        dir: PathBuf,
        #[arg(long)]
        key: PathBuf,
    },
    /// Put a tool into the catalog: its newest installed version, or the one of --version
    Activate {
        tool_id: String,
        #[arg(long)]
        version: Option<String>,
    },
    /// Remove a tool from the catalog, keeping its installed versions
    Deactivate { tool_id: String },
    /// Delete a tool from the station: all its versions and its settings. Finished runs and their files stay
    Remove {
        tool_id: String,
        /// Do not ask. Without a terminal there is nobody to ask, and the command refuses without it
        #[arg(long)]
        yes: bool,
    },
    /// List installed packages and their versions
    Installed,
    /// Show or change the settings of a tool on this station, such as model files: verso tools settings ID NAME=VALUE.
    /// A value is JSON when it parses as JSON and the setting is not a string or a path
    Settings {
        tool_id: String,
        values: Vec<String>,
        /// Return a setting to its default
        #[arg(long, value_name = "NAME")]
        reset: Vec<String>,
    },
    /// Show or change whether models see a tool on this station (its `llm` section): --show, --hide, or --reset to the
    /// manifest default
    Llm {
        tool_id: String,
        /// Models see the tool
        #[arg(long, conflicts_with_all = ["hide", "reset"])]
        show: bool,
        /// Models do not see the tool: it is in no `tools/list` and a call of it fails
        #[arg(long, conflicts_with_all = ["show", "reset"])]
        hide: bool,
        /// Back to `default` of the manifest
        #[arg(long, conflicts_with_all = ["show", "hide"])]
        reset: bool,
    },
}

#[derive(Subcommand)]
enum RunsCommand {
    /// Upload files and start a run, returns its ID right away
    Create {
        #[command(flatten)]
        task: TaskArgs,
        /// Let the run stop other work on the station, which may be the user's, to start the engine its tool needs
        /// (station.control). Ask the user first. Without it such a run waits: engine_switch_needed, and `wait`
        /// exits with code 3
        #[arg(long)]
        allow_engine_switch: bool,
    },
    /// List runs, newest first; `--status`, `--tool`, `--batch` and `--pipeline` narrow them down; JSON leaves out
    /// the input of each run, --full keeps it
    List {
        #[command(flatten)]
        page: Page,
        /// Only these states: queued, running, cancelling, succeeded, failed or cancelled; repeatable
        #[arg(long = "status", value_name = "STATUS")]
        status: Vec<String>,
        /// Only the runs of this tool, such as verso/extract-audio
        #[arg(long = "tool", value_name = "TOOL_ID")]
        tool: Option<String>,
        /// Only the runs of this batch
        #[arg(long = "batch", value_name = "BATCH_ID")]
        batch: Option<String>,
        /// Only the runs of this pipeline
        #[arg(long = "pipeline", value_name = "PIPELINE_ID")]
        pipeline: Option<String>,
        /// Print the server's objects unchanged
        #[arg(long)]
        full: bool,
    },
    /// Show a run: status, why it waits, progress, result and files
    View {
        /// The ID that `runs create` printed
        run_id: String,
    },
    /// Wait until the run finishes; fails if the run did not succeed. Prints the run, as `view` does
    Wait {
        /// The ID that `runs create` printed
        run_id: String,
        /// For example 30s, 2m30s or 2h; 0 checks once. The run continues on the server after a timeout
        #[arg(long, value_parser = parse_duration)]
        timeout: Option<Duration>,
    },
    /// Ask the station to cancel; use wait to confirm that the run has stopped
    Cancel { run_id: String },
    /// Let it stop other work on the station, which may be the user's, to start the engine it waits for
    /// (engine_switch_needed). Ask the user first. Needs station.control
    AllowEngineSwitch { run_id: String },
    /// Download every file of the run under its own name. Prints the paths, one per line
    Download {
        run_id: String,
        /// The directory to write to
        #[arg(long, default_value = ".")]
        output_dir: PathBuf,
        /// Replace existing files
        #[arg(long)]
        force: bool,
        /// Keep files already there with the same size, download the rest; for a repeat after a failure
        #[arg(long, conflicts_with = "force")]
        skip_existing: bool,
    },
}

/// One page of a list, newest first.
#[derive(clap::Args)]
struct Page {
    /// How many items to show
    #[arg(long, default_value_t = 50)]
    limit: u32,
    /// Where to go on: the value that the previous page printed after "more:"
    #[arg(long)]
    cursor: Option<String>,
}

/// A time window of a journal list: both ends are timestamps or periods back from now.
#[derive(clap::Args)]
struct Window {
    /// Only entries at or after this time: an RFC 3339 timestamp such as 2026-12-24T10:00:00Z, or a period back from
    /// now (30m, 24h, 7d, 2w)
    #[arg(long, value_name = "WHEN", value_parser = parse_when)]
    since: Option<String>,
    /// Only entries before this time: an RFC 3339 timestamp such as 2026-12-24T10:00:00Z, or a period back from now
    /// (30m, 24h, 7d, 2w)
    #[arg(long, value_name = "WHEN", value_parser = parse_when)]
    until: Option<String>,
}

#[derive(clap::Args)]
struct TaskArgs {
    /// Such as verso/extract-audio; `tools view TOOL_ID` shows its fields and a ready command
    tool_id: String,
    /// Fields that are not files, as a JSON object from a file, or from stdin with "-" (read until it closes, EOF)
    #[arg(long, value_name = "FILE")]
    input: Option<PathBuf>,
    /// A file field: upload the file and pass it as this field, repeatable
    #[arg(long = "file", value_name = "FIELD=PATH", value_parser = parse_file)]
    files: Vec<(String, PathBuf)>,
    /// Repeating the same command with the same key does not create a duplicate, also after a lost connection or a
    /// killed process; files it already sent are not sent again
    #[arg(long)]
    idempotency_key: Option<String>,
}

#[derive(Subcommand)]
enum BatchesCommand {
    /// Create an empty draft
    Create {
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Upload files and add a task to the draft
    Add {
        batch_id: String,
        #[command(flatten)]
        task: TaskArgs,
    },
    /// Start every task of the draft. Repeating the command does not start them again
    Start {
        batch_id: String,
        /// Let the runs stop other work on the station to start their engines, as in `runs create`: ask the user first
        #[arg(long)]
        allow_engine_switch: bool,
    },
    /// List batches, newest first
    List {
        #[command(flatten)]
        page: Page,
    },
    /// Show tasks, their runs and results
    View { batch_id: String },
    /// Wait until every run finishes; fails if any run did not succeed
    Wait {
        batch_id: String,
        /// For example 30s, 2m30s or 2h; 0 checks once. The batch continues on the server after a timeout
        #[arg(long, value_parser = parse_duration)]
        timeout: Option<Duration>,
    },
    /// Discard the draft or cancel every unfinished run
    Cancel { batch_id: String },
    /// Let its queued runs stop other work on the station, which may be the user's, to start the engines they wait for
    /// (engine_switch_needed). Ask the user first. Needs station.control
    AllowEngineSwitch { batch_id: String },
}

#[derive(Subcommand)]
enum PipelinesCommand {
    /// Ready pipelines of the station; with an ID, its fields and a command to start it
    Templates { template_id: Option<String> },
    /// Run a ready pipeline and save its files here: starts, waits and downloads. Prints the paths, one per line:
    /// verso pipelines run local/dub-video video=clip.mp4 --step dub -o results
    Run(Box<run::PipelineArgs>),
    /// Upload files and start a ready pipeline by its ID. Prints the ID of the pipeline, for `pipelines wait`
    Start {
        /// One of `pipelines templates`
        template_id: String,
        /// Fields that are not files, as a JSON object from a file, or from stdin with "-" (read until it closes, EOF)
        #[arg(long, value_name = "FILE")]
        input: Option<PathBuf>,
        /// A file field: upload the file and pass it as this field, repeatable
        #[arg(long = "file", value_name = "FIELD=PATH", value_parser = parse_file)]
        files: Vec<(String, PathBuf)>,
        /// Let the steps stop other work on the station to start their engines, as in `runs create`: ask the user first
        #[arg(long)]
        allow_engine_switch: bool,
        /// Repeating the same command with the same key does not create a duplicate, as in `runs create`
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Start a pipeline from its JSON definition; "-" reads stdin. Prints its ID
    #[command(long_about = PIPELINE_HELP)]
    Create {
        definition: PathBuf,
        /// Upload a file and pass it as an input field of a step, repeatable
        #[arg(long = "file", value_name = "STEP.FIELD=PATH", value_parser = parse_file)]
        files: Vec<(String, PathBuf)>,
        /// Let the steps stop other work on the station to start their engines, as in `runs create`: ask the user first
        #[arg(long)]
        allow_engine_switch: bool,
        /// Repeating the same command with the same key does not create a duplicate, as in `runs create`
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// List pipelines, newest first; JSON leaves out the definition of each pipeline, --full keeps it
    List {
        #[command(flatten)]
        page: Page,
        /// Print the server's objects unchanged
        #[arg(long)]
        full: bool,
    },
    /// Show the steps, their runs and results
    View { pipeline_id: String },
    /// Wait until the pipeline finishes; fails unless it succeeded
    Wait {
        pipeline_id: String,
        /// For example 30s, 2m30s or 2h; 0 checks once. The pipeline continues on the server after a timeout
        #[arg(long, value_parser = parse_duration)]
        timeout: Option<Duration>,
    },
    /// Download the files of a finished pipeline, each step into a directory of its name. Prints the paths
    Download {
        pipeline_id: String,
        #[command(flatten)]
        output: run::StepFiles,
    },
    /// Start no more steps and cancel the unfinished runs
    Cancel { pipeline_id: String },
    /// Go on with a failed or cancelled pipeline: the steps that succeeded stay, the others start again
    Resume {
        pipeline_id: String,
        /// Let the steps still to run stop other work on the station, which may be the user's, to start their engines
        /// (station.control). Ask the user first. The consent of the first start is not kept
        #[arg(long)]
        allow_engine_switch: bool,
    },
    /// Let its queued and later steps stop other work on the station, which may be the user's, to start the engines they wait for
    /// (engine_switch_needed). Ask the user first. Needs station.control
    AllowEngineSwitch { pipeline_id: String },
}

#[derive(Subcommand)]
enum StationCommand {
    /// Engines with their state and presets, and the station's actions
    Status,
    /// Start an engine, or switch its preset
    Start {
        engine_id: String,
        /// One of the engine's presets, as `station status` lists them
        #[arg(long)]
        preset: Option<String>,
        /// Agree to stop what else runs on the GPU, which may be the user's work: ask the user first. Without it such a
        /// start exits with code 3
        #[arg(long)]
        yes: bool,
    },
    /// Stop an engine and free its memory
    Stop {
        engine_id: String,
        /// Agree to cut work in progress, which may be the user's: ask the user first
        #[arg(long)]
        yes: bool,
    },
    /// Install the new version of the station, or of an engine: ask the user first.
    ///
    /// The station finishes the running jobs before it restarts. The administrator allows its update once, on the
    /// station: sudo systemctl enable --now verso-station-upgrade@USER.socket
    Update {
        /// An engine the station can update; without it the station itself is updated
        engine_id: Option<String>,
        /// Only look for a new version of the engine
        #[arg(long, requires = "engine_id", conflicts_with = "yes")]
        check: bool,
        /// Agree to restart the engine if it runs, which may cut the user's work: ask the user first. Without it such an
        /// update exits with code 3
        #[arg(long, requires = "engine_id")]
        yes: bool,
    },
    /// Show or change whether the station installs new versions of its engines by itself, once it is idle
    ///
    /// Only for the administrator of the station, on the station itself. Off by default: new versions are only shown.
    AutoUpdate { state: Option<Switch> },
    /// Show the private networks devices may reach the station through, such as Tailscale, or turn one on or off
    ///
    /// Only for the administrator of the station, on the station itself. Off by default. Verso does not install the
    /// network's program or sign in to it.
    Network {
        /// One of them, as the list names it; without it, every one
        network_id: Option<String>,
        /// Turn that network on or off for the devices of the station
        state: Option<Switch>,
    },
    /// Add an engine that is installed on the station, such as ComfyUI. Without arguments: what can be added
    ///
    /// Only for the administrator of the station, on the station itself. Nothing is downloaded or started.
    Add {
        /// What to add, as the list without arguments names it
        form: Option<String>,
        /// Its fields as NAME=VALUE; the list names them with their defaults
        #[arg(value_name = "FIELD=VALUE")]
        values: Vec<String>,
    },
    /// Take an added engine off the station; its program and models stay on the disk
    Remove { engine_id: String },
    /// Run an action of the station; `verso station status` lists them
    Action {
        action_id: String,
        /// Agree to stop what runs, which may be the user's work: ask the user first
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Subcommand)]
enum ArtifactsCommand {
    /// Download a result file
    Download {
        /// An artifact ID from `runs view` or `runs wait`
        artifact_id: String,
        /// The file to write; a directory takes the file's own name; "-" writes to stdout
        #[arg(long)]
        output: PathBuf,
        /// Replace an existing file
        #[arg(long)]
        force: bool,
    },
    /// Show a file's name, size and type
    View { artifact_id: String },
}

/// The format of a pipeline definition, for `pipelines create --help`.
const PIPELINE_HELP: &str = "Start a pipeline from its JSON definition; \"-\" reads stdin. Prints its ID.

Steps pass results on. Example:
  {\"name\": \"picture and post\", \"steps\": [
    {\"id\": \"idea\", \"tool_id\": \"verso/ask\", \"input\": {\"prompt\": \"Write one prompt for an image generator\"}},
    {\"id\": \"img\", \"tool_id\": \"verso/image\", \"input\": {\"prompt\": \"{{idea.answer}}\"}},
    {\"id\": \"post\", \"tool_id\": \"verso/ask\", \"input\": {\"prompt\": \"A post about it\", \"image\": \"{{img.file}}\"}}]}

- {{step.field}} in an input string is a field of that step's result (a path with dots: {{step.items.0}}); a string
  that is only a reference keeps the value's type. {{step.file}} is the step's first file, as a whole file field.
  References go only to steps above. \"after\": [\"step\"] waits without taking data.
- A step starts when the steps it refers to have succeeded; steps that need nothing start at once.
- \"allow_engine_switch\": true (or --allow-engine-switch) lets every step stop other work on the station: ask the user.
- A plan step (\"plan\": true) adds steps: the \"steps\" field of its result, of the same form. \"like\": \"img\" copies
  a step and \"input\" replaces some of its fields; \"template\": true steps run only when a plan copies them. A plan may
  use only the tools of the pipeline's steps and \"tools\": [...]; at most \"max_steps\" steps (50, up to 1000).
- A failed step stops the steps after it; the others finish. `pipelines view` shows every step with its run.";

#[derive(Debug)]
pub struct Failure {
    /// The exit code, see `exit_codes!`.
    exit: u8,
    message: String,
    /// The server's code for the error, such as invalid_input.
    code: Option<String>,
    /// The connection broke: it is unknown whether the station carried out the request.
    uncertain: bool,
}

impl Failure {
    fn new(exit: u8, message: impl Into<String>) -> Self {
        Self { exit, message: message.into(), code: None, uncertain: false }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::new(1, message)
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(2, message)
    }

    /// The user must decide: code 3.
    pub fn user(message: impl Into<String>) -> Self {
        Self::new(3, message)
    }

    pub fn auth(message: impl Into<String>) -> Self {
        Self::new(4, message)
    }

    /// The server did not answer or failed.
    pub fn unreachable(message: impl Into<String>) -> Self {
        Self::new(5, message)
    }

    pub fn with_code(self, code: impl Into<String>) -> Self {
        Self { code: Some(code.into()), ..self }
    }

    /// The message with `text` on a line of its own after it, such as the hint of a private network.
    pub fn with_hint_line(mut self, text: &str) -> Self {
        self.message.push('\n');
        self.message.push_str(text);
        self
    }
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self::error(format!("{e:#}"))
    }
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        // `verso runs list | head -1`: the reader is gone, the output is closed, the work is done.
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            return Self::new(0, e.to_string()).with_code("closed");
        }
        Self::error(e.to_string())
    }
}

impl From<reqwest::Error> for Failure {
    fn from(e: reqwest::Error) -> Self {
        if let Some(reason) = trust::refusal(&e) {
            return Self::auth(reason);
        }
        let message = match e.is_connect() {
            true => format!("cannot connect to the station: {:#}", anyhow::Error::from(e.without_url())),
            false => format!("request failed: {:#}", anyhow::Error::from(e)),
        };
        Self { uncertain: true, ..Self::unreachable(message) }
    }
}

fn parse_file(s: &str) -> Result<(String, PathBuf), String> {
    match s.split_once('=') {
        Some((field, path)) if !field.is_empty() && !path.is_empty() => Ok((field.into(), path.into())),
        _ => Err("expected FIELD=PATH".into()),
    }
}

/// A window ends as the server takes it: an RFC 3339 timestamp in UTC, any offset normalised, or a period back from
/// now turned into one.
fn parse_when(s: &str) -> Result<String, String> {
    match rfc3339(s) {
        Some(at) => Ok(utc_text(at)),
        None => period_back(s, jiff::Timestamp::now()),
    }
}

/// An RFC 3339 timestamp, `None` for anything else.
fn rfc3339(s: &str) -> Option<jiff::Timestamp> {
    s.parse().ok()
}

/// A timestamp as an RFC 3339 string in UTC: `Timestamp`'s own display is that, with a trailing `Z`.
fn utc_text(at: jiff::Timestamp) -> String {
    at.to_string()
}

/// A period back from `now`: a positive count with `m`, `h`, `d` or `w`, such as `30m`, `24h`, `7d` or `2w`.
fn period_back(s: &str, now: jiff::Timestamp) -> Result<String, String> {
    const HINT: &str = "expected a timestamp such as 2026-12-24T10:00:00Z or a period back such as 30m, 24h, 7d, 2w";
    let (number, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let count: i64 = number.parse().map_err(|_| HINT.to_owned())?;
    if count <= 0 {
        return Err(HINT.into());
    }
    let seconds = match unit {
        "m" => count.checked_mul(60),
        "h" => count.checked_mul(3600),
        "d" => count.checked_mul(86400),
        "w" => count.checked_mul(604800),
        _ => None,
    }
    .ok_or(HINT)?;
    let amount = jiff::SignedDuration::from_secs(seconds);
    let before = now.checked_sub(amount).map_err(|_| HINT.to_owned())?;
    Ok(utc_text(before))
}

/// `90`, `1.5s`, `5m`, `2m30s`, `1h30m`: numbers with s, m or h; a bare number is seconds.
fn parse_duration(s: &str) -> Result<Duration, String> {
    const HINT: &str = "expected a duration such as 90, 1.5s, 5m or 2m30s";
    let (mut total, mut rest) = (0f64, s);
    if rest.is_empty() {
        return Err(HINT.into());
    }
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let (number, tail) = rest.split_at(end);
        let unit_end = tail.find(|c: char| c.is_ascii_digit()).unwrap_or(tail.len());
        let (unit, next) = tail.split_at(unit_end);
        let scale = match unit {
            "" if next.is_empty() && rest.len() == s.len() => 1.0,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return Err(HINT.into()),
        };
        let number: f64 = number.parse().ok().filter(|n: &f64| n.is_finite() && !number.is_empty()).ok_or(HINT)?;
        total += number * scale;
        rest = next;
    }
    Duration::try_from_secs_f64(total).map_err(|_| HINT.into())
}

/// The path `verso api` sends: a path on the server, its query kept. Without a leading slash it is an API route, so
/// `runs?status=queued` is `/api/v1/runs?status=queued`. A scheme, a host or a `..` segment is refused.
fn api_path(path: &str) -> Result<String, Failure> {
    let (head, query) = match path.split_once('?') {
        Some((head, query)) => (head, Some(query)),
        None => (path, None),
    };
    if head.contains("://") || head.starts_with("//") {
        let hint = "PATH is a path on the station, not a URL: /api/v1/runs, /v1/chat/completions or /health";
        return Err(Failure::usage(hint));
    }
    if head.split('/').any(|segment| segment == "..") {
        return Err(Failure::usage("PATH has no `..` segments"));
    }
    let head = if head.starts_with('/') { head.to_owned() } else { format!("/api/v1/{head}") };
    Ok(match query {
        Some(query) => format!("{head}?{query}"),
        None => head,
    })
}

/// GET, or POST when a body is sent; anything else must be asked for.
fn api_method(method: Option<&str>, input: bool) -> Result<Method, Failure> {
    match method {
        None => Ok(if input { Method::POST } else { Method::GET }),
        Some(method) => match method.to_ascii_uppercase().as_str() {
            "GET" => Ok(Method::GET),
            "POST" => Ok(Method::POST),
            "PUT" => Ok(Method::PUT),
            "PATCH" => Ok(Method::PATCH),
            "DELETE" => Ok(Method::DELETE),
            _ => Err(Failure::usage(format!("--method must be GET, POST, PUT, PATCH or DELETE: {method}"))),
        },
    }
}

/// What `--timeout` returns when the work did not finish: exit 124, the work goes on on the server.
fn gave_up() -> Failure {
    Failure::new(124, "timed out: the station did not finish in time").with_code("timeout")
}

/// `--timeout`: give up on work the server does not finish in time; without it the work waits as long as it takes.
async fn in_time<T>(
    timeout: Option<Duration>,
    work: impl std::future::Future<Output = Result<T, Failure>>,
) -> Result<T, Failure> {
    match timeout {
        Some(limit) => tokio::time::timeout(limit, work).await.unwrap_or_else(|_| Err(gave_up())),
        None => work.await,
    }
}

/// Whether `--json` is among the arguments, so that a wrong command line is told as one JSON object too.
fn wants_json(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter().any(|a| a == "--json")
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            use clap::error::ErrorKind::{DisplayHelp, DisplayHelpOnMissingArgumentOrSubcommand, DisplayVersion};
            match e.kind() {
                DisplayHelp | DisplayVersion | DisplayHelpOnMissingArgumentOrSubcommand => e.exit(),
                _ if wants_json(std::env::args_os()) => {
                    let message = e.render().to_string();
                    eprintln!("{}", json!({ "error": { "exit_code": 2, "code": "usage", "message": message.trim() } }));
                    std::process::exit(2)
                }
                _ => e.exit(),
            }
        }
    };
    let json = cli.json;
    // On Ctrl+C the work is simply dropped: the temporary file is removed and the run continues on the server.
    let result = tokio::select! {
        r = execute(cli) => r,
        _ = tokio::signal::ctrl_c() => Err(Failure::new(130, "interrupted").with_code("interrupted")),
        // An agent's time limit ends a command with SIGTERM: clean up the same way.
        _ = terminated() => Err(Failure::new(143, "terminated").with_code("terminated")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(f) => {
            // A closed output is no error: `| head -1` ended the pipe and the work is done.
            if f.exit == 0 {
                return ExitCode::SUCCESS;
            }
            match json {
                true => {
                    eprintln!("{}", json!({ "error": { "exit_code": f.exit, "code": f.code, "message": f.message } }))
                }
                false => eprintln!("verso: {}", f.message),
            }
            // A normal exit would wait for an unfinished read of stdin. Temporary files are already removed by now.
            std::process::exit(f.exit.into())
        }
    }
}

#[cfg(unix)]
async fn terminated() {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut signal) => drop(signal.recv().await),
        Err(_) => std::future::pending().await,
    }
}

#[cfg(not(unix))]
async fn terminated() {
    std::future::pending().await
}

/// `--profile` or `VERSO_PROFILE` of this call.
static PROFILE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// A command to run next. It names the profile of this call: without it, it could reach another station.
fn next(command: &str) -> String {
    next_with(PROFILE.get().map(String::as_str), command)
}

fn next_with(profile: Option<&str>, command: &str) -> String {
    let plain = |name: &str| name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
    match profile {
        None => format!("verso {command}"),
        Some(name) if plain(name) => format!("verso --profile {name} {command}"),
        Some(name) => format!("verso --profile {} {command}", shell_quote(name)),
    }
}

async fn execute(cli: Cli) -> Result<(), Failure> {
    let json = cli.json;
    if let Some(name) = &cli.profile {
        let _ = PROFILE.set(name.clone());
    }
    let connect = |admin| Client::new(&Config::load()?.select(cli.profile.as_deref())?, admin);
    let client = || connect(false);
    match cli.command {
        Command::Profile(ProfileCommand::Refresh { name }) => {
            let mut config = Config::load()?;
            let name = config.name(name.as_deref().or(cli.profile.as_deref()))?.to_owned();
            let me: Me = Client::new(&config.select(Some(&name))?, false)?.get(&["me"], &[]).await?;
            config = Config::load()?; // another command may have changed it while the station answered
            let learned = config.learn(&name, &me.addresses, me.networks.as_deref())?;
            let text = match (learned.added.is_empty(), learned.forgotten.is_empty()) {
                (true, true) => format!("profile {name} has every address of the station"),
                _ => {
                    let added = learned.added.iter().map(|a| format!("added {a}"));
                    let forgotten = learned.forgotten.iter().map(|a| format!("removed {a}"));
                    added.chain(forgotten).collect::<Vec<_>>().join("\n")
                }
            };
            print(json, &json!({ "profile": name, "added": learned.added, "forgotten": learned.forgotten }), text)
        }
        Command::Profile(command) => profile(command, json),
        Command::Auth(command) => auth(command, cli.profile.as_deref(), json).await,
        Command::Devices(command) => devices(connect, command, json).await,
        Command::Station(command) => station(connect, command, json).await,
        Command::Status => {
            let client = client()?;
            let caps: Capabilities = client.get(&["capabilities"], &[]).await?;
            if caps.api_version != "v1" {
                return Err(Failure::error(format!("unsupported API of the station: {}", caps.api_version)));
            }
            let status: Status = client.get(&["status"], &[]).await?;
            let mut text = format!(
                "Verso Station {}\nruns: {} running, {} queued\nupdated: {}",
                status.server_version, status.runs.running, status.runs.queued, status.updated_at
            );
            if status.restart_by_hand {
                text += &format!("\nanother version is installed and the queue waits: {RESTART_BY_HAND}");
            } else if status.restart_pending {
                text += "\nanother version is installed: the queue waits until the station restarts";
            } else if let Some(new) = &status.update_available {
                text += &format!("\nVerso Station {} is out: {}", new.version, new.url);
                if new.one_step {
                    text += "\ninstall it: verso station update";
                }
            }
            print(json, &status, text)
        }
        Command::Stats => {
            let stats: ServerStats = client()?.get(&["stats"], &[]).await?;
            print(json, &stats, stats_text(&stats))
        }
        Command::Requests { device, page, window } => {
            window.check()?;
            let mut query = page.query();
            if let Some(device) = &device {
                query.push(("device", device.clone()));
            }
            let query = window.query(query);
            let list: ChatRequestList = client()?.get(&["requests"], &query).await?;
            print(json, &list, requests_text(&list))
        }
        Command::Perf { page, window } => {
            window.check()?;
            let list: PerfList = client()?.get(&["perf"], &window.query(page.query())).await?;
            print(json, &list, perf_text(&list))
        }
        Command::Switches { page, window } => {
            window.check()?;
            let list: EngineSwitchList = client()?.get(&["switches"], &window.query(page.query())).await?;
            print(json, &list, switches_text(&list))
        }
        Command::Load => {
            let list: LoadList = client()?.get(&["load"], &[]).await?;
            print(json, &list, load_text(&list))
        }
        Command::Doctor => doctor(cli.profile.as_deref(), json).await,
        Command::Mcp { groups } => mcp::serve(client()?, groups.as_deref(), cli.profile.as_deref()).await,
        Command::Llm { groups, instructions } => {
            let query: Vec<(&str, String)> = match groups {
                None => vec![],
                Some(groups) => vec![("groups", groups)],
            };
            let catalog: LlmCatalog = client()?.get(&["llm"], &query).await?;
            let text = match instructions {
                true => catalog.instructions.clone(),
                false => llm_catalog_text(&catalog),
            };
            print(json, &catalog, text)
        }
        Command::Chat { prompt, model, system, max_tokens, timeout, tools } => {
            if let Some(tools) = tools.as_deref() {
                group_list(tools, "--tools")?;
            }
            in_time(timeout, chat(client()?, prompt, model, system, max_tokens, tools, json)).await
        }
        Command::Tools(command) => tools(connect, command, json).await,
        Command::Run(args) => run::run(connect, *args, json).await,
        Command::Runs(command) => runs(connect, command, json).await,
        // Switching engines is station control: the administrator token, as for `verso station`.
        Command::Batches(command) => {
            let admin = matches!(
                command,
                BatchesCommand::Start { allow_engine_switch: true, .. } | BatchesCommand::AllowEngineSwitch { .. }
            );
            batches(connect(admin)?, command, json).await
        }
        Command::Pipelines(command) => pipelines(connect, command, json).await,
        Command::Artifacts(ArtifactsCommand::Download { artifact_id, output, force }) => {
            let client = client()?;
            if output == Path::new("-") {
                if json {
                    return Err(Failure::usage("--output - writes the file to stdout, so --json cannot be used"));
                }
                return to_stdout(&client, &artifact_id).await;
            }
            // A directory keeps the file's own name, so the artifact is fetched and its size is known.
            let mut known = None;
            let output = match wants_directory(&output) {
                true => {
                    create_directory(&output)?;
                    let artifact: Artifact = client.get(&["artifacts", &artifact_id], &[]).await?;
                    known = Some(artifact.size);
                    output.join(own_name(&artifact))
                }
                false => {
                    // The file is written beside it: a missing directory is told of --output, not of a temporary one.
                    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty())
                        && !parent.is_dir()
                    {
                        create_directory(parent)?;
                    }
                    output
                }
            };
            let size = download(&client, &artifact_id, &output, force, known).await?;
            let result = json!({ "artifact_id": artifact_id, "output": output, "size": size });
            print(json, &result, output.display().to_string())
        }
        Command::Artifacts(ArtifactsCommand::View { artifact_id }) => {
            let a: Artifact = client()?.get(&["artifacts", &artifact_id], &[]).await?;
            print(
                json,
                &a,
                format!("{}  {}  {} bytes  {}  run {}", a.artifact_id, a.name, a.size, a.media_type, a.run_id),
            )
        }
        // The body is the document: it goes to stdout unchanged, chunk by chunk, so a stream or a file passes through.
        Command::Api { path, method, input, admin, timeout } => {
            in_time(timeout, async {
                let path = api_path(&path)?;
                let method = api_method(method.as_deref(), input.is_some())?;
                let body = match input {
                    Some(path) => Some(read_text(path, "input").await?.into_bytes()),
                    None => None,
                };
                let mut chunks = connect(admin)?.raw(method, &path, body).await?.bytes_stream();
                let mut stdout = std::io::stdout().lock();
                while let Some(chunk) = chunks.next().await {
                    stdout.write_all(&chunk?)?;
                }
                stdout.flush()?;
                Ok(())
            })
            .await
        }
    }
}

/// `verso devices`.
async fn devices(
    connect: impl Fn(bool) -> Result<Client, Failure>,
    command: DevicesCommand,
    json: bool,
) -> Result<(), Failure> {
    match command {
        DevicesCommand::Add { name, grant } => {
            let (role, permissions) = grant.request()?;
            let client = connect(true)?;
            let created: CreatedDevice =
                client.post(&["admin", "devices"], &CreateDevice { name, role, permissions }).await?;
            print(json, &created, created.token.clone())?;
            eprintln!("{}\nthe token is shown only once; on the device:", device_line(&created.device));
            match &created.https {
                Some(https) => {
                    let urls = match &https.urls[..] {
                        [] => format!("https://STATION_ADDRESS:{}", port(https)),
                        urls => urls.join(" --url "),
                    };
                    eprintln!("  verso profile add NAME --url {urls} --fingerprint {}", https.fingerprint);
                    eprintln!("  verso --profile NAME auth login --with-token");
                }
                None => {
                    eprintln!("  network access is off, so the token works only on this computer: {}", client.server())
                }
            }
            Ok(())
        }
        DevicesCommand::Pair { name, grant, addresses } => {
            let (role, permissions) = grant.request()?;
            let request = CreatePairing { name, role, permissions };
            let pairing: Pairing = connect(true)?.post(&["admin", "pairings"], &request).await?;
            print(json, &pairing, pairing.code.clone())?;
            eprintln!("code for {}, works once until {}", pairing.name, pairing.expires_at);
            eprintln!("permissions: {}", pairing.permissions.join(" "));
            let Some(https) = &pairing.https else {
                eprintln!(
                    "network access is off, so no other device can connect yet: set VERSO_LISTEN_HTTPS=ADDRESS:8443 in \
                     ~/.config/verso/server.env, then systemctl --user restart verso-station, and make a new code"
                );
                return Ok(());
            };
            let urls: Vec<String> = match &addresses[..] {
                [] => https.urls.clone(),
                given => given.iter().map(|a| verso_api::https_url(a, port(https))).collect(),
            };
            match urls.is_empty() {
                false => {
                    let uri = verso_api::pairing_uri(&urls, Some(&https.fingerprint), &pairing.code);
                    eprintln!("{}in Verso Deck, paste the whole link:\n  {uri}\nthe same in parts:", qr(&uri));
                    for url in &urls {
                        eprintln!("  address {url}");
                    }
                    eprintln!("  key     {}\n  code    {}", https.fingerprint, pairing.code);
                    eprintln!(
                        "from a computer: verso profile add NAME --url {} --fingerprint {}",
                        urls.join(" --url "),
                        https.fingerprint
                    );
                    eprintln!("                 verso --profile NAME auth pair {}", pairing.code);
                }
                true => eprintln!(
                    "the station listens on all interfaces: add --address with the address the device reaches it by\n  \
                     key {}\n  code {}",
                    https.fingerprint, pairing.code
                ),
            }
            Ok(())
        }
        DevicesCommand::List => {
            let list: DeviceList = connect(true)?.get(&["admin", "devices"], &[]).await?;
            let lines = table(list.devices.iter().map(|d| device_row(d, &list.devices)).collect());
            if lines.is_empty() && !json {
                eprintln!("no paired devices. To connect one: verso devices pair NAME");
            }
            print(json, &list, lines.join("\n"))
        }
        DevicesCommand::Edit { device_id, allow, deny } => {
            if allow.is_empty() && deny.is_empty() {
                return Err(Failure::usage("give --allow or --deny"));
            }
            let client = connect(true)?;
            let list: DeviceList = client.get(&["admin", "devices"], &[]).await?;
            let added = list.devices.iter().filter(|d| d.added_by.as_ref() == Some(&device_id)).count();
            let device = list.devices.into_iter().find(|d| d.device_id == device_id);
            let device =
                device.ok_or_else(|| Failure::usage(format!("no device {device_id}")).with_code("not_found"))?;
            let deny = Grants::parse(&deny).map_err(Failure::usage)?;
            let mut list: Vec<Permission> =
                Grants::parse(&device.permissions).map_err(Failure::error)?.iter().cloned().collect();
            list.retain(|p| !deny.iter().any(|d| d == p));
            list.extend(Grants::parse(&allow).map_err(Failure::usage)?.iter().cloned());
            let update = UpdateDevice { permissions: Grants::new(list).strings() };
            let device: Device = client.patch(&["admin", "devices", &device_id], &update).await?;
            print(json, &device, device_line(&device))?;
            if added > 0 {
                eprintln!("the devices it added keep their permissions ({added}): see verso devices list");
            }
            Ok(())
        }
        DevicesCommand::Revoke { device_id, keep_added } => {
            let query: &[_] = if keep_added { &[("keep_added", "true")] } else { &[] };
            let revoked: RevokedDevice = connect(true)?.delete(&["admin", "devices", &device_id], query).await?;
            let mut lines = vec![format!("revoked {} {}", revoked.device.device_id, revoked.device.name)];
            let also = revoked.also_revoked.iter();
            lines.extend(also.map(|d| format!("revoked {} {}, added by it", d.device_id, d.name)));
            print(json, &revoked, lines.join("\n"))
        }
    }
}

/// `verso station`: most commands answer with the station after them.
async fn station(
    connect: impl Fn(bool) -> Result<Client, Failure>,
    command: StationCommand,
    json: bool,
) -> Result<(), Failure> {
    let client = || connect(true);
    let station: Station = match command {
        StationCommand::Status => client()?.get(&["station"], &[]).await?,
        StationCommand::Start { engine_id, preset, yes } => {
            let body = StartEngine { preset, confirm: yes };
            client()?.change(&["station", "engines", &engine_id, "start"], &body).await?
        }
        StationCommand::Stop { engine_id, yes } => {
            client()?.change(&["station", "engines", &engine_id, "stop"], &Confirm { confirm: yes }).await?
        }
        StationCommand::Action { action_id, yes } => {
            client()?.change(&["station", "actions", &action_id], &Confirm { confirm: yes }).await?
        }
        StationCommand::Update { engine_id: None, .. } => return update_station(&client()?, json).await,
        StationCommand::Update { engine_id: Some(id), check: true, .. } => {
            let path = ["station", "engines", &id, "update-check"];
            let station: Station = client()?.change(&path, &serde_json::json!({})).await?;
            return print(json, &station, update_text(&station, &id));
        }
        StationCommand::Update { engine_id: Some(id), yes, .. } => {
            client()?.change(&["station", "engines", &id, "update"], &Confirm { confirm: yes }).await?
        }
        StationCommand::Add { form: None, .. } => {
            let list: EngineTemplateList = client()?.get(&["admin", "engine-templates"], &[]).await?;
            let forms: Vec<_> = list.templates.iter().map(engine_form_text).collect();
            if forms.is_empty() && !json {
                eprintln!(
                    "nothing can be added yet: the station has no driver, or its driver offers no forms. To turn on the \
                     driver from the package, put VERSO_STATION_DRIVER=/usr/bin/verso-station-driver into \
                     ~/.config/verso/server.env on the station, then: systemctl --user restart verso-station"
                );
            }
            return print(json, &list, forms.join("\n\n"));
        }
        StationCommand::Add { form: Some(template_id), values } => {
            let pair = |v: &String| v.split_once('=').map(|(name, value)| (name.to_owned(), value.to_owned()));
            let given: Option<_> = values.iter().map(pair).collect();
            let values = given.ok_or_else(|| Failure::usage("the fields are given as NAME=VALUE"))?;
            client()?.change(&["admin", "engines"], &AddEngine { template_id, values }).await?
        }
        StationCommand::Remove { engine_id } => client()?.delete(&["admin", "engines", &engine_id], &[]).await?,
        StationCommand::AutoUpdate { state } => {
            let mut policy: UpdatePolicy = client()?.get(&["admin", "updates"], &[]).await?;
            if let Some(state) = state {
                policy.auto = matches!(state, Switch::On);
                policy = client()?.patch(&["admin", "updates"], &policy).await?;
            }
            return print(json, &policy, policy_text(&policy));
        }
        // An `on`/`off` names one network, and clap fills the arguments in order, so it is always there.
        StationCommand::Network { network_id, state: Some(state) } => {
            let Some(id) = network_id else {
                return Err(Failure::usage("name a network: verso station network [NETWORK_ID [on|off]]"));
            };
            let body = UpdateNetwork { enabled: matches!(state, Switch::On) };
            let network: Network = client()?.patch(&["admin", "networks", &id], &body).await?;
            print(json, &network, network_text(&network))?;
            // On stderr, so that stdout stays the answer alone, and only with an address: with none there is no
            // address for the devices to learn of yet.
            if network.enabled && !network.urls.is_empty() && !json {
                eprintln!("{NETWORK_ON}");
            }
            return Ok(());
        }
        StationCommand::Network { network_id, state: None } => match network_id {
            None => {
                let list: NetworkList = client()?.get(&["admin", "networks"], &[]).await?;
                let lines: Vec<_> = list.networks.iter().map(network_text).collect();
                if lines.is_empty() && !json {
                    eprintln!("the station's program knows no private networks");
                }
                return print(json, &list, lines.join("\n\n"));
            }
            Some(id) => {
                let list: NetworkList = client()?.get(&["admin", "networks"], &[]).await?;
                let network = list
                    .networks
                    .into_iter()
                    .find(|network| network.network_id == id)
                    .ok_or_else(|| Failure::usage(format!("no private network {id}")).with_code("not_found"))?;
                return print(json, &network, network_text(&network));
            }
        },
    };
    print(json, &station, station_text(&station))
}

/// `verso tools`.
async fn tools(
    connect: impl Fn(bool) -> Result<Client, Failure>,
    command: ToolsCommand,
    json: bool,
) -> Result<(), Failure> {
    let client = || connect(false);
    match command {
        ToolsCommand::List { full } => {
            let list: ToolList = client()?.get(&["tools"], &[]).await?;
            let lines: Vec<_> = list.tools.iter().map(tool_line).collect();
            let value = serde_json::to_value(&list).map_err(anyhow::Error::from)?;
            if lines.is_empty() && !json {
                eprintln!(
                    "no tools are active yet. On the station the official ones are in /usr/share/verso/tools: verso tools \
                     install DIR, then verso tools activate ID"
                );
            }
            print(json, &lean(value, full, "tools", &["input_schema", "output_schema"]), lines.join("\n"))
        }
        ToolsCommand::View { tool_id } => {
            let (namespace, name) = split_tool(&tool_id)?;
            let tool: Tool = client()?.get(&["tools", namespace, name], &[]).await?;
            print(json, &tool, tool_text(&tool))
        }
        ToolsCommand::Validate { dir } => {
            let manifest = Manifest::load(&dir).map_err(Failure::usage)?;
            let packed = package::pack(&dir)?;
            let signed = match package::signature(&dir, &packed)? {
                Some(s) => format!(", signed with key {}", s.key),
                None => ", not signed".into(),
            };
            let tool = ToolVersion { tool_id: manifest.id, version: manifest.version.to_string() };
            print(json, &tool, format!("{} {} is valid{signed}", tool.tool_id, tool.version))
        }
        ToolsCommand::Keygen { output } => {
            let key = verso_api::signature::generate().map_err(Failure::error)?;
            let public = Signature::sign(&key, "").map_err(Failure::error)?.key;
            let dir = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            // Temporary files are created with access for the owner only.
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            writeln!(file, "{}", verso_api::signature::hex(&key))?;
            file.persist_noclobber(&output)
                .map_err(|e| Failure::error(format!("{}: {}", output.display(), e.error)))?;
            print(json, &json!({ "key": public }), format!("public key: {public}"))
        }
        ToolsCommand::Sign { dir, key } => {
            Manifest::load(&dir).map_err(Failure::usage)?;
            let text = std::fs::read_to_string(&key)
                .map_err(|e| Failure::usage(format!("cannot read {}: {e}", key.display())))?;
            let key = verso_api::signature::unhex(text.trim())
                .map_err(|e| Failure::usage(format!("{}: {e}", key.display())))?;
            let packed = package::pack(&dir)?;
            let digest = verso_api::signature::digest(&packed)?;
            let signature = Signature::sign(&key, &digest).map_err(Failure::error)?;
            std::fs::write(dir.join(verso_api::signature::FILE), format!("{}\n", json!(signature)))?;
            print(json, &signature, format!("signed with key {}", signature.key))
        }
        ToolsCommand::Install { dir } => {
            // Manifest errors are reported before sending.
            let manifest = Manifest::load(&dir).map_err(Failure::usage)?;
            if let Executor::Process { network: true, .. } = manifest.executor {
                eprintln!("warning: this tool can reach the internet and the local network of the station");
            }
            let package = package::pack(&dir)?;
            let signature = package::signature(&dir, &package)?;
            // The official tools came inside the package of the station, which apt has checked.
            let official = dir.canonicalize().is_ok_and(|d| d.starts_with("/usr/share/verso/tools"));
            if signature.is_none() && !official {
                eprintln!("warning: the package is not signed, see verso tools sign");
            }
            let tool = connect(true)?.import_tool(package, signature).await?;
            print(json, &tool, format!("installed {} {}", tool.tool_id, tool.version))?;
            eprintln!("to use it: {}", next(&format!("tools activate {}", tool.tool_id)));
            Ok(())
        }
        ToolsCommand::Activate { tool_id, version } => {
            let (namespace, name) = split_tool(&tool_id)?;
            let path = ["admin", "tools", namespace, name, "activate"];
            let client = connect(true)?;
            let version = match version {
                Some(version) => version,
                None => {
                    let list: InstalledToolList = client.get(&["admin", "tools"], &[]).await?;
                    let newest = list.tools.iter().find(|t| t.tool_id == tool_id).and_then(InstalledTool::newest);
                    newest.map(str::to_owned).ok_or_else(|| {
                        Failure::usage(format!("{tool_id} is not installed: verso tools install DIR"))
                            .with_code("not_found")
                    })?
                }
            };
            let tool: ToolVersion = client.post(&path, &ActivateTool { version }).await?;
            print(json, &tool, format!("activated {} {}", tool.tool_id, tool.version))?;
            eprintln!("its fields and a command to start it: {}", next(&format!("tools view {}", tool.tool_id)));
            Ok(())
        }
        ToolsCommand::Deactivate { tool_id } => {
            let (namespace, name) = split_tool(&tool_id)?;
            let path = ["admin", "tools", namespace, name, "deactivate"];
            let list: InstalledToolList = connect(true)?.act(&path).await?;
            print(json, &list, installed_text(&list))
        }
        ToolsCommand::Remove { tool_id, yes } => {
            let (namespace, name) = split_tool(&tool_id)?;
            if !yes {
                confirm_removal(&tool_id).await?;
            }
            let list: InstalledToolList = connect(true)?.delete(&["admin", "tools", namespace, name], &[]).await?;
            print(json, &list, format!("removed {tool_id}"))
        }
        ToolsCommand::Settings { tool_id, values, reset } => {
            let (namespace, name) = split_tool(&tool_id)?;
            let path = ["admin", "tools", namespace, name, "settings"];
            let client = connect(true)?;
            let mut settings: ToolSettings = client.get(&path, &[]).await?;
            if !values.is_empty() || !reset.is_empty() {
                let mut changes: serde_json::Map<_, _> = reset.into_iter().map(|n| (n, Value::Null)).collect();
                for pair in values {
                    let (key, text) = pair.split_once('=').ok_or_else(|| Failure::usage("expected NAME=VALUE"))?;
                    let raw = matches!(settings.schema["properties"][key]["type"].as_str(), Some("string") | None);
                    let value = match serde_json::from_str(text) {
                        Ok(value) if !raw => value,
                        _ => Value::String(text.into()),
                    };
                    changes.insert(key.into(), value);
                }
                settings = client.patch(&path, &UpdateToolSettings { values: changes }).await?;
            }
            print(json, &settings, settings_text(&settings))
        }
        // What models see is the owner's choice: the administrator token, as for the settings above.
        ToolsCommand::Llm { tool_id, show, hide, reset } => {
            let (namespace, name) = split_tool(&tool_id)?;
            let path = ["admin", "tools", namespace, name, "llm"];
            let client = connect(true)?;
            let llm: ToolLlm = match show || hide || reset {
                true => {
                    let visible = match (show, hide) {
                        (true, _) => Some(true),
                        (false, true) => Some(false),
                        // --reset: `default` of the manifest rules again.
                        _ => None,
                    };
                    client.patch(&path, &UpdateToolLlm { visible }).await?
                }
                false => client.get(&path, &[]).await?,
            };
            print(json, &llm, llm_text(&llm))
        }
        ToolsCommand::Installed => {
            let list: InstalledToolList = connect(true)?.get(&["admin", "tools"], &[]).await?;
            print(json, &list, installed_text(&list))
        }
    }
}

/// `verso runs`.
async fn runs(
    connect: impl Fn(bool) -> Result<Client, Failure>,
    command: RunsCommand,
    json: bool,
) -> Result<(), Failure> {
    let client = || connect(false);
    match command {
        RunsCommand::Create { task, allow_engine_switch } => {
            let client = || connect(allow_engine_switch);
            let run: Run = send_task(client, &["runs"], task, allow_engine_switch).await?;
            print(json, &run, run.run_id.clone())
        }
        // Switching engines is station control: the administrator token, as for `verso station`.
        RunsCommand::AllowEngineSwitch { run_id } => {
            let run: Run = connect(true)?.act(&["runs", &run_id, "allow-engine-switch"]).await?;
            print(json, &run, run_text(&run))
        }
        RunsCommand::Cancel { run_id } => {
            let run: Run = client()?.act(&["runs", &run_id, "cancel"]).await?;
            print(json, &run, run_text(&run))
        }
        RunsCommand::List { page, status, tool, batch, pipeline, full } => {
            let mut query = page.query();
            if !status.is_empty() {
                query.push(("status", status.join(",")));
            }
            for (name, value) in [("tool_id", tool), ("batch_id", batch), ("pipeline_id", pipeline)] {
                if let Some(value) = value {
                    query.push((name, value));
                }
            }
            let list: RunList = client()?.get(&["runs"], &query).await?;
            let rows: Vec<_> = list
                .runs
                .iter()
                .map(|r| vec![r.run_id.clone(), r.status.as_str().into(), r.created_at.clone(), r.tool_id.clone()])
                .collect();
            let text = page_text(rows, &list.next_cursor);
            let value = serde_json::to_value(&list).map_err(anyhow::Error::from)?;
            print(json, &lean(value, full, "runs", &["input"]), text)
        }
        RunsCommand::Download { run_id, output_dir, force, skip_existing } => {
            let client = client()?;
            let run: Run = client.get(&["runs", &run_id], &[]).await?;
            if !run.status.is_final() {
                return Err(Failure::usage(format!(
                    "run {run_id} is still {}: wait for it with {}",
                    run.status.as_str(),
                    next(&format!("runs wait {run_id}"))
                ))
                .with_code("run_unfinished"));
            }
            if run.artifacts.is_empty() {
                return Err(Failure::error(format!("run {run_id} ({}) has no files", run.status.as_str())));
            }
            create_directory(&output_dir)?;
            let mut files = vec![];
            for a in &run.artifacts {
                let path = output_dir.join(own_name(a));
                if skip_existing && already_there(&path, a.size) {
                    files
                        .push(json!({ "artifact_id": a.artifact_id, "output": path, "size": a.size, "skipped": true }));
                    continue;
                }
                let size = download(&client, &a.artifact_id, &path, force, Some(a.size)).await?;
                files.push(json!({ "artifact_id": a.artifact_id, "output": path, "size": size }));
            }
            let lines: Vec<_> = files.iter().filter_map(|f| f["output"].as_str()).collect();
            print(json, &json!({ "run_id": run_id, "files": files }), lines.join("\n"))
        }
        RunsCommand::View { run_id } => {
            let run: Run = client()?.get(&["runs", &run_id], &[]).await?;
            print(json, &run, run_text(&run))
        }
        RunsCommand::Wait { run_id, timeout } => {
            let client = client()?;
            let fetch = async || client.get::<Run>(&["runs", &run_id], &[]).await;
            let (run, blocked) = wait(&run_id, timeout, fetch, run_pending).await?;
            print(json, &run, run_text(&run))?;
            if blocked {
                return Err(needs_consent(
                    &format!("run {run_id}"),
                    &next(&format!("runs allow-engine-switch {run_id}")),
                ));
            }
            match run.status {
                RunStatus::Succeeded => Ok(()),
                _ => Err(run_failure(&run)),
            }
        }
    }
}

fn requests_text(list: &ChatRequestList) -> String {
    let rows: Vec<_> = list
        .requests
        .iter()
        .map(|r| {
            let device = r.device_name.as_deref().or(r.device_id.as_deref()).unwrap_or("the station");
            let who = r.client.as_ref().map_or_else(|| device.to_owned(), |c| format!("{device} · {c}"));
            let tokens = match (r.prompt_tokens, r.completion_tokens) {
                (Some(p), Some(c)) => format!("{p}+{c}"),
                _ => "-".into(),
            };
            let per_second = |tokens: Option<u64>, ms: Option<f64>| match (tokens, ms) {
                (Some(n), Some(ms)) if n > 0 && ms > 0.0 => format!("{:.0}", n as f64 * 1000.0 / ms),
                _ => "-".into(),
            };
            let read = per_second(r.read_tokens, r.read_ms);
            let speed = match per_second(r.generated_tokens, r.generated_ms) {
                wrote if wrote == "-" && read == "-" => "-".into(),
                wrote => format!("{read}/{wrote} tok/s"),
            };
            let model = r.model.as_deref().unwrap_or("?");
            let mut line = vec![r.created_at.clone(), who, model.to_owned(), tokens, speed];
            line.push(format!("{}{}", if r.stream == Some(true) { "stream " } else { "" }, r.outcome.as_str()));
            line
        })
        .collect();
    page_text(rows, &list.next_cursor)
}

fn perf_text(list: &PerfList) -> String {
    let rows: Vec<_> = list
        .samples
        .iter()
        .map(|s| {
            let pct = |v: Option<u8>| v.map_or_else(|| "-".into(), |v| format!("{v}%"));
            let gib = |v: Option<u64>| v.map_or_else(|| "-".into(), |v| format!("{:.1}G", v as f64 / 1073741824.0));
            let watts = s.watts.map_or_else(|| "-".into(), |w| format!("{w:.0} W"));
            vec![
                s.at.clone(),
                pct(s.cpu),
                format!("{}/{}", gib(s.ram), gib(s.ram_total)),
                pct(s.gpu_busy),
                format!("{}/{}", gib(s.vram), gib(s.vram_total)),
                watts,
            ]
        })
        .collect();
    page_text(rows, &list.next_cursor)
}

fn switches_text(list: &EngineSwitchList) -> String {
    let rows: Vec<_> = list
        .switches
        .iter()
        .map(|s| {
            let target = match &s.preset {
                Some(preset) => format!("{} ({preset})", s.target),
                None => s.target.clone(),
            };
            vec![
                s.at.clone(),
                format!("{} {}", s.kind, target),
                s.actor.clone(),
                format!("{:.0} s", s.duration_ms as f64 / 1000.0),
                s.outcome.as_str().into(),
            ]
        })
        .collect();
    page_text(rows, &list.next_cursor)
}

fn load_text(list: &LoadList) -> String {
    match list.updated_at {
        None => "no station driver, so there is no list of processes; the load of the machine: verso stats".to_owned(),
        Some(_) if list.processes.is_empty() => "the driver reports no load".to_owned(),
        Some(_) => {
            let rows: Vec<_> = list
                .processes
                .iter()
                .map(|p| {
                    let mut whose = match (&p.engine_id, &p.run_id) {
                        (Some(engine), _) => engine.clone(),
                        (None, Some(run)) => format!("run {run}"),
                        (None, None) => "-".to_owned(),
                    };
                    // a client talks to the engine's port itself, so Verso never sees that request
                    if let Some(engine) = &p.client_of {
                        whose = format!("direct to {engine}");
                    }
                    let vram =
                        p.vram_bytes.map_or_else(|| "-".to_owned(), |v| format!("{:.1}G", v as f64 / 1073741824.0));
                    vec![
                        p.pid.to_string(),
                        p.name.clone(),
                        format!("{:.0}%", p.cpu_percent),
                        format!("{:.1}G", p.memory_bytes as f64 / 1073741824.0),
                        vram,
                        whose,
                    ]
                })
                .collect();
            let mut lines = table(rows);
            // connections that never came near Verso, told of by address and engine
            for other in &list.other_clients {
                lines.push(format!(
                    "direct to {} from {}: {} connection(s)",
                    other.engine_id, other.address, other.connections
                ));
            }
            lines.join("\n")
        }
    }
}

/// One question to the chat model. The answer goes to stdout, what the station's tools did goes to stderr.
async fn chat(
    client: Client,
    prompt: PathBuf,
    model: Option<String>,
    system: Option<String>,
    max_tokens: Option<u32>,
    tools: Option<String>,
    json: bool,
) -> Result<(), Failure> {
    let question = match prompt == Path::new("-") {
        true => read_text(prompt, "question").await?.trim().to_owned(),
        false => prompt.to_string_lossy().into_owned(),
    };
    let model = match model {
        Some(model) => model,
        // The station's own list of models, in the OpenAI shape: `{"data": [{"id": ...}]}`.
        None => {
            let models = chat_json(client.raw(Method::GET, "/v1/models", None).await?).await?;
            let first = models["data"].as_array().and_then(|data| data.first()).and_then(|m| m["id"].as_str());
            first.map(str::to_owned).ok_or_else(|| Failure::error("no chat model answers: see verso station status"))?
        }
    };
    let body = chat_body(&model, system.as_deref(), &question, max_tokens);
    let sent = serde_json::to_vec(&body).map_err(anyhow::Error::from)?;
    // The header asks the station to run the tool calls itself and to tell of them in `verso.events`.
    let headers: Vec<(&str, &str)> = match tools.as_deref() {
        Some(tools) => vec![("X-Verso-Tools", tools)],
        None => vec![],
    };
    let answer = chat_json(client.raw_with(Method::POST, "/v1/chat/completions", Some(sent), &headers).await?).await?;
    let text = answer["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Failure::error("the chat answered without a message"))?;
    // The events go to stderr, so stdout stays the answer alone and can be piped.
    if tools.is_some() {
        for event in answer["verso"]["events"].as_array().into_iter().flatten() {
            if let Some(line) = event_line(event) {
                eprintln!("{line}");
            }
        }
    }
    if answer["choices"][0]["finish_reason"] == "length" {
        eprintln!("the answer is cut: the model reached its limit of tokens, see --max-tokens");
    }
    print(json, &answer, text)
}

/// The rows of a page, and how to get the next one.
fn page_text(rows: Vec<Vec<String>>, next: &Option<String>) -> String {
    let mut lines = table(rows);
    lines.extend(next.iter().map(|c| format!("more: --cursor {c}")));
    lines.join("\n")
}

/// The body of a chat completion: the model, the messages (the system one first when given) and `max_tokens`.
fn chat_body(model: &str, system: Option<&str>, prompt: &str, max_tokens: Option<u32>) -> Value {
    let mut messages = Vec::new();
    if let Some(system) = system {
        messages.push(json!({ "role": "system", "content": system }));
    }
    messages.push(json!({ "role": "user", "content": prompt }));
    let mut body = json!({ "model": model, "messages": messages });
    if let Some(max_tokens) = max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    body
}

/// One line on stderr for an event of the tool loop, and `None` for one that is not shown, such as `summary`.
fn event_line(event: &Value) -> Option<String> {
    let verso = &event["verso"];
    let field = |name: &str| verso[name].as_str().map(str::to_owned);
    match verso["event"].as_str()? {
        "tool_call" => match field("arguments") {
            Some(arguments) => Some(format!("→ {} {}", field("name")?, cut(&arguments, 100))),
            None => Some(format!("→ {}", field("name")?)),
        },
        "tool_result" => {
            let name = field("name")?;
            let detail = field("text").unwrap_or_default();
            let detail = cut(detail.lines().next().unwrap_or_default(), 100);
            let mut line = match verso["failed"].as_bool() {
                Some(true) => format!("← {name} failed: {detail}"),
                _ => format!("← {name}: {detail}"),
            };
            // The text is cut, so the files are named by themselves, each ready for `verso artifacts download`.
            for file in verso["files"].as_array().into_iter().flatten() {
                if let (Some(id), Some(file)) = (file["artifact_id"].as_str(), file["name"].as_str()) {
                    line.push_str(&format!("\n  {id}  {file}"));
                }
            }
            Some(line)
        }
        "tools_unavailable" => Some(format!("tools are unavailable: {}", field("reason")?)),
        "error" => Some(format!("error: {}", field("message")?)),
        _ => None,
    }
}

/// A JSON answer of the server; anything else is a server that does not speak the OpenAI shape.
async fn chat_json(response: reqwest::Response) -> Result<Value, Failure> {
    response.json().await.map_err(|e| Failure::error(format!("the answer is not valid JSON: {e}")))
}

/// A list of groups as `--groups` and `--tools` take it. The value goes into a URL or a header as it is, so only
/// the characters that need no encoding are allowed: a group id is lowercase letters, digits, `_`, `-` and `,`;
/// `default` passes as well.
fn group_list(value: &str, flag: &str) -> Result<(), Failure> {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | ',');
    if value.is_empty() || !value.chars().all(plain) {
        return Err(Failure::usage(format!("{flag} takes group ids: lowercase letters, digits, `_`, `-` and `,`")));
    }
    Ok(())
}

/// The catalogue as lines: one block per group, and its tools with the description the model gets, cut short.
fn llm_catalog_text(catalog: &LlmCatalog) -> String {
    if catalog.groups.is_empty() {
        return "No tools are offered to models".to_owned();
    }
    let mut lines = vec![];
    for group in &catalog.groups {
        let state = if group.default { "on" } else { "off" };
        lines.push(format!("{} ({state} by default)", group.id));
        lines.extend(group.tools.iter().map(|t| format!("  {} — {}", t.name, cut(&t.description, 100))));
    }
    lines.join("\n")
}

/// `text` in at most `chars` characters, the ellipsis in the last place when a part of it was left out.
fn cut(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_owned();
    }
    format!("{}…", text.chars().take(chars - 1).collect::<String>())
}

/// One check of `verso doctor`: `ok` is null when the check did not run.
#[derive(Clone, Serialize)]
struct Check {
    name: String,
    ok: Option<bool>,
    detail: String,
    /// The exit code this failure carries, as the command that found it would return.
    #[serde(skip)]
    exit: Option<u8>,
    /// Another address answered, so this one did not fail the doctor: it is printed as `warn`.
    #[serde(skip)]
    warn: bool,
}

impl Check {
    fn done(name: impl Into<String>, detail: String) -> Self {
        Self { name: name.into(), ok: Some(true), detail, exit: None, warn: false }
    }

    fn refused(f: Failure, name: impl Into<String>, detail: String) -> Self {
        Self { name: name.into(), ok: Some(false), detail, exit: Some(f.exit), warn: false }
    }

    fn skipped(name: impl Into<String>, detail: String) -> Self {
        Self { name: name.into(), ok: None, detail, exit: None, warn: false }
    }

    /// One line on stdout: `ok   NAME: detail`, `warn NAME: detail`, `FAIL NAME: detail` or `skip NAME: detail`.
    fn line(&self) -> String {
        let state = match (self.warn, self.ok) {
            (true, _) => "warn",
            (false, Some(true)) => "ok  ",
            (false, Some(false)) => "FAIL",
            (false, None) => "skip",
        };
        format!("{state} {}: {}", self.name, self.detail)
    }
}

/// `GET /health` of one address alone, so the pinned key of that address is what is checked.
async fn health(profile: &Profile, url: &str) -> Result<String, Failure> {
    let answer = Client::for_address(profile, url)?.raw(Method::GET, "/health", None).await?;
    // Only a profile that pins a key can claim the answer came from it.
    Ok(match profile.fingerprint.is_some() {
        true => format!("answers {} with the pinned key", answer.status()),
        false => format!("answers {}", answer.status()),
    })
}

/// `verso doctor`: no connection, a refused token and an incompatible API are told apart.
async fn doctor(profile_arg: Option<&str>, json: bool) -> Result<(), Failure> {
    let config = Config::load()?;
    // The profile is picked exactly as the other commands pick it: `--profile`, the saved one, or this machine.
    let (name, selected) = match config.automatic().filter(|_| profile_arg.is_none()) {
        Some(local) => ("(this machine)".to_owned(), local),
        None => {
            let name = config.name(profile_arg)?.to_owned();
            let selected = config.select(Some(&name))?;
            (name, selected)
        }
    };
    let addresses: Vec<String> = selected.urls().cloned().collect();
    let mut checks = vec![Check::done("profile", format!("{name}  {}", addresses.join("  ")))];
    let mut answered = 0;
    for url in &addresses {
        let name = format!("address {url}");
        match health(&selected, url).await {
            Ok(detail) => {
                answered += 1;
                checks.push(Check::done(name, detail));
            }
            Err(f) => {
                let detail = f.message.clone();
                checks.push(Check::refused(f, name, detail));
            }
        }
    }
    if answered > 0 {
        // A profile lists a home and a remote address, one of them usually down: with one answering, a dead address
        // is a warning and sets no exit code.
        for check in &mut checks {
            if check.ok == Some(false) {
                check.ok = None;
                check.warn = true;
            }
        }
    }
    let client = match Client::new(&selected, false) {
        Ok(client) => Some(client),
        Err(f) => {
            let detail = f.message.clone();
            checks.push(Check::refused(f, "token", detail));
            None
        }
    };
    if answered == 0 {
        if client.is_some() {
            checks.push(Check::skipped("token", "no address answered".into()));
        }
        checks.push(Check::skipped("api", "no address answered".into()));
        checks.push(Check::skipped("server", "no address answered".into()));
        // Away from home, the hint of a network the profile knows says what has to be turned on there.
        for network in &selected.networks {
            if let Some(hint) = &network.hint {
                checks.push(Check::skipped(format!("network {}", network.title), hint.clone()));
            }
        }
    } else if let Some(client) = &client {
        match client.get::<Me>(&["me"], &[]).await {
            Ok(me) => {
                let who = me.device.as_ref().map_or_else(|| "no device".to_owned(), |d| d.name.clone());
                checks.push(Check::done("token", format!("{who}, permissions: {}", me.permissions.join(" "))));
            }
            Err(f) => {
                let detail = match f.exit {
                    4 => format!("the token is refused: {}", f.message),
                    _ => f.message.clone(),
                };
                checks.push(Check::refused(f, "token", detail));
            }
        }
        match client.get::<Value>(&["capabilities"], &[]).await {
            Ok(caps) => match caps["api_version"].as_str() {
                Some("v1") => {
                    let features: Vec<&str> =
                        caps["features"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                    let detail = match features.is_empty() {
                        true => "v1".to_owned(),
                        false => format!("v1, features: {}", features.join(", ")),
                    };
                    checks.push(Check::done("api", detail));
                }
                other => {
                    let detail = format!("incompatible API: {}", other.unwrap_or("unknown"));
                    checks.push(Check::refused(Failure::error(detail.clone()), "api", detail));
                }
            },
            Err(f) => {
                let detail = f.message.clone();
                checks.push(Check::refused(f, "api", detail));
            }
        }
        match client.get::<Status>(&["status"], &[]).await {
            Ok(status) => checks.push(Check::done(
                "server",
                format!(
                    "Verso Station {}, {} running, {} queued",
                    status.server_version, status.runs.running, status.runs.queued
                ),
            )),
            Err(f) => {
                let detail = f.message.clone();
                checks.push(Check::refused(f, "server", detail));
            }
        }
    }
    let failed = doctor_exit(&checks);
    let value = json!({ "ok": !checks.iter().any(|c| c.ok == Some(false)), "checks": checks.clone() });
    let text = checks.iter().map(Check::line).collect::<Vec<_>>().join("\n");
    print(json, &value, text)?;
    match failed {
        None => Ok(()),
        Some((code, message)) => Err(Failure::new(code as u8, message)),
    }
}

/// The exit code of `verso doctor`: that of the first check that failed, `None` when none failed.
fn doctor_exit(checks: &[Check]) -> Option<(i32, String)> {
    let first = checks.iter().find(|c| c.ok == Some(false))?;
    let kind = first.name.split(' ').next().unwrap_or_default();
    let detail = first.detail.lines().next().unwrap_or_default().to_owned();
    Some(match (kind, first.exit) {
        ("address", _) => (5, "the station did not answer".to_owned()),
        ("token", Some(4)) => (4, "the token is refused".to_owned()),
        ("api", Some(1)) => (1, "incompatible API".to_owned()),
        (_, Some(code)) => (i32::from(code), detail),
        (_, None) => (1, detail),
    })
}

fn profile(command: ProfileCommand, json: bool) -> Result<(), Failure> {
    let mut config = Config::load()?;
    match command {
        ProfileCommand::Add { name, urls, fingerprint, token_file, admin_token_file } => {
            for url in &urls {
                let address = client::parse_url(url).map_err(Failure::usage)?;
                if fingerprint.is_some() && address.scheme() != "https" {
                    return Err(Failure::usage("--fingerprint needs https URLs"));
                }
            }
            let (url, more_urls) = (urls[0].clone(), urls[1..].to_vec());
            let token_file = token_file.map(std::path::absolute).transpose()?;
            let admin_token_file = admin_token_file.map(std::path::absolute).transpose()?;
            let saved = Profile { url, more_urls, fingerprint, token_file, admin_token_file, networks: vec![] };
            config.profiles.insert(name.clone(), saved);
            // the only station there is; with one on this machine or another choice, that one stays
            if config.current.is_none() && config.automatic().is_none() {
                config.current = Some(name.clone());
            }
            config.save()?;
            let text = match config.current.as_ref() == Some(&name) {
                true => format!("saved profile {name}, the default one"),
                false => format!("saved profile {name}; to make it the default: verso profile use {name}"),
            };
            print(json, &json!({ "name": name }), text)
        }
        ProfileCommand::List => {
            let automatic = config.automatic();
            let current = |name: &String| config.current.as_ref() == Some(name);
            let items: Vec<_> = config
                .profiles
                .iter()
                .map(|(name, p)| json!({ "name": name, "url": p.url, "more_urls": p.more_urls, "current": current(name) }))
                .collect();
            let local = automatic.as_ref().map(|local| {
                format!("* (this machine)  {}  no profile is chosen: the station's data directory is used", local.url)
            });
            let saved = config.profiles.iter().map(|(name, p)| {
                let urls: Vec<_> = p.urls().map(String::as_str).collect();
                format!("{} {name}  {}", if current(name) { "*" } else { " " }, urls.join("  "))
            });
            let lines: Vec<_> = local.into_iter().chain(saved).collect();
            let mut value = json!({ "profiles": items });
            if let Some(local) = &automatic {
                value["automatic"] = json!({ "url": local.url });
            }
            print(json, &value, lines.join("\n"))
        }
        ProfileCommand::Refresh { .. } => unreachable!("handled in execute: it asks the station"),
        ProfileCommand::Use { name } => {
            config.select(Some(&name))?;
            config.current = Some(name.clone());
            config.save()?;
            print(json, &json!({ "name": name }), format!("default profile: {name}"))
        }
    }
}

async fn auth(command: AuthCommand, profile: Option<&str>, json: bool) -> Result<(), Failure> {
    let mut config = Config::load()?;
    // Checking needs no saved profile: without one it is the server on this machine; signing in saves a token for a name.
    let automatic = config.automatic().filter(|_| profile.is_none() && matches!(command, AuthCommand::Status));
    let saved = automatic.is_none();
    let (name, selected) = match automatic {
        Some(local) => ("(this machine)".to_owned(), local),
        None => {
            let name = config.name(profile)?.to_owned();
            let selected = config.select(Some(&name))?;
            (name, selected)
        }
    };
    let text = match command {
        AuthCommand::Login { .. } => {
            let token = read_text("-".into(), "token").await?.trim().to_owned();
            if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(Failure::usage("expected a token on stdin"));
            }
            let me: Me = Client::with_token(&selected, token.clone())?.get(&["me"], &[]).await?;
            config = Config::load()?; // another command may have changed it while the station answered
            config.save_token(&name, &token)?;
            tell(&config.learn(&name, &me.addresses, me.networks.as_deref())?);
            format!("signed in to {} as profile {name}", selected.url)
        }
        AuthCommand::Pair { code } => {
            // No token yet: the code is the credential, and the pinned key is checked before it is sent.
            let created: CreatedDevice = Client::with_token(&selected, String::new())?
                .post(&["pairings", "redeem"], &RedeemPairing { code })
                .await?;
            config = Config::load()?; // another command may have changed it while the station answered
            config.save_token(&name, &created.token)?;
            let urls = created.https.as_ref().map(|h| h.urls.clone()).unwrap_or_default();
            // Redeeming answers no `/me`: ask it once with the new token, so that the addresses are marked at once.
            // A failure here changes nothing of the pairing, which succeeded all the same.
            match Client::with_token(&selected, created.token.clone())?.get::<Me>(&["me"], &[]).await {
                Ok(me) => tell(&config.learn(&name, &me.addresses, me.networks.as_deref())?),
                Err(_) => tell(&config.learn(&name, &urls, None)?),
            }
            format!("paired with {} as device {} {}", selected.url, created.device.device_id, created.device.name)
        }
        // Only reads: addresses the profile lacks are named, `profile refresh` adds them.
        AuthCommand::Status => {
            let me: Me = Client::new(&selected, false)?.get(&["me"], &[]).await?;
            let missing = if saved { config.missing_addresses(&name, &me.addresses) } else { vec![] };
            let obsolete = if saved { config.obsolete_addresses(&name, &me) } else { vec![] };
            for a in &missing {
                eprintln!(
                    "the station is also reached by {a}, which profile {name} lacks: verso profile refresh {name}"
                );
            }
            for a in &obsolete {
                eprintln!("the station is no longer reached by {a}: verso profile refresh {name} drops it");
            }
            let who = me
                .device
                .as_ref()
                .map_or("a token from the station's files".into(), |d| format!("device {} {}", d.device_id, d.name));
            let text = format!(
                "{} accepts the token of profile {name}: {who}\npermissions: {}",
                selected.url,
                me.permissions.join(" ")
            );
            let value = json!({ "profile": name, "url": selected.url, "authorized": true, "device": me.device,
                "permissions": me.permissions, "missing_addresses": missing,
                "obsolete_addresses": obsolete });
            return print(json, &value, text);
        }
    };
    print(json, &json!({ "profile": name, "url": selected.url, "authorized": true }), text)
}

/// What a profile has just learned goes to stderr, so that stdout stays the answer alone.
fn tell(learned: &Learned) {
    for address in &learned.added {
        eprintln!("the station is also reached by {address}: added to the profile");
    }
    for address in &learned.forgotten {
        eprintln!("the station is no longer reached by {address}: removed from the profile");
    }
}

/// A role's name when the permissions are exactly its set, the list otherwise; and who added the device, by its name
/// among `known`.
fn device_row(d: &Device, known: &[Device]) -> Vec<String> {
    let grants = Grants::parse(&d.permissions).unwrap_or_default();
    let role = [Role::Client, Role::Admin].into_iter().find(|&r| Grants::role(r) == grants);
    let permissions = match role {
        Some(Role::Admin) => "admin".into(),
        Some(Role::Client) => "client".into(),
        None => d.permissions.join(" "),
    };
    let mut row = vec![
        d.device_id.clone(),
        d.name.clone(),
        format!("last used: {}", d.last_used_at.as_deref().unwrap_or("never")),
        permissions,
    ];
    if let Some(id) = &d.added_by {
        let by = known.iter().find(|k| &k.device_id == id).map_or(id, |k| &k.name);
        row.push(format!("added by: {by}"));
    }
    row
}

/// One device as a line, as `devices list` and the single-device answers show it.
fn device_line(d: &Device) -> String {
    line(device_row(d, &[]))
}

/// One row as one line: `table` for a single row.
fn line(cells: Vec<String>) -> String {
    table(vec![cells]).remove(0)
}

/// Rows as aligned columns: every column as wide as its widest cell, two spaces between cells, no trailing spaces.
fn table(rows: Vec<Vec<String>>) -> Vec<String> {
    let mut widths = vec![];
    for row in &rows {
        for (column, cell) in row.iter().enumerate() {
            widths.resize(row.len().max(column + 1), 0);
            widths[column] = widths[column].max(cell.chars().count());
        }
    }
    rows.iter()
        .map(|row| {
            let mut text = String::new();
            for (column, cell) in row.iter().enumerate() {
                if column > 0 {
                    text.push_str("  ");
                }
                text.push_str(cell);
                text.extend(std::iter::repeat_n(' ', widths[column] - cell.chars().count()));
            }
            text.trim_end().to_owned()
        })
        .collect()
}

/// The port clients use: that of the first HTTPS address.
fn port(https: &verso_api::HttpsAccess) -> u16 {
    https.listen.first().and_then(|a| a.parse::<std::net::SocketAddr>().ok()).map_or(8443, |a| a.port())
}

/// A QR code drawn with half blocks, light on dark, as terminals usually are.
fn qr(text: &str) -> String {
    use qrcode::render::unicode::Dense1x2;
    match qrcode::QrCode::new(text) {
        Ok(code) => code.render::<Dense1x2>().dark_color(Dense1x2::Light).light_color(Dense1x2::Dark).build() + "\n",
        Err(_) => String::new(),
    }
}

/// `tools remove` deletes the settings too, so a person confirms it; without a terminal there is nobody to ask.
async fn confirm_removal(tool_id: &str) -> Result<(), Failure> {
    use std::io::IsTerminal;
    let what = format!(
        "this deletes every installed version of {tool_id} and its settings; finished runs and their files stay"
    );
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        let hide = next(&format!("tools deactivate {tool_id}"));
        return Err(Failure::user(format!("{what}. Repeat with --yes, or only hide the tool: {hide}"))
            .with_code("confirmation_required"));
    }
    eprint!("{what}. Delete? [y/N] ");
    // On a separate thread, so that Ctrl+C keeps working.
    let answer = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map(|_| line)
    });
    match answer.await.map_err(anyhow::Error::from)??.trim().to_lowercase().as_str() {
        "y" | "yes" => Ok(()),
        _ => Err(Failure::error("nothing was deleted").with_code("cancelled")),
    }
}

/// Reading stdin to EOF may wait forever: a terminal never closes it, so `stdin_refusal` refuses it at once.
fn stdin_refusal(what: &str, is_terminal: bool) -> Option<Failure> {
    if !is_terminal {
        return None;
    }
    let message = match what {
        "token" => "expected a token on stdin: pipe it, e.g. `printf %s \"$TOKEN\" | verso auth login --with-token`",
        "question" => {
            "\"-\" reads the question from stdin, which is a terminal: pipe the text in or give it as an argument"
        }
        _ => "\"-\" reads JSON from stdin, which is a terminal: pipe the JSON in or pass a file",
    };
    Some(Failure::usage(message))
}

/// Reading may wait for input indefinitely, so it runs on a separate thread and Ctrl+C keeps working.
async fn read_text(path: PathBuf, what: &'static str) -> Result<String, Failure> {
    let read = move || match path == Path::new("-") {
        true => {
            use std::io::IsTerminal;
            if let Some(e) = stdin_refusal(what, std::io::stdin().is_terminal()) {
                return Err(e);
            }
            std::io::read_to_string(std::io::stdin()).map_err(Failure::from)
        }
        false => {
            std::fs::read_to_string(&path).map_err(|e| Failure::usage(format!("cannot read {}: {e}", path.display())))
        }
    };
    tokio::task::spawn_blocking(read).await.map_err(anyhow::Error::from)?
}

async fn read_input(path: Option<PathBuf>) -> Result<Value, Failure> {
    let Some(path) = path else { return Ok(json!({})) };
    let text = read_text(path, "input").await?;
    serde_json::from_str(&text).map_err(|e| Failure::usage(format!("--input is not valid JSON: {e}")))
}

/// The fields of `--input`, none of them given as a file too.
async fn read_fields(path: Option<PathBuf>, files: &[(String, PathBuf)]) -> Result<Value, Failure> {
    let input = read_input(path).await?;
    let fields = input.as_object().ok_or_else(|| Failure::usage("--input must contain a JSON object"))?;
    match files.iter().find(|(field, _)| fields.contains_key(field)) {
        Some((field, _)) => Err(Failure::usage(format!("field is set twice: {field}"))),
        None => Ok(input),
    }
}

/// Upload the files (or reuse the ones this key sent) and create a run or a batch item.
async fn send_task<T: DeserializeOwned>(
    client: impl FnOnce() -> Result<Client, Failure>,
    path: &[&str],
    task: TaskArgs,
    allow_engine_switch: bool,
) -> Result<T, Failure> {
    let input = read_fields(task.input, &task.files).await?;
    let client = client()?;
    if !task.files.is_empty() {
        // Before the files are sent: a wrong field would otherwise show only after a long upload.
        let (namespace, name) = split_tool(&task.tool_id)?;
        let tool: Tool = client.get(&["tools", namespace, name], &[]).await?;
        check_fields(&task.tool_id, &tool.input_schema, object(&input), &task.files)?;
    }
    let body = |sent| CreateRun { tool_id: task.tool_id.clone(), input: with_files(&input, sent), allow_engine_switch };
    send_files(&client, path, task.files, task.idempotency_key, body).await
}

/// A file as the value of its field; the second one of the same field makes it a list.
fn put_file(input: &mut serde_json::Map<String, Value>, field: String, upload_id: String) {
    let file = json!({ "upload_id": upload_id });
    match input.get_mut(&field) {
        Some(Value::Array(files)) => files.push(file),
        Some(first) => *first = json!([first.take(), file]),
        None => drop(input.insert(field, file)),
    }
}

/// `input`, whose fields were checked, with the files sent for its other fields.
fn with_files(input: &Value, sent: Vec<(String, String)>) -> Value {
    let mut fields = object(input).clone();
    sent.into_iter().for_each(|(field, upload_id)| put_file(&mut fields, field, upload_id));
    Value::Object(fields)
}

fn object(input: &Value) -> &serde_json::Map<String, Value> {
    input.as_object().expect("an object, as its fields were checked")
}

/// Send the files and create what `body` makes of them: the name each was given under and its upload ID.
async fn send_files<T: DeserializeOwned, B: serde::Serialize>(
    client: &Client,
    path: &[&str],
    files: Vec<(String, PathBuf)>,
    idempotency_key: Option<String>,
    body: impl Fn(Vec<(String, String)>) -> B,
) -> Result<T, Failure> {
    let given = idempotency_key.is_some();
    let key = idempotency_key.unwrap_or_else(new_key);
    let request = uploads::Request { client, target: path.join("/"), key: &key };
    let create = async |files| {
        let (sent, reused) = request.send(files).await?;
        Ok::<_, Failure>((client.create(path, &body(sent), &key).await, reused))
    };
    let created = match create(files.clone()).await? {
        // The server forgot the files sent the first time: send them again.
        (Err(f), true) if f.code.as_deref() == Some("upload_not_found") => {
            request.forget();
            create(files).await?.0
        }
        (result, _) => result,
    };
    created.map_err(|f| retry_hint(f, &key, given))
}

/// After a lost connection the outcome is unknown: the same key finds it out without a duplicate.
fn retry_hint(mut f: Failure, key: &str, given: bool) -> Failure {
    if f.uncertain || f.exit == 5 {
        f.message += &match given {
            true => "\nrepeat the same command to learn the outcome: the key prevents a duplicate".into(),
            false => format!(
                "\nrepeat the same command with --idempotency-key {key} to learn the outcome without a duplicate"
            ),
        };
    }
    f
}

fn new_key() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl Page {
    fn query(self) -> Vec<(&'static str, String)> {
        let mut query = vec![("limit", self.limit.to_string())];
        query.extend(self.cursor.map(|c| ("cursor", c)));
        query
    }
}

impl Window {
    /// The window after the parameters of `--limit` and `--cursor`, each end left out when it was not given.
    fn query(self, mut query: Vec<(&'static str, String)>) -> Vec<(&'static str, String)> {
        query.extend(self.since.map(|since| ("since", since)));
        query.extend(self.until.map(|until| ("until", until)));
        query
    }

    /// A window that can hold nothing is refused before the request goes out, as the server refuses it too.
    fn check(&self) -> Result<(), Failure> {
        let (Some(since), Some(until)) = (&self.since, &self.until) else { return Ok(()) };
        match (rfc3339(since), rfc3339(until)) {
            (Some(from), Some(to)) if from >= to => {
                Err(Failure::usage("--since must be earlier than --until").with_code("invalid_input"))
            }
            _ => Ok(()),
        }
    }
}

async fn batches(client: Client, command: BatchesCommand, json: bool) -> Result<(), Failure> {
    match command {
        BatchesCommand::Create { name, idempotency_key } => {
            let key = idempotency_key.unwrap_or_else(new_key);
            let batch: Batch = client.create(&["batches"], &CreateBatch { name }, &key).await?;
            print(json, &batch, batch.batch_id.clone())
        }
        BatchesCommand::Add { batch_id, task } => {
            let item: BatchItem = send_task(|| Ok(client), &["batches", &batch_id, "items"], task, false).await?;
            print(json, &item, item.item_id.clone())
        }
        BatchesCommand::Start { batch_id, allow_engine_switch } => {
            let body = StartBatch { allow_engine_switch };
            let batch: Batch = client.post(&["batches", &batch_id, "start"], &body).await?;
            print(json, &batch, batch_text(&batch))
        }
        BatchesCommand::AllowEngineSwitch { batch_id } => {
            let batch: Batch = client.act(&["batches", &batch_id, "allow-engine-switch"]).await?;
            print(json, &batch, batch_text(&batch))
        }
        BatchesCommand::Cancel { batch_id } => {
            let batch: Batch = client.act(&["batches", &batch_id, "cancel"]).await?;
            print(json, &batch, batch_text(&batch))
        }
        BatchesCommand::View { batch_id } => {
            let batch: Batch = client.get(&["batches", &batch_id], &[]).await?;
            print(json, &batch, batch_text(&batch))
        }
        BatchesCommand::List { page } => {
            let list: BatchList = client.get(&["batches"], &page.query()).await?;
            let text = page_text(list.batches.iter().map(batch_row).collect(), &list.next_cursor);
            print(json, &list, text)
        }
        BatchesCommand::Wait { batch_id, timeout } => {
            let path = ["batches", batch_id.as_str()];
            // Counts are enough while something runs; the runs' wait reasons only matter when nothing does.
            let fetch = async || {
                let batch: Batch = client.get(&path, &[("items", "false".into())]).await?;
                match batch.progress.running == 0 && batch.progress.queued > 0 {
                    true => client.get(&path, &[]).await,
                    false => Ok(batch),
                }
            };
            let (batch, blocked) = wait(&batch_id, timeout, fetch, batch_pending).await?;
            if batch.status == BatchStatus::Draft {
                return Err(Failure::usage(format!(
                    "the batch has not been started: {batch_id}; start it with {}",
                    next(&format!("batches start {batch_id}"))
                )));
            }
            let batch: Batch = if batch.items.is_some() { batch } else { client.get(&path, &[]).await? };
            print(json, &batch, batch_text(&batch))?;
            if blocked {
                let allow = next(&format!("batches allow-engine-switch {batch_id}"));
                return Err(needs_consent(&format!("batch {batch_id}"), &allow));
            }
            if batch.status == BatchStatus::Finished && batch.progress.succeeded == batch.progress.total {
                return Ok(());
            }
            Err(Failure::error(format!("not every run succeeded: {}", batch_progress(&batch)))
                .with_code("batch_unfinished"))
        }
    }
}

/// The step of a definition, also one inside of a `foreach`.
fn find_step<'a>(steps: &'a mut [verso_api::PipelineStep], id: &str) -> Option<&'a mut verso_api::PipelineStep> {
    steps.iter_mut().find_map(|s| {
        if s.id.as_deref().or(s.like.as_deref()) == Some(id) { Some(s) } else { find_step(&mut s.steps, id) }
    })
}

/// `connect(true)` gives the administrator token: switching engines is station control, as for `verso station`.
async fn pipelines(
    connect: impl Fn(bool) -> Result<Client, Failure>,
    command: PipelinesCommand,
    json: bool,
) -> Result<(), Failure> {
    let client = || connect(false);
    match command {
        PipelinesCommand::Templates { template_id: None } => {
            let list: PipelineTemplateList = client()?.get(&["pipeline-templates"], &[]).await?;
            let lines: Vec<_> = list.templates.iter().map(template_line).collect();
            if lines.is_empty() && !json {
                eprintln!("this station has no ready pipelines");
            }
            print(json, &list, lines.join("\n"))
        }
        PipelinesCommand::Templates { template_id: Some(id) } => {
            let template = template(&client()?, &id).await?;
            print(json, &template, template_text(&template))
        }
        PipelinesCommand::Run(args) => run::pipeline(connect, *args, json).await,
        PipelinesCommand::Download { pipeline_id, output } => {
            run::pipeline_download(client()?, &pipeline_id, output, json).await
        }
        PipelinesCommand::Start { template_id, input, files, allow_engine_switch, idempotency_key } => {
            let input = read_fields(input, &files).await?;
            let client = connect(allow_engine_switch)?;
            // Before the files are sent: a wrong field would otherwise show only after a long upload.
            let found = template(&client, &template_id).await?;
            check_fields(&template_id, &found.input_schema, object(&input), &files)?;
            let body = |sent| json!({ "template_id": template_id, "input": with_files(&input, sent), "allow_engine_switch": allow_engine_switch });
            let pipeline: Pipeline = send_files(&client, &["pipelines"], files, idempotency_key, body).await?;
            print(json, &pipeline, pipeline.pipeline_id.clone())
        }
        PipelinesCommand::Create { definition, files, allow_engine_switch, idempotency_key } => {
            let text = read_text(definition, "input").await?;
            let mut body: CreatePipeline = serde_json::from_str(&text)
                .map_err(|e| Failure::usage(format!("the pipeline definition is not valid: {e}")))?;
            body.allow_engine_switch |= allow_engine_switch;
            for (target, _) in &files {
                let (step, _) = target
                    .split_once('.')
                    .ok_or_else(|| Failure::usage(format!("--file needs STEP.FIELD=PATH: {target}")))?;
                if find_step(&mut body.steps, step).is_none() {
                    return Err(Failure::usage(format!("--file: no step {step}")));
                }
            }
            let client = connect(body.allow_engine_switch)?;
            let filled = |sent: Vec<(String, String)>| {
                let mut body = body.clone();
                for (target, upload_id) in sent {
                    let (step, field) = target.split_once('.').expect("checked above");
                    let step = find_step(&mut body.steps, step).expect("checked");
                    put_file(&mut step.input, field.into(), upload_id);
                }
                body
            };
            let pipeline: Pipeline = send_files(&client, &["pipelines"], files, idempotency_key, filled).await?;
            print(json, &pipeline, pipeline.pipeline_id.clone())
        }
        PipelinesCommand::List { page, full } => {
            let list: PipelineList = client()?.get(&["pipelines"], &page.query()).await?;
            let text = page_text(list.pipelines.iter().map(pipeline_row).collect(), &list.next_cursor);
            let value = serde_json::to_value(&list).map_err(anyhow::Error::from)?;
            print(json, &lean(value, full, "pipelines", &["definition"]), text)
        }
        PipelinesCommand::View { pipeline_id } => {
            let pipeline: Pipeline = client()?.get(&["pipelines", &pipeline_id], &[]).await?;
            print(json, &pipeline, pipeline_text(&pipeline))
        }
        PipelinesCommand::Wait { pipeline_id, timeout } => {
            let client = client()?;
            let fetch = async || client.get::<Pipeline>(&["pipelines", &pipeline_id], &[]).await;
            let (pipeline, blocked) = wait(&pipeline_id, timeout, fetch, pipeline_pending).await?;
            print(json, &pipeline, pipeline_text(&pipeline))?;
            if blocked {
                let allow = next(&format!("pipelines allow-engine-switch {pipeline_id}"));
                return Err(needs_consent(&format!("pipeline {pipeline_id}"), &allow));
            }
            match pipeline.status {
                PipelineStatus::Succeeded => Ok(()),
                _ => Err(pipeline_failure(&pipeline)),
            }
        }
        PipelinesCommand::AllowEngineSwitch { pipeline_id } => {
            let pipeline: Pipeline = connect(true)?.act(&["pipelines", &pipeline_id, "allow-engine-switch"]).await?;
            print(json, &pipeline, pipeline_text(&pipeline))
        }
        PipelinesCommand::Resume { pipeline_id, allow_engine_switch } => {
            let path = ["pipelines", &pipeline_id, "resume"];
            let pipeline: Pipeline =
                connect(allow_engine_switch)?.post(&path, &ResumePipeline { allow_engine_switch }).await?;
            print(json, &pipeline, pipeline_text(&pipeline))
        }
        PipelinesCommand::Cancel { pipeline_id } => {
            let pipeline: Pipeline = client()?.act(&["pipelines", &pipeline_id, "cancel"]).await?;
            print(json, &pipeline, pipeline_text(&pipeline))
        }
    }
}

async fn template(client: &Client, id: &str) -> Result<PipelineTemplate, Failure> {
    let list: PipelineTemplateList = client.get(&["pipeline-templates"], &[]).await?;
    list.templates
        .into_iter()
        .find(|t| t.template_id == id)
        .ok_or_else(|| Failure::usage(format!("no ready pipeline {id}, see verso pipelines templates")))
}

fn template_line(t: &PipelineTemplate) -> String {
    let state = t.unavailable_reason.as_ref().map(|r| format!("  [unavailable: {r}]")).unwrap_or_default();
    format!("{}  {}{state}", t.template_id, t.summary)
}

fn template_text(t: &PipelineTemplate) -> String {
    let mut lines = vec![template_line(t), format!("tools: {}", t.tools.join(", "))];
    if !t.engines.is_empty() {
        lines.push(format!(
            "engines: {} (a step may wait for consent to stop other work: --allow-engine-switch)",
            t.engines.join(", ")
        ));
    }
    let (fields, start) = form_text(&t.input_schema, &format!("verso pipelines run {}", t.template_id));
    lines.extend(fields);
    lines.extend(start);
    lines.join("\n")
}

fn pipeline_row(p: &Pipeline) -> Vec<String> {
    vec![p.pipeline_id.clone(), p.status.as_str().into(), p.created_at.clone(), p.name.clone()]
}

fn pipeline_line(p: &Pipeline) -> String {
    line(pipeline_row(p))
}

/// How many steps finished, and the step running or waiting now.
fn pipeline_progress(p: &Pipeline) -> String {
    let nodes = p.nodes.as_deref().unwrap_or_default();
    let done = nodes.iter().filter(|n| n.run.as_ref().is_none_or(|r| r.status.is_final())).count();
    let current = nodes.iter().rev().find_map(|n| Some((n, n.run.as_ref().filter(|r| !r.status.is_final())?)));
    let what = current.map(|(n, run)| {
        let wait = run.wait_reason.as_deref().map(|w| format!(" ({w})")).unwrap_or_default();
        format!(": {} {}{wait}", node_name(n), run.status.as_str())
    });
    format!("{done}/{} steps finished{}", nodes.len(), what.unwrap_or_default())
}

fn node_name(n: &PipelineNode) -> String {
    if n.branch.is_empty() { n.step_id.clone() } else { format!("{}/{}", n.branch, n.step_id) }
}

fn pipeline_text(p: &Pipeline) -> String {
    let mut lines = vec![pipeline_line(p)];
    lines.extend(estimate_line(&p.estimate));
    // Both columns are as wide as their widest value, as `table` does, so a long tool id stays clear of the run id.
    let nodes: Vec<&PipelineNode> = p.nodes.iter().flatten().collect();
    let name_width = nodes.iter().copied().map(node_name).map(|n| n.chars().count()).max().unwrap_or(0);
    let tool_width = nodes.iter().map(|n| n.tool_id.chars().count()).max().unwrap_or(0);
    let pad = |text: &str, width: usize| format!("{text}{}", " ".repeat(width.saturating_sub(text.chars().count())));
    for node in nodes {
        let state = match &node.run {
            Some(run) => {
                let wait = run.wait_reason.as_deref().map(|w| format!("  waiting: {w}")).unwrap_or_default();
                let error = run.error.as_ref().map(|e| format!("  error: {}", e.message)).unwrap_or_default();
                let files: Vec<_> = run.artifacts.iter().map(|a| format!("{} {}", a.artifact_id, a.name)).collect();
                let files = if files.is_empty() { String::new() } else { format!("  files: {}", files.join(", ")) };
                format!("{}  {}{wait}{error}{files}", run.run_id, run.status.as_str())
            }
            None => "not started".into(),
        };
        lines.push(format!("{}  {}  {state}", pad(&node_name(node), name_width), pad(&node.tool_id, tool_width)));
        lines.extend(node.error.iter().map(|e| format!("  error: {e}")));
    }
    lines.join("\n")
}

/// The wait reason of a run that starts only when someone agrees to stop other work on the station.
const NEEDS_CONSENT: &str = "engine_switch_needed";
/// How long work must stay blocked on consent before `wait` gives up: another run that has consent may be about to
/// start the engine for it. VERSO_CONSENT_SETTLE_MS changes it (the end-to-end checks wait less).
fn consent_settle() -> Duration {
    let ms = std::env::var("VERSO_CONSENT_SETTLE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(5000);
    Duration::from_millis(ms)
}
/// How long `wait` keeps asking a server that does not answer.
const LOST_LIMIT: Duration = Duration::from_secs(60);
/// The first state is fetched even with --timeout 0; this long it may take at most when a timeout is given.
const FIRST_ANSWER: Duration = Duration::from_secs(10);

/// How long a line that carries only a new percent waits before it is shown while a run is waited for.
const PROGRESS_EVERY: Duration = Duration::from_secs(30);

/// Unfinished work as `wait` sees it.
#[derive(Default)]
struct Pending {
    /// A line for stderr, shown when it changes: the state and the reason it waits, without the percent.
    text: String,
    /// The percent on its own, empty when there is none: it changes often, so it is shown rarely.
    progress: String,
    /// When it is expected to end: it moves with every poll, so it only joins a line shown for another reason.
    estimate: String,
    /// Nothing runs, and some run waits for consent to stop other work on the station.
    blocked: bool,
}

/// Poll with `fetch` while `pending` describes unfinished work. Returns the last state and whether the work is
/// blocked on consent. The first state is always fetched, so `--timeout 0` checks once.
async fn wait<T>(
    id: &str,
    timeout: Option<Duration>,
    fetch: impl AsyncFn() -> Result<T, Failure>,
    pending: impl Fn(&T) -> Option<Pending>,
) -> Result<(T, bool), Failure> {
    let start = tokio::time::Instant::now();
    let deadline = timeout.map(|t| start + t);
    // A server that takes the connection and never answers would hold the wait for the client's idle limit, so the
    // first fetch has a limit of its own.
    let first_deadline = timeout.map(|t| start + t.max(FIRST_ANSWER));
    let timed_out =
        || Failure::new(124, format!("timed out, the work continues on the station: {id}")).with_code("timeout");
    // Whether the server answered at all, and the failure of its last request: a wait that never heard an answer
    // ends with that failure and not with 124, which would say the work goes on there.
    let (mut answered, mut last_lost) = (false, None);
    let (mut delay, mut shown, mut progress) = (Duration::from_millis(100), String::new(), String::new());
    let (mut blocked_since, mut lost_since) = (None, None);
    let mut shown_at: Option<std::time::Instant> = None;
    let mut first = true;
    loop {
        let until = if first { first_deadline } else { deadline };
        let fetched = match until {
            Some(d) => tokio::time::timeout_at(d, fetch())
                .await
                .unwrap_or_else(|_| Err(if answered { timed_out() } else { no_answer(id, last_lost.as_ref()) })),
            None => fetch().await,
        };
        first = false;
        match fetched {
            Ok(value) => {
                answered = true;
                if lost_since.take().is_some() {
                    eprintln!("the station answers again");
                }
                let Some(state) = pending(&value) else { return Ok((value, false)) };
                // Only the percent moves between two polls of a running run: a line for every change would cost
                // the agent far more than it tells it.
                let changed = state.text != shown
                    || (!state.progress.is_empty()
                        && state.progress != progress
                        && shown_at.is_some_and(|at| at.elapsed() >= PROGRESS_EVERY));
                if changed {
                    eprintln!("{}{}{}", state.text, state.progress, state.estimate);
                    shown = state.text;
                    progress = state.progress;
                    shown_at = Some(std::time::Instant::now());
                }
                match state.blocked {
                    true if blocked_since.get_or_insert_with(std::time::Instant::now).elapsed() >= consent_settle() => {
                        return Ok((value, true));
                    }
                    true => {}
                    false => blocked_since = None,
                }
            }
            // A server that restarts or a network that drops for a moment does not end the wait.
            Err(f) if f.exit == 5 => {
                let since = *lost_since.get_or_insert_with(|| {
                    eprintln!("{}; asking again", f.message);
                    std::time::Instant::now()
                });
                if since.elapsed() >= LOST_LIMIT {
                    return Err(f);
                }
                // Kept for the deadline below: a wait with no answer at all ends with this failure.
                last_lost = Some(f);
            }
            Err(f) => return Err(f),
        }
        let pause = match deadline {
            Some(d) if d <= tokio::time::Instant::now() => {
                return Err(if answered { timed_out() } else { no_answer(id, last_lost.as_ref()) });
            }
            Some(d) => delay.min(d - tokio::time::Instant::now()),
            None => delay,
        };
        tokio::time::sleep(pause).await;
        delay = (delay * 2).min(Duration::from_secs(2));
    }
}

/// `wait` reached its deadline without a single answer from the server: the work may never have started, so this is
/// no 124. The failure of its last request says why, with exit 5, the outcome unknown; without one, nothing is said.
fn no_answer(id: &str, last: Option<&Failure>) -> Failure {
    match last {
        Some(f) => Failure::unreachable(format!("{}; no answer within the timeout", f.message)),
        None => Failure::unreachable(format!("the station did not answer within the timeout: {id}")),
    }
}

/// `wait` stopped because only the user can move the work on.
fn needs_consent(what: &str, allow: &str) -> Failure {
    Failure::user(format!(
        "{what} waits for your consent ({NEEDS_CONSENT}): its tool needs an engine that is not running, and starting it \
         would stop other work on the station. To allow it: {allow}. Left as is, it stays queued and starts once the \
         station is free. An agent asks its user first"
    ))
    .with_code(NEEDS_CONSENT)
}

/// About how long, for a person: 40s, 5m or 1h20m.
fn about(seconds: i64) -> String {
    let minutes = (seconds + 30) / 60;
    match (seconds, minutes) {
        (..60, _) => format!("{}s", seconds.max(1)),
        (_, ..60) => format!("{minutes}m"),
        _ => format!("{}h{:02}m", minutes / 60, minutes % 60),
    }
}

/// The estimate of unfinished work in a few words.
fn estimate_text(e: &Estimate, now: jiff::Timestamp) -> String {
    let until = |t: &Option<String>| Some(t.as_deref().and_then(rfc3339)?.as_second() - now.as_second());
    let mut parts = vec![];
    parts.extend(
        until(&e.starts_at).map(|s| if s < 1 { "starts now".into() } else { format!("starts in {}", about(s)) }),
    );
    match (until(&e.finishes_at), e.seconds) {
        (Some(s), _) if s < 1 => parts.push("takes longer than usual".into()),
        (Some(s), _) => parts.push(format!("ends in {}", about(s))),
        (None, Some(s)) => parts.push(format!("takes {}", about(s as i64))),
        _ => {}
    }
    let least = if e.at_least { ", at the earliest" } else { "" };
    format!("{}{least}", parts.join(", "))
}

/// The same after the state of the work.
fn expected(estimate: &Option<Estimate>) -> String {
    let text = estimate.as_ref().map(|e| estimate_text(e, jiff::Timestamp::now())).filter(|t| !t.is_empty());
    text.map(|t| format!("; {t}")).unwrap_or_default()
}

fn estimate_line(estimate: &Option<Estimate>) -> Option<String> {
    Some(format!("estimate: {}", expected(estimate).strip_prefix("; ")?))
}

fn run_pending(r: &Run) -> Option<Pending> {
    if r.status.is_final() {
        return None;
    }
    let done = r.progress.as_ref().map(|p| format!(" {:.0}%", p.value * 100.0)).unwrap_or_default();
    let why = r.wait_reason.as_deref().map(|w| format!(" ({w})")).unwrap_or_default();
    let blocked = r.wait_reason.as_deref() == Some(NEEDS_CONSENT);
    Some(Pending {
        text: format!("{}{why}", r.status.as_str()),
        progress: done,
        estimate: expected(&r.estimate),
        blocked,
    })
}

/// Waiting runs block the work when nothing else runs and one of them needs consent.
fn blocked<'a>(runs: impl Iterator<Item = &'a Run> + Clone) -> bool {
    let active = |r: &&Run| matches!(r.status, RunStatus::Running | RunStatus::Cancelling);
    !runs.clone().any(|r| active(&r)) && runs.into_iter().any(|r| r.wait_reason.as_deref() == Some(NEEDS_CONSENT))
}

fn batch_pending(b: &Batch) -> Option<Pending> {
    if b.status.is_settled() {
        return None;
    }
    let runs = b.items.iter().flatten().filter_map(|i| i.run.as_ref());
    let mut reasons: Vec<_> = runs.clone().filter_map(|r| r.wait_reason.as_deref()).collect();
    reasons.sort_unstable();
    reasons.dedup();
    let why = if reasons.is_empty() { String::new() } else { format!(" ({})", reasons.join(", ")) };
    // The counts change only when a run finishes, so they stay in the text.
    let blocked = b.progress.running == 0 && blocked(runs);
    Some(Pending {
        text: format!("{}{why}", batch_progress(b)),
        estimate: expected(&b.estimate),
        blocked,
        ..Default::default()
    })
}

fn pipeline_failure(p: &Pipeline) -> Failure {
    let status = p.status.as_str();
    Failure::error(format!("the pipeline {status}")).with_code(format!("pipeline_{status}"))
}

fn pipeline_pending(p: &Pipeline) -> Option<Pending> {
    if p.status != PipelineStatus::Running {
        return None;
    }
    let runs = p.nodes.iter().flatten().filter_map(|n| n.run.as_ref());
    let estimate = expected(&p.estimate);
    Some(Pending { text: pipeline_progress(p), estimate, blocked: blocked(runs), ..Default::default() })
}

/// The JSON of a list without the heavy fields of every item; `--full` prints the server's objects unchanged.
fn lean(value: Value, full: bool, list: &str, keys: &[&str]) -> Value {
    if full {
        return value;
    }
    let mut value = value;
    if let Some(items) = value.get_mut(list).and_then(Value::as_array_mut) {
        for item in items {
            if let Some(map) = item.as_object_mut() {
                for key in keys {
                    map.remove(*key);
                }
            }
        }
    }
    value
}

/// `Content-Range: bytes 500-999/1000` of a 206 answer: the first byte of the range and the whole length.
fn content_range(header: &str) -> Option<(u64, u64)> {
    let (_, rest) = header.split_once("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, _) = range.split_once('-')?;
    Some((start.parse().ok()?, total.parse().ok()?))
}

/// Whether the answer continues a download at `size`: a 206 whose Content-Range starts there.
fn continued(response: &reqwest::Response, size: u64) -> bool {
    response.status() == reqwest::StatusCode::PARTIAL_CONTENT
        && response
            .headers()
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            .and_then(content_range)
            .is_some_and(|(start, _)| start == size)
}

/// How many resumptions in a row without a new byte end a download.
const RESUMES: usize = 5;
/// How long the resumptions of one download may take without a new byte before it is given up on.
const RESUME_TIME: Duration = Duration::from_secs(60);
/// How long to wait before asking again after a request failed with an unknown outcome.
const RESUME_PAUSE: Duration = Duration::from_secs(1);

/// What the user sees when a download is given up on: the bytes written are of no use.
fn broke_off(size: u64) -> Failure {
    Failure::unreachable(format!("the download broke off after {size} bytes"))
}

/// The artifact's name without directories; the server cleans names, this only guards the client's disk.
fn own_name(a: &Artifact) -> PathBuf {
    Path::new(&a.name).file_name().map(PathBuf::from).unwrap_or_else(|| a.artifact_id.clone().into())
}

/// Whether the file is already there as a regular file of exactly `size` bytes, so a repeat may keep it.
fn already_there(path: &Path, size: u64) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size)
}

/// Whether `--output` names a directory: one that is there, or a path that ends with a separator, which asks for one
/// even when it is not there yet.
fn wants_directory(output: &Path) -> bool {
    let text = output.to_string_lossy();
    output.is_dir() || text.ends_with('/') || text.ends_with(std::path::MAIN_SEPARATOR)
}

/// Make the directory of `--output` or the one its file goes in, and say of it when that cannot be done.
fn create_directory(dir: &Path) -> Result<(), Failure> {
    std::fs::create_dir_all(dir).map_err(|e| Failure::usage(format!("cannot create {}: {e}", dir.display())))
}

async fn to_stdout(client: &Client, artifact_id: &str) -> Result<(), Failure> {
    let mut body = client.content(artifact_id).await?.bytes_stream();
    let mut stdout = std::io::stdout().lock();
    while let Some(chunk) = body.next().await {
        stdout.write_all(&chunk?)?;
    }
    stdout.flush()?;
    Ok(())
}

/// The file appears under its final name only when complete.
async fn download(
    client: &Client,
    artifact_id: &str,
    output: &Path,
    force: bool,
    known: Option<u64>,
) -> Result<u64, Failure> {
    let exists = || Failure::usage(format!("{} already exists, use --force to replace it", output.display()));
    if !force && output.symlink_metadata().is_ok() {
        return Err(exists());
    }
    let dir = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(".verso-");
    // The usual permissions of a new file (respecting umask), not the 0600 of a temporary one.
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let mut file =
        builder.tempfile_in(dir).map_err(|e| Failure::error(format!("cannot write to {}: {e}", dir.display())))?;
    // A chunk error breaks the connection, not the file: ask again from the bytes written and append.
    let mut size = 0u64;
    let mut expected = None;
    let mut resumes = 0;
    let mut since = std::time::Instant::now();
    // Whether an answer was ever received. With none at all the failure of the request stands, so "server
    // unreachable" keeps its own message instead of "the download broke off after 0 bytes".
    let mut replied = false;
    // The length of a whole answer: its Content-Length when it has one, else the size the caller already knows.
    let length_of = |response: &reqwest::Response| response.content_length().or(known);
    loop {
        let before = size;
        let response = match client.content_from(artifact_id, size).await {
            Ok(response) => {
                replied = true;
                response
            }
            // A download is an idempotent GET: a request with an unknown outcome is asked again from the bytes
            // written, also when it is the very first one. A failure the server answered (4xx, auth) comes through.
            Err(f) if f.exit == 5 => {
                resumes += 1;
                if resumes >= RESUMES || since.elapsed() >= RESUME_TIME {
                    return Err(match replied {
                        true => broke_off(size),
                        false => f,
                    });
                }
                tokio::time::sleep(RESUME_PAUSE).await;
                continue;
            }
            Err(f) => return Err(f),
        };
        if size == 0 {
            expected = length_of(&response);
        } else if !continued(&response, size) {
            // The server ignored the range: start over with this whole answer, whose length is the one to expect.
            file.as_file().set_len(0)?;
            file.as_file_mut().seek(SeekFrom::Start(0))?;
            expected = length_of(&response);
            size = 0;
        }
        let mut body = response.bytes_stream();
        let mut broken = false;
        while let Some(chunk) = body.next().await {
            match chunk {
                Ok(chunk) => {
                    size += chunk.len() as u64;
                    file.write_all(&chunk)?;
                }
                Err(_) => {
                    broken = true;
                    break;
                }
            }
        }
        if !broken {
            break;
        }
        if size > before {
            resumes = 0;
            since = std::time::Instant::now();
        } else {
            resumes += 1;
        }
        if resumes >= RESUMES || since.elapsed() >= RESUME_TIME {
            return Err(broke_off(size));
        }
    }
    // The whole file arrived, but not as long as it should be: the stream ended short.
    if expected.is_some_and(|n| n != size) {
        return Err(broke_off(size));
    }
    // A failure to write names the file that was asked for, not the temporary one it came from.
    let named = |e: tempfile::PersistError| Failure::error(format!("cannot write {}: {}", output.display(), e.error));
    if force {
        file.persist(output).map_err(named)?;
    } else {
        file.persist_noclobber(output).map_err(|e| match e.error.kind() {
            std::io::ErrorKind::AlreadyExists => exists(),
            _ => named(e),
        })?;
    }
    Ok(size)
}

fn split_tool(tool_id: &str) -> Result<(&str, &str), Failure> {
    tool_id.split_once('/').ok_or_else(|| Failure::usage("TOOL_ID looks like namespace/name"))
}

fn installed_text(list: &InstalledToolList) -> String {
    let version = |t: &InstalledTool, v: &String| match t.active_version.as_ref() == Some(v) {
        true => format!("{v} (active)"),
        false => v.clone(),
    };
    let line = |t: &InstalledTool| {
        let versions: Vec<_> = t.versions.iter().map(|v| version(t, v)).collect();
        format!("{}  {}", t.tool_id, versions.join(", "))
    };
    list.tools.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn settings_text(settings: &ToolSettings) -> String {
    let order = settings.schema["x-verso-order"].as_array().cloned().unwrap_or_default();
    let mut lines: Vec<_> = order
        .iter()
        .filter_map(Value::as_str)
        .map(|name| {
            let field = &settings.schema["properties"][name];
            match (settings.values.get(name), &field["default"]) {
                (Some(value), _) => format!("{name} = {value}"),
                (None, Value::Null) => format!("{name}: not set"),
                (None, default) => format!("{name} = {default} (default)"),
            }
        })
        .collect();
    if lines.is_empty() {
        lines.push(format!("{} has no settings", settings.tool_id));
    }
    lines.extend(settings.error.iter().map(|e| format!("error: {e}")));
    lines.join("\n")
}

/// One line: whether models see the tool now, and whether that is what the manifest asks for.
fn llm_text(llm: &ToolLlm) -> String {
    let state = match llm.visible {
        true => "visible",
        false => "hidden",
    };
    let default = match (llm.visible, llm.default) {
        (visible, default) if visible == default => ", the default",
        (true, _) => ", the default is hidden",
        (false, _) => ", the default is visible",
    };
    format!("{} (group {}): {state}{default}", llm.name, llm.group)
}

fn is_file(field: &Value) -> bool {
    field["format"] == "verso-upload" || is_file_list(field)
}

/// A field for several files: `--file` with its name is repeated.
fn is_file_list(field: &Value) -> bool {
    field["items"]["format"] == "verso-upload"
}

/// The tool's fields in their order.
fn fields(schema: &Value) -> Vec<(&str, &Value)> {
    let names: Vec<&str> = match schema["x-verso-order"].as_array() {
        Some(names) => names.iter().filter_map(Value::as_str).collect(),
        None => schema["properties"].as_object().map(|p| p.keys().map(String::as_str).collect()).unwrap_or_default(),
    };
    names.into_iter().map(|n| (n, &schema["properties"][n])).collect()
}

/// `--file` names file fields and `--input` names the others; the rest the server checks.
fn check_fields(
    id: &str,
    schema: &Value,
    input: &serde_json::Map<String, Value>,
    files: &[(String, PathBuf)],
) -> Result<(), Failure> {
    let fields = fields(schema);
    let names = |file: bool| {
        let list: Vec<_> = fields.iter().filter(|(_, f)| is_file(f) == file).map(|(n, _)| *n).collect();
        if list.is_empty() { "none".into() } else { list.join(", ") }
    };
    for (at, (name, _)) in files.iter().enumerate() {
        match fields.iter().find(|(n, _)| n == name) {
            None => {
                let text = format!("--file {name}: {} has no such field; its file fields: {}", id, names(true));
                return Err(Failure::usage(text).with_code("invalid_input"));
            }
            Some((_, field)) if !is_file(field) => {
                let text = format!("--file {name}: this field is not a file, put it in --input");
                return Err(Failure::usage(text).with_code("invalid_input"));
            }
            Some((_, field)) if !is_file_list(field) && files[..at].iter().any(|(n, _)| n == name) => {
                return Err(Failure::usage(format!("field takes one file: {name}")).with_code("invalid_input"));
            }
            Some(_) => {}
        }
    }
    if let Some(name) = input.keys().find(|k| !fields.iter().any(|(n, _)| n == k)) {
        let text = format!("--input: {} has no field {name}; its fields: {}", id, names(false));
        return Err(Failure::usage(text).with_code("invalid_input"));
    }
    Ok(())
}

/// A bound of an integer field as an integer: the manifest keeps bounds as numbers, so 1 arrives as 1.0.
fn bound(field: &Value, key: &str) -> Option<Value> {
    let value = field.get(key)?;
    match (field["type"].as_str(), value.as_f64()) {
        (Some("integer"), Some(n)) if n.fract() == 0.0 && n.abs() < 1e15 => Some(json!(n as i64)),
        _ => Some(value.clone()),
    }
}

/// A value to show in an example command.
fn example(field: &Value) -> Value {
    if let Some(value) = field.get("default").or(field["enum"].get(0)) {
        return value.clone();
    }
    match field["type"].as_str() {
        Some("integer" | "number") => bound(field, "minimum").unwrap_or(json!(1)),
        Some("boolean") => json!(true),
        _ => json!("TEXT"),
    }
}

/// The fields of a schema, one line each, and a command that fills in the required ones.
fn form_text(schema: &Value, command: &str) -> (Vec<String>, Vec<String>) {
    let required = |name: &str| schema["required"].as_array().is_some_and(|r| r.iter().any(|v| v == name));
    let fields = fields(schema);
    let mut lines = vec![];
    lines.push(if fields.is_empty() { "fields: none".into() } else { "fields:".into() });
    let mut command = command.to_owned();
    for (name, field) in &fields {
        let list = is_file_list(field);
        let kind = match is_file(field) {
            true if list => "files",
            true => "file",
            false => field["type"].as_str().unwrap_or("any"),
        };
        let mut facts = vec![kind.to_owned()];
        if required(name) {
            facts.push("required".into());
        }
        if let Some(options) = field["enum"].as_array() {
            facts.push(format!("one of {}", options.iter().map(Value::to_string).collect::<Vec<_>>().join(", ")));
        }
        let (least, most) = if list { ("minItems", "maxItems") } else { ("minimum", "maximum") };
        match (bound(field, least), bound(field, most)) {
            (Some(min), Some(max)) => facts.push(format!("from {min} to {max}")),
            (Some(min), None) => facts.push(format!("from {min}")),
            (None, Some(max)) => facts.push(format!("up to {max}")),
            (None, None) => {}
        }
        if let Some(default) = field.get("default") {
            facts.push(format!("default {default}"));
        }
        let about: Vec<_> = [&field["title"], &field["description"]].into_iter().filter_map(Value::as_str).collect();
        let about = if about.is_empty() { String::new() } else { format!(": {}", about.join(". ")) };
        let pass = match is_file(field) {
            true if list => format!("; pass {name}=PATH for each"),
            true => format!("; pass {name}=PATH"),
            false => String::new(),
        };
        lines.push(format!("  {name} ({}){about}{pass}", facts.join(", ")));
        match (required(name), is_file(field)) {
            (true, true) => {
                let least = field["minItems"].as_u64().unwrap_or(1).max(1);
                command += &format!(" {name}=PATH").repeat(least as usize);
            }
            (true, false) => {
                command += &match example(field) {
                    Value::String(text) => format!(" {name}={}", shell_quote(&text)),
                    value => format!(" {name}={value}"),
                };
            }
            (false, _) => {}
        }
    }
    let mut start = vec![format!("start: {command} -o DIR")];
    if fields.iter().any(|(name, _)| !required(name)) {
        start.push("optional fields go the same way: NAME=VALUE".into());
    }
    (lines, start)
}

/// A tool as one needs it to start a run: its fields, its result and a ready command.
fn tool_text(tool: &Tool) -> String {
    let mut lines = vec![tool_line(tool), format!("version: {}", tool.version)];
    if let Some(engine) = &tool.engine {
        lines.push(format!(
            "engine: {engine} (a run may wait for it to start or for consent to stop other work: --allow-engine-switch)"
        ));
    }
    let (fields, start) = form_text(&tool.input_schema, &format!("verso run {}", tool.tool_id));
    lines.extend(fields);
    let output = &tool.output_schema;
    let types: Vec<_> = output["media_types"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let types = if types.is_empty() { String::new() } else { format!(" ({})", types.join(", ")) };
    lines.push(format!("result: {}{types}", output["description"].as_str().unwrap_or("files and a result object")));
    lines.extend(start);
    lines.join("\n")
}

/// An argument for a POSIX shell: quotes inside the data do not end the string.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn tool_line(tool: &Tool) -> String {
    let state = match (&tool.available, &tool.unavailable_reason) {
        (true, _) => String::new(),
        (false, reason) => format!("  [unavailable: {}]", reason.as_deref().unwrap_or("unknown reason")),
    };
    format!("{}  {}{state}", tool.tool_id, tool.summary)
}

/// A run that did not succeed: the error of the run itself when it has one, its status otherwise.
fn run_failure(run: &Run) -> Failure {
    let status = run.status.as_str();
    let (code, message) = match &run.error {
        Some(error) => (error.code.clone(), format!("run {status}: {}: {}", run.run_id, error.message)),
        None => (format!("run_{status}"), format!("run {status}: {}", run.run_id)),
    };
    Failure::error(message).with_code(code)
}

fn run_text(run: &Run) -> String {
    let mut lines = vec![format!("{}  {}", run.run_id, run.status.as_str())];
    lines.extend(run.wait_reason.iter().map(|r| format!("waiting: {r}")));
    lines.extend(estimate_line(&run.estimate));
    if run.allow_engine_switch && !run.status.is_final() {
        lines.push("may stop other work on the station to start its engine".into());
    }
    lines.extend(run.progress.iter().map(|p| {
        format!("progress: {:.0}% {}", p.value * 100.0, p.message.as_deref().unwrap_or_default()).trim_end().to_owned()
    }));
    lines.extend(run.result.iter().map(|r| format!("result: {r}")));
    lines.extend(run.error.iter().map(|e| format!("error: {} ({})", e.message, e.code)));
    lines.extend(run.artifacts.iter().map(|a| format!("{}  {}  {} bytes", a.artifact_id, a.name, a.size)));
    lines.join("\n")
}

fn batch_progress(batch: &Batch) -> String {
    let p = batch.progress;
    let mut parts = vec![format!("{}/{} succeeded", p.succeeded, p.total)];
    for (count, state) in
        [(p.failed, "failed"), (p.cancelled, "cancelled"), (p.running, "running"), (p.queued, "queued")]
    {
        if count > 0 {
            parts.push(format!("{count} {state}"));
        }
    }
    parts.join(", ")
}

fn batch_row(batch: &Batch) -> Vec<String> {
    vec![batch.batch_id.clone(), batch.status.as_str().into(), batch_progress(batch), batch.name.clone()]
}

fn batch_line(batch: &Batch) -> String {
    line(batch_row(batch))
}

fn batch_text(batch: &Batch) -> String {
    let mut lines = vec![batch_line(batch)];
    lines.extend(estimate_line(&batch.estimate));
    for item in batch.items.iter().flatten() {
        match &item.run {
            Some(run) => lines.push(run_text(run)),
            None => lines.push(format!("{}  {}  {}", item.item_id, item.tool_id, item.input)),
        }
    }
    lines.join("\n")
}

const RESTART_BY_HAND: &str = "the station does not restart by itself. Restart it there when its jobs are done; as a service: \
                               systemctl --user restart verso-station";

/// Starts the update and waits for its end. The station may restart meanwhile, so an unanswered question is asked again.
async fn update_station(client: &Client, json: bool) -> Result<(), Failure> {
    let before: Status = client.get(&["status"], &[]).await?;
    let mut status: Status = client.post(&["station", "update"], &serde_json::json!({})).await?;
    let mut unanswered = 0;
    while status.update.as_ref().is_some_and(|u| u.running) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        match client.get(&["status"], &[]).await {
            Ok(now) => (status, unanswered) = (now, 0),
            Err(e) if unanswered >= 60 => return Err(e),
            Err(_) => unanswered += 1,
        }
    }
    if let Some(error) = status.update.as_ref().and_then(|u| u.error.as_ref()) {
        return Err(Failure::error(format!("the station was not updated: {error}")));
    }
    let text = if status.server_version != before.server_version {
        format!("the station now runs {}", status.server_version)
    } else if status.restart_by_hand {
        format!("the new version is installed: {RESTART_BY_HAND}")
    } else if status.update.is_some() || status.restart_pending {
        "the new version is installed: the station finishes the running jobs and restarts".into()
    } else {
        return Err(Failure::error(format!(
            "the station restarted during the update and still runs {}: look at `verso status` in a few minutes, and \
             at the system journal of the station",
            status.server_version
        )));
    };
    print(json, &status, text)
}

/// What can be added and how, with a line to start from.
fn engine_form_text(form: &EngineTemplate) -> String {
    let detail = form.detail.as_deref().map(|d| format!(" — {d}")).unwrap_or_default();
    let mut lines = vec![format!("{}: {}{detail}", form.template_id, form.title)];
    for f in &form.fields {
        let choices: Vec<_> = f.choices.iter().map(|c| c.choice_id.as_str()).collect();
        let note = match (&f.default, f.required) {
            (Some(value), _) => format!(" [{value}]"),
            (None, true) => " (required)".into(),
            (None, false) => String::new(),
        };
        let hint = f.detail.as_deref().map(|d| format!(". {d}")).unwrap_or_default();
        let choices = if choices.is_empty() { String::new() } else { format!(": {}", choices.join(", ")) };
        lines.push(format!("  {:<8} {}{choices}{note}{hint}", f.field_id, f.title));
    }
    let needed = form.fields.iter().filter(|f| f.required && f.default.is_none());
    let needed: String = needed.map(|f| format!(" {}=…", f.field_id)).collect();
    lines.push(format!("  add it: verso station add {}{needed}", form.template_id));
    lines.join("\n")
}

/// What a check found for one engine.
fn update_text(station: &Station, id: &str) -> String {
    let Some(engine) = station.engines.iter().find(|e| e.engine_id == id) else { return String::new() };
    let Some(update) = &engine.update else { return String::new() };
    let now = [&engine.title, update.current.as_deref().unwrap_or_default()].join(" ");
    let now = now.trim_end();
    match (&update.available, &update.detail) {
        (Some(new), _) => format!("{now}: there is {new}. Install it: verso station update {id}"),
        (None, Some(detail)) => format!("{now}: nothing to install. {detail}"),
        (None, None) => format!("{now} is up to date"),
    }
}

fn policy_text(policy: &UpdatePolicy) -> String {
    let mut text = match policy.auto {
        true => format!(
            "automatic updates are on: a new version of an engine is installed once the station is idle, a running engine \
             after {} min without chat",
            policy.idle_minutes
        ),
        false => "automatic updates are off: new versions of engines are only shown".into(),
    };
    text += &match policy.check_hours {
        0 => "\nchecked only on request: verso station update ENGINE --check".into(),
        hours => format!("\nchecked every {hours} h"),
    };
    if !policy.manual.is_empty() {
        text += &format!("\nonly by hand: {}", policy.manual.join(", "));
    }
    text
}

/// Said once a private network is on: the addresses reach the devices only through what they already have.
const NETWORK_ON: &str = concat!(
    "paired devices learn these addresses the next time they reach the station by one they have already; a new one ",
    "gets them in its pairing code; a firewall on the station must let the port in"
);

/// One private network in a few lines: the switch and the state, then the addresses, and what is wrong on the station.
fn network_text(network: &Network) -> String {
    let switch = if network.enabled { "on" } else { "off" };
    let mut lines =
        vec![format!("{}  {}: {switch}, {}", network.network_id, network.title, network_state(network.state))];
    lines.extend(network.urls.iter().map(|url| format!("  address {url}")));
    // On and up, but nothing to reach it by yet: the station has not opened the address and tries again.
    if network.enabled && network.state == NetworkState::Up && network.urls.is_empty() {
        lines.push("  the address is not open yet: the station keeps trying".into());
    }
    lines.extend(network.detail.iter().map(|detail| format!("  {detail}")));
    if !network.by_settings.is_empty() {
        lines.push(format!(
            "  {} of VERSO_LISTEN_HTTPS in server.env stay open whatever this switch says",
            network.by_settings.join(", ")
        ));
    }
    lines.join("\n")
}

/// The state of a private network in words.
fn network_state(state: NetworkState) -> &'static str {
    match state {
        NetworkState::Up => "connected",
        NetworkState::Down => "not connected",
        NetworkState::SignedOut => "signed out",
        NetworkState::Missing => "not installed",
        NetworkState::Unknown => "unknown state",
    }
}

fn station_text(station: &Station) -> String {
    let mut lines: Vec<String> = station
        .engines
        .iter()
        .map(|e| {
            let state = match e.state {
                EngineState::Running => "running",
                EngineState::Starting => "starting",
                EngineState::Stopped => "stopped",
                EngineState::Unknown => "unknown",
            };
            let preset = e.preset.as_deref().map(|p| format!("  preset {p}")).unwrap_or_default();
            let speed = e.speed.as_ref().map(|s| format!("  {:.0} tok/s", s.tokens_per_second)).unwrap_or_default();
            let presets: Vec<_> = e
                .presets
                .iter()
                .map(|p| match &p.requires_mode {
                    Some(mode) => format!("{} (needs {mode})", p.preset_id),
                    None => p.preset_id.clone(),
                })
                .collect();
            let choice = if presets.is_empty() { String::new() } else { format!("  presets: {}", presets.join(", ")) };
            format!("{:<10} {state:<8} {}{preset}{speed}{choice}", e.engine_id, e.title)
        })
        .collect();
    for e in &station.engines {
        if let Some(new) = e.update.as_ref().and_then(|u| u.available.as_deref()) {
            lines.push(format!("new version of {}: {new}. Install it: verso station update {}", e.title, e.engine_id));
        }
    }
    if !station.actions.is_empty() {
        let actions: Vec<_> = station
            .actions
            .iter()
            .map(|a| if a.active { format!("{} (current)", a.action_id) } else { a.action_id.clone() })
            .collect();
        lines.push(format!("actions: {}", actions.join(", ")));
    }
    if !station.controllable {
        lines.push("no station driver: engines cannot be started or stopped from here".into());
    } else if station.engines.is_empty() {
        lines.push("no engines yet. Add one: verso station add".into());
    }
    if let Some(busy) = &station.busy {
        lines.push(format!("busy: {busy}"));
    }
    if !station.gpu_others.is_empty() {
        lines.push(format!("GPU taken by another process: {}", station.gpu_others.join(", ")));
    }
    lines.join("\n")
}

/// The load as a few short lines; a sensor this machine has not is left out.
fn stats_text(stats: &ServerStats) -> String {
    let gib = |n: u64| format!("{:.1} GiB", n as f64 / (1024.0 * 1024.0 * 1024.0));
    let mut lines = vec![format!("sampled at {}", stats.sampled_at)];
    if let Some(ram) = stats.ram {
        let total = stats.ram_total.map_or_else(String::new, |t| format!(" of {}", gib(t)));
        lines.push(format!("RAM {}{total}", gib(ram)));
    }
    if let Some(swap) = stats.swap {
        let total = stats.swap_total.map_or_else(String::new, |t| format!(" of {}", gib(t)));
        lines.push(format!("swap {}{total}", gib(swap)));
    }
    if let Some(vram) = stats.vram {
        let total = stats.vram_total.map_or_else(String::new, |t| format!(" of {}", gib(t)));
        lines.push(format!("VRAM {}{total}", gib(vram)));
    }
    if let Some(busy) = stats.gpu_busy {
        lines.push(format!("GPU busy {busy}%"));
    }
    if let Some(busy) = stats.cpu {
        lines.push(format!("CPU busy {busy}%"));
    }
    if let Some(temp) = stats.cpu_temp {
        lines.push(format!("CPU {temp:.0} °C"));
    }
    if let Some(temp) = stats.gpu_temp {
        lines.push(format!("GPU {temp:.0} °C"));
    }
    if let Some(hot) = stats.gpu_hot {
        lines.push(format!("GPU hotspot {hot:.0} °C"));
    }
    for (name, watts) in [("CPU", stats.cpu_w), ("GPU", stats.gpu_w)] {
        if let Some(watts) = watts {
            lines.push(format!("{name} {watts:.0} W"));
        }
    }
    if let Some(watts) = stats.watts {
        lines.push(format!("total {watts:.0} W"));
    }
    if lines.len() == 1 {
        lines.push("this machine has no sensor the station can read".into());
    }
    lines.join("\n")
}

/// JSON is indented for a person at a terminal and on one line for a program, which pays for every byte.
fn print(json: bool, value: &impl Serialize, text: String) -> Result<(), Failure> {
    use std::io::IsTerminal;
    let text = match (json, std::io::stdout().is_terminal()) {
        (true, true) => serde_json::to_string_pretty(value).map_err(anyhow::Error::from)?,
        (true, false) => serde_json::to_string(value).map_err(anyhow::Error::from)?,
        (false, _) => text,
    };
    if !text.is_empty() {
        writeln!(std::io::stdout(), "{text}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use verso_api::{LlmGroup, LlmTool};

    #[test]
    fn pairing_qr_code() {
        assert!(!qr("verso://pair?url=https://pc.local:8443&code=ABCD-EFGH").is_empty());
    }

    #[test]
    fn quotes_do_not_end_the_argument() {
        assert_eq!(shell_quote(r#"{"a":"it's $(id)"}"#), r#"'{"a":"it'\''s $(id)"}'"#);
    }

    fn tool(fields: &str) -> Tool {
        let manifest = format!(
            r#"{{"schema_version": 1, "id": "a/b", "version": "1.0.0", "title": "T", "summary": "Does it",
                "input": {fields}, "output": {{"description": "Audio", "media_types": ["audio/wav"]}},
                "executor": {{"type": "process", "command": "true"}}}}"#
        );
        let m = Manifest::parse(&manifest).unwrap();
        Tool {
            tool_id: m.id.clone(),
            version: m.version.to_string(),
            title: m.title.clone(),
            summary: m.summary.clone(),
            available: true,
            unavailable_reason: None,
            unavailable_summary: None,
            engine: None,
            input_schema: m.input_schema(),
            output_schema: json!({ "description": m.output.description, "media_types": m.output.media_types }),
        }
    }

    #[test]
    fn a_tool_shows_its_fields_and_a_command() {
        let t = tool(
            r#"[{"name": "video", "type": "file", "title": "Video", "required": true},
                {"name": "prompt", "type": "string", "title": "Prompt", "required": true},
                {"name": "steps", "type": "integer", "minimum": 1, "maximum": 50, "default": 8},
                {"name": "style", "type": "string", "enum": ["a", "b"]}]"#,
        );
        let text = tool_text(&t);
        assert!(text.contains("  video (file, required): Video; pass video=PATH"), "{text}");
        assert!(text.contains("  steps (integer, from 1 to 50, default 8)"), "{text}");
        assert!(text.contains(r#"  style (string, one of "a", "b")"#), "{text}");
        assert!(text.contains("result: Audio (audio/wav)"), "{text}");
        assert!(text.contains("start: verso run a/b video=PATH prompt='TEXT' -o DIR"), "{text}");
        assert!(text.contains("optional fields go the same way: NAME=VALUE"), "{text}");
        let (input, files) = (serde_json::Map::new(), |f: &str| vec![(f.to_owned(), PathBuf::from("x"))]);
        assert!(check_fields("t/t", &t.input_schema, &input, &files("video")).is_ok());
        assert!(
            check_fields("t/t", &t.input_schema, &input, &files("prompt")).unwrap_err().message.contains("not a file")
        );
        assert!(
            check_fields("t/t", &t.input_schema, &input, &files("image"))
                .unwrap_err()
                .message
                .contains("file fields: video")
        );
        let twice = [files("video"), files("video")].concat();
        assert!(check_fields("t/t", &t.input_schema, &input, &twice).unwrap_err().message.contains("one file"));
        let list = tool(r#"[{"name": "clips", "type": "files", "title": "Clips", "required": true, "minimum": 2}]"#);
        let text = tool_text(&list);
        assert!(text.contains("  clips (files, required, from 2 to 100): Clips; pass clips=PATH for each"), "{text}");
        assert!(text.contains("start: verso run a/b clips=PATH clips=PATH -o DIR"), "{text}");
        let twice = [files("clips"), files("clips")].concat();
        assert!(check_fields("t/t", &list.input_schema, &input, &twice).is_ok());
        let mut sent = serde_json::Map::new();
        ["u1", "u2", "u3"].into_iter().for_each(|id| put_file(&mut sent, "clips".into(), id.into()));
        assert_eq!(sent["clips"], json!([{ "upload_id": "u1" }, { "upload_id": "u2" }, { "upload_id": "u3" }]));
        let input = json!({ "colour": 1 }).as_object().unwrap().clone();
        assert!(check_fields("t/t", &t.input_schema, &input, &[]).unwrap_err().message.contains("no field colour"));
    }

    #[test]
    fn json_is_looked_for_among_the_arguments() {
        assert!(wants_json(["verso", "--json"].map(OsString::from)));
        assert!(!wants_json(["verso", "runs", "list"].map(OsString::from)));
        assert!(!wants_json(std::iter::empty()));
    }

    #[test]
    fn a_closed_pipe_is_no_failure() {
        let f = Failure::from(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        assert_eq!(f.exit, 0);
        assert_eq!(f.code.as_deref(), Some("closed"));
        assert_eq!(Failure::from(std::io::Error::from(std::io::ErrorKind::NotFound)).exit, 1);
    }

    /// A run as the server sends it, with the fields `run_failure` reads.
    fn run(status: &str, error: Value) -> Run {
        serde_json::from_value(json!({
            "run_id": "r1",
            "tool_id": "a/b",
            "status": status,
            "created_at": "now",
            "input": {},
            "artifacts": [],
            "tool_version": "1.0.0",
            "result": null,
            "progress": null,
            "wait_reason": null,
            "allow_engine_switch": false,
            "error": error,
        }))
        .unwrap()
    }

    #[test]
    fn a_run_that_did_not_succeed_reports_its_error() {
        let plain = run_failure(&run("failed", Value::Null));
        assert_eq!(plain.exit, 1);
        assert_eq!(plain.code.as_deref(), Some("run_failed"));
        assert_eq!(plain.message, "run failed: r1");
        let failed = run_failure(&run("cancelled", json!({ "code": "out_of_memory", "message": "no memory" })));
        assert_eq!(failed.code.as_deref(), Some("out_of_memory"));
        assert_eq!(failed.message, "run cancelled: r1: no memory");
    }

    #[test]
    fn columns_line_up_without_trailing_spaces() {
        let rows = vec![vec!["id".into(), "s".into()], vec!["a-longer-id".into(), "running".into()]];
        assert_eq!(table(rows), vec!["id           s".to_owned(), "a-longer-id  running".to_owned()]);
        assert!(!table(vec![vec!["a".into(), "".into()]]).into_iter().any(|l| l.ends_with(' ')));
    }

    #[test]
    fn llm_says_what_models_see_now() {
        let llm = |visible: bool, default: bool| ToolLlm {
            tool_id: "a/b".into(),
            version: "1.0.0".into(),
            name: "web_search".into(),
            group: "web".into(),
            default,
            visible,
        };
        assert_eq!(llm_text(&llm(true, true)), "web_search (group web): visible, the default");
        assert_eq!(llm_text(&llm(false, false)), "web_search (group web): hidden, the default");
        assert_eq!(llm_text(&llm(false, true)), "web_search (group web): hidden, the default is visible");
        assert_eq!(llm_text(&llm(true, false)), "web_search (group web): visible, the default is hidden");
    }

    #[test]
    fn lists_drop_the_heavy_fields() {
        let value = json!({ "runs": [{ "run_id": "r", "input": { "a": 1 } }] });
        assert!(lean(value.clone(), false, "runs", &["input"])["runs"][0].get("input").is_none());
        assert_eq!(lean(value, true, "runs", &["input"])["runs"][0]["input"], json!({ "a": 1 }));
    }

    #[test]
    fn content_range_is_read() {
        assert_eq!(content_range("bytes 500-999/1000"), Some((500, 1000)));
        assert_eq!(content_range("bytes 0-0/1"), Some((0, 1)));
        assert_eq!(content_range("bytes 10-999/*"), None);
        assert_eq!(content_range("garbage"), None);
    }

    #[test]
    fn a_terminal_stdin_is_refused_at_once() {
        assert!(stdin_refusal("input", false).is_none());
        for (what, hint) in [("input", "stdin"), ("token", "printf")] {
            let f = stdin_refusal(what, true).unwrap();
            assert_eq!(f.exit, 2);
            assert!(f.message.contains(hint), "{}", f.message);
        }
    }

    #[test]
    fn api_paths_keep_the_query_and_stay_on_the_server() {
        assert_eq!(api_path("runs?status=queued").unwrap(), "/api/v1/runs?status=queued");
        assert_eq!(api_path("runs").unwrap(), "/api/v1/runs");
        assert_eq!(api_path("/v1/chat/completions").unwrap(), "/v1/chat/completions");
        assert_eq!(api_path("/health").unwrap(), "/health");
        assert_eq!(api_path("/api/v1/runs?limit=1&x=a b").unwrap(), "/api/v1/runs?limit=1&x=a b");
        for bad in ["https://x/y", "http://127.0.0.1/health", "//x/y", "/api/../secret", "runs/../x?y=1", "../x"] {
            assert_eq!(api_path(bad).unwrap_err().exit, 2, "{bad}");
        }
    }

    #[test]
    fn api_methods() {
        assert_eq!(api_method(None, false).ok(), Some(Method::GET));
        assert_eq!(api_method(None, true).ok(), Some(Method::POST));
        assert_eq!(api_method(Some("delete"), false).ok(), Some(Method::DELETE));
        assert_eq!(api_method(Some("Patch"), false).ok(), Some(Method::PATCH));
        assert_eq!(api_method(Some("head"), false).unwrap_err().exit, 2);
    }

    #[test]
    fn chat_body_is_a_plain_completion_request() {
        assert_eq!(
            chat_body("m", None, "hi", None),
            json!({ "model": "m", "messages": [{ "role": "user", "content": "hi" }] })
        );
        let body = chat_body("m", Some("answer briefly"), "hi", Some(64));
        assert_eq!(
            body["messages"],
            json!([{"role": "system", "content": "answer briefly"}, {"role": "user", "content": "hi"}])
        );
        assert_eq!(body["max_tokens"], json!(64));
        assert!(chat_body("m", None, "hi", None).get("max_tokens").is_none());
    }

    #[test]
    fn tool_events_become_short_lines() {
        let event = |verso: Value| json!({ "object": "verso.event", "choices": [], "verso": verso });
        let call =
            event(json!({ "event": "tool_call", "id": "1", "name": "web_search", "arguments": "{\"q\":\"cats\"}" }));
        assert_eq!(event_line(&call).as_deref(), Some("→ web_search {\"q\":\"cats\"}"));
        let result = event(json!({ "event": "tool_result", "id": "1", "name": "web_search", "failed": false,
            "text": "found three\nand more" }));
        assert_eq!(event_line(&result).as_deref(), Some("← web_search: found three"));
        let failed =
            event(json!({ "event": "tool_result", "id": "1", "name": "my_run", "failed": true, "text": "no" }));
        assert_eq!(event_line(&failed).as_deref(), Some("← my_run failed: no"));
        let files = event(json!({ "event": "tool_result", "name": "draw", "failed": false, "text": "{}",
            "files": [{ "artifact_id": "art_1", "name": "cat.png" }] }));
        assert_eq!(event_line(&files).as_deref(), Some("← draw: {}\n  art_1  cat.png"));
        let off = event(json!({ "event": "tools_unavailable", "reason": "no engine" }));
        assert_eq!(event_line(&off).as_deref(), Some("tools are unavailable: no engine"));
        let error = event(json!({ "event": "error", "message": "too long" }));
        assert_eq!(event_line(&error).as_deref(), Some("error: too long"));
        let summary = event(json!({ "event": "summary", "text": "it looked it up" }));
        assert_eq!(event_line(&summary), None, "a summary is not printed");
        assert_eq!(event_line(&json!({ "object": "chat.completion" })), None);
        let bare = event(json!({ "event": "tool_call", "name": "ping" }));
        assert_eq!(event_line(&bare).as_deref(), Some("→ ping"));
        let long = event(json!({ "event": "tool_result", "name": "r", "text": "x".repeat(150) }));
        assert_eq!(event_line(&long).as_deref().unwrap().chars().count(), "← r: ".chars().count() + 100);
    }

    #[test]
    fn chat_tools_does_not_take_a_flag_as_its_list() {
        let cli = Cli::try_parse_from(["verso", "chat", "--tools", "--json", "hi"]).unwrap();
        assert!(cli.json, "--json after --tools is the flag, not the group list");
        let Command::Chat { prompt, tools, .. } = cli.command else { panic!("chat") };
        assert_eq!(prompt, PathBuf::from("hi"));
        assert_eq!(tools.as_deref(), Some("default"));
        let cli = Cli::try_parse_from(["verso", "chat", "--tools=-my_runs", "hi"]).unwrap();
        let Command::Chat { tools, .. } = cli.command else { panic!("chat") };
        assert_eq!(tools.as_deref(), Some("-my_runs"));
    }

    #[test]
    fn group_lists_take_only_plain_ids() {
        assert!(group_list("default", "--tools").is_ok());
        assert!(group_list("station,web", "--tools").is_ok());
        assert!(group_list("web,-web_read", "--tools").is_ok());
        assert!(group_list("default,-my_runs", "--tools").is_ok());
        for bad in ["", "web ", "web;x", "WEB"] {
            let f = group_list(bad, "--tools").unwrap_err();
            assert_eq!(f.exit, 2, "{bad}");
            assert!(f.message.contains("--tools"), "{}", f.message);
        }
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_duration("0"), Ok(Duration::ZERO));
        assert_eq!(parse_duration("5m"), Ok(Duration::from_secs(300)));
        assert_eq!(parse_duration("2m30s"), Ok(Duration::from_secs(150)));
        assert_eq!(parse_duration("1h30m"), Ok(Duration::from_secs(5400)));
        assert_eq!(parse_duration("1.5s"), Ok(Duration::from_millis(1500)));
        for bad in ["", "m", "5x", "-1", "5λ", "1m30", "s", ".", "1..2s", "5ms", "1e9999h"] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_window_is_a_timestamp_or_a_period_back_from_now() {
        let now = rfc3339("2026-12-24T10:00:00Z").unwrap();
        assert_eq!(period_back("30m", now).unwrap(), "2026-12-24T09:30:00Z");
        assert_eq!(period_back("24h", now).unwrap(), "2026-12-23T10:00:00Z");
        assert_eq!(period_back("7d", now).unwrap(), "2026-12-17T10:00:00Z");
        assert_eq!(period_back("2w", now).unwrap(), "2026-12-10T10:00:00Z");
        // An offset is normalised to UTC.
        assert_eq!(parse_when("2026-12-24T12:00:00+02:00").unwrap(), "2026-12-24T10:00:00Z");
        assert!(parse_when("1h").unwrap().ends_with('Z'));
        for bad in ["0h", "-1d", "5x", "", "garbage"] {
            assert!(period_back(bad, now).is_err(), "{bad}");
            assert!(parse_when(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_window_is_sent_only_when_it_was_given() {
        let window = Window { since: None, until: Some("2026-12-24T10:00:00Z".into()) };
        assert!(window.check().is_ok(), "one end alone is no contradiction");
        let given = vec![("limit", "50".to_owned()), ("until", "2026-12-24T10:00:00Z".to_owned())];
        assert_eq!(window.query(vec![("limit", "50".into())]), given);
        let same = Window { since: Some("2026-12-24T10:00:00Z".into()), until: Some("2026-12-24T10:00:00Z".into()) };
        assert_eq!(same.check().unwrap_err().exit, 2);
        let later = Window { since: Some("2026-12-24T10:00:00Z".into()), until: Some("2026-12-24T09:00:00Z".into()) };
        assert_eq!(later.check().unwrap_err().exit, 2);
    }

    fn checked(name: &str, ok: Option<bool>, exit: Option<u8>) -> Check {
        Check { name: name.into(), ok, detail: "detail".into(), exit, warn: false }
    }

    #[test]
    fn doctor_takes_the_code_of_the_first_failure() {
        let good = vec![
            checked("profile", Some(true), None),
            checked("address http://x", Some(true), None),
            checked("token", Some(true), None),
            checked("api", Some(true), None),
            checked("server", None, None),
        ];
        assert_eq!(doctor_exit(&good), None, "a skipped check is no failure");
        let warned: Vec<Check> = vec![
            Check { name: "address http://x".into(), ok: None, detail: "detail".into(), exit: Some(5), warn: true },
            checked("token", Some(true), None),
            checked("api", Some(true), None),
        ];
        assert_eq!(doctor_exit(&warned), None, "an address another one answered is a warning");
        assert_eq!(warned[0].line(), "warn address http://x: detail");
        assert!(!warned.iter().any(|c| c.ok == Some(false)), "the JSON stays ok");
        let address = vec![checked("address http://x", Some(false), Some(5)), checked("token", Some(false), Some(4))];
        assert_eq!(doctor_exit(&address), Some((5, "the station did not answer".into())));
        let token = vec![checked("profile", Some(true), None), checked("token", Some(false), Some(4))];
        assert_eq!(doctor_exit(&token), Some((4, "the token is refused".into())));
        assert_eq!(doctor_exit(&[checked("api", Some(false), Some(5))]), Some((5, "detail".into())));
        assert_eq!(doctor_exit(&[checked("token", Some(false), Some(5))]), Some((5, "detail".into())));
        assert_eq!(doctor_exit(&[checked("api", Some(false), Some(1))]), Some((1, "incompatible API".into())));
        assert_eq!(doctor_exit(&[checked("server", Some(false), Some(2))]), Some((2, "detail".into())));
    }

    #[test]
    fn a_wait_that_heard_nothing_is_no_timeout() {
        let last = Failure::unreachable("cannot connect to the station");
        let f = no_answer("r1", Some(&last));
        assert_eq!(f.exit, 5);
        assert_eq!(f.message, "cannot connect to the station; no answer within the timeout");
        let f = no_answer("r1", None);
        assert_eq!(f.exit, 5);
        assert_eq!(f.message, "the station did not answer within the timeout: r1");
    }

    #[test]
    fn a_trailing_separator_asks_for_a_directory() {
        let missing = Path::new("/verso-test-does-not-exist");
        assert!(!wants_directory(missing));
        assert!(!wants_directory(&missing.join("out.wav")));
        assert!(wants_directory(&missing.join("out/")));
        assert!(wants_directory(&std::env::temp_dir()), "a directory that is there");
        let made = std::env::temp_dir().join("verso-test-made").join("nested");
        create_directory(&made).unwrap();
        assert!(made.is_dir());
        std::fs::remove_dir_all(made.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_chosen_profile_stays_in_the_next_command() {
        assert_eq!(next_with(None, "runs wait r1"), "verso runs wait r1");
        assert_eq!(next_with(Some("home"), "runs wait r1"), "verso --profile home runs wait r1");
        assert_eq!(next_with(Some("my pc's"), "runs wait r1"), r"verso --profile 'my pc'\''s' runs wait r1");
    }

    #[test]
    fn a_timeout_ends_the_command_with_124() {
        let f = gave_up();
        assert_eq!(f.exit, 124);
        assert_eq!(f.code.as_deref(), Some("timeout"));
        assert_eq!(f.message, "timed out: the station did not finish in time");
    }

    #[test]
    fn a_file_of_the_right_size_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.wav");
        assert!(!already_there(&path, 3), "nothing there yet");
        std::fs::write(&path, b"abc").unwrap();
        assert!(already_there(&path, 3));
        assert!(!already_there(&path, 4), "a part of an earlier download is not kept");
        assert!(!already_there(dir.path(), 3), "a directory is no file");
    }

    #[test]
    fn the_llm_catalogue_shows_its_groups_and_tools() {
        let tool = |name: &str, description: &str| LlmTool {
            name: name.into(),
            title: name.into(),
            description: description.into(),
        };
        let catalog = LlmCatalog {
            groups: vec![
                LlmGroup {
                    id: "web".into(),
                    title: "Web search".into(),
                    confirm: None,
                    default: false,
                    tools: vec![tool("web_read", "Read pages"), tool("web_search", &"x".repeat(150))],
                },
                LlmGroup {
                    id: "station".into(),
                    title: "Station".into(),
                    confirm: None,
                    default: true,
                    tools: vec![tool("my_runs", "Your runs")],
                },
            ],
            instructions: "You are the chat model".into(),
        };
        assert_eq!(
            llm_catalog_text(&catalog),
            format!(
                "web (off by default)\n  web_read — Read pages\n  web_search — {}\nstation (on by default)\n  my_runs — Your runs",
                "x".repeat(99) + "…"
            )
        );
        let empty = LlmCatalog { groups: vec![], instructions: String::new() };
        assert_eq!(llm_catalog_text(&empty), "No tools are offered to models");
        assert_eq!(cut("abc", 10), "abc");
        assert_eq!(cut("abcdef", 3), "ab…");
    }

    #[test]
    fn an_estimate_is_told_in_a_few_words() {
        let now: jiff::Timestamp = "2026-12-26T10:00:00Z".parse().unwrap();
        let text = |starts: Option<&str>, finishes: Option<&str>, seconds, at_least| {
            let time = |t: Option<&str>| t.map(|t| format!("2026-12-26T{t}Z"));
            estimate_text(&Estimate { seconds, starts_at: time(starts), finishes_at: time(finishes), at_least }, now)
        };
        assert_eq!(text(Some("10:00:40"), Some("10:05:10"), Some(270), false), "starts in 40s, ends in 5m");
        assert_eq!(text(None, Some("11:20:00"), None, true), "ends in 1h20m, at the earliest");
        assert_eq!(text(None, Some("09:59:00"), Some(60), false), "takes longer than usual");
        assert_eq!(text(None, None, Some(90), false), "takes 2m");
    }

    /// One private network as the server sends it, with nothing to say of it.
    fn private(enabled: bool, state: NetworkState, urls: &[&str]) -> Network {
        Network {
            network_id: "tailscale".into(),
            title: "Tailscale".into(),
            enabled,
            state,
            detail: None,
            urls: urls.iter().map(|url| (*url).to_owned()).collect(),
            by_settings: vec![],
        }
    }

    #[test]
    fn a_private_network_shows_the_switch_the_state_and_the_addresses() {
        let up = private(true, NetworkState::Up, &["https://station.example.ts.net:8443", "https://10.0.0.5:8443"]);
        let text = network_text(&up);
        assert_eq!(text.lines().next(), Some("tailscale  Tailscale: on, connected"));
        assert!(text.contains("  address https://station.example.ts.net:8443"), "{text}");
        assert!(text.contains("  address https://10.0.0.5:8443"), "{text}");
        assert!(!text.contains("not open yet"), "{text}");
        let trying = private(true, NetworkState::Up, &[]);
        assert!(network_text(&trying).contains("the address is not open yet: the station keeps trying"));
        for (state, words) in [
            (NetworkState::Down, "not connected"),
            (NetworkState::SignedOut, "signed out"),
            (NetworkState::Missing, "not installed"),
            (NetworkState::Unknown, "unknown state"),
        ] {
            let want = format!("tailscale  Tailscale: off, {words}");
            assert_eq!(network_text(&private(false, state, &[])).lines().next(), Some(want.as_str()));
        }
        let mut told = private(true, NetworkState::Down, &[]);
        told.detail = Some("Tailscale is turned off on this computer".into());
        told.by_settings = vec!["192.168.1.10:8443".into()];
        let text = network_text(&told);
        assert!(text.contains("  Tailscale is turned off on this computer"), "{text}");
        assert!(text.contains("  192.168.1.10:8443 of VERSO_LISTEN_HTTPS in server.env stay open"), "{text}");
    }
}
