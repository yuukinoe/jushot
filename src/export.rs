use crate::capture::monitor_pixel_rect;
use crate::state::{Annotation, AppState, Monitor};
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use image::{Rgba, RgbaImage};
use imageproc::drawing::{
    draw_filled_circle_mut, draw_filled_rect_mut, draw_hollow_rect_mut, draw_line_segment_mut,
};
use imageproc::rect::Rect;
use std::cell::RefCell;
use std::io::Cursor;
use std::process::{Command, Stdio};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Save,
    Copy,
    Both,
    Cancel,
}

/// Crops this monitor's slice out of the merged screenshot and wraps it as a
/// GTK texture, for display in that monitor's overlay window.
pub struct MonitorTextureData {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

pub fn crop_monitor_texture_data(
    full: &RgbaImage,
    mon: &Monitor,
    origin: (f64, f64),
    canvas_scale: f64,
) -> MonitorTextureData {
    let (px, py, pw, ph) = monitor_pixel_rect(mon, origin, canvas_scale);
    let cx = px.clamp(0, full.width() as i64) as u32;
    let cy = py.clamp(0, full.height() as i64) as u32;
    let cw = (pw as u32).min(full.width().saturating_sub(cx)).max(1);
    let ch = (ph as u32).min(full.height().saturating_sub(cy)).max(1);

    let sub = image::imageops::crop_imm(full, cx, cy, cw, ch).to_image();
    MonitorTextureData {
        width: cw,
        height: ch,
        pixels: sub.into_raw(),
    }
}

pub fn texture_from_monitor_data(data: MonitorTextureData) -> gdk::Texture {
    let bytes = glib::Bytes::from_owned(data.pixels);
    let texture = gdk::MemoryTexture::new(
        data.width as i32,
        data.height as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        (data.width * 4) as usize,
    );
    texture.upcast()
}

/// Finishes the session, performs the requested action and returns the
/// resident process to its warm idle state.
pub fn finalize(state: &Rc<RefCell<AppState>>, action: Action) {
    if matches!(action, Action::Cancel) {
        crate::finish_session(state);
        return;
    }

    let st = state.borrow();
    let Some(sel) = st.selection else {
        drop(st);
        crate::finish_session(state);
        return;
    };

    let scale = st.pixel_scale;

    let full_w = st.full_image.width() as i64;
    let full_h = st.full_image.height() as i64;

    let px = (sel.0 * scale - st.pixel_origin.0).round() as i64;
    let py = (sel.1 * scale - st.pixel_origin.1).round() as i64;
    let pw = ((sel.2 * scale).round() as i64).max(1);
    let ph = ((sel.3 * scale).round() as i64).max(1);

    let cx = px.clamp(0, full_w - 1) as u32;
    let cy = py.clamp(0, full_h - 1) as u32;
    let cw = (pw as u32).min((full_w - cx as i64).max(1) as u32);
    let ch = (ph as u32).min((full_h - cy as i64).max(1) as u32);

    let mut cropped = image::imageops::crop_imm(&st.full_image, cx, cy, cw, ch).to_image();

    bake_annotations_cairo(
        &mut cropped,
        &st.annotations,
        scale,
        st.pixel_origin,
        cx,
        cy,
    );

    let action = effective_action(action, st.save_enabled);

    match action {
        Action::Save => save_file(&cropped),
        Action::Copy => copy_clipboard(&cropped),
        Action::Both => {
            save_file(&cropped);
            copy_clipboard(&cropped);
        }
        Action::Cancel => {}
    }

    drop(st);
    crate::finish_session(state);
}

fn effective_action(action: Action, save_enabled: bool) -> Action {
    if !save_enabled && matches!(action, Action::Save | Action::Both) {
        Action::Copy
    } else {
        action
    }
}

pub fn finalize_color_pick(state: &Rc<RefCell<AppState>>, point: (f64, f64)) {
    let color = state.borrow().formatted_color_at(point);
    if let Some(color) = color {
        copy_text(&color);
        notify(&format!("Copied color: {color}"));
    } else {
        eprintln!("warning: color picker point is outside the captured image");
    }
    crate::finish_session(state);
}

fn global_to_crop(g: (f64, f64), scale: f64, origin: (f64, f64), cx: u32, cy: u32) -> (i32, i32) {
    let x = (g.0 * scale - origin.0).round() as i64 - cx as i64;
    let y = (g.1 * scale - origin.1).round() as i64 - cy as i64;
    (x as i32, y as i32)
}

fn bake_annotations_cairo(
    img: &mut RgbaImage,
    annotations: &[Annotation],
    scale: f64,
    origin: (f64, f64),
    cx: u32,
    cy: u32,
) {
    // Pixelation modifies the captured pixels. Draw it before the vector
    // annotations so it cannot rasterize text or arrow edges placed on top.
    for ann in annotations {
        if let Annotation::Blur { rect } = ann {
            let (x, y) = global_to_crop((rect.0, rect.1), scale, origin, cx, cy);
            let w = ((rect.2 * scale).round() as i32).max(1);
            let h = ((rect.3 * scale).round() as i32).max(1);
            pixelate_region(img, x, y, w, h, 14);
        }
    }

    let Ok(mut surface) = gtk::cairo::ImageSurface::create(
        gtk::cairo::Format::ARgb32,
        img.width() as i32,
        img.height() as i32,
    ) else {
        eprintln!("warning: failed to create Cairo export surface");
        return;
    };
    let stride = surface.stride() as usize;
    {
        let Ok(mut data) = surface.data() else {
            eprintln!("warning: failed to access Cairo export surface");
            return;
        };
        for y in 0..img.height() as usize {
            for x in 0..img.width() as usize {
                let [r, g, b, a] = img.get_pixel(x as u32, y as u32).0;
                let premultiply = |channel: u8| ((channel as u16 * a as u16 + 127) / 255) as u8;
                let offset = y * stride + x * 4;
                #[cfg(target_endian = "little")]
                data[offset..offset + 4].copy_from_slice(&[
                    premultiply(b),
                    premultiply(g),
                    premultiply(r),
                    a,
                ]);
                #[cfg(target_endian = "big")]
                data[offset..offset + 4].copy_from_slice(&[
                    a,
                    premultiply(r),
                    premultiply(g),
                    premultiply(b),
                ]);
            }
        }
    }
    surface.mark_dirty();

    let Ok(cr) = gtk::cairo::Context::new(&surface) else {
        eprintln!("warning: failed to create Cairo export context");
        return;
    };
    cr.scale(scale, scale);
    let crop_global_x = (origin.0 + cx as f64) / scale;
    let crop_global_y = (origin.1 + cy as f64) / scale;
    let to_local = |x: f64, y: f64| (x - crop_global_x, y - crop_global_y);
    for ann in annotations {
        if !matches!(ann, Annotation::Blur { .. }) {
            crate::overlay::draw_annotation(&cr, ann, &to_local);
        }
    }
    drop(cr);
    surface.flush();

    if let Ok(data) = surface.data() {
        for y in 0..img.height() as usize {
            for x in 0..img.width() as usize {
                let offset = y * stride + x * 4;
                #[cfg(target_endian = "little")]
                let (r, g, b, a) = (
                    data[offset + 2],
                    data[offset + 1],
                    data[offset],
                    data[offset + 3],
                );
                #[cfg(target_endian = "big")]
                let (r, g, b, a) = (
                    data[offset + 1],
                    data[offset + 2],
                    data[offset + 3],
                    data[offset],
                );
                let unpremultiply = |channel: u8| {
                    if a == 0 {
                        0
                    } else {
                        ((channel as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8
                    }
                };
                img.put_pixel(
                    x as u32,
                    y as u32,
                    Rgba([unpremultiply(r), unpremultiply(g), unpremultiply(b), a]),
                );
            }
        }
    };
}

fn to_rgba8(c: (f64, f64, f64)) -> Rgba<u8> {
    Rgba([
        (c.0 * 255.0) as u8,
        (c.1 * 255.0) as u8,
        (c.2 * 255.0) as u8,
        255,
    ])
}

fn bake_annotation(
    img: &mut RgbaImage,
    ann: &Annotation,
    scale: f64,
    origin: (f64, f64),
    cx: u32,
    cy: u32,
) {
    match ann {
        Annotation::Rectangle { rect, color } => {
            let (x, y) = global_to_crop((rect.0, rect.1), scale, origin, cx, cy);
            let w = ((rect.2 * scale).round() as i32).max(1);
            let h = ((rect.3 * scale).round() as i32).max(1);
            let r = Rect::at(x, y).of_size(w as u32, h as u32);
            draw_hollow_rect_mut(img, r, to_rgba8(*color));
        }
        Annotation::Arrow { from, to, color } => {
            let (fx, fy) = global_to_crop(*from, scale, origin, cx, cy);
            let (tx, ty) = global_to_crop(*to, scale, origin, cx, cy);
            let col = to_rgba8(*color);
            draw_line_segment_mut(img, (fx as f32, fy as f32), (tx as f32, ty as f32), col);
            let angle = ((ty - fy) as f32).atan2((tx - fx) as f32);
            let head = 16.0_f32;
            for sign in [-1.0_f32, 1.0] {
                let a = angle + std::f32::consts::PI + sign * 0.5;
                draw_line_segment_mut(
                    img,
                    (tx as f32, ty as f32),
                    (tx as f32 + head * a.cos(), ty as f32 + head * a.sin()),
                    col,
                );
            }
        }
        Annotation::Blur { rect } => {
            let (x, y) = global_to_crop((rect.0, rect.1), scale, origin, cx, cy);
            let w = ((rect.2 * scale).round() as i32).max(1);
            let h = ((rect.3 * scale).round() as i32).max(1);
            pixelate_region(img, x, y, w, h, 14);
        }
        Annotation::Text { pos, text, color } => {
            draw_text_best_effort(img, *pos, text, *color, scale, origin, cx, cy);
        }
        Annotation::Step { pos, number, color } => {
            draw_step(img, *pos, *number, *color, scale, origin, cx, cy)
        }
    }
}

fn draw_step(
    img: &mut RgbaImage,
    pos: (f64, f64),
    number: usize,
    color: (f64, f64, f64),
    scale: f64,
    origin: (f64, f64),
    cx: u32,
    cy: u32,
) {
    let (x, y) = global_to_crop(pos, scale, origin, cx, cy);
    let radius = (18.0 * scale).round().max(1.0) as i32;
    let outline = (2.0 * scale).round().max(1.0) as i32;
    draw_filled_circle_mut(img, (x, y), radius + outline, Rgba([255; 4]));
    draw_filled_circle_mut(img, (x, y), radius, to_rgba8(color));

    let label = number.to_string();
    let columns = label.len() as i32 * 6 - 1;
    let unit = ((radius * 3 / 2) / columns.max(1)).max(1);
    let glyph_width = columns * unit;
    let glyph_height = 7 * unit;
    let left = x - glyph_width / 2;
    let top = y - glyph_height / 2;
    for (digit_index, digit) in label.bytes().enumerate() {
        let pattern = digit_pattern(digit);
        for row in 0..7 {
            for col in 0..5 {
                if pattern[row] & (1 << (4 - col)) != 0 {
                    draw_filled_rect_mut(
                        img,
                        Rect::at(
                            left + (digit_index as i32 * 6 + col as i32) * unit,
                            top + row as i32 * unit,
                        )
                        .of_size(unit as u32, unit as u32),
                        Rgba([255; 4]),
                    );
                }
            }
        }
    }
}

fn digit_pattern(digit: u8) -> [u8; 7] {
    match digit {
        b'0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        b'1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        b'2' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
        b'3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        b'4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        b'5' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110,
        ],
        b'6' => [
            0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        b'7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        b'8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        b'9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
        ],
        _ => [0; 7],
    }
}

/// Simple box-average pixelation, applied directly onto the final buffer.
fn pixelate_region(img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, block: i32) {
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(iw);
    let y1 = (y + h).min(ih);
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let mut by = y0;
    while by < y1 {
        let mut bx = x0;
        let bh = block.min(y1 - by);
        while bx < x1 {
            let bw = block.min(x1 - bx);
            let mut sum = [0u64; 4];
            let mut n = 0u64;
            for yy in by..by + bh {
                for xx in bx..bx + bw {
                    let p = img.get_pixel(xx as u32, yy as u32).0;
                    for c in 0..4 {
                        sum[c] += p[c] as u64;
                    }
                    n += 1;
                }
            }
            if n > 0 {
                let avg = Rgba([
                    (sum[0] / n) as u8,
                    (sum[1] / n) as u8,
                    (sum[2] / n) as u8,
                    255,
                ]);
                let r = Rect::at(bx, by).of_size(bw as u32, bh as u32);
                draw_filled_rect_mut(img, r, avg);
            }
            bx += block;
        }
        by += block;
    }
}

fn draw_text_best_effort(
    img: &mut RgbaImage,
    pos: (f64, f64),
    text: &str,
    color: (f64, f64, f64),
    scale: f64,
    origin: (f64, f64),
    cx: u32,
    cy: u32,
) {
    use ab_glyph::{FontRef, PxScale};
    use imageproc::drawing::draw_text_mut;

    const FONT_CANDIDATES: &[&str] = &[
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
    ];

    let Some(font_bytes) = FONT_CANDIDATES.iter().find_map(|p| std::fs::read(p).ok()) else {
        eprintln!("warning: no DejaVu Sans Bold font found, skipping text annotation '{text}'");
        return;
    };
    let Ok(font) = FontRef::try_from_slice(&font_bytes) else {
        return;
    };

    let (x, y) = global_to_crop(pos, scale, origin, cx, cy);
    let px_scale = PxScale::from((24.0 * scale) as f32);
    draw_text_mut(img, to_rgba8(color), x, y, px_scale, &font, text);
}

fn screenshot_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let dir = std::path::Path::new(&home).join("Pictures/Screenshots");
    let _ = std::fs::create_dir_all(&dir);
    let ts = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    dir.join(format!("{ts}.png"))
}

fn save_file(img: &RgbaImage) {
    let path = screenshot_path();
    if let Err(e) = img.save(&path) {
        eprintln!("failed to save screenshot to {path:?}: {e}");
    } else {
        eprintln!("saved: {}", path.display());
        notify(&format!("Saved: {}", path.display()));
    }
}

fn copy_clipboard(img: &RgbaImage) {
    let mut buf = Cursor::new(Vec::new());
    if let Err(e) =
        image::DynamicImage::ImageRgba8(img.clone()).write_to(&mut buf, image::ImageFormat::Png)
    {
        eprintln!("failed to encode PNG for clipboard: {e}");
        return;
    }

    let Ok(mut child) = Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(Stdio::piped())
        .spawn()
    else {
        eprintln!("failed to spawn wl-copy -- is wl-clipboard installed?");
        return;
    };

    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        let _ = stdin.write_all(&buf.into_inner());
    }
    // wl-copy forks and detaches internally to keep serving the clipboard,
    // so we don't need to wait() on it here.
    notify("Copied to clipboard");
}

fn copy_text(text: &str) {
    let Ok(mut child) = Command::new("wl-copy")
        .args(["--type", "text/plain;charset=utf-8"])
        .stdin(Stdio::piped())
        .spawn()
    else {
        eprintln!("failed to spawn wl-copy -- is wl-clipboard installed?");
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        if let Err(error) = stdin.write_all(text.as_bytes()) {
            eprintln!("failed to copy color to clipboard: {error}");
        }
    }
}

fn notify(msg: &str) {
    let _ = Command::new("notify-send").args(["jushot", msg]).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cairo_export_preserves_pixels_and_renders_preview_annotations() {
        let background = Rgba([21, 42, 63, 255]);
        let mut image = RgbaImage::from_pixel(160, 100, background);
        let annotations = vec![
            Annotation::Arrow {
                from: (10.0, 70.0),
                to: (80.0, 70.0),
                color: (1.0, 0.0, 0.0),
            },
            Annotation::Text {
                pos: (8.0, 8.0),
                text: "Test".into(),
                color: (1.0, 0.0, 0.0),
            },
            Annotation::Step {
                pos: (125.0, 55.0),
                number: 1,
                color: (1.0, 0.0, 0.0),
            },
        ];

        bake_annotations_cairo(&mut image, &annotations, 1.0, (0.0, 0.0), 0, 0);

        assert_eq!(*image.get_pixel(159, 99), background);
        let red_pixels = image
            .pixels()
            .filter(|pixel| pixel[0] > 180 && pixel[1] < 100 && pixel[2] < 100)
            .count();
        let white_pixels = image
            .pixels()
            .filter(|pixel| pixel[0] > 220 && pixel[1] > 220 && pixel[2] > 220)
            .count();
        assert!(red_pixels > 200);
        assert!(white_pixels > 20);
    }

    #[test]
    fn no_save_turns_file_actions_into_clipboard_only() {
        assert_eq!(effective_action(Action::Both, false), Action::Copy);
        assert_eq!(effective_action(Action::Save, false), Action::Copy);
        assert_eq!(effective_action(Action::Both, true), Action::Both);
        assert_eq!(effective_action(Action::Copy, false), Action::Copy);
    }
}
