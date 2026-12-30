# Hardware reports

What Verso has been tried on, and what happened. Only things that someone ran are listed. If your hardware is missing, it
may well work: I have no report about it yet. [Send one](#send-a-report).

## Stations

| System | GPU | What works | Tested |
|---|---|---|---|
| Ubuntu 26.04, x86-64, Linux 7.0 | AMD Radeon RX 9070 XT, 16 GB; ROCm 7.1, Mesa 26.0 | The package, the queue, switching engines, the sandbox with the GPU, the tools below | December 2026, by [the author](https://github.com/GESS32) |

Without a GPU, the [Quickstart](quickstart.md) was followed from installation to removal in clean virtual machines with
Ubuntu Server 24.04 and 26.04 on x86-64, version 0.0.1-rc.4: the service, the sandbox, a first job and pairing one with the
other. On 26.04 also updates, transcription on the CPU and chat with llama.cpp.

On ARM64, only the installation, the service and a first job were tested, in clean containers with Ubuntu 24.04 and 26.04.

Not tested yet:

- **NVIDIA.** The sandbox lets a tool use the GPU, and the station reads the load and the memory of the GPU through `nvidia-smi`,
  but I have run neither on a real card. The reading was tested on recorded answers of real cards, from an RTX 2080 SUPER to an H100.
- **Intel GPUs.**
- **More than one GPU.** The queue treats the station as one GPU.
- **Ubuntu 24.04 with a GPU**, and other Linux distributions.
- **macOS and Windows** as a station. They are planned, not supported.

## The GPU inside the sandbox

On the RX 9070 XT, checked with `apps/station/dev/gpu.sh`:

| Check | Result |
|---|---|
| Computing with HIP | ✅ |
| `rocminfo` | ✅ |
| Video encoding with VAAPI | ✅ |
| Vulkan sees the discrete GPU | ✅ |
| A tool that goes over `VERSO_TOOL_MEMORY` is stopped | ✅ |

`VERSO_TOOL_MEMORY` limits ordinary memory. The memory of the GPU cannot be limited.

## Tools on the RX 9070 XT

Single runs on 18 December 2026, not a benchmark. They show what order of time to expect.

| Tool | Job | Time |
|---|---|---|
| `verso/transcribe` with whisper.cpp on Vulkan, `large-v3-turbo` | 32 seconds of speech to SRT | 3 s |
| `verso/image` | One picture, 1024×1024, with the start of ComfyUI | about 20 s |
| `verso/image-edit` | One picture | about 30 s |
| `verso/upscale` | 256 to 512 pixels, with the start of ComfyUI | 9 s |

The chat engine there is Strata, and ComfyUI makes the pictures.

## Six jobs, with the queue and without

Three pictures of 0.5 megapixels in ComfyUI and three questions to the chat model, mixed, on the RX 9070 XT on
18 December 2026. Not a benchmark: with other jobs and models the difference will be another.

| Order | Time | Starts of an engine |
|---|---|---|
| One at a time | 227 s | 6 |
| In the queue, which groups the jobs of one engine | 61 s | 2 |

## ComfyUI on the RX 9070 XT

An installation from Git with Python 3.14 and PyTorch 2.16 for ROCm 10.2, added with `verso station add comfyui`. Single
runs on 28 December 2026.

| Check | Result |
|---|---|
| A picture, 1024×1024, with the start of ComfyUI | ✅ 19 s |
| Upscaling it to 4096×4096 | ✅ 29 s |
| ComfyUI keeps running while the station restarts | ✅ |
| Update from 0.49.3 to 0.50.0 while ComfyUI runs, with the download of packages; PyTorch stays the same | ✅ 77 s |
| A custom node that does not start with the new version: the old one comes back and runs | ✅ 17 s |
| Stopping frees the memory of the GPU | ✅ |

## Clients

| Client | Tested on | Not tested |
|---|---|---|
| Verso Deck | A Mac with Apple silicon | Macs with Intel processors; macOS 13, the oldest version it is built for |
| `verso` | Ubuntu on x86-64 and ARM64, a Mac with Apple silicon | Windows, where it only compiles |

## Send a report

A report is useful whether Verso worked or not, also when the installation failed. Fill in the
[form](https://github.com/GESS32/verso/issues/new?template=install-report.yml): it asks for the system, the GPU and its
driver, the engines, what worked and what did not. Only the version of Verso, the system and the GPU are required.

Issues are public, so leave out addresses, tokens and names.

To check the GPU in the sandbox as above, run this on the station from a copy of the repository. It needs Rust and FFmpeg
on the station and keeps the GPU busy for about a minute, so stop your engines first. Checks whose programs are not
installed are skipped.

```sh
apps/station/dev/gpu.sh
```

I add the report to the tables above with its date. With times, please say what exactly was run and whether the engine was
already running.
