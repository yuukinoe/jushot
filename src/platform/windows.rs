//! Win32 calls behind the platform module.
use super::geometry::Rect;
use anyhow::Result;
use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use gtk::{gdk, ApplicationWindow};
use std::sync::atomic::{AtomicPtr, Ordering};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
    IsWindow, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSIZE, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

extern "C" {
    fn gdk_win32_surface_get_handle(surface: *mut gdk::ffi::GdkSurface) -> HWND;
}

static PREVIOUS_FOCUS: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

pub fn init_process() {
    unsafe {
        // The executable has no console of its own, so that hotkeys and
        // shortcuts do not flash one. Use the terminal it was started from.
        AttachConsole(ATTACH_PARENT_PROCESS);
        // Capture and overlays both need real pixels on every monitor.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn ensure_capture_allowed() -> Result<()> { Ok(()) }

fn handle(surface: &gdk::Surface) -> Option<HWND> {
    let hwnd = unsafe { gdk_win32_surface_get_handle(surface.to_glib_none().0) };
    (!hwnd.is_null()).then_some(hwnd)
}

pub fn cursor_position() -> Option<(f64, f64)> {
    let mut point = POINT { x: 0, y: 0 };
    (unsafe { GetCursorPos(&mut point) } != 0).then(|| (point.x.into(), point.y.into()))
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    (unsafe { GetWindowRect(hwnd, &mut rect) } != 0).then_some(rect)
}

pub fn window_size(surface: &gdk::Surface) -> Option<(i32, i32)> {
    let rect = window_rect(handle(surface)?)?;
    Some((rect.right - rect.left, rect.bottom - rect.top))
}

/// Ask GTK for a fullscreen window on the display with these bounds, so its
/// own idea of the window size matches. GDK reports bounds divided by the
/// integer part of each display's scale.
pub fn prepare_fullscreen(window: &ApplicationWindow, bounds: Rect) {
    let monitors = gtk::prelude::WidgetExt::display(window).monitors();
    let nearest = (0..monitors.n_items())
        .filter_map(|index| monitors.item(index).and_downcast::<gdk::Monitor>())
        .min_by_key(|monitor| {
            let (geometry, scale) = (monitor.geometry(), monitor.scale_factor());
            (geometry.x() * scale - bounds.x).abs() + (geometry.y() * scale - bounds.y).abs()
        });
    if let Some(monitor) = nearest { window.fullscreen_on_monitor(&monitor); }
}

pub fn place(surface: &gdk::Surface, rect: Rect, resize: bool) {
    let Some(hwnd) = handle(surface) else { return; };
    unsafe {
        // Tool windows have no taskbar button and are skipped by Alt+Tab.
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let wanted = (style | WS_EX_TOOLWINDOW as isize) & !(WS_EX_APPWINDOW as isize);
        if style != wanted { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted); }
        let placed = window_rect(hwnd).is_some_and(|now| now.left == rect.x && now.top == rect.y
            && (!resize || (now.right - now.left == rect.width && now.bottom - now.top == rect.height)));
        // Moving a window makes GTK lay it out again, which calls this again.
        if placed && style == wanted && style & WS_EX_TOPMOST as isize != 0 { return; }
        let keep_size = if resize { 0 } else { SWP_NOSIZE };
        SetWindowPos(hwnd, HWND_TOPMOST, rect.x, rect.y, rect.width, rect.height,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_FRAMECHANGED | keep_size);
    }
}

pub fn take_focus(surface: &gdk::Surface) {
    if let Some(hwnd) = handle(surface) { unsafe { SetForegroundWindow(hwnd); } }
}

/// GTK already activates the ordinary windows it presents.
pub fn activate_app() {}

pub fn allow_foreground(pid: u32) { unsafe { AllowSetForegroundWindow(pid); } }

pub fn remember_focus() {
    PREVIOUS_FOCUS.store(unsafe { GetForegroundWindow() }, Ordering::Relaxed);
}

pub fn restore_focus() {
    let hwnd = PREVIOUS_FOCUS.swap(std::ptr::null_mut(), Ordering::Relaxed);
    unsafe { if !hwnd.is_null() && IsWindow(hwnd) != 0 { SetForegroundWindow(hwnd); } }
}

pub fn notify(message: &str) {
    use tauri_winrt_notification::Toast;
    // Toasts need a registered application id; PowerShell's always exists.
    if let Err(error) = Toast::new(Toast::POWERSHELL_APP_ID).title("Jushot").text1(message).show() {
        eprintln!("jushot: {message} (notification failed: {error})");
    }
}
