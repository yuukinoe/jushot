use crate::export;
use crate::state::{Annotation, AppState, Tool};
use crate::toolbar;
use gtk::cairo::Context;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow, DrawingArea, Overlay, Picture};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;

const PALETTE: [(f64, f64, f64); 6] = [
    (0.0, 1.0, 1.0),       // cyan
    (0.647, 0.165, 0.165), // brown
    (0.863, 0.078, 0.235), // crimson
    (1.0, 0.078, 0.576),   // pink
    (1.0, 0.843, 0.0),     // gold
    (0.0, 0.502, 0.0),     // green
];

const CLICK_THRESHOLD: f64 = 6.0;
pub const CALIBRATION_MARKER_SIZE: i32 = 12;

thread_local! {
    static RECYCLED_WINDOWS: RefCell<Vec<ApplicationWindow>> = const { RefCell::new(Vec::new()) };
    static SESSION_WINDOWS: RefCell<Vec<ApplicationWindow>> = const { RefCell::new(Vec::new()) };
    static SESSION_KEYS: RefCell<Vec<(ApplicationWindow, gtk::EventControllerKey)>> =
        const { RefCell::new(Vec::new()) };
}

pub fn show_calibration_markers(
    app: &Application,
    monitors: &[crate::state::Monitor],
    left_margin: i32,
) -> Vec<ApplicationWindow> {
    let mut windows = Vec::with_capacity(monitors.len());
    let completed_ticks = Rc::new(Cell::new(0usize));
    let mut recycled = RECYCLED_WINDOWS.with(|pool| std::mem::take(&mut *pool.borrow_mut()));
    if recycled.len() != monitors.len() {
        for window in recycled.drain(..) {
            window.close();
        }
    }
    let mut recycled = recycled.into_iter();

    for monitor in monitors {
        let window = recycled.next().unwrap_or_else(|| {
            let window = ApplicationWindow::new(app);
            window.init_layer_shell();
            window
        });
        window.set_layer(Layer::Overlay);
        window.set_anchor(Edge::Left, true);
        window.set_anchor(Edge::Right, false);
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Bottom, false);
        window.set_margin(Edge::Left, left_margin);
        window.set_margin(Edge::Top, 0);
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_default_size(CALIBRATION_MARKER_SIZE, CALIBRATION_MARKER_SIZE);

        if let Some(display) = gdk::Display::default() {
            let gmonitors = display.monitors();
            for i in 0..gmonitors.n_items() {
                if let Some(obj) = gmonitors.item(i) {
                    if let Ok(gmon) = obj.downcast::<gdk::Monitor>() {
                        if gmon.connector().as_deref() == Some(monitor.name.as_str()) {
                            window.set_monitor(&gmon);
                            break;
                        }
                    }
                }
            }
        }

        let marker = DrawingArea::new();
        marker.set_content_width(CALIBRATION_MARKER_SIZE);
        marker.set_content_height(CALIBRATION_MARKER_SIZE);
        marker.set_draw_func(|_, cr, _, _| {
            cr.set_source_rgb(1.0, 0.0, 0.0);
            let _ = cr.paint();
        });
        {
            let completed_ticks = completed_ticks.clone();
            marker.connect_realize(move |marker| {
                if let Some(frame_clock) = marker.frame_clock() {
                    let completed_ticks = completed_ticks.clone();
                    let reported = Cell::new(false);
                    frame_clock.connect_after_paint(move |_| {
                        if !reported.replace(true) {
                            completed_ticks.set(completed_ticks.get() + 1);
                        }
                    });
                }
            });
        }
        window.set_child(Some(&marker));
        window.present();
        windows.push(window);
    }

    crate::profiling::mark("calibration marker windows presented");
    settle_calibration_frames(&completed_ticks, windows.len());
    crate::profiling::mark("calibration marker frame wait finished");
    windows
}

fn settle_calibration_frames(completed_ticks: &Cell<usize>, expected: usize) {
    let context = glib::MainContext::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
    while completed_ticks.get() < expected && std::time::Instant::now() < deadline {
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Creates one layer-shell overlay window per monitor. All windows share the
/// same `AppState`, which is what keeps a selection dragged across a monitor
/// boundary coherent -- see the comment on `AppState::pointer_down` for why
/// this doesn't use GTK's built-in drag gesture.
pub fn build_windows(
    app: &Application,
    state: Rc<RefCell<AppState>>,
    calibration_windows: Vec<ApplicationWindow>,
) {
    let count = state.borrow().monitors.len();
    debug_assert_eq!(calibration_windows.len(), count);
    let texture_data = {
        let st = state.borrow();
        let full_image = &st.full_image;
        let monitors = &st.monitors;
        let pixel_origin = st.pixel_origin;
        let pixel_scale = st.pixel_scale;
        std::thread::scope(|scope| {
            let jobs: Vec<_> = monitors
                .iter()
                .map(|monitor| {
                    scope.spawn(move || {
                        export::crop_monitor_texture_data(
                            full_image,
                            monitor,
                            pixel_origin,
                            pixel_scale,
                        )
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|job| job.join().expect("monitor texture worker panicked"))
                .collect::<Vec<_>>()
        })
    };
    crate::profiling::mark("monitor images cropped");
    let textures = texture_data
        .into_iter()
        .map(export::texture_from_monitor_data);
    let mut windows = Vec::with_capacity(count);
    let mut key_controllers = Vec::with_capacity(count);
    for (idx, (window, texture)) in calibration_windows.into_iter().zip(textures).enumerate() {
        let (window, keys) = build_window(app, state.clone(), idx, window, texture);
        key_controllers.push((window.clone(), keys));
        windows.push(window);
    }
    // Give the first monitor keyboard focus by default; it'll transfer to
    // whichever monitor the cursor moves onto (see enter/leave below).
    if let Some(first) = windows.first() {
        first.set_keyboard_mode(KeyboardMode::Exclusive);
    }
    SESSION_WINDOWS.with(|session| *session.borrow_mut() = windows);
    SESSION_KEYS.with(|keys| *keys.borrow_mut() = key_controllers);
}

fn build_window(
    app: &Application,
    state: Rc<RefCell<AppState>>,
    mon_idx: usize,
    window: ApplicationWindow,
    texture: gdk::Texture,
) -> (ApplicationWindow, gtk::EventControllerKey) {
    debug_assert_eq!(window.application().as_ref(), Some(app));
    window.set_layer(Layer::Overlay);
    window.set_anchor(Edge::Left, true);
    window.set_anchor(Edge::Right, true);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Bottom, true);
    window.set_margin(Edge::Left, 0);
    window.set_margin(Edge::Top, 0);
    window.set_exclusive_zone(-1);
    // Keyboard focus follows the cursor (see the enter/leave handlers
    // below) rather than being pinned to one window the whole time -- so
    // shortcuts work no matter which monitor you're pointing at, without
    // four windows fighting over an exclusive grab at once.
    window.set_keyboard_mode(KeyboardMode::None);

    // Bind the layer surface to a specific physical output by matching the
    // connector name (e.g. "DP-4") against the Wayland output name.
    let mon_name = state.borrow().monitors[mon_idx].name.clone();
    if let Some(display) = gdk::Display::default() {
        let gmonitors = display.monitors();
        for i in 0..gmonitors.n_items() {
            if let Some(obj) = gmonitors.item(i) {
                if let Ok(gmon) = obj.downcast::<gdk::Monitor>() {
                    if gmon.connector().as_deref() == Some(mon_name.as_str()) {
                        window.set_monitor(&gmon);
                        break;
                    }
                }
            }
        }
    }

    let picture = Picture::for_paintable(&texture);
    picture.set_can_shrink(false);
    picture.set_keep_aspect_ratio(false);
    picture.set_hexpand(true);
    picture.set_vexpand(true);

    let drawing_area = DrawingArea::new();
    drawing_area.set_hexpand(true);
    drawing_area.set_vexpand(true);
    drawing_area.set_focusable(true);

    let overlay = Overlay::new();
    overlay.set_child(Some(&picture));
    overlay.add_overlay(&drawing_area);
    window.set_child(Some(&overlay));

    {
        let state = state.clone();
        drawing_area.set_draw_func(move |_area, cr, w, h| {
            draw_frame(cr, w as f64, h as f64, &state, mon_idx);
        });
    }

    state.borrow_mut().redraw_areas.push(drawing_area.clone());

    setup_pointer(&drawing_area, &window, state.clone(), mon_idx);
    let keys = setup_keys(&window, state.clone());

    window.present();

    {
        let area = drawing_area.clone();
        glib::idle_add_local(move || {
            area.queue_draw();
            glib::ControlFlow::Break
        });
    }

    (window, keys)
}

pub fn recycle_session_windows() {
    SESSION_KEYS.with(|keys| {
        for (window, controller) in std::mem::take(&mut *keys.borrow_mut()) {
            window.remove_controller(&controller);
        }
    });
    let windows = SESSION_WINDOWS.with(|session| std::mem::take(&mut *session.borrow_mut()));
    for window in &windows {
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_visible(false);
        window.set_child(None::<&gtk::Widget>);
    }
    RECYCLED_WINDOWS.with(|pool| *pool.borrow_mut() = windows);
}

fn to_global(state: &AppState, mon_idx: usize, lx: f64, ly: f64) -> (f64, f64) {
    let mon = &state.monitors[mon_idx];
    (lx + mon.x as f64, ly + mon.y as f64)
}

fn setup_pointer(
    area: &DrawingArea,
    window: &ApplicationWindow,
    state: Rc<RefCell<AppState>>,
    mon_idx: usize,
) {
    // -- motion + enter/leave: this is what makes cross-monitor dragging and
    // "active monitor" tracking work. Every one of our windows reports its
    // own motion whenever the cursor is physically over it, regardless of
    // which window a drag started on -- so a drag begun on monitor A keeps
    // updating correctly once the cursor moves onto monitor B's window,
    // because B's own motion controller picks it up and both share state.
    let motion = gtk::EventControllerMotion::new();
    {
        let state = state.clone();
        motion.connect_motion(move |_c, x, y| {
            let mut st = state.borrow_mut();
            let g = to_global(&st, mon_idx, x, y);
            st.last_global_pos = g;

            if st.dragging_palette {
                if let Some(anchor_pt) = st.palette_drag_anchor {
                    let dx = g.0 - anchor_pt.0;
                    let dy = g.1 - anchor_pt.1;
                    st.palette_offset = (
                        st.palette_offset_at_drag_start.0 + dx,
                        st.palette_offset_at_drag_start.1 + dy,
                    );
                }
            } else if st.pointer_down {
                if let Some(start) = st.drag_start {
                    if st.tool == Tool::Selection {
                        st.selection = Some(AppState::normalize(start, g));
                    }
                    st.drag_current = Some(g);
                }
            }
            st.redraw_all();
        });
    }
    {
        let state = state.clone();
        let window = window.clone();
        motion.connect_enter(move |_c, _x, _y| {
            let mut st = state.borrow_mut();
            st.active_monitor = Some(mon_idx);
            window.set_keyboard_mode(KeyboardMode::Exclusive);
            st.redraw_all();
        });
    }
    {
        let window = window.clone();
        motion.connect_leave(move |_c| {
            window.set_keyboard_mode(KeyboardMode::None);
        });
    }
    area.add_controller(motion);

    // -- press/release: just flip shared booleans. Which physical window's
    // controller fires doesn't matter -- the state is shared, and
    // last_global_pos (kept current by whichever window's motion handler is
    // active) is used instead of this event's own local coordinates.
    let click = gtk::GestureClick::new();
    click.set_button(0); // any button
    {
        let state = state.clone();
        let area = area.clone();
        click.connect_pressed(move |_g, _n, x, y| {
            let mut st = state.borrow_mut();
            let g = to_global(&st, mon_idx, x, y);
            st.last_global_pos = g;

            let anchor = st.palette_anchor();
            let palette = toolbar::resolve_palette(&st.palette_buttons, anchor);
            if let Some(id) = toolbar::hit_test(&palette, g.0, g.1) {
                if id == toolbar::PALETTE_HANDLE_ID {
                    st.dragging_palette = true;
                    st.palette_drag_anchor = Some(g);
                    st.palette_offset_at_drag_start = st.palette_offset;
                } else {
                    st.pending_text_pos = None;
                    drop(st);
                    handle_toolbar_action(id, &state);
                }
                area.queue_draw();
                return;
            }

            // Drawing tools work directly on the frozen screenshot at any
            // time -- no need to make a selection first.
            if st.tool == Tool::Text {
                st.pending_text_pos = Some(g);
                st.drag_start = None;
                st.pointer_down = false;
            } else {
                st.drag_start = Some(g);
                st.pointer_down = true;
            }
            area.queue_draw();
        });
    }
    {
        let state = state.clone();
        click.connect_released(move |_g, _n, x, y| {
            let mut st = state.borrow_mut();
            let _ = (x, y); // see comment above: last_global_pos is authoritative

            if st.dragging_palette {
                st.dragging_palette = false;
                st.palette_drag_anchor = None;
                return;
            }

            if !st.pointer_down {
                return;
            }
            st.pointer_down = false;
            let Some(start) = st.drag_start.take() else {
                return;
            };
            st.drag_current = None;
            let end = st.last_global_pos;
            let distance = ((end.0 - start.0).powi(2) + (end.1 - start.1).powi(2)).sqrt();

            match st.tool {
                Tool::Selection => {
                    let rect = if distance < CLICK_THRESHOLD {
                        let click_mon = st.active_monitor.unwrap_or(mon_idx);
                        let mon = st.monitors[click_mon].clone();
                        (
                            mon.x as f64,
                            mon.y as f64,
                            mon.logical_width(),
                            mon.logical_height(),
                        )
                    } else {
                        AppState::normalize(start, end)
                    };
                    st.selection = Some(rect);
                    // No confirmation step: save + copy immediately.
                    drop(st);
                    export::finalize(&state, export::Action::Both);
                    return;
                }
                Tool::Rectangle => {
                    let rect = AppState::normalize(start, end);
                    let color = st.current_color;
                    st.annotations.push(Annotation::Rectangle { rect, color });
                }
                Tool::Arrow => {
                    let color = st.current_color;
                    st.annotations.push(Annotation::Arrow {
                        from: start,
                        to: end,
                        color,
                    });
                }
                Tool::Blur => {
                    let rect = AppState::normalize(start, end);
                    st.annotations.push(Annotation::Blur { rect });
                }
                Tool::Text => {}
            }
            st.redraw_all();
        });
    }
    area.add_controller(click);
}

fn handle_toolbar_action(id: &str, state: &Rc<RefCell<AppState>>) {
    match id {
        "save" => export::finalize(state, export::Action::Save),
        "copy" => export::finalize(state, export::Action::Copy),
        "done" => export::finalize(state, export::Action::Both),
        "cancel" => export::finalize(state, export::Action::Cancel),
        "rect" => state.borrow_mut().tool = Tool::Rectangle,
        "arrow" => state.borrow_mut().tool = Tool::Arrow,
        "blur" => state.borrow_mut().tool = Tool::Blur,
        "text" => state.borrow_mut().tool = Tool::Text,
        "sel" => state.borrow_mut().tool = Tool::Selection,
        _ => {}
    }
}

fn setup_keys(window: &ApplicationWindow, state: Rc<RefCell<AppState>>) -> gtk::EventControllerKey {
    let controller = gtk::EventControllerKey::new();
    controller.connect_key_pressed(move |_c, key, _code, _mods| {
        let mut st = state.borrow_mut();

        // While typing a text annotation, keys go to the text buffer first.
        if let Some(pos) = st.pending_text_pos {
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    let text = st.pending_text_buffer.clone();
                    if !text.is_empty() {
                        let color = st.current_color;
                        st.annotations.push(Annotation::Text { pos, text, color });
                    }
                    st.pending_text_pos = None;
                    st.pending_text_buffer.clear();
                }
                gdk::Key::Escape => {
                    st.pending_text_pos = None;
                    st.pending_text_buffer.clear();
                }
                gdk::Key::BackSpace => {
                    st.pending_text_buffer.pop();
                }
                _ => {
                    if let Some(c) = key.to_unicode() {
                        if !c.is_control() {
                            st.pending_text_buffer.push(c);
                        }
                    }
                }
            }
            st.redraw_all();
            return glib::Propagation::Stop;
        }

        match key {
            gdk::Key::Escape => {
                drop(st);
                export::finalize(&state, export::Action::Cancel);
                return glib::Propagation::Stop;
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                drop(st);
                export::finalize(&state, export::Action::Copy);
                return glib::Propagation::Stop;
            }
            gdk::Key::p | gdk::Key::c => st.tool = Tool::Selection,
            gdk::Key::r => st.tool = Tool::Rectangle,
            gdk::Key::z => st.tool = Tool::Arrow,
            gdk::Key::u => st.tool = Tool::Blur,
            gdk::Key::t => st.tool = Tool::Text,
            gdk::Key::_1 => st.current_color = PALETTE[0],
            gdk::Key::_2 => st.current_color = PALETTE[1],
            gdk::Key::_3 => st.current_color = PALETTE[2],
            gdk::Key::_4 => st.current_color = PALETTE[3],
            gdk::Key::_5 => st.current_color = PALETTE[4],
            gdk::Key::_6 => st.current_color = PALETTE[5],
            _ => {}
        }
        st.redraw_all();
        glib::Propagation::Proceed
    });
    window.add_controller(controller.clone());
    controller
}

fn draw_frame(cr: &Context, w: f64, h: f64, state: &Rc<RefCell<AppState>>, mon_idx: usize) {
    let st = state.borrow();
    let mon = &st.monitors[mon_idx];
    let to_local = |gx: f64, gy: f64| (gx - mon.x as f64, gy - mon.y as f64);

    let live_selection = if st.tool == Tool::Selection {
        st.drag_start
            .zip(st.drag_current)
            .map(|(a, b)| AppState::normalize(a, b))
    } else {
        None
    };
    let sel = live_selection.or(st.selection);

    if let Some(rect) = sel {
        cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.45);
        cr.rectangle(0.0, 0.0, w, h);
        let (lx, ly) = to_local(rect.0, rect.1);
        cr.rectangle(lx, ly, rect.2, rect.3);
        let _ = cr.fill();

        cr.set_source_rgba(1.0, 1.0, 1.0, 0.9);
        cr.set_line_width(1.5);
        cr.rectangle(lx, ly, rect.2, rect.3);
        let _ = cr.stroke();
    } else {
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.25);
        cr.rectangle(0.0, 0.0, w, h);
        let _ = cr.fill();
    }

    for ann in &st.annotations {
        draw_annotation(cr, ann, &to_local);
    }

    // live preview while dragging a shape tool
    if st.tool != Tool::Selection {
        if let (Some(start), Some(cur)) = (st.drag_start, st.drag_current) {
            let preview = match st.tool {
                Tool::Rectangle => Some(Annotation::Rectangle {
                    rect: AppState::normalize(start, cur),
                    color: st.current_color,
                }),
                Tool::Arrow => Some(Annotation::Arrow {
                    from: start,
                    to: cur,
                    color: st.current_color,
                }),
                Tool::Blur => Some(Annotation::Blur {
                    rect: AppState::normalize(start, cur),
                }),
                _ => None,
            };
            if let Some(a) = preview {
                draw_annotation(cr, &a, &to_local);
            }
        }
    }

    // live text buffer preview
    if let Some(pos) = st.pending_text_pos {
        let (lx, ly) = to_local(pos.0, pos.1);
        cr.set_source_rgba(
            st.current_color.0,
            st.current_color.1,
            st.current_color.2,
            1.0,
        );
        cr.select_font_face(
            "sans-serif",
            gtk::cairo::FontSlant::Normal,
            gtk::cairo::FontWeight::Bold,
        );
        cr.set_font_size(24.0);
        cr.move_to(lx, ly + 20.0);
        let _ = cr.show_text(&format!("{}_", st.pending_text_buffer));
    }

    // Active-monitor indicator: a bright border around whichever monitor
    // the cursor is currently over.
    if st.active_monitor == Some(mon_idx) {
        cr.set_source_rgba(0.30, 0.65, 1.0, 0.9);
        cr.set_line_width(4.0);
        cr.rectangle(2.0, 2.0, w - 4.0, h - 4.0);
        let _ = cr.stroke();
    }

    if !st.toolbar_buttons.is_empty() {
        toolbar::draw_toolbar(cr, &st.toolbar_buttons, to_local);
    }

    // The palette always renders on whichever monitor it's currently
    // anchored to (the active one, or the first monitor as a default).
    let anchor_mon = st.active_monitor.unwrap_or(0);
    if anchor_mon == mon_idx {
        let anchor = st.palette_anchor();
        let palette = toolbar::resolve_palette(&st.palette_buttons, anchor);
        toolbar::draw_toolbar(cr, &palette, to_local);
    }
}

fn draw_annotation(cr: &Context, ann: &Annotation, to_local: &impl Fn(f64, f64) -> (f64, f64)) {
    match ann {
        Annotation::Rectangle { rect, color } => {
            let (lx, ly) = to_local(rect.0, rect.1);
            cr.set_source_rgba(color.0, color.1, color.2, 1.0);
            cr.set_line_width(3.0);
            cr.rectangle(lx, ly, rect.2, rect.3);
            let _ = cr.stroke();
        }
        Annotation::Arrow { from, to, color } => {
            let (fx, fy) = to_local(from.0, from.1);
            let (tx, ty) = to_local(to.0, to.1);
            cr.set_source_rgba(color.0, color.1, color.2, 1.0);
            cr.set_line_width(3.0);
            cr.move_to(fx, fy);
            cr.line_to(tx, ty);
            let _ = cr.stroke();

            let angle = (ty - fy).atan2(tx - fx);
            let head_len = 14.0;
            let spread = 0.5;
            for sign in [-1.0, 1.0] {
                let a = angle + std::f64::consts::PI + sign * spread;
                cr.move_to(tx, ty);
                cr.line_to(tx + head_len * a.cos(), ty + head_len * a.sin());
            }
            let _ = cr.stroke();
        }
        Annotation::Blur { rect } => {
            // Live preview only -- actual pixelation is baked into the pixel
            // buffer at export time (see export.rs). Here we just show a
            // translucent hatched placeholder so the user knows it's marked.
            let (lx, ly) = to_local(rect.0, rect.1);
            cr.set_source_rgba(0.6, 0.6, 0.6, 0.5);
            cr.rectangle(lx, ly, rect.2, rect.3);
            let _ = cr.fill();
        }
        Annotation::Text { pos, text, color } => {
            let (lx, ly) = to_local(pos.0, pos.1);
            cr.set_source_rgba(color.0, color.1, color.2, 1.0);
            cr.select_font_face(
                "sans-serif",
                gtk::cairo::FontSlant::Normal,
                gtk::cairo::FontWeight::Bold,
            );
            cr.set_font_size(24.0);
            cr.move_to(lx, ly + 20.0);
            let _ = cr.show_text(text);
        }
    }
}
