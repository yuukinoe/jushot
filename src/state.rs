use gtk::prelude::*;
use image::RgbaImage;

/// A single Wayland output reported by the compositor.
/// x/y/width/height are in Hyprland's "logical" layout space (before
/// dividing by scale for width/height -- see notes in capture.rs).
#[derive(Debug, Clone)]
pub struct Monitor {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub transform: i32,
}

impl Monitor {
    /// Logical (post-scale) width/height -- this is the size the GTK window
    /// will actually occupy, since GTK/Wayland surfaces are sized in logical
    /// units and the compositor applies the scale itself.
    pub fn logical_width(&self) -> f64 {
        self.width as f64 / self.scale
    }
    pub fn logical_height(&self) -> f64 {
        self.height as f64 / self.scale
    }
}

pub type GlobalRect = (f64, f64, f64, f64); // x, y, w, h in global logical coords

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Selection,
    Rectangle,
    Arrow,
    Blur,
    Text,
}

#[derive(Debug, Clone)]
pub enum Annotation {
    Rectangle {
        rect: GlobalRect,
        color: (f64, f64, f64),
    },
    Arrow {
        from: (f64, f64),
        to: (f64, f64),
        color: (f64, f64, f64),
    },
    Blur {
        rect: GlobalRect,
    },
    Text {
        pos: (f64, f64),
        text: String,
        color: (f64, f64, f64),
    },
}

/// Hit-testable button drawn as part of the on-canvas toolbar.
#[derive(Debug, Clone)]
pub struct ToolbarButton {
    pub id: &'static str,
    pub rect: GlobalRect,
    pub label: &'static str,
}

pub struct AppState {
    pub monitors: Vec<Monitor>,
    /// Merged screenshot of the whole layout as produced by libwayshot.
    pub full_image: RgbaImage,
    /// Pixel-space origin of `full_image`, see `capture::canvas_origin`.
    pub pixel_origin: (f64, f64),
    /// Uniform logical-to-pixel scale used by libwayshot's merged canvas.
    pub pixel_scale: f64,
    pub selection: Option<GlobalRect>,
    pub drag_start: Option<(f64, f64)>,
    pub drag_current: Option<(f64, f64)>,
    /// True between button-press and button-release. We don't rely on GTK's
    /// GestureDrag for this because each monitor is a *separate* Wayland
    /// surface -- a drag gesture tied to one surface doesn't reliably
    /// survive the pointer crossing onto a different one. Instead, every
    /// monitor's window updates `last_global_pos` on its own motion events
    /// (motion always goes to whichever of our surfaces the cursor is
    /// physically over), and press/release just flip this flag.
    pub pointer_down: bool,
    pub last_global_pos: (f64, f64),
    /// Which monitor the cursor is currently over. Drives keyboard focus,
    /// the palette's position, and the highlighted-border indicator.
    pub active_monitor: Option<usize>,
    pub tool: Tool,
    pub annotations: Vec<Annotation>,
    pub current_color: (f64, f64, f64),
    pub toolbar_buttons: Vec<ToolbarButton>,
    /// Persistent tool palette -- always visible, unlike `toolbar_buttons`.
    pub palette_buttons: Vec<ToolbarButton>,
    /// Offset of the palette from the active monitor's top-left corner;
    /// draggable via its handle, see toolbar::PALETTE_HANDLE_ID.
    pub palette_offset: (f64, f64),
    pub dragging_palette: bool,
    pub palette_drag_anchor: Option<(f64, f64)>,
    pub palette_offset_at_drag_start: (f64, f64),
    /// Set to true once the user confirms an export action; the main loop
    /// watches this to know when to tear everything down.
    pub done: bool,
    pub pending_text_pos: Option<(f64, f64)>,
    pub pending_text_buffer: String,
    /// Every monitor's drawing area, so an event on one window can force a
    /// repaint of all of them (needed since a selection/annotation drawn
    /// while dragging can span more than one monitor at once).
    pub redraw_areas: Vec<gtk::DrawingArea>,
}

impl AppState {
    pub fn new(monitors: Vec<Monitor>, full_image: RgbaImage) -> Self {
        let pixel_origin = crate::capture::canvas_origin(&monitors);
        let pixel_scale = crate::capture::canvas_scale(&monitors);
        let palette_buttons = crate::toolbar::layout_palette_buttons();
        Self {
            monitors,
            full_image,
            pixel_origin,
            pixel_scale,
            selection: None,
            drag_start: None,
            drag_current: None,
            pointer_down: false,
            last_global_pos: (0.0, 0.0),
            active_monitor: None,
            tool: Tool::Selection,
            annotations: Vec::new(),
            current_color: (1.0, 0.2, 0.2), // default red, like satty
            toolbar_buttons: Vec::new(),
            palette_buttons,
            palette_offset: (24.0, 24.0),
            dragging_palette: false,
            palette_drag_anchor: None,
            palette_offset_at_drag_start: (24.0, 24.0),
            done: false,
            pending_text_pos: None,
            pending_text_buffer: String::new(),
            redraw_areas: Vec::new(),
        }
    }

    /// Normalizes a drag into a rect with non-negative w/h.
    pub fn normalize(a: (f64, f64), b: (f64, f64)) -> GlobalRect {
        let x = a.0.min(b.0);
        let y = a.1.min(b.1);
        let w = (a.0 - b.0).abs();
        let h = (a.1 - b.1).abs();
        (x, y, w, h)
    }

    /// Global-space top-left corner the palette is currently anchored to:
    /// the active monitor (or the first monitor before the cursor has
    /// entered any of them yet), plus the user-draggable offset.
    pub fn palette_anchor(&self) -> (f64, f64) {
        let mon_idx = self.active_monitor.unwrap_or(0);
        let mon = &self.monitors[mon_idx];
        (
            mon.x as f64 + self.palette_offset.0,
            mon.y as f64 + self.palette_offset.1,
        )
    }

    pub fn redraw_all(&self) {
        for area in &self.redraw_areas {
            area.queue_draw();
        }
    }
}
