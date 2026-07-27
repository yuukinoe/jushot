// The crate on crates.io is named `gtk4`, but all our modules refer to it as
// `gtk::...`. This old-style `extern crate` alias puts it in the extern
// prelude under that name for the whole crate, so every `use gtk::...` below
// (in this file and in overlay.rs/toolbar.rs/export.rs) resolves correctly
// without having to rewrite every import site.
extern crate gtk4 as gtk;

mod capture;
mod export;
mod overlay;
mod state;
mod toolbar;
mod wlr_capture;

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
use state::{AppState, SessionMode};
use std::cell::Cell;
use std::cell::RefCell;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

const APP_ID: &str = "com.jukis.jushot";
const RESIDENT_ARG: &str = "--resident";
const QUIT_ARG: &str = "--quit";
const COLOR_PICKER_ARG: &str = "--color-picker";
static SESSION_ACTIVE: AtomicBool = AtomicBool::new(false);
static PROFILE_REPEAT_USED: AtomicBool = AtomicBool::new(false);

fn main() -> Result<()> {
    configure_gsk_renderer();
    profiling::init();
    let args: Vec<_> = std::env::args_os().collect();
    let mode = if args.iter().any(|arg| arg == COLOR_PICKER_ARG) {
        SessionMode::ColorPicker
    } else {
        SessionMode::Screenshot
    };
    if args.iter().any(|arg| arg == RESIDENT_ARG) {
        return run_resident(mode);
    }
    if args.iter().any(|arg| arg == QUIT_ARG) {
        return quit_resident();
    }

    activate_or_start_resident(mode)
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

fn activate_or_start_resident(mode: SessionMode) -> Result<()> {
    let app = gtk::Application::builder().application_id(APP_ID).build();
    profiling::mark("GTK application created");
    app.register(None::<&gtk::gio::Cancellable>)?;
    profiling::mark("application registered");
    if app.is_remote() {
        match mode {
            SessionMode::Screenshot => app.activate(),
            SessionMode::ColorPicker => app.activate_action("color-picker", None),
        }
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
    }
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

fn run_resident(initial_mode: SessionMode) -> Result<()> {
    let app = gtk::Application::builder().application_id(APP_ID).build();
    let quit = gtk::gio::SimpleAction::new("quit", None);
    {
        let app = app.clone();
        quit.connect_activate(move |_, _| {
            close_all_windows();
            app.quit();
        });
    }
    app.add_action(&quit);

    let first_activation = Rc::new(Cell::new(Some(initial_mode)));
    app.connect_activate({
        let first_activation = first_activation.clone();
        move |app| {
            let mode = first_activation.take().unwrap_or(SessionMode::Screenshot);
            activate_session(app, mode);
        }
    });

    let color_picker = gtk::gio::SimpleAction::new("color-picker", None);
    {
        let app = app.clone();
        color_picker.connect_activate(move |_, _| {
            activate_session(&app, SessionMode::ColorPicker);
        });
    }
    app.add_action(&color_picker);

    app.register(None::<&gtk::gio::Cancellable>)?;
    if app.is_remote() {
        match initial_mode {
            SessionMode::Screenshot => app.activate(),
            SessionMode::ColorPicker => app.activate_action("color-picker", None),
        }
        return Ok(());
    }

    // Keep the primary process alive after all overlay windows are closed.
    // GTK/GDK, themes and Wayland globals stay warm for the next invocation.
    let _hold = app.hold();
    let _ = gtk::gdk::Display::default();
    profiling::mark("resident GTK/GDK process ready");

    let empty: [&str; 0] = [];
    app.run_with_args(&empty);
    Ok(())
}

fn activate_session(app: &gtk::Application, mode: SessionMode) {
    if SESSION_ACTIVE.swap(true, Ordering::SeqCst) {
        return;
    }
    profiling::reset(match mode {
        SessionMode::Screenshot => "screenshot activation received",
        SessionMode::ColorPicker => "color picker activation received",
    });
    if let Err(error) = start_capture_session(app, mode) {
        eprintln!("jushot: {error:#}");
        close_all_windows();
        SESSION_ACTIVE.store(false, Ordering::SeqCst);
    }
}

fn start_capture_session(app: &gtk::Application, mode: SessionMode) -> Result<()> {
    // Capture before presenting the actual overlay so it cannot capture
    // itself. Only the tiny calibration markers are visible at this point.
    let monitors = capture::get_monitors()?;
    profiling::mark("monitor layout read");
    if monitors.is_empty() {
        anyhow::bail!("Wayland reported no monitors");
    }
    const MARKER_LEFT: i32 = 0;

    let markers = overlay::show_calibration_markers(app, &monitors, MARKER_LEFT);
    profiling::mark("calibration markers visible");
    const CALIBRATION_ATTEMPTS: usize = 3;
    let mut calibrated_capture = None;
    for attempt in 1..=CALIBRATION_ATTEMPTS {
        let mut image = capture::capture_all_outputs(&monitors)?;
        match capture::calibrate_monitor_channels(
            &mut image,
            &monitors,
            MARKER_LEFT,
            overlay::CALIBRATION_MARKER_SIZE,
        ) {
            Ok(()) => {
                calibrated_capture = Some(image);
                break;
            }
            Err(error) if attempt < CALIBRATION_ATTEMPTS => {
                eprintln!(
                    "warning: capture calibration attempt {attempt}/{CALIBRATION_ATTEMPTS} failed: {error}; retrying"
                );
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
            Err(error) => return Err(error).context("capture calibration failed"),
        }
    }
    let mut full_image = calibrated_capture.context("capture calibration produced no image")?;
    profiling::mark("all outputs captured and calibrated");
    capture::repair_calibration_markers(
        &mut full_image,
        &monitors,
        MARKER_LEFT,
        overlay::CALIBRATION_MARKER_SIZE,
    );
    profiling::mark("calibration marker pixels repaired");

    let state = Rc::new(RefCell::new(AppState::new_with_mode(
        monitors, full_image, mode,
    )));
    profiling::mark("application state created");

    overlay::build_windows(app, state.clone(), markers);
    profiling::mark("overlay windows presented");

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

pub fn finish_session(state: &Rc<RefCell<AppState>>) {
    // AppState stores DrawingAreas so it can redraw all monitors. Clear that
    // list before destroying the windows to break the widget/state Rc cycle.
    state.borrow_mut().redraw_areas.clear();
    overlay::recycle_session_windows();
    SESSION_ACTIVE.store(false, Ordering::SeqCst);
    profiling::mark("session closed; resident process remains ready");
}

fn close_all_windows() {
    let app = gtk::Application::default();
    for window in app.windows() {
        window.close();
    }
}
