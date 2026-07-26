use crate::state::{GlobalRect, ToolbarButton};
use gtk::cairo::Context;

const BTN_W: f64 = 64.0;
const BTN_H: f64 = 32.0;
const GAP: f64 = 6.0;
const PAD: f64 = 8.0;

const BUTTONS: &[(&str, &str)] = &[
    ("save", "Zapisz"),
    ("copy", "Kopiuj"),
    ("rect", "▭ Rect"),
    ("arrow", "↗ Strza"),
    ("blur", "▦ Blur"),
    ("text", "T Tekst"),
    ("done", "✓ Gotowe"),
    ("cancel", "✕ Anuluj"),
];

/// Computes button hitboxes in *global logical* coordinates, anchored just
/// below the selection (or above it, if there isn't room below).
pub fn layout_toolbar(selection: GlobalRect, screen_h: f64) -> Vec<ToolbarButton> {
    let (sx, sy, _sw, sh) = selection;
    let total_w = BUTTONS.len() as f64 * (BTN_W + GAP) - GAP + 2.0 * PAD;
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
        out.push(ToolbarButton {
            id,
            label,
            rect: (x, bar_y + PAD, BTN_W, BTN_H),
        });
        x += BTN_W + GAP;
    }
    // stash the full bar background rect as an extra synthetic "background"
    // entry the caller can use for drawing; we recompute it in draw_toolbar
    let _ = total_w;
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
        cr.set_source_rgba(0.2, 0.2, 0.24, 1.0);
        rounded_rect(cr, lx, ly, b.rect.2, b.rect.3, 6.0);
        let _ = cr.fill();

        cr.set_source_rgba(0.95, 0.95, 0.95, 1.0);
        cr.select_font_face(
            "sans-serif",
            gtk::cairo::FontSlant::Normal,
            gtk::cairo::FontWeight::Normal,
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
    ("sel", "◇ Zaznacz"),
    ("rect", "▭ Rect"),
    ("arrow", "↗ Strza"),
    ("blur", "▦ Blur"),
    ("text", "T Tekst"),
];

const HANDLE_W: f64 = 22.0;

/// Layout of the palette *relative to its own anchor point* (i.e. as if the
/// anchor were (0, 0)). Call `resolve_palette` with the live anchor
/// (`AppState::palette_anchor`) to get actual global-space hitboxes -- this
/// split is what lets the palette follow the active monitor and still be
/// draggable independently.
pub fn layout_palette_buttons() -> Vec<ToolbarButton> {
    let mut out = Vec::new();
    let mut x = 0.0;
    for &(id, label) in PALETTE_BUTTONS {
        let w = if id == PALETTE_HANDLE_ID {
            HANDLE_W
        } else {
            BTN_W
        };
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
