//! Optimized GIF and animated WebP exports. Originals are never overwritten.
//! FFmpeg runs on a worker owned by the review window; cancellation kills it.
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const MAX_ANIMATION_SECONDS: f64 = 60.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnimationFormat { Gif, Webp }
impl AnimationFormat {
    fn extension(self) -> &'static str { match self { Self::Gif => "gif", Self::Webp => "webp" } }
}

fn choose_path(input: &Path, kind: AnimationFormat) -> Result<(PathBuf, PathBuf)> {
    let directory = input.parent().context("Input has no parent folder")?;
    let stem = input.file_stem().context("Input has no filename")?.to_string_lossy();
    for number in 0..1000 {
        let suffix = if number == 0 { String::new() } else { format!("-{number}") };
        let base = format!("{stem}-animated{suffix}");
        let target = directory.join(format!("{base}.{}", kind.extension()));
        let temp = directory.join(format!(".{base}.partial.{}", kind.extension()));
        if !target.exists() && !temp.exists() { return Ok((target, temp)); }
    }
    bail!("Too many exports in the recording folder")
}

fn run_ffmpeg(mut command: Command, cancel: &AtomicBool, log: &Path) -> Result<()> {
    if cancel.load(Ordering::Relaxed) { bail!("Export canceled"); }
    let file = fs::File::create(log).context("Cannot create FFmpeg log")?;
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(file));
    let mut process = command.spawn().context("Cannot start FFmpeg")?;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = process.kill();
            let _ = process.wait();
            bail!("Export canceled");
        }
        match process.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let message = fs::read_to_string(log).unwrap_or_default();
                bail!("FFmpeg failed ({status}): {}", message.trim());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(85)),
            Err(error) => {
                let _ = process.kill();
                let _ = process.wait();
                return Err(error).context("Cannot monitor FFmpeg");
            }
        }
    }
}

/// `max_width == 0` preserves the input resolution. Smaller inputs are not upscaled.
/// Audio is not present in animated image formats.
pub fn render(input: &Path, start: f64, length: f64, format: AnimationFormat,
              fps: u32, max_width: u32, cancel: &AtomicBool) -> Result<PathBuf> {
    if !start.is_finite() || start < 0.0 || !length.is_finite()
        || !(0.15..=MAX_ANIMATION_SECONDS).contains(&length) {
        bail!("Select an animation between 0.15 and 60 seconds");
    }
    if ![8, 12, 18, 24].contains(&fps) || ![0, 480, 720, 960].contains(&max_width) {
        bail!("Unsupported animation frame rate or width");
    }
    if cancel.load(Ordering::Relaxed) { bail!("Export canceled"); }
    let (finished, partial) = choose_path(input, format)?;
    let log = partial.with_extension("log");
    let width = if max_width == 0 { "iw".to_string() }
                else { format!("trunc(min({max_width},iw)/2)*2") };
    let scale = format!("fps={fps},scale='{width}':-2:flags=lanczos");
    // A single FFmpeg split/palettegen/paletteuse graph can buffer the entire
    // animation until the palette is ready. Two passes avoid excessive RAM use
    // on 60-second clips at higher resolutions.
    let palette = if format == AnimationFormat::Gif {
        Some(tempfile::Builder::new().prefix("jushot-palette-").suffix(".png")
            .tempfile().context("Cannot create temporary GIF palette")?)
    } else { None };
    if let Some(palette) = &palette {
        let mut pass = crate::platform::command("ffmpeg");
        pass.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-ss"])
            .arg(format!("{start:.3}"))
            .arg("-i").arg(input).arg("-t").arg(format!("{length:.3}"))
            .arg("-vf").arg(format!("{scale},palettegen=stats_mode=diff"))
            .args(["-frames:v", "1"])
            .arg(palette.path());
        if let Err(error) = run_ffmpeg(pass, cancel, &log) {
            let _ = fs::remove_file(&log);
            let _ = fs::remove_file(&partial);
            return Err(error).context("GIF palette generation failed");
        }
    }
    let mut command = crate::platform::command("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-n", "-ss"])
        .arg(format!("{start:.3}"))
        .arg("-i").arg(input);
    match format {
        AnimationFormat::Gif => {
            let palette = palette.as_ref().expect("GIF palette was created");
            command.arg("-i").arg(palette.path())
                .arg("-filter_complex").arg(format!(
                    "[0:v]{scale}[frames];[frames][1:v]paletteuse=dither=bayer:bayer_scale=3[out]"))
                .args(["-map", "[out]", "-an", "-loop", "0"]);
        }
        AnimationFormat::Webp => {
            command.arg("-vf").arg(format!("{scale},format=yuva420p"))
                .args(["-an", "-c:v", "libwebp_anim", "-quality", "75", "-loop", "0"]);
        }
    }
    // `-t` belongs to the output; setting it before the palette's `-i`
    // would instead limit the palette input and export the whole recording.
    command.arg("-t").arg(format!("{length:.3}")).arg(&partial);
    let result = run_ffmpeg(command, cancel, &log);
    let _ = fs::remove_file(&log);
    if let Err(error) = result {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&partial);
        bail!("Export canceled");
    }
    if !fs::metadata(&partial).is_ok_and(|meta| meta.len() > 0) {
        let _ = fs::remove_file(&partial);
        bail!("FFmpeg did not create an animation");
    }
    if let Err(error) = fs::hard_link(&partial, &finished) {
        let _ = fs::remove_file(&partial);
        return Err(error).context("Cannot safely finalize animation");
    }
    let _ = fs::remove_file(&partial);
    Ok(finished)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filenames_are_unique_and_do_not_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("Jushot_recording.mp4");
        let (first, _) = choose_path(&input, AnimationFormat::Gif).unwrap();
        assert_eq!(first.file_name().unwrap().to_str().unwrap(), "Jushot_recording-animated.gif");
        fs::write(&first, b"existing").unwrap();
        let (second, _) = choose_path(&input, AnimationFormat::Gif).unwrap();
        assert_eq!(second.file_name().unwrap().to_str().unwrap(), "Jushot_recording-animated-1.gif");
        let (webp, _) = choose_path(&input, AnimationFormat::Webp).unwrap();
        assert_eq!(webp.extension().unwrap().to_str().unwrap(), "webp");
    }
    #[test]
    fn invalid_settings_fail_without_starting_ffmpeg() {
        let cancel = AtomicBool::new(false);
        let source = Path::new("/nonexistent.mp4");
        assert!(render(source, 0.0, 61.0, AnimationFormat::Gif, 12, 480, &cancel).is_err());
        assert!(render(source, 0.0, 3.0, AnimationFormat::Gif, 37, 480, &cancel).is_err());
        assert!(render(source, 0.0, 3.0, AnimationFormat::Webp, 12, 481, &cancel).is_err());
    }
}
