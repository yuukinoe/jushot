#!/usr/bin/env bash
# Drive a built jushot on a real macOS or Windows desktop (Git Bash) and check
# what it produces. Usage: ci/smoke.sh PATH_TO_JUSHOT OUTPUT_FOLDER
set -uo pipefail
jushot="$1"; out="$2"; here="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$out"
failed=0
if [[ "$(uname)" == Darwin ]]; then
  shots="$HOME/Pictures/Screenshots"; videos="$HOME/Movies/Jushot"; config="$HOME/.config/jushot"
  cache="$HOME/Library/Caches/jushot"
  # The machine has no GPU, and OpenGL emulation takes a second per frame.
  export GSK_RENDERER=cairo
  screen() { screencapture -x "$out/$1.png"; }
  key() { osascript -e "tell application \"System Events\" to key code $([[ $1 == enter ]] && echo 36 || echo 53)"; }
  drag() { cliclick -w 60 "dd:$1,$2" "dm:$(( ($1+$3)/2 )),$(( ($2+$4)/2 ))" "dm:$3,$4" "du:$3,$4"; }
else
  shots="$(cygpath "$(powershell -NoProfile -c '[Environment]::GetFolderPath("MyPictures")' | tr -d '\r')")/Screenshots"
  videos="$(cygpath "$(powershell -NoProfile -c '[Environment]::GetFolderPath("MyVideos")' | tr -d '\r')")/Jushot"
  config="$(cygpath "$APPDATA")/jushot"; cache="$(cygpath "$LOCALAPPDATA")/jushot"
  input() { powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$here/input.ps1")" "$@"; }
  screen() { input screen "$(cygpath -w "$out")\\$1.png"; }
  key() { input key "$1"; }
  drag() { input drag "$@"; }
fi

count() { find "$1" -maxdepth 1 -name "Jushot_*.$2" 2>/dev/null | wc -l | tr -d ' '; }
# check NAME FOLDER EXTENSION EXPECTED_COUNT SECONDS
check() {
  for _ in $(seq 1 $(($5 * 4))); do
    [[ "$(count "$2" "$3")" -ge "$4" ]] && { echo "ok: $1"; return; }
    sleep 0.25
  done
  echo "FAILED: $1"; failed=1
}

"$jushot" --version || failed=1
mkdir -p "$config"
printf 'audio=off\nfps=30\ncountdown=0\nencoder=cpu\ncodec=h264\nindicator=true\n' > "$config/recording.conf"

# Keep the resident's messages, which a normal launch discards.
"$jushot" --warm > "$out/resident.log" 2>&1 & resident=$!
sleep 5

"$jushot" --all-monitors --output save
check "whole desktop saved" "$shots" png 1 15

# The first overlay loads fonts and shaders, which is slow without a GPU.
"$jushot" --output save; sleep 12; screen overlay
drag 200 200 600 500
check "dragged region saved" "$shots" png 2 10

"$jushot" --annotate --output save; sleep 3; screen annotate
key enter
check "annotated capture finished with Enter" "$shots" png 3 10

"$jushot" --output save; sleep 3; screen before-escape; key escape; sleep 1; screen after-escape
"$jushot" --pin; sleep 3; drag 150 150 500 400; sleep 2; screen pin
"$jushot" --history; sleep 3; screen history
[[ "$(uname)" == Darwin ]] && { ps -o pid,pcpu,time,command -p $resident; sample jushot 1 2>/dev/null | cut -c1-160 | sed -n 20,70p; } # TEMPORARY

"$jushot" --record; sleep 3; screen record
key enter; sleep 6; screen recording
"$jushot" --pause-recording; sleep 3; "$jushot" --resume-recording; sleep 3
"$jushot" --stop-recording
check "recording saved" "$videos" mp4 1 20
sleep 3; screen review

"$jushot" --gui > "$out/gui.log" 2>&1 & gui=$!
sleep 8; screen gui
if kill -0 $gui; then echo "ok: main window open"; kill $gui; else echo "FAILED: main window"; cat "$out/gui.log"; failed=1; fi

# Quitting also has to work while a capture is open.
"$jushot" --annotate; sleep 3
"$jushot" --quit
for _ in $(seq 1 40); do kill -0 $resident 2>/dev/null || break; sleep 0.25; done
if kill -0 $resident 2>/dev/null; then
  echo "FAILED: resident still runs after --quit"; failed=1
  [[ "$(uname)" == Darwin ]] && sample jushot 2 2>/dev/null | head -80
  kill $resident
else
  echo "ok: quit"
fi
cp "$shots"/Jushot_*.png "$videos"/Jushot_*.mp4 "$cache"/*.log "$out/" 2>/dev/null
for video in "$out"/*.mp4; do
  ffprobe -v error -show_entries stream=codec_name,width,height:format=duration -of default=nw=1 "$video" || failed=1
done
echo "--- resident.log"; cat "$out/resident.log"
if grep -E "CRITICAL|panicked" "$out/resident.log" >/dev/null; then
  echo "FAILED: the resident reported errors"; failed=1
fi
exit $failed
