//! Saved captures shown in the grid, and their thumbnails.
use crate::platform::command;
use crate::history::{list_captures, Kind};
use gpui::RenderImage;
use image::RgbaImage;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::SystemTime;

pub const THUMB_WIDTH: u32 = 400;
pub const THUMB_HEIGHT: u32 = 260;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capture {
    pub path: PathBuf,
    pub kind: Kind,
    pub modified: SystemTime,
    pub bytes: u64,
}

impl Capture {
    pub fn name(&self) -> String {
        self.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
    }
    /// Every capture starts with `Jushot_`, which only takes room in the grid.
    pub fn short_name(&self) -> String {
        self.name().trim_start_matches("Jushot_").to_owned()
    }
    pub fn date(&self) -> String {
        chrono::DateTime::<chrono::Local>::from(self.modified).format("%Y-%m-%d %H:%M").to_string()
    }
    pub fn size(&self) -> String {
        match self.bytes {
            bytes if bytes < 1024 * 1024 => format!("{} KB", bytes.div_ceil(1024)),
            bytes => format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter { All, Images, Videos }

impl Filter {
    pub const ALL: [Self; 3] = [Self::All, Self::Images, Self::Videos];
    pub fn label(self) -> &'static str {
        match self { Self::All => "All", Self::Images => "Images", Self::Videos => "Videos" }
    }
    pub fn accepts(self, capture: &Capture, search: &str) -> bool {
        // GIF and WebP exports come from recordings, so they count as videos.
        let kind = match self {
            Self::All => true,
            Self::Images => capture.kind == Kind::Image,
            Self::Videos => capture.kind != Kind::Image,
        };
        kind && capture.name().to_lowercase().contains(&search.trim().to_lowercase())
    }
}

pub fn scan() -> Vec<Capture> {
    list_captures().into_iter()
        .map(|entry| Capture { path: entry.path, kind: entry.kind, modified: entry.modified, bytes: entry.bytes })
        .collect()
}

#[derive(Clone)]
pub struct Thumbnail {
    pub image: Arc<RenderImage>,
    /// Pixel size of the original. FFmpeg scales video frames, so unknown there.
    pub original: Option<(u32, u32)>,
}

/// Decode one capture into a small preview. Slow, so call it off the UI thread.
pub fn thumbnail(capture: &Capture) -> Option<Thumbnail> {
    let (image, original) = if capture.kind == Kind::Video {
        (video_frame(&capture.path)?, None)
    } else {
        let image = image::open(&capture.path).ok()?;
        let size = (image.width(), image.height());
        // Never enlarge: small captures stay sharp in the grid.
        let small = if size.0 > THUMB_WIDTH || size.1 > THUMB_HEIGHT { image.thumbnail(THUMB_WIDTH, THUMB_HEIGHT) } else { image };
        (small.to_rgba8(), Some(size))
    };
    Some(Thumbnail { image: Arc::new(render_image(image)), original })
}

fn video_frame(path: &Path) -> Option<RgbaImage> {
    let output = command("ffmpeg").args(["-v", "error", "-i"]).arg(path)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!("scale={THUMB_WIDTH}:{THUMB_HEIGHT}:force_original_aspect_ratio=decrease"))
        .args(["-c:v", "png", "-f", "image2pipe", "-"])
        .stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    Some(image::load_from_memory(&output.stdout).ok()?.to_rgba8())
}

fn render_image(mut image: RgbaImage) -> RenderImage {
    // GPUI uploads frames as BGRA.
    for pixel in image.pixels_mut() { pixel.0.swap(0, 2); }
    RenderImage::new(vec![image::Frame::new(image)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(name: &str, kind: Kind) -> Capture {
        Capture { path: PathBuf::from("/tmp").join(name), kind, modified: SystemTime::UNIX_EPOCH, bytes: 0 }
    }

    #[test]
    fn filters_combine_kind_and_search() {
        let image = capture("Jushot_2026-12-25.png", Kind::Image);
        let gif = capture("Jushot_2026-12-24-animated.gif", Kind::Animation);
        assert!(Filter::All.accepts(&image, "") && Filter::All.accepts(&gif, ""));
        assert!(Filter::Images.accepts(&image, " 12-25 ") && !Filter::Images.accepts(&gif, ""));
        assert!(Filter::Videos.accepts(&gif, "ANIMATED") && !Filter::Videos.accepts(&gif, "12-25"));
    }

    #[test]
    fn thumbnails_shrink_large_images_and_keep_the_original_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Jushot_large.png");
        RgbaImage::from_pixel(1600, 900, image::Rgba([10, 20, 30, 255])).save(&path).unwrap();
        let thumb = thumbnail(&Capture { path, ..capture("", Kind::Image) }).unwrap();
        assert_eq!(thumb.original, Some((1600, 900)));
        assert_eq!(&thumb.image.as_bytes(0).unwrap()[..4], [30, 20, 10, 255]);
        assert_eq!(thumb.image.size(0).width.0, THUMB_WIDTH as i32);
    }

    #[test]
    fn sizes_read_naturally() {
        let sized = |bytes| Capture { bytes, ..capture("a", Kind::Image) }.size();
        assert_eq!(sized(10), "1 KB");
        assert_eq!(sized(300 * 1024), "300 KB");
        assert_eq!(sized(5 * 1024 * 1024 + 512 * 1024), "5.5 MB");
    }
}
