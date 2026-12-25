//! Screen capture and window geometry on macOS and Windows, through `xcap`.
//!
//! Jushot's global coordinates are points on macOS. On Windows they are
//! physical pixels divided by one factor for the whole desktop (the primary
//! monitor's scale). Per-monitor factors would make displays with different
//! scaling overlap each other in a shared coordinate space.
use super::geometry::Rect;
use super::native;
use crate::state::{GlobalRect, Monitor};
use anyhow::{Context, Result};
use image::RgbaImage;

/// Counterpart of the persistent Wayland connection. Nothing is kept here.
pub struct Connection;

pub fn connect() -> Result<Connection> { Ok(Connection) }

struct Display {
    monitor: xcap::Monitor,
    name: String,
    /// Points on macOS, physical pixels on Windows.
    bounds: Rect,
    scale: f64,
    primary: bool,
}

fn displays() -> Result<Vec<Display>> {
    xcap::Monitor::all().context("cannot list the displays")?.into_iter().map(|monitor| {
        // macOS names every display after its model number, which two equal
        // displays share; the display id is unique.
        #[cfg(target_os = "macos")]
        let name = format!("display-{}", monitor.id()?);
        #[cfg(target_os = "windows")]
        let name = monitor.name()?;
        let bounds = Rect {
            x: monitor.x()?, y: monitor.y()?,
            width: monitor.width()? as i32, height: monitor.height()? as i32,
        };
        let scale = f64::from(monitor.scale_factor()?);
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        Ok(Display { name, bounds, scale, primary: monitor.is_primary()?, monitor })
    }).collect()
}

fn unit_of(displays: &[Display]) -> f64 {
    if cfg!(target_os = "macos") { return 1.0; }
    displays.iter().find(|display| display.primary).or(displays.first()).map_or(1.0, |display| display.scale)
}

/// Native units per global coordinate unit.
pub fn unit() -> f64 { displays().map_or(1.0, |displays| unit_of(&displays)) }

/// Bounds in native units of the named display, or of the primary one.
pub fn display_bounds(name: Option<&str>) -> Option<(Rect, f64)> {
    let displays = displays().ok()?;
    let unit = unit_of(&displays);
    displays.iter().find(|display| Some(display.name.as_str()) == name)
        .or_else(|| displays.iter().find(|display| display.primary))
        .or(displays.first())
        .map(|display| (display.bounds, unit))
}

/// Position in the system's display list, which FFmpeg uses on macOS.
#[cfg(target_os = "macos")]
pub fn display_index(name: &str) -> Option<usize> {
    displays().ok()?.iter().position(|display| display.name == name)
}

pub fn monitors(_: &Connection) -> Result<Vec<Monitor>> {
    let displays = displays()?;
    let unit = unit_of(&displays);
    Ok(displays.iter().map(|display| {
        let bounds = display.bounds;
        let global = |value: i32| (f64::from(value) / unit).round() as i32;
        // `Monitor` stores physical pixels plus the factor to global units.
        let (width, height, scale) = if cfg!(target_os = "macos") {
            ((f64::from(bounds.width) * display.scale).round() as i32,
             (f64::from(bounds.height) * display.scale).round() as i32, display.scale)
        } else {
            (bounds.width, bounds.height, unit)
        };
        // Both systems report bounds after rotation, so there is no transform.
        Monitor { name: display.name.clone(), x: global(bounds.x), y: global(bounds.y),
            width, height, scale, transform: 0 }
    }).collect())
}

pub fn capture_outputs(_: &Connection) -> Result<Vec<(String, RgbaImage)>> {
    native::ensure_capture_allowed()?;
    displays()?.into_iter().map(|display| {
        let mut image = display.monitor.capture_image()
            .with_context(|| format!("failed to capture {}", display.name))?;
        // The desktop itself is opaque; GDI leaves the alpha channel unset.
        for pixel in image.pixels_mut() { pixel.0[3] = 255; }
        Ok((display.name, image))
    }).collect()
}

/// Visible windows of other applications, topmost first.
pub fn windows() -> Vec<(GlobalRect, String)> {
    // Full-screen helper surfaces that a user does not think of as windows.
    const SHELL: [&str; 6] = ["Window Server", "Dock", "Control Center", "Control Centre",
        "Notification Center", "SystemUIServer"];
    let unit = unit();
    let own = std::process::id();
    let Ok(windows) = xcap::Window::all() else { return Vec::new(); };
    windows.iter().filter_map(|window| {
        if window.pid().ok()? == own || window.is_minimized().unwrap_or(false) { return None; }
        if cfg!(target_os = "macos") && SHELL.contains(&window.app_name().ok()?.as_str()) { return None; }
        let global = |value: f64| value / unit;
        let rect = (global(window.x().ok()?.into()), global(window.y().ok()?.into()),
            global(window.width().ok()?.into()), global(window.height().ok()?.into()));
        (rect.2 > 5.0 && rect.3 > 5.0).then(|| (rect, window.title().unwrap_or_default()))
    }).collect()
}

/// Pointer position in global coordinates.
pub fn cursor_position() -> Option<(f64, f64)> {
    let (x, y) = native::cursor_position()?;
    let unit = unit();
    Some((x / unit, y / unit))
}
