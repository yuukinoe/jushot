//! Non-persistent on-screen reference windows. Pinning never saves a screenshot
//! implicitly: the image exists only until its window is closed.
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use image::RgbaImage;
use std::cell::Cell;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;
use std::rc::Rc;

const NAME: &str = "jushot-pinned-reference";
const MAX_WIDTH: f64 = 600.0;
const MAX_HEIGHT: f64 = 440.0;

/// An origin captured before the pinned Wayland surface starts moving.
/// GTK drag offsets refer to the *moving surface*, so they are not a stable
/// measurement of cursor travel once the compositor repositions that surface.
#[derive(Clone, Copy, Debug)]
struct DragOrigin {
    cursor: (f64, f64),
    margin: (i32, i32),
}

fn drag_position(origin: DragOrigin, cursor: (f64, f64)) -> (i32, i32) {
    fn coordinate(margin: i32, delta: f64) -> i32 {
        if !delta.is_finite() { return margin; }
        (f64::from(margin) + delta).round().clamp(0.0, f64::from(i32::MAX)) as i32
    }
    (
        coordinate(origin.margin.0, cursor.0 - origin.cursor.0),
        coordinate(origin.margin.1, cursor.1 - origin.cursor.1),
    )
}

/// Query the Hyprland command socket directly rather than spawning `hyprctl`
/// for every pointer movement. The response is a pair of global desktop
/// coordinates, independent of GTK's moving widget-local coordinate system.
fn cursor_socket_path() -> Option<PathBuf> {
    let signature = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let path = PathBuf::from(runtime_dir).join("hypr").join(&signature).join(".socket.sock");
    if path.exists() { Some(path) }
    else {
        let legacy = PathBuf::from("/tmp/hypr").join(signature).join(".socket.sock");
        legacy.exists().then_some(legacy)
    }
}

fn parse_cursor_response(response: &str) -> Option<(f64, f64)> {
    let (x, y) = response.trim().split_once(',')?;
    let (x, y) = (x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?);
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

fn hyprland_cursor() -> Option<(f64, f64)> {
    let mut socket = UnixStream::connect(cursor_socket_path()?).ok()?;
    // The compositor handles its command socket synchronously. Always apply
    // a short deadline, and let the socket close on every code path.
    socket.set_read_timeout(Some(Duration::from_millis(12))).ok()?;
    socket.set_write_timeout(Some(Duration::from_millis(12))).ok()?;
    socket.write_all(b"cursorpos").ok()?;
    let mut response = String::new();
    socket.take(128).read_to_string(&mut response).ok()?;
    parse_cursor_response(&response)
}

fn set_pin_position(window: &ApplicationWindow, margins: (i32, i32)) {
    if window.margin(Edge::Left) != margins.0 { window.set_margin(Edge::Left, margins.0); }
    if window.margin(Edge::Top) != margins.1 { window.set_margin(Edge::Top, margins.1); }
}

fn pinned_windows() -> Vec<gtk::Window> {
    Application::default().windows().into_iter()
        .filter(|w| w.widget_name() == NAME).collect()
}

pub fn hide_all() -> bool {
    let windows = pinned_windows();
    let has_pins = !windows.is_empty();
    for window in windows { window.set_visible(false); }
    has_pins
}
pub fn show_all() {
    for window in pinned_windows() { window.present(); }
}

pub fn show(image: RgbaImage) {
    show_on_monitor(image, None);
}

pub fn show_on_monitor(image: RgbaImage, monitor_name: Option<&str>) {
    if image.width() == 0 || image.height() == 0 { return; }
    let app = Application::default();
    let window = ApplicationWindow::new(&app);
    window.set_widget_name(NAME);
    window.init_layer_shell();
    window.set_namespace("jushot-pin");
    // Layer::Top may end up behind fullscreen or other top-layer surfaces.
    // The overlay layer keeps reference images visible above ordinary clients.
    window.set_layer(Layer::Overlay);
    window.set_keyboard_mode(KeyboardMode::OnDemand);
    window.set_exclusive_zone(-1);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Left, true);
    if let Some(connector) = monitor_name {
        crate::overlay::bind_window_to_monitor(&window, connector);
    }
    let offset = 56 + (pinned_windows().len() % 7) as i32 * 26;
    window.set_margin(Edge::Top, offset);
    window.set_margin(Edge::Left, offset);
    window.set_resizable(false);
    window.set_decorated(false);
    window.add_css_class("jushot-pin");

    let bytes = gtk::glib::Bytes::from_owned(image.as_raw().clone());
    let texture = gtk::gdk::MemoryTexture::new(
        image.width() as i32, image.height() as i32,
        gtk::gdk::MemoryFormat::R8g8b8a8, &bytes,
        (image.width() * 4) as usize,
    );
    let picture = gtk::Picture::for_paintable(&texture);
    picture.set_content_fit(gtk::ContentFit::Contain);
    picture.set_can_shrink(true);
    let base_w = image.width() as f64;
    let base_h = image.height() as f64;
    let initial_scale = (MAX_WIDTH / base_w).min(MAX_HEIGHT / base_h).min(1.0);
    let scale = Rc::new(Cell::new(initial_scale));
    let max_scale = (900.0 / base_w).min(700.0 / base_h).max(initial_scale);
    let opacity = Rc::new(Cell::new(1.0_f64));
    let apply_size: Rc<dyn Fn()> = Rc::new({
        let scale = scale.clone();
        let picture = picture.clone();
        let window = window.downgrade();
        move || {
            let w = (base_w * scale.get()).round().max(48.0) as i32;
            let h = (base_h * scale.get()).round().max(32.0) as i32;
            picture.set_size_request(w, h);
            if let Some(window) = window.upgrade() { window.set_default_size(w, h + 28); }
        }
    });
    apply_size();

    let css = gtk::CssProvider::new();
    // An opaque window background turns image fading into a dark-gray wash.
    // Keep the Wayland surface transparent and fade only the picture; the
    // header stays legible and the real desktop shows through the image.
    css.load_from_data(".jushot-pin, .jushot-pin-root { background-color: transparent; border: none; box-shadow: none; } .jushot-pin-header { background: rgba(22,24,29,0.95); min-height: 30px; border-bottom: 1px solid rgba(190,200,214,0.22); border-radius: 6px 6px 0 0; } .jushot-pin-button { background: transparent; border: none; border-radius: 4px; min-width: 27px; min-height: 26px; padding: 2px 5px; color: #d8dde4; } .jushot-pin-button:hover { background: rgba(255,255,255,0.13); } .jushot-pin-button:active { background: rgba(255,255,255,0.18); } .jushot-pin-opacity { min-width: 44px; font-size: 11px; font-weight: 600; }");
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("jushot-pin-root");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    header.add_css_class("jushot-pin-header");
    let label = gtk::Label::new(Some("PIN"));
    label.set_margin_start(10);
    label.set_hexpand(true);
    label.set_xalign(0.0);
    label.add_css_class("dim-label");
    header.append(&label);

    label.set_tooltip_text(Some("Drag the header or image to reposition"));
    // Move from an *absolute* cursor origin. Poll Hyprland only while the
    // gesture is active; reading GTK's drag offset while the window itself
    // moves creates feedback (half-speed movement, acceleration, or jumps).
    // A fixed-origin GTK fallback is retained if Hyprland IPC is unavailable.
    for target in [label.clone().upcast::<gtk::Widget>(), picture.clone().upcast::<gtk::Widget>()] {
        let drag = gtk::GestureDrag::new();
        let active = Rc::new(Cell::new(false));
        let absolute_origin = Rc::new(Cell::new(None::<DragOrigin>));
        let start_margin = Rc::new(Cell::new((0_i32, 0_i32)));
        {
            let window = window.downgrade();
            let active = active.clone();
            let absolute_origin = absolute_origin.clone();
            let start_margin = start_margin.clone();
            drag.connect_drag_begin(move |_, _, _| {
                let Some(window) = window.upgrade() else { return; };
                let margin = (window.margin(Edge::Left), window.margin(Edge::Top));
                start_margin.set(margin);
                let origin = hyprland_cursor().map(|cursor| DragOrigin { cursor, margin });
                absolute_origin.set(origin);
                active.set(true);
                if origin.is_none() { return; }
                let window = window.downgrade();
                let active = active.clone();
                let absolute_origin = absolute_origin.clone();
                gtk::glib::timeout_add_local(Duration::from_millis(16), move || {
                    if !active.get() { return gtk::glib::ControlFlow::Break; }
                    let Some(window) = window.upgrade() else { return gtk::glib::ControlFlow::Break; };
                    let Some(origin) = absolute_origin.get() else { return gtk::glib::ControlFlow::Break; };
                    if let Some(cursor) = hyprland_cursor() {
                        set_pin_position(&window, drag_position(origin, cursor));
                    }
                    gtk::glib::ControlFlow::Continue
                });
            });
        }
        {
            let window = window.downgrade();
            let active = active.clone();
            let absolute_origin = absolute_origin.clone();
            let start_margin = start_margin.clone();
            drag.connect_drag_update(move |_, dx, dy| {
                if !active.get() || absolute_origin.get().is_some() { return; }
                if let Some(window) = window.upgrade() {
                    // Fixed-start fallback; never accumulate cumulative GTK
                    // deltas into the already updated margin.
                    let origin = DragOrigin { cursor: (0.0, 0.0), margin: start_margin.get() };
                    set_pin_position(&window, drag_position(origin, (dx, dy)));
                }
            });
        }
        {
            let active = active.clone();
            let absolute_origin = absolute_origin.clone();
            drag.connect_drag_end(move |_, _, _| {
                active.set(false);
                absolute_origin.set(None);
            });
        }
        target.add_controller(drag);
    }

    let add_control = |label: &str, tooltip: &str| {
        let button = gtk::Button::with_label(label);
        button.add_css_class("jushot-pin-button");
        button.set_tooltip_text(Some(tooltip));
        header.append(&button);
        button
    };
    let minus = add_control("−", "Zoom out");
    let plus = add_control("+", "Zoom in");
    let fade = add_control("100%", "Screenshot transparency: 100% / 75% / 50% (header stays solid)");
    fade.add_css_class("jushot-pin-opacity");
    let close = add_control("×", "Close pinned reference");
    {
        let scale = scale.clone(); let apply = apply_size.clone();
        minus.connect_clicked(move |_| { scale.set((scale.get() / 1.2).max(initial_scale * 0.30)); apply(); });
    }
    {
        let scale = scale.clone(); let apply = apply_size.clone();
        plus.connect_clicked(move |_| { scale.set((scale.get() * 1.2).min(max_scale)); apply(); });
    }
    {
        let opacity = opacity.clone(); let picture = picture.downgrade();
        fade.connect_clicked(move |button| {
            let next = if opacity.get() > 0.9 { 0.75 } else if opacity.get() > 0.6 { 0.50 } else { 1.0 };
            opacity.set(next);
            button.set_label(&format!("{}%", (next * 100.0).round() as i32));
            if let Some(picture) = picture.upgrade() { picture.set_opacity(next); }
        });
    }
    {
        let window = window.downgrade();
        close.connect_clicked(move |_| { if let Some(window) = window.upgrade() { window.close(); } });
    }
    root.append(&header);
    root.append(&picture);
    window.set_child(Some(&root));
    window.present();
}

#[cfg(test)]
mod tests {
    #[test]
    fn moving_window_does_not_feed_back_into_drag_distance() {
        let origin = super::DragOrigin { cursor: (900.0, 400.0), margin: (56, 100) };
        // 180px cursor movement in six increments, regardless of how GTK's
        // local cursor coordinate changes as the surface follows the pointer.
        for step in 0..=6 {
            let cursor = (900.0 + 30.0 * f64::from(step), 400.0 + 10.0 * f64::from(step));
            assert_eq!(super::drag_position(origin, cursor), (56 + 30 * step, 100 + 10 * step));
        }
        assert_eq!(super::drag_position(origin, (700.0, 300.0)), (0, 0));
        assert_eq!(super::drag_position(origin, (f64::NAN, 500.0)), (56, 200));
    }

    #[test]
    fn cursor_reply_parses_signed_global_coordinates() {
        assert_eq!(super::parse_cursor_response("-1600, 225\n"), Some((-1600.0, 225.0)));
        assert_eq!(super::parse_cursor_response("12.5, -31.25"), Some((12.5, -31.25)));
        assert_eq!(super::parse_cursor_response("unknown request"), None);
        assert_eq!(super::parse_cursor_response("nan, 23"), None);
    }

    #[test]
    fn initial_pin_fit_keeps_native_resolution_or_smaller() {
        for (w, h) in [(400., 300.), (1920., 1080.), (3840., 2160.)] {
            let scale = (super::MAX_WIDTH / w).min(super::MAX_HEIGHT / h).min(1.0);
            assert!(scale > 0.0 && scale <= 1.0);
            assert!(w * scale <= super::MAX_WIDTH + 0.01);
            assert!(h * scale <= super::MAX_HEIGHT + 0.01);
        }
    }
}
