# Verso: rules for working on the code

For coding agents and people alike. How to send a change is in [CONTRIBUTING.md](CONTRIBUTING.md); this page is about the
code itself.

Verso runs AI and media jobs on your own hardware, the **station**. Use the `verso` command or an agent on that computer
itself, or connect from another device. No text may suggest that a second device is needed.

## What is where

| Folder | What it is |
|---|---|
| `apps/station/crates/verso-station` | the station: HTTP API, SQLite, the queue, the sandbox |
| `apps/station/crates/verso` | Verso CLI, the `verso` command |
| `apps/station/crates/verso-api` | types of the API and the tool manifest, shared by all |
| `apps/station/crates/verso-station-driver` | starts and stops engines described in a file |
| `apps/station/crates/verso-mock` | the station with made-up runs, for developing clients |
| `apps/station/tools`, `apps/station/examples` | official tool packages and examples |
| `apps/station/desktop` | the window of the station (Python, GTK 4, libadwaita), a package of its own for Ubuntu 26.04 or newer |
| `apps/station/dev` | the build, the checks and the end-to-end scenarios |
| `apps/deck/macos` | Verso Deck, the client in the Mac's menu bar (Swift, without Xcode); the version is in `apps/deck/VERSION` |
| `shared/api` | the contract: `openapi.json` and `manifest.schema.json` |
| `shared/swift`, `shared/design` | code and design used by more than one product |
| `skills` | skills for the agents of Verso's users, not for work on this repository |
| `docs` | documentation for users |

## Principles

- **The station knows no particular machine.** No paths, host names, models or commands of one computer in its code.
  Those belong to its settings, to a tool package or to the station driver.
- **A new ability is a tool, not a change of the station.** Clients build their interface from what the station
  announces and show new tools without an update.
- **Parts meet only at public contracts:** the REST API, the tool manifest and the OpenAI-compatible `/v1`. Test a client
  with the mock first, and say what still needs a real station.
- **A job does not stop a running engine without consent.** A command that would do it refuses with exit code 3.
- **Integrations of a client with other programs are off by default**, and turning one off takes back what it wrote.
- **Code for one system** goes behind `cfg` and says clearly what is missing on the others.

## Checks

| After a change in | Run |
|---|---|
| `apps/station` | `apps/station/dev/run.sh dev/check.sh quick`, with the names of the scenarios it touches: `core`, `mock`, `lan`, `chat`, `comfyui`, `pipelines`, `station`, `trust`, `isolation`, `tools` |
| `apps/station`, before a pull request | `apps/station/dev/run.sh` |
| types in `verso-api` | the same; if a test says that a file in `shared/api` differs, it also names the command that updates it |
| the Ubuntu package | `apps/station/dev/run.sh dev/deb.sh`, then `apps/station/dev/package-check.sh`: a clean install, the service and upgrades; for the sandbox under Ubuntu's own kernel `apps/station/dev/kernel-check.sh` |
| `apps/station/desktop` | `apps/station/desktop/dev/check.sh`, or the names of single tests after it; its package: `apps/station/desktop/dev/deb.sh`, then `apps/station/desktop/dev/deb-check.sh`, also with `ubuntu:24.04`, where it has to explain itself |
| `apps/deck/macos` | `apps/deck/macos/build-app.sh --check`; for its client also `apps/deck/macos/dev/verso-check.sh` |
| dependencies of `apps/station` | `apps/station/dev/run.sh cargo deny --locked check` |
| `apps/station/packaging/apt` | after building the package, `apps/station/packaging/apt/test.sh` |
| documents, workflows, shell scripts | `.github/scripts/check.sh` |
| `shared/swift`, `shared/design` | the checks of every product that uses them |

- Rust, FFmpeg and the sandbox stay in Docker. Do not install them on the system for this repository.
- `apps/deck/macos/build-app.sh` without options installs Deck and restarts the running one. To build only, use `--out DIR`.
- Say what you ran and what you did not. A mock is not a station.

## Do not touch what belongs to the user

The machine you work on may be someone's station. Without asking, do not

- stop engines or jobs, or pass `--yes` or `--allow-engine-switch`;
- read or print tokens and keys: `~/.config/verso`, `~/.local/share/verso`;
- use `--tool-isolation off` or `--tool-trust` to get past an error of the sandbox;
- download models or install packages on the system.

For trying things out there is `apps/station/dev/mock-server.sh`.

## Style

- Code, comments and all output are in English. Other languages live only in the files of translations; a line of test
  data in another language carries the mark `cyrillic-ok`.
- Comments say why, not what. Names say what.
- The computer with the GPU is "the station" in every text a user sees.
- Files, commands and options go in backticks, dates are written 2026-01-31.
- One topic, one document; others link to it. Documentation changes together with the behavior.
- Early versions carry no code for moving from older ones, unless an issue asks for it.
- Commits do not name the tools that helped to write them; `Co-authored-by` is for people.
