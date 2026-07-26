use crate::capture::monitor_pixel_rect;
use crate::state::{Annotation, AppState, Monitor};
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use image::{Rgba, RgbaImage};
use imageproc::drawing::{draw_filled_rect_mut, draw_hollow_rect_mut, draw_line_segment_mut};
use imageproc::rect::Rect;
use std::cell::RefCell;
use std::io::Cursor;
use std::process::{Command, Stdio};
use std::rc::Rc;

pub enum Action {
    Save,
    Copy,
    Both,
    Cancel,
}

/// Crops this monitor's slice out of the merged screenshot and wraps it as a
/// GTK texture, for display in that monitor's overlay window.
pub fn crop_monitor_texture(full: &RgbaImage, mon: &Monitor, origin: (f64, f64)) -> gdk::Texture {
    let (px, py, pw, ph) = monitor_pixel_rect(mon, origin);
    let cx = px.clamp(0, full.width() as i64) as u32;
    let cy = py.clamp(0, full.height() as i64) as u32;
    let cw = (pw as u32).min(full.width().saturating_sub(cx)).max(1);
    let ch = (ph as u32).min(full.height().saturating_sub(cy)).max(1);

    let sub = image::imageops::crop_imm(full, cx, cy, cw, ch).to_image();
    let bytes = glib::Bytes::from_owned(sub.into_raw());
    let texture = gdk::MemoryTexture::new(
        cw as i32,
        ch as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        (cw * 4) as usize,
    );
    texture.upcast()
}

/// Finishes the session: bakes annotations into the selected pixel region
/// and performs the requested action, then exits the process (which tears
/// down every overlay window at once).
pub fn finalize(state: &Rc<RefCell<AppState>>, action: Action) {
    if matches!(action, Action::Cancel) {
        std::process::exit(0);
    }

    let st = state.borrow();
    let Some(sel) = st.selection else {
        std::process::exit(0);
    };

    // Use the scale of whichever monitor contains the selection's top-left
    // corner. For a selection entirely within one monitor (the common case)
    // this is exact; for one spanning a scale boundary it's an approximation.
    let scale = st
        .monitors
        .iter()
        .find(|m| {
            sel.0 >= m.x as f64
                && sel.0 < m.x as f64 + m.logical_width()
                && sel.1 >= m.y as f64
                && sel.1 < m.y as f64 + m.logical_height()
        })
        .map(|m| m.scale)
        .unwrap_or(1.0);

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

    for ann in &st.annotations {
        bake_annotation(&mut cropped, ann, scale, st.pixel_origin, cx, cy);
    }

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
    std::process::exit(0);
}

fn global_to_crop(g: (f64, f64), scale: f64, origin: (f64, f64), cx: u32, cy: u32) -> (i32, i32) {
    let x = (g.0 * scale - origin.0).round() as i64 - cx as i64;
    let y = (g.1 * scale - origin.1).round() as i64 - cy as i64;
    (x as i32, y as i32)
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
        notify(&format!("Zapisano: {}", path.display()));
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
    notify("Skopiowano zrzut do schowka");
}

fn notify(msg: &str) {
    let _ = Command::new("notify-send")
        .args(["Zrzut ekranu", msg])
        .spawn();
}
