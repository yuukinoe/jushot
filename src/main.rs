// The crate on crates.io is named `gtk4`, but all our modules refer to it as
// `gtk::...`. This old-style `extern crate` alias puts it in the extern
// prelude under that name for the whole crate, so every `use gtk::...` below
// (in this file and in overlay.rs/toolbar.rs/export.rs) resolves correctly
// without having to rewrite every import site.
extern crate gtk4 as gtk;

mod animation;
mod capture;
mod export;
mod effects;
mod overlay;
mod picker;
mod pin;
mod history;
mod gui;
mod session_signal;
mod ocr;
mod recording;
mod state;
mod toolbar;
mod wlr_capture;
mod windows;
mod video_editor;
mod presets;
mod scroll_capture;
mod compare;

mod profiling {
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;

    struct ProfileClock {
        started: Instant,
        previous: Instant,
    }

    static CLOCK: OnceLock<Mutex<ProfileClock>> = OnceLock::new();

    pub fn init() {
        if enabled() {
            let now = Instant::now();
            let _ = CLOCK.set(Mutex::new(ProfileClock {
                started: now,
                previous: now,
            }));
            eprintln!("jushot profile: +   0.000 ms | total    0.000 ms | process main");
        }
    }

    pub fn mark(stage: &str) {
        if let Some(clock) = CLOCK.get() {
            let now = Instant::now();
            let mut clock = clock.lock().expect("profile clock poisoned");
            eprintln!(
                "jushot profile: +{:8.3} ms | total {:8.3} ms | {stage}",
                now.duration_since(clock.previous).as_secs_f64() * 1000.0,
                now.duration_since(clock.started).as_secs_f64() * 1000.0,
            );
            clock.previous = now;
        }
    }

    pub fn reset(stage: &str) {
        if let Some(clock) = CLOCK.get() {
            let now = Instant::now();
            let mut clock = clock.lock().expect("profile clock poisoned");
            clock.started = now;
            clock.previous = now;
            eprintln!("jushot profile: +   0.000 ms | total    0.000 ms | {stage}");
        }
    }

    pub fn enabled() -> bool {
        std::env::var_os("JUSHOT_PROFILE").is_some()
    }
}

use anyhow::{Context, Result};
use gtk::prelude::*;
use state::{AppState, OutputMode, SessionMode};
use std::cell::Cell;
use std::cell::RefCell;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

const APP_ID: &str = "com.jukis.jushot";
const RESIDENT_ARG: &str = "--resident";
const WARM_ARG: &str = "--warm";
const QUIT_ARG: &str = "--quit";
const COLOR_PICKER_ARG: &str = "--color-picker";
const RECORD_ARG: &str = "--record";
const OCR_ARG: &str = "--ocr";
const DELAY_ARG: &str = "--delay";
const STOP_RECORD_ARG: &str = "--stop-recording";
const PAUSE_RECORD_ARG: &str = "--pause-recording";
const RESUME_RECORD_ARG: &str = "--resume-recording";
const NO_SAVE_ARG: &str = "--no-save"; // Backward-compatible alias for --output clipboard
const OUTPUT_ARG: &str = "--output";
const ALL_MONITORS_ARG: &str = "--all-monitors";
const OPEN_WITH_ARG: &str = "--open-with";
const PIN_ARG: &str = "--pin";
const HISTORY_ARG: &str = "--history";
const ANNOTATE_ARG: &str = "--annotate";
const PRESET_ARG: &str = "--preset";
const SCROLL_ARG: &str = "--scroll";
const COMPARE_ARG: &str = "--compare";
const GUI_ARG: &str = "--gui";
static SESSION_ACTIVE: AtomicBool = AtomicBool::new(false);
static PROFILE_REPEAT_USED: AtomicBool = AtomicBool::new(false);

fn main() -> Result<()> {
    configure_gsk_renderer();
    profiling::init();
    let args: Vec<_> = std::env::args_os().collect();
    if args.iter().any(|a| a == "--version") {
        println!("jushot {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("jushot {}\n\nUsage: jushot [--output save|clipboard|both] [--annotate] [--delay N]\n       jushot --gui\n       jushot --record | --ocr | --pin | --history | --scroll\n       jushot --all-monitors [--output save|clipboard|both]\n       jushot --open-with PROGRAM [--all-monitors]\n       jushot --compare [LEFT.png RIGHT.png]\n       jushot --preset NAME [--output save|clipboard|both] [--delay N]\n       jushot --list-presets\n       jushot --stop-recording | --pause-recording | --resume-recording\n       jushot --warm | --quit\n\nScreenshots default to --output both. The selected mode is passed to the resident for every capture.\n--no-save is a legacy alias for --output clipboard.\nEnter completes captures; Ctrl+S saves a PNG.", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // The main window is its own process. It starts captures through the same
    // command line, so nothing below this point runs in it.
    if args.iter().any(|a| a == GUI_ARG) {
        anyhow::ensure!(args.len() == 2, "--gui cannot be combined with other options");
        return gui::run();
    }
    // Image comparison is an independent GTK window, not a capture session.
    // Its own application ID allows opening it while the resident is active.
    if args.iter().any(|a|a==COMPARE_ARG) {
        let position=args.iter().position(|a|a==COMPARE_ARG).unwrap();
        let files:Vec<_>=args[position+1..].iter().take(2).map(std::path::PathBuf::from).collect();
        anyhow::ensure!(args.len()==position+1 || args.len()==position+3, "--compare accepts zero or exactly two image paths");
        for path in &files {anyhow::ensure!(path.is_file(), "file not found: {}",path.display());}
        let compare_app=gtk::Application::builder().application_id("com.jukis.jushot.comparison").flags(gtk::gio::ApplicationFlags::NON_UNIQUE).build();
        compare_app.connect_activate(move |app|compare::show(app,files.first().cloned(),files.get(1).cloned()));
        let empty: [&str; 0] = [];
        compare_app.run_with_args(&empty);
        return Ok(());
    }
    // Resolve a named workflow before activating the resident instance.
    let preset_name = option_value(&args, PRESET_ARG)?;
    if args.iter().any(|a| a == "--list-presets") {
        print!("{}", presets::list()?);
        return Ok(());
    }
    let preset = preset_name.as_deref().map(presets::resolve).transpose()?;
    if preset.is_some() && [RECORD_ARG, COLOR_PICKER_ARG, OCR_ARG, PIN_ARG, HISTORY_ARG, ANNOTATE_ARG, SCROLL_ARG]
        .iter().any(|flag|args.iter().any(|arg| arg == *flag)) {
        anyhow::bail!("use either --preset or an explicit capture mode");
    }
    let mut mode = if args.iter().any(|arg| arg == SCROLL_ARG) {
        SessionMode::Scrolling
    } else if args.iter().any(|arg| arg == RECORD_ARG) {
        SessionMode::Recording
    } else if args.iter().any(|arg| arg == COLOR_PICKER_ARG) {
        SessionMode::ColorPicker
    } else if args.iter().any(|arg| arg == OCR_ARG) {
        SessionMode::Ocr
    } else {
        SessionMode::Screenshot
    };
    let all_monitors = args.iter().any(|arg| arg == ALL_MONITORS_ARG);
    let open_with = option_value(&args, OPEN_WITH_ARG)?;
    if let Some(program) = &open_with {
        anyhow::ensure!(!program.chars().any(char::is_control),
            "--open-with expects one executable name or path without control characters");
    }
    anyhow::ensure!(!all_monitors || mode == SessionMode::Screenshot,
        "--all-monitors is only available for screenshots");
    anyhow::ensure!(open_with.is_none() || mode == SessionMode::Screenshot,
        "--open-with is only available for screenshots");
    let explicit_output = option_value(&args, OUTPUT_ARG)?;
    let legacy_no_save = args.iter().any(|arg| arg == NO_SAVE_ARG);
    anyhow::ensure!(args.iter().any(|arg| arg == RESIDENT_ARG) ||
        open_with.is_none() || (explicit_output.is_none() && !legacy_no_save),
        "--open-with replaces --output and cannot be combined with --no-save");
    anyhow::ensure!(!(legacy_no_save && explicit_output.is_some()),
        "--no-save and --output cannot be used together");
    let requested_output = explicit_output.as_deref()
        .map(|value| OutputMode::from_arg(value)
            .with_context(|| format!("invalid --output '{value}'; expected save, clipboard or both")))
        .transpose()?;
    let mut output_mode = requested_output.unwrap_or(if legacy_no_save {
        OutputMode::Clipboard
    } else {
        OutputMode::Both
    });
    let mut pin_on_capture = args.iter().any(|arg| arg == PIN_ARG);
    let mut show_history = args.iter().any(|arg| arg == HISTORY_ARG);
    let mut annotate = args.iter().any(|arg| arg == ANNOTATE_ARG);
    if let Some(preset) = &preset {
        use presets::Target;
        mode = match preset.target {
            Target::Record => SessionMode::Recording,
            Target::Ocr => SessionMode::Ocr,
            Target::Color => SessionMode::ColorPicker,
            Target::Scroll => SessionMode::Scrolling,
            _ => SessionMode::Screenshot,
        };
        if requested_output.is_none() && !legacy_no_save && preset.target == Target::Copy {
            output_mode = OutputMode::Clipboard;
        }
        pin_on_capture = preset.target == Target::Pin;
        show_history = preset.target == Target::History;
        annotate = preset.target == Target::Annotate;
    }
    anyhow::ensure!(!(all_monitors || open_with.is_some()) ||
        (mode == SessionMode::Screenshot && !pin_on_capture && !show_history && !(all_monitors && annotate)),
        "--all-monitors and --open-with require screenshot mode");
    if args.iter().any(|arg| arg == RESIDENT_ARG || arg == WARM_ARG) {
        let warm_only = args.iter().any(|arg| arg == WARM_ARG);
        return run_resident(mode, output_mode, pin_on_capture, show_history, annotate,
            all_monitors, open_with, warm_only);
    }
    if args.iter().any(|arg| arg == STOP_RECORD_ARG) { return recording_action("stop-recording"); }
    if args.iter().any(|arg| arg == PAUSE_RECORD_ARG) { return recording_action("pause-recording"); }
    if args.iter().any(|arg| arg == RESUME_RECORD_ARG) { return recording_action("resume-recording"); }
    if args.iter().any(|arg| arg == QUIT_ARG) {
        return quit_resident();
    }

    // Delays run only in the short-lived CLI process, BEFORE contacting the
    // resident capture service. The overlay never appears in the screenshot.
    if let Some(seconds) = capture_delay_seconds(&args)?.or(preset.map(|p|p.delay).filter(|d|*d>0)) {
        if !matches!(mode, SessionMode::Screenshot | SessionMode::Ocr | SessionMode::Scrolling) {
            anyhow::bail!("--delay only applies to screenshots and OCR");
        }
        std::thread::sleep(std::time::Duration::from_secs(seconds));
    }
    activate_or_start_resident(mode, output_mode, pin_on_capture, show_history, annotate,
        all_monitors, open_with)
}

/// Serialize settings for a single screenshot activation sent to the resident.
/// Tabs are excluded from executable names so the protocol is unambiguous.
fn capture_request(mode: OutputMode, all: bool, annotate: bool, viewer: Option<&str>) -> String {
    format!("{}\t{}\t{}\t{}", mode.as_arg(),
        if all { "1" } else { "0" }, if annotate { "1" } else { "0" }, viewer.unwrap_or(""))
}

fn parse_capture_request(raw: &str) -> Option<(OutputMode, bool, bool, Option<String>)> {
    let mut chunks = raw.splitn(4, '\t');
    let mode = OutputMode::from_arg(chunks.next()?)?;
    let all = match chunks.next()? { "1" => true, "0" => false, _ => return None };
    let annotate = match chunks.next()? { "1" => true, "0" => false, _ => return None };
    if all && annotate { return None; }
    let viewer = chunks.next()?;
    if viewer.chars().any(char::is_control) { return None; }
    Some((mode, all, annotate, (!viewer.is_empty()).then(|| viewer.to_owned())))
}

fn option_value(args: &[std::ffi::OsString], flag: &str) -> Result<Option<String>> {
    let mut result=None;
    for (index,arg) in args.iter().enumerate() {
        let raw=arg.to_string_lossy();
        if raw == flag {
            let val=args.get(index+1).and_then(|s|s.to_str())
                .filter(|s|!s.starts_with("--") && !s.is_empty())
                .with_context(||format!("{flag} requires a value"))?;
            result=Some(val.to_owned());
        } else if let Some(val)=raw.strip_prefix(&format!("{flag}=")) {
            anyhow::ensure!(!val.is_empty(), "{flag} requires a value");
            result=Some(val.to_owned());
        }
    }
    Ok(result)
}

fn capture_delay_seconds(args: &[std::ffi::OsString]) -> Result<Option<u64>> {
    let mut delay = None;
    for (index, arg) in args.iter().enumerate() {
        if arg == DELAY_ARG {
            let seconds = match args.get(index+1).and_then(|next| next.to_str()) {
                Some(raw) if !raw.starts_with("--") => raw.parse::<u64>()
                    .context("invalid delay (expected seconds 0–60)")?,
                _ => 3,
            };
            anyhow::ensure!(seconds <= 60, "capture delay must be between 0 and 60 seconds");
            delay = Some(seconds);
        } else if let Some(raw) = arg.to_str().and_then(|s| s.strip_prefix("--delay=")) {
            let seconds = raw.parse::<u64>().context("invalid --delay=N value")?;
            anyhow::ensure!(seconds <= 60, "capture delay must be between 0 and 60 seconds");
            delay = Some(seconds);
        }
    }
    Ok(delay)
}

fn configure_gsk_renderer() {
    if std::env::var_os("GSK_RENDERER").is_none() {
        // GTK otherwise selects Vulkan on current NVIDIA systems. Large
        // fullscreen MemoryTextures can then develop randomly tinted tiles
        // and make pointer-driven redraws stall. OpenGL keeps the rendering
        // GPU-accelerated without changing the capture backend or requiring
        // any system-wide configuration.
        std::env::set_var("GSK_RENDERER", "opengl");
    }
}

fn recording_action(name: &str) -> Result<()> {
    let app = gtk::Application::builder().application_id(APP_ID).build();
    app.register(None::<&gtk::gio::Cancellable>)?;
    if app.is_remote() {
        app.activate_action(name, None);
        std::mem::forget(app);
    }
    Ok(())
}

fn quit_resident() -> Result<()> {
    let app = gtk::Application::builder().application_id(APP_ID).build();
    app.register(None::<&gtk::gio::Cancellable>)?;
    if app.is_remote() {
        app.activate_action("quit", None);
        // A registered remote GApplication normally expects to enter
        // g_application_run(). This tiny one-shot client exits immediately,
        // so leave cleanup to the process instead of producing a GLib warning.
        std::mem::forget(app);
    }
    Ok(())
}

fn activate_or_start_resident(mode: SessionMode, output_mode: OutputMode, pin_on_capture: bool, show_history: bool, annotate: bool,
    all_monitors: bool, open_with: Option<String>) -> Result<()> {
    let app = gtk::Application::builder().application_id(APP_ID).build();
    profiling::mark("GTK application created");
    app.register(None::<&gtk::gio::Cancellable>)?;
    profiling::mark("application registered");
    if app.is_remote() {
        if show_history { app.activate_action("history", None); }
        else if pin_on_capture { app.activate_action("pin", None); }
        else if mode == SessionMode::Screenshot && (all_monitors || open_with.is_some()) {
            use gtk::glib::prelude::ToVariant;
            let request = capture_request(output_mode, all_monitors, annotate, open_with.as_deref());
            app.activate_action("screenshot-request", Some(&request.to_variant()));
        }
        else if annotate || mode == SessionMode::Screenshot {
            use gtk::glib::prelude::ToVariant;
            let action = if annotate { "annotate-output" } else { "screenshot-output" };
            app.activate_action(action, Some(&output_mode.as_arg().to_variant()));
        }
        else { match mode {
            SessionMode::ColorPicker => app.activate_action("color-picker", None),
            SessionMode::Recording => app.activate_action("record", None),
            SessionMode::Ocr => app.activate_action("ocr", None),
            SessionMode::Scrolling => app.activate_action("scroll", None),
            SessionMode::Screenshot => unreachable!(),
        }}
        profiling::mark("resident process activated");
        // See quit_resident(): this client intentionally never enters the GTK
        // main loop and the process is about to exit.
        std::mem::forget(app);
        return Ok(());
    }

    // This short-lived client temporarily owns APP_ID after registration.
    // Drop it before starting the resident process so the latter can become
    // the primary GTK application.
    drop(app);

    // AppImage sets APPIMAGE to the original bundle. Starting that path gives
    // the resident process its own mount lifetime; spawning current_exe()
    // would point inside the short-lived client's mount.
    let executable = match std::env::var_os("APPIMAGE") {
        Some(appimage) => appimage.into(),
        None => std::env::current_exe().context("failed to locate the jushot executable")?,
    };
    let mut command = Command::new(executable);
    command
        .arg(RESIDENT_ARG)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    if mode == SessionMode::ColorPicker {
        command.arg(COLOR_PICKER_ARG);
    } else if mode == SessionMode::Recording {
        command.arg(RECORD_ARG);
    } else if mode == SessionMode::Ocr {
        command.arg(OCR_ARG);
    } else if mode == SessionMode::Scrolling {
        command.arg(SCROLL_ARG);
    }
    if pin_on_capture { command.arg(PIN_ARG); }
    if show_history { command.arg(HISTORY_ARG); }
    if annotate { command.arg(ANNOTATE_ARG); }
    if all_monitors { command.arg(ALL_MONITORS_ARG); }
    if let Some(program) = open_with { command.arg(OPEN_WITH_ARG).arg(program); }
    command.arg(OUTPUT_ARG).arg(output_mode.as_arg());
    if profiling::enabled() {
        command.stderr(Stdio::inherit());
    } else {
        command.stderr(Stdio::null());
    }
    command
        .spawn()
        .context("failed to start the resident jushot process")?;
    profiling::mark("resident process spawned");
    Ok(())
}

fn run_resident(initial_mode: SessionMode, initial_output: OutputMode, initial_pin: bool, initial_history: bool, initial_annotate: bool,
    initial_all: bool, initial_viewer: Option<String>, warm_only: bool) -> Result<()> {
    let app = gtk::Application::builder().application_id(APP_ID).build();
    let quit = gtk::gio::SimpleAction::new("quit", None);
    {
        let app = app.clone();
        quit.connect_activate(move |_, _| {
            close_all_windows();
            recording::stop_and_quit(&app);
        });
    }
    app.add_action(&quit);

    let first_activation = Rc::new(Cell::new(Some((initial_mode, initial_output, initial_pin, initial_history, initial_annotate, initial_all, initial_viewer.clone()))));
    app.connect_activate({
        let first_activation = first_activation.clone();
        move |app| {
            if warm_only { return; }
            let (mode, output_mode, pin, history_requested, annotate, all, viewer) = first_activation
                .take()
                .unwrap_or((SessionMode::Screenshot, OutputMode::Both, false, false, false, false, None));
            if history_requested { history::show(app); }
            else { activate_session_with_options(app, mode, output_mode, pin, annotate, all, viewer); }
        }
    });

    let screenshot_output = gtk::gio::SimpleAction::new("screenshot-output", Some(gtk::glib::VariantTy::STRING));
    {
        let app = app.clone();
        screenshot_output.connect_activate(move |_, parameter| {
            let output = parameter.and_then(|value| value.str()).and_then(OutputMode::from_arg);
            if let Some(output) = output {
                activate_session(&app, SessionMode::Screenshot, output, false);
            }
        });
    }
    app.add_action(&screenshot_output);

    let annotate_output = gtk::gio::SimpleAction::new("annotate-output", Some(gtk::glib::VariantTy::STRING));
    {
        let app = app.clone();
        annotate_output.connect_activate(move |_, parameter| {
            let output = parameter.and_then(|value| value.str()).and_then(OutputMode::from_arg);
            if let Some(output) = output {
                activate_session_with_edit(&app, SessionMode::Screenshot, output, false, true);
            }
        });
    }
    app.add_action(&annotate_output);

    let screenshot_request = gtk::gio::SimpleAction::new("screenshot-request", Some(gtk::glib::VariantTy::STRING));
    {
        let app = app.clone();
        screenshot_request.connect_activate(move |_, parameter| {
            let request = parameter.and_then(|value| value.str()).and_then(parse_capture_request);
            if let Some((mode, all, annotate, viewer)) = request {
                activate_session_with_options(&app, SessionMode::Screenshot, mode, false, annotate, all, viewer);
            }
        });
    }
    app.add_action(&screenshot_request);

    let screenshot_no_save = gtk::gio::SimpleAction::new("screenshot-no-save", None);
    {
        let app = app.clone();
        screenshot_no_save.connect_activate(move |_, _| {
            activate_session(&app, SessionMode::Screenshot, OutputMode::Clipboard, false);
        });
    }
    app.add_action(&screenshot_no_save);

    let color_picker = gtk::gio::SimpleAction::new("color-picker", None);
    {
        let app = app.clone();
        color_picker.connect_activate(move |_, _| {
            activate_session(&app, SessionMode::ColorPicker, OutputMode::Both, false);
        });
    }
    app.add_action(&color_picker);

    let record = gtk::gio::SimpleAction::new("record", None);
    {
        let app = app.clone();
        record.connect_activate(move |_, _| {
            activate_session(&app, SessionMode::Recording, OutputMode::Both, false);
        });
    }
    app.add_action(&record);

    let ocr = gtk::gio::SimpleAction::new("ocr", None);
    {
        let app = app.clone();
        ocr.connect_activate(move |_, _| {
            activate_session(&app, SessionMode::Ocr, OutputMode::Clipboard, false);
        });
    }
    app.add_action(&ocr);
    let scroll = gtk::gio::SimpleAction::new("scroll", None);
    {
        let app = app.clone();
        scroll.connect_activate(move |_, _| activate_session(&app, SessionMode::Scrolling, OutputMode::Both, false));
    }
    app.add_action(&scroll);

    let pin_action = gtk::gio::SimpleAction::new("pin", None);
    {
        let app = app.clone();
        pin_action.connect_activate(move |_, _| {
            activate_session(&app, SessionMode::Screenshot, OutputMode::Both, true);
        });
    }
    app.add_action(&pin_action);
    let annotate_action = gtk::gio::SimpleAction::new("annotate", None);
    {
        let app = app.clone();
        annotate_action.connect_activate(move |_, _| activate_session_with_edit(&app, SessionMode::Screenshot, OutputMode::Both, false, true));
    }
    app.add_action(&annotate_action);
    let history_action = gtk::gio::SimpleAction::new("history", None);
    {
        let app = app.clone();
        history_action.connect_activate(move |_, _| history::show(&app));
    }
    app.add_action(&history_action);

    let stop_recording = gtk::gio::SimpleAction::new("stop-recording", None);
    stop_recording.connect_activate(move |_, _| recording::stop());
    app.add_action(&stop_recording);

    let pause_recording = gtk::gio::SimpleAction::new("pause-recording", None);
    pause_recording.connect_activate(move |_, _| recording::pause());
    app.add_action(&pause_recording);
    let resume_recording = gtk::gio::SimpleAction::new("resume-recording", None);
    resume_recording.connect_activate(move |_, _| recording::resume());
    app.add_action(&resume_recording);

    app.register(None::<&gtk::gio::Cancellable>)?;
    if app.is_remote() {
        if warm_only { return Ok(()); }
        if initial_history { app.activate_action("history", None); }
        else if initial_pin { app.activate_action("pin", None); }
        else if initial_mode == SessionMode::Screenshot && (initial_all || initial_viewer.is_some()) {
            use gtk::glib::prelude::ToVariant;
            let request = capture_request(initial_output, initial_all, initial_annotate, initial_viewer.as_deref());
            app.activate_action("screenshot-request", Some(&request.to_variant()));
        }
        else if initial_annotate || initial_mode == SessionMode::Screenshot {
            use gtk::glib::prelude::ToVariant;
            let action = if initial_annotate { "annotate-output" } else { "screenshot-output" };
            app.activate_action(action, Some(&initial_output.as_arg().to_variant()));
        }
        else { match initial_mode {
            SessionMode::ColorPicker => app.activate_action("color-picker", None),
            SessionMode::Recording => app.activate_action("record", None),
            SessionMode::Ocr => app.activate_action("ocr", None),
            SessionMode::Scrolling => app.activate_action("scroll", None),
            SessionMode::Screenshot => unreachable!(),
        }}
        return Ok(());
    }

    // Keep the primary process alive after all overlay windows are closed.
    // GTK/GDK, themes and Wayland globals stay warm for the next invocation.
    let _hold = app.hold();
    let _ = gtk::gdk::Display::default();
    capture::start_resident_capture_service()?;
    profiling::mark("resident Wayland capture service ready");
    profiling::mark("resident GTK/GDK process ready");

    let empty: [&str; 0] = [];
    app.run_with_args(&empty);
    Ok(())
}

fn activate_session(app: &gtk::Application, mode: SessionMode, output_mode: OutputMode, pin_on_capture: bool) {
    activate_session_with_edit(app, mode, output_mode, pin_on_capture, false);
}

fn activate_session_with_edit(app: &gtk::Application, mode: SessionMode, output_mode: OutputMode, pin_on_capture: bool, annotate: bool) {
    activate_session_with_options(app, mode, output_mode, pin_on_capture, annotate, false, None);
}

fn activate_session_with_options(app: &gtk::Application, mode: SessionMode, output_mode: OutputMode,
    pin_on_capture: bool, annotate: bool, all_monitors: bool, open_with: Option<String>) {
    if recording::is_active() {
        recording::notify("A screen recording is already running");
        return;
    }
    if SESSION_ACTIVE.swap(true, Ordering::SeqCst) {
        return;
    }
    session_signal::hold_while(session_in_progress);
    profiling::reset(match mode {
        SessionMode::Screenshot => "screenshot activation received",
        SessionMode::ColorPicker => "color picker activation received",
        SessionMode::Recording => "record selection activation received",
        SessionMode::Ocr => "OCR selection activation received",
        SessionMode::Scrolling => "scrolling selection activation received",
    });
    // Layer-shell pins would otherwise be visible in the captured pixels.
    // Hide before capture and yield to Wayland so compositor frames update.
    let had_pins = pin::hide_all();
    if had_pins {
        let app = app.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(130), move || {
            start_session_checked(&app, mode, output_mode, pin_on_capture, annotate, all_monitors, open_with);
        });
    } else {
        start_session_checked(app, mode, output_mode, pin_on_capture, annotate, all_monitors, open_with);
    }
}

/// A scrolling capture and a recording both outlive the selection overlay.
fn session_in_progress() -> bool {
    SESSION_ACTIVE.load(Ordering::SeqCst) || recording::is_active() ||
        gtk::Window::list_toplevels().iter().any(|w| w.widget_name() == "jushot-scroll-controller")
}

fn start_session_checked(app: &gtk::Application, mode: SessionMode, output_mode: OutputMode,
    pin_on_capture: bool, annotate: bool, all_monitors: bool, open_with: Option<String>) {
    if let Err(error) = start_capture_session(app, mode, output_mode, pin_on_capture, annotate, all_monitors, open_with) {
        eprintln!("jushot: {error:#}");
        overlay::recycle_session_windows();
        pin::show_all();
        SESSION_ACTIVE.store(false, Ordering::SeqCst);
    }
}

fn start_capture_session(
    app: &gtk::Application,
    mode: SessionMode,
    output_mode: OutputMode,
    pin_on_capture: bool,
    annotate: bool,
    all_monitors: bool,
    open_with: Option<String>,
) -> Result<()> {
    // Capture before mapping our own overlay. Overlap the output-layout
    // verification with screencopy; stale geometry is recaptured safely.
    let (monitors, full_image) = capture::capture_fresh_outputs()?;
    profiling::mark("all outputs captured");
    if monitors.is_empty() {
        anyhow::bail!("Wayland reported no monitors");
    }

    if all_monitors {
        export::export_all_monitors(&full_image, output_mode, open_with.as_deref());
        pin::show_all();
        SESSION_ACTIVE.store(false, Ordering::SeqCst);
        return Ok(());
    }

    let state = Rc::new(RefCell::new(AppState::new_with_output(
        monitors,
        full_image,
        mode,
        output_mode,
    )));
    state.borrow_mut().pin_on_capture = pin_on_capture;
    state.borrow_mut().open_with = open_with;
    if annotate {
        let mut st = state.borrow_mut();
        st.set_tool(state::Tool::Edit);
    }
    profiling::mark("application state created");

    overlay::build_windows(app, state.clone());
    profiling::mark("overlay windows presented");
    // Window metadata is only needed for Shift+hover. Never block first
    // screenshot presentation on two synchronous hyprctl subprocesses.
    if mode != SessionMode::ColorPicker {
        load_window_candidates_async(&state);
    }

    if std::env::var_os("JUSHOT_PROFILE_REPEAT").is_some()
        && !PROFILE_REPEAT_USED.swap(true, Ordering::SeqCst)
    {
        let app = app.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
            finish_session(&state);
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(20), move || {
                app.activate();
            });
        });
    }
    Ok(())
}

/// Load Shift-to-snap window candidates after the screenshot overlay has
/// been built. A weak reference prevents an old query from updating a later
/// session; each capture owns its own AppState.
fn load_window_candidates_async(state: &Rc<RefCell<AppState>>) {
    let state = Rc::downgrade(state);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = tx.send(windows::detect());
    });
    gtk::glib::timeout_add_local(std::time::Duration::from_millis(24), move || {
        use std::sync::mpsc::TryRecvError;
        match rx.try_recv() {
            Ok(candidates) => {
                if let Some(state) = state.upgrade() {
                    let mut st = state.borrow_mut();
                    if !st.redraw_areas.is_empty() {
                        st.visible_windows = candidates;
                        if st.window_snap_modifier {
                            st.redraw_all();
                        }
                    }
                }
                gtk::glib::ControlFlow::Break
            }
            Err(TryRecvError::Empty) => gtk::glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => gtk::glib::ControlFlow::Break,
        }
    });
}

/// Pin the current crop, or arm a pin capture if no region was selected yet.
/// This makes the toolbar Pin command useful before a user has dragged a crop.
pub fn request_pin(state: &Rc<RefCell<AppState>>) {
    if state.borrow().selection.is_some() {
        pin_selection(state);
    } else {
        let mut st = state.borrow_mut();
        st.arm_pin_capture();
        st.redraw_all();
    }
}

pub fn pin_selection(state: &Rc<RefCell<AppState>>) {
    let (image, monitor_name) = {
        let st = state.borrow();
        let monitor_name = st.selection.and_then(|(x, y, w, h)| {
            let center = (x + w / 2.0, y + h / 2.0);
            st.monitors.iter().find(|mon| {
                center.0 >= mon.x as f64 && center.0 < mon.x as f64 + mon.logical_width()
                    && center.1 >= mon.y as f64 && center.1 < mon.y as f64 + mon.logical_height()
            })
        }).or_else(|| st.monitors.get(st.active_monitor.unwrap_or(0)))
          .map(|mon| mon.name.clone());
        (export::render_selection(&st), monitor_name)
    };
    if let Some(img) = image {
        finish_session(state);
        pin::show_on_monitor(img, monitor_name.as_deref());
    } else {
        export::notify("Select a region before pinning");
    }
}

pub fn finish_session(state: &Rc<RefCell<AppState>>) {
    // AppState stores DrawingAreas so it can redraw all monitors. Clear that
    // list before destroying the windows to break the widget/state Rc cycle.
    state.borrow_mut().redraw_areas.clear();
    overlay::recycle_session_windows();
    pin::show_all();
    SESSION_ACTIVE.store(false, Ordering::SeqCst);
    profiling::mark("session closed; resident process remains ready");
}

fn close_all_windows() {
    let app = gtk::Application::default();
    for window in app.windows() {
        window.close();
    }
}

#[cfg(test)]
mod viewer_cli_tests {
    use super::*;

    #[test]
    fn request_roundtrips_full_desktop_and_viewer() {
        for mode in [OutputMode::Save, OutputMode::Clipboard, OutputMode::Both] {
            let request = capture_request(mode, true, false, Some("fin"));
            assert_eq!(parse_capture_request(&request), Some((mode, true, false, Some("fin".into()))));
        }
        assert_eq!(parse_capture_request("save\t0\t0\t"),
            Some((OutputMode::Save, false, false, None)));
        assert!(parse_capture_request("save\tx\t0\tfin").is_none());
        assert!(parse_capture_request("save\t1\t1\tfin").is_none());
        assert!(parse_capture_request("save\t1\t0\tfin\nmalformed").is_none());
        assert_eq!(parse_capture_request(&capture_request(OutputMode::Both, false, true, Some("fin"))),
            Some((OutputMode::Both, false, true, Some("fin".into()))));
    }
}

#[cfg(test)]
mod delay_tests {
    use super::*;
    fn parse(args: &[&str]) -> Result<Option<u64>> {
        capture_delay_seconds(&args.iter().map(std::ffi::OsString::from).collect::<Vec<_>>())
    }
    #[test]
    fn delay_accepts_default_explicit_and_equals_forms() {
        assert_eq!(parse(&["jushot"]).unwrap(), None);
        assert_eq!(parse(&["jushot", "--delay"]).unwrap(), Some(3));
        assert_eq!(parse(&["jushot", "--delay", "10"]).unwrap(), Some(10));
        assert_eq!(parse(&["jushot", "--delay=5"]).unwrap(), Some(5));
        assert!(parse(&["jushot", "--delay=61"]).is_err());
        assert!(parse(&["jushot", "--delay=abc"]).is_err());
        assert!(parse(&["jushot", "--delay", "abc"]).is_err());
        assert_eq!(parse(&["jushot", "--delay", "--ocr"]).unwrap(), Some(3));
    }
}

#[cfg(test)]
mod output_cli_tests {
    use super::*;

    #[test]
    fn accepts_three_output_modes() {
        for (value, mode) in [
            ("save", OutputMode::Save),
            ("clipboard", OutputMode::Clipboard),
            ("both", OutputMode::Both),
        ] {
            assert_eq!(OutputMode::from_arg(value), Some(mode));
            assert_eq!(mode.as_arg(), value);
        }
        assert_eq!(OutputMode::from_arg("copy"), None);
        assert_eq!(OutputMode::from_arg(""), None);
    }

    #[test]
    fn accepts_space_and_equals_argument_forms() {
        let args: Vec<std::ffi::OsString> = ["jushot", "--output", "save"].iter().map(|value| std::ffi::OsString::from(*value)).collect();
        assert_eq!(option_value(&args, OUTPUT_ARG).unwrap().as_deref(), Some("save"));
        let args: Vec<std::ffi::OsString> = ["jushot", "--output=clipboard"].iter().map(|value| std::ffi::OsString::from(*value)).collect();
        assert_eq!(option_value(&args, OUTPUT_ARG).unwrap().as_deref(), Some("clipboard"));
    }
}
