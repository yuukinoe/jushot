//! Shared geometry and vector rendering for the on-screen controls.
//! Icons are Cairo paths, not font glyphs: their appearance does not depend
//! on the user's icon theme, emoji font, or display scale.
use crate::state::{GlobalRect, OutputMode, ToolbarButton};
use gtk::cairo::{Context, FontSlant, FontWeight, LineCap, LineJoin};

const HEIGHT: f64 = 34.0;
const GAP: f64 = 2.0;
const PAD: f64 = 7.0;
const ICON_BUTTON: f64 = 32.0;
const COLOR_BUTTON: f64 = 22.0;
const HANDLE_BUTTON: f64 = 22.0;
const ACTION_BUTTON: f64 = 32.0;
const FONT: &str = "DejaVu Sans";
pub const PALETTE_HANDLE_ID: &str = "drag";

/// Annotation colors in the same order as the keyboard shortcuts 1–6.
/// These are intentionally legible on both dark and light screenshots.
pub const ANNOTATION_COLORS: [(f64, f64, f64); 6] = [
    (0.97, 0.30, 0.34), // coral red
    (1.00, 0.75, 0.35), // amber
    (0.31, 0.80, 0.59), // green
    (0.35, 0.66, 0.98), // blue
    (0.75, 0.57, 0.96), // violet
    (1.00, 1.00, 1.00), // white
];

/// One task per control. Less frequent tools appear only when requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarMenu { Drawing, Effects, Colors, More, Recording }

const PALETTE_BUTTONS: &[(&str, &str)] = &[
    (PALETTE_HANDLE_ID, "Move toolbar"),
    ("sel", "Drag to select; Shift+click selects a window (P)"),
    ("edit", "Select and edit annotations (E)"),
    ("draw", "Drawing tools"),
    ("color-menu", "Annotation color"),
    ("video", "Screen recording (V)"),
    // The CLI chooses default output; only optional alternative actions appear.
    ("more", "Other capture actions"),
    ("cancel", "Close (Esc)"),
];

const RECORDING_BUTTONS: &[(&str, &str)] = &[
    (PALETTE_HANDLE_ID, "Move toolbar"),
    ("photo", "Back to screenshot"),
    ("audio", "Audio source"),
    ("rec-settings", "Recording settings"),
    ("rec-start", "Start recording (Enter)"),
    ("cancel", "Close (Esc)"),
];

const DRAWING_BUTTONS: &[(&str, &str)] = &[
    ("rect", "Rectangle (R)"),
    ("arrow", "Arrow (Z)"),
    ("text", "Text (T)"),
    ("step", "Numbered step (S)"),
    ("effects", "Pixelation / Gaussian blur"),
    ("redact", "Permanent redaction (G)"),
];

const EFFECT_BUTTONS: &[(&str, &str)] = &[
    ("blur", "Pixelate (U)"),
    ("gaussian", "Gaussian blur (B)"),
];

const COLOR_BUTTONS: &[(&str, &str)] = &[
    ("color-1", "Red (1)"), ("color-2", "Amber (2)"),
    ("color-3", "Green (3)"), ("color-4", "Blue (4)"),
    ("color-5", "Violet (5)"), ("color-6", "White (6)"),
];

const MORE_BUTTONS: &[(&str, &str)] = &[
    ("refine", "Adjust crop (X)"),
    ("ocr", "Copy text (O)"),
    ("pin", "Pin crop or select a region to pin (Ctrl+P)"),
];

const RECORDING_OPTIONS_BUTTONS: &[(&str, &str)] = &[
    ("rec-fps", "Frames per second (F)"),
    ("rec-codec", "Video codec (C)"),
    ("rec-encoder", "Encoder (G)"),
    ("rec-delay", "Countdown (D)"),
    ("rec-indicator", "On-screen indicator (I)"),
];

const COLOR_FORMAT_BUTTONS: &[(&str, &str)] = &[
    ("hex", "HEX"),
    ("rgb", "RGB"),
    ("hsl", "HSL"),
    ("cmyk", "CMYK"),
];

fn button_width(id: &str) -> f64 {
    match id {
        PALETTE_HANDLE_ID => HANDLE_BUTTON,
        "cancel" => ACTION_BUTTON,
        "rec-start" => 40.0,
        "color-menu" => 30.0,
        "rec-fps" => 38.0,
        "audio" => 44.0,
        "rec-encoder" => 48.0,
        "rec-codec" => 48.0,
        "rec-delay" => 38.0,
        "hex" | "rgb" | "hsl" => 53.0,
        "cmyk" => 67.0,
        id if id.starts_with("color-") => COLOR_BUTTON,
        _ => ICON_BUTTON,
    }
}

fn layout_buttons(definitions: &[(&'static str, &'static str)]) -> Vec<ToolbarButton> {
    let mut buttons = Vec::with_capacity(definitions.len());
    let mut x = 0.0;
    for &(id, label) in definitions {
        // Separation is whitespace, not another noisy button.
        if matches!(id, "video" | "save" | "copy" | "more" | "cancel" | "rec-start") {
            x += 10.0;
        }
        let width = button_width(id);
        buttons.push(ToolbarButton {
            id,
            label,
            rect: (x, 0.0, width, HEIGHT),
        });
        x += width + GAP;
    }
    buttons
}

pub fn layout_palette_buttons(output_mode: OutputMode) -> Vec<ToolbarButton> {
    let mut definitions = PALETTE_BUTTONS.to_vec();
    if let Some(id) = output_mode.override_action() {
        let position = definitions.iter().position(|(id, _)| *id == "more").expect("main toolbar has More");
        let label = if id == "copy" { "Copy instead of saving" } else { "Save instead of copying" };
        definitions.insert(position, (id, label));
    }
    layout_buttons(&definitions)
}

pub fn layout_recording_buttons() -> Vec<ToolbarButton> {
    layout_buttons(RECORDING_BUTTONS)
}

pub fn layout_submenu_buttons(menu: ToolbarMenu) -> Vec<ToolbarButton> {
    let definitions = match menu {
        ToolbarMenu::Drawing => DRAWING_BUTTONS,
        ToolbarMenu::Effects => EFFECT_BUTTONS,
        ToolbarMenu::Colors => COLOR_BUTTONS,
        ToolbarMenu::More => MORE_BUTTONS,
        ToolbarMenu::Recording => RECORDING_OPTIONS_BUTTONS,
    };
    layout_buttons(definitions)
}

pub fn layout_color_format_buttons() -> Vec<ToolbarButton> {
    layout_buttons(COLOR_FORMAT_BUTTONS)
}

pub fn buttons_width(buttons: &[ToolbarButton]) -> f64 {
    buttons.last().map_or(0.0, |b| b.rect.0 + b.rect.2)
}

pub fn resolve_palette(buttons: &[ToolbarButton], anchor: (f64, f64)) -> Vec<ToolbarButton> {
    buttons
        .iter()
        .map(|b| ToolbarButton {
            id: b.id,
            label: b.label,
            rect: (b.rect.0 + anchor.0, b.rect.1 + anchor.1, b.rect.2, b.rect.3),
        })
        .collect()
}

pub fn bar_background(buttons: &[ToolbarButton]) -> GlobalRect {
    let (Some(first), Some(last)) = (buttons.first(), buttons.last()) else {
        return (0.0, 0.0, 0.0, 0.0);
    };
    (
        first.rect.0 - PAD,
        first.rect.1 - PAD,
        last.rect.0 + last.rect.2 - first.rect.0 + 2.0 * PAD,
        HEIGHT + 2.0 * PAD,
    )
}

/// Used to prevent a click on the toolbar's padding or separators from
/// accidentally starting a screenshot selection or drawing annotation.
pub fn hit_test_chrome(buttons: &[ToolbarButton], x: f64, y: f64) -> bool {
    let (bx, by, bw, bh) = bar_background(buttons);
    bw > 0.0 && x >= bx && x <= bx + bw && y >= by && y <= by + bh
}

pub fn hit_test(buttons: &[ToolbarButton], x: f64, y: f64) -> Option<&'static str> {
    buttons.iter().find_map(|button| {
        let (bx, by, bw, bh) = button.rect;
        (x >= bx && x <= bx + bw && y >= by && y <= by + bh).then_some(button.id)
    })
}

pub fn color_index(id: &str) -> Option<usize> {
    match id {
        "color-1" => Some(0),
        "color-2" => Some(1),
        "color-3" => Some(2),
        "color-4" => Some(3),
        "color-5" => Some(4),
        "color-6" => Some(5),
        _ => None,
    }
}

pub fn draw_toolbar(
    cr: &Context,
    buttons: &[ToolbarButton],
    active_id: Option<&str>,
    hovered_id: Option<&str>,
    current_color: Option<(f64, f64, f64)>,
    _history_enabled: (bool, bool),
    local: impl Fn(f64, f64) -> (f64, f64),
    recording: Option<&crate::recording::RecordingSettings>,
) {
    if buttons.is_empty() {
        return;
    }
    let bg = bar_background(buttons);
    let (bx, by) = local(bg.0, bg.1);
    let _ = cr.save();
    // Soft elevation and a quiet 1px outline, rather than a grid of boxes.
    rounded_rect(cr, bx, by + 4.0, bg.2, bg.3, 11.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.27);
    let _ = cr.fill();
    rounded_rect(cr, bx, by, bg.2, bg.3, 11.0);
    cr.set_source_rgba(0.075, 0.082, 0.095, 0.97);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.48, 0.51, 0.56, 0.30);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Hairline dividers between tools, colors and the close action.
    for boundary in ["video", "save", "copy", "more", "rec-start", "cancel"] {
        if let Some(button) = buttons.iter().find(|b| b.id == boundary) {
            let (x, y) = local(button.rect.0 - 9.0, button.rect.1);
            cr.set_source_rgba(0.67, 0.71, 0.76, 0.19);
            cr.set_line_width(1.0);
            cr.move_to(x + 0.5, y + 9.0);
            cr.line_to(x + 0.5, y + HEIGHT - 9.0);
            let _ = cr.stroke();
        }
    }

    for button in buttons {
        let (x, y) = local(button.rect.0, button.rect.1);
        let active = active_id == Some(button.id)
            || recording.is_some_and(|c| match button.id {
                "audio" => c.audio != crate::recording::AudioMode::Off,
                "rec-indicator" => c.show_indicator,
                "rec-fps" => c.fps == 60,
                _ => false,
            });
        let enabled = true;
        let hovered = enabled && hovered_id == Some(button.id);
        if button.id == PALETTE_HANDLE_ID {
            grip(cr, x + button.rect.2 / 2.0, y + HEIGHT / 2.0, hovered);
            continue;
        }
        if button.id == "color-menu" {
            draw_swatch(cr, x, y, button.rect.2, current_color.unwrap_or(ANNOTATION_COLORS[0]),
                if active {current_color} else {None}, hovered);
            continue;
        }
        if let Some(index) = color_index(button.id) {
            draw_swatch(cr, x, y, button.rect.2, ANNOTATION_COLORS[index], current_color, hovered);
            continue;
        }
        if active || hovered {
            rounded_rect(cr, x + 1.0, y + 1.0, button.rect.2 - 2.0, HEIGHT - 2.0, 7.0);
            if active {
                cr.set_source_rgba(0.24, 0.33, 0.37, 0.94);
            } else if button.id == "cancel" {
                cr.set_source_rgba(0.47, 0.25, 0.26, 0.45);
            } else {
                cr.set_source_rgba(0.34, 0.38, 0.43, 0.38);
            }
            let _ = cr.fill();
        }
        if active {
            // Tiny underline communicates selection even on desaturated displays.
            cr.set_source_rgb(0.69, 0.88, 0.85);
            rounded_rect(cr, x + button.rect.2 / 2.0 - 6.0, y + HEIGHT - 3.0, 12.0, 2.0, 1.0);
            let _ = cr.fill();
        }
        let rec_text = recording.and_then(|cfg| match button.id {
            "audio" => Some(match cfg.audio { crate::recording::AudioMode::Off => "Off", crate::recording::AudioMode::Microphone => "Mic", crate::recording::AudioMode::Desktop => "Sys", crate::recording::AudioMode::Mixed => "Mix" }.to_owned()),
            "rec-fps" => Some(cfg.fps.to_string()),
            "rec-encoder" => Some(cfg.encoder.label().to_owned()),
            "rec-codec" => Some(cfg.codec.label().to_owned()),
            "rec-delay" => Some(format!("{}s", cfg.countdown)),
            _ => None,
        });
        if is_format(button.id) || rec_text.is_some() {
            cr.set_source_rgba(
                if active { 0.93 } else { 0.77 },
                if active { 0.98 } else { 0.80 },
                if active { 0.97 } else { 0.85 },
                1.0,
            );
            draw_centered_text(cr, rec_text.as_deref().unwrap_or(button.label), x, y, button.rect.2, HEIGHT, 11.0, active);
        } else {
            if !enabled {
                cr.set_source_rgb(0.38, 0.42, 0.46);
            } else if active {
                cr.set_source_rgb(0.91, 0.98, 0.97);
            } else if button.id == "rec-start" {
                cr.set_source_rgb(0.99, if hovered { 0.48 } else { 0.37 }, 0.40);
            } else if button.id == "cancel" && hovered {
                cr.set_source_rgb(1.0, 0.72, 0.72);
            } else if hovered {
                cr.set_source_rgb(0.96, 0.97, 0.99);
            } else {
                cr.set_source_rgb(0.76, 0.79, 0.84);
            }
            let _ = cr.save();
            cr.translate(x + button.rect.2 / 2.0, y + HEIGHT / 2.0);
            draw_icon(cr, button.id);
            let _ = cr.restore();
        }
    }

    if let Some(hovered) = hovered_id {
        if let Some(button) = buttons.iter().find(|b| b.id == hovered) {
            let (button_x, _) = local(button.rect.0, button.rect.1);
            let description = match recording {
                Some(cfg) => match hovered {
                    "audio" => format!("Audio: {}", cfg.audio.label()),
                    "rec-fps" => format!("Frame rate: {} fps", cfg.fps),
                    "rec-encoder" => format!("Encoder: {}", cfg.encoder.label()),
                    "rec-codec" => format!("Video codec: {}", cfg.codec.label()),
                    "rec-delay" => format!("Countdown: {} seconds", cfg.countdown),
                    "rec-indicator" => format!("On-screen control: {} (can be captured)", if cfg.show_indicator { "on" } else { "off" }),
                    _ => button.label.to_owned(),
                },
                None => button.label.to_owned(),
            };
            let label = match shortcut(hovered) {
                Some(shortcut) => format!("{}  ·  {}", description, shortcut),
                None => description,
            };
            draw_tooltip(cr, &label, button_x + button.rect.2 / 2.0, by + bg.3 + 8.0, bx, bg.2);
        }
    }
    let _ = cr.restore();
}

fn is_format(id: &str) -> bool {
    matches!(id, "hex" | "rgb" | "hsl" | "cmyk")
}

fn shortcut(id: &str) -> Option<&'static str> {
    match id {
        "sel" => Some("P"),
        "draw" => Some("Choose tool"),
        "photo" => Some("Back"),
        "rec-settings" => Some("Options"),
        "refine" => Some("X"),
        "edit" => Some("E"),
        "rect" => Some("R"),
        "arrow" => Some("Z"),
        "effects" => Some("Choose effect"),
        "blur" => Some("U"),
        "gaussian" => Some("B"),
        "text" => Some("T"),
        "step" => Some("S"),
        "color-1" => Some("1"),
        "color-2" => Some("2"),
        "color-3" => Some("3"),
        "color-4" => Some("4"),
        "color-5" => Some("5"),
        "color-6" => Some("6"),
        "cancel" => Some("Esc"),
        "video" => Some("V"),
        "rec-start" => Some("Enter"),
        "pin" => Some("Ctrl+P"),
        "audio" => Some("A"),
        "rec-fps" => Some("F"),
        "rec-encoder" => Some("G"),
        "rec-codec" => Some("C"),
        "rec-delay" => Some("D"),
        "rec-indicator" => Some("I"),
        "hex" => Some("1"),
        "rgb" => Some("2"),
        "hsl" => Some("3"),
        "cmyk" => Some("4"),
        _ => None,
    }
}

fn draw_tooltip(cr: &Context, text: &str, cx: f64, y: f64, toolbar_x: f64, toolbar_width: f64) {
    cr.select_font_face(FONT, FontSlant::Normal, FontWeight::Normal);
    cr.set_font_size(11.0);
    if let Ok(ext) = cr.text_extents(text) {
        let width = ext.width() + 22.0;
        let x = (cx - width / 2.0).clamp(toolbar_x, (toolbar_x + toolbar_width - width).max(toolbar_x));
        rounded_rect(cr, x, y, width, 28.0, 7.0);
        cr.set_source_rgba(0.09, 0.10, 0.12, 0.96);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.7, 0.74, 0.8, 0.25);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
        cr.set_source_rgb(0.90, 0.92, 0.95);
        cr.move_to(x + (width - ext.width()) / 2.0 - ext.x_bearing(), y + 14.0 - (ext.height() / 2.0 + ext.y_bearing()));
        let _ = cr.show_text(text);
    }
}

fn draw_centered_text(cr: &Context, text: &str, x: f64, y: f64, w: f64, h: f64, font_size: f64, bold: bool) {
    cr.select_font_face(FONT, FontSlant::Normal, if bold { FontWeight::Bold } else { FontWeight::Normal });
    cr.set_font_size(font_size);
    if let Ok(ext) = cr.text_extents(text) {
        cr.move_to(x + (w - ext.width()) / 2.0 - ext.x_bearing(), y + (h - ext.height()) / 2.0 - ext.y_bearing());
        let _ = cr.show_text(text);
    }
}

fn grip(cr: &Context, cx: f64, cy: f64, hover: bool) {
    cr.set_source_rgba(0.74, 0.79, 0.84, if hover { 0.94 } else { 0.50 });
    for row in -1..=1 {
        for col in 0..=1 {
            cr.arc(cx - 3.0 + col as f64 * 6.0, cy + row as f64 * 5.0, 1.2, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }
    }
}

fn draw_swatch(
    cr: &Context, x: f64, y: f64, width: f64,
    rgb: (f64, f64, f64), current: Option<(f64, f64, f64)>, hovered: bool,
) {
    let cx = x + width / 2.0;
    let cy = y + HEIGHT / 2.0;
    let active = current.is_some_and(|current| {
        (current.0 - rgb.0).abs() < 0.001 &&
        (current.1 - rgb.1).abs() < 0.001 &&
        (current.2 - rgb.2).abs() < 0.001
    });
    if active || hovered {
        cr.set_source_rgba(0.89, 0.94, 0.96, if active { 0.92 } else { 0.48 });
        cr.set_line_width(if active { 1.7 } else { 1.0 });
        cr.arc(cx, cy, 11.4, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
    }
    cr.arc(cx, cy, 7.7, 0.0, std::f64::consts::TAU);
    cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.3);
    cr.set_line_width(0.8);
    let _ = cr.stroke();
}

/// Simple 20x20 stroke icons in local coordinates centered at (0, 0).
fn draw_icon(cr: &Context, id: &str) {
    cr.set_line_width(1.8);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);
    match id {
        "more" => {
            for x in [-6.0, 0.0, 6.0] {
                cr.arc(x, 0.0, 1.5, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
            }
        }
        "effects" => {
            for (x, y) in [(-8.0,-8.0), (0.0,-8.0), (-8.0,0.0), (0.0,0.0)] {
                cr.rectangle(x,y,6.0,6.0);
            }
            let _ = cr.stroke();
            cr.move_to(4.0, -2.0); cr.line_to(7.0, 1.0); cr.line_to(4.0, 4.0);
            let _ = cr.stroke();
        }
        "draw" => {
            // Clean pencil over a short baseline. Unlike the old abstract
            // nib this reads as a drawing tool at 20x20 or on HiDPI.
            cr.move_to(-7.5, 6.5);
            cr.line_to(-5.2, 0.8);
            cr.line_to(4.1, -8.0);
            cr.line_to(7.8, -4.4);
            cr.line_to(-1.5, 4.5);
            cr.close_path();
            let _ = cr.stroke();
            cr.move_to(-5.2, 0.8);
            cr.line_to(-1.5, 4.5);
            cr.move_to(2.5, -6.5);
            cr.line_to(6.0, -3.0);
            cr.move_to(-8.0, 9.0);
            cr.line_to(5.0, 9.0);
            let _ = cr.stroke();
        }
        "photo" => {
            // Back to capture, not an exit: chevron and a crop frame.
            cr.move_to(-7.5, 0.0); cr.line_to(-1.5, -6.0);
            cr.move_to(-7.5, 0.0); cr.line_to(-1.5, 6.0);
            cr.move_to(-6.0, 0.0); cr.line_to(7.0, 0.0);
            let _ = cr.stroke();
        }
        "rec-settings" => {
            for (yy, dx) in [(-6.0,-2.0),(0.0,4.0),(6.0,-3.0)] {
                cr.move_to(-8.0, yy); cr.line_to(8.0, yy); let _ = cr.stroke();
                cr.arc(dx, yy, 2.4, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
            }
        }
        "copy" => {
            rounded_rect(cr, -7.0,-4.0,11.0,12.0,1.6); let _ = cr.stroke();
            cr.move_to(-3.0,-7.5); cr.line_to(7.0,-7.5); cr.line_to(7.0,4.0);
            let _ = cr.stroke();
        }
        "save" => {
            cr.move_to(0.0,-8.0); cr.line_to(0.0,3.0);
            cr.move_to(-4.5,-1.0); cr.line_to(0.0,3.5); cr.line_to(4.5,-1.0);
            cr.move_to(-8.0,5.0); cr.line_to(-8.0,8.0);
            cr.line_to(8.0,8.0); cr.line_to(8.0,5.0);
            let _ = cr.stroke();
        }
        "sel" => {
            // Selection corners: open edges make this distinct from rectangle.
            for (x, y, dx, dy) in [(-8.0,-7.0,1.0,1.0), (8.0,-7.0,-1.0,1.0), (-8.0,7.0,1.0,-1.0), (8.0,7.0,-1.0,-1.0)] {
                cr.move_to(x + dx * 5.0, y); cr.line_to(x,y); cr.line_to(x,y + dy * 5.0);
            }
            let _ = cr.stroke();
        }
        "refine" => {
            // Four corner handles around a small crop, no text glyphs.
            cr.rectangle(-5.0,-4.0,10.0,8.0);
            let _=cr.stroke();
            for (x,y) in [(-7.5,-6.5),(5.5,-6.5),(-7.5,4.5),(5.5,4.5)] {
                cr.rectangle(x,y,2.0,2.0);
                let _=cr.fill();
            }
        }
        "edit" => {
            // Precise cursor arrow, deliberately different from region corners.
            cr.move_to(-6.5, -9.0); cr.line_to(7.5, 2.5);
            cr.line_to(1.0, 3.5); cr.line_to(-2.0, 9.0);
            cr.close_path(); let _ = cr.stroke();
        }
        "rect" => {
            rounded_rect(cr, -8.0, -6.0, 16.0, 12.0, 1.5);
            let _ = cr.stroke();
        }
        "arrow" => {
            cr.move_to(-7.0, 7.0); cr.line_to(7.0, -7.0);
            cr.move_to(-0.5, -7.0); cr.line_to(7.0, -7.0); cr.line_to(7.0, 0.5);
            let _ = cr.stroke();
        }
        "blur" => {
            // Tiled pixels inside a 2x2 checker rather than a font hatch.
            for (x, y, size) in [(-8.0,-8.0,6.0), (0.0,-8.0,6.0), (-8.0,0.0,6.0), (0.0,0.0,6.0)] {
                cr.rectangle(x,y,size,size);
            }
            let _ = cr.stroke();
            cr.rectangle(-7.0,-7.0,4.0,4.0);
            cr.rectangle(1.0,1.0,4.0,4.0);
            let _ = cr.fill();
        }
        "redact" => {
            // Opaque black fill in an outlined region.
            rounded_rect(cr, -8.0, -6.0, 16.0, 12.0, 1.0);
            let _ = cr.stroke();
            cr.rectangle(-5.0, -3.0, 10.0, 6.0);
            let _ = cr.fill();
        }
        "ocr" => {
            // A compact text-scan glyph, independent of system fonts.
            for (x, dx) in [(-8.0, 1.0), (8.0, -1.0)] {
                cr.move_to(x + dx * 4.0, -7.0); cr.line_to(x, -7.0); cr.line_to(x, -2.0);
                cr.move_to(x, 2.0); cr.line_to(x, 7.0); cr.line_to(x + dx * 4.0, 7.0);
            }
            cr.move_to(-4.0,-3.0); cr.line_to(4.0,-3.0);
            cr.move_to(0.0,-3.0); cr.line_to(0.0,4.0);
            cr.move_to(-3.0,4.0); cr.line_to(3.0,4.0);
            let _ = cr.stroke();
        }
        "gaussian" => {
            // Three concentric arcs distinguish soft blur from block pixelation.
            for radius in [3.0,5.5,8.0] {
                cr.arc(0.0,0.0,radius,0.35,2.7);
                let _=cr.stroke();
            }
        }
        "text" => {
            cr.move_to(-7.0, -7.0); cr.line_to(7.0, -7.0);
            cr.move_to(0.0,-7.0); cr.line_to(0.0,7.0);
            cr.move_to(-3.5,7.0); cr.line_to(3.5,7.0);
            let _ = cr.stroke();
        }
        "step" => {
            cr.arc(0.0,0.0,8.0,0.0,std::f64::consts::TAU);
            let _ = cr.stroke();
            cr.set_line_width(1.7);
            cr.move_to(-2.0,-2.5); cr.line_to(0.5,-4.0); cr.line_to(0.5,4.5);
            let _ = cr.stroke();
        }
        "pin" => {
            // Paper pinned at its upper-right corner.
            cr.rectangle(-7.0, -6.0, 13.0, 12.0);
            let _ = cr.stroke();
            cr.arc(5.5,-5.5,2.0,0.0,std::f64::consts::TAU);
            let _ = cr.fill();
        }
        "video" => {
            // Viewfinder frame with a small record dot.
            rounded_rect(cr, -8.0, -6.0, 16.0, 12.0, 2.0);
            let _ = cr.stroke();
            cr.arc(0.0, 0.0, 3.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }
        "audio" => {
            cr.move_to(-8.0, -3.0); cr.line_to(-4.0, -3.0);
            cr.line_to(0.0, -7.0); cr.line_to(0.0, 7.0);
            cr.line_to(-4.0, 3.0); cr.line_to(-8.0, 3.0);
            cr.close_path(); let _ = cr.stroke();
            cr.arc(1.0, 0.0, 5.0, -std::f64::consts::FRAC_PI_3, std::f64::consts::FRAC_PI_3);
            let _ = cr.stroke();
        }
        "rec-indicator" => {
            rounded_rect(cr, -8.0, -5.0, 16.0, 10.0, 5.0);
            let _ = cr.stroke();
            cr.arc(0.0, 0.0, 2.7, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
        }
        "rec-start" => {
            cr.arc(0.0, 0.0, 7.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }
        "cancel" => {
            cr.move_to(-5.5,-5.5); cr.line_to(5.5,5.5);
            cr.move_to(5.5,-5.5); cr.line_to(-5.5,5.5);
            let _ = cr.stroke();
        }
        _ => {}
    }
}

fn rounded_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_is_compact_and_hitboxes_do_not_overlap() {
        let buttons = layout_palette_buttons(OutputMode::Both);
        assert!(buttons_width(&buttons) < 420.0);
        for pair in buttons.windows(2) {
            assert!(pair[0].rect.0 + pair[0].rect.2 < pair[1].rect.0);
        }
        assert_eq!(hit_test(&buttons, 10.0, 15.0), Some(PALETTE_HANDLE_ID));
    }

    #[test]
    fn gaps_belong_to_the_toolbar_not_the_screenshot() {
        let buttons = layout_palette_buttons(OutputMode::Both);
        let left = &buttons[0];
        let right = &buttons[1];
        let gap_x = (left.rect.0 + left.rect.2 + right.rect.0) / 2.0;
        assert_eq!(hit_test(&buttons, gap_x, 10.0), None);
        assert!(hit_test_chrome(&buttons, gap_x, 10.0));
        assert!(!hit_test_chrome(&buttons, -100.0, 10.0));
    }

    #[test]
    fn swatch_ids_are_explicit_and_stable() {
        for i in 1..=6 {
            assert_eq!(color_index(&format!("color-{i}")), Some(i - 1));
        }
        assert_eq!(color_index("color-7"), None);
    }

    #[test]
    fn primary_palette_shows_actions_not_every_tool() {
        let base: Vec<_> = layout_palette_buttons(OutputMode::Both).iter().map(|b| b.id).collect();
        assert_eq!(base, ["drag", "sel", "edit", "draw", "color-menu", "video", "more", "cancel"]);
        assert!(!base.contains(&"redact"));
        assert!(!base.contains(&"copy"));
        assert!(!base.contains(&"save"));
        assert!(!base.contains(&"done"));
        assert!(!base.contains(&"output-mode"));
        assert!(!base.contains(&"undo"));
        assert!(!base.contains(&"redo"));
        assert!(!base.contains(&"rec-encoder"));

        let save_mode: Vec<_> = layout_palette_buttons(OutputMode::Save).iter().map(|b| b.id).collect();
        assert!(save_mode.contains(&"copy"));
        assert!(!save_mode.contains(&"save"));
        let clipboard_mode: Vec<_> = layout_palette_buttons(OutputMode::Clipboard).iter().map(|b| b.id).collect();
        assert!(clipboard_mode.contains(&"save"));
        assert!(!clipboard_mode.contains(&"copy"));
        for mode in [OutputMode::Save, OutputMode::Clipboard, OutputMode::Both] {
            let buttons = layout_palette_buttons(mode);
            for pair in buttons.windows(2) {
                assert!(pair[0].rect.0 + pair[0].rect.2 < pair[1].rect.0);
            }
        }
    }

    #[test]
    fn advanced_controls_remain_reachable_without_overlap() {
        for menu in [ToolbarMenu::Drawing, ToolbarMenu::Effects, ToolbarMenu::Colors, ToolbarMenu::More, ToolbarMenu::Recording] {
            let buttons = layout_submenu_buttons(menu);
            assert!(!buttons.is_empty());
            assert!(buttons_width(&buttons) < 330.0);
            for pair in buttons.windows(2) {
                assert!(pair[0].rect.0 + pair[0].rect.2 < pair[1].rect.0);
            }
        }
        let tools = layout_submenu_buttons(ToolbarMenu::Drawing);
        assert!(tools.iter().any(|button| button.id == "redact"));
        assert!(tools.iter().any(|button| button.id == "effects"));
        assert!(!tools.iter().any(|button| button.id == "gaussian"));
        assert!(layout_submenu_buttons(ToolbarMenu::Effects).iter().any(|b| b.id == "gaussian"));
        let actions = layout_submenu_buttons(ToolbarMenu::More);
        let recording = layout_submenu_buttons(ToolbarMenu::Recording);
        assert!(recording.iter().any(|button| button.id == "rec-encoder"));
    }

    #[test]
    fn recording_controls_are_separate_from_annotation_controls() {
        let buttons = layout_recording_buttons();
        assert_eq!(buttons.iter().map(|b| b.id).collect::<Vec<_>>(), ["drag", "photo", "audio", "rec-settings", "rec-start", "cancel"]);
        assert!(buttons_width(&buttons) < 250.0);
    }

    #[test]
    fn color_formats_are_preserved() {
        let buttons = layout_color_format_buttons();
        assert_eq!(buttons.iter().map(|b| b.id).collect::<Vec<_>>(), ["hex", "rgb", "hsl", "cmyk"]);
    }
}
