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
pub enum SessionMode {
    Screenshot,
    ColorPicker,
    Recording,
    Ocr,
    Scrolling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorFormat {
    Hex,
    Rgb,
    Hsl,
    Cmyk,
}

impl ColorFormat {
    pub fn id(self) -> &'static str {
        match self {
            Self::Hex => "hex",
            Self::Rgb => "rgb",
            Self::Hsl => "hsl",
            Self::Cmyk => "cmyk",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "hex" => Some(Self::Hex),
            "rgb" => Some(Self::Rgb),
            "hsl" => Some(Self::Hsl),
            "cmyk" => Some(Self::Cmyk),
            _ => None,
        }
    }

    pub fn format(self, rgb: [u8; 3]) -> String {
        match self {
            Self::Hex => format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
            Self::Rgb => format!("rgb({}, {}, {})", rgb[0], rgb[1], rgb[2]),
            Self::Hsl => {
                let (h, s, l) = rgb_to_hsl(rgb);
                format!("hsl({h:.0}, {s:.0}%, {l:.0}%)")
            }
            Self::Cmyk => {
                let (c, m, y, k) = rgb_to_cmyk(rgb);
                format!("cmyk({c:.0}%, {m:.0}%, {y:.0}%, {k:.0}%)")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Selection,
    Edit,
    Rectangle,
    Arrow,
    Blur,
    Gaussian,
    Redact,
    Text,
    Stepper,
    Freehand,
    ScreenCopy,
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
    Gaussian {
        rect: GlobalRect,
    },
    /// Opaque replacement of source pixels; never a reversible blur.
    Redact {
        rect: GlobalRect,
    },
    Text {
        pos: (f64, f64),
        text: String,
        color: (f64, f64, f64),
    },
    Step {
        pos: (f64, f64),
        number: usize,
        color: (f64, f64, f64),
    },
    /// A pen stroke through every recorded pointer position.
    Freehand {
        points: Vec<(f64, f64)>,
        color: (f64, f64, f64),
    },
    /// Pixels copied from `source` on the frozen screenshot and pasted into
    /// `rect`, which can be moved and resized like a rectangle.
    ScreenCopy {
        rect: GlobalRect,
        source: GlobalRect,
    },
}

impl Annotation {
    pub fn tool(&self) -> Tool {
        match self {
            Self::Rectangle { .. } => Tool::Rectangle,
            Self::Arrow { .. } => Tool::Arrow,
            Self::Blur { .. } => Tool::Blur,
            Self::Gaussian { .. } => Tool::Gaussian,
            Self::Redact { .. } => Tool::Redact,
            Self::Text { .. } => Tool::Text,
            Self::Step { .. } => Tool::Stepper,
            Self::Freehand { .. } => Tool::Freehand,
            Self::ScreenCopy { .. } => Tool::ScreenCopy,
        }
    }

    pub fn bounds(&self) -> GlobalRect {
        match self {
            Self::Rectangle { rect, .. } | Self::Blur { rect } | Self::Gaussian { rect } | Self::Redact { rect }
            | Self::ScreenCopy { rect, .. } => *rect,
            Self::Freehand { points, .. } => {
                let Some(first) = points.first() else { return (0.0, 0.0, 0.0, 0.0) };
                let (mut x0, mut y0, mut x1, mut y1) = (first.0, first.1, first.0, first.1);
                for p in points {
                    x0 = x0.min(p.0); y0 = y0.min(p.1);
                    x1 = x1.max(p.0); y1 = y1.max(p.1);
                }
                (x0 - 4.0, y0 - 4.0, x1 - x0 + 8.0, y1 - y0 + 8.0)
            }
            Self::Arrow { from, to, .. } => {
                let (x, y, w, h) = AppState::normalize(*from, *to);
                (x - 14.0, y - 14.0, w + 28.0, h + 28.0)
            }
            Self::Text { pos, text, .. } => {
                let width = (text.chars().count() as f64 * 14.0).max(16.0);
                (pos.0, pos.1, width, 28.0)
            }
            Self::Step { pos, .. } => (pos.0 - 18.0, pos.1 - 18.0, 36.0, 36.0),
        }
    }

    /// Handles are in global logical coordinates so they work across monitors.
    pub fn handles(&self) -> Vec<(ResizeHandle, (f64, f64))> {
        match self {
            Self::Rectangle { rect, .. } | Self::Blur { rect } | Self::Gaussian { rect } | Self::Redact { rect }
            | Self::ScreenCopy { rect, .. } => {
                let (x, y, w, h) = *rect;
                vec![
                    (ResizeHandle::TopLeft, (x, y)),
                    (ResizeHandle::TopRight, (x + w, y)),
                    (ResizeHandle::BottomLeft, (x, y + h)),
                    (ResizeHandle::BottomRight, (x + w, y + h)),
                ]
            }
            Self::Arrow { from, to, .. } => vec![
                (ResizeHandle::ArrowStart, *from),
                (ResizeHandle::ArrowEnd, *to),
            ],
            // Text and numbered steps are movable; only geometric shapes
            // expose resize handles at present.
            Self::Text { .. } | Self::Step { .. } | Self::Freehand { .. } => Vec::new(),
        }
    }

    pub fn resized(&self, handle: ResizeHandle, point: (f64, f64)) -> Self {
        match self {
            Self::Rectangle { rect, .. } | Self::Blur { rect } | Self::Gaussian { rect } | Self::Redact { rect }
            | Self::ScreenCopy { rect, .. } => {
                let (x, y, w, h) = *rect;
                let opposite = match handle {
                    ResizeHandle::TopLeft => (x + w, y + h),
                    ResizeHandle::TopRight => (x, y + h),
                    ResizeHandle::BottomLeft => (x + w, y),
                    ResizeHandle::BottomRight => (x, y),
                    _ => return self.clone(),
                };
                let mut new_rect = AppState::normalize(opposite, point);
                new_rect.2 = new_rect.2.max(4.0);
                new_rect.3 = new_rect.3.max(4.0);
                if let Self::Rectangle { color, .. } = self {
                    Self::Rectangle { rect: new_rect, color: *color }
                } else if let Self::ScreenCopy { source, .. } = self {
                    Self::ScreenCopy { rect: new_rect, source: *source }
                } else if matches!(self, Self::Gaussian { .. }) {
                    Self::Gaussian { rect: new_rect }
                } else if matches!(self, Self::Redact { .. }) {
                    Self::Redact { rect: new_rect }
                } else {
                    Self::Blur { rect: new_rect }
                }
            }
            Self::Arrow { from, to, color } => match handle {
                ResizeHandle::ArrowStart => Self::Arrow { from: point, to: *to, color: *color },
                ResizeHandle::ArrowEnd => Self::Arrow { from: *from, to: point, color: *color },
                _ => self.clone(),
            },
            _ => self.clone(),
        }
    }

    pub fn hit_test(&self, point: (f64, f64)) -> bool {
        match self {
            Self::Arrow { from, to, .. } => point_segment_distance(point, *from, *to) <= 10.0,
            Self::Freehand { points, .. } => match points.as_slice() {
                [only] => point_segment_distance(point, *only, *only) <= 8.0,
                _ => points.windows(2).any(|pair| point_segment_distance(point, pair[0], pair[1]) <= 8.0),
            },
            Self::Step { pos, .. } => {
                (point.0 - pos.0).powi(2) + (point.1 - pos.1).powi(2) <= 18.0_f64.powi(2)
            }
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
            Self::Gaussian { rect } => Self::Gaussian {
                rect: translate_rect(*rect),
            },
            Self::Redact { rect } => Self::Redact {
                rect: translate_rect(*rect),
            },
            Self::Text { pos, text, color } => Self::Text {
                pos: (pos.0 + dx, pos.1 + dy),
                text: text.clone(),
                color: *color,
            },
            Self::Step { pos, number, color } => Self::Step {
                pos: (pos.0 + dx, pos.1 + dy),
                number: *number,
                color: *color,
            },
            Self::Freehand { points, color } => Self::Freehand {
                points: points.iter().map(|p| (p.0 + dx, p.1 + dy)).collect(),
                color: *color,
            },
            Self::ScreenCopy { rect, source } => Self::ScreenCopy {
                rect: translate_rect(*rect),
                source: *source,
            },
        }
    }
}

fn rgb_to_hsl(rgb: [u8; 3]) -> (f64, f64, f64) {
    let r = rgb[0] as f64 / 255.0;
    let g = rgb[1] as f64 / 255.0;
    let b = rgb[2] as f64 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    if delta <= f64::EPSILON {
        return (0.0, 0.0, lightness * 100.0);
    }
    let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());
    let hue = if (max - r).abs() <= f64::EPSILON {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if (max - g).abs() <= f64::EPSILON {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    (hue, saturation * 100.0, lightness * 100.0)
}

fn rgb_to_cmyk(rgb: [u8; 3]) -> (f64, f64, f64, f64) {
    let r = rgb[0] as f64 / 255.0;
    let g = rgb[1] as f64 / 255.0;
    let b = rgb[2] as f64 / 255.0;
    let key = 1.0 - r.max(g).max(b);
    if key >= 1.0 - f64::EPSILON {
        return (0.0, 0.0, 0.0, 100.0);
    }
    (
        (1.0 - r - key) / (1.0 - key) * 100.0,
        (1.0 - g - key) / (1.0 - key) * 100.0,
        (1.0 - b - key) / (1.0 - key) * 100.0,
        key * 100.0,
    )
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
    handle: Option<ResizeHandle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    ArrowStart,
    ArrowEnd,
}

#[derive(Debug, Clone)]
struct AnnotationHistory {
    annotations: Vec<Annotation>,
    selected_annotation: Option<usize>,
}

const HISTORY_LIMIT: usize = 100;

/// Hit-testable button drawn as part of the on-canvas toolbar.
#[derive(Debug, Clone)]
pub struct ToolbarButton {
    pub id: &'static str,
    pub rect: GlobalRect,
    pub label: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionHandle { Move, TopLeft, TopRight, BottomLeft, BottomRight }

#[derive(Debug, Clone, Copy)]
pub struct SelectionDrag {
    pub handle: SelectionHandle,
    pub start: (f64,f64),
    pub original: GlobalRect,
}

/// Screenshot output policy is selected at invocation time using --output.
/// Enter and quick region capture use this policy; toolbar overrides are optional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Save,
    Clipboard,
    Both,
}

impl OutputMode {
    pub fn from_arg(value: &str) -> Option<Self> {
        match value {
            "save" => Some(Self::Save),
            "clipboard" => Some(Self::Clipboard),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::Clipboard => "clipboard",
            Self::Both => "both",
        }
    }

    /// Normal completion is automatic; a toolbar action is only shown for
    /// an action not already performed by that output policy.
    pub fn override_action(self) -> Option<&'static str> {
        match self {
            Self::Save => Some("copy"),
            Self::Clipboard => Some("save"),
            Self::Both => None,
        }
    }
}

pub struct AppState {
    pub mode: SessionMode,
    pub output_mode: OutputMode,
    /// CLI --open-with: bypass normal save/copy and launch an image viewer after saving.
    pub open_with: Option<String>,
    /// Full-monitor bounds were generated for annotation editing, not selected as a crop.
    pub implicit_selection: bool,
    /// CLI --pin: select and immediately pin rather than save.
    pub pin_on_capture: bool,
    pub monitors: Vec<Monitor>,
    /// Merged screenshot of the whole layout as produced by libwayshot.
    pub full_image: RgbaImage,
    /// Pixel-space origin of `full_image`, see `capture::canvas_origin`.
    pub pixel_origin: (f64, f64),
    /// Uniform logical-to-pixel scale used by libwayshot's merged canvas.
    pub pixel_scale: f64,
    pub selection: Option<GlobalRect>,
    /// Visible client geometry at the moment we freeze the screenshot.
    pub visible_windows: Vec<crate::windows::WindowCandidate>,
    /// Hold Shift to preview and pick a detected window; otherwise select a free-form region.
    pub window_snap_modifier: bool,
    /// Refinement keeps the selection instead of immediately exporting.
    pub refine_selection: bool,
    pub selection_drag: Option<SelectionDrag>,
    pub effect_cache: std::cell::RefCell<crate::overlay::EffectCache>,
    pub drag_start: Option<(f64, f64)>,
    pub drag_current: Option<(f64, f64)>,
    /// Pointer positions of the freehand stroke being drawn right now.
    pub freehand_points: Vec<(f64, f64)>,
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
    undo_stack: Vec<AnnotationHistory>,
    redo_stack: Vec<AnnotationHistory>,
    pub current_color: (f64, f64, f64),
    /// Pointer hover over a toolbar control, used for precise feedback and hints.
    pub hovered_control: Option<&'static str>,
    /// Persistent compact tool palette.
    pub palette_buttons: Vec<ToolbarButton>,
    pub color_format: ColorFormat,
    pub color_format_buttons: Vec<ToolbarButton>,
    pub recording_buttons: Vec<ToolbarButton>,
    pub recording_settings: crate::recording::RecordingSettings,
    /// User-controlled offset from the palette's default top-center position;
    /// draggable via its handle, see toolbar::PALETTE_HANDLE_ID.
    pub palette_offset: (f64, f64),
    /// The any-color picker panel, while it is open.
    pub color_picker: Option<crate::picker::Picker>,
    pub dragging_palette: bool,
    pub palette_drag_anchor: Option<(f64, f64)>,
    pub palette_offset_at_drag_start: (f64, f64),
    /// Set to true once the user confirms an export action; the main loop
    /// watches this to know when to tear everything down.
    pub done: bool,
    pub pending_text_pos: Option<(f64, f64)>,
    pub pending_text_buffer: String,
    pub pending_text_edit: Option<usize>,
    /// Every monitor's drawing area, so an event on one window can force a
    /// repaint of all of them (needed since a selection/annotation drawn
    /// while dragging can span more than one monitor at once).
    pub redraw_areas: Vec<gtk::DrawingArea>,
}

impl AppState {
    pub fn new(monitors: Vec<Monitor>, full_image: RgbaImage) -> Self {
        Self::new_with_mode(monitors, full_image, SessionMode::Screenshot)
    }

    pub fn new_with_mode(monitors: Vec<Monitor>, full_image: RgbaImage, mode: SessionMode) -> Self {
        Self::new_with_options(monitors, full_image, mode, true)
    }

    pub fn new_with_options(
        monitors: Vec<Monitor>,
        full_image: RgbaImage,
        mode: SessionMode,
        save_enabled: bool,
    ) -> Self {
        Self::new_with_output(monitors, full_image, mode,
            if save_enabled { OutputMode::Both } else { OutputMode::Clipboard })
    }

    pub fn new_with_output(
        monitors: Vec<Monitor>,
        full_image: RgbaImage,
        mode: SessionMode,
        output_mode: OutputMode,
    ) -> Self {
        let pixel_origin = crate::capture::canvas_origin(&monitors);
        let pixel_scale = crate::capture::canvas_scale(&monitors);
        let palette_buttons = crate::toolbar::layout_palette_buttons(output_mode);
        let color_format_buttons = crate::toolbar::layout_color_format_buttons();
        let recording_buttons = crate::toolbar::layout_recording_buttons();
        Self {
            mode,
            output_mode,
            open_with: None,
            implicit_selection: false,
            pin_on_capture: false,
            monitors,
            full_image,
            pixel_origin,
            pixel_scale,
            selection: None,
            visible_windows: Vec::new(),
            window_snap_modifier: false,
            refine_selection: false,
            selection_drag: None,
            effect_cache: std::cell::RefCell::new(crate::overlay::EffectCache::default()),
            drag_start: None,
            drag_current: None,
            freehand_points: Vec::new(),
            pointer_down: false,
            last_global_pos: (0.0, 0.0),
            active_monitor: None,
            tool: Tool::Selection,
            selection_zoom: DEFAULT_SELECTION_ZOOM,
            annotations: Vec::new(),
            selected_annotation: None,
            annotation_drag: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            current_color: crate::toolbar::ANNOTATION_COLORS[0],
            hovered_control: None,
            palette_buttons,
            color_format: ColorFormat::Hex,
            color_format_buttons,
            recording_buttons,
            recording_settings: crate::recording::RecordingSettings::load(),
            palette_offset: (0.0, 16.0),
            color_picker: None,
            dragging_palette: false,
            palette_drag_anchor: None,
            palette_offset_at_drag_start: (0.0, 16.0),
            done: false,
            pending_text_pos: None,
            pending_text_buffer: String::new(),
            pending_text_edit: None,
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

    /// Arming Pin does not render an empty crop. The next region/window
    /// selection pins the image instead of saving or copying it.
    pub fn arm_pin_capture(&mut self) {
        self.mode = SessionMode::Screenshot;
        self.set_tool(Tool::Selection);
        self.selection = None;
        self.implicit_selection = false;
        self.refine_selection = false;
        self.pin_on_capture = true;
    }

    pub fn hovered_window(&self) -> Option<&crate::windows::WindowCandidate> {
        if !self.window_snap_modifier || self.tool != Tool::Selection
            || self.pointer_down || self.selection_drag.is_some()
            { return None; }
        if self.refine_selection && self.selection.is_some_and(|(x,y,w,h)| {
            self.last_global_pos.0 >= x && self.last_global_pos.0 <= x+w &&
            self.last_global_pos.1 >= y && self.last_global_pos.1 <= y+h
        }) { return None; }
        crate::windows::at(&self.visible_windows, self.last_global_pos)
    }

    pub fn toggle_refinement(&mut self) {
        self.tool = Tool::Selection;
        self.refine_selection = !self.refine_selection;
        self.selection_drag = None;
    }

    pub fn begin_selection_drag(&mut self, point: (f64,f64)) -> bool {
        if !self.refine_selection {return false;}
        let Some(rect) = self.selection else {return false;};
        let (x,y,w,h) = rect;
        let near = |a:(f64,f64)| (point.0-a.0).abs() <= 11.0 && (point.1-a.1).abs() <= 11.0;
        let handle = if near((x,y)) { Some(SelectionHandle::TopLeft) }
        else if near((x+w,y)) { Some(SelectionHandle::TopRight) }
        else if near((x,y+h)) { Some(SelectionHandle::BottomLeft) }
        else if near((x+w,y+h)) { Some(SelectionHandle::BottomRight) }
        else if point.0>=x && point.0<=x+w && point.1>=y && point.1<=y+h {Some(SelectionHandle::Move)}
        else {None};
        if let Some(handle) = handle {
            self.selection_drag = Some(SelectionDrag {handle,start:point,original:rect});
            return true;
        }
        false
    }

    pub fn update_selection_drag(&mut self, point:(f64,f64)) {
        let Some(drag) = self.selection_drag else {return;};
        let (x,y,w,h) = drag.original;
        if drag.handle == SelectionHandle::Move {
            self.selection = Some((x+point.0-drag.start.0,y+point.1-drag.start.1,w,h));
            return;
        }
        let anchor = match drag.handle {
            SelectionHandle::TopLeft => (x+w,y+h),
            SelectionHandle::TopRight => (x,y+h),
            SelectionHandle::BottomLeft => (x+w,y),
            SelectionHandle::BottomRight => (x,y),
            SelectionHandle::Move => unreachable!(),
        };
        let end = (if (point.0-anchor.0).abs() < 4.0 {anchor.0+4.0} else {point.0},
                   if (point.1-anchor.1).abs() < 4.0 {anchor.1+4.0} else {point.1});
        self.selection = Some(Self::normalize(anchor,end));
    }

    /// Global-space top-left corner of the palette. It starts centered along
    /// the top edge of the active monitor; dragging stores an offset relative
    /// to that centered position.
    pub fn palette_anchor(&self) -> (f64, f64) {
        let mon_idx = self.active_monitor.unwrap_or(0);
        let mon = &self.monitors[mon_idx];
        let centered_x =
            mon.x as f64 + ((mon.logical_width() - crate::toolbar::buttons_width(self.current_palette())) / 2.0).max(0.0);
        (
            centered_x + self.palette_offset.0,
            mon.y as f64 + self.palette_offset.1,
        )
    }

    /// Top-left of the open color picker panel: centered under its toolbar
    /// button, kept on the monitor, and above the bar near the bottom edge.
    pub fn color_picker_origin(&self) -> Option<(f64, f64)> {
        self.color_picker?;
        if !matches!(self.mode, SessionMode::Screenshot | SessionMode::Ocr) { return None; }
        let button = self.palette_buttons.iter().find(|b| b.id == "color-custom")?;
        let anchor = self.palette_anchor();
        let monitor = self.monitors.get(self.active_monitor.unwrap_or(0))?;
        let (width, height) = (crate::picker::PANEL_W, crate::picker::PANEL_H);
        let left = monitor.x as f64 + 8.0;
        let right = (monitor.x as f64 + monitor.logical_width() - width - 8.0).max(left);
        let x = (anchor.0 + button.rect.0 + button.rect.2 / 2.0 - width / 2.0).clamp(left, right);
        let below = anchor.1 + 54.0;
        let bottom = monitor.y as f64 + monitor.logical_height() - 8.0;
        let y = if below + height > bottom { (anchor.1 - height - 12.0).max(monitor.y as f64 + 8.0) } else { below };
        Some((x, y))
    }

    pub fn toggle_color_picker(&mut self) {
        self.color_picker = match self.color_picker {
            Some(_) => None,
            None => Some(crate::picker::Picker::from_rgb(self.current_color)),
        };
    }

    pub fn current_palette(&self) -> &[ToolbarButton] {
        if self.mode == SessionMode::Recording {
            &self.recording_buttons
        } else if self.mode == SessionMode::Scrolling {
            &[] // Selecting a scrolling region needs no annotation toolbar.
        } else {
            &self.palette_buttons
        }
    }

    pub fn color_format_anchor(&self) -> (f64, f64) {
        let mon_idx = self.active_monitor.unwrap_or(0);
        let mon = &self.monitors[mon_idx];
        let width = crate::toolbar::buttons_width(&self.color_format_buttons);
        (
            mon.x as f64 + ((mon.logical_width() - width) / 2.0).max(0.0),
            mon.y as f64 + 16.0,
        )
    }

    /// Get the monitor containing a global logical pointer position. This is
    /// intentionally independent of the window that reports the event: during
    /// a drag Wayland/GTK may continue delivering motion to the origin surface.
    pub fn monitor_at(&self, point: (f64, f64)) -> Option<usize> {
        self.monitors.iter().position(|mon| {
            point.0 >= mon.x as f64 && point.0 < mon.x as f64 + mon.logical_width()
                && point.1 >= mon.y as f64 && point.1 < mon.y as f64 + mon.logical_height()
        })
    }

    /// Update active monitor based on the actual pointer coordinates.
    pub fn track_pointer_monitor(&mut self, point: (f64, f64)) -> bool {
        let Some(monitor) = self.monitor_at(point) else { return false; };
        if self.active_monitor == Some(monitor) { return false; }
        self.active_monitor = Some(monitor);
        self.sync_implicit_monitor(monitor);
        true
    }

    pub fn redraw_all(&self) {
        for area in &self.redraw_areas {
            area.queue_draw();
        }
    }

    /// The visible Copy/Save actions can export the active monitor even if
    /// no region was drawn. Annotation tools use the same default canvas.
    pub fn ensure_monitor_selection(&mut self) {
        if self.selection.is_none() {
            if let Some(mon) = self.monitors.get(self.active_monitor.unwrap_or(0)) {
                self.selection = Some((
                    mon.x as f64, mon.y as f64,
                    mon.logical_width(), mon.logical_height(),
                ));
                self.implicit_selection = true;
            }
        }
    }

    /// Follow the pointer across monitors only while the selection is an
    /// implicit annotation canvas. A user-selected crop, a drag in progress,
    /// or existing annotations must never be moved automatically.
    pub fn sync_implicit_monitor(&mut self, monitor_index: usize) {
        if !self.implicit_selection
            || self.pointer_down
            || self.selection_drag.is_some()
            || self.annotation_drag.is_some()
            || self.pending_text_pos.is_some()
            || !self.annotations.is_empty()
        {
            return;
        }
        if let Some(mon) = self.monitors.get(monitor_index) {
            self.selection = Some((
                mon.x as f64,
                mon.y as f64,
                mon.logical_width(),
                mon.logical_height(),
            ));
        }
    }

    pub fn set_tool(&mut self, tool: Tool) {
        // OCR is a capture action, not an annotation editing mode.
        // Switching to a drawing tool returns to normal screenshot export.
        if tool != Tool::Selection && self.mode == SessionMode::Ocr {
            self.mode = SessionMode::Screenshot;
        }
        if tool == Tool::Selection && self.implicit_selection {
            self.selection = None;
            self.implicit_selection = false;
        }
        self.tool = tool;
        // Quick region capture still finishes immediately. Choosing an
        // annotation tool instead establishes a full-monitor working area,
        // so Enter can actually export the image being edited.
        if matches!(self.mode, SessionMode::Screenshot | SessionMode::Ocr) && tool != Tool::Selection {
            self.ensure_monitor_selection();
        }
        if tool != Tool::Edit && self
            .selected_annotation
            .and_then(|index| self.annotations.get(index))
            .is_some_and(|annotation| annotation.tool() != tool)
        {
            self.selected_annotation = None;
        }
    }

    fn snapshot(&self) -> AnnotationHistory {
        AnnotationHistory {
            annotations: self.annotations.clone(),
            selected_annotation: self.selected_annotation,
        }
    }

    fn push_history(&mut self, before: AnnotationHistory) {
        if self.undo_stack.len() == HISTORY_LIMIT {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(before);
        self.redo_stack.clear();
    }

    pub fn can_undo(&self) -> bool { !self.undo_stack.is_empty() }
    pub fn can_redo(&self) -> bool { !self.redo_stack.is_empty() }

    pub fn undo(&mut self) -> bool {
        let Some(before) = self.undo_stack.pop() else { return false; };
        let current = self.snapshot();
        self.redo_stack.push(current);
        self.annotations = before.annotations;
        self.selected_annotation = before.selected_annotation;
        self.annotation_drag = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(after) = self.redo_stack.pop() else { return false; };
        let current = self.snapshot();
        self.undo_stack.push(current);
        self.annotations = after.annotations;
        self.selected_annotation = after.selected_annotation;
        self.annotation_drag = None;
        true
    }

    pub fn add_annotation(&mut self, annotation: Annotation) {
        let before = self.snapshot();
        self.annotations.push(annotation);
        self.select_last_annotation();
        self.push_history(before);
    }

    /// Paste a copy of `source` slightly offset from it. It is selected, so
    /// the next drag moves it into place; dragging elsewhere copies again.
    pub fn add_screen_copy(&mut self, source: GlobalRect) {
        const OFFSET: f64 = 24.0;
        let rect = (source.0 + OFFSET, source.1 + OFFSET, source.2, source.3);
        self.add_annotation(Annotation::ScreenCopy { rect, source });
    }

    pub fn clear_annotations(&mut self) {
        if !self.annotations.is_empty() {
            let before = self.snapshot();
            self.annotations.clear();
            self.selected_annotation = None;
            self.annotation_drag = None;
            self.push_history(before);
        }
    }

    /// Changes the current drawing color and (if editing) the selected item's color.
    pub fn set_annotation_color(&mut self, color: (f64, f64, f64)) {
        self.current_color = color;
        let Some(index) = self.selected_annotation else { return; };
        let Some(annotation) = self.annotations.get(index) else { return; };
        let old = match annotation {
            Annotation::Rectangle { color, .. } | Annotation::Arrow { color, .. }
            | Annotation::Text { color, .. } | Annotation::Step { color, .. }
            | Annotation::Freehand { color, .. } => *color,
            Annotation::Blur { .. } | Annotation::Gaussian { .. } | Annotation::Redact { .. }
            | Annotation::ScreenCopy { .. } => return,
        };
        if old == color { return; }
        let before = self.snapshot();
        match &mut self.annotations[index] {
            Annotation::Rectangle { color: value, .. } | Annotation::Arrow { color: value, .. }
            | Annotation::Text { color: value, .. } | Annotation::Step { color: value, .. }
            | Annotation::Freehand { color: value, .. } => *value = color,
            Annotation::Blur { .. } | Annotation::Gaussian { .. } | Annotation::Redact { .. }
            | Annotation::ScreenCopy { .. } => {}
        }
        self.push_history(before);
    }

    pub fn begin_text_edit_at(&mut self, point: (f64, f64)) -> bool {
        let Some((index, annotation)) = self.annotations.iter().enumerate().rev()
            .find(|(_, annotation)| matches!(annotation, Annotation::Text { .. }) && annotation.hit_test(point))
        else { return false; };
        let Annotation::Text { pos, text, color } = annotation else { return false; };
        self.pending_text_pos = Some(*pos);
        self.pending_text_buffer = text.clone();
        self.pending_text_edit = Some(index);
        self.current_color = *color;
        self.selected_annotation = Some(index);
        self.annotation_drag = None;
        true
    }

    pub fn finish_text_entry(&mut self) {
        let text = std::mem::take(&mut self.pending_text_buffer);
        let pos = self.pending_text_pos.take();
        if let Some(index) = self.pending_text_edit.take() {
            if let Some(Annotation::Text { text: old_text, .. }) = self.annotations.get(index) {
                if *old_text != text {
                    let before = self.snapshot();
                    if text.is_empty() {
                        self.annotations.remove(index);
                        self.selected_annotation = None;
                        self.renumber_steps();
                    } else if let Some(Annotation::Text { text: value, .. }) = self.annotations.get_mut(index) {
                        *value = text;
                    }
                    self.push_history(before);
                }
            }
        } else if let Some(pos) = pos {
            if !text.is_empty() {
                self.add_annotation(Annotation::Text { pos, text, color: self.current_color });
            }
        }
    }

    pub fn set_color_format(&mut self, id: &str) -> bool {
        let Some(format) = ColorFormat::from_id(id) else {
            return false;
        };
        self.color_format = format;
        true
    }

    pub fn color_at(&self, point: (f64, f64)) -> Option<[u8; 3]> {
        let x = (point.0 * self.pixel_scale - self.pixel_origin.0).floor() as i64;
        let y = (point.1 * self.pixel_scale - self.pixel_origin.1).floor() as i64;
        if x < 0
            || y < 0
            || x >= self.full_image.width() as i64
            || y >= self.full_image.height() as i64
        {
            return None;
        }
        let pixel = self.full_image.get_pixel(x as u32, y as u32).0;
        Some([pixel[0], pixel[1], pixel[2]])
    }

    pub fn formatted_color_at(&self, point: (f64, f64)) -> Option<String> {
        self.color_at(point)
            .map(|color| self.color_format.format(color))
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

    /// Starts editing any annotation with the Edit tool, or an annotation
    /// matching the active drawing tool (backwards compatible). Handles take
    /// priority over body hits so clicking corners always resizes.
    pub fn begin_annotation_drag(&mut self, point: (f64, f64)) -> bool {
        if let Some(index) = self.selected_annotation {
            if let Some(annotation) = self.annotations.get(index) {
                if self.tool == Tool::Edit || annotation.tool() == self.tool {
                    if let Some((handle, _)) = annotation.handles().into_iter()
                        .find(|(_, pos)| (pos.0 - point.0).abs() <= 9.0 && (pos.1 - point.1).abs() <= 9.0)
                    {
                        self.annotation_drag = Some(AnnotationDrag {
                            index, pointer_start: point, original: annotation.clone(), handle: Some(handle),
                        });
                        return true;
                    }
                }
            }
        }
        let Some(index) = self.annotations.iter().enumerate().rev()
            .find(|(_, annotation)| (self.tool == Tool::Edit || annotation.tool() == self.tool)
                && annotation.hit_test(point))
            .map(|(index, _)| index)
        else {
            self.selected_annotation = None;
            return false;
        };
        self.selected_annotation = Some(index);
        self.annotation_drag = Some(AnnotationDrag {
            index, pointer_start: point, original: self.annotations[index].clone(), handle: None,
        });
        true
    }

    pub fn update_annotation_drag(&mut self, point: (f64, f64)) {
        let Some(drag) = &self.annotation_drag else { return; };
        if let Some(annotation) = self.annotations.get_mut(drag.index) {
            *annotation = if let Some(handle) = drag.handle {
                drag.original.resized(handle, point)
            } else {
                drag.original.translated(point.0 - drag.pointer_start.0, point.1 - drag.pointer_start.1)
            };
        }
    }

    pub fn finish_annotation_drag(&mut self) {
        if let Some(drag) = self.annotation_drag.take() {
            if self.annotations.get(drag.index).is_some_and(|ann| ann != &drag.original) {
                let mut before = self.snapshot();
                before.annotations[drag.index] = drag.original;
                self.push_history(before);
            }
        }
    }

    pub fn select_last_annotation(&mut self) {
        self.selected_annotation = self.annotations.len().checked_sub(1);
    }

    pub fn add_step(&mut self, pos: (f64, f64)) {
        let number = self
            .annotations
            .iter()
            .filter(|annotation| matches!(annotation, Annotation::Step { .. }))
            .count()
            + 1;
        self.add_annotation(Annotation::Step {
            pos,
            number,
            color: self.current_color,
        });
    }

    pub fn delete_selected_annotation(&mut self) -> bool {
        let Some(index) = self.selected_annotation else {
            return false;
        };
        if index >= self.annotations.len() {
            return false;
        }
        let before = self.snapshot();
        self.selected_annotation = None;
        self.annotations.remove(index);
        self.annotation_drag = None;
        self.renumber_steps();
        self.push_history(before);
        true
    }

    fn renumber_steps(&mut self) {
        let mut next = 1;
        for annotation in &mut self.annotations {
            if let Annotation::Step { number, .. } = annotation {
                *number = next;
                next += 1;
            }
        }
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
            || self.annotation_drag.is_some()
            || self.selection_drag.is_some();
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
        if let Some(drag) = self.selection_drag.take() { self.selection = Some(drag.original); }
        if self.pointer_down && self.tool == Tool::Selection {
            self.selection = None;
        }
        self.pointer_down = false;
        self.drag_start = None;
        self.drag_current = None;
        self.freehand_points.clear();
        self.dragging_palette = false;
        self.palette_drag_anchor = None;
        self.pending_text_pos = None;
        self.pending_text_edit = None;
        self.pending_text_buffer.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Annotation, AppState, ColorFormat, Monitor, ResizeHandle, Tool, MAX_SELECTION_ZOOM, MIN_SELECTION_ZOOM,
    };
    use image::RgbaImage;

    fn editor_state() -> AppState {
        AppState::new(
            vec![Monitor { name: "main".into(), x: 0, y: 0, width: 200,
                height: 200, scale: 1.0, transform: 0 }],
            RgbaImage::new(200, 200),
        )
    }

    #[test]
    fn detected_window_is_only_available_while_shift_is_held() {
        let mut st = editor_state();
        st.visible_windows.push(crate::windows::WindowCandidate {
            rect: (10.0, 20.0, 150.0, 100.0),
            title: "Editor".into(),
        });
        st.last_global_pos = (42.0, 51.0);
        assert!(st.hovered_window().is_none());
        st.window_snap_modifier = true;
        assert_eq!(st.hovered_window().unwrap().title, "Editor");
        st.pointer_down = true;
        assert!(st.hovered_window().is_none());
        st.pointer_down = false;
        st.window_snap_modifier = false;
        assert!(st.hovered_window().is_none());
    }

    #[test]
    fn pin_without_selection_arms_a_capture_instead_of_doing_nothing() {
        let mut st = editor_state();
        assert!(st.selection.is_none());
        st.arm_pin_capture();
        assert_eq!(st.tool, Tool::Selection);
        assert!(st.pin_on_capture);
        assert!(st.selection.is_none());
    }

    #[test]
    fn export_without_crop_defaults_to_active_monitor() {
        let mut state = editor_state();
        assert_eq!(state.selection, None);
        state.ensure_monitor_selection();
        assert_eq!(state.selection, Some((0.0, 0.0, 200.0, 200.0)));
        state.selection = Some((15.0, 20.0, 40.0, 50.0));
        state.ensure_monitor_selection();
        assert_eq!(state.selection, Some((15.0, 20.0, 40.0, 50.0)));
    }

    #[test]
    fn cross_monitor_pointer_motion_updates_active_display_during_drag() {
        let monitors = vec![
            Monitor { name: "left".into(), x: 0, y: 0, width: 200, height: 100, scale: 1.0, transform: 0 },
            Monitor { name: "right".into(), x: 200, y: 0, width: 300, height: 100, scale: 1.0, transform: 0 },
        ];
        let mut state = AppState::new(monitors, RgbaImage::new(500, 100));
        state.active_monitor = Some(0);
        state.pointer_down = true;
        assert!(state.track_pointer_monitor((230.0, 45.0)));
        assert_eq!(state.active_monitor, Some(1));
        assert!(!state.track_pointer_monitor((240.0, 45.0)));
        assert!(state.track_pointer_monitor((180.0, 45.0)));
        assert_eq!(state.active_monitor, Some(0));
        assert!(!state.track_pointer_monitor((800.0, 45.0)));
    }

    #[test]
    fn implicit_selection_moves_to_the_active_monitor_without_dimming_a_crop() {
        let monitors = vec![
            Monitor { name: "left".into(), x: 0, y: 0, width: 200, height: 100, scale: 1.0, transform: 0 },
            Monitor { name: "right".into(), x: 200, y: 0, width: 300, height: 100, scale: 1.0, transform: 0 },
        ];
        let mut state = AppState::new(monitors, RgbaImage::new(500, 100));
        state.active_monitor = Some(0);
        state.set_tool(Tool::Text);
        assert!(state.implicit_selection);
        assert_eq!(state.selection, Some((0.0, 0.0, 200.0, 100.0)));
        state.sync_implicit_monitor(1);
        assert_eq!(state.selection, Some((200.0, 0.0, 300.0, 100.0)));
        // Once annotations exist the chosen capture region must not silently move.
        state.add_step((240.0, 30.0));
        state.sync_implicit_monitor(0);
        assert_eq!(state.selection, Some((200.0, 0.0, 300.0, 100.0)));
        // Returning to selection starts a deliberate region selection.
        state.set_tool(Tool::Selection);
        assert!(!state.implicit_selection);
        assert_eq!(state.selection, None);
    }

    #[test]
    fn explicit_crop_is_not_moved_when_pointer_enters_another_monitor() {
        let monitors = vec![
            Monitor { name: "left".into(), x: 0, y: 0, width: 200, height: 100, scale: 1.0, transform: 0 },
            Monitor { name: "right".into(), x: 200, y: 0, width: 300, height: 100, scale: 1.0, transform: 0 },
        ];
        let mut state = AppState::new(monitors, RgbaImage::new(500, 100));
        state.selection = Some((18.0, 22.0, 75.0, 48.0));
        state.sync_implicit_monitor(1);
        assert_eq!(state.selection, Some((18.0, 22.0, 75.0, 48.0)));
    }

    #[test]
    fn implicit_canvas_does_not_move_during_drag() {
        let monitors = vec![
            Monitor { name: "left".into(), x: 0, y: 0, width: 200, height: 100, scale: 1.0, transform: 0 },
            Monitor { name: "right".into(), x: 200, y: 0, width: 300, height: 100, scale: 1.0, transform: 0 },
        ];
        let mut state = AppState::new(monitors, RgbaImage::new(500, 100));
        state.set_tool(Tool::Text);
        state.pointer_down = true;
        state.sync_implicit_monitor(1);
        assert_eq!(state.selection, Some((0.0, 0.0, 200.0, 100.0)));
    }

    #[test]
    fn output_modes_parse_and_choose_only_redundant_action() {
        use super::OutputMode;
        for (name, mode, override_action) in [
            ("save", OutputMode::Save, Some("copy")),
            ("clipboard", OutputMode::Clipboard, Some("save")),
            ("both", OutputMode::Both, None),
        ] {
            assert_eq!(OutputMode::from_arg(name), Some(mode));
            assert_eq!(mode.as_arg(), name);
            assert_eq!(mode.override_action(), override_action);
        }
        assert_eq!(OutputMode::from_arg("invalid"), None);
    }

    #[test]
    fn clipboard_only_session_cannot_accidentally_default_to_both() {
        let state = AppState::new_with_options(
            vec![Monitor { name: "main".into(), x: 0, y: 0, width: 10, height: 10, scale: 1.0, transform: 0 }],
            RgbaImage::new(10, 10), super::SessionMode::Screenshot, false,
        );
        assert_eq!(state.output_mode, super::OutputMode::Clipboard);
    }

    #[test]
    fn color_picker_opens_under_its_button_and_sets_any_color() {
        let mut state = editor_state();
        state.monitors[0].width = 1920;
        state.monitors[0].height = 1080;
        assert!(state.color_picker_origin().is_none());
        state.toggle_color_picker();
        let origin = state.color_picker_origin().unwrap();
        assert!(origin.1 > state.palette_anchor().1);
        assert!(origin.0 >= 8.0 && origin.0 + crate::picker::PANEL_W <= 1920.0 - 8.0);
        let picker = state.color_picker.as_mut().unwrap();
        picker.hue = 0.5;
        picker.saturation = 1.0;
        picker.value = 1.0;
        let color = picker.rgb();
        state.set_annotation_color(color);
        assert_eq!(state.current_color, (0.0, 1.0, 1.0));
        state.palette_offset.1 = 1000.0;
        assert!(state.color_picker_origin().unwrap().1 < state.palette_anchor().1, "flips above near the bottom");
        state.toggle_color_picker();
        assert!(state.color_picker.is_none());
    }

    #[test]
    fn freehand_strokes_hit_test_along_the_line_and_move() {
        let stroke = Annotation::Freehand { points: vec![(10.0, 10.0), (50.0, 10.0), (50.0, 50.0)], color: (1.0, 0.0, 0.0) };
        assert!(stroke.hit_test((30.0, 12.0)));
        assert!(stroke.hit_test((48.0, 30.0)));
        assert!(!stroke.hit_test((20.0, 40.0)), "empty space inside the bend is not the stroke");
        assert_eq!(stroke.tool(), Tool::Freehand);
        assert!(stroke.handles().is_empty());
        let moved = stroke.translated(5.0, -5.0);
        assert_eq!(moved, Annotation::Freehand { points: vec![(15.0, 5.0), (55.0, 5.0), (55.0, 45.0)], color: (1.0, 0.0, 0.0) });
        let mut state = editor_state();
        state.add_annotation(stroke);
        state.set_annotation_color(crate::toolbar::ANNOTATION_COLORS[9]);
        assert!(matches!(&state.annotations[0], Annotation::Freehand { color, .. } if *color == crate::toolbar::ANNOTATION_COLORS[9]));
    }

    #[test]
    fn screen_copy_is_pasted_selected_and_can_be_dragged_and_resized() {
        let mut state = editor_state();
        state.set_tool(Tool::ScreenCopy);
        state.add_screen_copy((10.0, 10.0, 30.0, 20.0));
        assert_eq!(state.annotations[0], Annotation::ScreenCopy { rect: (34.0, 34.0, 30.0, 20.0), source: (10.0, 10.0, 30.0, 20.0) });
        assert_eq!(state.selected_annotation, Some(0));
        // Dragging the copy moves it without changing what it shows.
        assert!(state.begin_annotation_drag((49.0, 44.0)));
        state.update_annotation_drag((109.0, 94.0));
        state.finish_annotation_drag();
        assert_eq!(state.annotations[0], Annotation::ScreenCopy { rect: (94.0, 84.0, 30.0, 20.0), source: (10.0, 10.0, 30.0, 20.0) });
        let bigger = state.annotations[0].resized(ResizeHandle::BottomRight, (154.0, 124.0));
        assert_eq!(bigger, Annotation::ScreenCopy { rect: (94.0, 84.0, 60.0, 40.0), source: (10.0, 10.0, 30.0, 20.0) });
    }

    #[test]
    fn redaction_moves_resizes_and_undoes_like_other_regions() {
        let mut state = editor_state();
        let first = Annotation::Redact { rect: (20.0, 20.0, 50.0, 30.0) };
        state.add_annotation(first.clone());
        state.set_tool(Tool::Edit);
        assert!(state.begin_annotation_drag((20.0, 20.0)));
        state.update_annotation_drag((10.0, 12.0));
        state.finish_annotation_drag();
        assert_eq!(state.annotations[0], Annotation::Redact { rect: (10.0, 12.0, 60.0, 38.0) });
        assert!(state.undo());
        assert_eq!(state.annotations[0], first);
    }

    #[test]
    fn selection_refinement_moves_resizes_and_cancels_without_export() {
        let mut state = editor_state();
        state.selection = Some((10.0,20.0,80.0,40.0));
        state.toggle_refinement();
        assert!(state.refine_selection);
        assert!(state.begin_selection_drag((25.0,30.0)));
        state.update_selection_drag((35.0,45.0));
        assert_eq!(state.selection,Some((20.0,35.0,80.0,40.0)));
        assert!(state.cancel_pending_operation());
        assert_eq!(state.selection,Some((10.0,20.0,80.0,40.0)));
        assert!(state.begin_selection_drag((90.0,60.0)));
        state.update_selection_drag((120.0,90.0));
        assert_eq!(state.selection,Some((10.0,20.0,110.0,70.0)));
        state.selection_drag = None;
        assert!(!state.begin_selection_drag((190.0,190.0)));
    }

    #[test]
    fn history_tracks_creation_move_resize_color_and_delete() {
        let mut state = editor_state();
        let red = (1.0, 0.0, 0.0);
        let blue = (0.0, 0.0, 1.0);
        let rect = Annotation::Rectangle { rect: (10.0, 20.0, 40.0, 30.0), color: red };
        state.add_annotation(rect.clone());
        state.set_tool(Tool::Edit);
        assert!(state.begin_annotation_drag((25.0, 35.0)));
        state.update_annotation_drag((35.0, 40.0));
        state.finish_annotation_drag();
        let moved = Annotation::Rectangle { rect: (20.0, 25.0, 40.0, 30.0), color: red };
        assert_eq!(state.annotations, vec![moved.clone()]);
        assert!(state.begin_annotation_drag((60.0, 55.0)));
        state.update_annotation_drag((80.0, 75.0));
        state.finish_annotation_drag();
        let resized = Annotation::Rectangle { rect: (20.0, 25.0, 60.0, 50.0), color: red };
        assert_eq!(state.annotations, vec![resized.clone()]);
        state.set_annotation_color(blue);
        state.delete_selected_annotation();
        assert!(state.annotations.is_empty());
        assert!(state.undo()); // delete
        assert_eq!(state.annotations.len(), 1);
        assert!(state.undo()); // recolor
        assert_eq!(state.annotations, vec![resized]);
        assert!(state.undo()); // resize
        assert_eq!(state.annotations, vec![moved]);
        assert!(state.undo()); // move
        assert_eq!(state.annotations, vec![rect]);
        assert!(state.undo()); // create
        assert!(state.annotations.is_empty());
        assert!(!state.undo());
        for _ in 0..5 { assert!(state.redo()); }
        assert!(state.annotations.is_empty());
        assert!(!state.redo());
    }

    #[test]
    fn cancelled_drag_and_click_without_movement_do_not_create_history() {
        let mut state = editor_state();
        let original = Annotation::Arrow {
            from: (20.0, 20.0), to: (90.0, 90.0), color: (1.0, 0.0, 0.0),
        };
        state.add_annotation(original.clone());
        state.set_tool(Tool::Edit);
        assert!(state.begin_annotation_drag((20.0, 20.0)));
        state.update_annotation_drag((50.0, 60.0));
        assert!(state.cancel_pending_operation());
        assert_eq!(state.annotations, vec![original.clone()]);
        assert!(state.begin_annotation_drag((20.0, 20.0)));
        state.finish_annotation_drag();
        assert!(state.undo());
        assert!(state.annotations.is_empty());
        assert!(!state.undo());
    }

    #[test]
    fn editing_text_is_undoable_and_escape_does_not_change_it() {
        let mut state = editor_state();
        let text = Annotation::Text {
            pos: (12.0, 15.0), text: "hello".into(), color: (1.0, 1.0, 1.0),
        };
        state.add_annotation(text.clone());
        state.set_tool(Tool::Edit);
        assert!(state.begin_text_edit_at((20.0, 20.0)));
        assert_eq!(state.pending_text_buffer, "hello");
        state.pending_text_buffer = "world".into();
        state.finish_text_entry();
        assert!(matches!(&state.annotations[0], Annotation::Text { text, .. } if text == "world"));
        assert!(state.undo());
        assert_eq!(state.annotations, vec![text]);
        assert!(state.redo());
        assert!(state.begin_text_edit_at((20.0, 20.0)));
        state.pending_text_buffer.clear();
        state.pending_text_pos = None;
        state.pending_text_edit = None;
        assert_eq!(state.annotations.len(), 1);
    }

    #[test]
    fn resize_handles_support_pixelation_and_arrow_endpoints() {
        let mut state = editor_state();
        state.add_annotation(Annotation::Blur { rect: (10.0, 20.0, 40.0, 30.0) });
        state.set_tool(Tool::Edit);
        assert!(state.begin_annotation_drag((10.0, 20.0)));
        state.update_annotation_drag((5.0, 8.0));
        state.finish_annotation_drag();
        assert_eq!(state.annotations[0], Annotation::Blur { rect: (5.0, 8.0, 45.0, 42.0) });
        assert!(state.undo());
        assert_eq!(state.annotations[0], Annotation::Blur { rect: (10.0, 20.0, 40.0, 30.0) });

        let color = (0.3, 0.7, 0.9);
        state.add_annotation(Annotation::Arrow { from: (10.0, 90.0), to: (90.0, 20.0), color });
        assert!(state.begin_annotation_drag((90.0, 20.0)));
        state.update_annotation_drag((100.0, 35.0));
        state.finish_annotation_drag();
        assert_eq!(state.annotations[1], Annotation::Arrow {
            from: (10.0, 90.0), to: (100.0, 35.0), color,
        });
    }

    #[test]
    fn annotation_mode_creates_a_full_monitor_editing_area() {
        let mut state = editor_state();
        assert_eq!(state.selection, None);
        state.set_tool(Tool::Edit);
        assert_eq!(state.selection, Some((0.0, 0.0, 200.0, 200.0)));
        state.selection = Some((10.0, 20.0, 30.0, 40.0));
        state.set_tool(Tool::Rectangle);
        assert_eq!(state.selection, Some((10.0, 20.0, 30.0, 40.0)));
    }

    #[test]
    fn new_annotation_invalidates_redo_history() {
        let mut state = editor_state();
        state.add_step((15.0, 15.0));
        assert!(state.undo());
        assert!(state.can_redo());
        state.add_step((25.0, 25.0));
        assert!(!state.can_redo());
        assert!(state.can_undo());
    }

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
    fn color_formats_cover_hex_rgb_hsl_and_cmyk() {
        let red = [255, 0, 0];
        assert_eq!(ColorFormat::Hex.format(red), "#FF0000");
        assert_eq!(ColorFormat::Rgb.format(red), "rgb(255, 0, 0)");
        assert_eq!(ColorFormat::Hsl.format(red), "hsl(0, 100%, 50%)");
        assert_eq!(ColorFormat::Cmyk.format(red), "cmyk(0%, 100%, 100%, 0%)");
        assert_eq!(
            ColorFormat::Cmyk.format([0, 0, 0]),
            "cmyk(0%, 0%, 0%, 100%)"
        );
    }

    #[test]
    fn deleting_a_step_renumbers_the_remaining_markers() {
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
        state.add_step((10.0, 10.0));
        state.add_step((20.0, 20.0));
        state.add_step((30.0, 30.0));
        state.selected_annotation = Some(1);

        assert!(state.delete_selected_annotation());
        let numbers: Vec<_> = state
            .annotations
            .iter()
            .filter_map(|annotation| match annotation {
                Annotation::Step { number, .. } => Some(*number),
                _ => None,
            })
            .collect();
        assert_eq!(numbers, vec![1, 2]);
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
