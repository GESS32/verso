# Write a tool

A tool is a folder with a `verso.json` in it. The station runs your program, calls your HTTP service, runs a ComfyUI
workflow or asks the chat model; every client builds a form from the same file. Nothing has to be recompiled.

- [Install an example](#install-an-example) · [The manifest](#the-manifest) · [Settings](#settings) · [Signing](#signing)
- What runs: [a program](#a-program) · [an HTTP service](#an-http-service) ·
  [a question to the chat model](#a-question-to-the-chat-model) · [a ComfyUI workflow](#a-comfyui-workflow)
- [The sandbox](#the-sandbox)
- [Tools for models and agents](#tools-for-models-and-agents) · [Documents in chat](#documents-in-chat)
- To connect tools that you already have, see [Pipelines](pipelines.md)

## Install an example

The word counter in the repository needs Python 3 on the station and no model. **A program runs in
[the sandbox](#the-sandbox); an HTTP service does not.** Install only what you trust.

```sh
git clone https://github.com/GESS32/verso && cd verso
verso tools validate apps/station/examples/text-stats     # checks the folder, needs no station
verso tools install apps/station/examples/text-stats      # copies it to the station; the list of tools does not change yet
verso tools activate example/text-stats                   # now it is in `verso tools list`
verso run example/text-stats text=README.md top=10 -o out
```

Open `out/README-words.csv`: the words and how often each one occurs.

To make a tool of your own, copy the folder, change `id` and `title` in `verso.json` and replace `main.py` with your
program. There are two more examples: [`http-demo`](../apps/station/examples/http-demo) is a service, and
[`comfyui-image`](../apps/station/examples/comfyui-image) a workflow.

On the station itself no profile is needed. From elsewhere the device needs the `tools.manage` permission.

### Versions

An installed version never changes. To update a tool, raise `version`, install and activate it. Jobs already accepted
finish on their own version. If the new version lacks something on this station, activation is refused and the old one
goes on working. To go back, activate the earlier version.

`verso tools installed` lists all versions, `verso tools deactivate ID` takes a tool out of the list, and
`verso tools remove ID` deletes all its versions and its settings, after asking you; finished jobs and their files stay.

## The manifest

The [example](../apps/station/examples/text-stats/verso.json) without its translations:

```json
{
  "schema_version": 1,
  "id": "example/text-stats",
  "version": "1.0.0",
  "title": "Text statistics",
  "summary": "Count words in a text file and save the most frequent ones as CSV",
  "input": [
    {"name": "text", "type": "file", "title": "Text file", "required": true},
    {"name": "top", "type": "integer", "title": "Words in the table", "minimum": 1, "maximum": 1000, "default": 20},
    {"name": "ignore_case", "type": "boolean", "title": "Ignore case", "default": true}
  ],
  "output": {"description": "Word frequency table", "media_types": ["text/csv"]},
  "timeout_seconds": 600,
  "executor": {
    "type": "process",
    "command": "python3",
    "args": ["{package}/main.py", "--top={input.top}", {"if": "ignore_case", "args": ["--ignore-case"]},
             "{input.text}", "{output}/{input.text.stem}-words.csv"]
  }
}
```

An unknown field is an error, so a typo does not go unnoticed. The
[JSON Schema](../shared/api/manifest.schema.json) gives an editor hints and checks: name it in `"$schema"`. The Ubuntu
package has it too, in `/usr/share/doc/verso-station/`. The schema checks the shape only; the final word is
`verso tools validate`.

| Field | Meaning |
|---|---|
| `$schema` | A path or address of the schema for your editor. The station does not read it |
| `schema_version` | `1` |
| `id` | `author/tool`: lowercase Latin letters, digits, hyphens |
| `version` | A semantic version, `1.0.0` |
| `title`, `summary` | For the list of tools, in English |
| `titles`, `summaries` | The same in other languages: `{"de": "Wörter zählen"}`, the codes in lower case. `zh` serves both `zh-Hans` and `zh-CN`. The station answers in the language of the client |
| `platforms` | `linux`, `macos`, `windows`; any if left out |
| `min_server_version` | The oldest station it works with |
| `input` | The fields of the form, see below. Their order is kept |
| `output` | `description` and `media_types` say what the user gets; `result` names the fields of the structured result. A [draft pipeline](pipelines.md#a-draft) can refer only to those |
| `timeout_seconds` | The time limit; none if left out |
| `engine` | The [engine](engines.md) the tool cannot work without: its `engine_id`, or a kind such as `chat`, so that the package does not depend on names. The station starts it before the job. A ComfyUI workflow waits for `images` and a chat question for `chat` without this field |
| `light` | A quick tool, such as a web search: it does not wait behind long jobs. Only a program or an HTTP service, without `engine` and with `timeout_seconds` of 300 or less. The sandbox gives it no GPU |
| `gpu` | `false` for heavy work without the GPU, such as video editing on the processor: it runs next to the GPU's jobs. `"{setting.NAME}"` lets a setting decide. `true` by default |
| `llm` | Offers the tool to models, see [Tools for models and agents](#tools-for-models-and-agents) |
| `settings` | What differs from machine to machine, see [Settings](#settings) |
| `executor` | What to run |

### Input fields

`name` and `type`, and if you like `title`, `description`, `required`, `default`, with `titles` and `descriptions` for
other languages.

| Type | Also |
|---|---|
| `string` | `enum`; names for its values in the form: `"enum_titles": {"day": {"en": "Day", "de": "Tag"}}` |
| `integer`, `number` | `minimum`, `maximum` |
| `boolean` | |
| `file` | |
| `files` | several files in order; `minimum` and `maximum` say how many, 1 to 100 by default |

## A program

`"type": "process"`. `command` is the name of a program in `PATH`, or `{package}/file`, which must be executable.
`requires` in the `executor` names other programs it needs: if one is missing, the list of tools says which. There is no
shell; every element of `args` is exactly one argument.

| In the arguments | Becomes |
|---|---|
| `{input.field}` | the value; for a file, its path |
| `{input.field}` of type `files` | the paths, each an argument of its own; only as a whole element |
| `{input.field.stem}` | the file's original name without its extension |
| `{output}` | the directory for the results |
| `{package}` | the tool's folder |
| `{setting.name}` | the value of a [setting](#settings) |
| `{{`, `}}` | the braces themselves |

An optional field without a default goes under a condition: `{"if": "seed", "args": ["--seed={input.seed}"]}` applies
when the field is given and is not `false`, and with `"equals": "mp3"` when it has that value. Pass a user's text as
`--name={input.name}`: then a value that begins with `-` cannot become another option.

What the program does:

- **Files.** Put them into `{output}`. Every file at its top level is a result, up to 200.
- **Progress and data**, if you like: lines of JSON on stdout, up to 1 MB each. Everything else there is ignored.

  ```json
  {"verso": "progress", "value": 0.4, "message": "counting"}
  {"verso": "result", "value": {"words": 1200}}
  ```
- **Failure.** Exit with a code other than 0. The user sees the last 2 KB of stderr.
- **Busy.** Exit with the `busy_exit_code` of the `executor`, for example when something else holds a device. The job
  goes back to the queue and is tried again in 30 seconds; jobs of other tools pass it.
- **Cancelling.** The program and its children get SIGTERM, and SIGKILL five seconds later.

The same request comes on stdin as one JSON object: `run_id`, `tool_id`, `tool_version`, `pipeline_id`, `input`, `files`
(the `path` and `name` of each) and `output_dir`. You need not read it.

### The sandbox

A program can read the system directories, its own package and its input files. It can write to `{output}` and to a
working directory that is deleted afterwards; `HOME` and `TMPDIR` point there. It cannot write to `/tmp` or see your home
directory, other programs or the station's own files.

| It needs | How |
|---|---|
| Internet | `"network": true` in the `executor`. It gets the internet and the home network, but no services on the station's loopback. `verso tools install` warns about it |
| Models outside the package | The administrator opens a directory for reading, for every tool in the sandbox: `VERSO_TOOL_READ=/mnt/models` |
| A cache that stays | The administrator opens it for writing: `VERSO_TOOL_WRITE=/mnt/cache` |
| The GPU | It is there, except for tools with `light` or `"gpu": false`. Tested with AMD and ROCm; NVIDIA is not tested yet |
| Environment variables | Only `PATH`, the language, the time zone and those of the GPU are passed |

Memory, processor time and the number of processes are not limited unless the administrator sets `VERSO_TOOL_MEMORY`,
`VERSO_TOOL_CPU` and `VERSO_TOOL_TASKS`. Video memory cannot be limited.

`VERSO_TOOL_TRUST=ID` runs a tool without the sandbox. It is meant for the administrator's own scripts, not as a way
around an error.

Put these variables into `~/.config/verso/server.env`, with commas between several directories or tools, and restart the
station: `systemctl --user restart verso-station`.

## An HTTP service

`"type": "http"`. The station sends the input to `url`, with the job's ID in `X-Verso-Run-Id`. `encoding` says how:
`json` (the default) and `form` are a `POST`, `query` is a `GET` with the fields added to the address. An
`application/json` answer of up to 1 MB becomes the result, any other is saved as `filename`. A status other than 2xx is
a failure; redirects are not followed.

The request comes from the station itself, outside the sandbox, and can reach any address, its loopback included. That
is why installing and activating such a tool takes the `tools.trust` permission.

Cancelling closes the connection; stopping the work is up to the service. Input files and secret settings are not
supported here yet.

## A question to the chat model

```json
"executor": {"type": "chat", "prompt": "prompt", "files": ["file", "image"], "system": "system", "json": "json"}
```

One request to the station's chat engine; no program is needed. Each value names an input field: `prompt` and `system`
are texts, `files` go along with the question, and when the boolean `json` is `true`, the answer must be a JSON object
whose fields become the result. `max_tokens` limits the answer together with its reasoning, 16384 by default.

The result is `answer.txt` and `result.answer`. Pictures go as pictures and text files as text, up to 1 MB. PDF and DOCX
are read by the station if [it can](#documents-in-chat). The limits are 32 MB for a file and 64 MB for all of them.
Example: [`tools/ask`](../apps/station/tools/ask/verso.json).

## A ComfyUI workflow

```json
"executor": {"type": "comfyui", "workflow": "workflow.json",
             "inputs": {"prompt": "5.text", "photo": "12.image"}, "random": ["8.seed"]}
```

`workflow` is a file of the package in ComfyUI's API format: **Export (API)** in ComfyUI. `inputs` puts a field into an
input of a node, written `node.input`; a file is uploaded as a picture. `random` lists inputs that get a random number
when no field sets them, usually the seed: without it the same words give the same picture. `settings` works like
`inputs`, usually for the names of model files. The results are
all files the nodes save: pictures, video, sound, models. Previews are left out.

The station knows the address if [ComfyUI is its engine](engines.md#comfyui), or from `VERSO_COMFYUI_URL`. While ComfyUI is
off, the job waits, or the station [starts it](engines.md). Cancelling a job also takes it out of ComfyUI.

## Settings

What differs from machine to machine: the name of a model file, a path, a number of threads. They are declared in
`settings` like input fields, with one more type, `path`: an absolute path on the station. Each has a `default` or
`"required": true`. Clients do not see them.

```sh
verso tools settings verso/transcribe                                    # the values, and what is missing
verso tools settings verso/transcribe model=/models/ggml-large-v3-turbo.bin threads=8
verso tools settings verso/transcribe --reset threads                    # back to the default
```

Values belong to the tool's `id` and survive updates. They are checked against the newest installed version, so a new
required setting can be filled in before `activate`. A path must exist and, for a tool in the sandbox, lie inside a
directory of `VERSO_TOOL_READ`.

## Signing

A signature proves that a new version comes from the same author. The first signed package ties its key to the namespace,
the part of the ID before the slash. From then on the station takes only packages of that author signed with that key.

```sh
verso tools keygen --output ~/.config/verso/author.key       # once; keep it to yourself
verso tools sign ./my-tool --key ~/.config/verso/author.key  # after every change: writes verso.sig
verso tools validate ./my-tool                               # shows the key, or that the signature is out of date
```

A lost key cannot be restored, and a tied key cannot be replaced yet: new versions would need another namespace. Keep a
backup.

## Tools for models and agents

A tool with an `llm` section is offered to models in two places: to agents through MCP at `POST /mcp`, and in the
station's own chat at `/v1`.

```json
"llm": {
  "name": "web_search",
  "group": "web",
  "description": "Search the internet. Returns the top 5 results ...",
  "result": {"keep": ["results"], "limit": 5, "item_keys": ["title", "url", "content"], "max_chars": 600}
}
```

| Field | Meaning |
|---|---|
| `name` | The name for the model: lowercase Latin letters, digits, `_` |
| `description` | For the model, in English, up to 400 characters: what it does, when to call it, what comes back |
| `group` | What a client turns on and off as one, such as `web` or `images`. `station` belongs to the station's own tools |
| `group_title`, `group_titles` | The name of a group of your own, for people |
| `confirm`, `confirms` | A question a client asks before it turns the group on |
| `default` | Whether models see the tool right after installation; `true` if left out |
| `omit` | Optional inputs the model is not told about; they stay in the form |
| `result` | How to shorten the result: the keys to `keep`, the first `limit` items of lists, the `item_keys` of their objects, texts up to `max_chars` |

The administrator decides what models see: `verso tools llm ID --hide`, `--show` or `--reset`.
How to connect an agent and choose its tools: [Coding agents](coding-agents.md).

### What a call looks like

- **Files.** A model passes a file as `{"artifact_id": "…"}`, a file of an earlier result, or `{"upload_id": "…"}`. A
  result lists its `files` with their IDs; the contents are not sent to the model. The built-in `read_file` reads text
  files in portions. Through `verso mcp` an agent names files by their [paths](coding-agents.md#files) instead.
- **Long jobs.** A `light` tool answers when it is done. For any other, a job that waits in the queue answers early with
  its `run_id` and `"status": "queued"`, and the model asks `run_status` later. A job still running after five minutes
  answers the same way, or sooner if the client asks for that: `/mcp?hold=SECONDS`, which `verso mcp` does. In `/mcp`,
  `run_status` takes `wait_seconds`, up to 50, to answer when the job ends or needs consent.
- **Consent.** When the job would stop another engine, the answer is `"status": "needs_consent"` with
  `estimate_seconds`. The model is told to explain this to the user, and MCP has no tool to
  [allow it](engines.md#the-queue).
- **Many at once.** Every tool that is not light also takes `count`, the same job several times, and `items`, a list of
  inputs. Both start a batch, up to 1000 jobs, all or none.

The station has tools of its own that only read: `station_status`, `station_load`, `my_runs`, `run_status`, `read_file`,
and for [drafts](pipelines.md#a-draft) `list_tools` and `draft_pipeline`.

### In the station's chat

The header `X-Verso-Tools` on `/v1/chat/completions` gives the model the station's tools: `default` for every group
except `web`, or a list of groups. The station makes the calls itself and sends the client events: `tool_call`,
`tool_result`, `summary`, `error`, `tools_unavailable`, `pipeline_draft`, and at the end `consent_needed` with the jobs
that wait for the user. In a terminal: `verso chat QUESTION --tools [GROUPS]`.

Pictures and documents of the question are named `attachment:1`, `attachment:2` and so on, and the model can pass one to
a tool as `{"upload_id": "attachment:1"}`, up to 20 MiB each.

## Documents in chat

Chat engines usually understand only text and pictures. `VERSO_CHAT_DOCUMENTS=verso/document-text` in
`~/.config/verso/server.env` names the tool that turns documents of chat requests into those. It can be a package of your own, for example with text recognition for scans:

- the file comes in the field `document`; a boolean field `page_images`, if there is one, is `true`; no other field may
  be required;
- the files in `{output}`, in the order of their names, are the answer: texts, then pictures, up to 32 MB together;
- a code other than 0 means the document was not read, and the model sees the end of stderr. The limit is 120 seconds.

It runs next to the queue and leaves no trace in the list of jobs, so it must not use the GPU.
