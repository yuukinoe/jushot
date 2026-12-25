//! The part of layer-shell that Jushot uses, built from ordinary GTK windows
//! that are placed and kept on top with native calls. It has the same names
//! as `gtk4_layer_shell`, so the windows themselves are written only once.
use super::geometry::Anchors;
use super::{capture, native};
use gtk::prelude::*;
use gtk::{glib, ApplicationWindow};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge { Left, Right, Top, Bottom }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardMode { None, OnDemand, Exclusive }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer { Top, Overlay }

#[derive(Clone)]
struct State {
    anchors: Anchors,
    keyboard: KeyboardMode,
    monitor: Option<String>,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<usize, State>> = RefCell::new(HashMap::new());
}

fn key(window: &ApplicationWindow) -> usize { window.as_ptr() as usize }

fn state(window: &ApplicationWindow) -> Option<State> {
    WINDOWS.with(|windows| windows.borrow().get(&key(window)).cloned())
}

fn update(window: &ApplicationWindow, change: impl FnOnce(&mut State)) {
    WINDOWS.with(|windows| {
        if let Some(state) = windows.borrow_mut().get_mut(&key(window)) { change(state); }
    });
    if window.is_mapped() { place(window); }
}

pub trait LayerShell {
    fn init_layer_shell(&self);
    fn set_namespace(&self, _namespace: &str) {}
    /// Every Jushot surface stays above ordinary windows.
    fn set_layer(&self, _layer: Layer) {}
    /// Native windows never reserve screen space.
    fn set_exclusive_zone(&self, _zone: i32) {}
    fn set_keyboard_mode(&self, mode: KeyboardMode);
    fn set_anchor(&self, edge: Edge, anchored: bool);
    fn set_margin(&self, edge: Edge, margin: i32);
    fn margin(&self, edge: Edge) -> i32;
    fn set_monitor_name(&self, name: &str);
}

impl LayerShell for ApplicationWindow {
    fn init_layer_shell(&self) {
        WINDOWS.with(|windows| windows.borrow_mut().insert(key(self), State {
            anchors: Anchors::default(), keyboard: KeyboardMode::None, monitor: None,
        }));
        self.set_decorated(false);
        self.connect_destroy(|window| {
            WINDOWS.with(|windows| windows.borrow_mut().remove(&key(window)));
        });
        self.connect_realize(|window| {
            let Some(state) = state(window) else { return; };
            let Some(surface) = window.surface() else { return; };
            if state.anchors.fills_monitor() {
                if let Some((bounds, _)) = capture::display_bounds(state.monitor.as_deref()) {
                    native::prepare_fullscreen(window, bounds);
                }
            }
            // Labels change width while recording; keep the window's anchored
            // edge in place when GTK resizes it.
            let window = window.downgrade();
            surface.connect_layout(move |_, _, _| {
                let window = window.clone();
                before_drawing(move || {
                    if let Some(window) = window.upgrade().filter(|window| window.is_mapped()) { place(&window); }
                });
            });
        });
        self.connect_map(|window| {
            place(window);
            // GTK finishes its own placement after this signal.
            let window = window.downgrade();
            before_drawing(move || {
                let Some(window) = window.upgrade().filter(|window| window.is_mapped()) else { return; };
                place(&window);
                if let (Some(state), Some(surface)) = (state(&window), window.surface()) {
                    if state.keyboard == KeyboardMode::Exclusive { native::take_focus(&surface); }
                }
            });
        });
    }

    fn set_keyboard_mode(&self, mode: KeyboardMode) { update(self, |state| state.keyboard = mode); }
    fn set_anchor(&self, edge: Edge, anchored: bool) {
        update(self, |state| state.anchors.edges[edge as usize] = anchored);
    }
    fn set_margin(&self, edge: Edge, margin: i32) {
        update(self, |state| state.anchors.margins[edge as usize] = margin);
    }
    fn margin(&self, edge: Edge) -> i32 {
        state(self).map_or(0, |state| state.anchors.margins[edge as usize])
    }
    fn set_monitor_name(&self, name: &str) {
        update(self, |state| state.monitor = Some(name.to_owned()));
    }
}

/// Run on the next turn of the main loop, before windows are drawn. An
/// ordinary idle callback would wait until all drawing is done.
fn before_drawing(action: impl FnOnce() + 'static) {
    let mut action = Some(action);
    glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
        if let Some(action) = action.take() { action(); }
        glib::ControlFlow::Break
    });
}

fn place(window: &ApplicationWindow) {
    let (Some(state), Some(surface)) = (state(window), window.surface()) else { return; };
    let Some((monitor, unit)) = capture::display_bounds(state.monitor.as_deref()) else { return; };
    if state.anchors.fills_monitor() {
        native::place(&surface, monitor, true);
    } else if let Some((width, height)) = native::window_size(&surface) {
        let (x, y) = state.anchors.origin(monitor, (width, height), unit);
        native::place(&surface, super::geometry::Rect { x, y, width, height }, false);
    }
}
