# Verso Station and Verso CLI

**Verso Station** queues jobs, starts and stops engines and runs tools on Ubuntu 24.04 or newer. **Verso CLI** is the
`verso` command: use it on the same computer or on another device. Both are written in Rust.

- Give a file or a text to a tool: from the terminal, an app, an agent or a script
- Let several engines take turns on one GPU
- Follow the jobs, resume a pipeline that failed, download the results
- Reach local models over the OpenAI-compatible API
- Write tools of your own, which run in a sandbox

To install and use them, start with the [Quickstart](../../docs/quickstart.md). The rest of this page is for work on the
code; how to send a change is in [CONTRIBUTING.md](../../CONTRIBUTING.md).

## What is where

| Part | What it is |
|---|---|
| `crates/verso-station` | HTTP API, SQLite, the queue and the tool sandbox; also a library shared with the mock |
| `crates/verso` | Verso CLI, the `verso` command |
| `crates/verso-api` | types of `/api/v1` and of the tool manifest, shared by the station and its clients |
| `crates/verso-station-driver` | starts and stops the chat model, ComfyUI and other engines |
| `crates/verso-web-read` | reads a web page for a model |
| `crates/verso-mock` | the station with made-up runs, for developing clients |
| `desktop` | the [window](../../docs/window.md) of the station, for Ubuntu 26.04 or newer |
| `tools`, `examples` | official tool packages and examples of your own |

The contract is in [`shared/api`](../../shared/api): the OpenAPI description and the JSON Schema of `verso.json`.
Both are generated from the types in `verso-api`; a test fails when they differ.

## Develop

You need Docker: Rust, FFmpeg and the sandbox tools stay in a container.

```sh
apps/station/dev/run.sh dev/check.sh quick          # format, clippy, unit tests
apps/station/dev/run.sh dev/check.sh quick station  # and the end-to-end scenarios you name
apps/station/dev/run.sh                             # everything, before a pull request
apps/station/dev/mock-server.sh                     # a mock station on http://127.0.0.1:8792
apps/station/dev/run.sh dev/deb.sh                  # the Ubuntu package, into apps/station/deb/
apps/station/dev/deb-check.sh                       # install that package on a clean Ubuntu and run a tool
apps/station/dev/kernel-check.sh                    # the same in a virtual machine, under Ubuntu's own kernel
apps/station/desktop/dev/check.sh                   # the window, on a screen nobody sees
```
