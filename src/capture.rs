use crate::state::Monitor;
use anyhow::{bail, Context, Result};
use image::RgbaImage;
use libwayshot::reexport::Transform;
use libwayshot::WayshotConnection;
use std::sync::mpsc;
use std::sync::{OnceLock, RwLock};
use std::thread;
use std::time::Duration;

const WAYSHOT_TIMEOUT: Duration = Duration::from_secs(5);

struct CaptureRequest {
    monitors: Vec<Monitor>,
    reply: mpsc::SyncSender<Result<RgbaImage>>,
}

static CAPTURE_SERVICE: OnceLock<mpsc::Sender<CaptureRequest>> = OnceLock::new();
static RESIDENT_MONITORS: OnceLock<RwLock<Vec<Monitor>>> = OnceLock::new();

/// Reads the monitor layout directly from Wayland.
pub fn get_monitors() -> Result<Vec<Monitor>> {
    let connection = WayshotConnection::new().context("failed to query outputs through Wayland")?;
    crate::profiling::mark("monitor Wayland connection created");
    Ok(monitors_from_connection(&connection))
}

fn monitors_from_connection(connection: &WayshotConnection) -> Vec<Monitor> {
    connection
        .get_all_outputs()
        .iter()
        .map(|output| {
            let physical = output.physical_size();
            let logical = output.logical_size();
            let position = output.logical_position();
            let transform = transform_number(output.transform);
            let rotated = matches!(transform, 1 | 3 | 5 | 7);
            let scale = if rotated {
                physical.width as f64 / logical.height.max(1) as f64
            } else {
                physical.width as f64 / logical.width.max(1) as f64
            };

            Monitor {
                name: output.name.clone(),
                x: position.x,
                y: position.y,
                width: physical.width as i32,
                height: physical.height as i32,
                scale,
                transform,
            }
        })
        .collect()
}

pub fn start_resident_capture_service() -> Result<()> {
    if CAPTURE_SERVICE.get().is_some() {
        return Ok(());
    }

    let (request_sender, request_receiver) = mpsc::channel::<CaptureRequest>();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let connection = match WayshotConnection::new()
            .context("failed to initialize resident Wayland capture")
        {
            Ok(connection) => connection,
            Err(error) => {
                let _ = ready_sender.send(Err(error));
                return;
            }
        };
        let monitors = monitors_from_connection(&connection);
        if ready_sender.send(Ok(monitors)).is_err() {
            return;
        }

        while let Ok(request) = request_receiver.recv() {
            let result = capture_with_connection(&connection, &request.monitors);
            let _ = request.reply.send(result);
        }
    });

    let monitors = ready_receiver
        .recv_timeout(WAYSHOT_TIMEOUT)
        .context("resident capture service initialization timed out")??;
    RESIDENT_MONITORS
        .set(RwLock::new(monitors))
        .map_err(|_| anyhow::anyhow!("resident monitor cache was already initialized"))?;
    CAPTURE_SERVICE
        .set(request_sender)
        .map_err(|_| anyhow::anyhow!("resident capture service was already initialized"))?;
    Ok(())
}

pub fn resident_monitors() -> Option<Vec<Monitor>> {
    RESIDENT_MONITORS.get()?.read().ok().map(|layout| layout.clone())
}

/// Compare output geometry, including scale and rotation. A change must
/// invalidate the cached canvas positions even if the output names match.
fn same_layout(a: &[Monitor], b: &[Monitor]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| {
        a.name == b.name && a.x == b.x && a.y == b.y
            && a.width == b.width && a.height == b.height
            && a.scale == b.scale && a.transform == b.transform
    })
}

/// Overlap the Wayland output-layout query with screenshot acquisition.
///
/// Previously each capture waited for a brand new Wayland connection to
/// enumerate outputs *before* it could request the pixels. The resident has
/// a known-good layout. Start the capture immediately using it while a
/// separate worker validates the layout; recapture with a fresh connection
/// only if the output geometry changed or the cached capture failed.
///
/// Keep the layout verification: silently using an old layout after a
/// monitor hotplug could crop, scale or place pixels on the wrong display.
pub fn capture_fresh_outputs() -> Result<(Vec<Monitor>, RgbaImage)> {
    let Some(cached) = resident_monitors().filter(|m| !m.is_empty()) else {
        let monitors = get_monitors()?;
        let screenshot = capture_all_outputs(&monitors)?;
        return Ok((monitors, screenshot));
    };

    let query = thread::spawn(get_monitors);
    let first = capture_all_outputs(&cached);
    let live = match query.join() {
        Ok(Ok(monitors)) if !monitors.is_empty() => Some(monitors),
        Ok(Err(error)) => {
            eprintln!("jushot: live output query failed ({error:#}); using cached layout");
            None
        }
        Ok(Ok(_)) => {
            eprintln!("jushot: live output query returned no monitors; using cached layout");
            None
        }
        Err(_) => {
            eprintln!("jushot: live output query panicked; using cached layout");
            None
        }
    };
    crate::profiling::mark("monitor query and screencopy completed");
    if let Some(monitors) = live {
        let changed = !same_layout(&cached, &monitors);
        if let Some(layout) = RESIDENT_MONITORS.get() {
            if let Ok(mut layout) = layout.write() {
                *layout = monitors.clone();
            }
        }
        if changed || first.is_err() {
            // A resident Wayland connection may have stale output handles
            // across a hotplug. A new connection ensures fresh capture IDs.
            let conn = WayshotConnection::new()
                .context("failed to reconnect to Wayland after display change")?;
            let image = capture_with_connection(&conn, &monitors)?;
            return Ok((monitors, image));
        }
        return Ok((monitors, first?));
    }
    Ok((cached, first?))
}

fn transform_number(transform: Transform) -> i32 {
    match transform {
        Transform::Normal => 0,
        Transform::_90 => 1,
        Transform::_180 => 2,
        Transform::_270 => 3,
        Transform::Flipped => 4,
        Transform::Flipped90 => 5,
        Transform::Flipped180 => 6,
        Transform::Flipped270 => 7,
        _ => 0,
    }
}

/// Captures every output through jushot's direct wlr-screencopy backend and
/// assembles the compositor buffers into one logical desktop canvas.
pub fn capture_all_outputs(monitors: &[Monitor]) -> Result<RgbaImage> {
    if let Some(service) = CAPTURE_SERVICE.get() {
        let (reply, receiver) = mpsc::sync_channel(1);
        service
            .send(CaptureRequest {
                monitors: monitors.to_vec(),
                reply,
            })
            .context("resident capture service stopped")?;
        return receive_capture(receiver);
    }

    let monitors = monitors.to_vec();
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let result = (|| {
            let connection =
                WayshotConnection::new().context("failed to connect to Wayland for capture")?;
            capture_with_connection(&connection, &monitors)
        })();
        let _ = sender.send(result);
    });

    receive_capture(receiver)
}

fn capture_with_connection(
    connection: &WayshotConnection,
    monitors: &[Monitor],
) -> Result<RgbaImage> {
    let mut output_images = crate::wlr_capture::capture_outputs(connection)?;
    let captures = monitors
        .iter()
        .map(|monitor| {
            output_images
                .iter()
                .position(|(name, _)| name == &monitor.name)
                .map(|index| output_images.swap_remove(index).1)
        })
        .collect();
    assemble_output_canvas(monitors, captures)
}

fn receive_capture(receiver: mpsc::Receiver<Result<RgbaImage>>) -> Result<RgbaImage> {
    match receiver.recv_timeout(WAYSHOT_TIMEOUT) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            bail!(
                "libwayshot capture timed out after {:.1}s",
                WAYSHOT_TIMEOUT.as_secs_f64()
            )
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            bail!("libwayshot capture worker stopped unexpectedly")
        }
    }
}

/// Fast path for inserting an RGBA image into the merged desktop canvas.
/// Monitor buffers are packed RGBA; copying entire scanlines avoids per-pixel
/// bounds checks and conversion work in imageops::replace.
fn blit_output(canvas: &mut RgbaImage, image: &RgbaImage, x: i64, y: i64) {
    if image.width() == 0 || image.height() == 0 { return; }
    if x < 0 || y < 0
        || x + image.width() as i64 > canvas.width() as i64
        || y + image.height() as i64 > canvas.height() as i64
    {
        // Keep the original clipping behavior for unexpected geometry.
        image::imageops::replace(canvas, image, x, y);
        return;
    }
    let dst_width = canvas.width() as usize * 4;
    let src_width = image.width() as usize * 4;
    let dst_x = x as usize * 4;
    let dst_y = y as usize;
    let src = image.as_raw();
    let dst: &mut [u8] = canvas.as_mut();
    for (row, pixels) in src.chunks_exact(src_width).enumerate() {
        let start = (dst_y + row) * dst_width + dst_x;
        dst[start..start + src_width].copy_from_slice(pixels);
    }
}

fn assemble_output_canvas(
    monitors: &[Monitor],
    captures: Vec<Option<RgbaImage>>,
) -> Result<RgbaImage> {
    let origin = canvas_origin(monitors);
    let scale = canvas_scale(monitors);
    let rects: Vec<_> = monitors
        .iter()
        .map(|monitor| monitor_pixel_rect(monitor, origin, scale))
        .collect();
    let canvas_width = rects
        .iter()
        .map(|(x, _, width, _)| x + width)
        .max()
        .unwrap_or(0)
        .max(1) as u32;
    let canvas_height = rects
        .iter()
        .map(|(_, y, _, height)| y + height)
        .max()
        .unwrap_or(0)
        .max(1) as u32;
    let mut canvas = RgbaImage::new(canvas_width, canvas_height);

    for ((monitor, capture), (x, y, width, height)) in monitors.iter().zip(captures).zip(rects) {
        let capture =
            capture.with_context(|| format!("missing completed capture for {}", monitor.name))?;
        let expected_width = width.max(1) as u32;
        let expected_height = height.max(1) as u32;
        if capture.width() == expected_width && capture.height() == expected_height {
            blit_output(&mut canvas, &capture, x, y);
        } else {
            let resized = image::imageops::resize(
                &capture,
                expected_width,
                expected_height,
                image::imageops::FilterType::Triangle,
            );
            blit_output(&mut canvas, &resized, x, y);
        }
    }
    crate::profiling::mark("output screenshots assembled");
    Ok(canvas)
}

/// libwayshot renders the logical output layout at one uniform scale: the
/// largest scale factor among the captured outputs.
pub fn canvas_scale(monitors: &[Monitor]) -> f64 {
    monitors
        .iter()
        .map(|monitor| monitor.scale)
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .fold(1.0, f64::max)
}

/// Pixel origin of libwayshot's merged output canvas.
pub fn canvas_origin(monitors: &[Monitor]) -> (f64, f64) {
    let scale = canvas_scale(monitors);
    let min_x = monitors.iter().map(|m| m.x).min().unwrap_or(0) as f64;
    let min_y = monitors.iter().map(|m| m.y).min().unwrap_or(0) as f64;
    (min_x * scale, min_y * scale)
}

/// Pixel-space rect (top-left x, y, width, height) for a monitor within the
/// merged `full_image`, relative to `origin` (see `canvas_origin`).
///
/// NOTE on `transform`: for a monitor rotated 90/270 degrees (Hyprland
/// transform values 1, 3, 5, 7), its block in the merged canvas is oriented
/// after rotation. This is not fully verified
/// against real hardware (see README) -- if a rotated monitor is still
/// off after this fix, this swap is the first place to check.
pub fn monitor_pixel_rect(
    mon: &Monitor,
    origin: (f64, f64),
    canvas_scale: f64,
) -> (i64, i64, i64, i64) {
    let px = (mon.x as f64 * canvas_scale - origin.0).round() as i64;
    let py = (mon.y as f64 * canvas_scale - origin.1).round() as i64;
    let rotated = matches!(mon.transform, 1 | 3 | 5 | 7);
    let (physical_width, physical_height) = if rotated {
        (mon.height, mon.width)
    } else {
        (mon.width, mon.height)
    };
    let w = (physical_width as f64 / mon.scale * canvas_scale).round() as i64;
    let h = (physical_height as f64 / mon.scale * canvas_scale).round() as i64;
    (px, py, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(name: &str, x: i32, y: i32, width: i32, height: i32, scale: f64) -> Monitor {
        Monitor {
            name: name.to_owned(),
            x,
            y,
            width,
            height,
            scale,
            transform: 0,
        }
    }

    #[test]
    fn fast_blit_preserves_pixels_and_offsets() {
        let mut canvas = RgbaImage::new(5, 4);
        let mut image = RgbaImage::new(2, 2);
        for (idx, pixel) in image.pixels_mut().enumerate() {
            *pixel = image::Rgba([idx as u8, 40, 50, 255]);
        }
        blit_output(&mut canvas, &image, 2, 1);
        assert_eq!(*canvas.get_pixel(2, 1), *image.get_pixel(0, 0));
        assert_eq!(*canvas.get_pixel(3, 2), *image.get_pixel(1, 1));
        assert_eq!(canvas.get_pixel(1, 1).0, [0, 0, 0, 0]);
    }

    #[test]
    fn layout_comparison_detects_hotplug_and_scale_changes() {
        let a = [monitor("DP-1", 0, 0, 1920, 1080, 1.0)];
        let mut b = a.to_vec();
        assert!(same_layout(&a, &b));
        b[0].scale = 1.25;
        assert!(!same_layout(&a, &b));
        b[0].scale = 1.0;
        b[0].x = -200;
        assert!(!same_layout(&a, &b));
        b[0].x = 0;
        b.push(monitor("DP-2", 1920, 0, 1920, 1080, 1.0));
        assert!(!same_layout(&a, &b));
    }

    #[test]
    fn wayshot_canvas_uses_largest_output_scale() {
        let monitors = [
            monitor("left", 0, 0, 1920, 1080, 1.0),
            monitor("right", 1920, 0, 3840, 2160, 2.0),
        ];
        let scale = canvas_scale(&monitors);
        let origin = canvas_origin(&monitors);

        assert_eq!(scale, 2.0);
        assert_eq!(origin, (0.0, 0.0));
        assert_eq!(
            monitor_pixel_rect(&monitors[0], origin, scale),
            (0, 0, 3840, 2160)
        );
        assert_eq!(
            monitor_pixel_rect(&monitors[1], origin, scale),
            (3840, 0, 3840, 2160)
        );
    }

    #[test]
    fn wayshot_canvas_offsets_negative_layout_coordinates() {
        let monitors = [
            monitor("top", -1280, -720, 2560, 1440, 2.0),
            monitor("main", 0, 0, 1920, 1080, 1.0),
        ];
        let scale = canvas_scale(&monitors);
        let origin = canvas_origin(&monitors);

        assert_eq!(origin, (-2560.0, -1440.0));
        assert_eq!(
            monitor_pixel_rect(&monitors[0], origin, scale),
            (0, 0, 2560, 1440)
        );
        assert_eq!(
            monitor_pixel_rect(&monitors[1], origin, scale),
            (2560, 1440, 3840, 2160)
        );
    }

    #[test]
    fn parallel_captures_are_assembled_at_the_uniform_canvas_scale() {
        let monitors = [
            monitor("left", -10, 0, 10, 10, 1.0),
            monitor("right", 0, 0, 20, 20, 2.0),
        ];
        let captures = vec![
            Some(RgbaImage::from_pixel(10, 10, image::Rgba([255, 0, 0, 255]))),
            Some(RgbaImage::from_pixel(20, 20, image::Rgba([0, 255, 0, 255]))),
        ];

        let canvas = assemble_output_canvas(&monitors, captures).unwrap();

        assert_eq!(canvas.dimensions(), (40, 20));
        assert_eq!(canvas.get_pixel(5, 5).0, [255, 0, 0, 255]);
        assert_eq!(canvas.get_pixel(25, 5).0, [0, 255, 0, 255]);
    }

    #[test]
    #[ignore = "requires a live Wayland compositor"]
    fn live_direct_wlr_capture_returns_opaque_pixels() {
        let monitors = get_monitors().expect("live monitor query failed");
        let image = capture_all_outputs(&monitors).expect("live wlr-screencopy capture failed");
        assert!(image.width() > 0);
        assert!(image.height() > 0);
        let origin = canvas_origin(&monitors);
        let scale = canvas_scale(&monitors);
        for monitor in &monitors {
            let (x, y, width, height) = monitor_pixel_rect(monitor, origin, scale);
            let non_opaque = (y..y + height)
                .flat_map(|py| (x..x + width).map(move |px| (px, py)))
                .filter(|(px, py)| {
                    *px >= 0
                        && *py >= 0
                        && *px < image.width() as i64
                        && *py < image.height() as i64
                        && image.get_pixel(*px as u32, *py as u32).0[3] != 255
                })
                .count();
            assert_eq!(
                non_opaque, 0,
                "{} contains non-opaque captured pixels",
                monitor.name
            );
        }
    }
}
