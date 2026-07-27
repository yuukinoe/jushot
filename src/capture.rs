use crate::state::Monitor;
use anyhow::{bail, Context, Result};
use image::RgbaImage;
use libwayshot::reexport::Transform;
use libwayshot::WayshotConnection;
use std::sync::mpsc;
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

const WAYSHOT_TIMEOUT: Duration = Duration::from_secs(5);
const MARKER_MATCH_RATIO: f64 = 0.70;

struct CaptureRequest {
    monitors: Vec<Monitor>,
    reply: mpsc::SyncSender<Result<RgbaImage>>,
}

static CAPTURE_SERVICE: OnceLock<mpsc::Sender<CaptureRequest>> = OnceLock::new();
static RESIDENT_MONITORS: OnceLock<Vec<Monitor>> = OnceLock::new();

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
        .set(monitors)
        .map_err(|_| anyhow::anyhow!("resident monitor cache was already initialized"))?;
    CAPTURE_SERVICE
        .set(request_sender)
        .map_err(|_| anyhow::anyhow!("resident capture service was already initialized"))?;
    Ok(())
}

pub fn resident_monitors() -> Option<Vec<Monitor>> {
    RESIDENT_MONITORS.get().cloned()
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
            image::imageops::replace(&mut canvas, &capture, x, y);
        } else {
            let resized = image::imageops::resize(
                &capture,
                expected_width,
                expected_height,
                image::imageops::FilterType::Triangle,
            );
            image::imageops::replace(&mut canvas, &resized, x, y);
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

pub fn calibrate_monitor_channels(
    image: &mut RgbaImage,
    monitors: &[Monitor],
    marker_left: i32,
    marker_size: i32,
) -> Result<()> {
    let origin = canvas_origin(monitors);
    let scale = canvas_scale(monitors);
    let mut swaps = Vec::with_capacity(monitors.len());

    for monitor in monitors {
        let (x, y, width, height) = monitor_pixel_rect(monitor, origin, scale);
        let marker_x = x + (marker_left as f64 * scale).round() as i64;
        let marker_y = y;
        let marker_width = (marker_size as f64 * scale).round().max(1.0) as i64;
        let marker_height = marker_width;
        if marker_x < 0
            || marker_y < 0
            || marker_x + marker_width > image.width() as i64
            || marker_y + marker_height > image.height() as i64
        {
            bail!(
                "calibration marker for {} is outside the capture",
                monitor.name
            );
        }

        let mut red_pixels = 0usize;
        let mut blue_pixels = 0usize;
        let total = (marker_width * marker_height) as usize;
        for py in marker_y..marker_y + marker_height {
            for px in marker_x..marker_x + marker_width {
                let pixel = image.get_pixel(px as u32, py as u32).0;
                if marker_pixel_is_red(pixel) {
                    red_pixels += 1;
                } else if marker_pixel_is_blue(pixel) {
                    blue_pixels += 1;
                }
            }
        }

        let required = (total as f64 * MARKER_MATCH_RATIO).ceil() as usize;
        let swap = if red_pixels >= required {
            false
        } else if blue_pixels >= required {
            true
        } else {
            bail!(
                "calibration marker for {} was not ready (red {red_pixels}/{total}, blue {blue_pixels}/{total})",
                monitor.name,
            );
        };
        swaps.push((x, y, width, height, swap));
    }

    // Do not modify the image until every marker has passed validation. If
    // one output was captured before its marker reached the compositor, the
    // caller can safely discard this frame and retry.
    for (x, y, width, height, swap) in swaps {
        if swap {
            let left = x.max(0) as u32;
            let top = y.max(0) as u32;
            let right = (x + width).min(image.width() as i64).max(0) as u32;
            let bottom = (y + height).min(image.height() as i64).max(0) as u32;
            for py in top..bottom {
                for px in left..right {
                    image.get_pixel_mut(px, py).0.swap(0, 2);
                }
            }
        }
    }

    Ok(())
}

fn marker_pixel_is_red(pixel: [u8; 4]) -> bool {
    pixel[0] >= 180
        && pixel[0] >= pixel[1].saturating_add(90)
        && pixel[0] >= pixel[2].saturating_add(90)
}

fn marker_pixel_is_blue(pixel: [u8; 4]) -> bool {
    pixel[2] >= 180
        && pixel[2] >= pixel[0].saturating_add(90)
        && pixel[2] >= pixel[1].saturating_add(90)
}

pub fn repair_calibration_markers(
    target: &mut RgbaImage,
    monitors: &[Monitor],
    marker_left: i32,
    marker_size: i32,
) {
    let origin = canvas_origin(monitors);
    let scale = canvas_scale(monitors);
    let repair_size = ((marker_size + 4) as f64 * scale).ceil() as i64;

    for monitor in monitors {
        let (x, y, width, height) = monitor_pixel_rect(monitor, origin, scale);
        let left = x + (marker_left as f64 * scale).floor() as i64;
        let top = y;
        let source_left = left + repair_size;
        let source_fits = source_left + repair_size <= x + width;
        let repair_fits = top + repair_size <= y + height;
        if !source_fits || !repair_fits {
            continue;
        }

        // The marker occupies only a tiny square in the top-left corner.
        // Copy the immediately adjacent square over it so calibration needs
        // one full-screen capture instead of a second expensive capture.
        let mut replacement = Vec::with_capacity((repair_size * repair_size) as usize);
        for dy in 0..repair_size {
            for dx in 0..repair_size {
                let px = source_left + dx;
                let py = top + dy;
                replacement.push(
                    (px >= 0
                        && py >= 0
                        && px < target.width() as i64
                        && py < target.height() as i64)
                        .then(|| *target.get_pixel(px as u32, py as u32)),
                );
            }
        }

        for dy in 0..repair_size {
            for dx in 0..repair_size {
                let px = left + dx;
                let py = top + dy;
                let replacement_pixel = replacement[(dy * repair_size + dx) as usize];
                if px >= 0 && py >= 0 && px < target.width() as i64 && py < target.height() as i64 {
                    if let Some(clean) = replacement_pixel {
                        target.put_pixel(px as u32, py as u32, clean);
                    }
                }
            }
        }
    }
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
    fn calibration_corrects_each_monitor_independently() {
        let monitors = [
            monitor("left", 0, 0, 20, 20, 1.0),
            monitor("right", 20, 0, 20, 20, 1.0),
        ];
        let mut image = RgbaImage::from_pixel(40, 20, image::Rgba([10, 20, 30, 255]));
        for y in 0..4 {
            for x in 0..4 {
                image.put_pixel(x, y, image::Rgba([0, 0, 255, 255]));
                image.put_pixel(x + 20, y, image::Rgba([255, 0, 0, 255]));
            }
        }

        calibrate_monitor_channels(&mut image, &monitors, 0, 4).unwrap();

        assert_eq!(image.get_pixel(10, 10).0, [30, 20, 10, 255]);
        assert_eq!(image.get_pixel(30, 10).0, [10, 20, 30, 255]);
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(image.get_pixel(20, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn calibration_rejects_a_marker_that_was_not_presented() {
        let monitors = [monitor("main", 0, 0, 20, 20, 1.0)];
        let mut image = RgbaImage::from_pixel(20, 20, image::Rgba([15, 20, 25, 255]));
        image.put_pixel(1, 1, image::Rgba([255, 0, 0, 255]));

        let error = calibrate_monitor_channels(&mut image, &monitors, 0, 4).unwrap_err();

        assert!(error.to_string().contains("was not ready"));
        assert_eq!(image.get_pixel(10, 10).0, [15, 20, 25, 255]);
    }

    #[test]
    fn marker_repair_copies_the_adjacent_pixels_without_a_second_capture() {
        let monitors = [monitor("main", 0, 0, 20, 10, 1.0)];
        let mut image = RgbaImage::from_pixel(20, 10, image::Rgba([255, 0, 0, 255]));

        // marker_size + padding is six pixels, so x=6..12 is the source.
        for y in 0..6 {
            for x in 6..12 {
                image.put_pixel(x, y, image::Rgba([x as u8, y as u8, 42, 255]));
            }
        }

        repair_calibration_markers(&mut image, &monitors, 0, 2);

        for y in 0..6 {
            for x in 0..6 {
                assert_eq!(image.get_pixel(x, y).0, [(x + 6) as u8, y as u8, 42, 255]);
            }
        }
        assert_eq!(image.get_pixel(12, 0).0, [255, 0, 0, 255]);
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
