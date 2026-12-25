#!/usr/bin/env bash
# Build dist/Jushot.app with GTK inside. Needs: brew install gtk4 dylibbundler
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.."

cargo build --release --locked
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
app=dist/Jushot.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources/share/glib-2.0"
cp target/release/jushot "$app/Contents/MacOS/jushot"
# Homebrew builds its libraries for the macOS version they are installed on.
minimum="$(sw_vers -productVersion | cut -d. -f1).0"
sed -e "s/@VERSION@/$version/" -e "s/@MINIMUM@/$minimum/" \
  packaging/macos/Info.plist > "$app/Contents/Info.plist"
cp -R "$(brew --prefix)/share/glib-2.0/schemas" "$app/Contents/Resources/share/glib-2.0/"

dylibbundler --overwrite-files --bundle-deps --create-dir \
  --search-path "$(brew --prefix)/lib" \
  --fix-file "$app/Contents/MacOS/jushot" \
  --dest-dir "$app/Contents/Frameworks" --install-path @executable_path/../Frameworks/ < /dev/null

# Rewriting library paths invalidates signatures, and Apple silicon refuses to
# run unsigned code. This is an ad-hoc signature, not a developer identity.
codesign --force --deep --sign - "$app"
"$app/Contents/MacOS/jushot" --version
ditto -c -k --keepParent "$app" "dist/Jushot-macos-$(uname -m).zip"
