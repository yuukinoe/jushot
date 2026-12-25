//! A small any-color picker drawn on the overlay: a saturation/brightness
//! square for the current hue and a hue strip below it. It opens below the
//! toolbar's picker button and is drawn with Cairo like the rest of the bar.
use crate::state::GlobalRect;
use gtk::cairo::{Context, LinearGradient};

const PAD: f64 = 10.0;
const SQUARE_W: f64 = 220.0;
const SQUARE_H: f64 = 140.0;
const HUE_GAP: f64 = 10.0;
const HUE_H: f64 = 16.0;
pub const PANEL_W: f64 = SQUARE_W + 2.0 * PAD;
pub const PANEL_H: f64 = SQUARE_H + HUE_GAP + HUE_H + 2.0 * PAD;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part { Square, Hue }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picker {
    /// 0..1, red at 0.
    pub hue: f64,
    pub saturation: f64,
    pub value: f64,
    pub dragging: Option<Part>,
}

impl Picker {
    pub fn from_rgb(rgb: (f64, f64, f64)) -> Self {
        let (hue, saturation, value) = rgb_to_hsv(rgb);
        Self { hue, saturation, value, dragging: None }
    }

    pub fn rgb(&self) -> (f64, f64, f64) {
        hsv_to_rgb(self.hue, self.saturation, self.value)
    }

    /// Which part of a panel at `origin` the point is over, if any.
    pub fn part_at(origin: (f64, f64), point: (f64, f64)) -> Option<Part> {
        let (x, y) = (point.0 - origin.0, point.1 - origin.1);
        let inside = |(rx, ry, rw, rh): GlobalRect| x >= rx && x <= rx + rw && y >= ry && y <= ry + rh;
        // A few pixels of slack make the edges and the extremes easy to hit.
        let (sx, sy, sw, sh) = square_rect();
        let (hx, hy, hw, hh) = hue_rect();
        if inside((sx - 4.0, sy - 4.0, sw + 8.0, sh + 8.0)) { Some(Part::Square) }
        else if inside((hx - 4.0, hy - 4.0, hw + 8.0, hh + 8.0)) { Some(Part::Hue) }
        else { None }
    }

    /// Move the given part's marker to the point; points outside clamp to the edge.
    pub fn drag_to(&mut self, part: Part, origin: (f64, f64), point: (f64, f64)) {
        let (x, y) = (point.0 - origin.0, point.1 - origin.1);
        match part {
            Part::Square => {
                let (sx, sy, sw, sh) = square_rect();
                self.saturation = ((x - sx) / sw).clamp(0.0, 1.0);
                self.value = 1.0 - ((y - sy) / sh).clamp(0.0, 1.0);
            }
            Part::Hue => {
                let (hx, _, hw, _) = hue_rect();
                self.hue = ((x - hx) / hw).clamp(0.0, 1.0);
            }
        }
    }
}

fn square_rect() -> GlobalRect { (PAD, PAD, SQUARE_W, SQUARE_H) }
fn hue_rect() -> GlobalRect { (PAD, PAD + SQUARE_H + HUE_GAP, SQUARE_W, HUE_H) }

pub fn contains(origin: (f64, f64), point: (f64, f64)) -> bool {
    point.0 >= origin.0 && point.0 <= origin.0 + PANEL_W && point.1 >= origin.1 && point.1 <= origin.1 + PANEL_H
}

pub fn hsv_to_rgb(hue: f64, saturation: f64, value: f64) -> (f64, f64, f64) {
    let h = (hue.rem_euclid(1.0)) * 6.0;
    let c = value * saturation;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = value - c;
    ((r + m).clamp(0.0, 1.0), (g + m).clamp(0.0, 1.0), (b + m).clamp(0.0, 1.0))
}

pub fn rgb_to_hsv((r, g, b): (f64, f64, f64)) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let hue = if delta <= f64::EPSILON {
        0.0
    } else if max == r {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / delta + 2.0) / 6.0
    } else {
        ((r - g) / delta + 4.0) / 6.0
    };
    let saturation = if max <= f64::EPSILON { 0.0 } else { delta / max };
    (hue, saturation, max)
}

/// `origin` is already in the surface's local coordinates.
pub fn draw(cr: &Context, picker: &Picker, origin: (f64, f64)) {
    let (ox, oy) = origin;
    let _ = cr.save();
    // Same elevated dark card as the toolbar.
    rounded(cr, ox, oy + 4.0, PANEL_W, PANEL_H, 11.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.27);
    let _ = cr.fill();
    rounded(cr, ox, oy, PANEL_W, PANEL_H, 11.0);
    cr.set_source_rgba(0.075, 0.082, 0.095, 0.97);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.48, 0.51, 0.56, 0.30);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let (sx, sy, sw, sh) = square_rect();
    let (sx, sy) = (ox + sx, oy + sy);
    let (r, g, b) = hsv_to_rgb(picker.hue, 1.0, 1.0);
    cr.rectangle(sx, sy, sw, sh);
    cr.set_source_rgb(r, g, b);
    let _ = cr.fill();
    let white = LinearGradient::new(sx, 0.0, sx + sw, 0.0);
    white.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 1.0);
    white.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    cr.rectangle(sx, sy, sw, sh);
    let _ = cr.set_source(&white);
    let _ = cr.fill();
    let black = LinearGradient::new(0.0, sy, 0.0, sy + sh);
    black.add_color_stop_rgba(0.0, 0.0, 0.0, 0.0, 0.0);
    black.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, 1.0);
    cr.rectangle(sx, sy, sw, sh);
    let _ = cr.set_source(&black);
    let _ = cr.fill();
    ring(cr, sx + picker.saturation * sw, sy + (1.0 - picker.value) * sh, picker.rgb());

    let (hx, hy, hw, hh) = hue_rect();
    let (hx, hy) = (ox + hx, oy + hy);
    let rainbow = LinearGradient::new(hx, 0.0, hx + hw, 0.0);
    for i in 0..=6 {
        let (r, g, b) = hsv_to_rgb(i as f64 / 6.0, 1.0, 1.0);
        rainbow.add_color_stop_rgb(i as f64 / 6.0, r, g, b);
    }
    rounded(cr, hx, hy, hw, hh, 4.0);
    let _ = cr.set_source(&rainbow);
    let _ = cr.fill();
    ring(cr, hx + picker.hue * hw, hy + hh / 2.0, hsv_to_rgb(picker.hue, 1.0, 1.0));
    let _ = cr.restore();
}

fn ring(cr: &Context, x: f64, y: f64, fill: (f64, f64, f64)) {
    cr.arc(x, y, 7.0, 0.0, std::f64::consts::TAU);
    cr.set_source_rgb(fill.0, fill.1, fill.2);
    let _ = cr.fill_preserve();
    cr.set_line_width(2.5);
    cr.set_source_rgb(1.0, 1.0, 1.0);
    let _ = cr.stroke_preserve();
    cr.set_line_width(1.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.6);
    let _ = cr.stroke();
}

fn rounded(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: (f64, f64, f64), b: (f64, f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9 && (a.2 - b.2).abs() < 1e-9
    }

    #[test]
    fn hsv_round_trips_every_palette_color() {
        for rgb in [crate::toolbar::DEFAULT_COLOR, (1.0, 0.75, 0.35), (0.31, 0.80, 0.59), (0.35, 0.66, 0.98), (1.0, 1.0, 1.0), (0.98, 0.72, 0.78), (0.0, 0.0, 0.0)] {
            let (h, s, v) = rgb_to_hsv(rgb);
            assert!(close(hsv_to_rgb(h, s, v), rgb), "{rgb:?}");
        }
        assert!(close(hsv_to_rgb(0.0, 1.0, 1.0), (1.0, 0.0, 0.0)));
        assert!(close(hsv_to_rgb(1.0 / 3.0, 1.0, 1.0), (0.0, 1.0, 0.0)));
        assert!(close(hsv_to_rgb(0.5, 0.0, 0.25), (0.25, 0.25, 0.25)));
    }

    #[test]
    fn dragging_maps_corners_and_clamps_outside_points() {
        let origin = (100.0, 50.0);
        let mut picker = Picker::from_rgb((1.0, 0.0, 0.0));
        let (sx, sy, sw, _) = square_rect();
        let top_right = (origin.0 + sx + sw, origin.1 + sy);
        assert_eq!(Picker::part_at(origin, top_right), Some(Part::Square));
        picker.drag_to(Part::Square, origin, top_right);
        assert!(close(picker.rgb(), (1.0, 0.0, 0.0)));
        picker.drag_to(Part::Square, origin, (0.0, 10_000.0));
        assert!(close(picker.rgb(), (0.0, 0.0, 0.0)), "bottom-left clamps to black");
        picker.drag_to(Part::Square, origin, (origin.0 + sx, origin.1 + sy));
        assert!(close(picker.rgb(), (1.0, 1.0, 1.0)), "top-left is white");

        let (hx, hy, hw, hh) = hue_rect();
        let mid_hue = (origin.0 + hx + hw / 2.0, origin.1 + hy + hh / 2.0);
        assert_eq!(Picker::part_at(origin, mid_hue), Some(Part::Hue));
        picker.drag_to(Part::Square, origin, top_right);
        picker.drag_to(Part::Hue, origin, mid_hue);
        assert!(close(picker.rgb(), (0.0, 1.0, 1.0)), "middle of the hue strip is cyan");
        assert_eq!(Picker::part_at(origin, (origin.0 + 1.0, origin.1 + PANEL_H - 1.0)), None);
        assert!(contains(origin, (origin.0 + 1.0, origin.1 + PANEL_H - 1.0)));
        assert!(!contains(origin, (origin.0 - 1.0, origin.1)));
    }
}
