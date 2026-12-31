# The window of Verso Station

The window shows your station on the computer it runs on: jobs and their files, engines, tools, paired devices and the
load of the machine. Anything it does goes through the same API the `verso` command uses, so you can close it at any
time: jobs go on without it.

It comes with Verso Station 0.1.0, as a package of its own.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="media/window-tasks-dark.png">
    <img src="media/window-tasks-light.png" width="820" alt="The page Tasks of the window: a pipeline called Game assets is running, one 3D model is being made, the next one waits, and the finished ones show their files.">
  </picture>
  <br><sub>The pipeline from the <a href="game-assets.md">example</a>, halfway.</sub>
</p>

**You need** Ubuntu 26.04 or newer with its desktop, and [Verso Station](quickstart.md) on the same computer, running
as your user. To use a station from another computer, take [Verso Deck](deck.md) or the [`verso` command](cli.md).

## Install

```sh
sudo apt install verso-desktop
```

Then open **Verso Station** from the applications, or run `verso-desktop`. If you installed the station from a
downloaded `.deb` and not from the apt repository, download `verso-desktop` of the same version from
[Releases](https://github.com/GESS32/verso/releases) as well and run `sudo apt install ./verso-desktop_*.deb`.

Opening the window starts and stops nothing. If the station is not running, the window offers to start it. To have it
start with the computer, see the [Quickstart](quickstart.md).

### Why not Ubuntu 24.04

The window is built with libadwaita 1.7, a library of the system. Ubuntu 24.04 has version 1.5, and Ubuntu brings a
newer one only with a new release. I test on the current Ubuntu and do not want to hold the window back at an older
library, or to replace a part of the system on your computer.

The station and the `verso` command work on Ubuntu 24.04 as before. If you install the window there, it says the
same and leads to an issue where you can [ask for your system](https://github.com/GESS32/verso/issues). If enough
people need it, I'll make a separate version for it.

## What is in it

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="media/window-files-dark.png">
    <img src="media/window-files-light.png" width="820" alt="The page Files of the window: pictures of a water vat, a bell, a hammer and an anvil that the station has made, with a search field and filters.">
  </picture>
</p>

| Page | What it does |
|---|---|
| **Overview** | What needs you first: a job that waits for your answer, errors of the last day. Then the engine at work, the current job, the queue and the load |
| **Monitoring** | Load, memory, power and temperatures for up to 24 hours, with the moments when engines were switched |
| **Statistics** | Requests to the models: how many, from which programs and devices, how fast the models read and answer |
| **Engines** | Starts and stops an engine, changes its preset, adds one you have already installed |
| **Tools** | Turns tools and their versions on and off, installs one from a folder, starts a job or a [pipeline](pipelines.md) from a form |
| **Actions** | Actions of the station itself, such as [server mode](engines.md), where you have described them |
| **Tasks** | Every job with its progress, answer and files; cancel it, repeat it or repeat it with changes |
| **Devices** | [Pairs a device](quickstart.md#home-network) with a QR code or a link, and sets what each may do, down to a single tool. Removing a device removes those it added |
| **Files** | What the jobs made: look at pictures, video, sound and text, download or delete them, or take them out of the list |
| **Storage** | How much room the files take, and how long files, jobs and statistics are kept |
| **Settings** | Appearance, language, thresholds, what is recorded, updates of engines, [private networks](quickstart.md#away-from-home) |

A task that needs another engine asks before that engine takes the GPU, as [everywhere in Verso](engines.md#the-queue):
the work in progress on the one that is stopped is cut off.

The window speaks English, Russian and Simplified Chinese (machine-translated so far) and follows the language of the system.
You can choose another in **Settings**.

## Updates

When the station finds a new version, the button at the bottom of the sidebar says so. If you allowed
[updates without a password](quickstart.md#update-from-deck-without-a-password), one click updates the station and the
window together; otherwise the window gives you the command to run. After an update close the window and open it again.

## If something fails

| What you see | What to do |
|---|---|
| **Verso Station is not answering** | Press **Start Verso Station**. If it does not start, the reason is in `journalctl --user -u verso-station` |
| A video or a sound does not play | Install the codecs, `sudo apt install gstreamer1.0-libav`, or open the file in another program from the same window |
| The window does not open | Run `verso-desktop` in a terminal and look at what it says |

## Remove

```sh
sudo apt remove verso-desktop
```

The station and its data stay. The window keeps its own settings in `~/.config/verso`, in files that begin with
`station-`, and small pictures and opened files in `~/.cache/verso`.
