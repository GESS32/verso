# Official Verso tools

Extract audio from a video, transcribe a recording or generate an image. The Ubuntu package puts the official tools
in `/usr/share/verso/tools`. A new station has none of them; you install the ones you want.

- [Sound, video and files](#sound-video-and-files) need the programs listed below. No GPU or model required.
- [Models](#models) need a local model and software to run it.
- [The web](#the-web) needs internet access and either SearXNG for search or `verso-web-read` for reading pages.

`verso tools installed` lists installed versions. `verso tools list` shows the tools you can run.
Use [settings](../../../docs/tools.md#settings) for paths and other details specific to your station.

## Transcribe your first recording

Start with a short audio or video file that contains speech. These steps run whisper.cpp on the CPU.

1. Install FFmpeg with `sudo apt install ffmpeg`. The station also needs `whisper-cli` on its search path.

   - On Ubuntu 26.04, run `sudo apt install whisper.cpp`.
   - On Ubuntu 24.04, build and install [whisper.cpp from source](https://github.com/ggml-org/whisper.cpp).
     Install `whisper-cli` where the service can find it, for example in `/usr/local/bin`.

2. Download `ggml-large-v3-turbo.bin` from the [whisper.cpp models](https://huggingface.co/ggerganov/whisper.cpp/tree/main).
   From the directory where you saved it, copy the file to a directory reserved for models.

   ```sh
   sudo mkdir -p /models
   sudo install -m 0644 ggml-large-v3-turbo.bin /models/
   ```

3. Give the sandbox read access to that directory. **Every sandboxed tool can read everything in it.**
   Add this line to `~/.config/verso/server.env`, creating the directory and file if needed.
   If `VERSO_TOOL_READ` already lists other directories, append `,/models` to the comma-separated list.

   ```ini
   VERSO_TOOL_READ=/models
   ```

4. Restart the station, install the tool, set the model path and turn off GPU use before activating it.

   ```sh
   systemctl --user restart verso-station
   verso tools install /usr/share/verso/tools/transcribe
   verso tools settings verso/transcribe model=/models/ggml-large-v3-turbo.bin gpu=false
   verso tools activate verso/transcribe
   ```

5. Replace `talk.ogg` with the path to your recording and run the tool.

   ```sh
   verso run verso/transcribe media=talk.ogg -o out
   ```

   Open the text file at the path Verso CLI prints. For `talk.ogg`, that’s `out/talk.txt`.
   The tool detects the language. Add `language=en` to specify English or `format=srt` to get subtitles.

To use the GPU later, make sure your whisper.cpp build supports it. On Ubuntu 26.04, install the backend for your
GPU, such as `libggml0-backend-vulkan` or `libggml0-backend-hip`. Then run
`verso tools settings verso/transcribe gpu=true` and repeat the last step.

## Sound, video and files

| Tool | What it does | Needs |
|---|---|---|
| `verso/extract-audio` | Save the first audio track of a video as WAV or MP3 | `ffmpeg` |
| `verso/convert-media` | Trim or convert media, extract audio or save a video frame as an image. Outputs MP4, WebM, GIF, PNG, MP3, M4A or WAV | `ffmpeg` |
| `verso/join-media` | Combine clips into one MP4 or audio tracks into one file in the order you choose. The first clip sets the size and frame rate | `ffmpeg`, `python3` |
| `verso/add-audio` | Mix music, speech or effects into a video or replace its soundtrack | `ffmpeg`, `python3` |
| `verso/document-text` | Extract a UTF-8 text file from a PDF or DOCX and save images of pages without text. Also lets the station [read documents in chat](../../../docs/tools.md#documents-in-chat) | `poppler-utils`, `python3` |
| `verso/run-python` | Run Python 3 in a sandbox without internet access to calculate values, analyze tables or draw charts | `python3`, optionally `numpy`, `pandas` and `matplotlib` |
| `verso/fetch-media` | Download a video or its audio from a public page or direct link. The tool cannot reach your home network | `yt-dlp`, `ffmpeg`, `python3`, `slirp4netns` |

## Models

Check each model’s license for your intended use. For running servers, set `VERSO_CHAT_URL` or `VERSO_COMFYUI_URL`
in `~/.config/verso/server.env` and run `systemctl --user restart verso-station`.

| Tool | What it does | Needs | Settings |
|---|---|---|---|
| `verso/ask` | Ask the station’s chat model a question with optional documents or images. Use `json` to return fields for a [pipeline step](../../../docs/pipelines.md#a-step-that-decides-what-is-next) | A chat engine and, for images, a vision model | — |
| `verso/transcribe` | Turn speech in audio or video into text, SRT or VTT subtitles, or JSON with timings | `ffmpeg`, `whisper-cli` and a [ggml model](#transcribe-your-first-recording) | `model` (required file path under `VERSO_TOOL_READ`), `threads`, `gpu` |
| `verso/image` | Generate an image from a prompt with Z-Image Turbo | [ComfyUI](../../../docs/engines.md#comfyui) and [Comfy-Org’s model files](https://huggingface.co/Comfy-Org/z_image_turbo/tree/main/split_files) listed below | `diffusion_model`, `text_encoder`, `vae`, `steps` |
| `verso/image-edit` | Edit an image with text instructions using Qwen-Image-Edit 2511 | ComfyUI and the Qwen-Image-Edit files below | `diffusion_model`, `text_encoder`, `vae`, `steps` |
| `verso/upscale` | Increase an image’s resolution with an upscaling model | ComfyUI and a model in `upscale_models`, such as `4x-UltraSharp.safetensors` | `model` |

Put each file into the folder of ComfyUI’s `models` that stands before its name.

**Z-Image Turbo** uses `diffusion_models/z_image_turbo_bf16.safetensors`, `text_encoders/qwen_3_4b.safetensors` and
`vae/ae.safetensors`.

**Qwen-Image-Edit 2511** uses
`diffusion_models/qwen_image_edit_2511_fp8_e4m3fn_scaled_lightning_comfyui_4steps_v1.0.safetensors`,
`text_encoders/qwen_2.5_vl_7b_fp8_scaled.safetensors` and `vae/qwen_image_vae.safetensors`.

## The web

| Tool | What it does | Needs |
|---|---|---|
| `verso/web-search` | Search the web and return titles, links and descriptions | SearXNG on `127.0.0.1:8888` and `tools.trust` to install the tool |
| `verso/web-read` | Extract the main text of up to three public pages. For long pages, keep the opening and relevant passages in page order | `verso-web-read` from the Ubuntu package, `slirp4netns` |

SearXNG reads search results pages instead of using the search engines’ APIs. Their terms usually forbid this.
The station administrator decides whether to enable search.

To set up both tools with Docker Compose, copy the SearXNG configuration first so the secret stays outside the package.

```sh
cp -r /usr/share/verso/tools/web-search/searxng ~/searxng && cd ~/searxng
echo "SEARXNG_SECRET=$(openssl rand -hex 32)" >.env
docker compose up -d
verso tools install /usr/share/verso/tools/web-search && verso tools activate verso/web-search
verso tools install /usr/share/verso/tools/web-read && verso tools activate verso/web-read
```

If searches stop returning results, update SearXNG from `~/searxng` with `docker compose pull && docker compose up -d`.
