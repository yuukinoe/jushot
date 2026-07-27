use crate::export;
use crate::state::{Annotation, AppState, SessionMode, Tool};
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
        let area = area.clone();
        motion.connect_motion(move |_c, x, y| {
            let mut st = state.borrow_mut();
            let g = to_global(&st, mon_idx, x, y);
            st.last_global_pos = g;

            let redraw_all = st.annotation_drag.is_some() || st.dragging_palette || st.pointer_down;
            if st.annotation_drag.is_some() {
                st.update_annotation_drag(g);
            } else if st.dragging_palette {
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
            if redraw_all {
                st.redraw_all();
            } else if st.mode == SessionMode::ColorPicker || st.tool == Tool::Selection {
                // Only the loupe on the monitor under the pointer changes.
                // Redrawing every fullscreen surface here makes pointer motion
                // visibly lag on multi-monitor setups.
                area.queue_draw();
            }
        });
    }
    {
        let state = state.clone();
        let window = window.clone();
        motion.connect_enter(move |_c, x, y| {
            let mut st = state.borrow_mut();
            st.last_global_pos = to_global(&st, mon_idx, x, y);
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

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    {
        let state = state.clone();
        let area = area.clone();
        scroll.connect_scroll(move |_controller, _dx, dy| {
            let mut st = state.borrow_mut();
            if st.mode != SessionMode::ColorPicker && st.tool != Tool::Selection {
                return glib::Propagation::Proceed;
            }
            if st.adjust_selection_zoom(dy) {
                area.queue_draw();
            }
            glib::Propagation::Stop
        });
    }
    area.add_controller(scroll);

    // -- press/release: just flip shared booleans. Which physical window's
    // controller fires doesn't matter -- the state is shared, and
    // last_global_pos (kept current by whichever window's motion handler is
    // active) is used instead of this event's own local coordinates.
    let click = gtk::GestureClick::new();
    click.set_button(1);
    {
        let state = state.clone();
        let area = area.clone();
        click.connect_pressed(move |_g, _n, x, y| {
            let mut st = state.borrow_mut();
            let g = to_global(&st, mon_idx, x, y);
            st.last_global_pos = g;

            if st.mode == SessionMode::ColorPicker {
                let anchor = st.color_format_anchor();
                let buttons = toolbar::resolve_palette(&st.color_format_buttons, anchor);
                if let Some(id) = toolbar::hit_test(&buttons, g.0, g.1) {
                    st.set_color_format(id);
                    st.redraw_all();
                    return;
                }
                drop(st);
                export::finalize_color_pick(&state, g);
                return;
            }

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

            if st.begin_annotation_drag(g) {
                st.redraw_all();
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

            if st.annotation_drag.is_some() {
                st.finish_annotation_drag();
                st.redraw_all();
                return;
            }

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
                    st.select_last_annotation();
                }
                Tool::Arrow => {
                    let color = st.current_color;
                    st.annotations.push(Annotation::Arrow {
                        from: start,
                        to: end,
                        color,
                    });
                    st.select_last_annotation();
                }
                Tool::Blur => {
                    let rect = AppState::normalize(start, end);
                    st.annotations.push(Annotation::Blur { rect });
                    st.select_last_annotation();
                }
                Tool::Text => {}
                Tool::Stepper => st.add_step(end),
            }
            st.redraw_all();
        });
    }
    area.add_controller(click);

    let right_click = gtk::GestureClick::new();
    right_click.set_button(3);
    {
        let state = state.clone();
        right_click.connect_pressed(move |_gesture, _n, _x, _y| {
            let mut st = state.borrow_mut();
            if st.cancel_pending_operation() {
                st.redraw_all();
                return;
            }

            drop(st);
            export::finalize(&state, export::Action::Cancel);
        });
    }
    area.add_controller(right_click);
}

fn handle_toolbar_action(id: &str, state: &Rc<RefCell<AppState>>) {
    match id {
        "save" => export::finalize(state, export::Action::Save),
        "copy" => export::finalize(state, export::Action::Copy),
        "done" => export::finalize(state, export::Action::Both),
        "cancel" => export::finalize(state, export::Action::Cancel),
        "rect" => state.borrow_mut().set_tool(Tool::Rectangle),
        "arrow" => state.borrow_mut().set_tool(Tool::Arrow),
        "blur" => state.borrow_mut().set_tool(Tool::Blur),
        "text" => state.borrow_mut().set_tool(Tool::Text),
        "step" => state.borrow_mut().set_tool(Tool::Stepper),
        "sel" => state.borrow_mut().set_tool(Tool::Selection),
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
                        st.select_last_annotation();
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

        if st.mode == SessionMode::ColorPicker {
            match key {
                gdk::Key::Escape => {
                    drop(st);
                    export::finalize(&state, export::Action::Cancel);
                    return glib::Propagation::Stop;
                }
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    let point = st.last_global_pos;
                    drop(st);
                    export::finalize_color_pick(&state, point);
                    return glib::Propagation::Stop;
                }
                gdk::Key::_1 => st.set_color_format("hex"),
                gdk::Key::_2 => st.set_color_format("rgb"),
                gdk::Key::_3 => st.set_color_format("hsl"),
                gdk::Key::_4 => st.set_color_format("cmyk"),
                _ => false,
            };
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
            gdk::Key::Delete => {
                if st.delete_selected_annotation() {
                    st.redraw_all();
                    return glib::Propagation::Stop;
                }
            }
            gdk::Key::p | gdk::Key::c => st.set_tool(Tool::Selection),
            gdk::Key::r => st.set_tool(Tool::Rectangle),
            gdk::Key::z => st.set_tool(Tool::Arrow),
            gdk::Key::u => st.set_tool(Tool::Blur),
            gdk::Key::t => st.set_tool(Tool::Text),
            gdk::Key::s => st.set_tool(Tool::Stepper),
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

    if st.mode == SessionMode::ColorPicker {
        // The picker must show the captured colors without a dark overlay.
    } else if let Some(rect) = sel {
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
    if let Some(annotation) = st
        .selected_annotation
        .and_then(|index| st.annotations.get(index))
        .filter(|annotation| annotation.tool() == st.tool)
    {
        draw_annotation_selection(cr, annotation, &to_local);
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
                Tool::Stepper => Some(Annotation::Step {
                    pos: cur,
                    number: st
                        .annotations
                        .iter()
                        .filter(|annotation| matches!(annotation, Annotation::Step { .. }))
                        .count()
                        + 1,
                    color: st.current_color,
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

    if (st.mode == SessionMode::ColorPicker || st.tool == Tool::Selection)
        && st.active_monitor == Some(mon_idx)
    {
        draw_selection_loupe(cr, w, h, &st, mon);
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
        toolbar::draw_toolbar(cr, &st.toolbar_buttons, None, to_local);
    }

    // The palette always renders on whichever monitor it's currently
    // anchored to (the active one, or the first monitor as a default).
    let anchor_mon = st.active_monitor.unwrap_or(0);
    if anchor_mon == mon_idx {
        if st.mode == SessionMode::ColorPicker {
            let anchor = st.color_format_anchor();
            let formats = toolbar::resolve_palette(&st.color_format_buttons, anchor);
            toolbar::draw_toolbar(cr, &formats, Some(st.color_format.id()), to_local);
        } else {
            let anchor = st.palette_anchor();
            let palette = toolbar::resolve_palette(&st.palette_buttons, anchor);
            let active_tool = match st.tool {
                Tool::Selection => "sel",
                Tool::Rectangle => "rect",
                Tool::Arrow => "arrow",
                Tool::Blur => "blur",
                Tool::Text => "text",
                Tool::Stepper => "step",
            };
            toolbar::draw_toolbar(cr, &palette, Some(active_tool), to_local);
        }
    }
}

fn draw_selection_loupe(cr: &Context, w: f64, h: f64, st: &AppState, mon: &crate::state::Monitor) {
    const RADIUS: f64 = 92.0;
    const CURSOR_GAP: f64 = 24.0;
    const EDGE_MARGIN: f64 = 10.0;

    let cursor_x = st.last_global_pos.0 - mon.x as f64;
    let cursor_y = st.last_global_pos.1 - mon.y as f64;
    let place_axis = |cursor: f64, extent: f64| {
        let after = cursor + CURSOR_GAP + RADIUS;
        let before = cursor - CURSOR_GAP - RADIUS;
        let preferred = if after + RADIUS <= extent - EDGE_MARGIN {
            after
        } else {
            before
        };
        if extent >= 2.0 * (RADIUS + EDGE_MARGIN) {
            preferred.clamp(RADIUS + EDGE_MARGIN, extent - RADIUS - EDGE_MARGIN)
        } else {
            extent / 2.0
        }
    };
    let center_x = place_axis(cursor_x, w);
    let center_y = place_axis(cursor_y, h);

    let source_x = (st.last_global_pos.0 * st.pixel_scale - st.pixel_origin.0).floor() as i64;
    let source_y = (st.last_global_pos.1 * st.pixel_scale - st.pixel_origin.1).floor() as i64;
    let cell_size = st.selection_zoom / st.pixel_scale;
    let cells_each_side = (RADIUS / cell_size).ceil() as i64 + 1;

    let _ = cr.save();
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.45);
    cr.arc(
        center_x + 3.0,
        center_y + 5.0,
        RADIUS + 4.0,
        0.0,
        std::f64::consts::TAU,
    );
    let _ = cr.fill();

    cr.arc(center_x, center_y, RADIUS, 0.0, std::f64::consts::TAU);
    cr.clip();
    cr.set_source_rgb(0.04, 0.04, 0.05);
    let _ = cr.paint();
    cr.set_antialias(gtk::cairo::Antialias::None);

    for py in source_y - cells_each_side..=source_y + cells_each_side {
        for px in source_x - cells_each_side..=source_x + cells_each_side {
            if px < 0
                || py < 0
                || px >= st.full_image.width() as i64
                || py >= st.full_image.height() as i64
            {
                continue;
            }
            let pixel = st.full_image.get_pixel(px as u32, py as u32).0;
            cr.set_source_rgb(
                pixel[0] as f64 / 255.0,
                pixel[1] as f64 / 255.0,
                pixel[2] as f64 / 255.0,
            );
            let x = center_x + (px - source_x) as f64 * cell_size - cell_size / 2.0;
            let y = center_y + (py - source_y) as f64 * cell_size - cell_size / 2.0;
            cr.rectangle(x, y, cell_size + 0.5, cell_size + 0.5);
            let _ = cr.fill();
        }
    }

    if cell_size >= 3.0 {
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.28);
        cr.set_line_width(1.0);
        for offset in -cells_each_side..=cells_each_side + 1 {
            let line = offset as f64 * cell_size - cell_size / 2.0;
            cr.move_to(center_x - RADIUS, center_y + line);
            cr.line_to(center_x + RADIUS, center_y + line);
            cr.move_to(center_x + line, center_y - RADIUS);
            cr.line_to(center_x + line, center_y + RADIUS);
        }
        let _ = cr.stroke();
    }

    cr.set_antialias(gtk::cairo::Antialias::Default);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    cr.set_line_width(2.0);
    cr.rectangle(
        center_x - cell_size / 2.0,
        center_y - cell_size / 2.0,
        cell_size,
        cell_size,
    );
    let _ = cr.stroke();

    let monitor_rect = crate::capture::monitor_pixel_rect(mon, st.pixel_origin, st.pixel_scale);
    let coordinates = format!(
        "{:.0}×   px {}, {}",
        st.selection_zoom,
        source_x - monitor_rect.0,
        source_y - monitor_rect.1
    );
    let label = if st.mode == SessionMode::ColorPicker {
        st.formatted_color_at(st.last_global_pos)
            .map_or(coordinates.clone(), |color| {
                format!("{color}   {coordinates}")
            })
    } else {
        coordinates
    };
    let _ = cr.restore();

    cr.set_source_rgba(0.0, 0.0, 0.0, 0.95);
    cr.set_line_width(5.0);
    cr.arc(center_x, center_y, RADIUS, 0.0, std::f64::consts::TAU);
    let _ = cr.stroke();
    cr.set_source_rgba(0.55, 0.82, 1.0, 1.0);
    cr.set_line_width(2.5);
    cr.arc(center_x, center_y, RADIUS - 1.0, 0.0, std::f64::consts::TAU);
    let _ = cr.stroke();

    draw_loupe_label(cr, w, h, center_x, center_y, RADIUS, &label);
}

fn draw_loupe_label(
    cr: &Context,
    viewport_width: f64,
    viewport_height: f64,
    loupe_x: f64,
    loupe_y: f64,
    loupe_radius: f64,
    label: &str,
) {
    const HORIZONTAL_PADDING: f64 = 13.0;
    const BOX_HEIGHT: f64 = 30.0;

    cr.select_font_face(
        "sans-serif",
        gtk::cairo::FontSlant::Normal,
        gtk::cairo::FontWeight::Bold,
    );
    cr.set_font_size(12.0);
    let Ok(extents) = cr.text_extents(label) else {
        return;
    };
    let box_width = extents.width() + HORIZONTAL_PADDING * 2.0;
    let (box_x, box_y) = loupe_label_position(
        loupe_x,
        loupe_y,
        loupe_radius,
        box_width,
        BOX_HEIGHT,
        viewport_width,
        viewport_height,
    );

    rounded_rect_path(
        cr,
        box_x + 2.0,
        box_y + 3.0,
        box_width,
        BOX_HEIGHT,
        BOX_HEIGHT / 2.0,
    );
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.4);
    let _ = cr.fill();

    rounded_rect_path(cr, box_x, box_y, box_width, BOX_HEIGHT, BOX_HEIGHT / 2.0);
    cr.set_source_rgba(0.04, 0.05, 0.07, 0.96);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.55, 0.82, 1.0, 1.0);
    cr.set_line_width(1.5);
    let _ = cr.stroke();

    cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
    cr.move_to(
        box_x + (box_width - extents.width()) / 2.0 - extents.x_bearing(),
        box_y + (BOX_HEIGHT - extents.height()) / 2.0 - extents.y_bearing(),
    );
    let _ = cr.show_text(label);
}

fn loupe_label_position(
    loupe_x: f64,
    loupe_y: f64,
    loupe_radius: f64,
    box_width: f64,
    box_height: f64,
    viewport_width: f64,
    viewport_height: f64,
) -> (f64, f64) {
    const GAP: f64 = 8.0;
    const MARGIN: f64 = 8.0;

    let centered_x = (loupe_x - box_width / 2.0)
        .clamp(MARGIN, (viewport_width - box_width - MARGIN).max(MARGIN));
    let below_y = loupe_y + loupe_radius + GAP;
    if below_y + box_height <= viewport_height - MARGIN {
        return (centered_x, below_y);
    }

    let above_y = loupe_y - loupe_radius - GAP - box_height;
    if above_y >= MARGIN {
        return (centered_x, above_y);
    }

    let centered_y = (loupe_y - box_height / 2.0)
        .clamp(MARGIN, (viewport_height - box_height - MARGIN).max(MARGIN));
    let right_x = loupe_x + loupe_radius + GAP;
    if right_x + box_width <= viewport_width - MARGIN {
        return (right_x, centered_y);
    }

    let left_x = loupe_x - loupe_radius - GAP - box_width;
    if left_x >= MARGIN {
        return (left_x, centered_y);
    }

    (centered_x, centered_y)
}

fn rounded_rect_path(cr: &Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    cr.new_sub_path();
    cr.arc(
        x + width - radius,
        y + radius,
        radius,
        -std::f64::consts::FRAC_PI_2,
        0.0,
    );
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        std::f64::consts::FRAC_PI_2,
    );
    cr.arc(
        x + radius,
        y + height - radius,
        radius,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + radius,
        y + radius,
        radius,
        std::f64::consts::PI,
        3.0 * std::f64::consts::FRAC_PI_2,
    );
    cr.close_path();
}

fn draw_annotation_selection(
    cr: &Context,
    annotation: &Annotation,
    to_local: &impl Fn(f64, f64) -> (f64, f64),
) {
    let bounds = annotation.bounds();
    let padding = 6.0;
    let (lx, ly) = to_local(bounds.0 - padding, bounds.1 - padding);
    let width = bounds.2 + padding * 2.0;
    let height = bounds.3 + padding * 2.0;

    let _ = cr.save();
    cr.set_dash(&[5.0, 4.0], 0.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.9);
    cr.set_line_width(3.5);
    cr.rectangle(lx, ly, width, height);
    let _ = cr.stroke();
    cr.set_source_rgba(0.55, 0.82, 1.0, 1.0);
    cr.set_line_width(1.8);
    cr.rectangle(lx, ly, width, height);
    let _ = cr.stroke();
    let _ = cr.restore();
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
        Annotation::Step { pos, number, color } => {
            let (lx, ly) = to_local(pos.0, pos.1);
            cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
            cr.arc(lx, ly, 20.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            cr.set_source_rgba(color.0, color.1, color.2, 1.0);
            cr.arc(lx, ly, 18.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();

            let label = number.to_string();
            cr.select_font_face(
                "sans-serif",
                gtk::cairo::FontSlant::Normal,
                gtk::cairo::FontWeight::Bold,
            );
            cr.set_font_size(20.0);
            if let Ok(extents) = cr.text_extents(&label) {
                cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
                cr.move_to(
                    lx - extents.width() / 2.0 - extents.x_bearing(),
                    ly - extents.height() / 2.0 - extents.y_bearing(),
                );
                let _ = cr.show_text(&label);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::loupe_label_position;

    #[test]
    fn loupe_label_prefers_below_then_above() {
        assert_eq!(
            loupe_label_position(250.0, 150.0, 92.0, 120.0, 30.0, 500.0, 500.0),
            (190.0, 250.0)
        );
        assert_eq!(
            loupe_label_position(250.0, 430.0, 92.0, 120.0, 30.0, 500.0, 500.0),
            (190.0, 300.0)
        );
    }

    #[test]
    fn loupe_label_uses_a_side_when_vertical_space_is_unavailable() {
        assert_eq!(
            loupe_label_position(100.0, 100.0, 92.0, 120.0, 30.0, 500.0, 200.0),
            (200.0, 85.0)
        );
    }
}
