//! Guided scrolling screenshot capture.
//!
//! The user scrolls the target application while a tiny, non-exclusive
//! controller remains visible. No synthetic input is injected. Each capture
//! hides our own layer surfaces, takes a *fresh* wlr-screencopy screenshot,
//! and appends only pixels below a verified overlapping section.
use crate::state::{AppState, GlobalRect, Monitor};
use anyhow::{anyhow, ensure, Context, Result};
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use image::RgbaImage;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

const MAX_HEIGHT: u32 = 40_000;
const MAX_PIXELS: u64 = 32_000_000;
const MAX_FRAMES: usize = 80;

pub fn crop(full: &RgbaImage, selection: GlobalRect, monitors: &[Monitor]) -> Result<RgbaImage> {
    let scale = crate::capture::canvas_scale(monitors);
    let origin = crate::capture::canvas_origin(monitors);
    let (x,y,w,h) = selection;
    ensure!(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0, "invalid capture region");
    let px = (x * scale - origin.0).round() as i64;
    let py = (y * scale - origin.1).round() as i64;
    let pw = (w * scale).round().max(1.0) as i64;
    let ph = (h * scale).round().max(1.0) as i64;
    ensure!(px >= 0 && py >= 0 && px + pw <= full.width() as i64 && py + ph <= full.height() as i64, "selection is outside the output layout");
    Ok(image::imageops::crop_imm(full,px as u32,py as u32,pw as u32,ph as u32).to_image())
}

/// Average RGB error for aligning the last `height - shift` rows of `a`
/// against the first rows of `b`. Ignore a narrow horizontal margin to avoid
/// scrollbar and viewport chrome, and subsample for predictable CPU cost.
fn overlap_error(a: &RgbaImage,b: &RgbaImage,shift:u32) -> f64 {
    let overlap = a.height() - shift;
    let margin = (a.width()/20).min(32);
    let stride_x = ((a.width() - 2*margin)/90).max(1) as usize;
    let stride_y = (overlap/90).max(1) as usize;
    let mut error: u64 = 0;
    let mut samples: u64 = 0;
    for y in (0..overlap).step_by(stride_y) {
        for x in (margin..a.width()-margin).step_by(stride_x) {
            let p=a.get_pixel(x,y+shift).0;
            let q=b.get_pixel(x,y).0;
            error+=p[0].abs_diff(q[0]) as u64 + p[1].abs_diff(q[1]) as u64 + p[2].abs_diff(q[2]) as u64;
            samples+=3;
        }
    }
    if samples == 0 {f64::INFINITY} else {error as f64/samples as f64}
}

/// Find movement in *pixel rows*, not a guessed scroll increment. Refuse
/// low-confidence matches rather than silently generating a broken image.
pub fn scroll_shift(previous:&RgbaImage,next:&RgbaImage) -> Result<(u32,f64)> {
    ensure!(previous.dimensions()==next.dimensions(), "capture dimensions changed");
    let (w,h)=previous.dimensions();
    ensure!(w>=48 && h>=100,"select at least a 48×100 pixel content region");
    ensure!(previous!=next,"no scroll detected; move the page before adding a frame");
    let min_shift=(h/15).max(10);
    let max_shift=(h*85/100).max(min_shift+1).min(h-20);
    let mut best=(0,f64::INFINITY);
    let mut errors=Vec::with_capacity((max_shift-min_shift+1) as usize);
    // Evaluate every row only once, recording candidate errors for ambiguity
    // checking. This avoids repeating the most expensive operation per frame.
    for shift in min_shift..=max_shift {
        let error=overlap_error(previous,next,shift);
        errors.push(error);
        if error<best.1 {best=(shift,error);}
    }
    ensure!(best.1 < 20.0, "no reliable overlap detected (match error {:.1}); scroll less, avoid sticky headers, and retry",best.1);
    // Repeated lines, static chrome, or a featureless background can produce
    // many plausible offsets. Reject the ambiguous result instead of
    // corrupting the capture with a guessed alignment.
    for (index,error) in errors.into_iter().enumerate() {
        let shift=min_shift+index as u32;
        if shift.abs_diff(best.0) > 10 && error <= (best.1 * 1.40).max(3.0) {
            anyhow::bail!("ambiguous overlap (repeated content); use a smaller scroll increment or select a more distinctive area");
        }
    }
    Ok(best)
}

struct Frames { stitched:RgbaImage, previous:RgbaImage, count:usize }
impl Frames {
    fn new(first:RgbaImage)->Self { Self {stitched:first.clone(), previous:first, count:1} }
    fn add(&mut self,next:RgbaImage)->Result<(u32,f64)> {
        ensure!(self.count<MAX_FRAMES,"maximum frame count ({MAX_FRAMES}) reached");
        let (shift,error)=scroll_shift(&self.previous,&next)?;
        let w=self.stitched.width();
        let new_height=self.stitched.height().checked_add(shift).context("image height overflow")?;
        ensure!(new_height<=MAX_HEIGHT && w as u64 * new_height as u64<=MAX_PIXELS,"maximum scrolling image size reached; save this section first");
        // Reuse the underlying vector rather than allocating a new image and
        // copying the ENTIRE accumulated screenshot after every scroll.
        // Only the overlapping tail and new rows are written. Vec keeps spare
        // capacity amortized across frames, reducing quadratic copy costs.
        let row_bytes=(w as usize).checked_mul(4).context("scroll row size overflow")?;
        let new_len=(new_height as usize).checked_mul(row_bytes).context("scroll byte size overflow")?;
        let start=((new_height-next.height()) as usize).checked_mul(row_bytes).context("scroll offset overflow")?;
        let mut raw=std::mem::replace(&mut self.stitched,RgbaImage::new(0,0)).into_raw();
        raw.resize(new_len,0);
        raw[start..start+next.as_raw().len()].copy_from_slice(next.as_raw());
        self.stitched=RgbaImage::from_raw(w,new_height,raw).expect("validated image buffer length");
        self.previous=next;
        self.count+=1;
        Ok((shift,error))
    }
}

fn output_path()->Result<PathBuf> {
    let home=std::env::var_os("HOME").context("HOME not set")?;
    let folder=PathBuf::from(home).join("Pictures/Screenshots");
    std::fs::create_dir_all(&folder)?;
    let now=chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    for index in 0..1000 {
        let suffix=if index==0 {String::new()} else {format!("-{index}")};
        let path=folder.join(format!("Jushot_{now}_scroll{suffix}.png"));
        if !path.exists() {return Ok(path);}
    }
    Err(anyhow!("unable to allocate screenshot filename"))
}

fn save_image(image:&RgbaImage)->Result<PathBuf> {
    let path=output_path()?;
    // PNG writing to a temporary file ensures failed encodes never create a
    // half-written file in the history folder.
    let temp=tempfile::Builder::new().prefix(".jushot-scroll-").suffix(".png").tempfile_in(path.parent().unwrap())?;
    image.save_with_format(temp.path(),image::ImageFormat::Png)?;
    temp.persist_noclobber(&path).map_err(|err|err.error)?;
    Ok(path)
}

pub fn begin(state:&Rc<RefCell<AppState>>) {
    let result=(|| -> Result<_> {
        let st=state.borrow();
        let region=st.selection.context("select a region first")?;
        let first=crop(&st.full_image,region,&st.monitors)?;
        ensure!(first.width()>=48 && first.height()>=100,"select a content area at least 48×100 pixels");
        ensure!(first.width() as u64*first.height() as u64<=MAX_PIXELS,"selection exceeds capture size limit");
        Ok((region,st.monitors.clone(),first))
    })();
    match result {
        Ok((region,monitors,first))=>{
            crate::finish_session(state);
            show_controller(region,monitors,first);
        }
        Err(err)=>crate::export::notify(&format!("Scrolling capture: {err}")),
    }
}

fn show_controller(region:GlobalRect,monitors:Vec<Monitor>,initial:RgbaImage) {
    let app=Application::default();
    let window=ApplicationWindow::new(&app);
    window.set_widget_name("jushot-scroll-controller");
    window.add_css_class("jushot-scroll-controller");
    let css=gtk::CssProvider::new();
    css.load_from_data("window.jushot-scroll-controller { background: #191b20; color: #edf0f5; border: 1px solid #41454d; } window.jushot-scroll-controller button { background: transparent; border: 0; color: #e5e8ee; min-height: 30px; padding: 3px 10px; } window.jushot-scroll-controller button:hover { background: #343840; }");
    if let Some(display)=gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display,&css,gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    window.init_layer_shell();
    window.set_namespace("jushot-scroll-control");
    window.set_layer(Layer::Top);
    window.set_keyboard_mode(KeyboardMode::OnDemand);
    window.set_exclusive_zone(-1);
    window.set_anchor(Edge::Top,true);
    window.set_anchor(Edge::Right,true);
    window.set_margin(Edge::Top,36);
    window.set_margin(Edge::Right,36);
    window.set_resizable(false);
    let row=gtk::Box::new(gtk::Orientation::Horizontal,8);
    row.set_margin_start(10);row.set_margin_end(10);
    row.set_margin_top(8);row.set_margin_bottom(8);
    let status=gtk::Label::new(Some("1 frame · Scroll page, then Add"));
    status.set_margin_end(8);
    status.set_max_width_chars(64);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let add=gtk::Button::with_label("+ Add frame");
    let save=gtk::Button::with_label("Save PNG");
    let copy=gtk::Button::with_label("Copy");
    let cancel=gtk::Button::with_label("Cancel");
    for widget in [&add,&save,&copy,&cancel] {widget.add_css_class("flat");}
    row.append(&status);row.append(&add);row.append(&save);row.append(&copy);row.append(&cancel);
    window.set_child(Some(&row));
    let frames=Rc::new(RefCell::new(Some(Frames::new(initial))));
    let working=Rc::new(Cell::new(false));
    {
        let window=window.downgrade();
        let frames=frames.clone();
        let working=working.clone();
        let status=status.clone();
        let add=add.clone();
        add.clone().connect_clicked(move |_| {
            if working.replace(true) {return;}
            add.set_sensitive(false);
            status.set_text("Capturing next frame…");
            if let Some(window)=window.upgrade(){window.set_visible(false);}
            let had_pins=crate::pin::hide_all();
            let (tx,rx)=mpsc::sync_channel(1);
            let monitors=monitors.clone();
            // Transfer the large pixel buffer to the worker without cloning it.
            // The UI only polls the result; it never stitches on the GTK thread.
            let mut frame_data=frames.borrow_mut().take().expect("frames available when idle");
            gtk::glib::timeout_add_local_once(Duration::from_millis(180),move || {
                std::thread::spawn(move||{
                    let result=(|| -> Result<_> {
                        let latest=crate::capture::get_monitors()?;
                        ensure!(latest.len()==monitors.len() && latest.iter().all(|m|monitors.iter().any(|o|o.name==m.name && o.x==m.x && o.y==m.y && o.width==m.width && o.height==m.height && (o.scale-m.scale).abs()<0.0001 && o.transform==m.transform)),"monitor layout changed; finish this capture and restart");
                        let full=crate::capture::capture_all_outputs(&latest)?;
                        let image=crop(&full,region,&latest)?;
                        frame_data.add(image)
                    })();
                    let _=tx.send((frame_data,result));
                });
            });
            let frames=frames.clone();
            let working=working.clone();
            let window=window.clone();
            let status=status.clone();
            let add=add.clone();
            gtk::glib::timeout_add_local(Duration::from_millis(65),move || {
                match rx.try_recv() {
                    Ok((frame_data,result))=>{
                        if had_pins {crate::pin::show_all();}
                        if let Some(window)=window.upgrade(){window.present();}
                        let count=frame_data.count;
                        let height=frame_data.stitched.height();
                        *frames.borrow_mut()=Some(frame_data);
                        match result {
                            Ok((rows,_))=>status.set_text(&format!("{count} frames · {height} px tall (+{rows})")),
                            Err(error)=>status.set_text(&format!("Not added: {error}")),
                        }
                        add.set_sensitive(true);working.set(false);
                        gtk::glib::ControlFlow::Break
                    },
                    Err(mpsc::TryRecvError::Empty)=>gtk::glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected)=>{
                        if had_pins {crate::pin::show_all();}
                        if let Some(window)=window.upgrade(){window.present();}
                        status.set_text("Capture worker exited; the in-progress image could not be recovered");
                        add.set_sensitive(true);working.set(false);
                        gtk::glib::ControlFlow::Break
                    }
                }
            });
        });
    }
    {
        let window=window.downgrade();let frames=frames.clone();let working=working.clone();
        save.connect_clicked(move |_| {
            if working.replace(true){return;}
            let image=frames.borrow_mut().take().expect("frames idle").stitched;
            if let Some(w)=window.upgrade(){w.close();}
            std::thread::spawn(move||{
                match save_image(&image) {
                    Ok(path)=>crate::export::notify(&format!("Saved scrolling screenshot: {}",path.display())),
                    Err(err)=>crate::export::notify(&format!("Scrolling screenshot save failed: {err}")),
                }
            });
        });
    }
    {
        let window=window.downgrade();let frames=frames.clone();let working=working.clone();
        copy.connect_clicked(move |_| {
            if working.replace(true){return;}
            let image=frames.borrow_mut().take().expect("frames idle").stitched;
            if let Some(w)=window.upgrade(){w.close();}
            std::thread::spawn(move||crate::export::copy_clipboard(&image));
        });
    }
    {
        let window=window.downgrade();let working=working.clone();
        cancel.connect_clicked(move |_| {if !working.get(){if let Some(w)=window.upgrade(){w.close();}}});
    }
    window.present();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image_rows(width:u32,height:u32,start:u32)->RgbaImage {
        let mut img=RgbaImage::new(width,height);
        for y in 0..height { for x in 0..width {
            let hash=x.wrapping_add(71).wrapping_mul(0x9E37_79B9)
                ^ (y+start).wrapping_add(7).wrapping_mul(0x85EB_CA6B);
            let v=(hash ^ (hash>>11) ^ (hash>>19)) as u8;
            img.put_pixel(x,y,image::Rgba([v,v.wrapping_add(x as u8),v.wrapping_mul(3),255]));
        }}img
    }
    #[test] fn stitches_exact_scroll_without_duplication(){
        let a=image_rows(130,270,0);let b=image_rows(130,270,92);
        let mut frames=Frames::new(a);
        let (shift,error)=frames.add(b).unwrap();
        assert_eq!(shift,92);assert!(error<1.0);
        assert_eq!(frames.stitched.height(),362);
        assert_eq!(frames.stitched.get_pixel(42,320),image_rows(130,270,92).get_pixel(42,228));
    }
    #[test] fn multiple_frames_keep_the_original_top_and_latest_tail() {
        let first=image_rows(130,270,0);
        let mut frames=Frames::new(first.clone());
        frames.add(image_rows(130,270,92)).unwrap();
        frames.add(image_rows(130,270,170)).unwrap();
        assert_eq!(frames.stitched.height(),440);
        assert_eq!(frames.stitched.get_pixel(47,10),first.get_pixel(47,10));
        assert_eq!(frames.stitched.get_pixel(47,400),image_rows(130,270,170).get_pixel(47,230));
        assert_eq!(frames.count,3);
    }
    #[test] fn rejected_frame_never_mutates_a_successful_capture() {
        let first=image_rows(130,270,0);
        let mut frames=Frames::new(first.clone());
        assert!(frames.add(first.clone()).is_err());
        assert_eq!(frames.stitched,first);
        assert_eq!(frames.count,1);
    }
    #[test] fn rejects_identical_static_frames() {
        let a=image_rows(130,270,0);
        assert!(scroll_shift(&a,&a).is_err());
    }
    #[test] fn rejects_non_matching_frames() {
        let a=image_rows(130,270,0);
        let b=RgbaImage::from_pixel(130,270,image::Rgba([255,255,255,255]));
        assert!(scroll_shift(&a,&b).is_err());
    }
    #[test] fn rejects_resize_and_invalid_regions() {
        assert!(scroll_shift(&RgbaImage::new(200,300),&RgbaImage::new(200,290)).is_err());
    }
}
