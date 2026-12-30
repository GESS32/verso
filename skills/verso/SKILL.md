---
name: verso
description: Runs AI and media tools on the user's own Verso Station, this computer or another one, through the `verso` command. The official tools generate and edit images, upscale, transcribe speech, add sound to a video, convert and join media, read documents and web pages, and ask the station's local model; a station may have others, such as video, music, speech or 3D, so check its list before promising a result. Use when the user mentions Verso or their station, or wants any of this done and the `verso` command is installed, also when ffmpeg or another local tool for the job is missing. Not for developing Verso itself, nor for charts and graphics that are better drawn with code.
license: MPL-2.0
compatibility: Needs the `verso` command and a running Verso Station, on this computer or on another one that it is paired with.
---

# Verso Station

`verso` sends files to the user's station, runs a tool there and brings the results back. The station may be this computer
or another one; if it is another, this one needs no GPU, models or ffmpeg. Every station has its own set of tools, so take
tool IDs and fields from the station rather than from memory or from the examples here.

## Run a tool

```sh
verso tools list                    # what this station can do, one tool per line
verso tools view verso/add-audio    # its fields, its engine and a command to start it
verso run verso/add-audio video=clip.mp4 audio=music.mp3 volume=0.3 -o out.mp4
```

`verso run` uploads, waits and downloads. Fields are `NAME=VALUE`:

- A file field takes a local path. A field that takes several files is repeated: `clips=a.mp4 clips=b.mp4`.
- Quote text for the shell. Long text goes in as JSON from a file: `--input fields.json`.
- Write a prompt in the language its field asks for, usually English, whatever language the user speaks.

`-o` with an extension (`out.mp4`) names the result, and that file must not exist yet. `-o results` is a directory
where files keep their own names. Stdout is the list of saved paths, or the answer itself when a tool makes no files.
Use the printed paths: a result of another type keeps its own extension. With `--json` it prints the run and its files as one object.

Look at the result before you report it, as far as you can, and say what you could not check, such as how it sounds.

## Ask before stopping the user's work

The GPU holds one engine at a time. Starting another stops the one that runs now, which may be a chat model that the
user, or you, are working with. So the station asks first: `verso run` exits with code 3 and the run stays in the queue.
This is a question for the user, not an error to work around.

1. See what is running with `verso station status`. When `tools view` names an engine and another one is running, you
   can ask before you start.
2. Tell the user what will stop and what it is for, and wait for the answer.
3. Yes: `verso runs allow-engine-switch RUN_ID`, then wait and download as below. No: `verso runs cancel RUN_ID`,
   because a run left in the queue starts by itself once the GPU is free.

`--allow-engine-switch`, `--yes` and `verso station stop` give this consent in the user's name. Use them only after the
user has agreed, and only for the work they agreed to.

## Long runs

Some jobs take longer than your shell allows. Give `verso run` a `--timeout` a little shorter than the limit of your own shell, or
run it in the background. At the timeout it exits with code 124 and the work goes on, so continue with the same run:

```sh
verso runs wait RUN_ID --timeout 5m
verso runs download RUN_ID --output-dir results
```

Starting it again would do the work twice. If you lost the ID, it is in `verso runs list`.

## Several steps or many files

- **A chain:** pass the file one `verso run` saved to the next one.
- **A ready pipeline:** `verso pipelines templates` lists them, `verso pipelines templates ID` shows the fields, and
  `verso pipelines run ID NAME=VALUE -o results` runs one. Look here first for a job of several steps.
- **Many runs at once:** `verso runs create` starts one and prints its ID without waiting. The station orders the queue
  so that engines switch less. Here files go in as `--file NAME=PATH` and the other fields as JSON in `--input`.
- **A question to the station's model:** `verso chat "QUESTION"`.

## When something fails

| Exit code | Meaning | What to do |
|---|---|---|
| 1 | The run failed | Read the message; it comes from the tool |
| 2 | Wrong fields or arguments | The message names the right ones |
| 3 | The user must decide, or the station is busy | Read the reason. If another engine would stop, see above; if the station is busy, wait |
| 4 | No access | `verso doctor` tells a missing permission from a wrong token or another key of the station. If a new sign-in is needed, ask the user to do it in their own terminal: codes and tokens do not belong in the chat |
| 5 | The station did not answer | `verso doctor` shows which address or token fails |
| 124 | `--timeout` passed | The run goes on: `verso runs wait` |

- **Code 5 inside a sandbox** often means that the sandbox blocks the network. Ask for network access for `verso`
  before you decide that the station is off.
- **No suitable tool, or it is `[unavailable]`:** say so and offer what the station can do. Installing tools changes the
  station, so that is the user's decision.
- **No `verso` command, or no station found:** tell the user. On the station itself its service may not be running; another
  computer must be paired first.

If the station cannot do the job, ask before you send the files to a cloud service instead: people often run a station
to keep them at home.
