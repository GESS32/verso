# Coding agents

A coding agent such as Claude Code, Codex, OpenCode or pi can use your station in two ways, separately or together. The
agent may run on the station itself or on another computer.

| You want | What to set up |
|---|---|
| Your usual agent, which can also draw, transcribe or search the web on the station | [The station's tools](#give-an-agent-the-tools) |
| An agent that thinks with the station's own model | [The station's model](#run-an-agent-on-the-stations-model) |

On a Mac, [Verso Deck](deck.md#agents-and-other-apps) sets up both for pi and OpenCode with a switch, and starts Claude
Code on the station's model with `verso-claude`.

## Give an agent the tools

**First decide which files the agent may send.** `verso mcp` can upload any file that you can read, wherever the agent
runs. Let the agent ask before it calls a tool that takes files, just as before it runs a command, above all when it works
with code or pages written by strangers.

`verso status` must answer. On the station it does so at once, on another computer after you
[connect it](cli.md#connect). Then add `verso` to the agent as an MCP server.

```sh
claude mcp add --scope user verso -- verso mcp      # Claude Code, in all your projects
codex mcp add verso -- verso mcp                    # Codex
```

Most other agents take the same command in their MCP settings, often in this form:

```json
{"mcpServers": {"verso": {"command": "verso", "args": ["mcp"]}}}
```

An app that was not started from a terminal may not find `verso`. Then write its full path, which `command -v verso`
prints.

The agent needs no address or token: `verso mcp` takes them from your connection. To see what the agent will be offered,
run `verso llm`. It lists the tools that are made for models, allowed for this device and working now. If the list is
empty, install some of the [official tools](../apps/station/tools/README.md).

OpenCode has web tools of its own, and its search goes to outside services. It may choose them over the station's. To
leave it only the station's, add this to `~/.config/opencode/opencode.json`:

```json
{"permission": {"websearch": "deny", "webfetch": "deny"}}
```

Now ask for something in your own words: “Transcribe `interview.m4a` with Verso and save the text next to it.”

### Files

The agent works with files of its own computer:

- **To the station.** The agent names a file by its absolute path, and `verso mcp` uploads it.
- **Back.** Results stay on the station until the agent saves them with the `save_file` tool. It never replaces an
  existing file.

### Long jobs

`verso mcp` answers a call within about 45 seconds. If the job takes longer, it goes on, and the agent gets its ID and asks for the
result later. A large file that is still on its way goes on too, and the agent repeats the call to continue. Cancelling
the call in the agent while it waits for the job cancels the job as well, but a file on its way still arrives.

### When something must stop

The GPU runs one engine at a time. If a tool would stop the running one, the job waits, and the agent is told to explain
to you what will stop and for how long. You decide:

- allow it in a Verso client, such as Deck;
- or run `verso runs allow-engine-switch RUN_ID`, or tell the agent to run it.

No MCP tool gives this consent. But an agent that may run commands on your computer can run `verso` too, with your
permissions. If you do not want that, make it ask before every `verso` command. How the queue decides: [Engines](engines.md#the-queue).

### Limit what an agent can do

**Choose tools.** `--groups` offers only some groups of tools, and a minus takes out a single tool:

```sh
claude mcp add verso -- verso mcp --groups images,audio
claude mcp add verso -- verso mcp --groups web,-web_read
```

`verso llm` shows the groups and names. `run_status` comes with any group, because long jobs need it. Fewer tools also
leave more of the context for the work itself. The `web` group brings text written by strangers into the conversation,
so leave it out if the agent acts without asking.

**A device of its own.** Pair the agent as a separate device, with only the permissions it needs. Then the journals show
its requests under its own name, and you can cut it off alone.

For an agent on the station itself, this works without opening the station to the network:

```sh
TOKEN=$(verso devices add agent --allow 'tools.run:verso/*')
verso profile add agent --url http://127.0.0.1:8790
printf %s "$TOKEN" | verso --profile agent auth login --with-token
claude mcp add verso -- verso --profile agent mcp
```

For an agent on another computer, pair it. The profile name is yours to choose and need not match the name of the device:

```sh
verso devices pair agent --allow 'tools.run:verso/*'     # on the station; prints the next two commands
verso profile add agent --url https://192.168.1.10:8443 --fingerprint sha256:…
verso --profile agent auth pair ABCD-EFGH
claude mcp add verso -- verso --profile agent mcp
```

This limits the MCP tools. An agent that may run any command can still choose another profile of yours. The permissions
are listed in [Devices and permissions](cli.md#devices-and-permissions).

### Run Codex without approvals

`codex exec` has nobody to ask, so it refuses the station's tools until you allow them in `~/.codex/config.toml`. Limit the
tools and permissions first: with this setting Codex calls every tool you offer it, and sends files, without asking.

```toml
[mcp_servers.verso]
command = "verso"
args = ["mcp"]
default_tools_approval_mode = "approve"
```

## The skill

An agent that may run commands can do without MCP and use the `verso` command directly. The skill in
[`skills/verso`](../skills/verso/SKILL.md) teaches it how: find a tool, run it, wait for long jobs, and ask you before
anything stops.

```sh
npx skills add GESS32/verso      # needs Node.js; or copy skills/verso into the agent's folder of skills
```

| | MCP | Skill |
|---|---|---|
| Tools | Those made for models, with short answers | Every tool, also pipelines and batches |
| The agent needs | MCP support | Permission to run `verso` in a terminal |
| In the context | The list of tools, in every conversation | A short description, until it is needed |

One of them is enough. Start with MCP; take the skill if you need pipelines or tools that MCP does not list.

## Run an agent on the station's model

The station passes chat requests to its chat engine at these addresses:

| Address | Format | For example |
|---|---|---|
| `/v1/chat/completions` | OpenAI Chat Completions | OpenCode, pi and most others |
| `/v1/responses` | OpenAI Responses | Codex |
| `/v1/messages` | Anthropic Messages | Claude Code |

The station does not translate between formats: your chat engine must understand the one your agent uses. An agent also
needs a model that can call tools, and a large context window.

**On a Mac**, turn on **Station model for agents** in Deck and use `http://127.0.0.1:8077/v1`
([details](deck.md#any-other-agent)).

**On the station itself**, use `http://127.0.0.1:8790/v1`. Make a token for the agent; it is shown once:

```sh
verso devices add agent --allow chat
verso api /v1/models                     # the name of the model
```

Claude Code, for example, takes the address without `/v1` and the token in these variables:

```sh
export ANTHROPIC_BASE_URL=http://127.0.0.1:8790
export ANTHROPIC_AUTH_TOKEN=…            # not ANTHROPIC_API_KEY
export ANTHROPIC_MODEL=…
claude
```

**From another computer** the station answers only over HTTPS, with a certificate of its own. Verso's clients know its
key, but most agents refuse such a certificate. Do not turn certificate checks off to get past that: anyone on the
network could then read the token. If you can sign in to the station over SSH, open a tunnel instead:

```sh
ssh -N -L 8790:127.0.0.1:8790 USER@STATION
```

While it is open, the station answers on this computer at `http://127.0.0.1:8790/v1`, as if the agent ran on the station.
Make the token there, as above. If this computer has a station of its own, choose another port before the first colon.

Worth knowing:

- **A request does not start the engine.** Start it first: `verso station start ENGINE`.
- **The model may change.** If the agent asks for a model that is no longer there, the first available one answers.
- **Documents.** Most engines read only text and pictures. With
  [`VERSO_CHAT_DOCUMENTS`](tools.md#documents-in-chat) the station turns documents into those.
- **The journal.** `verso requests` lists the requests by device and program, without their contents.

## Over HTTP

`verso mcp` is a bridge to `POST /mcp` on the station. A program that speaks MCP over HTTP can use that address itself,
with the header `Authorization: Bearer TOKEN`: on the station at `http://127.0.0.1:8790/mcp`, on a Mac with Deck at
`http://127.0.0.1:8077/mcp`. The differences:

- Files are not named by path. A tool takes the ID of an uploaded file or of an earlier result, and results come as
  links to `/api/v1/artifacts/ID/content`.
- A call may take up to five minutes, where `verso mcp` answers after 45 seconds. If your client gives up sooner, add `?hold=SECONDS` to the station's address (Deck
  does not pass it on): an abandoned call cancels its job.
- Groups go into the address: `/mcp?groups=web,station`.

To build a chat of your own in which the station calls the tools for the model, see
[In the station's chat](tools.md#in-the-stations-chat).

## If something fails

| What you see | What to do |
|---|---|
| The agent says the server did not start | Run `verso status` in a terminal. If that works, give the agent the full path of `verso` |
| The station does not answer, but only inside the agent | The agent's sandbox may block the network. Allow it for `verso` |
| A tool is missing | `verso llm` shows what this device is offered. `verso tools view ID` says why a tool is unavailable. Restart the agent after a change |
| “… is not an absolute path” | Ask the agent to give the whole path |
| A job waits and nothing happens | `verso runs view RUN_ID` shows why, most often because it needs [your consent](#when-something-must-stop) |
| The model does not answer | `verso station status`: is the chat engine running? |
| The model answers, but never calls tools | The model or its engine does not support tool calls. Try another model |
