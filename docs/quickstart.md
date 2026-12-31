# Quickstart: Verso Station on Ubuntu

One computer is enough. Install Verso Station and use Verso CLI in the same terminal to extract sound from a video.
This first job needs no GPU or model.

You need Ubuntu 24.04 or newer on x86-64 or ARM64, Linux 6.2 or newer and `sudo` for installation.
On ARM64, [testing](hardware-reports.md) covers only installation and the first job in containers without a GPU.

## Install

Choose one way to install Verso Station and Verso CLI.

- For updates through apt, run the installer. It adds Verso’s signed apt repository.

  ```sh
  curl -fsSL https://gess32.github.io/verso/install.sh | sh
  ```

- To install without the script, download the `.deb` for your processor from
  [Releases](https://github.com/GESS32/verso/releases) and run `sudo apt install ./verso-station_*.deb`
  in the download directory. Installing the package alone does not add the apt repository.

Either way, install FFmpeg for the first job, start the service and check that it answers.

```sh
sudo apt install ffmpeg
systemctl --user enable --now verso-station
verso status
```

`verso status` shows the version and state. Verso Station runs as your user and keeps its data, tokens and key in
`~/.local/share/verso`. It listens only on `127.0.0.1:8790` until you [enable network access](#home-network).

On Ubuntu 26.04 or newer with a desktop, you can also [install the window](window.md) of the station.

## First job

A new station has no tools installed. Choose one from the [official tools](../apps/station/tools/README.md)
in `/usr/share/verso/tools`. Start with the one that extracts the first audio track from a video.

```sh
verso tools install /usr/share/verso/tools/extract-audio
verso tools activate verso/extract-audio
```

Make a two-second clip and extract the sound. If you already have a video with sound, skip the first command and
replace `clip.mp4` in the second with your file.

```sh
ffmpeg -v error -f lavfi -i testsrc=d=2 -f lavfi -i sine=d=2 -shortest clip.mp4
verso run verso/extract-audio video=clip.mp4 -o out
```

Verso CLI uploads the file, waits for the job and prints the result’s path. For the test clip, play `out/clip.wav`.
You should hear a steady tone.

`verso tools view verso/extract-audio` shows the fields and a sample command. `verso tools deactivate ID` hides a tool
from the list. You can also [write your own tool](tools.md).

<a id="chat-comfyui-and-other-engines"></a>

## First answer from a model

Verso comes without engines or models. If you have neither, you can
[transcribe your first recording](../apps/station/tools/README.md#transcribe-your-first-recording) on the CPU.

If this computer already runs a chat server with an OpenAI-compatible API, such as llama.cpp or Strata, put its
address in `~/.config/verso/server.env`. Create the directory and file if needed. For a server on port 8080, use

```ini
VERSO_CHAT_URL=http://127.0.0.1:8080
```

Restart the station and ask a question. The answer appears in your terminal.

```sh
systemctl --user restart verso-station
verso chat "Why does a model need so much memory?"
```

## Engines

Without a driver, the station can use running engines but cannot start or stop them. For an existing ComfyUI
server on port 8188, add `VERSO_COMFYUI_URL=http://127.0.0.1:8188` to `~/.config/verso/server.env`.

To let engines share one GPU, enable the driver in that file.

```ini
VERSO_STATION_DRIVER=/usr/bin/verso-station-driver
```

After each edit to `server.env`, run `systemctl --user restart verso-station`. `verso-station --help` lists the variables.

Run `verso station add` to see which engines you can add. For ComfyUI in `~/ComfyUI`, run `verso station add comfyui`.
With that setup you can omit `VERSO_COMFYUI_URL`. [Add each engine](engines.md#add-an-engine-from-a-form)
you want the station to start, stop or update.

The queue uses a free GPU automatically. If a job would stop a running engine of another kind, Verso asks first.

## If something fails

| What you see | What to do |
|---|---|
| `verso status` cannot connect | Run `systemctl --user status verso-station`, then `journalctl --user -u verso-station`. |
| Startup fails with an isolation error | Check for Linux 6.2+, `bubblewrap` and user namespaces. The Ubuntu package includes the AppArmor profile that allows them. Keep the sandbox for scripts enabled. |
| The port is taken | Set `VERSO_LISTEN=127.0.0.1:8791` in `~/.config/verso/server.env` and restart the station. |
| A tool is unavailable | Run `verso tools view ID` to see what’s missing, often a program such as `ffmpeg`. |
| Another device cannot connect | Run `verso doctor` on that device to check the address, key and token. |

[More troubleshooting steps](troubleshooting.md)

## Home network

By default, a paired device can run all tools, chat, check the station’s load, and see and cancel jobs from
**all devices**. It cannot control engines. [Choose device permissions](cli.md#devices-and-permissions).

Use a network you trust. Verso leaves your firewall alone. If it’s on, open the port only to your home network.
Do not forward it to the internet.

1. On the station, add this line to `~/.config/verso/server.env`. Create the file if needed.
   Replace `192.168.1.10` with this computer’s address on your network.

   ```ini
   VERSO_LISTEN_HTTPS=192.168.1.10:8443
   ```

   To answer on every address of this computer, over IPv4 and IPv6, use `VERSO_LISTEN_HTTPS=[::]:8443`.
   Choose this one if other devices reach the station by a name such as `studio.local`.

2. Restart the station and request a pairing code.

   ```sh
   systemctl --user restart verso-station
   verso devices pair laptop
   ```

   If you set up the station over SSH, run `loginctl enable-linger` first. Otherwise the station stops when you sign out,
   and the other computer gets “Connection refused”.

3. Within ten minutes, use the one-time code on the other computer in one of these ways.

   - **[Verso Deck on a Mac](deck.md#pair-with-the-station)** — paste the entire `verso://pair?…` link.
     Deck cannot take the code alone.
   - **[Verso CLI](cli.md#connect)** — run both commands printed by `verso devices pair`.
     Replace `NAME` in both with the same profile name, such as `home`. The first command adds the profile
     with the station’s address and key fingerprint. The second sends the code.

The device checks the fingerprint before sending the code and gets its own token. `verso devices list` shows paired
devices. `verso devices revoke DEVICE_ID` cuts off access immediately and cancels the unfinished jobs of that device.
[The devices it added](cli.md#devices-and-permissions) lose access with it.

### Away from home

A private network, such as Tailscale, is a second way to reach the station. The owner turns it on on the
station itself, with its administrator token: `verso station network tailscale on`, or the switch in
**Settings → Network** in the window. There is no restart and nothing to add to `server.env`. Tailscale must be
installed, on and signed in on the station and on the device; Verso neither installs it nor signs it in. To close
the address again, run `verso station network tailscale off`: the station stops listening on it and cuts its
connections at once.

It works without an address at home too: a device in the private network can be paired through it alone.
The key and the device tokens stay the same, so a paired device needs no new pairing; it learns the new address the
next time it reaches the station by an address it already has: Verso Deck does it by itself, in Verso CLI run
`verso profile refresh NAME`. A new device gets the address in the pairing code and forgets it when the network is
turned off. The port is the one of the first `VERSO_LISTEN_HTTPS`, or 8443 without one, and the firewall of the
station must let that port in on the interface of the private network.

The addresses you set in `VERSO_LISTEN_HTTPS` stay open whatever the switch says, and `[::]` covers the private network
too. For another private network that Verso does not know, add its address in `server.env` and restart the station, as
before: for example, `VERSO_LISTEN_HTTPS=192.168.1.10:8443,100.101.102.103:8443` keeps both addresses.

## After setup

### Keep it running

The user service runs while you’re signed in. To keep it running after you sign out, run `loginctl enable-linger`.
Read the log with `journalctl --user -u verso-station`.

### Update

With Verso’s apt repository enabled, `sudo apt upgrade` updates the station. Your queue, results, tokens and tools stay.
The packaged service stops taking new jobs off the queue, finishes running jobs and restarts. Chat replies and downloads
can delay the restart by up to five more minutes. Until then, `verso status` reports the version mismatch.

A custom unit needs `RestartForceExitStatus=75` and `Environment=VERSO_RESTARTS=1` for automatic restarts.
If you start the station another way or [another process runs in the service](engines.md#worth-knowing),
`verso status` tells you to restart it yourself.

To restart now, run `systemctl --user restart verso-station`. A running job fails with `execution_interrupted`.
A pipeline retries the interrupted step.

#### Update from Deck, without a password

The user service cannot install packages on its own. If you installed from Verso’s repository, you can allow
[Verso Deck](deck.md#new-versions), [the window](window.md#updates) and `verso station update` to update without a password. As the user who runs
the station, run this once.

```sh
sudo systemctl enable --now verso-station-upgrade@$USER.socket
```

Any program running as that user can now start a system service that only updates `verso-station`, and its window if you
have it, from Verso’s repository. It accepts no commands. Apt checks the signature. Paired devices need `station.control`.
To turn this off, replace `enable` with `disable` in the command. Read the log with
`journalctl -u 'verso-station-upgrade@*'`.

#### How you learn about a new version

Once a day the station checks GitHub for releases. GitHub sees your IP address and the station version, nothing else.
`verso status`, the window and the Deck menu announce new versions. The check never downloads or installs an update.
To stop checking, set `VERSO_UPDATE_CHECK=off` in `~/.config/verso/server.env` and restart the station.

### Uninstall

```sh
systemctl --user disable --now verso-station
sudo apt remove verso-station
```

Your data, including job results, stays in `~/.local/share/verso` and your settings in `~/.config/verso`.
Delete these directories only if you no longer need them.

If you used the installer, the apt repository and key also remain. To remove them, run

```sh
sudo rm /etc/apt/sources.list.d/verso.sources /etc/apt/keyrings/verso.gpg
sudo apt update
```
