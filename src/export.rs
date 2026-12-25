use crate::capture::monitor_pixel_rect;
use crate::state::{Annotation, AppState, Monitor, OutputMode};
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use image::{Rgba, RgbaImage};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Use the output policy from the CLI.
    Default,
    /// Explicit one-shot override, independent of the CLI mode.
    Save,
    Copy,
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

    // The GTK MemoryTexture needs tightly packed RGBA. Copy full rows from
    // the merged canvas instead of constructing an intermediate ImageBuffer.
    let stride = full.width() as usize * 4;
    let row_bytes = cw as usize * 4;
    let mut pixels = vec![0u8; row_bytes * ch as usize];
    for (row, target) in pixels.chunks_exact_mut(row_bytes).enumerate() {
        let start = (cy as usize + row) * stride + cx as usize * 4;
        target.copy_from_slice(&full.as_raw()[start..start + row_bytes]);
    }
    MonitorTextureData { width: cw, height: ch, pixels }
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
    let Some(cropped) = render_selection(&st) else {
        drop(st);
        crate::finish_session(state);
        return;
    };

    if let Some(program) = st.open_with.as_deref() {
        open_in_program(&cropped, program);
        drop(st);
        crate::finish_session(state);
        return;
    }

    match action {
        Action::Save => save_file(&cropped),
        Action::Copy => copy_clipboard(&cropped),
        Action::Default => match st.output_mode {
            OutputMode::Save => save_file(&cropped),
            OutputMode::Clipboard => copy_clipboard(&cropped),
            OutputMode::Both => {
                save_file(&cropped);
                copy_clipboard(&cropped);
            }
        },
        Action::Cancel => unreachable!("cancellation handled above"),
    }

    drop(st);
    crate::finish_session(state);
}

/// Render the exact selection that will be exported, including opaque
/// redactions applied last. Also used by OCR to avoid exposing concealed text.
pub(crate) fn render_selection(st: &AppState) -> Option<RgbaImage> {
    let sel = st.selection?;
    if st.full_image.width() == 0 || st.full_image.height() == 0 { return None; }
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
        &mut cropped, &st.full_image, &st.annotations,
        scale, st.pixel_origin, cx, cy,
    );
    Some(cropped)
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

pub(crate) fn bake_annotations_cairo(
    img: &mut RgbaImage,
    full_image: &RgbaImage,
    annotations: &[Annotation],
    scale: f64,
    origin: (f64, f64),
    cx: u32,
    cy: u32,
) {
    // Image effects run before vector annotations. Redaction is deliberately
    // performed LAST, after Cairo rendering, so neither Gaussian smoothing
    // nor overlapping annotations can restore or mask source information.
    for ann in annotations {
        if let Some((rect, kind)) = crate::effects::effect_spec(ann) {
            if kind == crate::effects::Kind::Redact { continue; }
            let region = crate::effects::global_pixel_rect(rect, scale, origin);
            if let Some((px,py,patch)) = crate::effects::preview_patch(full_image, region, kind) {
                // Same patch and same layering as the live Cairo preview.
                for ty in 0..patch.height() {
                    for tx in 0..patch.width() {
                        let dest_x = px as i64 + tx as i64 - cx as i64;
                        let dest_y = py as i64 + ty as i64 - cy as i64;
                        if dest_x >= 0 && dest_y >= 0 && dest_x < img.width() as i64 && dest_y < img.height() as i64 {
                            img.put_pixel(dest_x as u32,dest_y as u32,*patch.get_pixel(tx,ty));
                        }
                    }
                }
            }
        }
    }

    // Screen copies paste original screenshot pixels above effects and below
    // vector shapes, matching the live overlay.
    for ann in annotations {
        let Annotation::ScreenCopy { rect, source } = ann else { continue };
        let Some(pixels) = crate::effects::crop_global(full_image, *source, scale, origin) else { continue };
        let (dx, dy, dw, dh) = crate::effects::global_pixel_rect(*rect, scale, origin);
        if dw <= 0 || dh <= 0 { continue; }
        let pasted = if (dw as u32, dh as u32) == pixels.dimensions() {
            pixels
        } else {
            image::imageops::resize(&pixels, dw as u32, dh as u32, image::imageops::FilterType::Triangle)
        };
        for (tx, ty, pixel) in pasted.enumerate_pixels() {
            let dest_x = dx as i64 + tx as i64 - cx as i64;
            let dest_y = dy as i64 + ty as i64 - cy as i64;
            if dest_x >= 0 && dest_y >= 0 && dest_x < img.width() as i64 && dest_y < img.height() as i64 {
                img.put_pixel(dest_x as u32, dest_y as u32, *pixel);
            }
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
        if crate::effects::effect_spec(ann).is_none() {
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

    // Security invariant: black out redacted pixels as the final export step.
    // The original full capture never gets saved by the OCR/redaction path.
    for ann in annotations {
        if let Annotation::Redact { rect } = ann {
            let region = crate::effects::global_pixel_rect(*rect, scale, origin);
            let local = (region.0 - cx as i32, region.1 - cy as i32, region.2, region.3);
            crate::effects::apply(img, local, crate::effects::Kind::Redact);
        }
    }
}

fn screenshot_path() -> std::path::PathBuf {
    let dir = crate::platform::screenshots_dir().unwrap_or_else(std::env::temp_dir);
    let _ = std::fs::create_dir_all(&dir);
    let ts = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let base = dir.join(format!("Jushot_{ts}.png"));
    if !base.exists() { return base; }
    for n in 1..1000 {
        let candidate = dir.join(format!("Jushot_{ts}-{n}.png"));
        if !candidate.exists() { return candidate; }
    }
    dir.join(format!("Jushot_{ts}-{}.png", std::process::id()))
}

fn write_file(img: &RgbaImage) -> std::io::Result<std::path::PathBuf> {
    // Encode to a private temp file in the destination directory. Never leave
    // a partial PNG in capture history or overwrite a concurrent screenshot.
    let path = screenshot_path();
    (|| -> std::io::Result<std::path::PathBuf> {
        let folder = path.parent().expect("screenshot path includes folder");
        std::fs::create_dir_all(folder)?;
        let temp = tempfile::Builder::new()
            .prefix(".jushot-save-").suffix(".png").tempfile_in(folder)?;
        img.save_with_format(temp.path(), image::ImageFormat::Png)
            .map_err(std::io::Error::other)?;
        temp.as_file().sync_all()?;
        let mut temp = temp;
        for _ in 0..1000 {
            let candidate = screenshot_path();
            match temp.persist_noclobber(&candidate) {
                Ok(_) => return Ok(candidate),
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    temp = error.file;
                }
                Err(error) => return Err(error.error),
            }
        }
        Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists,
            "no available screenshot filename"))
    })()
}

fn save_file(img: &RgbaImage) {
    match write_file(img) {
        Ok(path) => {
            eprintln!("saved: {}", path.display());
            notify(&format!("Saved: {}", path.display()));
        }
        Err(error) => {
            eprintln!("jushot: could not save screenshot: {error}");
            notify("Screenshot could not be saved; check disk permissions or free space");
        },
    }
}

/// Save a PNG before starting an image program; never use a shell or split
/// user input into shell arguments. The caller passes one executable name/path.
/// A failed viewer launch leaves the saved screenshot available for recovery.
fn open_in_program(img: &RgbaImage, program: &str) {
    match write_file(img) {
        Ok(path) => {
            eprintln!("saved: {}", path.display());
            match crate::platform::spawn_with_file(program, &path) {
                Ok(mut child) => {
                    // Don't accumulate zombies in the long-running resident.
                    std::thread::spawn(move || { let _ = child.wait(); });
                    notify(&format!("Opened with {program}: {}", path.display()));
                }
                Err(error) => {
                    eprintln!("jushot: cannot open {} with {}: {error}", path.display(), program);
                    notify(&format!("Screenshot saved, but could not start {program}"));
                }
            }
        }
        Err(error) => {
            eprintln!("jushot: cannot save screenshot for image viewer: {error}");
            notify("Could not save screenshot for image viewer");
        }
    }
}

/// Export the already-composited Wayland image for every connected monitor,
/// without creating fullscreen overlays that could be captured accidentally.
pub fn export_all_monitors(img: &RgbaImage, mode: OutputMode, open_with: Option<&str>) {
    if let Some(program) = open_with {
        open_in_program(img, program);
        return;
    }
    match mode {
        OutputMode::Save => save_file(img),
        OutputMode::Clipboard => copy_clipboard(img),
        OutputMode::Both => {
            save_file(img);
            copy_clipboard(img);
        }
    }
}

/// Reap wl-copy's short-lived launcher. The clipboard-owning child remains
/// detached by wl-copy itself, so the resident Jushot does not collect zombies.
#[cfg(target_os = "linux")]
fn send_clipboard(data: &[u8], mime: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("wl-copy")
        .args(["--type", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let result = match child.stdin.take() {
        Some(mut stdin) => stdin.write_all(data),
        None => Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe,
            "wl-copy did not accept standard input")),
    };
    if let Err(error) = result {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(std::io::Error::other(format!("wl-copy exited with {status}")));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn copy_clipboard(img: &RgbaImage) {
    // PNG encoding is expensive for large screenshots. Keep the GTK overlay
    // responsive while handing the clipboard to wl-copy.
    let image = img.clone();
    std::thread::spawn(move || {
        let mut buf = std::io::Cursor::new(Vec::new());
        let result = image::DynamicImage::ImageRgba8(image)
            .write_to(&mut buf, image::ImageFormat::Png);
        match result {
            Ok(()) => match send_clipboard(&buf.into_inner(), "image/png") {
                Ok(()) => notify("Copied to clipboard"),
                Err(error) => {
                    eprintln!("jushot: image clipboard failed: {error}");
                    notify("Image clipboard failed; check wl-clipboard");
                },
            },
            Err(error) => eprintln!("jushot: clipboard PNG encoding failed: {error}"),
        }
    });
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn copy_clipboard(img: &RgbaImage) {
    let image = img.clone();
    std::thread::spawn(move || {
        let data = arboard::ImageData {
            width: image.width() as usize, height: image.height() as usize,
            bytes: image.into_raw().into(),
        };
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_image(data)) {
            Ok(()) => notify("Copied to clipboard"),
            Err(error) => {
                eprintln!("jushot: image clipboard failed: {error}");
                notify("Could not copy the image to the clipboard");
            }
        }
    });
}

pub(crate) fn copy_text(text: &str) {
    // OCR and color-picker text use the persistent resident GTK clipboard,
    // without spawning wl-copy or any other external command.
    if let Some(display) = gtk::gdk::Display::default() {
        display.clipboard().set_text(text);
        notify("Text copied to clipboard");
    } else {
        eprintln!("jushot: no display for text clipboard");
    }
}

pub(crate) fn notify(msg: &str) {
    crate::platform::notify(msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_stays_opaque_over_blur_and_overlapping_text() {
        let mut img = RgbaImage::from_fn(30,30,|x,y| Rgba([x as u8,y as u8,177,255]));
        let annotations = vec![
            Annotation::Redact { rect: (8.0, 8.0, 12.0, 12.0) },
            Annotation::Gaussian { rect: (3.0, 3.0, 25.0, 25.0) },
            Annotation::Text { pos: (8.0, 8.0), text: "SECRET".into(), color: (1.0,1.0,1.0) },
        ];
        let original = img.clone();
        bake_annotations_cairo(&mut img, &original, &annotations, 1.0, (0.0,0.0), 0, 0);
        for y in 8..20 {for x in 8..20 {
            assert_eq!(img.get_pixel(x,y).0, [0,0,0,255]);
        }}
    }

    #[test]
    fn screen_copy_pastes_source_pixels_and_freehand_is_drawn() {
        let mut img = RgbaImage::from_fn(40, 40, |x, y| {
            if x < 10 && y < 10 { Rgba([200, 10, 10, 255]) } else { Rgba([0, 0, 255, 255]) }
        });
        let original = img.clone();
        let annotations = vec![
            Annotation::ScreenCopy { rect: (20.0, 20.0, 10.0, 10.0), source: (0.0, 0.0, 10.0, 10.0) },
            Annotation::Freehand { points: vec![(2.0, 35.0), (18.0, 35.0)], color: (0.0, 1.0, 0.0) },
        ];
        bake_annotations_cairo(&mut img, &original, &annotations, 1.0, (0.0, 0.0), 0, 0);
        assert_eq!(img.get_pixel(25, 25).0, [200, 10, 10, 255]);
        assert_eq!(img.get_pixel(5, 5).0, [200, 10, 10, 255], "source stays in place");
        assert_eq!(img.get_pixel(35, 15).0, [0, 0, 255, 255]);
        let stroke = img.get_pixel(10, 35).0;
        assert!(stroke[1] > 200 && stroke[2] < 50, "freehand stroke rendered: {stroke:?}");
    }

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

        let original = image.clone();
        bake_annotations_cairo(&mut image, &original, &annotations, 1.0, (0.0, 0.0), 0, 0);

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
    fn output_modes_have_distinct_and_complete_destinations() {
        use OutputMode::*;
        assert_ne!(Save, Clipboard);
        assert_ne!(Clipboard, Both);
        assert_ne!(Both, Save);
        assert_eq!(Save.override_action(), Some("copy"));
        assert_eq!(Clipboard.override_action(), Some("save"));
        assert_eq!(Both.override_action(), None);
    }

}
