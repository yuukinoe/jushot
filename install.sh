#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
BINARY="$PROJECT_DIR/target/release/jushot"
DESTINATION="/usr/local/bin/jushot"

if ! command -v cargo >/dev/null 2>&1; then
    echo "Error: cargo is not installed or not in PATH." >&2
    exit 1
fi

if [[ ! -f "$PROJECT_DIR/Cargo.toml" ]]; then
    echo "Error: Cargo project not found at: $PROJECT_DIR" >&2
    exit 1
fi

echo "Building Jushot (OCR models will be downloaded on the first build if missing)..."
cd "$PROJECT_DIR"
cargo build --release

if [[ ! -x "$BINARY" ]]; then
    echo "Error: build completed, but executable was not found: $BINARY" >&2
    exit 1
fi

# Do not stop a working installation until the new release has built.
if command -v jushot >/dev/null 2>&1; then
    echo "Stopping existing Jushot instance..."
    jushot --quit || echo "Warning: Jushot could not be stopped." >&2
fi

echo "Installing Jushot..."
sudo install -m755 "$BINARY" "$DESTINATION"

if ! command -v wf-recorder >/dev/null 2>&1; then
    echo "Warning: screen recording requires wf-recorder (pacman -S wf-recorder)." >&2
fi


if ! command -v ffmpeg >/dev/null 2>&1; then
    echo "Warning: ffmpeg CLI not found; recording encoder selection and trimming require FFmpeg." >&2
fi
if ! command -v ffprobe >/dev/null 2>&1; then
    echo "Warning: ffprobe is required for post-recording preview and trimming." >&2
fi
if ! command -v pactl >/dev/null 2>&1; then
    echo "Warning: pactl not found; microphone/system audio selection will be unavailable." >&2
fi

echo "Installed successfully:"
echo "$DESTINATION"
