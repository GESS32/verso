#!/usr/bin/env python3
"""Join videos or sound files into one, in their order: join.py OUTPUT_DIR FORMAT FILE...

Clips differ in size, frame rate and sound, so they are decoded and encoded again rather than copied. The first clip
sets the size and the frame rate; another shape gets black bars, a clip without sound gets silence."""
import json
import os
import subprocess
import sys

INPUT = ["-protocol_whitelist", "file", "-format_whitelist",
         "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpegts,mpeg,flv,asf,ogg,wav,mp3,flac,aac,gif"]
SOUND = {"mp3": ["-c:a", "libmp3lame", "-q:a", "2"], "m4a": ["-c:a", "aac", "-b:a", "192k"],
         "wav": ["-c:a", "pcm_s16le", "-rf64", "auto"]}


def fail(message):
    print(message, file=sys.stderr)
    sys.exit(1)


def probe(number, path):
    """What a clip has: its picture with the size as shown, whether it has sound, and the seconds."""
    said = subprocess.run(["ffprobe", "-v", "error", *INPUT, "-of", "json", "-show_format", "-show_streams", path],
                          capture_output=True, text=True)
    if said.returncode:
        fail(f"file {number} is not a video or a sound: {said.stderr.strip()[-300:]}")
    data = json.loads(said.stdout)
    streams = data.get("streams", [])
    # The cover of a track is a picture too, but not a video.
    video = next((s for s in streams if s.get("codec_type") == "video"
                  and not s.get("disposition", {}).get("attached_pic")), None)
    sound = any(s.get("codec_type") == "audio" for s in streams)
    size, rate = None, None
    if video:
        size = (video["width"], video["height"])
        turned = next((d["rotation"] for d in video.get("side_data_list", []) if "rotation" in d), 0)
        if int(turned) % 180:
            size = size[::-1]
        # A variable frame rate may be told as something absurd.
        top, _, bottom = video.get("avg_frame_rate", "0/0").partition("/")
        rate = f"{top}/{bottom}" if int(bottom or 0) and 1 <= int(top) / int(bottom) <= 120 else "30"
    seconds = float(data.get("format", {}).get("duration") or (video or {}).get("duration") or 0)
    return {"index": video["index"] if video else None, "size": size, "rate": rate, "sound": sound, "seconds": seconds}


def graph(clips, picture):
    """The filters of ffmpeg: every clip brought to one shape, then all of them one after another."""
    parts, order = [], ""
    sound = any(c["sound"] for c in clips)
    if picture:
        width, height = (max(2, n // 2 * 2) for n in clips[0]["size"])
        shape = (f"scale={width}:{height}:force_original_aspect_ratio=decrease:force_divisible_by=2,"
                 f"pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={clips[0]['rate']},format=yuv420p")
    for i, clip in enumerate(clips):
        if picture:
            parts.append(f"[{i}:{clip['index']}]{shape}[v{i}]")
            order += f"[v{i}]"
        if sound:
            even = "aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo"
            silence = f"anullsrc=r=48000:cl=stereo,atrim=duration={clip['seconds']},{even}"
            parts.append((f"[{i}:a:0]{even}" if clip["sound"] else silence) + f"[a{i}]")
            order += f"[a{i}]"
    parts.append(f"{order}concat=n={len(clips)}:v={int(picture)}:a={int(sound)}"
                 + ("[v]" if picture else "") + ("[a]" if sound else ""))
    return ";".join(parts), sound


def main():
    output, kind, *paths = sys.argv[1:]
    clips = [probe(i + 1, path) for i, path in enumerate(paths)]
    picture = kind == "mp4"
    lacks = [str(i + 1) for i, c in enumerate(clips) if not (c["size"] if picture else c["sound"])]
    if lacks:
        fail(f"no {'picture' if picture else 'sound'} in file {', '.join(lacks)}"
             + ("; choose a sound format to join only the sound" if picture else ""))
    silent = [str(i + 1) for i, c in enumerate(clips) if not c["sound"] and not c["seconds"]]
    if silent and any(c["sound"] for c in clips):
        fail(f"the length of file {', '.join(silent)} is not known, so it cannot get silence of that length")
    total = sum(c["seconds"] for c in clips)
    filters, sound = graph(clips, picture)
    target = os.path.join(output, f"joined.{kind}")
    command = ["ffmpeg", "-nostdin", "-v", "error", "-y", "-progress", "pipe:1"]
    for path in paths:
        command += [*INPUT, "-i", path]
    command += ["-filter_complex", filters]
    if picture:
        command += ["-map", "[v]", "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-movflags", "+faststart"]
    if sound:
        command += ["-map", "[a]", *(SOUND["m4a"] if picture else SOUND[kind])]
    work = subprocess.Popen([*command, target], stdout=subprocess.PIPE, text=True)
    for line in work.stdout:
        name, _, value = line.strip().partition("=")
        if name == "out_time_us" and value.isdigit() and total:
            print(json.dumps({"verso": "progress", "value": round(min(0.99, int(value) / 1e6 / total), 3)}), flush=True)
    if work.wait():
        fail("ffmpeg could not join the files")
    print(json.dumps({"verso": "result", "value": {"seconds": round(total, 1)}}))


if __name__ == "__main__":
    main()
