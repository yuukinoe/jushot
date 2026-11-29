//! Wayland screen recording. The screenshot overlay is used to choose a region;
//! wf-recorder then captures live frames after the overlay is unmapped.
//!
//! Recording is deliberately owned by the resident GTK process. This avoids
//! orphaned encoders and lets the status pill and --stop-recording use the same
//! process. SIGINT allows wf-recorder to finish its container cleanly.
use crate::state::{AppState, GlobalRect, Monitor};
use anyhow::{bail, Context, Result};
use gtk::glib;
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

const STOP_GRACE_PERIOD: Duration = Duration::from_secs(8);
const TERMINATE_GRACE_PERIOD: Duration = Duration::from_secs(3);

thread_local! {
    static RUNNING: RefCell<Option<Recording>> = const { RefCell::new(None) };
    static QUIT_AFTER_STOP: Cell<bool> = const { Cell::new(false) };
    static STARTING: Cell<bool> = const { Cell::new(false) };
    static CANCEL_START: Cell<bool> = const { Cell::new(false) };
}

struct Recording {
    child: Child,
    path: PathBuf,
    started: Instant,
    stopping: bool,
    stop_requested: Option<Instant>,
    terminate_requested: Option<Instant>,
    indicator: ApplicationWindow,
    status: gtk::Label,
    stop_button: gtk::Button,
    pause_button: gtk::Button,
    paused_at: Option<Instant>,
    paused_total: Duration,
    audio: AudioMode,
    source: Source,
    used_gpu: bool,
    // Keep virtual PulseAudio/PipeWire modules alive until wf-recorder exits.
    _audio_mixer: Option<AudioMixer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Source {
    output: String,
    geometry: Option<String>,
    audio: AudioMode,
    fps: u32,
    encoder: EncoderChoice,
    codec: VideoCodec,
    countdown: u8,
    show_indicator: bool,
}

/// Small, persisted recording preferences. The selected audio device is resolved at
/// capture time, so device changes are respected without restarting Jushot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMode { Off, Microphone, Desktop, Mixed }
impl AudioMode {
    pub fn next(self) -> Self { match self { Self::Off => Self::Microphone, Self::Microphone => Self::Desktop, Self::Desktop => Self::Mixed, Self::Mixed => Self::Off } }
    pub fn label(self) -> &'static str { match self { Self::Off => "Off", Self::Microphone => "Mic", Self::Desktop => "Desktop", Self::Mixed => "Mic + Desktop" } }
    fn key(self) -> &'static str { match self { Self::Off => "off", Self::Microphone => "mic", Self::Desktop => "desktop", Self::Mixed => "mixed" } }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderChoice { Auto, Cpu, Gpu }
impl EncoderChoice {
    pub fn next(self) -> Self { match self { Self::Auto => Self::Cpu, Self::Cpu => Self::Gpu, Self::Gpu => Self::Auto } }
    pub fn label(self) -> &'static str { match self { Self::Auto => "Auto", Self::Cpu => "CPU", Self::Gpu => "GPU" } }
    fn key(self) -> &'static str { match self { Self::Auto => "auto", Self::Cpu => "cpu", Self::Gpu => "gpu" } }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec { H264, Hevc, Av1 }
impl VideoCodec {
    pub fn next(self) -> Self { match self { Self::H264 => Self::Hevc, Self::Hevc => Self::Av1, Self::Av1 => Self::H264 } }
    pub fn label(self) -> &'static str { match self { Self::H264 => "H264", Self::Hevc => "HEVC", Self::Av1 => "AV1" } }
    fn key(self) -> &'static str { match self { Self::H264 => "h264", Self::Hevc => "hevc", Self::Av1 => "av1" } }
    fn gpu_codecs(self) -> (&'static str, &'static str) {
        match self { Self::H264 => ("h264_nvenc", "h264_vaapi"), Self::Hevc => ("hevc_nvenc", "hevc_vaapi"), Self::Av1 => ("av1_nvenc", "av1_vaapi") }
    }
    fn software_codec(self, encoders: &str) -> Result<&'static str> {
        let options: &[&str] = match self { Self::H264 => &["libx264"], Self::Hevc => &["libx265"], Self::Av1 => &["libsvtav1", "libaom-av1"] };
        options.iter().copied().find(|name| ffmpeg_encoder_available(encoders, name))
            .with_context(|| format!("No software {} encoder found in FFmpeg", self.label()))
    }
}
fn ffmpeg_encoder_available(encoders: &str, name: &str) -> bool {
    encoders.lines().any(|line| line.split_whitespace().nth(1) == Some(name))
}
fn ffmpeg_encoders() -> Result<String> {
    let result = Command::new("ffmpeg").args(["-hide_banner", "-encoders"]).output()
        .context("ffmpeg not available; install ffmpeg to select an encoder")?;
    if !result.status.success() { bail!("cannot list FFmpeg encoders"); }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordingSettings {
    pub audio: AudioMode,
    pub fps: u32,
    pub countdown: u8,
    pub encoder: EncoderChoice,
    pub codec: VideoCodec,
    pub show_indicator: bool,
}
impl Default for RecordingSettings {
    fn default() -> Self { Self { audio: AudioMode::Off, fps: 30, countdown: 3, encoder: EncoderChoice::Auto, codec: VideoCodec::H264, show_indicator: true } }
}
impl RecordingSettings {
    pub fn cycle_fps(&mut self) { self.fps = if self.fps == 30 { 60 } else { 30 }; }
    pub fn cycle_countdown(&mut self) { self.countdown = match self.countdown { 0 => 3, 3 => 5, _ => 0 }; }
    pub fn load() -> Self {
        let mut prefs = Self::default();
        let Some(path) = config_path() else { return prefs; };
        if let Ok(data) = fs::read_to_string(path) {
            for line in data.lines() {
                let Some((key, value)) = line.trim().split_once('=') else { continue; };
                match key.trim() {
                    "audio" => prefs.audio = match value.trim() { "mic" => AudioMode::Microphone, "desktop" => AudioMode::Desktop, "mixed" => AudioMode::Mixed, _ => AudioMode::Off },
                    "fps" => if let Ok(n) = value.trim().parse::<u32>() { if n == 30 || n == 60 { prefs.fps = n; } },
                    "countdown" => if let Ok(n) = value.trim().parse::<u8>() { if [0,3,5].contains(&n) { prefs.countdown = n; } },
                    "encoder" => prefs.encoder = match value.trim() { "cpu" => EncoderChoice::Cpu, "gpu" => EncoderChoice::Gpu, _ => EncoderChoice::Auto },
                    "codec" => prefs.codec = match value.trim() { "hevc" => VideoCodec::Hevc, "av1" => VideoCodec::Av1, _ => VideoCodec::H264 },
                    "indicator" => prefs.show_indicator = value.trim() != "false",
                    _ => {}
                }
            }
        }
        prefs
    }
    pub fn save(self) {
        let Some(path) = config_path() else { return; };
        if let Some(parent) = path.parent() { if fs::create_dir_all(parent).is_err() { return; } }
        let data = format!("audio={}\nfps={}\ncountdown={}\nencoder={}\ncodec={}\nindicator={}\n",
            self.audio.key(), self.fps, self.countdown, self.encoder.key(), self.codec.key(), self.show_indicator);
        // A crash or power loss must not leave a half-written configuration.
        let result = (|| -> std::io::Result<()> {
            let parent = path.parent().expect("recording.conf has a directory");
            let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
            tmp.write_all(data.as_bytes())?;
            tmp.flush()?;
            tmp.persist(path).map_err(|err| err.error)?;
            Ok(())
        })();
        if let Err(err) = result { eprintln!("jushot: could not save recording settings: {err}"); }
    }
}
fn config_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|p| p.join("jushot").join("recording.conf"))
}

/// pactl's short source list contains device names in the second column.
/// Monitor sources are desktop loopback; non-monitor sources are microphones.
fn audio_sources(output: &str) -> Vec<String> {
    output.lines().filter_map(|line| line.split_whitespace().nth(1).map(str::to_owned)).collect()
}
fn resolve_audio_device(mode: AudioMode) -> Result<Option<String>> {
    if mode == AudioMode::Off { return Ok(None); }
    if mode == AudioMode::Mixed { bail!("Mixed audio requires a temporary virtual sink"); }
    let output = Command::new("pactl").args(["list", "short", "sources"]).output()
        .context("pactl unavailable: install libpulse or select audio Off")?;
    if !output.status.success() { bail!("cannot enumerate audio sources using pactl"); }
    let sources = audio_sources(&String::from_utf8_lossy(&output.stdout));
    let is_monitor = |s: &str| s.ends_with(".monitor");
    let device = match mode {
        AudioMode::Off => None,
        AudioMode::Microphone => {
            let default = Command::new("pactl").args(["get-default-source"]).output().ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
            default.filter(|d| !is_monitor(d) && sources.contains(d))
                .or_else(|| sources.iter().find(|d| !is_monitor(d)).cloned())
        }
        AudioMode::Desktop => {
            let default = Command::new("pactl").args(["get-default-sink"]).output().ok()
                .filter(|o| o.status.success())
                .map(|o| format!("{}.monitor", String::from_utf8_lossy(&o.stdout).trim()));
            default.filter(|d| sources.contains(d))
                .or_else(|| sources.iter().find(|d| is_monitor(d)).cloned())
        }
        AudioMode::Mixed => unreachable!("handled before source enumeration"),
    };
    device.map(Some).context(format!("No {} audio source found. Choose Off or configure a PipeWire/PulseAudio source", mode.label()))
}


/// wf-recorder can capture only one audio source. For mixed audio we route the
/// microphone and speaker monitor to a private null sink and capture its monitor.
/// Module IDs, not device names, are used for teardown so user devices remain untouched.
struct AudioMixer {
    modules: Vec<u32>,
}
impl Drop for AudioMixer {
    fn drop(&mut self) {
        for id in self.modules.iter().rev() {
            let output = Command::new("pactl").args(["unload-module", &id.to_string()])
                .stdin(Stdio::null()).output();
            if !matches!(output, Ok(ref result) if result.status.success()) {
                eprintln!("jushot: unable to unload temporary audio module {id}");
            }
        }
    }
}
fn load_audio_module(mixer: &mut AudioMixer, name: &str, args: &[String]) -> Result<()> {
    let output = Command::new("pactl").arg("load-module").arg(name).args(args)
        .stdin(Stdio::null()).output().context("pactl unavailable for mixed audio")?;
    if !output.status.success() {
        bail!("{}: {}", name, String::from_utf8_lossy(&output.stderr).trim());
    }
    let id: u32 = String::from_utf8_lossy(&output.stdout).trim().parse()
        .context("pactl did not return a module ID")?;
    mixer.modules.push(id);
    Ok(())
}
fn create_audio_mixer() -> Result<(String, AudioMixer)> {
    // Check both sources before creating any virtual devices.
    let mic = resolve_audio_device(AudioMode::Microphone)?.context("Microphone not available")?;
    let desktop = resolve_audio_device(AudioMode::Desktop)?.context("Desktop audio not available")?;
    let sink = format!("jushot_capture_{}", std::process::id());
    let mut mixer = AudioMixer { modules: Vec::new() };
    load_audio_module(&mut mixer, "module-null-sink", &[
        format!("sink_name={sink}"), "sink_properties=device.description=JushotCapture".into(),
    ]).context("Could not create the mixed-audio sink (PipeWire/PulseAudio compatibility required)")?;
    for source in [&mic, &desktop] {
        load_audio_module(&mut mixer, "module-loopback", &[
            format!("source={source}"), format!("sink={sink}"), "latency_msec=60".into(),
        ]).context("Could not connect both audio sources to the mix")?;
    }
    Ok((format!("{sink}.monitor"), mixer))
}

fn prepare_audio(mode: AudioMode) -> Result<(Option<String>, Option<AudioMixer>)> {
    if mode == AudioMode::Mixed {
        let (device, mixer) = create_audio_mixer()?;
        Ok((Some(device), Some(mixer)))
    } else {
        Ok((resolve_audio_device(mode)?, None))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Encoder { codec: String, device: Option<String> }
fn candidate_gpu_encoder(encoders: &str, codec: VideoCodec, has_nvidia: bool, vaapi_device: Option<&str>) -> Option<Encoder> {
    // Advertising a codec does not guarantee that the device can encode it.
    let (nvenc, vaapi) = codec.gpu_codecs();
    if has_nvidia && ffmpeg_encoder_available(encoders, nvenc) {
        return Some(Encoder { codec: nvenc.into(), device: None });
    }
    if let Some(device) = vaapi_device {
        if ffmpeg_encoder_available(encoders, vaapi) {
            return Some(Encoder { codec: vaapi.into(), device: Some(device.into()) });
        }
    }
    None
}
fn gpu_encoder(encoders: &str, codec: VideoCodec) -> Option<Encoder> {
    let nvidia = Command::new("nvidia-smi").arg("-L").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    let device = ["/dev/dri/renderD128", "/dev/dri/renderD129", "/dev/dri/renderD130"].iter()
        .find(|p| fs::OpenOptions::new().read(true).write(true).open(p).is_ok()).copied();
    candidate_gpu_encoder(encoders, codec, nvidia, device)
}
fn resolve_encoder(choice: EncoderChoice, codec: VideoCodec) -> Result<Encoder> {
    let encoders = ffmpeg_encoders()?;
    if choice != EncoderChoice::Cpu {
        if let Some(enc) = gpu_encoder(&encoders, codec) { return Ok(enc); }
        if choice == EncoderChoice::Gpu { bail!("No GPU {} encoder candidate detected; switch encoder to Auto or CPU", codec.label()); }
    }
    Ok(Encoder { codec: codec.software_codec(&encoders)?.into(), device: None })
}

pub fn is_active() -> bool {
    STARTING.with(Cell::get) || RUNNING.with(|slot| slot.borrow().is_some())
}

/// A selected region must be entirely contained in one monitor. wf-recorder
/// uses wlr-screencopy and cannot record one geometry across multiple outputs.
fn source_for(monitors: &[Monitor], active_monitor: usize, selection: Option<GlobalRect>, settings: RecordingSettings) -> Result<Source> {
    if let Some((x, y, w, h)) = selection {
        if ![x, y, w, h].iter().all(|n| n.is_finite()) || w < 4.0 || h < 4.0 {
            bail!("Select an area at least 4×4 pixels, or click once to record a monitor");
        }
        let right = x + w;
        let bottom = y + h;
        let mon = monitors.iter().find(|m| {
            let (mx, my) = (m.x as f64, m.y as f64);
            let epsilon = 0.01;
            x >= mx - epsilon && y >= my - epsilon
                && right <= mx + m.logical_width() + epsilon
                && bottom <= my + m.logical_height() + epsilon
        }).context("Screen recordings cannot span multiple monitors. Select an area on one monitor")?;
        let lx = x.floor() as i32;
        let ly = y.floor() as i32;
        let rx = right.ceil() as i32;
        let by = bottom.ceil() as i32;
        let geometry = if (x - mon.x as f64).abs() < 0.1
            && (y - mon.y as f64).abs() < 0.1
            && (w - mon.logical_width()).abs() < 0.1
            && (h - mon.logical_height()).abs() < 0.1
        {
            None
        } else {
            Some(format!("{lx},{ly} {}x{}", rx - lx, by - ly))
        };
        Ok(Source { output: mon.name.clone(), geometry, audio: settings.audio, fps: settings.fps, encoder: settings.encoder, codec: settings.codec, countdown: settings.countdown, show_indicator: settings.show_indicator })
    } else {
        let mon = monitors.get(active_monitor).context("No monitor is available for recording")?;
        Ok(Source { output: mon.name.clone(), geometry: None, audio: settings.audio, fps: settings.fps, encoder: settings.encoder, codec: settings.codec, countdown: settings.countdown, show_indicator: settings.show_indicator })
    }
}

pub fn start_from_selection(state: &Rc<RefCell<AppState>>) {
    if is_active() {
        notify("A recording is already running");
        return;
    }
    let source = {
        let st = state.borrow();
        source_for(&st.monitors, st.active_monitor.unwrap_or(0), st.selection, st.recording_settings)
    };
    let source = match source {
        Ok(source) => source,
        Err(error) => {
            eprintln!("jushot: {error:#}");
            notify(&error.to_string());
            return;
        }
    };
    match Command::new("wf-recorder").arg("--version")
        .stdout(Stdio::null()).stderr(Stdio::null()).status()
    {
        Ok(status) if status.success() => {}
        Ok(_) => {
            notify("wf-recorder is installed but could not start correctly");
            return;
        }
        Err(error) => {
            eprintln!("jushot: wf-recorder unavailable: {error}");
            notify("Recording requires wf-recorder. Install it first");
            return;
        }
    }

    // Resolve resources before closing the selection overlay. A missing
    // microphone or unavailable GPU codec should never destroy the selection.
    if let Err(error) = (|| -> Result<()> {
        if source.audio == AudioMode::Mixed {
            resolve_audio_device(AudioMode::Microphone)?;
            resolve_audio_device(AudioMode::Desktop)?;
        } else { resolve_audio_device(source.audio)?; }
        resolve_encoder(source.encoder, source.codec)?;
        Ok(())
    })() {
        notify(&error.to_string());
        return;
    }

    // The frozen screenshots and the editor windows must be gone before the
    // capture subprocess starts, otherwise they appear at the start of video.
    STARTING.with(|flag| flag.set(true));
    crate::finish_session(state);
    crate::pin::hide_all();
    let app = Application::default();
    if source.countdown == 0 {
        glib::timeout_add_local_once(Duration::from_millis(320), move || finish_start(source));
    } else {
        let (countdown_window, countdown_label) = create_countdown(&app, &source.output, source.countdown);
        let left = Cell::new(source.countdown);
        // timeout_add_local expects an FnMut callback; take the source once
        // rather than moving a captured value out of that callback.
        let pending = RefCell::new(Some(source));
        glib::timeout_add_local(Duration::from_secs(1), move || {
            if CANCEL_START.with(|flag| flag.replace(false)) {
                countdown_window.close();
                STARTING.with(|flag| flag.set(false));
                // finish_session() restores pins, then recording hides them.
                // Canceling in countdown must undo that second hide.
                crate::pin::show_all();
                if QUIT_AFTER_STOP.with(|flag| flag.replace(false)) { Application::default().quit(); }
                return glib::ControlFlow::Break;
            }
            let remaining = left.get().saturating_sub(1);
            left.set(remaining);
            if remaining > 0 {
                countdown_label.set_label(&remaining.to_string());
                glib::ControlFlow::Continue
            } else {
                countdown_window.close();
                if let Some(source) = pending.borrow_mut().take() {
                    glib::timeout_add_local_once(Duration::from_millis(250), move || finish_start(source));
                }
                glib::ControlFlow::Break
            }
        });
    }
}

fn finish_start(source: Source) {
    if CANCEL_START.with(|flag| flag.replace(false)) {
        STARTING.with(|flag| flag.set(false));
        crate::pin::show_all();
        if QUIT_AFTER_STOP.with(|flag| flag.replace(false)) { Application::default().quit(); }
        return;
    }
    let result = start(source);
    STARTING.with(|flag| flag.set(false));
    if let Err(error) = result {
        eprintln!("jushot: unable to start recording: {error:#}");
        notify(&format!("Unable to start recording: {error}"));
        crate::pin::show_all();
        if QUIT_AFTER_STOP.with(|flag| flag.replace(false)) { Application::default().quit(); }
    }
}

fn create_countdown(app: &Application, output: &str, secs: u8) -> (ApplicationWindow, gtk::Label) {
    let window = ApplicationWindow::new(app);
    window.init_layer_shell();
    window.set_namespace("jushot-countdown");
    window.set_layer(Layer::Overlay);
    window.set_keyboard_mode(KeyboardMode::None);
    window.set_anchor(Edge::Top, true);
    window.set_margin(Edge::Top, 80);
    window.set_exclusive_zone(-1);
    crate::overlay::bind_window_to_monitor(&window, output);
    let label = gtk::Label::new(Some(&secs.to_string()));
    label.add_css_class("jushot-countdown");
    let css = gtk::CssProvider::new();
    css.load_from_data("label.jushot-countdown { background: #15171bea; border-radius: 16px; padding: 15px 32px; color: #f1f2f4; font-size: 32px; font-weight: 700; }");
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    window.set_child(Some(&label));
    window.present();
    (window, label)
}

fn video_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_VIDEOS_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Videos")))
        .context("HOME is unset; cannot determine the video folder")?;
    let path = base.join("Jushot");
    fs::create_dir_all(&path).with_context(|| format!("cannot create {}", path.display()))?;
    Ok(path)
}

/// Keep a failed recording for possible FFmpeg recovery without ever
/// overwriting another failed file. hard_link fails atomically if occupied.
fn preserve_failed_recording(path: &Path) -> Result<PathBuf> {
    let stem = path.file_stem().context("recording has no filename")?.to_string_lossy();
    let parent = path.parent().context("recording has no parent folder")?;
    for index in 0..1000 {
        let suffix = if index == 0 { "".to_owned() } else { format!("-{index}") };
        let destination = parent.join(format!("{stem}.failed{suffix}.mp4"));
        match fs::hard_link(path, &destination) {
            Ok(()) => {
                if let Err(error) = fs::remove_file(path) {
                    eprintln!("jushot: duplicate failed recording remains at {}: {error}", path.display());
                }
                return Ok(destination);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).context("could not preserve failed recording"),
        }
    }
    bail!("no unused failed-recording filename available")
}

fn format_elapsed(secs: u64) -> String {
    if secs >= 3600 {
        format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
    } else {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopAction { Wait, Terminate, Kill }
fn stop_action(stop_at: Option<Instant>, terminate_at: Option<Instant>, now: Instant) -> StopAction {
    if terminate_at.is_some_and(|at| now.saturating_duration_since(at) >= TERMINATE_GRACE_PERIOD) {
        StopAction::Kill
    } else if stop_at.is_some_and(|at| now.saturating_duration_since(at) >= STOP_GRACE_PERIOD)
        && terminate_at.is_none() {
        StopAction::Terminate
    } else {
        StopAction::Wait
    }
}

fn output_file() -> Result<PathBuf> {
    let folder = video_dir()?;
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let base = format!("Jushot_{stamp}");
    for i in 0..1000 {
        let name = if i == 0 { base.clone() } else { format!("{base}-{i}") };
        let file = folder.join(format!("{name}.mp4"));
        if !file.exists() {
            return Ok(file);
        }
    }
    bail!("no unused filename available in {}", folder.display())
}

fn start(source: Source) -> Result<()> { start_inner(source, false) }

fn start_inner(source: Source, force_cpu: bool) -> Result<()> {
    if RUNNING.with(|slot| slot.borrow().is_some()) {
        bail!("a recording is already running");
    }
    let encoder = if force_cpu { resolve_encoder(EncoderChoice::Cpu, source.codec)? } else { resolve_encoder(source.encoder, source.codec)? };
    let used_gpu = encoder.codec.ends_with("_nvenc") || encoder.codec.ends_with("_vaapi");
    let (audio_device, audio_mixer) = prepare_audio(source.audio)?;
    let path = output_file()?;
    let mut command = Command::new("wf-recorder");
    command.arg("--output").arg(&source.output)
        .arg("--file").arg(&path)
        .arg("--codec").arg(&encoder.codec)
        .arg("--framerate").arg(source.fps.to_string())
        .arg("--pixel-format").arg("yuv420p")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    if let Some(geometry) = &source.geometry {
        command.arg("--geometry").arg(geometry);
    }
    if let Some(device) = encoder.device { command.arg("--device").arg(device); }
    if let Some(device) = audio_device { command.arg(format!("--audio={device}")); }
    // Keep the most recent encoder diagnostics, without letting an unconsumed
    // pipe fill up and deadlock the child process.
    let log_dir = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
    if let Some(dir) = log_dir {
        let log_path = dir.join("jushot").join("wf-recorder.log");
        if fs::create_dir_all(log_path.parent().expect("log file has a parent")).is_ok() {
            if let Ok(file) = fs::File::create(log_path) {
                command.stderr(Stdio::from(file));
            }
        }
    }
    let child = command.spawn().context("failed to launch wf-recorder")?;
    let app = Application::default();
    let (indicator, status, stop_button, pause_button) = create_indicator(&app, &source.output, source.audio, source.show_indicator);
    RUNNING.with(|slot| {
        *slot.borrow_mut() = Some(Recording {
            child, path, started: Instant::now(), stopping: false,
            stop_requested: None, terminate_requested: None,
            indicator, status, stop_button, pause_button,
            paused_at: None, paused_total: Duration::ZERO, audio: source.audio,
            source, used_gpu, _audio_mixer: audio_mixer,
        });
    });
    glib::timeout_add_local(Duration::from_millis(350), move || poll(&app));
    Ok(())
}

fn create_indicator(app: &Application, output: &str, audio: AudioMode, show: bool) -> (ApplicationWindow, gtk::Label, gtk::Button, gtk::Button) {
    let css = gtk::CssProvider::new();
    css.load_from_data(r#"
        window.jushot-rec { background: transparent; }
        box.jushot-rec-body { background: #15171bea; border: 1px solid #454951;
                              border-radius: 11px; padding: 7px 10px; }
        label.jushot-rec-text { color: #f1f2f4; font-weight: 600; font-size: 12px; }
        button.jushot-rec-stop { color: #f4f4f6; background: #383d45;
                                 border: 1px solid #555b65; border-radius: 7px;
                                 padding: 5px 12px; font-size: 11px; }
        button.jushot-rec-stop:hover { background: #4b525d; }
        button.jushot-rec-stop:disabled { opacity: .55; }
        button.jushot-rec-pause { color: #d6dbe0; background: transparent; border: none;
                                  border-radius: 7px; padding: 5px 10px; font-size: 11px; }
        button.jushot-rec-pause:hover { background: #383d45; }
    "#);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let window = ApplicationWindow::new(app);
    window.init_layer_shell();
    window.set_namespace("jushot-recording");
    window.set_layer(Layer::Overlay);
    window.set_keyboard_mode(KeyboardMode::None);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Right, true);
    window.set_margin(Edge::Top, 12);
    window.set_margin(Edge::Right, 12);
    window.set_exclusive_zone(-1);
    window.add_css_class("jushot-rec");
    crate::overlay::bind_window_to_monitor(&window, output);

    let body = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    body.add_css_class("jushot-rec-body");
    // Cairo vector indicator avoids font-dependent Unicode glyph rendering.
    let dot = gtk::DrawingArea::new();
    dot.set_content_width(10);
    dot.set_content_height(10);
    dot.set_draw_func(|_, cr, w, h| {
        cr.set_source_rgb(0.96, 0.30, 0.35);
        cr.arc(w as f64 / 2.0, h as f64 / 2.0, 4.0, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    });
    let status = gtk::Label::new(Some(&format!("REC 00:00{}", if audio == AudioMode::Off { "" } else { " · Audio" })));
    status.add_css_class("jushot-rec-text");
    let stop_button = gtk::Button::with_label("Stop");
    stop_button.add_css_class("jushot-rec-stop");
    stop_button.set_tooltip_text(Some("Finish and save recording"));
    stop_button.connect_clicked(|_| stop());
    let pause_button = gtk::Button::with_label("Pause");
    pause_button.add_css_class("jushot-rec-pause");
    pause_button.set_tooltip_text(Some("Pause / resume recording"));
    pause_button.connect_clicked(|_| toggle_pause());
    body.append(&dot);
    body.append(&status);
    body.append(&pause_button);
    body.append(&stop_button);
    window.set_child(Some(&body));
    if show { window.present(); }
    (window, status, stop_button, pause_button)
}

enum RecorderPoll {
    Running,
    Gone,
    Completed(Recording, bool),
    Lost(Recording, std::io::Error),
}

fn poll(app: &Application) -> glib::ControlFlow {
    let completed = RUNNING.with(|slot| {
        let mut guard = slot.borrow_mut();
        let Some(rec) = guard.as_mut() else { return RecorderPoll::Gone; };
        match rec.child.try_wait() {
            Ok(Some(status)) => {
                let rec = guard.take().expect("recording exists");
                RecorderPoll::Completed(rec, status.success())
            }
            Ok(None) => {
                if rec.stopping {
                    // wf-recorder should finish the MP4 trailer after SIGINT.
                    // A hung encoder must not hold Jushot open forever.
                    match stop_action(rec.stop_requested, rec.terminate_requested, Instant::now()) {
                        StopAction::Wait => {}
                        StopAction::Terminate => {
                            eprintln!("jushot: recorder did not stop after SIGINT; sending SIGTERM");
                            signal_recorder(&rec.child, 15);
                            rec.terminate_requested = Some(Instant::now());
                            rec.status.set_label("Stopping recorder…");
                        }
                        StopAction::Kill => {
                            // Repeated attempts are safe; try_wait will reap.
                            let _ = rec.child.kill();
                            rec.status.set_label("Force stopping…");
                        }
                    }
                } else {
                    let paused = rec.paused_total + rec.paused_at.map(|at| at.elapsed()).unwrap_or(Duration::ZERO);
                    let time = rec.started.elapsed().saturating_sub(paused).as_secs();
                    let mode = if rec.paused_at.is_some() { "PAUSED" } else { "REC" };
                    let text = format!("{mode} {}{}", format_elapsed(time),
                        if rec.audio == AudioMode::Off { "" } else { " · Audio" });
                    rec.status.set_label(&text);
                }
                RecorderPoll::Running
            }
            Err(error) => {
                let rec = guard.take().expect("recording exists");
                RecorderPoll::Lost(rec, error)
            }
        }
    });
    match completed {
        RecorderPoll::Running => return glib::ControlFlow::Continue,
        RecorderPoll::Gone => return glib::ControlFlow::Break,
        RecorderPoll::Completed(rec, success) => {
            rec.indicator.close();
            let nonempty = fs::metadata(&rec.path).map(|m| m.len() > 0).unwrap_or(false);
            if !success || !nonempty {
                if !nonempty { let _ = fs::remove_file(&rec.path); }
                // FFmpeg advertises hardware encoders even when the runtime
                // driver cannot initialize. Auto retries once with libx264.
                if rec.used_gpu && rec.source.encoder == EncoderChoice::Auto && !rec.stopping
                    && rec.started.elapsed() < Duration::from_secs(8) {
                    let _ = fs::remove_file(&rec.path);
                    notify("Hardware encoding unavailable; retrying with CPU");
                    // Drop the previous recorder and its virtual sink before retrying.
                    let previous_source = rec.source.clone();
                    drop(rec);
                    if let Err(err) = start_inner(previous_source, true) {
                        eprintln!("jushot: CPU fallback failed: {err:#}");
                        notify("Recording failed; CPU fallback could not start");
                        // No new recorder will run poll() to restore these.
                        crate::pin::show_all();
                        if QUIT_AFTER_STOP.with(|flag| flag.replace(false)) {
                            app.quit();
                        }
                    }
                    return glib::ControlFlow::Break;
                }
                // A nonempty MP4 from a failed recorder can lack its trailer.
                // Preserve it for possible recovery, without calling it saved.
                if nonempty {
                    match preserve_failed_recording(&rec.path) {
                        Ok(failed) => eprintln!("jushot: partial recording preserved at {}", failed.display()),
                        Err(error) => eprintln!("jushot: failed to mark interrupted recording: {error:#}"),
                    }
                }
                notify("Recording failed; check the recorder log and any .failed.mp4 file");
                eprintln!("jushot: wf-recorder failed for {}", rec.path.display());
            } else {
                notify(&format!("Recording saved: {}", rec.path.display()));
                if !QUIT_AFTER_STOP.with(Cell::get) {
                    crate::video_editor::show(app, rec.path.clone());
                }
            }
        }
        RecorderPoll::Lost(mut rec, error) => {
            // Dropping Child does NOT terminate the OS process. Stop and reap
            // it, otherwise a lost wait handle can record indefinitely.
            rec.indicator.close();
            let _ = rec.child.kill();
            let _ = rec.child.wait();
            eprintln!("jushot: could not monitor {}: {error}", rec.path.display());
            notify("Lost recorder process status; capture stopped. See terminal logs");
        },
    }
    crate::pin::show_all();
    if QUIT_AFTER_STOP.with(|flag| flag.replace(false)) {
        app.quit();
    }
    glib::ControlFlow::Break
}

/// Send SIGINT (equivalent to Ctrl+C) so wf-recorder flushes its MP4 trailer.
/// Sending SIGTERM / killing the child outright can leave a corrupt MP4.
pub fn stop() {
    if STARTING.with(Cell::get) {
        CANCEL_START.with(|flag| flag.set(true));
        return;
    }
    RUNNING.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(rec) = guard.as_mut() {
            if rec.stopping { return; }
            rec.stopping = true;
            rec.stop_requested = Some(Instant::now());
            rec.status.set_label("Finishing…");
            rec.stop_button.set_sensitive(false);
            rec.pause_button.set_sensitive(false);
            // SIGCONT is required before SIGINT when the encoder is paused.
            if rec.paused_at.take().is_some() { signal_recorder(&rec.child, 18); }
            signal_recorder(&rec.child, 2); // SIGINT flushes the MP4 trailer
        }
    });
}

fn signal_recorder(child: &Child, sig: i32) -> bool {
    #[cfg(unix)]
    unsafe {
        unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
        if kill(child.id() as i32, sig) == 0 { return true; }
        eprintln!("jushot: signal {sig} failed: {}", std::io::Error::last_os_error());
    }
    false
}

/// Linux SIGSTOP / SIGCONT pause the capture process. Some audio and video
/// drivers can introduce a timestamp gap on resume; this is not frame-exact
/// editing or muxer-level segmented pause.
pub fn toggle_pause() {
    RUNNING.with(|slot| {
        let mut guard = slot.borrow_mut();
        let Some(rec) = guard.as_mut() else { return; };
        if rec.stopping { return; }
        if let Some(at) = rec.paused_at {
            if signal_recorder(&rec.child, 18) { // SIGCONT on Linux
                rec.paused_at = None;
                rec.paused_total += at.elapsed();
                rec.pause_button.set_label("Pause");
            }
        } else if signal_recorder(&rec.child, 19) { // SIGSTOP on Linux
            rec.paused_at = Some(Instant::now());
            rec.pause_button.set_label("Resume");
        }
    });
}

pub fn pause() { if RUNNING.with(|slot| slot.borrow().as_ref().is_some_and(|r| r.paused_at.is_none())) { toggle_pause(); } }
pub fn resume() { if RUNNING.with(|slot| slot.borrow().as_ref().is_some_and(|r| r.paused_at.is_some())) { toggle_pause(); } }

pub fn stop_and_quit(app: &Application) {
    if is_active() {
        QUIT_AFTER_STOP.with(|flag| flag.set(true));
        stop();
    } else {
        app.quit();
    }
}

pub fn notify(message: &str) {
    // A resident process must reap notification helpers: dropping Child alone
    // can accumulate zombie processes after repeated notifications.
    let message = message.to_owned();
    std::thread::spawn(move || {
        let _ = Command::new("notify-send")
            .arg("Jushot")
            .arg(message)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(name: &str, x: i32) -> Monitor {
        Monitor { name: name.into(), x, y: 0, width: 1920, height: 1080, scale: 1.0, transform: 0 }
    }

    #[test]
    fn stop_escalation_has_two_bounded_deadlines() {
        let now = Instant::now();
        let requested = now - STOP_GRACE_PERIOD;
        assert_eq!(stop_action(Some(now), None, now), StopAction::Wait);
        assert_eq!(stop_action(Some(requested), None, now), StopAction::Terminate);
        assert_eq!(stop_action(Some(requested), Some(now), now), StopAction::Wait);
        assert_eq!(stop_action(Some(requested), Some(now - TERMINATE_GRACE_PERIOD), now), StopAction::Kill);
    }

    #[test]
    fn failed_recordings_never_replace_older_failures() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("Jushot_12.mp4");
        fs::write(&source, b"bad first").unwrap();
        let first = preserve_failed_recording(&source).unwrap();
        fs::write(&source, b"bad second").unwrap();
        let second = preserve_failed_recording(&source).unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(first).unwrap(), b"bad first");
        assert_eq!(fs::read(second).unwrap(), b"bad second");
        assert!(!source.exists());
    }

    #[test]
    fn clock_handles_hour_long_recordings() {
        assert_eq!(format_elapsed(8), "00:08");
        assert_eq!(format_elapsed(3600), "01:00:00");
        assert_eq!(format_elapsed(3665), "01:01:05");
    }

    #[test]
    fn scaled_negative_output_geometry_stays_in_global_logical_space() {
        let left = Monitor { name: "DP-2".into(), x: -1920, y: 0,
            width: 2880, height: 1620, scale: 1.5, transform: 0 };
        let right = monitor("DP-1", 0);
        let source = source_for(&[left, right], 0, Some((-1800.5, 55.4, 640.1, 360.2)), RecordingSettings::default()).unwrap();
        assert_eq!(source.output, "DP-2");
        assert_eq!(source.geometry.as_deref(), Some("-1801,55 641x361"));
    }

    #[test]
    fn full_output_when_no_region_is_selected() {
        let source = source_for(&[monitor("DP-1", 0), monitor("HDMI-A-1", 1920)], 1, None, RecordingSettings::default()).unwrap();
        assert_eq!(source.output, "HDMI-A-1");
        assert_eq!(source.geometry, None);
    }

    #[test]
    fn selected_region_uses_logical_global_geometry() {
        let source = source_for(&[monitor("DP-1", 0)], 0, Some((100.2, 80.5, 450.2, 300.2)), RecordingSettings { audio: AudioMode::Microphone, ..RecordingSettings::default() }).unwrap();
        assert_eq!(source.geometry.as_deref(), Some("100,80 451x301"));
        assert_eq!(source.audio, AudioMode::Microphone);
    }

    #[test]
    fn recording_settings_cycle() {
        let mut cfg = RecordingSettings::default();
        assert_eq!(cfg.countdown, 3);
        cfg.cycle_countdown(); assert_eq!(cfg.countdown, 5);
        cfg.cycle_countdown(); assert_eq!(cfg.countdown, 0);
        cfg.cycle_fps(); assert_eq!(cfg.fps, 60);
        assert_eq!(AudioMode::Off.next().next(), AudioMode::Desktop);
        assert_eq!(AudioMode::Desktop.next(), AudioMode::Mixed);
        assert_eq!(AudioMode::Mixed.next(), AudioMode::Off);
        cfg.codec = cfg.codec.next();
        assert_eq!(cfg.codec, VideoCodec::Hevc);
    }

    #[test]
    fn gpu_encoder_selection() {
        let formats = " V..... h264_nvenc NVIDIA\n V..... h264_vaapi VAAPI";
        assert_eq!(candidate_gpu_encoder(formats, VideoCodec::H264, true, None).unwrap().codec, "h264_nvenc");
        assert_eq!(candidate_gpu_encoder(formats, VideoCodec::H264, false, Some("/dev/dri/renderD128")).unwrap().codec, "h264_vaapi");
        assert!(candidate_gpu_encoder(" V..... libx264 CPU", VideoCodec::H264, false, None).is_none());
        assert!(candidate_gpu_encoder(formats, VideoCodec::Av1, true, None).is_none());
        assert_eq!(VideoCodec::Av1.software_codec(" V..... libsvtav1 Encoder").unwrap(), "libsvtav1");
    }

    #[test]
    fn parses_audio_sources() {
        let s = audio_sources("12 alsa_output.pci.monitor PipeWire\n13 alsa_input.usb-0 PipeWire\n");
        assert_eq!(s, vec!["alsa_output.pci.monitor".to_owned(), "alsa_input.usb-0".to_owned()]);
    }

    #[test]
    fn rejects_regions_across_outputs_and_tiny_selection() {
        let mons = [monitor("DP-1", 0), monitor("HDMI-A-1", 1920)];
        assert!(source_for(&mons, 0, Some((1800.0, 10.0, 300.0, 150.0)), RecordingSettings::default()).is_err());
        assert!(source_for(&mons, 0, Some((20.0, 20.0, 1.0, 1.0)), RecordingSettings::default()).is_err());
    }
}
