# Roadmap

These are my plans in order, without dates. I call something supported only after
testing it on real hardware. See [what works today](../README.md#what-works-today) and the
[hardware reports](hardware-reports.md).

## Step by step

1. **Verso Station on Windows and macOS.** The station runs other people’s scripts. Building a sandbox for each
   system will take most of the work.
2. **Verso Deck on Linux and Windows.**
3. **Verso for iPhone.** I plan to publish a free app in the App Store and keep its source in this repository.
4. **Verso for Android.** I want to offer the same features as on iPhone.
5. **Network drives.** The station will be able to read files from a NAS or a shared folder and save results there.
6. **Verso Orbit on Linux.** [Several stations as one](#verso-orbit-several-stations-as-one).

## Alongside

- **New tools.** As I test tools, I’ll add them to the [official collection](../apps/station/tools/README.md)
  with notes on how to get good results.
- **More engines.** I’ll try other engines and add the ones that work well. As with
  [ComfyUI and Strata](engines.md#add-an-engine-from-a-form), you’ll fill in a form and Verso Station will handle
  starts, stops and updates.
- **More hardware.** Verso has code for NVIDIA GPUs, but I haven’t tested it on a real card.
  If you try it, [tell me what worked and what failed](https://github.com/GESS32/verso/issues/new?template=install-report.yml).

## A closer look

### Verso Orbit: several stations as one

I’ll start with two stations and one instance of Orbit on a home network. You’ll connect to Orbit and see
one queue, the engines and the results of both computers in your client.

Orbit will plan the work so that all the jobs finish as fast as possible.

- **The right station.** A job goes where the tool is installed, the GPU is free and the right engine is already running
  and warm.
- **Fewer engine switches.** Orbit plans them across all stations, so models are loaded again less often.
- **A balanced load.** Stations share the work, and independent jobs in a batch run in parallel.

Orbit will have the same API as a station, so existing tools and clients will work unchanged.

### Turning on and controlling a station remotely

I want to turn a station on from Verso and to control it remotely with native support in Verso Deck and the planned
mobile apps: its screen, keyboard and mouse. I plan to start with a KVM device such as [PiKVM](https://pikvm.org) connected
to the station. It works on its own, so it should give access even while the station is off or still booting.

## Hardware for these plans

I’ll need a second station for Orbit, then a KVM device. [Support Verso](../README.md#support-verso).

## Have a say

Missing something or need it sooner? [Open an issue](https://github.com/GESS32/verso/issues) and tell me what
you’d use it for. To work on the code, see [Contributing](../CONTRIBUTING.md).
