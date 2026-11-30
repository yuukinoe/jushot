//! Portable editable screenshot projects. The selected original pixels and
//! annotations are stored separately; unlike a flattened PNG, .jushot files
//! can retain pixels underneath redaction. Never share them as redacted media.
use crate::state::{Annotation, AppState, GlobalRect, Monitor, Tool};
use anyhow::{bail, ensure, Context, Result};
use image::{DynamicImage, ImageFormat, RgbaImage};
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"JUSHOT\0\x01";
const MAX_FILE: u64 = 160 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 80_000_000;
const MAX_ANNOTATIONS: usize = 10_000;
const MAX_TEXT: usize = 1_000_000;
const MAX_FREEHAND_POINTS: usize = 1_000_000;

pub struct Project {
    pub original: RgbaImage,
    /// All annotation geometry is stored in source-image pixel coordinates.
    pub annotations: Vec<Annotation>,
}

fn write_f64(out: &mut Vec<u8>, v: f64) { out.extend_from_slice(&v.to_le_bytes()); }
fn write_point(out: &mut Vec<u8>, p: (f64, f64)) { write_f64(out, p.0); write_f64(out, p.1); }
fn write_rect(out: &mut Vec<u8>, r: GlobalRect) { write_point(out, (r.0, r.1)); write_point(out, (r.2, r.3)); }
fn write_color(out: &mut Vec<u8>, c: (f64, f64, f64)) { write_f64(out, c.0); write_f64(out, c.1); write_f64(out, c.2); }
fn read_exact<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    ensure!(input.len() >= N, "truncated project data");
    let (head, tail) = input.split_at(N);
    *input = tail;
    Ok(head.try_into().expect("fixed-size slice"))
}
fn read_f64(input: &mut &[u8]) -> Result<f64> {
    let n = f64::from_le_bytes(read_exact::<8>(input)?);
    ensure!(n.is_finite() && n.abs() < 1e9, "invalid annotation coordinate");
    Ok(n)
}
fn read_point(input: &mut &[u8]) -> Result<(f64, f64)> { Ok((read_f64(input)?, read_f64(input)?)) }
fn read_rect(input: &mut &[u8]) -> Result<GlobalRect> {
    let (x,y) = read_point(input)?;
    let (w,h) = read_point(input)?;
    ensure!(w >= 0.0 && h >= 0.0, "invalid annotation dimensions");
    Ok((x,y,w,h))
}
fn read_color(input: &mut &[u8]) -> Result<(f64, f64, f64)> {
    let (r,g,b) = (read_f64(input)?, read_f64(input)?, read_f64(input)?);
    ensure!((0.0..=1.0).contains(&r) && (0.0..=1.0).contains(&g) && (0.0..=1.0).contains(&b), "invalid annotation color");
    Ok((r,g,b))
}
fn encode_annotation(buf: &mut Vec<u8>, ann: &Annotation) -> Result<()> {
    match ann {
        Annotation::Rectangle { rect, color } => { buf.push(1); write_rect(buf,*rect); write_color(buf,*color); }
        Annotation::Arrow { from,to,color } => { buf.push(2); write_point(buf,*from); write_point(buf,*to); write_color(buf,*color); }
        Annotation::Blur { rect } => { buf.push(3); write_rect(buf,*rect); }
        Annotation::Gaussian { rect } => { buf.push(4); write_rect(buf,*rect); }
        Annotation::Redact { rect } => { buf.push(5); write_rect(buf,*rect); }
        Annotation::Text { pos,text,color } => {
            ensure!(text.len() <= MAX_TEXT, "annotation text too long");
            buf.push(6); write_point(buf,*pos); write_color(buf,*color);
            buf.extend_from_slice(&(text.len() as u32).to_le_bytes()); buf.extend_from_slice(text.as_bytes());
        }
        Annotation::Step { pos,number,color } => {
            ensure!(*number <= u32::MAX as usize, "step number too large");
            buf.push(7); write_point(buf,*pos); buf.extend_from_slice(&(*number as u32).to_le_bytes()); write_color(buf,*color);
        }
        Annotation::Freehand { points,color } => {
            ensure!(points.len() <= MAX_FREEHAND_POINTS, "freehand stroke too long");
            buf.push(8); write_color(buf,*color);
            buf.extend_from_slice(&(points.len() as u32).to_le_bytes());
            for point in points { write_point(buf,*point); }
        }
        Annotation::ScreenCopy { rect,source } => { buf.push(9); write_rect(buf,*rect); write_rect(buf,*source); }
    }
    Ok(())
}
fn decode_annotation(input: &mut &[u8]) -> Result<Annotation> {
    Ok(match read_exact::<1>(input)?[0] {
        1 => Annotation::Rectangle { rect: read_rect(input)?, color: read_color(input)? },
        2 => Annotation::Arrow { from: read_point(input)?, to: read_point(input)?, color: read_color(input)? },
        3 => Annotation::Blur { rect: read_rect(input)? },
        4 => Annotation::Gaussian { rect: read_rect(input)? },
        5 => Annotation::Redact { rect: read_rect(input)? },
        6 => {
            let pos = read_point(input)?; let color = read_color(input)?;
            let len = u32::from_le_bytes(read_exact::<4>(input)?) as usize;
            ensure!(len <= MAX_TEXT && len <= input.len(), "invalid annotation text length");
            let (value,remaining) = input.split_at(len);
            *input = remaining;
            Annotation::Text { pos, text: std::str::from_utf8(value).context("invalid project text UTF-8")?.to_owned(), color }
        }
        7 => Annotation::Step { pos: read_point(input)?, number: u32::from_le_bytes(read_exact::<4>(input)?) as usize, color: read_color(input)? },
        8 => {
            let color = read_color(input)?;
            let len = u32::from_le_bytes(read_exact::<4>(input)?) as usize;
            ensure!(len <= MAX_FREEHAND_POINTS && len * 16 <= input.len(), "invalid freehand stroke length");
            let points = (0..len).map(|_| read_point(input)).collect::<Result<Vec<_>>>()?;
            Annotation::Freehand { points, color }
        }
        9 => Annotation::ScreenCopy { rect: read_rect(input)?, source: read_rect(input)? },
        _ => bail!("unsupported annotation type"),
    })
}

pub fn encode(project: &Project) -> Result<Vec<u8>> {
    ensure!(project.original.width() > 0 && project.original.height() > 0, "empty screenshot");
    ensure!((project.original.width() as u64) * (project.original.height() as u64) <= MAX_IMAGE_PIXELS, "project image is too large");
    ensure!(project.annotations.len() <= MAX_ANNOTATIONS, "too many annotations");
    let mut png = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(project.original.clone()).write_to(&mut png, ImageFormat::Png)?;
    let png = png.into_inner();
    ensure!(png.len() <= MAX_FILE as usize, "project image too large");
    let mut output = Vec::with_capacity(20 + png.len() + project.annotations.len() * 64);
    output.extend_from_slice(MAGIC);
    output.extend_from_slice(&(png.len() as u64).to_le_bytes());
    output.extend_from_slice(&(project.annotations.len() as u32).to_le_bytes());
    output.extend_from_slice(&png);
    for ann in &project.annotations { encode_annotation(&mut output, ann)?; }
    ensure!(output.len() <= MAX_FILE as usize, "project exceeds size limit");
    Ok(output)
}

pub fn decode(mut data: &[u8]) -> Result<Project> {
    ensure!(data.len() as u64 <= MAX_FILE, "project exceeds size limit");
    ensure!(&read_exact::<8>(&mut data)? == MAGIC, "not a Jushot project or unsupported version");
    let png_len = u64::from_le_bytes(read_exact::<8>(&mut data)?);
    let count = u32::from_le_bytes(read_exact::<4>(&mut data)?) as usize;
    ensure!(count <= MAX_ANNOTATIONS && png_len <= data.len() as u64, "invalid project lengths");
    let (png, rest) = data.split_at(png_len as usize); data = rest;
    let decoder = image::codecs::png::PngDecoder::new(Cursor::new(png))?;
    use image::ImageDecoder;
    let (w,h) = decoder.dimensions();
    ensure!(w > 0 && h > 0 && (w as u64) * (h as u64) <= MAX_IMAGE_PIXELS, "invalid project image dimensions");
    let original = image::load_from_memory_with_format(png, ImageFormat::Png)?.to_rgba8();
    let mut annotations = Vec::with_capacity(count);
    for _ in 0..count { annotations.push(decode_annotation(&mut data)?); }
    ensure!(data.is_empty(), "unexpected trailing project data");
    Ok(Project { original, annotations })
}

pub fn load(path: &Path) -> Result<Project> {
    let file = File::open(path).with_context(||format!("cannot open project {}", path.display()))?;
    ensure!(file.metadata()?.len() <= MAX_FILE, "project exceeds size limit");
    let mut data = Vec::new();
    file.take(MAX_FILE+1).read_to_end(&mut data)?;
    decode(&data)
}

pub fn save(path: &Path, project: &Project) -> Result<()> {
    let bytes = encode(project)?;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(||Path::new("."));
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e|e.error).with_context(||format!("cannot save {}",path.display()))?;
    Ok(())
}

fn map_annotation(annotation: &Annotation, factor: f64, offset: (f64, f64)) -> Annotation {
    let point = |p:(f64,f64)| (p.0*factor+offset.0, p.1*factor+offset.1);
    let rect = |r:GlobalRect| { let p=point((r.0,r.1)); (p.0,p.1,r.2*factor,r.3*factor) };
    match annotation {
        Annotation::Rectangle {rect:r,color} => Annotation::Rectangle {rect:rect(*r), color:*color},
        Annotation::Arrow {from,to,color} => Annotation::Arrow {from:point(*from),to:point(*to),color:*color},
        Annotation::Blur {rect:r} => Annotation::Blur {rect:rect(*r)},
        Annotation::Gaussian {rect:r} => Annotation::Gaussian {rect:rect(*r)},
        Annotation::Redact {rect:r} => Annotation::Redact {rect:rect(*r)},
        Annotation::Text {pos,text,color} => Annotation::Text {pos:point(*pos),text:text.clone(),color:*color},
        Annotation::Step {pos,number,color} => Annotation::Step {pos:point(*pos),number:*number,color:*color},
        Annotation::Freehand {points,color} => Annotation::Freehand {points:points.iter().map(|p| point(*p)).collect(),color:*color},
        Annotation::ScreenCopy {rect:r,source} => Annotation::ScreenCopy {rect:rect(*r),source:rect(*source)},
    }
}

pub fn from_state(st: &AppState) -> Result<Project> {
    let (x,y,w,h) = st.selection.context("select a region before saving a project")?;
    let scale = st.pixel_scale;
    let project_original = if let Some(original) = &st.project_source {
        original.clone()
    } else {
        let fx = (x*scale - st.pixel_origin.0).round() as i64;
        let fy = (y*scale - st.pixel_origin.1).round() as i64;
        let px = fx.clamp(0,st.full_image.width().saturating_sub(1) as i64) as u32;
        let py = fy.clamp(0,st.full_image.height().saturating_sub(1) as i64) as u32;
        let pw = ((w*scale).round() as u32).max(1).min(st.full_image.width()-px);
        let ph = ((h*scale).round() as u32).max(1).min(st.full_image.height()-py);
        image::imageops::crop_imm(&st.full_image,px,py,pw,ph).to_image()
    };
    let fx = project_original.width() as f64 / w.max(1e-6);
    let fy = project_original.height() as f64 / h.max(1e-6);
    // Proportional fitting preserves geometry when reopening on a different DPI.
    ensure!((fx-fy).abs() <= fx.max(fy)*0.03, "non-uniform project dimensions");
    let annotations = st.annotations.iter().map(|ann|map_annotation(ann,fx,(-x*fx,-y*fx))).collect();
    Ok(Project {original:project_original,annotations})
}

pub fn default_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(||PathBuf::from("/tmp"));
    let folder = home.join("Pictures/Screenshots");
    let time = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    for suffix in 0..10000 {
        let name = if suffix == 0 {format!("Jushot_{time}.jushot")} else {format!("Jushot_{time}-{suffix}.jushot")};
        let path = folder.join(name);
        if !path.exists() {return path;}
    }
    folder.join(format!("Jushot_{}.jushot",std::process::id()))
}

/// Render reopened projects at their native saved resolution, not the size
/// used to fit the screenshot on the user's current display.
pub fn render_project(st: &AppState) -> Result<RgbaImage> {
    let original=st.project_source.as_ref().context("not an editable project")?;
    st.selection.context("no project crop")?;
    let project=from_state(st)?;
    let mut rendered=original.clone();
    crate::export::bake_annotations_cairo(
        &mut rendered,original,&project.annotations,1.0,(0.0,0.0),0,0
    );
    Ok(rendered)
}

/// Place an imported image onto the current desktop canvas as an editable
/// reference. The selected crop is locked to keep original pixel coordinates
/// stable; only the annotations can change until a flattened PNG is exported.
pub fn place_on_desktop(st: &mut AppState, project: Project, path: PathBuf) -> Result<()> {
    let monitor: Monitor = st.monitors.first().cloned().context("no display available")?;
    let mw = monitor.logical_width(); let mh = monitor.logical_height();
    let factor = ((mw*0.88)/(project.original.width() as f64))
        .min((mh*0.82)/(project.original.height() as f64)).min(1.0).max(0.001);
    let width = project.original.width() as f64 * factor;
    let height = project.original.height() as f64 * factor;
    let x = monitor.x as f64+(mw-width)/2.0;
    let y = monitor.y as f64+(mh-height)/2.0;
    let canvas_scale = st.pixel_scale;
    let px = (x*canvas_scale-st.pixel_origin.0).round().max(0.0) as i64;
    let py = (y*canvas_scale-st.pixel_origin.1).round().max(0.0) as i64;
    let pw = (width*canvas_scale).round().max(1.0) as u32;
    let ph = (height*canvas_scale).round().max(1.0) as u32;
    let resized = image::imageops::resize(&project.original,pw,ph,image::imageops::FilterType::Triangle);
    image::imageops::replace(&mut st.full_image,&resized,px,py);
    st.annotations = project.annotations.iter().map(|ann|map_annotation(ann,factor,(x,y))).collect();
    st.project_source = Some(project.original);
    st.project_path = Some(path);
    st.selection = Some((x,y,width,height));
    st.selection_locked = true;
    st.refine_selection = false;
    st.tool = Tool::Edit;
    st.active_monitor = Some(0);
    st.redraw_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_roundtrip_all_annotation_types_and_utf8() {
        let project=Project {original:RgbaImage::from_pixel(12,8,image::Rgba([7,5,3,255])), annotations:vec![
            Annotation::Rectangle {rect:(1.0,2.0,3.0,4.0),color:(1.0,0.5,0.0)},
            Annotation::Arrow {from:(0.0,0.0),to:(5.0,6.0),color:(0.5,0.5,1.0)},
            Annotation::Blur {rect:(1.0,1.0,2.0,2.0)},
            Annotation::Gaussian {rect:(2.0,2.0,3.0,3.0)},
            Annotation::Redact {rect:(3.0,3.0,1.0,1.0)},
            Annotation::Text {pos:(1.0,1.0),text:"Zażółć 🦀".into(),color:(1.0,1.0,1.0)},
            Annotation::Step {pos:(1.0,1.0),number:4,color:(0.0,0.0,0.0)},
            Annotation::Freehand {points:vec![(1.0,1.0),(2.5,3.0),(4.0,2.0)],color:(0.98,0.72,0.78)},
            Annotation::ScreenCopy {rect:(6.0,6.0,3.0,2.0),source:(1.0,1.0,3.0,2.0)},
        ]};
        let decoded=decode(&encode(&project).unwrap()).unwrap();
        assert_eq!(decoded.original,project.original);
        assert_eq!(decoded.annotations,project.annotations);
    }
    #[test]
    fn corrupted_or_truncated_projects_are_rejected() {
        let project=Project {original:RgbaImage::new(4,4),annotations:vec![]};
        let data=encode(&project).unwrap();
        for n in 0..data.len() {assert!(decode(&data[..n]).is_err());}
        let mut corrupt=data.clone(); corrupt[0]=0; assert!(decode(&corrupt).is_err());
        corrupt=data; corrupt.extend_from_slice(b"unexpected"); assert!(decode(&corrupt).is_err());
    }
    #[test]
    fn opening_preserves_original_pixels_and_native_export_resolution() {
        let src=RgbaImage::from_pixel(40,20,image::Rgba([16,32,48,255]));
        let project=Project {original:src.clone(),annotations:vec![Annotation::Redact {rect:(5.0,4.0,8.0,6.0)}]};
        let display=Monitor {name:"Test".to_string(),x:0,y:0,width:200,height:120,scale:1.0,transform:0};
        let mut state=AppState::new(vec![display],RgbaImage::from_pixel(200,120,image::Rgba([0,0,0,255])));
        place_on_desktop(&mut state,project,PathBuf::from("test.jushot")).unwrap();
        assert!(state.selection_locked);
        assert_eq!(from_state(&state).unwrap().original,src); // redaction is not baked into project source
        let output=render_project(&state).unwrap();
        assert_eq!((output.width(),output.height()),(40,20));
        assert_eq!(output.get_pixel(0,0).0,[16,32,48,255]);
        assert_eq!(output.get_pixel(7,6).0,[0,0,0,255]);
    }
    #[test]
    fn coordinate_transform_preserves_annotation() {
        let original=Annotation::Rectangle {rect:(5.0,10.0,20.0,30.0),color:(0.2,0.3,0.4)};
        let remapped=map_annotation(&map_annotation(&original,2.0,(-10.0,-20.0)),0.5,(5.0,10.0));
        assert_eq!(original,remapped);
    }
}
