# Build dist\jushot with GTK's files next to the program.
# Needs a GTK 4 build from https://github.com/wingtk/gvsbuild/releases
param([string]$Gtk = "C:\gtk")
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..\..")

cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
$out = "dist\jushot"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force "$out\share\glib-2.0" | Out-Null
Copy-Item target\release\jushot.exe $out
Copy-Item "$Gtk\bin\*.dll" $out
Copy-Item -Recurse "$Gtk\share\glib-2.0\schemas" "$out\share\glib-2.0\"
if (Test-Path "$Gtk\lib\gdk-pixbuf-2.0") {
    New-Item -ItemType Directory -Force "$out\lib" | Out-Null
    Copy-Item -Recurse "$Gtk\lib\gdk-pixbuf-2.0" "$out\lib\"
}
Compress-Archive -Force $out dist\Jushot-windows-x86_64.zip
