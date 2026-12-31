# Verso CLI

Use `verso` to run a tool, ask a local model or see what keeps your GPU busy. The Ubuntu package includes it, and on the
station itself it works without pairing.

```sh
verso status       # the station, its version and queue
verso tools list   # the tools you can run
verso runs list    # earlier jobs
```

- New station? [Run your first job](quickstart.md#first-job); until then the list of tools is empty.
- Using another computer? [Install the command](#install) and [connect](#connect).

This page shows how the commands fit together. `verso COMMAND --help` describes every option. Commands and the API call a
job a *run*.

## Install

| Where | How |
|---|---|
| The station | It comes with the `verso-station` package |
| Mac | `brew install gess32/tap/verso` |
| Another Ubuntu computer | The same `verso-station` package. The station on it does not run until you enable it |
| Other systems | From source, with Rust, a C compiler and CMake: `cargo install --locked --path apps/station/crates/verso` |

The formula installs the ready command of the release, for both kinds of Mac.

On a Mac with Docker, `apps/station/packaging/macos/verso-cli.sh` builds the command without installing Rust and puts it into `~/bin`. The
command also compiles for Windows, but I have not tested it there.

## Connect

On the station itself there is nothing to set up: `verso` uses the station of this computer until
you choose another one. On a Mac that is already paired in [Verso Deck](deck.md), the command works at once: they share
the connection.

From another computer:

1. On the station, [turn on access from your network](quickstart.md#home-network) and run `verso devices pair laptop`.
2. On the other computer, run the two commands it prints, with a profile name of your choice for `NAME`. Then check that
   connection:

   ```sh
   verso profile add home --url https://192.168.1.10:8443 --fingerprint sha256:…
   verso --profile home auth pair ABCD-EFGH
   verso --profile home status
   ```

3. If you already have another profile, `verso profile use home` makes this one the usual one.

A **profile** is a saved connection. The first one is used by default, except on a computer with a station of its own.
`verso profile use NAME` chooses another usual one, `--profile NAME` or `VERSO_PROFILE` one for a single command. One
station may have several addresses, for example at home and in a private network: repeat `--url`, or let
`verso profile refresh` add the ones the station reports. Do that while an old address still works.
The same command also forgets the addresses of a private network the station no longer lists; the ones you typed by
hand stay.

Profiles are in `~/.config/verso/config.json`, the tokens next to it in files that only you can read. `VERSO_CONFIG`
names another settings file.

If something does not connect, start with `verso doctor`: it checks the addresses, the key, the token and the API.

## Run a tool

```sh
verso tools list                              # what this station can do
verso tools view verso/extract-audio          # the fields of a tool and a ready command
verso run verso/extract-audio video=clip.mp4 -o clip.wav
```

`verso run` uploads the files, waits and downloads the results. It prints the paths of the saved files, or the answer
itself when the tool makes no files.

**Fields** are `NAME=VALUE`. For a file field the value is a path on this computer; for a list of files, repeat the
field. Long texts are easier as JSON: `--input fields.json`, or `--input -` to read it from stdin.

**`-o`** says where the results go:

| Value | Result |
|---|---|
| `-o out` or `-o out/` | A directory, created if missing. Files keep their names; a taken name gets a number: `cat-2.png` |
| `-o clip.wav` | A file with this name, which must not exist yet. A result of another type keeps its own extension |
| nothing | The current directory |

## Long jobs

The job lives on the station, not in your terminal. Ctrl-C or `--timeout` ends only the waiting:

```sh
verso run verso/extract-audio video=film.mp4 -o out --timeout 5m     # exit code 124: still running
verso runs list                                                      # find its ID
verso runs wait RUN_ID
verso runs download RUN_ID --output-dir out
```

To stop the job itself: `verso runs cancel RUN_ID`. `verso runs view RUN_ID` shows its progress and why it waits.

To start a job without waiting, use `runs create`. It prints the ID. Files go in `--file` here, and all other fields in
`--input`:

```sh
RUN=$(verso runs create verso/extract-audio --file video=clip.mp4)
verso runs wait "$RUN"
```

## Many jobs

A **batch** collects jobs and starts them together. The station orders them so that it switches engines less often.

```sh
BATCH=$(verso batches create --name clips)
for f in *.mp4; do verso batches add "$BATCH" verso/extract-audio --file video="$f"; done
verso batches start "$BATCH"
verso batches wait "$BATCH"
verso batches view "$BATCH"      # the jobs and their results
```

A **pipeline** connects jobs, so that one can use the results of another:

```sh
verso pipelines templates                 # ready pipelines of this station
verso pipelines templates ID              # the fields of one and a ready command
verso pipelines run ID video=clip.mp4 -o results
```

The files of each step go into a directory of its name; `--step NAME` downloads only that step. After a failure,
`verso pipelines resume PIPELINE_ID` goes on without repeating the steps that succeeded. For a pipeline of your own, see
[Pipelines](pipelines.md#write-your-own).

## Engines, and stopping other work

```sh
verso station status                      # engines, their presets, and the station's actions
verso station start ENGINE --preset NAME
verso station stop ENGINE
verso station action ACTION
verso station update                      # install its new version, if the station is allowed to
verso station update ENGINE               # install the new version of an engine
verso station add comfyui                 # add an engine installed there; without a name — what can be added
verso station remove ENGINE               # take an added engine off
verso station auto-update on              # let the station update its engines by itself, once it is idle
verso station network                     # the private networks, such as Tailscale; ID on turns one on
```

Engines share one GPU, so starting one may stop another together with its work. `verso` does not do that on its own. It
exits with **code 3**, and you decide:

| Situation | To agree |
|---|---|
| `verso station …` | Repeat it with `--yes` |
| A new job, batch or pipeline | `--allow-engine-switch` |
| One that is already waiting | `verso runs allow-engine-switch RUN_ID`; the same under `batches` and `pipelines` |

A job you did not agree to stays in the queue and starts by itself once its engine runs. If you do not want that, cancel
it. In scripts, and above all in instructions for AI agents, do not add these options by default: they answer for the
person whose work will stop. More in [Engines](engines.md#the-queue).

## Chat

```sh
verso chat "Why does a model need so much memory?"
verso chat - --system "Summarize in three sentences" < notes.txt
verso chat "Is the GPU busy?" --tools station
```

`--tools` lets the model use the station's tools: all groups except `web`, or only those you name. To give the tools to
an agent of your own, see [Coding agents](coding-agents.md).

## Devices and permissions

Every device has its own token and permissions. These commands need an administrator, which you are on the station
itself:

```sh
verso devices pair mac                                       # a code, and a link for Verso Deck
verso devices list
verso devices edit DEVICE_ID --allow station.control
verso devices revoke DEVICE_ID                               # the token stops working, unfinished jobs are cancelled
```

A new device is a `client`: it runs tools, sees and cancels the jobs of all devices, chats and sees the load. `--role admin` also manages tools,
devices and engines. With `--allow` and no `--role`, the device gets only what you list:

| Permission | Allows |
|---|---|
| `tools.run:*`, `tools.run:NAMESPACE/*`, `tools.run:NAMESPACE/NAME` | running all tools, those of one namespace, or one tool |
| `runs.all` | seeing, cancelling and downloading the jobs of all devices, not only its own |
| `chat` | the chat model |
| `stats` | the load and the journals |
| `station.control` | starting and stopping engines, agreeing to a switch, and [updating the station](quickstart.md#update-from-deck-without-a-password) |
| `tools.manage` | installing, removing and setting up tools |
| `tools.trust` | managing tools that run without the sandbox; only the station's own administrator can give it |
| `devices.manage` | adding and revoking devices |
| `tools.deny:PATTERN` | nothing: it takes these tools away, whatever else is allowed |

Revoking a device also revokes the devices it added, and those they added in turn. The answer names them all, and
`verso devices list` shows who added a device. To leave them, use `verso devices revoke DEVICE_ID --keep-added` on the
station itself. `verso devices edit` changes one device: those it added keep their permissions.

For a program that cannot pair, `verso devices add NAME` prints a token, once. On the other side,
`verso auth login --with-token` reads it from stdin, so it does not end up in the shell history.

## Tools of the station

`verso tools install DIR` copies a tool to the station, and `verso tools activate ID` puts its newest version into the
list; `--version` chooses another one. `tools settings` changes its settings and `tools deactivate` hides it.
`tools remove` deletes all its versions and settings after asking you; in a script it needs `--yes`. How to write,
check and sign your own: [Write a tool](tools.md).

## What the station is doing

| Command | Shows |
|---|---|
| `verso status` | The station's version and state, and whether a newer version is out |
| `verso stats` | GPU, memory, temperatures and power now |
| `verso load` | The busiest processes and whose they are |
| `verso perf` | The load over time |
| `verso requests` | Chat requests: who asked, when, and how it went |
| `verso switches` | Starts and stops of engines, and how long they took |

The last three are journals. `--since 24h` and `--until` choose the period, `--limit` the number of entries. When there
are more, the output ends with a value for `--cursor`.

## Scripts

- **Results go to stdout, everything else to stderr.** So `$(…)` and pipes get only IDs, paths or answers.
- **`--json` prints the result as one JSON document.** Do not parse the text output: it is for people and may change.
  `verso api` is different: it passes on whatever the station answered.
- **Check the exit code**, not the text of a message, also when there is a result: `runs wait` prints a failed job and
  exits with 1.
- **Repeat safely.** With `--idempotency-key KEY`, the same command does not start a second job after a lost connection.
  The station remembers a key for at least 24 hours. Use a new key for every new job.

```sh
verso --json runs wait "$RUN" --timeout 30m > run.json
```

| Code | Meaning | What to do |
|---|---|---|
| 0 | Done | |
| 1 | The job failed | Read the message; it often comes from the tool |
| 2 | Wrong arguments, or an unknown ID | Fix the command |
| 3 | A person must decide, or the station is busy | See [Engines, and stopping other work](#engines-and-stopping-other-work) |
| 4 | No access: the token, a permission or the station's key | `verso doctor` |
| 5 | The station did not answer, and the outcome is unknown | Check with `view`, or repeat with the same `--idempotency-key` |
| 124 | `--timeout` passed. A job that the station has accepted continues | `wait` again. A chat answer ends with the command |
| 130, 143 | The command was interrupted or terminated. For a job, the same | `wait` again |

With `--json`, an error is one JSON object on the last line of stderr:

```json
{"error": {"exit_code": 2, "code": "invalid_input", "message": "…"}}
```

For anything without a command of its own, `verso api` sends a request with the profile's address and token:

```sh
verso api 'runs?status=queued'
verso api /v1/chat/completions --input request.json
```

A path without a slash at the start is under `/api/v1`. The whole API is described in
[openapi.json](../shared/api/openapi.json).
