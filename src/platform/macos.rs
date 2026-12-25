//! AppKit and Core Graphics calls behind the platform module.
use super::geometry::Rect;
use anyhow::{bail, Result};
use gtk::glib::translate::ToGlibPtr;
use gtk::{gdk, ApplicationWindow};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy,
    NSRunningApplication, NSScreenSaverWindowLevel, NSStatusWindowLevel, NSWindow,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_graphics::{
    CGDisplayBounds, CGEvent, CGMainDisplayID, CGPreflightScreenCaptureAccess,
    CGRequestScreenCaptureAccess,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use std::sync::atomic::{AtomicI32, Ordering};

extern "C" {
    fn gdk_macos_surface_get_native_window(surface: *mut gdk::ffi::GdkSurface) -> *mut NSWindow;
}

static PREVIOUS_APP: AtomicI32 = AtomicI32::new(0);

pub fn init_process() {
    // Applications started from Finder or a shortcut do not get Homebrew's
    // folders in PATH, where FFmpeg usually is.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<_> = std::env::split_paths(&path).collect();
    for folder in ["/opt/homebrew/bin", "/usr/local/bin"] {
        if !folders.iter().any(|known| known.as_os_str() == folder) { folders.push(folder.into()); }
    }
    if let Ok(path) = std::env::join_paths(folders) { std::env::set_var("PATH", path); }
    // GTK's settings schemas inside Jushot.app.
    let bundled = std::env::current_exe().ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources/share")))
        .filter(|share| share.join("glib-2.0/schemas").is_dir());
    if let Some(share) = bundled { std::env::set_var("XDG_DATA_DIRS", share); }
}

pub fn ensure_capture_allowed() -> Result<()> {
    // Without this permission macOS returns only the wallpaper, no error.
    if CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() { return Ok(()); }
    bail!("Allow Jushot under System Settings > Privacy & Security > Screen & System Audio Recording, then run jushot --quit and try again");
}

fn native_window(surface: &gdk::Surface) -> Option<Retained<NSWindow>> {
    unsafe { Retained::retain(gdk_macos_surface_get_native_window(surface.to_glib_none().0)) }
}

pub fn cursor_position() -> Option<(f64, f64)> {
    let event = CGEvent::new(None)?;
    let point = CGEvent::location(Some(&event));
    Some((point.x, point.y))
}

pub fn window_size(surface: &gdk::Surface) -> Option<(i32, i32)> {
    let size = native_window(surface)?.frame().size;
    Some((size.width.round() as i32, size.height.round() as i32))
}

/// macOS fullscreen moves a window to its own Space with an animation. The
/// overlay is a borderless window covering the display instead.
pub fn prepare_fullscreen(_: &ApplicationWindow, _: Rect) {}

pub fn place(surface: &gdk::Surface, rect: Rect, resize: bool) {
    let Some(window) = native_window(surface) else { return; };
    // Menu bar resident: no Dock icon and no application switcher entry.
    if let Some(main) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(main);
        if app.activationPolicy() != NSApplicationActivationPolicy::Accessory {
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        }
    }
    if window.styleMask() != NSWindowStyleMask::Borderless {
        window.setStyleMask(NSWindowStyleMask::Borderless);
        window.setHasShadow(false);
        // Otherwise AppKit takes a drag inside the window for moving it, and
        // GTK never sees the button being released.
        window.setMovable(false);
        window.setMovableByWindowBackground(false);
    }
    // Overlays cover the menu bar. Pins and the recording control float above
    // normal windows on every Space, including fullscreen applications.
    window.setLevel(if resize { NSScreenSaverWindowLevel } else { NSStatusWindowLevel });
    window.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary
        | NSWindowCollectionBehavior::Stationary);
    // AppKit measures upwards from the bottom of the primary display.
    let primary_height = CGDisplayBounds(CGMainDisplayID()).size.height;
    let origin = NSPoint::new(rect.x.into(), primary_height - f64::from(rect.y) - f64::from(rect.height));
    let frame = window.frame();
    if resize {
        let wanted = NSRect::new(origin, NSSize::new(rect.width.into(), rect.height.into()));
        if frame != wanted { window.setFrame_display(wanted, true); }
    } else if frame.origin != origin {
        window.setFrameOrigin(origin);
    }
}

pub fn take_focus(surface: &gdk::Surface) {
    activate_app();
    if let Some(window) = native_window(surface) { window.makeKeyAndOrderFront(None); }
}

pub fn activate_app() {
    let Some(main) = MainThreadMarker::new() else { return; };
    // The replacement for this call only asks politely and is ignored for a
    // background application that reacts to a command.
    #[allow(deprecated)]
    NSApplication::sharedApplication(main).activateIgnoringOtherApps(true);
}

pub fn remember_focus() {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication();
    let pid = app.map_or(0, |app| app.processIdentifier());
    if pid != std::process::id() as i32 { PREVIOUS_APP.store(pid, Ordering::Relaxed); }
}

pub fn restore_focus() {
    let pid = PREVIOUS_APP.swap(0, Ordering::Relaxed);
    if pid <= 0 { return; }
    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        app.activateWithOptions(NSApplicationActivationOptions::empty());
    }
}

pub fn notify(message: &str) {
    // The text is passed as an argument, never as part of the script.
    let script = "on run argv\ndisplay notification (item 1 of argv) with title \"Jushot\"\nend run";
    let _ = std::process::Command::new("/usr/bin/osascript").args(["-e", script, message])
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null()).status();
}
