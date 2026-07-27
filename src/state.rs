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
        let physical_width = if self.is_rotated() {
            self.height
        } else {
            self.width
        };
        physical_width as f64 / self.scale
    }

    pub fn logical_height(&self) -> f64 {
        let physical_height = if self.is_rotated() {
            self.width
        } else {
            self.height
        };
        physical_height as f64 / self.scale
    }

    fn is_rotated(&self) -> bool {
        matches!(self.transform, 1 | 3 | 5 | 7)
    }
}

pub type GlobalRect = (f64, f64, f64, f64); // x, y, w, h in global logical coords
pub const MIN_SELECTION_ZOOM: f64 = 4.0;
pub const MAX_SELECTION_ZOOM: f64 = 24.0;
pub const DEFAULT_SELECTION_ZOOM: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Selection,
    Rectangle,
    Arrow,
    Blur,
    Text,
}

#[derive(Debug, Clone, PartialEq)]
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

impl Annotation {
    pub fn tool(&self) -> Tool {
        match self {
            Self::Rectangle { .. } => Tool::Rectangle,
            Self::Arrow { .. } => Tool::Arrow,
            Self::Blur { .. } => Tool::Blur,
            Self::Text { .. } => Tool::Text,
        }
    }

    pub fn bounds(&self) -> GlobalRect {
        match self {
            Self::Rectangle { rect, .. } | Self::Blur { rect } => *rect,
            Self::Arrow { from, to, .. } => {
                let (x, y, w, h) = AppState::normalize(*from, *to);
                (x - 14.0, y - 14.0, w + 28.0, h + 28.0)
            }
            Self::Text { pos, text, .. } => {
                let width = (text.chars().count() as f64 * 14.0).max(16.0);
                (pos.0, pos.1, width, 28.0)
            }
        }
    }

    pub fn hit_test(&self, point: (f64, f64)) -> bool {
        match self {
            Self::Arrow { from, to, .. } => point_segment_distance(point, *from, *to) <= 10.0,
            _ => {
                let (x, y, w, h) = self.bounds();
                point.0 >= x && point.0 <= x + w && point.1 >= y && point.1 <= y + h
            }
        }
    }

    pub fn translated(&self, dx: f64, dy: f64) -> Self {
        let translate_rect = |rect: GlobalRect| (rect.0 + dx, rect.1 + dy, rect.2, rect.3);
        match self {
            Self::Rectangle { rect, color } => Self::Rectangle {
                rect: translate_rect(*rect),
                color: *color,
            },
            Self::Arrow { from, to, color } => Self::Arrow {
                from: (from.0 + dx, from.1 + dy),
                to: (to.0 + dx, to.1 + dy),
                color: *color,
            },
            Self::Blur { rect } => Self::Blur {
                rect: translate_rect(*rect),
            },
            Self::Text { pos, text, color } => Self::Text {
                pos: (pos.0 + dx, pos.1 + dy),
                text: text.clone(),
                color: *color,
            },
        }
    }
}

fn point_segment_distance(point: (f64, f64), from: (f64, f64), to: (f64, f64)) -> f64 {
    let segment = (to.0 - from.0, to.1 - from.1);
    let length_squared = segment.0 * segment.0 + segment.1 * segment.1;
    if length_squared <= f64::EPSILON {
        return ((point.0 - from.0).powi(2) + (point.1 - from.1).powi(2)).sqrt();
    }
    let projection = (((point.0 - from.0) * segment.0 + (point.1 - from.1) * segment.1)
        / length_squared)
        .clamp(0.0, 1.0);
    let closest = (
        from.0 + projection * segment.0,
        from.1 + projection * segment.1,
    );
    ((point.0 - closest.0).powi(2) + (point.1 - closest.1).powi(2)).sqrt()
}

#[derive(Debug, Clone)]
pub struct AnnotationDrag {
    index: usize,
    pointer_start: (f64, f64),
    original: Annotation,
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
    pub selection_zoom: f64,
    pub annotations: Vec<Annotation>,
    pub selected_annotation: Option<usize>,
    pub annotation_drag: Option<AnnotationDrag>,
    pub current_color: (f64, f64, f64),
    pub toolbar_buttons: Vec<ToolbarButton>,
    /// Persistent tool palette -- always visible, unlike `toolbar_buttons`.
    pub palette_buttons: Vec<ToolbarButton>,
    /// User-controlled offset from the palette's default top-center position;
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
            selection_zoom: DEFAULT_SELECTION_ZOOM,
            annotations: Vec::new(),
            selected_annotation: None,
            annotation_drag: None,
            current_color: (1.0, 0.2, 0.2), // default red, like satty
            toolbar_buttons: Vec::new(),
            palette_buttons,
            palette_offset: (0.0, 16.0),
            dragging_palette: false,
            palette_drag_anchor: None,
            palette_offset_at_drag_start: (0.0, 16.0),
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

    /// Global-space top-left corner of the palette. It starts centered along
    /// the top edge of the active monitor; dragging stores an offset relative
    /// to that centered position.
    pub fn palette_anchor(&self) -> (f64, f64) {
        let mon_idx = self.active_monitor.unwrap_or(0);
        let mon = &self.monitors[mon_idx];
        let centered_x =
            mon.x as f64 + ((mon.logical_width() - crate::toolbar::palette_width()) / 2.0).max(0.0);
        (
            centered_x + self.palette_offset.0,
            mon.y as f64 + self.palette_offset.1,
        )
    }

    pub fn redraw_all(&self) {
        for area in &self.redraw_areas {
            area.queue_draw();
        }
    }

    pub fn set_tool(&mut self, tool: Tool) {
        self.tool = tool;
        if self
            .selected_annotation
            .and_then(|index| self.annotations.get(index))
            .is_some_and(|annotation| annotation.tool() != tool)
        {
            self.selected_annotation = None;
        }
    }

    pub fn adjust_selection_zoom(&mut self, wheel_delta_y: f64) -> bool {
        if wheel_delta_y.abs() <= f64::EPSILON {
            return false;
        }
        let old = self.selection_zoom;
        let step = if wheel_delta_y < 0.0 { 2.0 } else { -2.0 };
        self.selection_zoom =
            (self.selection_zoom + step).clamp(MIN_SELECTION_ZOOM, MAX_SELECTION_ZOOM);
        self.selection_zoom != old
    }

    /// Starts moving the top-most annotation under `point`, but only when it
    /// belongs to the currently active tool.
    pub fn begin_annotation_drag(&mut self, point: (f64, f64)) -> bool {
        let Some(index) = self
            .annotations
            .iter()
            .enumerate()
            .rev()
            .find(|(_, annotation)| annotation.tool() == self.tool && annotation.hit_test(point))
            .map(|(index, _)| index)
        else {
            self.selected_annotation = None;
            return false;
        };

        self.selected_annotation = Some(index);
        self.annotation_drag = Some(AnnotationDrag {
            index,
            pointer_start: point,
            original: self.annotations[index].clone(),
        });
        true
    }

    pub fn update_annotation_drag(&mut self, point: (f64, f64)) {
        let Some(drag) = &self.annotation_drag else {
            return;
        };
        let dx = point.0 - drag.pointer_start.0;
        let dy = point.1 - drag.pointer_start.1;
        if let Some(annotation) = self.annotations.get_mut(drag.index) {
            *annotation = drag.original.translated(dx, dy);
        }
    }

    pub fn finish_annotation_drag(&mut self) {
        self.annotation_drag = None;
    }

    pub fn select_last_annotation(&mut self) {
        self.selected_annotation = self.annotations.len().checked_sub(1);
    }

    pub fn delete_selected_annotation(&mut self) -> bool {
        let Some(index) = self.selected_annotation.take() else {
            return false;
        };
        if index >= self.annotations.len() {
            return false;
        }
        self.annotations.remove(index);
        self.annotation_drag = None;
        true
    }

    /// Cancels only the interaction currently in progress. Returns `false`
    /// when the overlay is idle, which lets the caller treat right-click as
    /// cancelling the complete screenshot session instead.
    pub fn cancel_pending_operation(&mut self) -> bool {
        let pending = self.pointer_down
            || self.drag_start.is_some()
            || self.drag_current.is_some()
            || self.pending_text_pos.is_some()
            || self.dragging_palette
            || self.annotation_drag.is_some();
        if !pending {
            return false;
        }

        if self.dragging_palette {
            self.palette_offset = self.palette_offset_at_drag_start;
        }
        if let Some(drag) = self.annotation_drag.take() {
            if let Some(annotation) = self.annotations.get_mut(drag.index) {
                *annotation = drag.original;
            }
        }
        if self.pointer_down && self.tool == Tool::Selection {
            self.selection = None;
        }
        self.pointer_down = false;
        self.drag_start = None;
        self.drag_current = None;
        self.dragging_palette = false;
        self.palette_drag_anchor = None;
        self.pending_text_pos = None;
        self.pending_text_buffer.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Annotation, AppState, Monitor, Tool, MAX_SELECTION_ZOOM, MIN_SELECTION_ZOOM};
    use image::RgbaImage;

    #[test]
    fn rotated_monitor_uses_post_transform_logical_dimensions() {
        let monitor = Monitor {
            name: "vertical".into(),
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            scale: 2.0,
            transform: 1,
        };

        assert_eq!(monitor.logical_width(), 720.0);
        assert_eq!(monitor.logical_height(), 1280.0);
    }

    #[test]
    fn pending_pointer_operation_can_be_cancelled_without_closing_session() {
        let monitor = Monitor {
            name: "main".into(),
            x: 0,
            y: 0,
            width: 10,
            height: 10,
            scale: 1.0,
            transform: 0,
        };
        let mut state = AppState::new(vec![monitor], RgbaImage::new(10, 10));
        state.pointer_down = true;
        state.drag_start = Some((1.0, 2.0));
        state.drag_current = Some((4.0, 5.0));
        state.selection = Some((1.0, 2.0, 3.0, 3.0));

        assert!(state.cancel_pending_operation());
        assert!(!state.pointer_down);
        assert_eq!(state.drag_start, None);
        assert_eq!(state.drag_current, None);
        assert_eq!(state.selection, None);
        assert!(!state.cancel_pending_operation());
    }

    #[test]
    fn cancelling_palette_drag_restores_its_original_position() {
        let monitor = Monitor {
            name: "main".into(),
            x: 0,
            y: 0,
            width: 10,
            height: 10,
            scale: 1.0,
            transform: 0,
        };
        let mut state = AppState::new(vec![monitor], RgbaImage::new(10, 10));
        state.dragging_palette = true;
        state.palette_offset_at_drag_start = (8.0, 12.0);
        state.palette_offset = (80.0, 120.0);

        assert!(state.cancel_pending_operation());
        assert_eq!(state.palette_offset, (8.0, 12.0));
    }

    #[test]
    fn matching_tool_can_move_and_cancel_an_annotation() {
        let monitor = Monitor {
            name: "main".into(),
            x: 0,
            y: 0,
            width: 100,
            height: 100,
            scale: 1.0,
            transform: 0,
        };
        let original = Annotation::Rectangle {
            rect: (10.0, 10.0, 30.0, 20.0),
            color: (1.0, 0.0, 0.0),
        };
        let mut state = AppState::new(vec![monitor], RgbaImage::new(100, 100));
        state.set_tool(Tool::Rectangle);
        state.annotations.push(original.clone());

        assert!(state.begin_annotation_drag((20.0, 15.0)));
        state.update_annotation_drag((27.0, 24.0));
        assert_eq!(
            state.annotations[0],
            Annotation::Rectangle {
                rect: (17.0, 19.0, 30.0, 20.0),
                color: (1.0, 0.0, 0.0),
            }
        );

        assert!(state.cancel_pending_operation());
        assert_eq!(state.annotations[0], original);
        assert_eq!(state.selected_annotation, Some(0));
    }

    #[test]
    fn different_tool_does_not_grab_annotation_and_delete_removes_selected() {
        let monitor = Monitor {
            name: "main".into(),
            x: 0,
            y: 0,
            width: 100,
            height: 100,
            scale: 1.0,
            transform: 0,
        };
        let mut state = AppState::new(vec![monitor], RgbaImage::new(100, 100));
        state.annotations.push(Annotation::Arrow {
            from: (10.0, 10.0),
            to: (80.0, 10.0),
            color: (1.0, 0.0, 0.0),
        });

        state.set_tool(Tool::Rectangle);
        assert!(!state.begin_annotation_drag((40.0, 10.0)));

        state.set_tool(Tool::Arrow);
        assert!(state.begin_annotation_drag((40.0, 14.0)));
        state.finish_annotation_drag();
        assert!(state.delete_selected_annotation());
        assert!(state.annotations.is_empty());
        assert!(!state.delete_selected_annotation());
    }

    #[test]
    fn selection_zoom_is_bounded_and_scroll_direction_is_natural() {
        let monitor = Monitor {
            name: "main".into(),
            x: 0,
            y: 0,
            width: 100,
            height: 100,
            scale: 1.0,
            transform: 0,
        };
        let mut state = AppState::new(vec![monitor], RgbaImage::new(100, 100));

        let initial = state.selection_zoom;
        assert!(state.adjust_selection_zoom(-1.0));
        assert!(state.selection_zoom > initial);
        for _ in 0..100 {
            state.adjust_selection_zoom(-1.0);
        }
        assert_eq!(state.selection_zoom, MAX_SELECTION_ZOOM);
        assert!(!state.adjust_selection_zoom(-1.0));

        for _ in 0..100 {
            state.adjust_selection_zoom(1.0);
        }
        assert_eq!(state.selection_zoom, MIN_SELECTION_ZOOM);
        assert!(!state.adjust_selection_zoom(1.0));
    }
}
