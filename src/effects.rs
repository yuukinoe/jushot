//! Shared preview/export raster effects. Pixelation and Gaussian blur are
//! computed from screenshot pixels rather than drawn as a placeholder.
use crate::state::{Annotation, GlobalRect};
use image::{imageops, Rgba, RgbaImage};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Pixelate, Gaussian, Redact }

const PIXEL_BLOCK: i32 = 14;
const BLUR_SIGMA: f32 = 9.0;
const BLUR_PADDING: i32 = 32;

pub fn effect_spec(annotation: &Annotation) -> Option<(GlobalRect, Kind)> {
    match annotation {
        Annotation::Blur { rect } => Some((*rect, Kind::Pixelate)),
        Annotation::Gaussian { rect } => Some((*rect, Kind::Gaussian)),
        Annotation::Redact { rect } => Some((*rect, Kind::Redact)),
        _ => None,
    }
}

/// Pixels of a global logical rectangle of the frozen screenshot, clipped to
/// the image. Used by screen copies, which paste these pixels elsewhere.
pub fn crop_global(full: &RgbaImage, rect: GlobalRect, scale: f64, origin: (f64, f64)) -> Option<RgbaImage> {
    let (x, y, w, h) = clip_rect(global_pixel_rect(rect, scale, origin), full.width(), full.height())?;
    Some(imageops::crop_imm(full, x, y, w, h).to_image())
}

/// Clip a possibly off-screen effect rectangle before any image addressing.
fn clip_rect(rect: (i32, i32, i32, i32), width: u32, height: u32) -> Option<(u32,u32,u32,u32)> {
    let (x,y,w,h) = rect;
    if w <= 0 || h <= 0 { return None; }
    let x0 = (x as i64).clamp(0,width as i64) as u32;
    let y0 = (y as i64).clamp(0,height as i64) as u32;
    let x1 = (x as i64 + w as i64).clamp(0,width as i64) as u32;
    let y1 = (y as i64 + h as i64).clamp(0,height as i64) as u32;
    (x1 > x0 && y1 > y0).then_some((x0,y0,x1-x0,y1-y0))
}

pub fn global_pixel_rect(rect: GlobalRect, scale: f64, origin: (f64,f64)) -> (i32,i32,i32,i32) {
    (
        (rect.0 * scale - origin.0).round() as i32,
        (rect.1 * scale - origin.1).round() as i32,
        (rect.2 * scale).round() as i32,
        (rect.3 * scale).round() as i32,
    )
}

/// Applies an effect to the selected rectangle of an image. Gaussian blur
/// samples a 3-sigma exterior margin so the edge is not unnaturally dark.
/// The exterior itself is unchanged.
pub fn apply(img: &mut RgbaImage, rect: (i32,i32,i32,i32), kind: Kind) {
    let Some((x,y,w,h)) = clip_rect(rect,img.width(),img.height()) else { return };
    match kind {
        Kind::Redact => {
            // Permanently replace the source pixel including alpha. No source
            // detail remains in an exported image inside this rectangle.
            for py in y..y+h {
                for px in x..x+w { img.put_pixel(px, py, Rgba([0, 0, 0, 255])); }
            }
        }
        Kind::Pixelate => {
            for yy in (y..y+h).step_by(PIXEL_BLOCK as usize) {
                for xx in (x..x+w).step_by(PIXEL_BLOCK as usize) {
                    let bw = (x+w-xx).min(PIXEL_BLOCK as u32);
                    let bh = (y+h-yy).min(PIXEL_BLOCK as u32);
                    let mut sum = [0_u64;4];
                    for py in yy..yy+bh {
                        for px in xx..xx+bw {
                            for (s,v) in sum.iter_mut().zip(img.get_pixel(px,py).0) { *s += v as u64; }
                        }
                    }
                    let n = (bw*bh) as u64;
                    let color = Rgba([(sum[0]/n) as u8,(sum[1]/n) as u8,(sum[2]/n) as u8,(sum[3]/n) as u8]);
                    for py in yy..yy+bh { for px in xx..xx+bw { img.put_pixel(px,py,color); } }
                }
            }
        }
        Kind::Gaussian => {
            let px = x.saturating_sub(BLUR_PADDING as u32);
            let py = y.saturating_sub(BLUR_PADDING as u32);
            let ex = (x+w).saturating_add(BLUR_PADDING as u32).min(img.width());
            let ey = (y+h).saturating_add(BLUR_PADDING as u32).min(img.height());
            let source = imageops::crop_imm(img, px, py, ex-px, ey-py).to_image();
            let blurred = imageops::blur(&source, BLUR_SIGMA);
            for dy in 0..h {for dx in 0..w {
                img.put_pixel(x+dx,y+dy,*blurred.get_pixel(x+dx-px,y+dy-py));
            }}
        }
    }
}

/// Produces only the edited region as a patch; no full-screen image clone.
/// Return origin of the patch in the original screenshot pixel space.
pub fn preview_patch(
    img: &RgbaImage, rect: (i32,i32,i32,i32), kind: Kind,
) -> Option<(u32,u32,RgbaImage)> {
    let (x,y,w,h) = clip_rect(rect,img.width(),img.height())?;
    let pad = if kind == Kind::Gaussian { BLUR_PADDING as u32 } else { 0 };
    let ax = x.saturating_sub(pad);
    let ay = y.saturating_sub(pad);
    let bx = (x+w).saturating_add(pad).min(img.width());
    let by = (y+h).saturating_add(pad).min(img.height());
    let mut tile = imageops::crop_imm(img, ax, ay, bx-ax, by-ay).to_image();
    apply(&mut tile, ((x-ax) as i32,(y-ay) as i32,w as i32,h as i32), kind);
    Some((x,y,imageops::crop_imm(&tile,x-ax,y-ay,w,h).to_image()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn effects_modify_only_requested_region() {
        let mut initial = RgbaImage::from_fn(80,60,|x,y| Rgba([(x*3) as u8,(y*4) as u8,((x+y)*2) as u8,255]));
        initial.put_pixel(20,20,Rgba([255,255,255,255]));
        for kind in [Kind::Gaussian,Kind::Pixelate,Kind::Redact] {
            let mut edited = initial.clone();
            apply(&mut edited,(10,12,36,24),kind);
            assert_ne!(edited.get_pixel(20,20),initial.get_pixel(20,20));
            assert_eq!(edited.get_pixel(9,20),initial.get_pixel(9,20));
            assert_eq!(edited.get_pixel(46,20),initial.get_pixel(46,20));
            let (x,y,patch)=preview_patch(&initial,(10,12,36,24),kind).unwrap();
            for py in 0..patch.height() { for px in 0..patch.width() {
                assert_eq!(patch.get_pixel(px,py),edited.get_pixel(px+x,py+y));
            }}
        }
    }
    #[test]
    fn negative_and_off_canvas_rectangles_are_safe() {
        let mut image = RgbaImage::new(20,20);
        for kind in [Kind::Pixelate,Kind::Gaussian,Kind::Redact] {
            apply(&mut image,(-100,-100,108,108),kind);
            assert!(preview_patch(&image,(99,99,30,30),kind).is_none());
            assert!(preview_patch(&image,(-5,-5,15,15),kind).is_some());
        }
    }
}

#[cfg(test)]
mod redact_tests {
    use super::*;

    #[test]
    fn redaction_fills_opaque_black_and_does_not_touch_neighbors() {
        let mut img = RgbaImage::from_fn(12, 10, |x, y| Rgba([x as u8, y as u8, 80, 4]));
        apply(&mut img, (2, 3, 5, 4), Kind::Redact);
        for y in 0..10 { for x in 0..12 {
            if (2..7).contains(&x) && (3..7).contains(&y) {
                assert_eq!(img.get_pixel(x,y).0, [0, 0, 0, 255]);
            } else {
                assert_eq!(img.get_pixel(x,y).0, [x as u8, y as u8, 80, 4]);
            }
        }}
    }

    #[test]
    fn secure_patch_agrees_with_export_effect() {
        let img = RgbaImage::from_pixel(12,12,Rgba([240,42,17,255]));
        let (_,_,patch) = preview_patch(&img,(1,2,4,5),Kind::Redact).unwrap();
        assert!(patch.pixels().all(|p| p.0 == [0,0,0,255]));
    }
}
