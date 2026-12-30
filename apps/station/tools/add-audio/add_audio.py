#!/usr/bin/env python3
"""Put a sound on a video: add_audio.py OUTPUT_DIR VIDEO SOUND VOLUME ORIGINAL_VOLUME START [loop]

The result is as long as the video: a longer sound is cut with a short fade, a shorter one is followed by silence.
The picture is copied as it is when MP4 players take its codec, and encoded to H.264 otherwise."""
import json
import os
import subprocess
import sys

INPUT = ["-protocol_whitelist", "file", "-format_whitelist",
         "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpegts,mpeg,flv,asf,ogg,wav,mp3,flac,aac,gif"]
EVEN = "aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo"
FADE = 0.5
COPIED = {"h264": [], "hevc": ["-tag:v", "hvc1"], "av1": []}   # Apple players take HEVC only under this tag


def fail(message):
    print(message, file=sys.stderr)
    sys.exit(1)


def probe(what, path):
    """The picture stream of a file (None without one), whether it has sound, and its seconds."""
    said = subprocess.run(["ffprobe", "-v", "error", *INPUT, "-of", "json", "-show_format", "-show_streams", path],
                          capture_output=True, text=True)
    if said.returncode:
        fail(f"the {what} is not a video or a sound: {said.stderr.strip()[-300:]}")
    data = json.loads(said.stdout)
    streams = data.get("streams", [])
    # The cover of a track is a picture too, but not a video.
    video = next((s for s in streams if s.get("codec_type") == "video"
                  and not s.get("disposition", {}).get("attached_pic")), None)
    sound = any(s.get("codec_type") == "audio" for s in streams)
    # The sound of a video may outlast its picture, so the picture is asked first; webm tells only the whole length.
    seconds = float((video or {}).get("duration") or data.get("format", {}).get("duration") or 0)
    return video, sound, seconds


def graph(total, sound_seconds, volume, original, start, loop):
    """The filters of ffmpeg: the new sound in its place, over the video's own when `original` is above zero."""
    room = total - start
    new = f"[1:a:0]{EVEN},volume={volume},atrim=duration={room:.3f},asetpts=PTS-STARTPTS"
    if loop or sound_seconds > room:
        fade = min(FADE, room / 2)
        new += f",afade=t=out:st={room - fade:.3f}:d={fade:.3f}"
    new += f",adelay={round(start * 1000)}:all=1,apad,atrim=duration={total:.3f}"
    if not original:
        return new + "[a]"
    own = f"[0:a:0]{EVEN},volume={original},apad,atrim=duration={total:.3f}"
    # Two loud sounds together would clip.
    return f"{new}[new];{own}[own];[own][new]amix=inputs=2:normalize=0,alimiter=limit=0.95:level=disabled[a]"


def main():
    output, video, sound, volume, original, start, *loop = sys.argv[1:]
    volume, original, start = float(volume), float(original), float(start)
    picture, own_sound, total = probe("video", video)
    _, has_sound, sound_seconds = probe("sound", sound)
    if not picture:
        fail("the video has no picture: to join sound files use verso/join-media")
    if not has_sound:
        fail("the sound file has no sound in it")
    if not total:
        fail("the length of the video is not known")
    if start >= total:
        fail(f"the sound starts at {start:g} s, but the video ends at {total:.1f} s")
    codec = picture.get("codec_name")
    if codec in COPIED:
        encode = ["-c:v", "copy", *COPIED[codec]]
    else:
        encode = ["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p", "-c:v", "libx264", "-preset", "veryfast", "-crf", "20"]
    command = ["ffmpeg", "-nostdin", "-v", "error", "-y", "-progress", "pipe:1", *INPUT, "-i", video,
               *(["-stream_loop", "-1"] if loop else []), *INPUT, "-i", sound,
               "-filter_complex", graph(total, sound_seconds, volume, original if own_sound else 0, start, bool(loop)),
               "-map", f"0:{picture['index']}", "-map", "[a]", *encode, "-c:a", "aac", "-b:a", "192k",
               "-t", f"{total:.3f}", "-movflags", "+faststart", os.path.join(output, "with-sound.mp4")]
    work = subprocess.Popen(command, stdout=subprocess.PIPE, text=True)
    for line in work.stdout:
        name, _, value = line.strip().partition("=")
        if name == "out_time_us" and value.isdigit():
            print(json.dumps({"verso": "progress", "value": round(min(0.99, int(value) / 1e6 / total), 3)}), flush=True)
    if work.wait():
        fail("ffmpeg could not put the sound on the video")
    print(json.dumps({"verso": "result", "value": {"seconds": round(total, 1)}}))


if __name__ == "__main__":
    main()
