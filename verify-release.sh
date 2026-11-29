#!/usr/bin/env bash
# Run on the target Arch / Hyprland workstation (with Rust and GTK4 headers).
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
for tool in cargo rustc pkg-config; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "Missing build tool: $tool" >&2
    exit 1
  fi
done
for dependency in gtk4 gtk4-layer-shell-0; do
  if ! pkg-config --exists "$dependency"; then
    echo "Missing development package: $dependency" >&2
    exit 1
  fi
done

echo '[1/4] Format check'
cargo fmt --all -- --check
echo '[2/4] Rust tests'
cargo test
echo '[3/4] Clippy (all targets)'
cargo clippy --all-targets -- -D warnings
echo '[4/4] Release build'
cargo build --release
./target/release/jushot --version
./target/release/jushot --help >/dev/null
./target/release/jushot --list-presets >/dev/null

printf '\nOptional runtime dependencies:\n'
for tool in hyprctl wl-copy wf-recorder ffmpeg ffprobe pactl notify-send; do
  if command -v "$tool" >/dev/null 2>&1; then
    printf '  OK       %s\n' "$tool"
  else
    printf '  MISSING  %s\n' "$tool"
  fi
done
printf '\nBuild checks passed. A manual live Wayland capture/recording test is still required.\n'
