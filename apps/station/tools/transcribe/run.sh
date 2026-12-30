#!/bin/sh
# verso/transcribe: any audio or video -> 16 kHz mono WAV (ffmpeg) -> whisper-cli (whisper.cpp).
# Arguments: MEDIA OUTPUT_BASE FORMAT LANGUAGE MODEL THREADS GPU
set -eu
media=$1 base=$2 format=$3 language=$4 model=$5 threads=$6 gpu=$7
case $format in
    txt | srt | vtt) flag=-o$format ;;
    json) flag=-oj ;;
    *) echo "unknown format: $format" >&2; exit 2 ;;
esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
ffmpeg -nostdin -loglevel error -i "$media" -vn -ac 1 -ar 16000 -c:a pcm_s16le "$work/audio.wav"
set -- -m "$model" -f "$work/audio.wav" -l "$language" -t "$threads" -np "$flag" -of "$base"
[ "$gpu" = true ] || set -- "$@" --no-gpu
whisper-cli "$@" >/dev/null
