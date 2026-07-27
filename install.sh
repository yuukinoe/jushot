#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
BINARY="$PROJECT_DIR/target/release/jushot"
DESTINATION="/usr/local/bin/jushot"

if command -v jushot >/dev/null 2>&1; then
    echo "Stopping existing Jushot instance..."
    jushot --quit || echo "Warning: Jushot could not be stopped." >&2
fi

if ! command -v cargo >/dev/null 2>&1; then
    echo "Error: cargo is not installed or not in PATH." >&2
    exit 1
fi

if [[ ! -f "$PROJECT_DIR/Cargo.toml" ]]; then
    echo "Error: Cargo project not found at: $PROJECT_DIR" >&2
    exit 1
fi

echo "Building Jushot..."
cd "$PROJECT_DIR"
cargo build --release

if [[ ! -x "$BINARY" ]]; then
    echo "Error: build completed, but executable was not found: $BINARY" >&2
    exit 1
fi

echo "Installing Jushot..."
sudo install -m755 "$BINARY" "$DESTINATION"

echo "Installed successfully:"
echo "$DESTINATION"
