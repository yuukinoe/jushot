use crate::state::{GlobalRect, ToolbarButton};
use gtk::cairo::Context;

const BTN_W: f64 = 64.0;
const BTN_H: f64 = 32.0;
const GAP: f64 = 6.0;
const PAD: f64 = 8.0;
const LABEL_HORIZONTAL_PAD: f64 = 22.0;
const APPROX_GLYPH_W: f64 = 7.5;
const FONT_FAMILY: &str = "DejaVu Sans";

const BUTTONS: &[(&str, &str)] = &[
    ("save", "Save"),
    ("copy", "Copy"),
    ("rect", "▭ Rect"),
    ("arrow", "↗ Arrow"),
    ("blur", "▦ Blur"),
    ("text", "T Text"),
    ("done", "✓ Ready"),
    ("cancel", "✕ Cancel"),
];

/// Computes button hitboxes in *global logical* coordinates, anchored just
/// below the selection (or above it, if there isn't room below).
pub fn layout_toolbar(selection: GlobalRect, screen_h: f64) -> Vec<ToolbarButton> {
    let (sx, sy, _sw, sh) = selection;
    let bar_h = BTN_H + 2.0 * PAD;

    let bar_x = sx;
    let mut bar_y = sy + sh + GAP;
    if bar_y + bar_h > screen_h {
        // not enough room below -> put it above the selection instead
        bar_y = (sy - GAP - bar_h).max(0.0);
    }

    let mut out = Vec::new();
    let mut x = bar_x + PAD;
    for (id, label) in BUTTONS {
        let width = button_width(id, label);
        out.push(ToolbarButton {
            id,
            label,
            rect: (x, bar_y + PAD, width, BTN_H),
        });
        x += width + GAP;
    }
    out
}

pub fn bar_background(buttons: &[ToolbarButton]) -> GlobalRect {
    if buttons.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let first = buttons.first().unwrap().rect;
    let last = buttons.last().unwrap().rect;
    let x = first.0 - PAD;
    let y = first.1 - PAD;
    let w = (last.0 + last.2) - first.0 + 2.0 * PAD;
    let h = first.3 + 2.0 * PAD;
    (x, y, w, h)
}

/// Draws the toolbar. `local` is a closure mapping global -> local widget
/// coordinates (subtracting this monitor's offset).
pub fn draw_toolbar(
    cr: &Context,
    buttons: &[ToolbarButton],
    active_id: Option<&str>,
    local: impl Fn(f64, f64) -> (f64, f64),
) {
    if buttons.is_empty() {
        return;
    }
    let bg = bar_background(buttons);
    let (bx, by) = local(bg.0, bg.1);
    cr.set_source_rgba(0.08, 0.08, 0.1, 0.92);
    rounded_rect(cr, bx, by, bg.2, bg.3, 8.0);
    let _ = cr.fill();

    for b in buttons {
        let (lx, ly) = local(b.rect.0, b.rect.1);
        let active = active_id == Some(b.id);
        if active {
            cr.set_source_rgba(0.12, 0.46, 0.82, 1.0);
        } else {
            cr.set_source_rgba(0.2, 0.2, 0.24, 1.0);
        }
        rounded_rect(cr, lx, ly, b.rect.2, b.rect.3, 6.0);
        let _ = cr.fill();

        if active {
            cr.set_source_rgba(0.55, 0.82, 1.0, 1.0);
            cr.set_line_width(2.0);
            rounded_rect(cr, lx + 1.0, ly + 1.0, b.rect.2 - 2.0, b.rect.3 - 2.0, 5.0);
            let _ = cr.stroke();
        }

        cr.set_source_rgba(0.95, 0.95, 0.95, 1.0);
        cr.select_font_face(
            FONT_FAMILY,
            gtk::cairo::FontSlant::Normal,
            if active {
                gtk::cairo::FontWeight::Bold
            } else {
                gtk::cairo::FontWeight::Normal
            },
        );
        cr.set_font_size(12.0);
        if let Ok(ext) = cr.text_extents(b.label) {
            let tx = lx + (b.rect.2 - ext.width()) / 2.0 - ext.x_bearing();
            let ty = ly + (b.rect.3 - ext.height()) / 2.0 - ext.y_bearing();
            cr.move_to(tx, ty);
            let _ = cr.show_text(b.label);
        }
    }
}

fn rounded_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        y + h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        3.0 * std::f64::consts::FRAC_PI_2,
    );
    cr.close_path();
}

/// Returns the id of the button under a global-space point, if any.
pub fn hit_test(buttons: &[ToolbarButton], gx: f64, gy: f64) -> Option<&'static str> {
    for b in buttons {
        let (x, y, w, h) = b.rect;
        if gx >= x && gx <= x + w && gy >= y && gy <= y + h {
            return Some(b.id);
        }
    }
    None
}

pub const PALETTE_HANDLE_ID: &str = "drag";

const PALETTE_BUTTONS: &[(&str, &str)] = &[
    (PALETTE_HANDLE_ID, "⋮⋮"),
    ("sel", "◇ Select"),
    ("rect", "▭ Rectangle"),
    ("arrow", "↗ Arrow"),
    ("blur", "▦ Blur"),
    ("text", "T Text"),
    ("step", "① Step"),
];

const HANDLE_W: f64 = 22.0;
const COLOR_FORMAT_BUTTONS: &[(&str, &str)] = &[
    ("hex", "HEX"),
    ("rgb", "RGB"),
    ("hsl", "HSL"),
    ("cmyk", "CMYK"),
];

fn button_width(id: &str, label: &str) -> f64 {
    if id == PALETTE_HANDLE_ID {
        HANDLE_W
    } else {
        (label.chars().count() as f64 * APPROX_GLYPH_W + LABEL_HORIZONTAL_PAD).max(BTN_W)
    }
}

pub fn palette_width() -> f64 {
    buttons_width(&layout_palette_buttons())
}

pub fn buttons_width(buttons: &[ToolbarButton]) -> f64 {
    buttons.last().map_or(0.0, |last| last.rect.0 + last.rect.2)
}

/// Layout of the palette *relative to its own anchor point* (i.e. as if the
/// anchor were (0, 0)). Call `resolve_palette` with the live anchor
/// (`AppState::palette_anchor`) to get actual global-space hitboxes -- this
/// split is what lets the palette follow the active monitor and still be
/// draggable independently.
pub fn layout_palette_buttons() -> Vec<ToolbarButton> {
    layout_buttons(PALETTE_BUTTONS)
}

pub fn layout_color_format_buttons() -> Vec<ToolbarButton> {
    layout_buttons(COLOR_FORMAT_BUTTONS)
}

fn layout_buttons(definitions: &[(&'static str, &'static str)]) -> Vec<ToolbarButton> {
    let mut out = Vec::new();
    let mut x = 0.0;
    for &(id, label) in definitions {
        let w = button_width(id, label);
        out.push(ToolbarButton {
            id,
            label,
            rect: (x, 0.0, w, BTN_H),
        });
        x += w + GAP;
    }
    out
}

/// Translates anchor-relative palette buttons into live global coordinates.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_tool_labels_receive_wider_buttons() {
        assert!(button_width("rect", "▭ Rectangle") > BTN_W);
        assert!(button_width("rect", "▭ Rectangle") > button_width("blur", "▦ Blur"));
    }

    #[test]
    fn palette_width_matches_laid_out_buttons() {
        let buttons = layout_palette_buttons();
        let last = buttons.last().unwrap();
        assert_eq!(palette_width(), last.rect.0 + last.rect.2);
    }

    #[test]
    fn color_format_buttons_include_all_supported_formats() {
        let buttons = layout_color_format_buttons();
        assert_eq!(
            buttons.iter().map(|button| button.id).collect::<Vec<_>>(),
            ["hex", "rgb", "hsl", "cmyk"]
        );
    }
}
