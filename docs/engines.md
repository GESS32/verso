# Engines

An engine is a program that holds a model: a chat server such as llama.cpp, or ComfyUI for pictures. Engines compete for
the memory of one GPU, so the station runs them in turn and asks you before a job stops one that is running.

- [Use an engine that already runs](#use-an-engine-that-already-runs)
- [Add an engine from a form](#add-an-engine-from-a-form), such as [ComfyUI](#comfyui) or [Strata](#strata), and let the
  station start and stop it
- [The queue](#the-queue): who runs when, and when the station asks you
- [Updates](#updates)
- [Describe your engines](#describe-your-engines) by hand, if no form fits, or write
  [a driver of your own](#a-driver-of-your-own)

## Use an engine that already runs

Name its address in `~/.config/verso/server.env`, `VERSO_CHAT_URL` for chat or `VERSO_COMFYUI_URL` for ComfyUI, and
restart the station. This is enough for chat and tools. You start and stop the engine yourself, and the station cannot
free the GPU for another one.

## Add an engine from a form

To start and stop engines, the station needs its driver, which comes with the package. Turn it on once in
`~/.config/verso/server.env`:

```ini
VERSO_STATION_DRIVER=/usr/bin/verso-station-driver
```

When no job is running, restart the station and add the engine:

```sh
systemctl --user restart verso-station
verso station add                                     # the forms, their fields and defaults
verso station add comfyui folder=~/ComfyUI            # add one
verso station remove comfyui                          # take it off the station
```

| Form | Engine |
|---|---|
| [`comfyui`](#comfyui) | ComfyUI, from its folder or in Docker Compose |
| [`strata`](#strata) | the chat models saved in Strata |
| `llama-cpp` | a GGUF file, run by llama.cpp as a user service |
| `compose` | any Docker Compose project, or one service of it |
| `service` | any user service of systemd |

A form appears only if its program is installed. For a chat engine, also set `VERSO_CHAT_URL` to its address. Adding an
engine starts and downloads nothing, and removing it leaves the program and its models on the disk.

In the API, `GET /api/v1/admin/engine-templates` lists the forms, `POST /api/v1/admin/engines` adds an engine,
`DELETE /api/v1/admin/engines/{id}` removes an added one. All three take the station's local `admin-token`, because a
form names files of the machine. Added engines are kept in `station-engines.json` next to your file, which is never
rewritten; on the same ID, your file wins.

### ComfyUI

Install ComfyUI as [its manual](https://docs.comfy.org/installation/manual_install) says: a `git clone` and a Python
environment with PyTorch for your card. Then:

```sh
verso station add comfyui
```

| Field | Meaning | Default |
|---|---|---|
| `folder` | Where `main.py` is, or the Compose file that runs ComfyUI | `~/ComfyUI`, if it is there |
| `port` | Where it answers | 8188 |
| `python` | The Python it is installed for | `.venv` or `venv` in the folder |
| `options` | Added to `main.py`, such as `--lowvram` | none |

The station finds the address by itself (`VERSO_COMFYUI_URL`, if set, comes first), and the
[tools for pictures](../apps/station/tools/README.md#models) and your own [workflows](tools.md#a-comfyui-workflow) start
ComfyUI when they need it. The models of those tools you download yourself.

- ComfyUI runs as the user service `verso-comfyui`; its log is `journalctl --user -u verso-comfyui`. It keeps working
  while Verso restarts. Variables for it, such as `HSA_OVERRIDE_GFX_VERSION`, go into `~/.config/environment.d/`.
- Stop a ComfyUI you have started by hand first: the station cannot stop that one.
- [Updates](#updates) follow the releases of ComfyUI and need a Git checkout. The station waits until the queue of
  ComfyUI is empty, installs the packages without touching PyTorch, and tries the new version without the GPU. If it does
  not start, or a custom node that worked no longer loads, the old version comes back.
- A `git clone` is often newer than the last release. The station never goes back, so it offers the first release that
  has everything you have. After the update the folder is at the tag of that release; `git switch master` returns to the
  branch.
- A folder where you changed files of ComfyUI itself is not updated. Custom nodes are not updated either; they are yours.
- In Docker Compose the station starts and stops ComfyUI. Its image you update yourself.

### Strata

The form asks only for a name, because the models are the presets you have saved in
[Strata](https://github.com/Niko1221/Strata) itself:

```sh
strata launch --model-path ~/models/my-model.gguf --context 128k --access local --save-preset "Everyday" --no-tui
```

A preset saved later shows up within a minute. The one used last starts by default. The station starts and stops the
model, switches presets, and shows which one runs and how fast it answered.

- The chat of Verso uses the address in `VERSO_CHAT_URL`. A preset on a port other than 8080 says so under its name.
- Strata makes up an API key for a preset that is open to the network. Save it with `--access local` and reach the model
  through Verso, or put the key into a file and name it in `VERSO_CHAT_KEY_FILE`. With a key the station does not show the speed.
- Stopping the engine stops everything that `strata launch` started.
- The station looks for new versions of Strata and installs them [when you say so, or by itself](#updates). Strata checks
  the signature, tests the new engine and keeps the old one if the test fails. A running model is stopped only after the
  download and once its answers have ended; then it starts again with its preset.
- To go back to the previous engine, stop the model and run `strata components rollback`. Turn automatic updates off if
  you want to stay on it.

If you describe engines by hand, the same commands are `verso-station-driver strata ready`, `up`, `preset`, `presets`,
`speed`, `update-check` and `update`, for the fields `ready`, `up`, `preset`, `presets_from`, `speed`, `update_check` and
`update`.

## The queue

Jobs go in three lanes that do not wait for each other:

| Lane | What runs there | At once |
|---|---|---|
| GPU | everything else | 1 |
| Heavy work without the GPU | tools with `"gpu": false` | 1 |
| Light | tools with `"light": true` | up to 4 |

The rest of this section is about the GPU lane.

**The running engine goes first.** A job whose tool needs an engine starts only while that engine runs, and jobs of
other tools pass it. So the jobs of one engine are done together, and the station switches less often.

**The station asks before a job stops an engine.** When nothing is left for the running engine, the oldest waiting job
is next. If the GPU is free, the station starts the engine it needs. If another engine would have to stop, the job waits
with `engine_switch_needed` until you agree. You can agree

- when the job is created: `--allow-engine-switch` in the CLI, `"allow_engine_switch": true` in the API;
- later, for a job that waits: `verso runs allow-engine-switch RUN_ID`, or the button in a client. For a batch or a pipeline
  use the same command under `verso batches` or `verso pipelines`, with its own ID.

Your consent is for the engine, not for one job: other jobs waiting for that engine run too. When the station comes back
to an engine it interrupted, it does not ask again. Consent takes the `station.control` permission. MCP has no tool for
it, but an agent that may run commands can run `verso` with your permissions.

**No engine waits forever.** Jobs of the running engine pass others for 60 minutes at most (`VERSO_ENGINE_TURN_MINUTES`; `0`
removes the limit). Then the station switches to the oldest job with consent and comes back for the jobs it left. It
stops only engines the queue started or that ran at the moment of the switch: if you have started something yourself
since, the jobs wait for you.

**Chat comes back** only where that was asked for: when consent was given from the chat, or a pipeline has
`"return_chat": true`. Then the station starts the same chat model with the same preset once the heavy work is done.

`wait_reason` tells why a job waits:

| Value | Meaning |
|---|---|
| `engine_starting` | its engine is starting now |
| `executor_busy` | other jobs are ahead |
| `engine_switch_needed` | the start would stop other work, and there is no consent |
| `station_busy` | the driver says the station must not be changed now |
| `engine_unavailable` | there is no such engine, it failed to start, or it does not answer |
| `resource_busy` | the tool itself said it is busy; it is tried again |
| `retrying` | a pipeline step waits to be tried again after a passing failure |

### How long it will take

Unfinished jobs, batches and pipelines have an `estimate`: `seconds` of work, `starts_at` and `finishes_at`. It comes
from the station's own history: the median of up to 20 successful runs of the tool with the most similar settings, scaled
by the size of the files when that explains the time. `at_least` marks an estimate that can only grow, for example
because a tool has never run here. A `finishes_at` in the past means "longer than usual".

## Updates

```sh
verso station status                      # names the new versions that were found
verso station update ENGINE --check       # look for one now
verso station update ENGINE               # install it; a running engine needs --yes
verso station auto-update on              # let the station do it by itself, once it is idle
```

Automatic updates are off until you turn them on, on the station itself. They wait until nothing is queued or running, and
a running engine is restarted only after 30 minutes without chat. A program that talks to the engine directly, past Verso,
is not seen: its next request may meet a restart.

[ComfyUI](#comfyui) and [Strata](#strata) come with their updates. An engine you describe yourself is updated if it has these two commands:

- `update_check` prints `{"current", "available", "detail"}`; `available` is `null` when there is nothing newer.
- `update` installs what was found. `VERSO_ENGINE_RUNNING` is `1` if the engine was running, `VERSO_PRESET` names its
  preset; then the command must start it again itself. Exit code 3 is a refusal, its reason is the last line.

The rest of the policy is in `GET` and `PATCH /api/v1/admin/updates`, with the local `admin-token`:

| Field | Meaning | Default |
|---|---|---|
| `check_hours` | How often to look; `0` — only on request | 6 |
| `auto` | Install what was found | off |
| `idle_minutes` | How long the chat must be silent before a running engine is restarted | 30 |
| `manual` | Engines that are only updated by hand | none |

An update that failed is not tried again before the next check. In the API an update by hand is
`POST /api/v1/station/engines/{id}/update-check` and `…/update`.

## Describe your engines

If no form fits, [turn the driver on](#add-an-engine-from-a-form) and describe the engines in
`~/.config/verso/station.json` (`VERSO_STATION_CONFIG` names another file). In this example the chat model is llama.cpp in
a user service, pictures are ComfyUI in Docker Compose, and your own script switches the modes of the computer:

```json
{
  "engines": [
    {"engine_id": "llm", "title": "llama.cpp", "kind": "chat", "ready": "http://127.0.0.1:8080/v1/models",
     "up": ["systemctl", "--user", "is-active", "-q", "llama@*"],
     "start": ["systemctl", "--user", "start", "llama@{preset}"], "stop": ["systemctl", "--user", "stop", "llama@*"],
     "presets": [{"preset_id": "small-32k", "title": "Small 32k", "detail": "context 32k"},
                 {"preset_id": "large-128k", "title": "Large 128k", "requires_mode": "mode.server"}]},
    {"engine_id": "comfyui", "title": "ComfyUI", "kind": "images", "ready": "http://127.0.0.1:8188/system_stats",
     "up": ["sh", "-c", "docker inspect -f '{{.State.Running}}' comfyui | grep -q true"],
     "start": ["docker", "compose", "--project-directory", "/srv/comfyui", "up", "-d"],
     "stop": ["docker", "compose", "--project-directory", "/srv/comfyui", "stop"], "start_timeout_seconds": 180}
  ],
  "groups": [{"group_id": "mode", "title": "Mode"}],
  "actions": [
    {"action_id": "mode.server", "title": "Server mode", "group": "mode", "run": ["/usr/local/bin/my-mode", "server"],
     "active": ["sh", "-c", "! systemctl is-active -q display-manager"], "detail": "All the GPU for the models",
     "confirm": "the desktop closes with its windows"},
    {"action_id": "mode.desktop", "title": "Desktop", "group": "mode", "run": ["/usr/local/bin/my-mode", "desktop"],
     "active": ["systemctl", "is-active", "-q", "display-manager"]}
  ],
  "busy": ["/usr/local/bin/my-queue-reason"]
}
```

Check the file before you use it. The check names every mistake at once and starts nothing:

```sh
verso-station-driver check station.json
```

It looks for programs in your own `PATH`; a service may have a shorter one.

### Fields of an engine

| Field | Meaning |
|---|---|
| `kind` | What the engine is for: `chat`, `images`, `3d`, `upscale`, `video`, `voice`, `transcribe`, `music`, `embeddings`, `other`. Tools find an engine by this word. ComfyUI is always `images`, even with video models; an embeddings server is not `chat` |
| `ready` | An `http://` address that answers 2xx when the engine is ready, or a command that exits with 0 |
| `up` | A command that exits with 0 while the engine's process exists. With `ready` it tells starting from stopped; without `ready` it alone decides |
| `start`, `stop` | Commands. In `start`, `{preset}` becomes the preset's ID; the preset's `env` and `VERSO_PRESET` are in the environment. The start waits for `ready` up to `start_timeout_seconds` (300) |
| `presets` | `preset_id`, `title`, `titles`, `detail`, `env`, and `requires_mode`: the action without which the preset does not start |
| `presets_from` | A command that prints `presets` as a JSON list, for an engine that keeps them itself. Used when `presets` is empty; the answer is kept for a minute, and a start asks again |
| `gpu` | `true` by default: the engine takes the GPU. Starting it stops the other such engines, only with consent, and waits up to a minute until less than 20% of the video memory is taken |
| `stop_confirm`, `stop_confirms` | What stopping the engine would break, and the same in other languages. Clients show this text before they stop it |
| `preset`, `speed` | Optional commands that print the ID of the running preset and a JSON object about the last answer (`tokens_per_second`, `tokens`, …) |
| `match` | Parts of a command line: a process that has one belongs to this engine in `verso load` |
| `ports` | TCP ports the engine answers on, so that `verso load` can show who uses it around Verso. By default the port of `ready` |
| `update_check`, `update` | See [Updates](#updates) |

### Fields of an action

`run`; `group` and `active` for actions that exclude each other, such as modes (`active` exits with 0 while the mode is
on); `detail` — what it does; `confirm` — the question without whose answer the action is refused; `details` and
`confirms` — the same in other languages, like `titles`; `danger` — it cannot be undone from a client, such as powering
off; `stop_engines` — stop the engines first. The names of the groups are in `groups` (`group_id`, `title`, `titles`).

`busy` is a command that prints why the station must refuse any change now; it prints nothing when it need not.

### Worth knowing

- Commands run without a shell. For a pipe, write `["sh", "-c", "…"]`. A leading `~/` is your home directory, and
  `verso-station-driver` is the driver itself, wherever it is installed.
- An engine must not stay in the process group of the Verso service, or restarting Verso stops it. Services of systemd,
  Docker and `systemd-run --user --scope` take care of that.
- While none of your GPU engines runs, the driver also looks for other programs that hold the GPU. The station shows
  them and never stops them. `"gpu_others": false` turns this off.
- The chat of Verso uses the one address in `VERSO_CHAT_URL`, whichever chat engine runs. Give all of them the same port.

## A driver of your own

A driver is any program that answers these commands. `VERSO_STATION_DRIVER` names it. It runs outside the sandbox, so it
can only be set on the machine itself, never through the API. Without a driver, requests to start or stop an engine
answer `503 station_control_unavailable`.

| Command | What it does |
|---|---|
| `status` | Prints a JSON object, see below |
| `load` | Prints `{"processes": […], "other_clients": […]}`: the busiest processes (`pid`, `name`, `cpu_percent`, `memory_bytes`, `vram_bytes`, `engine_id`, `client_of`) and connections to the engines from elsewhere (`address`, `engine_id`, `connections`), or `null` |
| `start ENGINE [--preset P] [--yes]` | Starts an engine or changes its preset |
| `stop ENGINE [--yes]` | Stops an engine and frees its memory |
| `action ACTION [--yes]` | Runs an action |
| `update-check ENGINE`, `update ENGINE [--yes]` | Looks for a new version, installs it |
| `engine-templates`, `engine-add TEMPLATE VALUES`, `engine-remove ENGINE` | Optional: [forms](#add-an-engine-from-a-form) |

`status` has

- `engines`: `engine_id`, `title`, `kind`, `state` (`running`, `starting`, `stopped`), `preset`, `presets`, `detail`,
  `stop_confirm`, `speed`, `update`;
- `actions`: `action_id`, `title`, `detail`, `confirm`, `danger`, `group`, `active`;
- `groups`, `gpu_others`, and `busy`: why the station refuses changes now, or `null`.

Titles, details and questions are in English. `titles`, `details`, `confirms` and `stop_confirms` hold other languages
by their code; the station sends each client its own.

| Exit code | Meaning |
|---|---|
| 0 | done |
| 3 | refused: it would stop other work and `--yes` is missing, or the station is busy. The reason is the last line of stderr |
| 4 | no such engine, preset or action |
| other | a failure |

The station passes `--yes` only with consent. It runs one change at a time and finishes it even if the
client is gone. `status` has 20 seconds, a change 15 minutes. `status` is called at most every two seconds
(`VERSO_STATION_POLL_MS`). A small example is in [`dev/station.sh`](../apps/station/dev/station.sh).
