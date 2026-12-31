# How Verso works

Verso Station keeps your jobs in a queue, runs tools and lets the engines take turns on one GPU. You can start a job in a
terminal on the station, close the terminal and pick up the result later, there or from a paired laptop.

To use Verso you do not need this page. It is for you if you want to decide whether to trust Verso, change it or write a
client. Follow [a job from upload to result](#the-life-of-a-job), see [what the station keeps](#what-the-station-keeps) or
check [which programs can reach your files](#security).

```mermaid
flowchart LR
  subgraph clients [Other devices, paired]
    deck[Verso Deck]
    remote[Verso CLI, agents]
  end
  subgraph station [The computer with the GPU]
    local[Verso CLI, agents]
    server[Verso Station]
    driver[Station driver]
    tools[Programs in the sandbox, HTTP services]
    engines[Engines: chat, ComfyUI, …]
  end
  clients -- "HTTPS: /api/v1, /v1, /mcp" --> server
  local -- "HTTP on 127.0.0.1" --> server
  server -- "start, stop, status" --> driver --> engines
  server -- "runs" --> tools
  server -- "chat, workflows" --> engines
```

| Part | What it does |
|---|---|
| **Verso Station** | One program, `verso-station`: takes files and jobs, runs them in turn, keeps the results, checks who may do what |
| **Tools** | Folders with a manifest, `verso.json`. Everything the station can do for you is a tool |
| **Engines** | Programs that hold a model: a chat server, ComfyUI. They are not part of Verso |
| **Station driver** | A separate program that knows how engines are started and stopped on this computer |
| **Clients** | The [window](window.md) of the station, Verso Deck, the `verso` command, agents, and whatever else speaks the API |

## Principles

- **The station knows no particular computer.** Paths, models and commands of one machine belong to its settings, to a
  tool or to the driver. The same program works on another station.
- **A new ability is a tool, not a change of the station.** Clients build their forms and menus from what the station
  announces, so a new tool appears in all of them without an update.
- **Parts meet only at public contracts:** the REST API, the tool manifest, the driver's commands, and the
  OpenAI-compatible `/v1`. Each side can be replaced by another that keeps the contract.
- **A job does not stop a running engine without consent.** What that covers: [The queue](engines.md#the-queue).
- **The station keeps the jobs and their results.** A client may disappear at any moment, and the job goes on.

## The life of a job

1. **Upload.** The client sends each file to `POST /uploads` and gets an ID. An upload that no job uses is deleted after
   24 hours.
2. **Create.** `POST /runs` names the tool and its input. The station checks the input against the manifest, the
   permissions and the files, and writes the job into its database before it answers. From here on it survives the
   loss of the connection and a restart. The job keeps the version of the tool it was accepted with.
3. **Wait.** The [queue](engines.md#the-queue) decides when it may start. If it has to wait, `wait_reason` says why.
4. **Run.** The station starts the program in the sandbox, calls the HTTP service, sends the workflow to ComfyUI or asks
   the chat model. Progress comes back as the tool reports it.
5. **Finish.** The files in the output directory become *artifacts*, which clients download by ID. The state is now
   `succeeded`, `failed` or `cancelled` and does not change any more.

A **batch** is a set of jobs that start together. A [**pipeline**](pipelines.md) is a set of steps that pass results on;
each step becomes an ordinary job when the steps it depends on are done. So the queue has only one kind of work to order.

**After a restart** queued jobs go on. A job that was running fails with `execution_interrupted`, because the station
cannot know how far it came; a step of a pipeline is started again.

**A new version** needs no hand: the package manager only replaces the files. The station sees that its program on the
disk is another one, takes nothing more from the queue, finishes what runs and exits; systemd starts the new version.

**A repeated request** need not do the work twice. Clients send an `Idempotency-Key` when they create a run, a batch or a
pipeline. The station answers a repeat from the same device with what it created the first time. It remembers a key for at
least 24 hours.

## The queue and the engines

Models rarely fit into one GPU together, so engines take turns. The station plans, and the driver acts:

- The **station** decides which job goes next and which engine it needs. It groups the jobs of one engine, so that it
  switches less often, and asks for consent before a job stops a running engine.
- The **driver** is a program with a few commands, such as `status`, `start` and `stop`. The one that comes with Verso
  reads them from [a file about your engines](engines.md#describe-your-engines); you can
  [write your own](engines.md#a-driver-of-your-own).

The driver has to control services and containers, so it runs outside the sandbox. That is why it can only be set on the
station itself, never through the API. Without a driver the station still uses engines that run, but cannot start them.

Tools that do not need the GPU run beside this queue and do not wait for it.

## Chat

`/v1` is a proxy in front of your chat engine. The station checks the device's token, replaces it with the engine's own
key if there is one, and passes the request and the streamed answer on. It understands the paths of the OpenAI and
Anthropic formats but does not translate between them. When the client leaves, the engine stops writing.

Two things change what the engine receives, and only when asked for:

- **Documents** become text and pictures, if [`VERSO_CHAT_DOCUMENTS`](tools.md#documents-in-chat) is set.
- **The station's tools**, if the request has the header `X-Verso-Tools`: the station then calls the tools for the model
  and tells the client about each call. See [In the station's chat](tools.md#in-the-stations-chat).

**What is logged.** By default the station writes down which device and program asked, when, which model answered, how many
tokens it took and how it ended. Questions and answers are never written down. `verso requests` shows the journal, and
`VERSO_REQUEST_LOG=off` in `~/.config/verso/server.env` turns it off.

`/mcp` offers the same tools to [agents](coding-agents.md) that call them themselves.

## Security

**The network.** Without settings the station listens only on its own computer. For the network there is only HTTPS with
TLS 1.3. The station makes its own key; a client pins the fingerprint of that key when it is paired and does not send
its token to anything that shows another one. So no certificate authority and no internet are needed.

**Devices.** A device gets its token for a one-time code of eight characters that lives ten minutes; wrong codes are
counted and locked. Each device has [its own permissions](cli.md#devices-and-permissions). They are read at every
request, so a change works at once. A device can never give another more than it has itself, and
revoking it revokes the devices it added. The two tokens in the
station's files work only on the station.

**Tools.** A program of a tool runs as your user but in a sandbox of several layers:

| Layer | What it does |
|---|---|
| bubblewrap | Its own processes, shared memory and network. It cannot see or signal other programs, and nothing it started survives it |
| Landlock | Reads only system directories, its own package and its input. Writes only its output and a temporary directory |
| seccomp | No Unix sockets, through which it could ask Docker or systemd for more, and no risky system calls |
| slirp4netns | Internet, only if the manifest asks for it. Services on the station's loopback stay closed |
| systemd | Limits of memory, processor and processes, if you set them |

HTTP tools are not in a sandbox, because the station only sends them a request; installing one takes the permission
`tools.trust`. What Verso does not protect from is listed in [SECURITY.md](../SECURITY.md#what-it-does-not-protect).

## What the station keeps

Everything is in one directory, `~/.local/share/verso` by default:

| Name | Contents |
|---|---|
| `verso.db` | Jobs, batches, pipelines, devices, settings of tools and the journals, in SQLite |
| `uploads/`, `artifacts/` | Files that came in, and results |
| `tools/` | Installed tools, every version |
| `tls-key.pem` | The station's key. Without it every device must be paired again |
| `token`, `admin-token` | Access for programs on the station itself |
| `tmp/` | Working directories of running jobs |
| `lock`, `address` | A guard against a second station on the same data; where the local `verso` finds this one |

To make a copy, stop the station first and copy the whole directory. It holds secrets, so keep the copy as safe as the
original. A newer version of the station adds what it needs to the database; an older one then no longer opens it.

The settings are in `~/.config/verso/server.env`, outside this directory. The bundled driver remembers the chosen preset
of each engine in `~/.local/state/verso/station`.

## The API

The contract is [`openapi.json`](../shared/api/openapi.json); the manifest has a JSON Schema,
[`manifest.schema.json`](../shared/api/manifest.schema.json). Schemas are generated from the station's own types, and a
test fails when a route or a type is missing there.

What a client should do:

- Ask `GET /capabilities` which features and limits this station has, and `GET /me` what this device may do.
- Ignore fields it does not know, and show an unknown state as unknown. Within `/api/v1` new ones may appear.
- Listen to `GET /events` for jobs and to `GET /station/stream` for engines. After a lost connection, connect again: the
  stream begins with a snapshot.
- Tell errors apart by their `code`, not by the text. Errors come as `application/problem+json`.
- Send an `Idempotency-Key` and repeat with the same one after a lost answer.

Develop against the [mock station](../apps/station/crates/verso-mock/README.md): it is the station's own code with
made-up work.

## Clients

A client keeps an address, the station's fingerprint and a token, and no state of the jobs. Verso Deck and the `verso`
command share one file for this, `~/.config/verso/config.json`.

Everything Deck does for other programs, such as the proxy for local agents, is an *integration*: off by default,
separate from the rest, and turning it off removes what it wrote. See [Verso Deck](deck.md#agents-and-other-apps).

## Known exceptions

Places where the code does not follow the principles yet:

- **ComfyUI is built in.** Running a workflow is part of the station and not a package, because packages have no
  long-running part of their own.
- **The station reads the sensors itself**, and only on Linux: AMD GPUs through `amdgpu`, NVIDIA GPUs through
  `nvidia-smi`, the processor's power through Intel RAPL. A missing sensor is shown as missing. The better place is the driver.
- **`/v1` may carry extras of llama.cpp**, such as `timings`. Clients may show them but must work without them.

## Where it is in the code

| Topic | File in `apps/station/crates/verso-station/src` |
|---|---|
| Routes and permissions | `http.rs`; the types are in `crates/verso-api` |
| The database | `db.rs`; what is kept and how long: `history.rs` |
| Which job goes next | `schedule.rs`, a decision without input or output; carried out by `executor.rs` |
| The sandbox | `isolation.rs` |
| Pipelines | `pipeline.rs`, `draft.rs`, `templates.rs` |
| Engines and the driver | `station.rs`, `updates.rs`; the bundled driver is `crates/verso-station-driver` |
| Chat and tools for models | `chat.rs`, `chat_loop.rs`, `documents.rs`, `llm.rs`, `mcp.rs` |
| Network access | `tls.rs` |
| Streams of changes, estimates | `events.rs`, `forecast.rs` |

How to build and check a change: [CONTRIBUTING.md](../CONTRIBUTING.md#build-and-check).
