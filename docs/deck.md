# Verso Deck

With Verso Deck you use your station from the Mac's menu bar: see how busy it is, start a tool, follow the job and open
the result. Deck can also give coding agents on this Mac the station's tools and chat model.

**You need** macOS 13 or newer and a [station](quickstart.md) that this Mac can reach over your network.

## Install

```sh
brew install gess32/tap/verso-deck
verso-deck                          # starts it: look at the menu bar
```

Homebrew builds the app on your Mac with the Command Line Tools, so it opens without a security prompt. `brew upgrade`
updates it; then quit Deck from its menu and start it again. I have not checked yet that **Launch at Login** survives an
upgrade, so look at it afterwards.

I have tested Deck on Apple silicon only, [not on macOS 13](hardware-reports.md#clients).

Without Homebrew, download the DMG from the
[releases](https://github.com/GESS32/verso/releases?q=deck-v&expanded=true). It is not signed by Apple yet: after the
first attempt to open it, go to System Settings → Privacy & Security and choose **Open Anyway**.

From source, with the Command Line Tools (`xcode-select --install`):

```sh
apps/deck/macos/build-app.sh      # builds, installs into ~/Applications and launches
```

## Pair with the station

1. On the station, open it to your network ([how](quickstart.md#home-network)).
2. In Deck choose **Pair with a Station…**; when Deck already has a station, it is under **Station**. The window shows
   the command to run on the station: `verso devices pair mac`.
3. Copy the link it prints, `verso://pair?…`, and paste the whole of it into the window. The code alone is not enough.
   The link works once, for ten minutes.

Without other options the Mac may run tools, chat and watch the station, but not start or stop engines. For those
buttons turn on **Let this Mac start and stop models** in the window, and the command becomes:

```sh
verso devices pair mac --role client --allow station.control
```

What the Mac may not do is named in the menu, under **Not allowed**. Click it for the command that allows it, such as
`verso devices edit DEVICE_ID --allow station.control`, with the ID of this Mac already in it.

Deck and the [`verso` command](cli.md) share one connection: pair in one, and the other works too. It is kept in
`~/.config/verso`, and only you can read the token. Deck remembers the station's key. If the address one day answers
with another key, Deck does not send the token and says so. Pair again only if you know why the key changed, for example
after you reinstalled the station.

### Away from home

Deck can reach the station over a private network such as Tailscale. [Enable it on the station](quickstart.md#away-from-home)
and sign in to Tailscale on this Mac.

A Mac that is already paired needs no new pairing, but Deck has to learn the new address first: after you turn the
network on, let Deck reach the station at home once. When you turn the network off on the station, Deck forgets that
address the next time it reaches the station by another one. The address you paired with always stays.

If no address answers, Deck shows the station's advice on what to turn on on this Mac.

## What is in the menu

The menu is built from what your station offers, so yours may be shorter.

| Item | What it does |
|---|---|
| **Needs you** | A run, yours or an agent's, that goes on only if another engine stops. Allow it or cancel it |
| The station | What runs on the GPU and how fast it answers, the memory in use. Click the engine to change its preset or stop it, **Load** for the GPU, the CPU and their temperatures |
| Jobs | What the station does now, whoever started it, with the progress and the time left; each can be cancelled |
| **Start** *model*, **Open chat** | Starts the chat model with the preset it ran with last, then opens the chat |
| **Image** | One field, one picture. It uses the station's `verso/image` tool. The button next to it opens the page of the image engine, such as ComfyUI, and starts the engine if it is off |
| **Tools** | Every tool of the station with a form for its fields. **Customize favorites** puts the ones you pick above this row |
| **Recent runs** | The last finished jobs that left files or were started here: click one to see its files and text, save them, or repeat it with changes. The others, such as the web pages an agent has read, are under *No files* |
| **Pipelines** | Progress of the steps. A failed one can continue from where it stopped |
| **Engines** | Starts and stops an engine, chooses its preset |
| **What loads the station** | The busiest processes and the last chat requests. *Past Verso* marks programs that use an engine directly |
| **Images Folder** | The pictures you drew and the files you opened, `~/Downloads/Verso` |
| **Station** | Pairing, the terminal, and actions of the station itself, such as server mode or shutting down |

If a job of yours fails, the menu says so at the top for five minutes; click the row for the whole text.

### Before something stops

Engines share one GPU, so a start may stop another engine together with the work it is doing. Deck asks first. A job
that would stop one waits, and Deck puts it on top of the menu with **Needs you**, until you allow it, the engine it
needs runs, or you cancel it. How the queue decides is described in [Engines](engines.md#the-queue).

### Terminal and engine pages

**Terminal on Station** opens `ssh` to the station's address. The chat page and the pages of engines, such as the
ComfyUI editor, listen only on the station, so Deck opens them through an SSH tunnel. For both you need an SSH server on
the station and a key that signs you in without a password. Your user name, key and jump host come from `~/.ssh/config`.
Tools, drawing and coding agents work without SSH.

Open the terminal once before the first page: `ssh` asks there whether to trust the station's host key.

### Settings

Appearance, launch at login (off until you turn it on), resource usage in the menu, the check for new versions, and the
integrations below. Deck speaks English, Russian and Simplified Chinese (machine-translated so far) and follows the language of macOS.

### New versions

When a new version of Deck or of your station is out, the menu says so above **Settings**, and Deck shows one
notification for each version. Nothing is installed until you choose it:

- **The station.** **Update in Terminal** runs `apt` on the station over SSH, and you type the administrator's password
  of the station there. It needs the same SSH access as [the terminal](#terminal-and-engine-pages), with a user who may
  use `sudo`. Tick **Update without a password from now on**, and next time one click on **Update** is enough, without
  Terminal; the SSH user must be the one the station runs as. What this allows on the station and how to take it back:
  [Quickstart](quickstart.md#update-from-deck-without-a-password). Either way running jobs are not interrupted: the
  station finishes them and restarts by itself. If the station was installed from a downloaded `.deb`, Deck opens the
  page of the release instead.
- **Deck.** If it came from Homebrew, Deck gives you the command to run; otherwise it opens the page of the release.

Deck asks GitHub about its own releases once a day. The request names Deck's version and nothing else about you or your
station; GitHub sees your IP address, as any site does. **Check for new versions of Verso Deck** turns it off. The
station [checks for itself](quickstart.md#how-you-learn-about-a-new-version).

## Agents and other apps

An integration connects Deck to another program on this Mac. All of them are off until you turn them on in
**Settings → Integrations**, and the list shows only programs you have installed. Turning one off removes what it wrote
into that program's settings and puts back the values it replaced, except those you have changed since.

| Integration | What it does | What it changes |
|---|---|---|
| Station model for agents | Serves the station's chat model and tools on this Mac. The others below need it, except Atoll | Nothing outside Verso |
| pi | Adds the station's model and tools, and follows preset changes | `models.json`, `settings.json` and `mcp.json` in `~/.pi/agent` |
| OpenCode | The same for OpenCode | `~/.config/opencode/opencode.json` |
| OpenIDEA | Adds the agents you turned on as “pi · Verso” and “OpenCode · Verso”. Restart OpenIDEA afterwards | Its own files in OpenIDEA's `agents` folder |
| Atoll | Shows the station on the notch, with a tab of buttons | A tab in Atoll |

I have not tried “OpenCode · Verso” inside OpenIDEA yet.

Turning on pi or OpenCode turns on **Station model for agents** as well and makes the station's model the default one of
that agent. If no model is running yet, the agent gets it as soon as one starts, and Settings say so until then. Turning
the agent off brings back the model it used before. A settings file that has comments in it, or is not valid JSON, is
left alone: Deck cannot rewrite it without losing them, and says so in **Settings → Integrations**.

pi and OpenCode need Apple's Command Line Tools, because Deck changes their settings with the `python3` that comes with
them. If they are missing, Settings say so; `xcode-select --install` installs them.

### Any other agent

With **Station model for agents** on, any program on this Mac that speaks the OpenAI API can use the station:

| | |
|---|---|
| Model | `http://127.0.0.1:8077/v1` |
| Tools (MCP over HTTP) | `http://127.0.0.1:8077/mcp` |
| Key | the `key` in `~/.config/verso/deck-chat.json` |

The address answers only on this Mac. The key lets a program use your station, so treat it like a password. While a
request is running, the Mac does not fall asleep from inactivity; closing the lid still puts it to sleep.

An agent that needs only the tools can do without Deck: [connect it with the CLI](coding-agents.md#give-an-agent-the-tools).

### Which tools agents get

**Settings → Tools for agents** appears when pi or OpenCode is on. Turn off a whole group, or single tools under **Choose
tools**. While every group is on, groups that the station gets later reach the agents by themselves. The choice
applies to pi and OpenCode. Another agent chooses in the address: `/mcp?groups=web,station`.

### Agents in the terminal

**`verso-pi` runs commands on your Mac without asking.** Start it only in a folder where you accept that.

| Command | What starts |
|---|---|
| `verso-claude` | Claude Code on the station's model. Its settings and sessions are in `~/.claude-verso`; your usual Claude Code and its login are not touched |
| `verso-pi` | pi with the station's model only: no MCP, skills, extensions or project instructions |
| `verso-opencode` | OpenCode with your own configuration |

The agent itself must be installed, and its integration turned on; `verso-claude` needs only **Station model for
agents**. Everything after the command goes to the agent as is.

Homebrew installs the commands with Deck, a build from source puts them into `~/bin`. With the DMG link them yourself:

```sh
mkdir -p ~/bin
for agent in claude pi opencode; do
  ln -sfn "/Applications/Verso Deck.app/Contents/Resources/verso-agent.py" ~/bin/verso-$agent
done
```

The chat engine is started if it is off. That takes the [`verso` command](cli.md), which Homebrew installs separately,
and the permission to [control the station](cli.md#devices-and-permissions). If that would stop something else, the
command asks in the terminal. Without a terminal, in a script, it exits with code 3 and changes nothing.

### Reasoning and compaction

pi and OpenCode offer the reasoning levels low, medium and high. When the model's window is 65,536 tokens or more, they
compact the conversation at three quarters of it and keep the last 8,000 tokens. If your model needs something else,
create `~/.config/verso/agents.json`:

```json
{
  "reasoning": {
    "levels": ["off", "low", "high"],
    "default": "high",
    "budgets": {"low": 2048, "high": 8192}
  },
  "compaction": {"max_tokens": 200000, "keep_tokens": 30000}
}
```

`budgets` limits the reasoning of one step, in tokens; the engine must understand `reasoning_budget_tokens`.
`max_tokens` is where compaction starts, if the window is larger than that.

### Atoll

In Atoll open **Settings → Extensions**, turn extensions on and allow Verso Deck. Then turn on live activities for the
status, notch experiences for the tab, and interactive web content for the buttons. While the notch shows Verso, Deck
can hide its own icon: turn on **Hide the menu bar icon while the notch shows Verso** under Atoll in Settings. The same
menu is then behind the “⋯” button of the tab.

## Uninstall

1. Turn the integrations off in **Settings → Integrations**, so that Deck removes what it wrote for other programs.
2. Turn off **Launch at Login** and quit Deck.
3. Run `brew uninstall verso-deck`, or delete the app. Without Homebrew, also delete `verso-claude`, `verso-pi` and
   `verso-opencode` from `~/bin`.
4. On the station, take the access away: `verso devices list`, then `verso devices revoke DEVICE_ID`.

`~/.config/verso` stays, because the `verso` command uses it too. Pictures you drew and files you opened are in
`~/Downloads/Verso`.

## If something fails

| What you see | What to do |
|---|---|
| **Station unreachable** | Is the station on, and is this Mac on the same network? `verso doctor` checks every address, the key and the token |
| **The station does not accept this device's token** | The device was revoked. Pair again |
| **… presented another key** | See [pairing](#pair-with-the-station). If you did not reinstall the station, find out what answers at that address first |
| **Not allowed: …** | The Mac lacks a permission. Click the row for the command that gives it, see [pairing](#pair-with-the-station) |
| **The station can't be controlled from here** | The station has no driver for its engines: [turn it on](engines.md#add-an-engine-from-a-form) |
| **No SSH connection to the station** | The chat page needs [SSH](#terminal-and-engine-pages). **Open Terminal** in that window: `ssh` says there what is wrong |
| **Port 8077 is busy** | Another program listens on it. Quit that program and turn the integration on again |
| An agent does not see the station's tools | Check **Tools for agents**, then restart the agent |
| Atoll shows no tab or no buttons | Deck names the missing switch in its menu; turn it on in Atoll's **Settings → Extensions** |
