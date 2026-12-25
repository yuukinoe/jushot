# jushot

Screenshot, annotation, OCR, scrolling capture, comparison and screen recording tool for Hyprland,
macOS and Windows.

jushot supports multi-monitor selections, rectangles, arrows, text,
pixelation, Gaussian blur, window-aware selection, numbered steps, and pixel color picking. Capture is handled by
`libwayshot`; `grim` is not required. The floating tool palette uses
Cairo-drawn vector icons and needs no icon theme or extra fonts.

## Build

```sh
nix develop
cargo build --release
```

Run it with:

```sh
./target/release/jushot
```

Build the Nix package:

```sh
nix build
./result/bin/jushot
```

## macOS and Windows

All commands and options below work on macOS and Windows too. The differences:

| | Linux | macOS | Windows |
|---|---|---|---|
| Screenshots | `~/Pictures/Screenshots` | `~/Pictures/Screenshots` | `Screenshots` in your Pictures folder |
| Recordings | `~/Videos/Jushot` | `~/Movies/Jushot` | `Jushot` in your Videos folder |
| Settings | `~/.config/jushot` | `~/.config/jushot` | `%APPDATA%\jushot` |
| Recorder | wf-recorder | FFmpeg | FFmpeg |
| GPU encoders | NVENC, VAAPI | VideoToolbox | NVENC, Quick Sync, AMF |

- **FFmpeg** is needed for recording, trimming and animations:
  `brew install ffmpeg` or `winget install Gyan.FFmpeg`.
- **macOS permissions:** the first capture asks for *Screen & System Audio
  Recording*. Allow it, run `jushot --quit`, and capture again. The *Mic* and
  *Mix* audio modes also ask for the microphone. Desktop audio needs macOS 14.6.
- **Pausing** a recording leaves no gap: the parts are joined when it stops.
- **Shortcuts:** there is no compositor configuration to bind keys in. Use the
  Shortcuts app on macOS (*Run Shell Script*), or a shortcut file with a
  *Shortcut key* on Windows, to run for example `jushot --annotate`.
- The review window cannot play the video inside when GTK was built without
  GStreamer, which is the case for Homebrew and gvsbuild. **Open file** and
  trimming still work.

Every CI run attaches ready-to-use builds, `Jushot-macos-arm64` and
`Jushot-windows-x86_64`. They are not signed with a developer certificate, so
macOS and Windows warn on the first start.

To build on macOS:

```sh
brew install gtk4 pkgconf ffmpeg dylibbundler
cargo build --release          # target/release/jushot
packaging/macos/bundle.sh      # dist/Jushot.app, with GTK inside
```

To build on Windows, install Rust (MSVC) and unpack a `GTK4_Gvsbuild_*_x64.zip`
from [gvsbuild](https://github.com/wingtk/gvsbuild/releases) to `C:\gtk`:

```powershell
$env:PATH = "C:\gtk\bin;$env:PATH"
$env:PKG_CONFIG_PATH = "C:\gtk\lib\pkgconfig"
$env:LIB = "C:\gtk\lib;$env:LIB"
packaging\windows\bundle.ps1   # dist\jushot, with GTK inside
```

## Usage

```text
p / c       quick capture (drag = region; Shift+click = detected window; click = monitor)
x           refine crop (drag region / move it / resize corners; Enter = chosen output mode)
e           edit existing annotation: select, move, resize
Ctrl+Z      undo annotation edit
Ctrl+Shift+Z / Ctrl+Y redo annotation edit
Ctrl+P      pin current selection, or arm Pin mode and drag a region
Ctrl+H      open searchable saved capture history
Ctrl+S      save the current screenshot as a flattened PNG
r           rectangle
z           arrow
u           live pixelation
b           Gaussian blur
g           permanent opaque redaction (not reversible blur)
o           OCR: select region or extract text from current crop
d           delayed screenshot: hide overlay, capture again after 3 seconds
t           text
s           numbered step
v           switch to recording mode (from screenshot palette)
Delete      remove the selected annotation
Enter       finish according to the --output mode
Escape      cancel
mouse wheel change loupe zoom
```

The floating palette can be moved by dragging the six-dot handle. Hovering a
control displays its name and shortcut; click a color dot to change the
annotation color. The currently selected tool and color are visibly marked.

**Editing annotations:** Press **E** or click the cursor icon to select an
existing annotation (any type) without starting a screenshot selection.
Switching to any annotation tool automatically selects the active monitor as
an editing area, so **Enter** exports your annotations even if you have not
made a region selection. To crop afterward, press **P** and drag the desired
region; this exports the final screenshot. Normal region selection remains a
quick capture action and exports immediately on release. A Shift+click snaps
to the window under the pointer when Hyprland reports it as visible; otherwise
it captures the monitor. Clicking **Refine** (or pressing **X**) changes the
crop into an editable selection. Drag anywhere outside the selection to make
another crop, drag within it to move, or drag any corner handle to resize.
Press **Enter** to copy the refined image to the clipboard. Click the quick
capture button or press **P** to return to immediate capture behavior.

Pixelation and Gaussian blur render directly over the frozen screenshot while
editing, including during resizing. Both effects are baked into the exported
image, before vector annotations. They remain editable like other rectangles.
Live previews are cached per effect until the underlying annotation changes.
Hyprland window snapping uses `hyprctl` at capture time; without it, the same
manual region and monitor captures continue working. Overlapping visible
windows are selected by smallest area rather than true stacking order. Drag
inside an annotation to move it. Drag the square corner handles to resize
rectangles, pixelation and blur regions, or drag either arrow endpoint. Double-click
text to edit its content, then press Enter to apply or Escape to discard.
While selected, pick a color in the color picker to recolor an annotation.
Text and numbered steps are movable but currently do not have resize handles.

Undo/redo shortcuts are available while editing. Dragging one item is
recorded as a single undoable action; canceling a drag does not change history.
History is limited to 100 actions and is scoped to the current screenshot.

Right-click cancels the current operation, or closes jushot when idle.
Deleting a numbered step renumbers the remaining steps.

## Main window (`jushot --gui`)

```sh
jushot --gui
```

Opens a ShareX-style window with every tool in one sidebar and your saved
captures beside it. Without `--gui`, jushot behaves as before.

- **Capture and tools:** region, all monitors, annotate, scrolling capture,
  OCR, pin, screen recording, color picker and image comparison. The window
  hides while a capture runs and returns when it has ended.
- **After capture** and **Delay** sit under the grid: save and copy, save only,
  copy only, or save and open, after 0, 1, 3, 5 or 10 seconds.
- **Captures:** search by name and filter by type. Click a capture to open it,
  copy the image or its path, show it in its folder, or move it to the trash.
  Double-click opens it. Ctrl+click a second image to compare two.
- **Settings:** the window's own choices are kept in
  `gui.conf`, beside the other settings. The recording choices are the same ones the
  recording toolbar uses.

The window is drawn with [GPUI](https://www.gpui.rs/). On Linux it needs a
working Vulkan or OpenGL driver, and its Wayland app ID is `com.jukis.jushot.gui`, for
example for a Hyprland rule that makes it float. ShareX features that jushot
has no equivalent for, such as uploads and global hotkeys, are not included.

Building jushot now needs Rust 1.100 or newer. `nix develop` and `nix build`
provide it; elsewhere, `rustup update stable` does.

## Simplified capture interface (v1.0.0-rc.10)

The default screenshot toolbar shows **Select**, **Edit**, **Draw**, **Color**,
**Record**, and **More**, plus a context-aware alternative output action.
Undo/redo remain available
with `Ctrl+Z`, `Ctrl+Shift+Z`, and `Ctrl+Y`, without permanent toolbar buttons.

- **Draw** opens a tray with rectangle, arrow, text, numbered step, a pixelation
  group, and permanent redaction. The pixelation group expands to **Pixelate**
  or **Gaussian blur**.
- **Color** opens a color picker (shade square and hue strip) for any annotation color.
- **Record** is available directly on the main toolbar (`V`).
- **Output destination is a CLI argument**: `--output save`, `--output clipboard`, or
  `--output both` (default). These options are per capture, not saved in settings.
- The toolbar hides whichever output action happens automatically. With
  `--output clipboard` the optional **Save** button is visible; with
  `--output save` an optional **Copy** button appears; in **Both** mode neither
  is necessary. These buttons export only the requested alternate destination.
- Region selection completes immediately; for annotation sessions, press **Enter**
  to complete using the CLI output mode. No Finish button or mode selector.
- **More** contains crop adjustment, OCR, and pinning.
- **Record** mode has an audio toggle, record button, back control and a
  **Settings** tray containing FPS, codec, encoder, countdown and indicator.
- `Esc` closes an open tray before ending the capture session. Clicking
  outside an open tray dismisses it without accidentally drawing on the image.
- The recording preview uses GTK's native video controls, one compact trim
  timeline with two handles, and a single Save clip / Export action.
  The original MP4 remains saved even when no trim is selected. GIF/WebP
  settings only appear if the selected format needs them.

Selecting a region with the Selection tool still performs the original quick
capture behavior. For editing before export, choose an annotation tool or use
**More → Adjust crop**, then press **Enter** when done. Pressing Enter without a
selection captures the current monitor. Annotation tools use an implicit
monitor-sized export region that does not darken other monitors; explicitly
selected crops still dim the outside area.

## Scrolling screenshots and comparison (v0.12.0)

### Guided scrolling screenshot

```sh
jushot --scroll
# or: jushot --preset scroll
```

1. Drag a region containing **only the scrollable content** (avoid browser toolbars,
   sticky page headers, and scrollbars). Hold Shift while clicking to select a detected window; a normal click selects the monitor.
2. Jushot captures the first frame and hides the full-screen selector. The small
   controller stays at the top-right of the desktop.
3. Scroll the target window **down by less than 85% of the selected region's
   height**. Click **+ Add frame**; Jushot briefly hides its own controller,
   takes a fresh Wayland capture, finds the overlapping rows, and appends only
   the new content.
4. Repeat as needed. Choose **Save PNG**, **Copy**, or **Cancel**.

The stitched PNG goes to `~/Pictures/Screenshots/Jushot_*_scroll.png` and is
indexed by History. The compositor is not sent synthetic input; scrolling is
performed manually so applications retain focus and their own scroll behavior.

**Limits:** selection at least 48 × 100 pixels; 80 frames and at most 32 million
output pixels. If scroll movement is too small, the viewport has little texture,
or no reliable overlap exists, Jushot reports the problem instead of silently
stitching an incorrect image. Repeated/identical page elements, fixed headers,
animated elements, and content reflow can defeat automatic matching. This
implementation cannot capture protected surfaces or parts of the page that the
application never rendered. Stop/restart after a monitor layout change.

### Compare screenshots

```sh
jushot --compare
jushot --compare before.png after.png
```

Or open **Ctrl+H → History → Compare** beside a saved screenshot, then select
its counterpart in the comparison window. The split mode shows both screenshots
side by side with a draggable divider. Toggle **Overlay** to align both images
and move the **Blend** slider to fade between them. The overlay intentionally
stretches both previews to the same drawing area; screenshots of different
aspect ratios will be geometrically distorted in overlay mode. Split mode
preserves their individual aspect ratios. Files are not modified. Previews are
capped at 2400 px for responsiveness; the originals are never overwritten.

## Simple capture workflow and presets

Jushot is a capture utility, not a project editor. **Ctrl+S** saves a
flattened PNG. Copy, OCR, and Pin are accessible through the compact toolbar
and keyboard shortcuts. No editable project format is written or loaded.

**Named workflow presets** (no shell commands are executed):

```sh
jushot --list-presets
jushot --preset capture       # capture and save + copy
jushot --preset copy          # copy only, no screenshot saved
jushot --preset annotate      # full-monitor editable capture
jushot --preset ocr           # copy text from a region
jushot --preset pin           # pin capture as floating reference
jushot --preset record        # video capture
jushot --preset history       # open capture history
jushot --preset color         # pick a pixel color
```

Add custom aliases to `~/.config/jushot/presets.conf` (or
`$XDG_CONFIG_HOME/jushot/presets.conf`):

```ini
bug = annotate delay=3
read = ocr delay=5
fast = copy
reference = pin
```

The grammar is `name = action [delay=N]`; delays from 0–60 seconds work for
capture/copy/annotate/OCR/pin. Example: `jushot --preset bug`. An explicit
`--delay 7` overrides the preset delay. Presets cannot execute arbitrary
commands. Other CLI options (`--record`, `--ocr`, `--pin`, `--no-save`,
`--history`) continue working.

## Animated exports and mixed audio (v0.10.0)

Once a recording finishes, the **Recording ready** editor can now export
**GIF** or **animated WebP** directly. Use the existing IN/OUT handles to
choose a segment, select the export format from the menu below the timeline,
then choose the frame rate (8 / 12 / 18 / 24 fps) and maximum width
(480 / 720 / 960 px or original size). GIFs use a generated palette for
better color reproduction; animated WebP uses FFmpeg's `libwebp_anim` encoder.
Both animations loop, contain **no audio**, and are limited to 60 seconds
per export to keep memory use and output size manageable. Animation export
can use the full recording or a trimmed range. MP4 export still requires a
changed IN/OUT selection. Saved animations appear in the local capture history
and can be opened or copied as files (pinning an animated image is not supported).
The original MP4 always remains intact. Export runs asynchronously; closing
the review window cancels active FFmpeg processing and removes partial files.

The recording audio button now cycles through **Off → Mic → Sys → Mix**.
**Mix** captures microphone plus default desktop output as **one mixed audio
track** by temporarily creating a null sink and two loopbacks using `pactl`.
Jushot unloads those modules when the recorder completes or fails. This needs
PipeWire's PulseAudio compatibility (`pipewire-pulse`) or PulseAudio with
`module-null-sink` and `module-loopback` available. If the audio system does
not support the virtual modules, Jushot displays an error; use Mic or Sys.
Mixing does **not** create independent audio tracks or provide per-source gain;
those require a separate capture architecture. Avoid killing Jushot with
SIGKILL while Mix is active, since forced process termination can leave
virtual modules behind. `pactl list short modules` can be used to inspect them.

Pin dragging uses Hyprland cursor-position IPC while the mouse is held down, avoiding movement feedback from GTK widget-local drag coordinates. The command socket is queried only while dragging, with a short timeout. If Hyprland IPC cannot be reached, a fixed-origin GTK offset is used instead.

## Pinned screenshots and capture history (v0.9.0)

- `jushot --pin`: Shift+click a window or drag a region to pin it as a floating,
  always-visible reference **without writing any file**. From the screenshot
  editor, use the pin icon or `Ctrl+P` to pin the current rendered crop.
  If no crop exists yet, Pin switches to region selection and pins the next crop.
- Each reference has a small draggable header with `−` / `+` zoom controls,
  an image-only transparency toggle (100%, 75%, 50%), and `×` to close.
  Drag the PIN header or the image to reposition it with the cursor; the
  header remains readable while the screenshot becomes transparent. Multiple references
  may be opened independently. Pinned images are kept in memory only, not
  restored across application restarts. Active pins are hidden before new
  screenshots and for screen recordings to prevent them appearing in captures.
- `jushot --history`: open the searchable local capture history. It lists up
  to 250 most recent **saved** Jushot screenshots and recordings, with image
  thumbnails and quick Open, Copy (image) and Pin actions. Clipboard-only
  screenshots and private pinned references are not silently saved.
- Screenshots continue saving into `~/Pictures/Screenshots/`, now named
  `Jushot_YYYY-MM-DD_HH-MM-SS.png` to distinguish Jushot files from other
  programs' screenshots. The history only scans these prefixed files and
  `$XDG_VIDEOS_DIR/Jushot/` when configured, or `~/Videos/Jushot/`
  otherwise (including trimmed videos). Existing unprefixed captures
  remain on disk but are not automatically indexed as Jushot-owned files.

## OCR, secure redaction, delayed capture (v0.8.0)

- **OCR**: Run `jushot --ocr`, press **O** in screenshot mode, or click the
  new text-extraction icon. Drag a region, or Shift+click a window to recognize it.
  Recognized text is copied to the clipboard. From an edited image with a
  selection already present, **O** immediately extracts text from that crop.
  OCR runs entirely in Rust using `ocrs` and RTen. On the first source build, the two verified model files (about 12 MB total) are fetched and embedded in the executable; after compilation, **no runtime OCR library, language packs, model files, external command, or internet access are required**. Offline builders can put the weights in `ocr-models/` before building. See `ocr-models/README.md`.

  The supplied recognizer targets Latin/English text. **Polish diacritics are not reliably supported**, unlike the previous Tesseract backend. `JUSHOT_OCR_LANG` is no longer used.

- **Permanent redaction**: Press **G**, drag over private information, and
  export or copy the image. Redacted areas are replaced with **opaque black
  pixels**, not blurred. Redaction runs after all other effects and text on
  export; it can be moved/resized and undone while editing. Do not distribute
  an unredacted original capture, which Jushot cannot remove from other files.
- **Delayed capture**: Press **D** while selecting a screenshot: the overlay
  disappears and returns with a *new* screen capture after 3 seconds.
  Or invoke `jushot --delay 5` to begin a normal capture after 5 seconds.
  `jushot --ocr --delay 10` combines the two. CLI delays support 0–60 seconds.
  This is distinct from the recording countdown.

Build prerequisites (Arch): `curl` and `sha256sum` for the first source build.
No OCR packages are needed at runtime. The compiler embeds the OCR models into Jushot.

## Screen recording (v0.7.0)

Run `jushot --record`, or press **V** / click the recording icon in the
screenshot palette. Drag to select a region, or Shift+click a visible window to select its bounds
(falling back to the active monitor). Press **X** to refine the selection before
recording if needed. Click **Record** (or press **Enter**) to begin. Jushot closes the
selection overlay and shows a countdown before recording starts.

The minimal recording toolbar provides clickable, cycling settings; each choice
is also available via a keyboard shortcut:

| Control | Shortcut | Values |
|---|---|---|
| Audio | **A** | Off → Mic → Sys → Mix (mic + desktop, one track) |
| Frame rate | **F** | 30 → 60 FPS |
| Encoder | **G** | Auto → CPU → GPU |
| Video codec | **C** | H.264 → HEVC → AV1 |
| Countdown | **D** | 3 → 5 → 0 seconds |
| Recording control | **I** | Show / hide |
| Record | **Enter** | Starts countdown, then recording |

These choices are remembered in `$XDG_CONFIG_HOME/jushot/recording.conf`
(or `~/.config/jushot/recording.conf`). Defaults: no audio, 30 FPS, Auto encoder, H.264,
3-second countdown, show recording control.

**During recording**, use the small control at the top-right to pause/resume
or stop. Alternatively, run:

```sh
jushot --pause-recording
jushot --resume-recording
jushot --stop-recording
```

**Important:** Pause/resume uses Linux `SIGSTOP`/`SIGCONT` on `wf-recorder`.
Some audio/video drivers can produce a timestamp gap or A/V discontinuity
after resuming. This is not a frame-accurate segment editor. Stop always resumes
a paused recorder before sending SIGINT to finalize the MP4 file.

- **Auto** detects FFmpeg NVIDIA NVENC or VAAPI encoder candidates
  for the selected H.264, HEVC, or AV1 codec (where a suitable device is accessible).
  If none is detected, a corresponding software encoder is used when available.
  A hardware-start failure is retried once with CPU in Auto mode.
  A codec being listed does **not** guarantee hardware support.
- **GPU** requires a detectable encoder. If none is found, Jushot reports an
  error before closing the selection. **CPU** uses an available software encoder
  for the chosen codec (`libx264`, `libx265`, `libsvtav1` or `libaom-av1`).
- Audio selection requires `pactl` and a compatible PipeWire/PulseAudio source.
  **Mic** uses the default non-monitor source; **Sys** uses the default sink's
  monitor. **Mix** dynamically creates a combined virtual source and tears it
  down when the recording ends; it still produces a single mixed audio track.
- Video is MP4 (H.264, HEVC or AV1), saved in `~/Videos/Jushot/` (or `$XDG_VIDEOS_DIR/Jushot`
  when set to an absolute path).
- On Arch install dependencies such as `sudo pacman -S wf-recorder ffmpeg libpulse`.
  The Nix build wraps these utilities automatically.
- Regions spanning monitors are not supported by the `wf-recorder` backend.
- **Visible recording controls may appear in the captured video.** Switch off
  the eye control before recording and use a global Hyprland binding for
  `jushot --stop-recording` if you need completely clean footage.
- To replace a running older resident process: `jushot --quit`, then install
  and launch the new version.

## Review and trim recordings (v0.7.0)

After you stop recording, Jushot opens a compact native **Recording ready** window.
The original MP4 has *already been saved* and is never overwritten by trimming.

- **Preview:** Play or pause in the GTK video preview, or click/drag on the timeline to scrub. The preview requires GTK4 with its GStreamer media backend, the relevant GStreamer plugins and FFmpeg decoders for the selected recording codec. **Open file** launches your system player as a fallback.
- **Trim:** Drag the white IN and OUT handles to select the range. You can also seek with the playhead and click **Set in** / **Set out** for precision. The orange line shows the playhead. Playback stops when it reaches OUT.
- **Save trimmed copy:** Saves an MP4 next to the original with `-trimmed` in its name (numbered if necessary). Video is re-encoded to H.264 using FFmpeg `libx264`, audio to AAC; this avoids imprecise keyframe-only cuts, but takes longer than a stream copy. The original recording remains unchanged.
- **Copy file:** Places the currently saved video file on the clipboard as a file (GDK FileList). Initially this is the original; after a successful trim, it is the trimmed copy. **Open file** also switches to the saved copy.
- **Done:** Closes the review window. Closing during export cancels FFmpeg and cleans up its partial output.

Install `ffmpeg` (includes `ffprobe`) and GStreamer playback packages. On Arch:

```sh
sudo pacman -S ffmpeg gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav
```

Nix builds enable the GTK4 GStreamer backend and bundle runtime plugins. If playback is unavailable, the recording is still saved and can be opened in an external player. Exporting a trimmed copy requires FFmpeg with the `libx264` and AAC encoders.

## Color picker

```sh
jushot --color-picker
```

Click to copy the pixel under the cursor. Available formats are HEX, RGB, HSL,
and CMYK. HEX is selected by default.

```text
1–4         select output format
mouse wheel change loupe zoom
Enter       copy the current pixel
Escape      cancel
```

## Screenshot output modes

```sh
jushot --output save        # file only
jushot --output clipboard   # clipboard only; does not save a PNG
jushot --output both        # file and clipboard (default)
jushot --annotate --output clipboard  # annotate, then press Enter to copy
```

`--output=clipboard` is also accepted. The legacy `--no-save` option is an alias
for `--output clipboard`. Pass output mode on **each invocation**; the resident
process receives it even if it is already running. In clipboard-only mode,
**Save** appears as a manual override, and Copy is hidden. In save-only mode,
**Copy** is the manual override. Both mode has no redundant output button.

## AppImage

```sh
./build_appimage.sh
```

The resulting file is written to:

```text
dist/jushot-x86_64.AppImage
```

## Resident process

The first invocation starts a resident process and opens the overlay. Closing
the overlay leaves the process running so later captures do not have to
initialize GTK again.

Stop it with:

```sh
jushot --quit
```

For the lowest first-capture latency after login, prestart the resident once
in `~/.config/hypr/hyprland.conf` without opening any screenshot overlay:

```ini
exec-once = jushot --warm
```

`--warm` keeps GTK and the Wayland capture connection ready; it does not take
a screenshot. `jushot --quit` stops the resident. If you don't preload it,
Jushot will start the resident automatically on the first normal invocation.

Capture startup is optimized for the warm resident process:

- Wayland screencopy starts while output geometry is queried in parallel.
  Geometry changes still trigger a correct fresh capture.
- Hyprland window lookup runs after the first overlay is built (Shift+hover
  highlighting can take a moment to populate, without delaying the image).
- Shared-memory pixel conversion, monitor assembly, and GTK texture preparation
  copy scanlines instead of calling an image API for every pixel.

Measure the critical-path timings on a real Hyprland desktop. Run the resident
in one terminal so its profile messages remain visible:

```sh
jushot --quit
JUSHOT_PROFILE=1 jushot --resident
```

Then, in a second terminal, run `jushot` to trigger additional captures.
Compare the `all outputs captured` and `overlay windows presented` totals
against rc.15. The first cold launch includes GTK/GDK initialization;
subsequent resident captures are the intended fast path. Results depend on
resolution, compositor frame timing, and monitor configuration. The software
cannot eliminate the frame synchronization required by Wayland screencopy.

## Notes

- `wl-copy` is used for clipboard output.
- `notify-send` is used for notifications.
- Encoder errors from recording are written to `~/.cache/jushot/wf-recorder.log`.
- The Nix package and AppImage include DejaVu Sans for consistent annotation
  rendering.
- Mixed-scale monitor layouts use the largest output scale for the combined
  capture.
- Pixelation and Gaussian blur have live previews matching the exported pixels.

## v0.7.0 — reliability and responsiveness

- Jushot refreshes the Wayland monitor layout at the start of each capture,
  rather than assuming monitors, resolution and scaling are unchanged since
  the resident process started. If a live query fails, it logs that a cached
  layout is being used.
- Stopping a recording sends SIGINT first (to finalize MP4); if it has not
  exited after 8 seconds, SIGTERM is sent, followed 3 seconds later by a
  forced kill. A force-stopped clip can be incomplete.
- If recording fails and there is a nonempty partial MP4, it is preserved as
  `*.failed.mp4` (or `*.failed-N.mp4` without overwriting old failures).
  Such files may need manual recovery; they are **not** valid guaranteed videos.
- The recording indicator uses a Cairo vector status dot; the elapsed clock
  switches to `HH:MM:SS` for hour-long recordings.
- Recording preferences use atomic replacement to avoid partially written
  configuration files after interrupted writes.
- FFprobe runs off the GTK thread before opening review, and timeline scrub
  seeks are throttled to avoid excessive decoder work. Idle timelines skip
  redraws.
- Spawned notification and file-opener helpers are reaped to avoid zombie
  accumulation in resident mode.

To verify locally on Arch (a Rust/GTK/Hyprland build was not available in the
packaging environment):

```sh
cargo fmt --all -- --check
cargo test
cargo clippy --all-targets -- -D warnings
```

Test both success and error paths: stop while paused, stop during countdown,
kill the encoder to simulate a failure, resize or unplug a second display
between captures, and scrub a long recording. Pausing with SIGSTOP/CONT can
still cause audio/video timestamp discontinuities; this version does not
implement segmented pause with timestamp rewriting.

## Contributing

Pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).


## v1.0.0-rc.4 compile fixes (release candidate)

- Fix the timeline drag closure ownership error (`E0382`).
- Fix the scrolling capture button ownership error (`E0505`).
- Remove an unused import and update deprecated GTK picture sizing.

## v1.0.0-rc.1 stabilization candidate

This is a **source release candidate**, not a verified stable v1.0.0 build.
The following paths were hardened:

- Recording: canceling during the countdown and failing a GPU-to-CPU retry now
  restore any previously hidden pinned screenshots.
- Scrolling screenshots: overlap errors are calculated once per candidate,
  and appending a frame reuses a growable image buffer rather than copying
  the entire stitched image on each scroll.
- Comparison: loading multiple images into the same side discards stale
  results so a slow earlier file cannot replace a later user choice.
- History: only `Jushot_`-prefixed files are treated as captures, and
  large image loading for Pin/Copy happens off the GTK thread.
- Export: PNG files are committed atomically (no half-written screenshot
  added to History), and `wl-copy` / `notify-send` helpers are reaped rather
  than accumulating zombie processes in the resident session.
- Installer: compiles the replacement before stopping the existing process,
  and honors `Cargo.lock` after resolving dependencies.

On an Arch/Hyprland machine with Rust and GTK4 development libraries:

```sh
./verify-release.sh
```

Then manually check: region and window selection; annotated exports and
redaction; Ctrl+S saving PNG; in-process OCR; scrolling 3–5 frames; compare two images
and quickly replace one side; record with audio Off, record with Mic and
Desktop/Mix, cancel the recording countdown, pause/resume, and trim/export;
verify pins reappear after recording or canceling. Test mixed-DPI monitors,
monitor unplug/replug, and failed encoders if available. Check
`~/.cache/jushot/wf-recorder.log` when recording fails.

A successful static/archive check is **not** evidence of successful compilation
or live Wayland behavior; promotion to stable v1.0.0 should follow this pass.

## v1.0.0-rc.5 capture workflow refinements

- Fixed copying a screenshot unexpectedly writing a PNG in clipboard-only mode.
- Removed undo/redo action buttons; shortcuts remain.
- Exposed Record in the main toolbar and nested Gaussian blur under the
  pixelation tool group.
- Fixed monitor-wide dimming when selecting Text or other annotation tools.
- Improved contrast for white and other light-colored numbered steps.

## v1.0.0-rc.8 build fix

Restores the `AppState::sync_implicit_monitor` and `AppState::cycle_output_mode`
methods referenced by rc.5's capture overlay. The implicit canvas follows the
active monitor only before annotations are made; deliberate crops do not move.
The destination control introduced in rc.5 was replaced in rc.7 by
`--output save|clipboard|both`; delayed captures retain the current CLI mode.

## v1.0.0-rc.8 toolbar/output cleanup

- Output modes are CLI-only, never selected or persisted by the toolbar.
- The redundant Finish control has been removed; pressing Enter completes
  an annotated selection, and quick region capture still auto-completes.
- Only the *alternative* Copy or Save control appears when needed.
- Numbered step labels are dark **only** when their marker is pure white.

## Full-desktop screenshots and opening images in another app (rc.11)

```sh
jushot --all-monitors                         # save and copy one stitched desktop PNG
jushot --all-monitors --output save           # save, do not copy
jushot --all-monitors --output clipboard      # copy only, do not save
jushot --open-with fin                        # select a region, save PNG, open in Fin
jushot --all-monitors --open-with fin         # entire layout directly into Fin
```

`--open-with` takes a single executable name/path (no shell). It saves the captured
PNG under `~/Pictures/Screenshots` then launches that program with the filename as
its only argument; automatic clipboard copying is skipped. It cannot be combined
with `--output` or `--no-save`. Capture flags work when the resident is running.
Monitor capture includes all connected outputs in their compositor arrangement;
gaps between displays may appear transparent in the PNG.

During region selection the pixel magnifier follows the pointer across connected
monitors, even when dragging starts on another monitor.
