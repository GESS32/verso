# Troubleshooting

Two commands answer most questions:

```sh
verso doctor                                    # on the device that has the problem
journalctl --user -u verso-station -n 50        # on the station: the last lines of its log
```

`verso doctor` goes through the connection step by step: the addresses, the key, the token, the API. The first line with
`FAIL` is the place to look.

Problems of one part are described with that part: [Verso Deck](deck.md#if-something-fails) and
[coding agents](coding-agents.md#if-something-fails). The exit codes of `verso` are in [its guide](cli.md#scripts).

## The station does not start

A new station does not run until you start it. If `verso` on the station itself finds none, run
`systemctl --user enable --now verso-station`.

`systemctl --user status verso-station` shows whether it runs, and the log says why it stopped.

| In the log | What to do |
|---|---|
| `cannot listen on …` | Another program has the port. Choose another one in `~/.config/verso/server.env`: `VERSO_LISTEN=127.0.0.1:8791`. For the address in `VERSO_LISTEN_HTTPS` the station does start, and tries it again every 10 seconds: until then only other devices cannot connect. Check that this computer still has that address |
| `… is not a loopback address: use --listen-https` | `VERSO_LISTEN` is only for this computer. The address for your network goes into `VERSO_LISTEN_HTTPS` |
| `… is already used by another verso-station` | The station is running already, perhaps started by hand in a terminal |
| `bwrap was not found` | `sudo apt install bubblewrap` |
| `bubblewrap cannot create namespaces` | The system forbids user namespaces. On Ubuntu the package allows them to the station with an AppArmor profile, `/etc/apparmor.d/verso-station`: load it with `sudo apparmor_parser -r /etc/apparmor.d/verso-station` and restart the station. If you run a program you built yourself, or another system, allow them yourself |
| `this kernel cannot isolate tools` | Linux 6.2 or newer is needed |
| `cannot limit tools … through the user's systemd` | `VERSO_TOOL_MEMORY`, `VERSO_TOOL_TASKS` and `VERSO_TOOL_CPU` need systemd of your user. Remove the limits or start the station as a user service |
| `… was created by another version of verso-station` | The data comes from a newer station, or from one that is too old. Install that version again. There is no way back to an older version without a copy of `~/.local/share/verso` made before the update |

Several of these messages mention `--tool-isolation off`. It lets every tool read your files and the station's tokens, so
do not use it to get past an error.

The station stops when you sign out? Run `loginctl enable-linger` once.

## A device cannot connect or pair

| What you see | What to do |
|---|---|
| No address answers | Is the station on, and [open to the network](quickstart.md#home-network)? By default only the station itself can reach it. Then check its firewall, and that both devices are in the same network; guest Wi-Fi often separates devices |
| It works at home but not elsewhere | On the station, run `verso station network` and turn a private network on, see [Away from home](quickstart.md#away-from-home); then check that Tailscale is installed and signed in on the device |
| The address of the station changed | Correct `VERSO_LISTEN_HTTPS` and restart the station. While one of the old addresses still works, `verso profile refresh NAME` saves the new ones. If none works, pair again. To avoid that, give the station a fixed address in your router |
| A name such as `studio.local` works only sometimes | The name may lead to an IPv6 address on which the station does not listen. Set `VERSO_LISTEN_HTTPS=[::]:8443` and restart the station: it then takes both kinds |
| Another key, or the certificate does not match | The station was reinstalled, its data directory is new, or something else answers at this address. Find out which, then pair again |
| The code has expired | A code lives ten minutes and works once: `verso devices pair NAME` makes a new one |
| Too many wrong codes | Make a new code on the station; the old ones no longer work |
| The token is refused | The device was revoked. Pair again |
| Permission denied | `verso auth status` shows what this device may do, `verso devices edit` on the station [changes it](cli.md#devices-and-permissions) |

## A job waits

`verso runs view RUN_ID` shows the reason. The reasons are explained in [The queue](engines.md#the-queue); the ones that
need you:

| Reason | What to do |
|---|---|
| `engine_switch_needed` | Another engine is running, and the station asks before the job stops it: `verso runs allow-engine-switch RUN_ID` |
| `engine_unavailable` | The station has no such engine, or it did not start. See [below](#an-engine-does-not-start) |
| `resource_busy` | The tool's service says that it is busy. The station tries again by itself |
| `station_busy` | The station must not be changed now. `verso station status` shows why |

With `executor_busy` and `engine_starting` just wait.

## A job failed

`verso runs view RUN_ID` shows a code and a message. Most messages come from the tool itself.

| Code | What happened |
|---|---|
| `tool_failed` | The tool ended with an error. The message is the end of its own output |
| `timed_out` | It took longer than the limit in the tool's manifest |
| `execution_interrupted` | The station restarted during the job. Start the job again; a step of a pipeline starts again by itself |
| `out_of_memory` | It went over `VERSO_TOOL_MEMORY` |
| `disk_full` | Less was left on the disk than [`VERSO_DISK_RESERVE`](#the-disk-is-full) keeps free, so the station stopped the job |
| `input_missing` | An uploaded file is gone: uploads are kept for 24 hours. Start the job again with the file |

The memory of the GPU is not reported separately: the tool says so in its own words, often “out of memory” or
“allocation failed”. Close other programs that use the GPU (`verso load` lists the busiest), or choose a smaller model,
picture or length.

## A tool is unavailable

`verso tools view ID` says what it lacks. Usually it is:

- a program, such as `ffmpeg`: install it on the station;
- a model file: `verso tools settings ID` shows the paths the tool expects;
- an engine or service that is not set up: [Engines](engines.md).

Is the tool missing from `verso tools list`? `verso tools installed` shows whether it is on the station. An installed
tool appears after `verso tools activate ID`. A device also does not see tools it may not run.

A tool of your own works in a terminal but not on the station? In its [sandbox](tools.md#the-sandbox) it sees neither
your home directory nor the network until you allow them.

## Chat does not answer

| What you see | What to do |
|---|---|
| Chat is not set up | Give the station the address of your chat engine: [`VERSO_CHAT_URL`](quickstart.md#chat-comfyui-and-other-engines) |
| The chat model does not answer | The engine is off or still loading. A chat request does not start it: `verso station start ENGINE` |
| The chat engine refused the server's key | The engine wants a key of its own. Put it into a file and name the file in `VERSO_CHAT_KEY_FILE` |
| The model never uses the station's tools | The engine or the model does not support tool calls. Try another model |
| A PDF is ignored | Most engines read only text and pictures: [Documents in chat](tools.md#documents-in-chat) |

## An engine does not start

1. Look at the engine's own log: `journalctl --user -u SERVICE`, or `docker compose logs`. ComfyUI added from the form is
   the service `verso-comfyui`.
2. If you described the engine yourself, run its `start` command from your `station.json` by hand, in a terminal on the
   station. What fails there also fails for the station.
3. Then compare the entry with [Describe your engines](engines.md#describe-your-engines): commands run without a shell, and
   the check of readiness must really answer.

Does an engine stop whenever the station restarts? It was started inside the station's service, see
[Worth knowing](engines.md#worth-knowing). For the same reason `verso status` may keep saying that another version is
installed: the station does not restart by itself while that would stop an engine. Restart it when the engine may stop.

If the clients say that the station cannot be controlled, no driver is set up. Chat and tools still work, but you start
the engines yourself until you [turn the driver on](engines.md#add-an-engine-from-a-form).

## The disk is full

The results of your jobs are kept until you delete them. The station refuses new files when less than 1 GiB would be
left (`storage_full`). A running job may still fill the disk: to have the station stop it before that, set how many MiB
must stay free in `~/.config/verso/server.env`, for example `VERSO_DISK_RESERVE=2048`. That is off by default.

The station can delete results by age. **What it deletes is gone for good**, so copy what you need first. See how much
space results older than 90 days take; this changes nothing:

```sh
echo '{"file_days": 90}' | verso api admin/storage/preview --input - --admin
```

Then set the age. The rest of the policy stays as it is. This needs `jq` (`sudo apt install jq`):

```sh
verso api admin/history --admin | jq '.policy | .file_days = 90' > policy.json
verso api admin/history -X PATCH --input policy.json --admin
```

Older results are deleted within an hour, and later ones as they reach that age. `.file_days = 0` in the same command
keeps everything from then on.

Models of your engines usually take far more space than results, and Verso never deletes them.

ComfyUI keeps copies of its own: the pictures you gave it in its `input` folder and what it made in `output`. Verso does
not delete them, not even with the result, so clean these folders yourself.

## Report a problem

If none of this helps, [report a bug](https://github.com/GESS32/verso/issues/new?template=bug.yml). Please include:

- the version: `verso status`, and for Verso Deck, Get Info in Finder;
- the system of the station, and its GPU if the problem has to do with it;
- what you did, what you expected and what happened;
- the output of `verso doctor` and the lines of the log around the error.

Issues are public. Remove tokens, pairing codes and addresses, and look through the text of your jobs as well. A
vulnerability does not belong there: [report it privately](../SECURITY.md).
