use crate::state::Monitor;
use anyhow::{bail, Context, Result};
use image::RgbaImage;
use serde::Deserialize;
use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const HYPRCTL_TIMEOUT: Duration = Duration::from_secs(2);
const GRIM_TIMEOUT: Duration = Duration::from_secs(8);
const GRIM_ATTEMPTS: usize = 3;

#[derive(Debug, Deserialize)]
struct HyprMonitorJson {
    name: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    scale: f64,
    #[serde(default)]
    transform: i32,
}

/// Reads `hyprctl monitors -j` and returns the monitor layout.
pub fn get_monitors() -> Result<Vec<Monitor>> {
    let output = command_output_timeout("hyprctl", &["monitors", "-j"], HYPRCTL_TIMEOUT)
        .context("failed to run `hyprctl monitors -j` -- is Hyprland running?")?;

    if !output.status.success() {
        bail!("hyprctl exited with a non-zero status");
    }

    let parsed: Vec<HyprMonitorJson> =
        serde_json::from_slice(&output.stdout).context("failed to parse hyprctl monitors JSON")?;

    Ok(parsed
        .into_iter()
        .map(|m| Monitor {
            name: m.name,
            x: m.x,
            y: m.y,
            width: m.width,
            height: m.height,
            scale: m.scale,
            transform: m.transform,
        })
        .collect())
}

/// Runs `grim` with no arguments, which captures *all* outputs in a single
/// atomic frame, composited into one image according to the compositor's
/// layout. This is what guarantees nothing "shifts" between monitors --
/// it's one snapshot, not N separate ones.
///
/// NOTE on coordinates: grim lays the merged image out in physical pixels,
/// with each output's block placed at (round(mon.x * mon.scale),
/// round(mon.y * mon.scale)) and sized (mon.width, mon.height) -- mon.width/
/// height from hyprctl are already physical pixel counts. This matches the
/// convention used by hyprshot/hyprpicker-style tooling. Mixed-scale setups
/// are supported by this formula; the one thing we simplify later on is
/// which single monitor's scale to use when mapping a selection that spans
/// more than one monitor back to pixel space (see export.rs).
pub fn capture_all_outputs() -> Result<RgbaImage> {
    // PPM is uncompressed: grim doesn't spend time deflating it, and we
    // don't spend time inflating it back -- for a merged image spanning 4
    // monitors that's a meaningful chunk of the "why does this take a
    // couple seconds" time. image::load_from_memory autodetects the format
    // from the P6 magic bytes.
    let mut output = None;
    for attempt in 1..=GRIM_ATTEMPTS {
        match command_output_timeout("grim", &["-t", "ppm", "-"], GRIM_TIMEOUT) {
            Ok(captured) => {
                output = Some(captured);
                break;
            }
            Err(err) if attempt == GRIM_ATTEMPTS => {
                return Err(err).context(format!(
                    "grim did not produce a screenshot after {GRIM_ATTEMPTS} attempts"
                ));
            }
            Err(err) => {
                eprintln!(
                    "warning: grim attempt {attempt}/{GRIM_ATTEMPTS} failed: {err}; retrying"
                );
            }
        }
    }
    let output = output.context("grim retry loop ended without an output")?;

    if !output.status.success() {
        bail!("grim failed: {}", String::from_utf8_lossy(&output.stderr));
    }

    let img = image::load_from_memory(&output.stdout)
        .context("failed to decode grim's PPM output")?
        .to_rgba8();

    Ok(img)
}

/// grim's merged canvas doesn't start at global (0,0) -- it starts at the
/// top-left of the *bounding box* of all outputs. If any monitor sits at a
/// negative x/y (extremely common: e.g. a shorter monitor vertically
/// centered against a taller one uses a negative y offset), pixel (0,0) in
/// the merged image corresponds to that negative coordinate, not to
/// whichever monitor happens to be at logical (0,0). Every monitor's slice
/// must be offset by this origin, or everything below/right of the
/// bounding-box corner ends up shifted.
pub fn canvas_origin(monitors: &[Monitor]) -> (f64, f64) {
    let min_x = monitors
        .iter()
        .map(|m| m.x as f64 * m.scale)
        .fold(f64::INFINITY, f64::min);
    let min_y = monitors
        .iter()
        .map(|m| m.y as f64 * m.scale)
        .fold(f64::INFINITY, f64::min);
    (min_x, min_y)
}

/// Pixel-space rect (top-left x, y, width, height) for a monitor within the
/// merged `full_image`, relative to `origin` (see `canvas_origin`).
///
/// NOTE on `transform`: for a monitor rotated 90/270 degrees (Hyprland
/// transform values 1, 3, 5, 7), the block grim reserves for it in the
/// merged canvas is oriented after rotation. This is not fully verified
/// against real hardware (see README) -- if a rotated monitor is still
/// off after this fix, this swap is the first place to check.
pub fn monitor_pixel_rect(mon: &Monitor, origin: (f64, f64)) -> (i64, i64, i64, i64) {
    let px = (mon.x as f64 * mon.scale - origin.0).round() as i64;
    let py = (mon.y as f64 * mon.scale - origin.1).round() as i64;
    let rotated = matches!(mon.transform, 1 | 3 | 5 | 7);
    let (w, h) = if rotated {
        (mon.height as i64, mon.width as i64)
    } else {
        (mon.width as i64, mon.height as i64)
    };
    (px, py, w, h)
}

fn command_output_timeout(program: &str, args: &[&str], timeout: Duration) -> Result<Output> {
    let mut child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn `{}`", format_command(program, args)))?;

    let mut stdout = child
        .stdout
        .take()
        .context("failed to capture child stdout")?;
    let mut stderr = child
        .stderr
        .take()
        .context("failed to capture child stderr")?;

    let stdout_reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let stderr_reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });

    let started_at = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            let status = child.wait()?;
            let stdout = stdout_reader.join().unwrap_or_default();
            let stderr = stderr_reader.join().unwrap_or_default();
            return Ok(Output {
                status,
                stdout,
                stderr,
            });
        }

        if started_at.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait()?;
            let _ = stdout_reader.join().unwrap_or_default();
            let stderr = stderr_reader.join().unwrap_or_default();
            let stderr_text = String::from_utf8_lossy(&stderr);
            bail!(
                "`{}` timed out after {:.1}s{}",
                format_command(program, args),
                timeout.as_secs_f64(),
                if stderr_text.trim().is_empty() {
                    String::new()
                } else {
                    format!(": {}", stderr_text.trim())
                }
            );
        }

        thread::sleep(Duration::from_millis(20));
    }
}

fn format_command(program: &str, args: &[&str]) -> String {
    if args.is_empty() {
        program.to_string()
    } else {
        format!("{program} {}", args.join(" "))
    }
}
