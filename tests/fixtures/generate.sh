#!/bin/sh
# Regenerate the synthetic speech fixtures (macOS only: uses `say` and `ffmpeg`).
set -eu
cd "$(dirname "$0")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

say -v Samantha -o "$tmp/hello.aiff" "Hello world. This is a voice typing test."
say -v Samantha -o "$tmp/settings.aiff" "Please open the settings page and check the microphone. The meeting starts at three thirty."
say -v Samantha -o "$tmp/short.aiff" "Hello world."

ffmpeg -hide_banner -loglevel error -y -i "$tmp/hello.aiff" -ar 16000 -ac 1 -c:a pcm_s16le speech_en_hello.wav
ffmpeg -hide_banner -loglevel error -y -i "$tmp/settings.aiff" -ar 16000 -ac 1 -c:a pcm_s16le speech_en_settings.wav
ffmpeg -hide_banner -loglevel error -y -i "$tmp/short.aiff" -ar 44100 -ac 2 -c:a pcm_s16le speech_en_hello_44k_stereo.wav
