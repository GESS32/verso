# The mock station

A station for developing and testing clients without a GPU, engines or real jobs. The routes, checks, errors and
database are the code of the real station; only the work is made up. A job goes through the same states, but no program
runs.

Use it to test requests, permissions and how your client copes with failures. Pairing over HTTPS, how programs run, how
engines change and what happens after a restart can only be tested on a real station.

## Start

Only Docker is needed. The first start builds the project.

```sh
apps/station/dev/mock-server.sh                    # http://127.0.0.1:8792
apps/station/dev/mock-server.sh --scenario busy
PORT=8800 apps/station/dev/mock-server.sh          # another port
```

To reach it from a phone, add `HOST=0.0.0.0`. **Everybody knows the tokens below, and the routes under `/_mock` need
none**, so do that only in a network you trust.

| Token | Who |
|---|---|
| `mock-token` | a device with the role `client` |
| `mock-admin-token` | the administrator, with every permission |

The state is lost when the mock stops.

| Option | Meaning |
|---|---|
| `--scenario NAME` | The state at the start, see below |
| `--run-seconds N` | How long an ordinary job takes; 3 by default |
| `--pure-openai` | The chat engine answers without the extensions of llama.cpp |
| `--chat-tools off` | The chat engine cannot call tools |
| `--update-available VERSION` | The station tells that this version of it is out and “installs” it when asked |
| `--no-one-step` | It cannot install that version by itself: the administrator did not allow it |
| `--quiet` | Do not print requests |

## Scenarios

| Scenario | What is there |
|---|---|
| `default` | A history with every outcome: `run_demo_audio`, `run_demo_words`, `run_demo_failed`, `run_demo_cancelled`, `run_demo_interrupted`; a batch that partly failed, `bat_demo_partial`; a draft, `bat_demo_draft` |
| `busy` | A still picture for screenshots: one job at 40 %, and a queue behind it. Nothing moves, so new jobs wait forever |
| `empty` | No jobs and no batches |

## Tools

`verso/extract-audio`, `verso/web-search`, `verso/web-read` and `example/text-stats` come from their real manifests. The
search returns six made-up results and the reader a made-up page; an address on `blocked.example` is refused with
`access_denied`. The mock adds tools of its own:

| Tool | What it is for |
|---|---|
| `mock/all-fields` | A form with every type of field |
| `mock/slow` | Runs for a minute: progress, cancelling, reconnecting |
| `mock/draw` | Needs the engine `images`: while chat holds the GPU, the job waits for consent |
| `mock/fail` | Always fails |
| `mock/unavailable` | Is unavailable and says why |

Any job with a file whose name begins with `broken` fails as well.

## Pairing and permissions

Pairing works as on a real station, but without HTTPS: `POST /api/v1/admin/pairings` with the administrator's token
makes a code, `POST /api/v1/pairings/redeem` exchanges it. A code with `"permissions": […]` gives only those, so you can
check that a client hides what its device may not do. `GET /api/v1/me` shows the permissions of a token.

## Chat

`/v1` leads through the station's real proxy to a made-up engine with two models, `mock-vision` and `mock-text`. It
answers with the same text, word by word with pauses, so there is time to press Stop. `/v1/messages` and
`/v1/responses` answer in their own formats, without tools.

By default the engine adds fields that llama.cpp has and others may not: `context_length`, `architecture`, `timings`,
`reasoning_content`, and `usage` in a stream that did not ask for it. Test your client with `--pure-openai` too: it must
not depend on them.

**Tools in chat.** When a request to `/v1/chat/completions` has tools, the engine calls one that the last message of the
user names, or chooses by a keyword:

| In the message | Tool |
|---|---|
| `search`, `find` | `web_search` |
| an address `http(s)://…` | `web_read` |
| `station` | `station_status` |
| `runs` | `my_runs` |
| `pipeline` | `draft_pipeline`, always with the same draft of two steps |
| `use draw_picture` | `mock/draw`: the answer ends with `consent_needed` |

So you can test the [tools of the station's chat](../../../../docs/tools.md#in-the-stations-chat) as well as tools of
your own client.

The journals of requests, load and engine switches have demo entries and record what you do.

## Control it from tests

The routes under `/_mock` need no token. A real station does not have them.

```sh
M=http://127.0.0.1:8792/_mock
curl -X POST $M/reset -d '{"scenario": "busy"}'      # start again
curl $M/requests                                     # what the client sent, with its idempotency keys
curl -X PATCH $M/runs/run_demo_audio -d '{"status": "hibernating"}'         # replace any field of a job
curl -X PATCH $M/batches/bat_demo_partial -d '{"status": "hibernating"}'    # or of a batch
curl -X POST $M/faults -d '{"route": "POST /api/v1/runs", "drop": "after"}'
curl -X DELETE $M/faults
```

An unknown status such as `hibernating` shows whether the client survives a newer station. `reset` also drops pairing
codes and the lock after wrong ones.

A fault has a `route`, the method and the path, where `*` stands for anything. It happens `times` times, once by
default:

| Field | What happens |
|---|---|
| `status`, `code`, `detail` | The mock answers with this error |
| `delay` | It waits this many seconds first |
| `"drop": "before"` | The connection breaks before the request is carried out |
| `"drop": "after"` | The request is carried out, and then the connection breaks. A repeat with the same idempotency key must not create a second job |
| `"truncate": true` | Only half of a result file is sent |

## Change the mock

A new route or field of `/api/v1` appears here by itself. By hand change only what the station does not have:

| File | What it holds |
|---|---|
| `src/simulate.rs` | The course and the results of jobs |
| `src/scenario.rs` | The states at the start. It writes into the tables, so change it together with the database schema |
| `src/chat.rs` | The made-up chat engine |
| `src/station.rs` | The made-up engines and load |
| `src/control.rs` | The routes under `/_mock` |

`apps/station/dev/run.sh dev/check.sh quick mock` checks the mock with the real `verso` command.
