use crate::export;
use crate::state::{Annotation, AppState, SessionMode, Tool};
use crate::toolbar;
use gtk::cairo::Context;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow, DrawingArea, Overlay, Picture};
use crate::platform::layer::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::RefCell;
use std::rc::Rc;

const CLICK_THRESHOLD: f64 = 6.0;
const FONT_FAMILY: &str = "DejaVu Sans";

thread_local! {
    static SESSION_WINDOWS: RefCell<Vec<ApplicationWindow>> = const { RefCell::new(Vec::new()) };
    static SESSION_KEYS: RefCell<Vec<(ApplicationWindow, gtk::EventControllerKey)>> =
        const { RefCell::new(Vec::new()) };
}

/// Lazily rebuilt only when effect annotations change; reused across monitors.
/// Cairo surfaces are kept in the GTK main thread.
#[derive(Default)]
pub struct EffectCache {
    keys: Vec<Annotation>,
    tiles: Vec<EffectTile>,
    /// Screen copy pixels by source rectangle; the source never changes.
    copies: Vec<(crate::state::GlobalRect, gtk::cairo::ImageSurface)>,
}

struct EffectTile {
    image: gtk::cairo::ImageSurface,
    x: f64,
    y: f64,
}

fn make_effect_tile(st: &AppState, annotation: &Annotation) -> Option<EffectTile> {
    let (rect, kind) = crate::effects::effect_spec(annotation)?;
    let pixels = crate::effects::global_pixel_rect(rect, st.pixel_scale, st.pixel_origin);
    let (px, py, patch) = crate::effects::preview_patch(&st.full_image, pixels, kind)?;
    Some(EffectTile {
        image: rgba_surface(&patch)?,
        x: (px as f64 + st.pixel_origin.0)/st.pixel_scale,
        y: (py as f64 + st.pixel_origin.1)/st.pixel_scale,
    })
}

fn rgba_surface(patch: &image::RgbaImage) -> Option<gtk::cairo::ImageSurface> {
    let mut surface = gtk::cairo::ImageSurface::create(
        gtk::cairo::Format::ARgb32, patch.width() as i32, patch.height() as i32,
    ).ok()?;
    let stride = surface.stride() as usize;
    {
        let mut data = surface.data().ok()?;
        for (n, rgba) in patch.pixels().enumerate() {
            let x = n % patch.width() as usize;
            let y = n / patch.width() as usize;
            let offset = y*stride+x*4;
            let [r,g,b,a] = rgba.0;
            let premult = |v:u8| ((v as u16*a as u16+127)/255) as u8;
            #[cfg(target_endian = "little")]
            data[offset..offset+4].copy_from_slice(&[premult(b),premult(g),premult(r),a]);
            #[cfg(target_endian = "big")]
            data[offset..offset+4].copy_from_slice(&[a,premult(r),premult(g),premult(b)]);
        }
    }
    surface.mark_dirty();
    Some(surface)
}

/// Screen copies are drawn above raster effects and below vector shapes,
/// in the same order the export uses.
fn draw_screen_copies(cr: &Context, st: &AppState, mon: &crate::state::Monitor) {
    let mut cache = st.effect_cache.borrow_mut();
    for annotation in &st.annotations {
        let Annotation::ScreenCopy { rect, source } = annotation else { continue };
        if rect.2 <= 0.0 || rect.3 <= 0.0 { continue; }
        let index = match cache.copies.iter().position(|(key, _)| key == source) {
            Some(index) => index,
            None => {
                let Some(surface) = crate::effects::crop_global(&st.full_image, *source, st.pixel_scale, st.pixel_origin)
                    .and_then(|pixels| rgba_surface(&pixels)) else { continue };
                cache.copies.push((*source, surface));
                cache.copies.len() - 1
            }
        };
        let surface = &cache.copies[index].1;
        let _ = cr.save();
        cr.translate(rect.0 - mon.x as f64, rect.1 - mon.y as f64);
        cr.scale(rect.2 / surface.width() as f64, rect.3 / surface.height() as f64);
        if cr.set_source_surface(surface, 0.0, 0.0).is_ok() {
            let _ = cr.paint();
        }
        let _ = cr.restore();
    }
}

fn draw_effects(cr: &Context, st: &AppState, mon: &crate::state::Monitor, selection: Option<crate::state::GlobalRect>) {
    let mut keys:Vec<_> = st.annotations.iter().filter(|a| crate::effects::effect_spec(a).is_some()).cloned().collect();
    // Opaque redactions are always on top of lossy image filters.
    keys.sort_by_key(|ann| matches!(ann, Annotation::Redact { .. }));
    let mut cache = st.effect_cache.borrow_mut();
    if cache.keys != keys {
        cache.tiles = keys.iter().filter_map(|a|make_effect_tile(st,a)).collect();
        cache.keys = keys;
    }
    let _ = cr.save();
    if let Some((x,y,w,h)) = selection {
        cr.rectangle(x - mon.x as f64,y - mon.y as f64,w,h);
        cr.clip();
    }
    for tile in &cache.tiles {
        let _ = cr.save();
        cr.translate(tile.x - mon.x as f64,tile.y - mon.y as f64);
        cr.scale(1.0/st.pixel_scale,1.0/st.pixel_scale);
        if cr.set_source_surface(&tile.image, 0.0, 0.0).is_ok() {
            let _ = cr.paint();
        }
        let _ = cr.restore();
    }
    let _ = cr.restore();
}

fn create_windows(app: &Application, count: usize) -> Vec<ApplicationWindow> {
    (0..count)
        .map(|_| {
            let window = ApplicationWindow::new(app);
            window.init_layer_shell();
            window.set_namespace("jushot");
            window
        })
        .collect()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn bind_window_to_monitor(window: &ApplicationWindow, name: &str) {
    window.set_monitor_name(name);
}

#[cfg(target_os = "linux")]
pub(crate) fn bind_window_to_monitor(window: &ApplicationWindow, connector: &str) {
    if let Some(display) = gdk::Display::default() {
        let monitors = display.monitors();
        for i in 0..monitors.n_items() {
            if let Some(obj) = monitors.item(i) {
                if let Ok(monitor) = obj.downcast::<gdk::Monitor>() {
                    if monitor.connector().as_deref() == Some(connector) {
                        window.set_monitor(&monitor);
                        break;
                    }
                }
            }
        }
    }
}

/// Creates one layer-shell overlay window per monitor. All windows share the
/// same `AppState`, which is what keeps a selection dragged across a monitor
/// boundary coherent -- see the comment on `AppState::pointer_down` for why
/// this doesn't use GTK's built-in drag gesture.
pub fn build_windows(app: &Application, state: Rc<RefCell<AppState>>) {
    let count = state.borrow().monitors.len();
    let available_windows = create_windows(app, count);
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
    for (idx, (window, texture)) in available_windows.into_iter().zip(textures).enumerate() {
        let (window, keys) = build_window(app, state.clone(), idx, window, texture);
        key_controllers.push((window.clone(), keys));
        windows.push(window);
    }
    initialize_pointer_focus(state, &windows);
    SESSION_WINDOWS.with(|session| *session.borrow_mut() = windows);
    SESSION_KEYS.with(|keys| *keys.borrow_mut() = key_controllers);
}

fn initialize_pointer_focus(state: Rc<RefCell<AppState>>, windows: &[ApplicationWindow]) {
    let windows = windows
        .iter()
        .enumerate()
        .map(|(index, window)| (index, window.downgrade()))
        .collect::<Vec<_>>();
    let mut attempts = 0;

    // A surface mapped directly under a stationary pointer does not produce
    // EventControllerMotion::enter reliably on every compositor. Ask GDK
    // which of our surfaces owns the pointer after mapping and seed the
    // shared monitor state without requiring the user to leave and re-enter.
    glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
        attempts += 1;
        let pointer = gdk::Display::default()
            .and_then(|display| display.default_seat())
            .and_then(|seat| seat.pointer());
        if let Some(pointer) = pointer {
            let (pointer_surface, x, y) = pointer.surface_at_position();
            if let Some(pointer_surface) = pointer_surface {
                for (mon_idx, weak_window) in &windows {
                    let Some(window) = weak_window.upgrade() else {
                        continue;
                    };
                    if window.surface().as_ref() == Some(&pointer_surface) {
                        let mut st = state.borrow_mut();
                        let point = to_global(&st, *mon_idx, x, y);
                        st.last_global_pos = point;
                        st.track_pointer_monitor(point);
                        if let Some(area) = st.redraw_areas.get(*mon_idx) {
                            area.grab_focus();
                        }
                        st.redraw_all();
                        return glib::ControlFlow::Break;
                    }
                }
            }
        }

        if attempts >= 15 {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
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
    window.set_opacity(1.0);
    // Keyboard focus follows the cursor (see the enter/leave handlers
    // below) rather than being pinned to one window the whole time -- so
    // shortcuts work no matter which monitor you're pointing at, without
    // four windows fighting over an exclusive grab at once.
    // Set this before mapping. Every monitor surface handles the same shared
    // state, so whichever one the compositor focuses can process Escape.
    // Toggling the mode from pointer enter/leave events proved racy when the
    // windows were reused for a later session.
    window.set_keyboard_mode(KeyboardMode::Exclusive);

    let mon_name = state.borrow().monitors[mon_idx].name.clone();
    bind_window_to_monitor(&window, &mon_name);

    let picture = Picture::for_paintable(&texture);
    picture.set_can_shrink(false);
    picture.set_content_fit(gtk::ContentFit::Fill);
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

    setup_pointer(&drawing_area, state.clone(), mon_idx);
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
    for window in windows {
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_child(None::<&gtk::Widget>);
        window.close();
    }
    crate::platform::restore_focus();
}

/// Widget units per global unit on one monitor. Both are the same in Wayland's
/// logical space. On Windows, GTK rounds each monitor's scale down to a whole
/// number, so a widget covering the monitor can be larger than its global size.
fn widget_scale(state: &AppState, mon_idx: usize) -> (f64, f64) {
    if cfg!(target_os = "linux") { return (1.0, 1.0); }
    let (Some(area), mon) = (state.redraw_areas.get(mon_idx), &state.monitors[mon_idx]) else { return (1.0, 1.0); };
    if area.width() <= 0 || area.height() <= 0 { return (1.0, 1.0); }
    (f64::from(area.width()) / mon.logical_width(), f64::from(area.height()) / mon.logical_height())
}

fn to_global(state: &AppState, mon_idx: usize, lx: f64, ly: f64) -> (f64, f64) {
    let mon = &state.monitors[mon_idx];
    let (sx, sy) = widget_scale(state, mon_idx);
    (lx / sx + mon.x as f64, ly / sy + mon.y as f64)
}

fn setup_pointer(area: &DrawingArea, state: Rc<RefCell<AppState>>, mon_idx: usize) {
    // -- motion + enter/leave: this is what makes cross-monitor dragging and
    // "active monitor" tracking work. Every one of our windows reports its
    // own motion whenever the cursor is physically over it, regardless of
    // which window a drag started on -- so a drag begun on monitor A keeps
    // updating correctly once the cursor moves onto monitor B's window,
    // because B's own motion controller picks it up and both share state.
    let motion = gtk::EventControllerMotion::new();
    {
        let state = state.clone();
        let area = area.downgrade();
        motion.connect_motion(move |controller, x, y| {
            let mut st = state.borrow_mut();
            let g = to_global(&st, mon_idx, x, y);
            st.last_global_pos = g;
            let monitor_changed = st.track_pointer_monitor(g);
            let shift_pressed = controller.current_event_state()
                .contains(gdk::ModifierType::SHIFT_MASK);
            let modifier_changed = st.window_snap_modifier != shift_pressed;
            st.window_snap_modifier = shift_pressed;

            let redraw_all = monitor_changed || modifier_changed || st.annotation_drag.is_some() || st.selection_drag.is_some() || st.dragging_palette || st.pointer_down;
            let picker_drag = st.color_picker.and_then(|p| p.dragging).zip(st.color_picker_origin());
            if let Some((part, origin)) = picker_drag {
                let color = st.color_picker.as_mut().map(|picker| {
                    picker.drag_to(part, origin, g);
                    picker.rgb()
                });
                if let Some(color) = color { st.current_color = color; }
                st.redraw_all();
                return;
            }
            if st.annotation_drag.is_some() {
                st.update_annotation_drag(g);
            } else if st.selection_drag.is_some() {
                st.update_selection_drag(g);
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
                        st.implicit_selection = false;
                        st.selection = Some(AppState::normalize(start, g));
                    }
                    if st.tool == Tool::Freehand {
                        let far_enough = st.freehand_points.last()
                            .is_none_or(|last| (last.0 - g.0).hypot(last.1 - g.1) >= 1.5);
                        if far_enough { st.freehand_points.push(g); }
                    }
                    st.drag_current = Some(g);
                }
            }
            // Update hover independently of the current tool. Without this,
            // Cairo-only controls never repaint while an annotation tool is active.
            let new_hover = if st.dragging_palette || st.pointer_down || st.annotation_drag.is_some() || st.selection_drag.is_some() {
                None
            } else if st.mode == SessionMode::ColorPicker {
                let buttons = toolbar::resolve_palette(&st.color_format_buttons, st.color_format_anchor());
                toolbar::hit_test(&buttons, g.0, g.1)
            } else {
                let buttons = toolbar::resolve_palette(st.current_palette(), st.palette_anchor());
                toolbar::hit_test(&buttons, g.0, g.1)
            };
            let hover_changed = st.hovered_control != new_hover;
            st.hovered_control = new_hover;
            if redraw_all {
                st.redraw_all();
            } else if hover_changed || st.mode == SessionMode::ColorPicker || st.tool == Tool::Selection {
                // Only the loupe on the monitor under the pointer changes.
                // Redrawing every fullscreen surface here makes pointer motion
                // visibly lag on multi-monitor setups.
                if let Some(area) = area.upgrade() {
                    area.queue_draw();
                }
            }
        });
    }
    {
        let state = state.clone();
        motion.connect_enter(move |controller, x, y| {
            let mut st = state.borrow_mut();
            let point = to_global(&st, mon_idx, x, y);
            st.last_global_pos = point;
            st.window_snap_modifier = controller.current_event_state()
                .contains(gdk::ModifierType::SHIFT_MASK);
            // A grabbed pointer may have crossed the display boundary before
            // an enter notification is delivered; use global coordinates.
            st.track_pointer_monitor(point);
            st.redraw_all();
        });
    }
    area.add_controller(motion);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    {
        let state = state.clone();
        let area = area.downgrade();
        scroll.connect_scroll(move |_controller, _dx, dy| {
            let mut st = state.borrow_mut();
            if st.mode != SessionMode::ColorPicker && st.tool != Tool::Selection {
                return glib::Propagation::Proceed;
            }
            if st.adjust_selection_zoom(dy) {
                if let Some(area) = area.upgrade() {
                    area.queue_draw();
                }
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
        let area = area.downgrade();
        click.connect_pressed(move |gesture, n_press, x, y| {
            let mut st = state.borrow_mut();
            let g = to_global(&st, mon_idx, x, y);
            st.last_global_pos = g;
            st.track_pointer_monitor(g);
            st.window_snap_modifier = gesture.current_event_state()
                .contains(gdk::ModifierType::SHIFT_MASK);

            if st.mode == SessionMode::ColorPicker {
                let anchor = st.color_format_anchor();
                let buttons = toolbar::resolve_palette(&st.color_format_buttons, anchor);
                if let Some(id) = toolbar::hit_test(&buttons, g.0, g.1) {
                    st.set_color_format(id);
                    st.redraw_all();
                    return;
                }
                if toolbar::hit_test_chrome(&buttons, g.0, g.1) {
                    return;
                }
                drop(st);
                export::finalize_color_pick(&state, g);
                return;
            }

            let anchor = st.palette_anchor();
            let palette = toolbar::resolve_palette(st.current_palette(), anchor);
            if let Some(id) = toolbar::hit_test(&palette, g.0, g.1) {
                if id == toolbar::PALETTE_HANDLE_ID {
                    st.dragging_palette = true;
                    st.palette_drag_anchor = Some(g);
                    st.palette_offset_at_drag_start = st.palette_offset;
                } else {
                    st.pending_text_pos = None;
                    st.pending_text_edit = None;
                    st.pending_text_buffer.clear();
                    drop(st);
                    handle_toolbar_action(id, &state);
                    // Tools that used to live in submenus change shared
                    // state, so repaint every monitor's copy of the bar.
                    if let Ok(st) = state.try_borrow() {
                        st.redraw_all();
                    }
                }
                if let Some(area) = area.upgrade() {
                    area.queue_draw();
                }
                return;
            }
            // The color picker panel floats over the canvas; its clicks never
            // draw. A click anywhere else on the canvas only closes it.
            if let Some(origin) = st.color_picker_origin() {
                if let Some(part) = crate::picker::Picker::part_at(origin, g) {
                    let color = st.color_picker.as_mut().map(|picker| {
                        picker.dragging = Some(part);
                        picker.drag_to(part, origin, g);
                        picker.rgb()
                    });
                    if let Some(color) = color { st.current_color = color; }
                    st.redraw_all();
                    return;
                }
                if crate::picker::contains(origin, g) {
                    return;
                }
                if !toolbar::hit_test_chrome(&palette, g.0, g.1) {
                    st.color_picker = None;
                    st.redraw_all();
                    return;
                }
            }
            // Padding and separators belong to the toolbar, not the canvas.
            if toolbar::hit_test_chrome(&palette, g.0, g.1) {
                return;
            }
            if st.tool == Tool::Selection && st.begin_selection_drag(g) {
                st.redraw_all();
                return;
            }

            if st.mode != SessionMode::Recording {
                if n_press >= 2 && matches!(st.tool, Tool::Edit | Tool::Text)
                    && st.begin_text_edit_at(g) {
                    st.redraw_all();
                    return;
                }
                if st.begin_annotation_drag(g) {
                    st.redraw_all();
                    return;
                }
                if st.tool == Tool::Edit {
                    st.redraw_all();
                    return;
                }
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
                st.freehand_points = if st.tool == Tool::Freehand { vec![g] } else { Vec::new() };
            }
            if let Some(area) = area.upgrade() {
                area.queue_draw();
            }
        });
    }
    {
        let state = state.clone();
        // The position is not needed: last_global_pos is authoritative, see above.
        let released = move |modifiers: gdk::ModifierType| {
            let mut st = state.borrow_mut();
            st.window_snap_modifier = modifiers.contains(gdk::ModifierType::SHIFT_MASK);

            let picked = st.color_picker.as_mut().filter(|p| p.dragging.is_some()).map(|picker| {
                picker.dragging = None;
                picker.rgb()
            });
            if let Some(color) = picked {
                // One undoable recolor of the selected shape per pick.
                st.set_annotation_color(color);
                st.redraw_all();
                return;
            }
            if st.annotation_drag.is_some() {
                st.finish_annotation_drag();
                st.redraw_all();
                return;
            }
            if st.selection_drag.take().is_some() {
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
                        if let Some(window) = st.hovered_window() {
                            window.rect
                        } else {
                        let click_mon = st.active_monitor.unwrap_or(mon_idx);
                        let mon = st.monitors[click_mon].clone();
                        (
                            mon.x as f64,
                            mon.y as f64,
                            mon.logical_width(),
                            mon.logical_height(),
                        )
                        }
                    } else {
                        AppState::normalize(start, end)
                    };
                    st.selection = Some(rect);
                    st.implicit_selection = false;
                    // Refinement deliberately keeps the crop editable. Video
                    // selection also stays visible until Record is pressed.
                    if st.mode == SessionMode::Ocr && !st.refine_selection {
                        drop(st);
                        crate::ocr::recognize_selection(&state);
                        return;
                    }
                    if st.mode == SessionMode::Scrolling && !st.refine_selection {
                        drop(st);
                        crate::scroll_capture::begin(&state);
                        return;
                    }
                    if st.mode != SessionMode::Recording && !st.refine_selection {
                        let pin = st.pin_on_capture;
                        drop(st);
                        if pin { crate::pin_selection(&state); }
                        else { export::finalize(&state, export::Action::Default); }
                        return;
                    }
                }
                Tool::Rectangle => {
                    if distance >= CLICK_THRESHOLD {
                        let rect = AppState::normalize(start, end);
                        let color = st.current_color;
                        st.add_annotation(Annotation::Rectangle { rect, color });
                    }
                }
                Tool::Arrow => {
                    if distance >= CLICK_THRESHOLD {
                        let color = st.current_color;
                        st.add_annotation(Annotation::Arrow { from: start, to: end, color });
                    }
                }
                Tool::Blur | Tool::Gaussian | Tool::Redact => {
                    if distance >= CLICK_THRESHOLD {
                        let rect = AppState::normalize(start, end);
                        if st.tool == Tool::Gaussian {st.add_annotation(Annotation::Gaussian {rect});}
                        else if st.tool == Tool::Redact {st.add_annotation(Annotation::Redact {rect});}
                        else {st.add_annotation(Annotation::Blur {rect});}
                    }
                }
                Tool::Freehand => {
                    let mut points = std::mem::take(&mut st.freehand_points);
                    if points.last() != Some(&end) { points.push(end); }
                    let color = st.current_color;
                    st.add_annotation(Annotation::Freehand { points, color });
                }
                Tool::ScreenCopy => {
                    if distance >= CLICK_THRESHOLD {
                        let source = AppState::normalize(start, end);
                        st.add_screen_copy(source);
                    }
                }
                Tool::Edit | Tool::Text => {}
                Tool::Stepper => st.add_step(end),
            }
            st.redraw_all();
        };
        #[cfg(not(target_os = "macos"))]
        click.connect_released(move |gesture, _n, _x, _y| released(gesture.current_event_state()));
        // GDK on macOS tags motion with the buttons held right now, not when
        // the pointer moved. A quick release is then already visible in the
        // last motion event, which makes GTK cancel the click gesture without
        // "released". The release itself still arrives.
        #[cfg(target_os = "macos")]
        {
            let raw = gtk::EventControllerLegacy::new();
            raw.connect_event(move |_, event| {
                let button = event.downcast_ref::<gdk::ButtonEvent>().map(|event| event.button());
                if event.event_type() == gdk::EventType::ButtonRelease && button == Some(1) {
                    released(event.modifier_state());
                }
                glib::Propagation::Proceed
            });
            area.add_controller(raw);
        }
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

/// Dismiss first, then ask the resident process for a *fresh* capture.
/// This avoids capturing our own dark overlay and any currently highlighted crop.
fn delayed_capture(state: &Rc<RefCell<AppState>>, seconds: u64) {
    let (mode, output_mode) = {
        let st = state.borrow();
        (st.mode, st.output_mode)
    };
    crate::finish_session(state);
    let app = crate::platform::instance::current();
    glib::timeout_add_local_once(std::time::Duration::from_secs(seconds), move || {
        if mode == SessionMode::Ocr {
            app.activate_action("ocr", None);
        } else {
            use gtk::glib::prelude::ToVariant;
            app.activate_action("screenshot-output", Some(&output_mode.as_arg().to_variant()));
        }
    });
}

fn handle_toolbar_action(id: &str, state: &Rc<RefCell<AppState>>) {
    if id == "color-custom" {
        let mut st = state.borrow_mut();
        st.toggle_color_picker();
        st.redraw_all();
        return;
    }
    if !matches!(id, "rec-fps" | "rec-codec" | "rec-encoder" | "rec-delay" | "rec-indicator") {
        state.borrow_mut().hovered_control = None;
    }
    match id {
        "copy" => {
            state.borrow_mut().ensure_monitor_selection();
            export::finalize(state, export::Action::Copy);
        }
        "save" => {
            state.borrow_mut().ensure_monitor_selection();
            export::finalize(state, export::Action::Save);
        }
        "cancel" => export::finalize(state, export::Action::Cancel),
        "pin" => crate::request_pin(state),
        "photo" => {
            let mut st = state.borrow_mut();
            st.mode = SessionMode::Screenshot;
            st.tool = Tool::Selection;
            st.selection = None;
            st.hovered_control = None;
            st.redraw_all();
        }
        "video" => {
            let mut st = state.borrow_mut();
            st.mode = SessionMode::Recording;
            st.tool = Tool::Selection;
            st.clear_annotations();
            st.hovered_control = None;
            st.redraw_all();
        }
        "audio" | "rec-fps" | "rec-encoder" | "rec-codec" | "rec-delay" | "rec-indicator" => {
            let mut st = state.borrow_mut();
            let cfg = &mut st.recording_settings;
            match id {
                "audio" => cfg.audio = cfg.audio.next(),
                "rec-fps" => cfg.cycle_fps(),
                "rec-encoder" => cfg.encoder = cfg.encoder.next(),
                "rec-codec" => cfg.codec = cfg.codec.next(),
                "rec-delay" => cfg.cycle_countdown(),
                "rec-indicator" => cfg.show_indicator = !cfg.show_indicator,
                _ => unreachable!(),
            }
            cfg.save();
            st.redraw_all();
        }
        "rec-start" => crate::recording::start_from_selection(state),
        "edit" => state.borrow_mut().set_tool(Tool::Edit),
        "rect" => state.borrow_mut().set_tool(Tool::Rectangle),
        "arrow" => state.borrow_mut().set_tool(Tool::Arrow),
        "pen" => state.borrow_mut().set_tool(Tool::Freehand),
        "clone" => state.borrow_mut().set_tool(Tool::ScreenCopy),
        "blur" => state.borrow_mut().set_tool(Tool::Blur),
        "gaussian" => state.borrow_mut().set_tool(Tool::Gaussian),
        "redact" => {
            let mut st = state.borrow_mut();
            st.mode = SessionMode::Screenshot;
            st.set_tool(Tool::Redact);
        },
        "ocr" => {
            if state.borrow().selection.is_some() {
                crate::ocr::recognize_selection(state);
            } else {
                let mut st = state.borrow_mut();
                st.mode = SessionMode::Ocr;
                st.set_tool(Tool::Selection);
                st.refine_selection = false;
            }
        },
        "refine" => state.borrow_mut().toggle_refinement(),
        "text" => state.borrow_mut().set_tool(Tool::Text),
        "step" => state.borrow_mut().set_tool(Tool::Stepper),
        "sel" => { let mut st = state.borrow_mut(); st.mode = SessionMode::Screenshot; st.set_tool(Tool::Selection); st.refine_selection = false; },
        _ => {}
    }
}

fn setup_keys(window: &ApplicationWindow, state: Rc<RefCell<AppState>>) -> gtk::EventControllerKey {
    let controller = gtk::EventControllerKey::new();
    // Handle global overlay shortcuts before a focused toolbar button or
    // another child widget gets a chance to consume them.
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let release_state = state.clone();
    controller.connect_key_released(move |_, key, _, mods| {
        let mut st = release_state.borrow_mut();
        let shift_held = mods.contains(gdk::ModifierType::SHIFT_MASK)
            && !matches!(key, gdk::Key::Shift_L | gdk::Key::Shift_R);
        if st.window_snap_modifier != shift_held {
            st.window_snap_modifier = shift_held;
            st.redraw_all();
        }
    });
    controller.connect_key_pressed(move |_c, key, _code, mods| {
        let mut st = state.borrow_mut();
        if matches!(key, gdk::Key::Shift_L | gdk::Key::Shift_R) {
            if !st.window_snap_modifier {
                st.window_snap_modifier = true;
                st.redraw_all();
            }
            return glib::Propagation::Proceed;
        }
        // Ctrl+S saves a flattened PNG.
        if mods.contains(gdk::ModifierType::CONTROL_MASK) &&
            (key == gdk::Key::s || key == gdk::Key::S) {
            if st.pending_text_pos.is_some() { st.finish_text_entry(); }
            drop(st);
            state.borrow_mut().ensure_monitor_selection();
            export::finalize(&state, export::Action::Save);
            return glib::Propagation::Stop;
        }

        // Text editing has its own input buffer. Committing an edit is one
        // undoable action; Escape discards the draft without changing history.
        if st.pending_text_pos.is_some() {
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter => st.finish_text_entry(),
                gdk::Key::Escape => {
                    st.pending_text_pos = None;
                    st.pending_text_buffer.clear();
                    st.pending_text_edit = None;
                }
                gdk::Key::BackSpace => { st.pending_text_buffer.pop(); }
                _ => {
                    if let Some(c) = key.to_unicode() {
                        if !c.is_control() { st.pending_text_buffer.push(c); }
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

        if st.mode == SessionMode::Recording {
            match key {
                gdk::Key::Escape => {
                    drop(st);
                    export::finalize(&state, export::Action::Cancel);
                }
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    drop(st);
                    crate::recording::start_from_selection(&state);
                }
                gdk::Key::a => { st.recording_settings.audio = st.recording_settings.audio.next(); st.recording_settings.save(); st.redraw_all(); }
                gdk::Key::f => { st.recording_settings.cycle_fps(); st.recording_settings.save(); st.redraw_all(); }
                gdk::Key::g => { st.recording_settings.encoder = st.recording_settings.encoder.next(); st.recording_settings.save(); st.redraw_all(); }
                gdk::Key::c => { st.recording_settings.codec = st.recording_settings.codec.next(); st.recording_settings.save(); st.redraw_all(); }
                gdk::Key::d => { st.recording_settings.cycle_countdown(); st.recording_settings.save(); st.redraw_all(); }
                gdk::Key::i => { st.recording_settings.show_indicator = !st.recording_settings.show_indicator; st.recording_settings.save(); st.redraw_all(); }
                _ => {}
            }
            return glib::Propagation::Stop;
        }

        if st.mode == SessionMode::Scrolling {
            match key {
                gdk::Key::Escape => {drop(st);export::finalize(&state,export::Action::Cancel);},
                gdk::Key::Return | gdk::Key::KP_Enter => {drop(st);crate::scroll_capture::begin(&state);},
                gdk::Key::x => {st.toggle_refinement();st.redraw_all();},
                _ => {},
            }
            return glib::Propagation::Stop;
        }

        // Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y must take precedence over the
        // unmodified Z key, which is the arrow drawing tool shortcut.
        if mods.contains(gdk::ModifierType::CONTROL_MASK) {
            if key == gdk::Key::p || key == gdk::Key::P {
                drop(st);
                crate::request_pin(&state);
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::h || key == gdk::Key::H {
                drop(st);
                crate::finish_session(&state);
                crate::history::show(&crate::platform::instance::current());
                return glib::Propagation::Stop;
            }
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
            let changed = match key {
                gdk::Key::z | gdk::Key::Z if shift => st.redo(),
                gdk::Key::z | gdk::Key::Z => st.undo(),
                gdk::Key::y | gdk::Key::Y => st.redo(),
                _ => return glib::Propagation::Proceed,
            };
            if changed { st.redraw_all(); }
            return glib::Propagation::Stop;
        }

        match key {
            gdk::Key::Escape => {
                if st.color_picker.take().is_some() {
                    st.redraw_all();
                    return glib::Propagation::Stop;
                }
                drop(st);
                export::finalize(&state, export::Action::Cancel);
                return glib::Propagation::Stop;
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                let is_ocr = st.mode == SessionMode::Ocr;
                drop(st);
                if is_ocr {
                    crate::ocr::recognize_selection(&state);
                } else {
                    state.borrow_mut().ensure_monitor_selection();
                    export::finalize(&state, export::Action::Default);
                }
                return glib::Propagation::Stop;
            }
            gdk::Key::Delete => {
                if st.delete_selected_annotation() {
                    st.redraw_all();
                    return glib::Propagation::Stop;
                }
            }
            gdk::Key::p | gdk::Key::c => { st.mode = SessionMode::Screenshot; st.set_tool(Tool::Selection); st.refine_selection = false; },
            gdk::Key::d => {
                drop(st);
                delayed_capture(&state, 3);
                return glib::Propagation::Stop;
            }
            gdk::Key::x => st.toggle_refinement(),
            gdk::Key::e => st.set_tool(Tool::Edit),
            gdk::Key::r => st.set_tool(Tool::Rectangle),
            gdk::Key::z => st.set_tool(Tool::Arrow),
            gdk::Key::f => st.set_tool(Tool::Freehand),
            gdk::Key::i => st.set_tool(Tool::ScreenCopy),
            gdk::Key::u => st.set_tool(Tool::Blur),
            gdk::Key::b => st.set_tool(Tool::Gaussian),
            gdk::Key::g => { st.mode = SessionMode::Screenshot; st.set_tool(Tool::Redact); },
            gdk::Key::o => {
                if st.selection.is_some() {
                    drop(st);
                    crate::ocr::recognize_selection(&state);
                    return glib::Propagation::Stop;
                }
                st.mode = SessionMode::Ocr;
                st.set_tool(Tool::Selection);
                st.refine_selection = false;
            },
            gdk::Key::t => st.set_tool(Tool::Text),
            gdk::Key::s => st.set_tool(Tool::Stepper),
            gdk::Key::v => {
                st.mode = SessionMode::Recording;
                st.tool = Tool::Selection;
                st.annotations.clear();
                st.selected_annotation = None;
                st.hovered_control = None;
            },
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
    // Everything below is drawn in global units.
    let (sx, sy) = widget_scale(&st, mon_idx);
    cr.scale(sx, sy);
    let (w, h) = (w / sx, h / sy);
    let to_local = |gx: f64, gy: f64| (gx - mon.x as f64, gy - mon.y as f64);

    let live_selection = if st.tool == Tool::Selection {
        st.drag_start
            .zip(st.drag_current)
            .map(|(a, b)| AppState::normalize(a, b))
    } else {
        None
    };
    let hovered_window = if st.mode != SessionMode::ColorPicker && st.hovered_control.is_none() {
        st.hovered_window()
    } else { None };
    let sel = live_selection.or(st.selection).or_else(|| hovered_window.map(|w|w.rect));
    let visible_crop = if st.implicit_selection && live_selection.is_none() {
        None
    } else { sel };

    if st.mode == SessionMode::ColorPicker {
        // The picker must show the captured colors without a dark overlay.
    } else if st.implicit_selection && live_selection.is_none() {
        // Annotation tools work on one monitor by default, but that implicit
        // export bound is not an explicit crop and must not dim other screens.
    } else if let Some(rect) = visible_crop {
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

    draw_effects(cr, &st, mon, sel);

    if st.active_monitor == Some(mon_idx) {
        if let Some(window) = hovered_window {
            let (lx,ly)=to_local(window.rect.0,window.rect.1);
            let label: String = window.title.chars().take(48).collect();
            let _=cr.save();
            cr.select_font_face(FONT_FAMILY,gtk::cairo::FontSlant::Normal,gtk::cairo::FontWeight::Normal);
            cr.set_font_size(12.0);
            let width = cr.text_extents(&label).map(|e|e.width()+20.0).unwrap_or(100.0).max(40.0);
            rounded_rect_path(cr,lx+8.0,ly+8.0,width,26.0,6.0);
            cr.set_source_rgba(0.08,0.10,0.14,0.88);
            let _=cr.fill();
            cr.set_source_rgb(0.94,0.96,0.97);
            cr.move_to(lx+18.0,ly+26.0);
            let _=cr.show_text(&label);
            let _=cr.restore();
        }
    }

    draw_screen_copies(cr, &st, mon);
    for (index, ann) in st.annotations.iter().enumerate() {
        if st.pending_text_edit != Some(index) {
            draw_annotation(cr, ann, &to_local);
        }
    }
    // Opaque redaction stays visually on top of vector annotations,
    // consistent with the security-critical export order.
    if let Some((sx,sy,sw,sh)) = sel {
        let _ = cr.save();
        cr.rectangle(sx - mon.x as f64, sy - mon.y as f64, sw, sh);
        cr.clip();
        cr.set_source_rgb(0.0, 0.0, 0.0);
        for ann in &st.annotations {
            if let Annotation::Redact { rect: (x,y,w,h) } = ann {
                cr.rectangle(x - mon.x as f64, y - mon.y as f64, *w, *h);
                let _ = cr.fill();
            }
        }
        let _ = cr.restore();
    }

    if let Some(annotation) = st
        .selected_annotation
        .and_then(|index| st.annotations.get(index))
        .filter(|annotation| st.pending_text_pos.is_none()
            && (st.tool == Tool::Edit || annotation.tool() == st.tool))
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
                Tool::Gaussian => Some(Annotation::Gaussian {
                    rect: AppState::normalize(start, cur),
                }),
                Tool::Redact => Some(Annotation::Redact {
                    rect: AppState::normalize(start, cur),
                }),
                Tool::Freehand => Some(Annotation::Freehand {
                    points: st.freehand_points.clone(),
                    color: st.current_color,
                }),
                Tool::ScreenCopy => {
                    // The area being copied: a dashed outline, not a shape.
                    let (x, y, w, h) = AppState::normalize(start, cur);
                    let (lx, ly) = to_local(x, y);
                    let _ = cr.save();
                    cr.set_dash(&[5.0, 4.0], 0.0);
                    cr.set_line_width(1.5);
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
                    cr.rectangle(lx, ly, w, h);
                    let _ = cr.stroke();
                    let _ = cr.restore();
                    None
                }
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
                if let Some(tile) = make_effect_tile(&st,&a) {
                    let _ = cr.save();
                    cr.translate(tile.x - mon.x as f64,tile.y - mon.y as f64);
                    cr.scale(1.0/st.pixel_scale,1.0/st.pixel_scale);
                    if cr.set_source_surface(&tile.image,0.0,0.0).is_ok() {let _ = cr.paint();}
                    let _ = cr.restore();
                } else { draw_annotation(cr, &a, &to_local); }
            }
        }
    }

    // Refinement mode displays four precise corner handles and dimensions.
    if st.tool == Tool::Selection && st.refine_selection {
        if let Some((x,y,w,h)) = st.selection {
            let _ = cr.save();
            for (gx,gy) in [(x,y),(x+w,y),(x,y+h),(x+w,y+h)] {
                let (lx,ly) = to_local(gx,gy);
                cr.set_source_rgb(0.08,0.12,0.16);
                cr.rectangle(lx-6.0,ly-6.0,12.0,12.0);
                let _ = cr.fill();
                cr.set_source_rgb(0.86,0.96,0.96);
                cr.rectangle(lx-4.0,ly-4.0,8.0,8.0);
                let _ = cr.fill();
            }
            let (lx,ly)=to_local(x,y);
            cr.set_source_rgba(0.08,0.11,0.14,0.92);
            rounded_rect_path(cr,lx,ly+h+8.0,115.0,24.0,6.0);
            let _=cr.fill();
            cr.select_font_face(FONT_FAMILY,gtk::cairo::FontSlant::Normal,gtk::cairo::FontWeight::Normal);
            cr.set_font_size(11.0);
            cr.set_source_rgb(0.89,0.94,0.96);
            cr.move_to(lx+9.0,ly+h+24.0);
            let _=cr.show_text(&format!("{} × {} px",(w*st.pixel_scale).round() as i32,(h*st.pixel_scale).round() as i32));
            let _=cr.restore();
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
            FONT_FAMILY,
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

    // Keep multi-monitor focus identifiable without drawing a saturated,
    // four-pixel blue frame around the entire screenshot.
    if st.active_monitor == Some(mon_idx) {
        cr.set_source_rgba(0.87, 0.91, 0.94, 0.28);
        cr.set_line_width(1.0);
        cr.rectangle(0.5, 0.5, w - 1.0, h - 1.0);
        let _ = cr.stroke();
    }

    // The palette always renders on whichever monitor it's currently
    // anchored to (the active one, or the first monitor as a default).
    let anchor_mon = st.active_monitor.unwrap_or(0);
    if anchor_mon == mon_idx {
        if st.mode == SessionMode::ColorPicker {
            let anchor = st.color_format_anchor();
            let formats = toolbar::resolve_palette(&st.color_format_buttons, anchor);
            toolbar::draw_toolbar(
                cr, &formats, Some(st.color_format.id()), st.hovered_control, None,
                false, to_local, None,
            );
        } else if st.mode == SessionMode::Scrolling {
            let note = "DRAG A REGION  ·  ENTER TO START  ·  X TO ADJUST";
            let x=(w*0.5-192.0).max(8.0);
            cr.set_source_rgba(0.085,0.095,0.11,0.95);
            cr.rectangle(x,14.0,384.0,36.0);
            let _=cr.fill();
            cr.set_source_rgba(0.91,0.92,0.94,1.0);
            cr.select_font_face("DejaVu Sans",gtk::cairo::FontSlant::Normal,gtk::cairo::FontWeight::Normal);
            cr.set_font_size(12.0);
            cr.move_to(x+15.0,37.0);
            let _=cr.show_text(note);
        } else {
            let anchor = st.palette_anchor();
            let palette = toolbar::resolve_palette(st.current_palette(), anchor);
            let active_tool = match st.tool {
                Tool::Selection => "sel",
                Tool::Edit => "edit",
                Tool::Rectangle => "rect",
                Tool::Arrow => "arrow",
                Tool::Blur => "blur",
                Tool::Gaussian => "gaussian",
                Tool::Redact => "redact",
                Tool::Text => "text",
                Tool::Stepper => "step",
                Tool::Freehand => "pen",
                Tool::ScreenCopy => "clone",
            };
            let active_id = if st.mode == SessionMode::Recording { None } else if st.mode == SessionMode::Ocr { Some("ocr") } else if st.refine_selection && st.tool == Tool::Selection {Some("refine")} else { Some(active_tool) };
            toolbar::draw_toolbar(
                cr, &palette, active_id, st.hovered_control,
                (st.mode != SessionMode::Recording).then_some(st.current_color),
                st.color_picker.is_some(),
                to_local,
                (st.mode == SessionMode::Recording).then_some(&st.recording_settings),
            );
            if let (Some(picker), Some(origin)) = (st.color_picker, st.color_picker_origin()) {
                crate::picker::draw(cr, &picker, to_local(origin.0, origin.1));
            }
            // An armed Pin operation must look different from an inert button.
            // This is drawn only on the overlay and never enters the screenshot.
            let instruction = if st.pin_on_capture && st.selection.is_none() {
                Some("PIN: DRAG AREA  /  SHIFT+CLICK WINDOW")
            } else if st.window_snap_modifier && st.tool == Tool::Selection {
                Some("SHIFT+CLICK TO CAPTURE WINDOW")
            } else {
                None
            };
            if let Some(instruction) = instruction {
                let _ = cr.save();
                cr.select_font_face(FONT_FAMILY, gtk::cairo::FontSlant::Normal,
                                    gtk::cairo::FontWeight::Normal);
                cr.set_font_size(11.0);
                let width = cr.text_extents(instruction).map(|e| e.width() + 24.0).unwrap_or(245.0);
                let x = (anchor.0 + toolbar::buttons_width(st.current_palette()) * 0.5
                    - mon.x as f64 - width * 0.5).max(6.0);
                let y = anchor.1 - mon.y as f64 + 56.0;
                rounded_rect_path(cr, x, y, width, 26.0, 7.0);
                cr.set_source_rgba(0.085, 0.095, 0.11, 0.93);
                let _ = cr.fill();
                cr.set_source_rgb(0.91, 0.93, 0.95);
                cr.move_to(x + 12.0, y + 18.0);
                let _ = cr.show_text(instruction);
                let _ = cr.restore();
            }
        }
    }
}

fn draw_selection_loupe(cr: &Context, w: f64, h: f64, st: &AppState, mon: &crate::state::Monitor) {
    const RADIUS: f64 = 76.0;
    const CURSOR_GAP: f64 = 22.0;
    const EDGE_MARGIN: f64 = 10.0;

    let cursor_x = st.last_global_pos.0 - mon.x as f64;
    let cursor_y = st.last_global_pos.1 - mon.y as f64;
    if cursor_x < 0.0 || cursor_y < 0.0 || cursor_x >= w || cursor_y >= h {
        return;
    }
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
    cr.set_line_width(3.0);
    cr.arc(center_x, center_y, RADIUS, 0.0, std::f64::consts::TAU);
    let _ = cr.stroke();
    cr.set_source_rgba(0.74, 0.89, 0.87, 0.95);
    cr.set_line_width(1.5);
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
        FONT_FAMILY,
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
    cr.set_source_rgba(0.74, 0.89, 0.87, 0.95);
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
    cr.set_source_rgba(0.74, 0.89, 0.87, 0.95);
    cr.set_line_width(1.8);
    cr.rectangle(lx, ly, width, height);
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
    // Solid draggable handles. Keep them fixed-size regardless of the shape.
    for (_, pos) in annotation.handles() {
        let (x, y) = to_local(pos.0, pos.1);
        cr.set_source_rgba(0.07, 0.11, 0.14, 0.95);
        cr.rectangle(x - 5.5, y - 5.5, 11.0, 11.0);
        let _ = cr.fill();
        cr.set_source_rgb(0.76, 0.96, 0.93);
        cr.rectangle(x - 4.0, y - 4.0, 8.0, 8.0);
        let _ = cr.fill();
    }
    let _ = cr.restore();
}

/// White and pastel step markers use dark digits; every other color uses
/// white. Pastels are recognisable by having no dark channel at all.
fn step_text_color(fill: (f64, f64, f64)) -> (f64, f64, f64) {
    let light = fill.0.min(fill.1).min(fill.2) >= 0.69;
    if light { (0.06, 0.07, 0.09) } else { (1.0, 1.0, 1.0) }
}

pub(crate) fn draw_annotation(
    cr: &Context,
    ann: &Annotation,
    to_local: &impl Fn(f64, f64) -> (f64, f64),
) {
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
        // Raster effects are drawn by draw_effects using screenshot pixels.
        Annotation::Blur { .. } | Annotation::Gaussian { .. } | Annotation::Redact { .. } => {}
        // Pixels are drawn by draw_screen_copies / the export's paste step.
        Annotation::ScreenCopy { .. } => {}
        Annotation::Freehand { points, color } => {
            let Some(first) = points.first() else { return };
            let _ = cr.save();
            cr.set_source_rgba(color.0, color.1, color.2, 1.0);
            cr.set_line_width(3.0);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.set_line_join(gtk::cairo::LineJoin::Round);
            let (x, y) = to_local(first.0, first.1);
            cr.move_to(x, y);
            if points.len() == 1 {
                cr.line_to(x, y);
            }
            for point in &points[1..] {
                let (x, y) = to_local(point.0, point.1);
                cr.line_to(x, y);
            }
            let _ = cr.stroke();
            let _ = cr.restore();
        }
        Annotation::Text { pos, text, color } => {
            let (lx, ly) = to_local(pos.0, pos.1);
            cr.set_source_rgba(color.0, color.1, color.2, 1.0);
            cr.select_font_face(
                FONT_FAMILY,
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
                FONT_FAMILY,
                gtk::cairo::FontSlant::Normal,
                gtk::cairo::FontWeight::Bold,
            );
            cr.set_font_size(20.0);
            if let Ok(extents) = cr.text_extents(&label) {
                let (r, g, b) = step_text_color(*color);
                cr.set_source_rgb(r, g, b);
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
    fn white_step_markers_render_with_dark_numbers() {
        let white = super::step_text_color((1.0, 1.0, 1.0));
        assert!(white.0 < 0.2 && white.1 < 0.2 && white.2 < 0.2);
        assert_eq!(super::step_text_color((0.0, 0.0, 0.0)), (1.0, 1.0, 1.0));
        assert_eq!(super::step_text_color((1.0, 0.75, 0.35)), (1.0, 1.0, 1.0));
        assert_eq!(super::step_text_color((0.31, 0.80, 0.59)), (1.0, 1.0, 1.0));
        for pastel in [(0.98, 0.72, 0.78), (0.99, 0.95, 0.70), (0.72, 0.92, 0.80), (0.82, 0.76, 0.98)] {
            let digits = super::step_text_color(pastel);
            assert!(digits.0 < 0.2, "pastel {pastel:?} needs dark digits");
        }
    }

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
