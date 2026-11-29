//! Minimal, non-destructive image comparison. The UI loads preview textures
//! off-thread and never modifies the source screenshot files.
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow};
use image::{imageops::FilterType, RgbaImage};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

const MAX_PREVIEW_DIM: u32 = 2400;

fn texture(image:RgbaImage)->gtk::gdk::Texture {
    let width=image.width();let height=image.height();
    let bytes=gtk::glib::Bytes::from_owned(image.into_raw());
    gtk::gdk::MemoryTexture::new(width as i32,height as i32,
        gtk::gdk::MemoryFormat::R8g8b8a8,&bytes,(width*4) as usize).upcast()
}

fn load_preview(path:&Path)->anyhow::Result<RgbaImage> {
    let (width,height)=image::ImageReader::open(path)?.with_guessed_format()?.into_dimensions()?;
    anyhow::ensure!(width>0 && height>0, "empty image");
    anyhow::ensure!(width as u64*height as u64<=120_000_000,"image too large to compare safely");
    let image=image::open(path)?;
    Ok(image.resize(MAX_PREVIEW_DIM,MAX_PREVIEW_DIM,FilterType::Triangle).to_rgba8())
}

#[derive(Clone,Copy)]
enum Side {Left,Right}

fn ask_file(window:&ApplicationWindow, callback:impl Fn(PathBuf)+'static) {
    let dialog=gtk::FileChooserNative::new(
        Some("Select screenshot"),Some(window),gtk::FileChooserAction::Open,
        Some("Open"),Some("Cancel"),
    );
    let filter=gtk::FileFilter::new();
    filter.set_name(Some("Images (PNG, JPEG, WebP)"));
    for pattern in ["*.png","*.PNG","*.jpg","*.jpeg","*.webp"]{filter.add_pattern(pattern);}
    dialog.add_filter(&filter);
    dialog.connect_response(move |dialog,response| {
        if response==gtk::ResponseType::Accept {
            if let Some(path)=dialog.file().and_then(|file|file.path()) {callback(path);}
        }
        dialog.destroy();
    });
    dialog.show();
}

pub fn show(app:&Application,first:Option<PathBuf>,second:Option<PathBuf>) {
    // Independent compare windows are useful for comparing multiple iterations.
    let window=ApplicationWindow::new(app);
    window.set_widget_name("jushot-compare");
    window.add_css_class("jushot-compare");
    let css=gtk::CssProvider::new();
    css.load_from_data("window.jushot-compare { background: #181a1f; color: #e9ecf2; } window.jushot-compare button { min-height: 30px; background: #26292f; color: #e9ecf2; border: 1px solid #3b4048; box-shadow: none; } window.jushot-compare button:hover { background: #333740; } window.jushot-compare picture { background: #111216; }");
    if let Some(display)=gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display,&css,gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    window.set_title(Some("Jushot · Compare screenshots"));
    window.set_default_size(1000,680);
    let root=gtk::Box::new(gtk::Orientation::Vertical,8);
    root.set_margin_start(12);root.set_margin_end(12);
    root.set_margin_top(12);root.set_margin_bottom(12);
    let toolbar=gtk::Box::new(gtk::Orientation::Horizontal,8);
    let open_left=gtk::Button::with_label("Open left…");
    let open_right=gtk::Button::with_label("Open right…");
    let mode=gtk::ToggleButton::with_label("Overlay");
    let alpha=gtk::Scale::with_range(gtk::Orientation::Horizontal,0.0,100.0,1.0);
    alpha.set_value(50.0);alpha.set_size_request(160,-1);
    alpha.set_tooltip_text(Some("Overlay: opacity of right screenshot"));
    alpha.set_sensitive(false);
    toolbar.append(&open_left);toolbar.append(&open_right);
    toolbar.append(&mode);
    toolbar.append(&gtk::Label::new(Some("Blend")));
    toolbar.append(&alpha);
    root.append(&toolbar);

    let stack=gtk::Stack::new();
    stack.set_hexpand(true);stack.set_vexpand(true);
    let left=gtk::Picture::new();let right=gtk::Picture::new();
    left.set_content_fit(gtk::ContentFit::Contain);right.set_content_fit(gtk::ContentFit::Contain);
    left.set_hexpand(true);left.set_vexpand(true);
    right.set_hexpand(true);right.set_vexpand(true);
    let paned=gtk::Paned::new(gtk::Orientation::Horizontal);
    paned.set_wide_handle(true);
    paned.set_start_child(Some(&left));paned.set_end_child(Some(&right));
    paned.set_resize_start_child(true);paned.set_resize_end_child(true);
    paned.set_shrink_start_child(false);paned.set_shrink_end_child(false);
    stack.add_named(&paned,Some("side-by-side"));
    let base=gtk::Picture::new();let top=gtk::Picture::new();
    // For overlay comparisons both pictures must occupy precisely the same
    // region, including when the original dimensions differ.
    base.set_content_fit(gtk::ContentFit::Fill);
    top.set_content_fit(gtk::ContentFit::Fill);
    for picture in [&base,&top] {
        picture.set_hexpand(true);picture.set_vexpand(true);
        picture.set_halign(gtk::Align::Fill);picture.set_valign(gtk::Align::Fill);
    }
    top.set_opacity(0.5);
    let overlay=gtk::Overlay::new();
    overlay.set_child(Some(&base));overlay.add_overlay(&top);
    stack.add_named(&overlay,Some("overlay"));
    stack.set_visible_child_name("side-by-side");
    root.append(&stack);
    let status=gtk::Label::new(Some("Choose two screenshots to compare · original files are untouched"));
    status.set_xalign(0.0);status.add_css_class("dim-label");
    root.append(&status);
    window.set_child(Some(&root));
    {
        let stack=stack.clone();let alpha=alpha.clone();
        mode.connect_toggled(move |button| {
            let active=button.is_active();
            stack.set_visible_child_name(if active {"overlay"} else {"side-by-side"});
            alpha.set_sensitive(active);
        });
    }
    {let top=top.clone();alpha.connect_value_changed(move |scale| top.set_opacity(scale.value()/100.0));}
    let sides=Rc::new([Cell::new(false),Cell::new(false)]);
    let revisions=Rc::new([Cell::new(0_u64),Cell::new(0_u64)]);
    let choose:Rc<dyn Fn(Side,PathBuf)>=Rc::new({
        let status=status.clone();let sides=sides.clone();let revisions=revisions.clone();
        move |side,path| {
            let slot=if matches!(side,Side::Left){0}else{1};
            let revision=revisions[slot].get().wrapping_add(1);
            revisions[slot].set(revision);
            let (tx,rx)=mpsc::sync_channel(1);
            status.set_text(&format!("Loading {}…",path.display()));
            std::thread::spawn(move ||{let image=load_preview(&path);let _=tx.send((path,image));});
            let status=status.clone();let sides=sides.clone();let revisions=revisions.clone();
            let a=if matches!(side,Side::Left){left.clone()}else{right.clone()};
            let b=if matches!(side,Side::Left){base.clone()}else{top.clone()};
            gtk::glib::timeout_add_local(Duration::from_millis(60),move||{
                // A slower previous load must never replace the user's newer
                // image selection or overwrite the current status text.
                if revisions[slot].get()!=revision { return gtk::glib::ControlFlow::Break; }
                match rx.try_recv() {
                    Ok((path,result))=>{
                        match result {
                            Ok(img)=>{
                                let dims=img.dimensions();let tex=texture(img);
                                a.set_paintable(Some(&tex));b.set_paintable(Some(&tex));
                                sides[if matches!(side,Side::Left){0}else{1}].set(true);
                                status.set_text(&format!("Loaded {} (preview {}×{}) · {} side(s) ready",path.display(),dims.0,dims.1,sides.iter().filter(|b|b.get()).count()));
                            }
                            Err(err)=>status.set_text(&format!("Cannot load {}: {err}",path.display())),
                        }
                        gtk::glib::ControlFlow::Break
                    }
                    Err(mpsc::TryRecvError::Empty)=>gtk::glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected)=>{
                        status.set_text("Image loading failed");gtk::glib::ControlFlow::Break
                    }
                }
            });
        }
    });
    {
        let window=window.clone();let choose=choose.clone();
        open_left.connect_clicked(move |_| {
            let choose=choose.clone();ask_file(&window,move|p|choose(Side::Left,p));
        });
    }
    {
        let window=window.clone();let choose=choose.clone();
        open_right.connect_clicked(move |_| {
            let choose=choose.clone();ask_file(&window,move|p|choose(Side::Right,p));
        });
    }
    window.present();
    if let Some(first)=first {choose(Side::Left,first);}
    if let Some(second)=second {choose(Side::Right,second);}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn bounds_preview_dimensions() {
        let img=RgbaImage::new(4400,2200);
        let preview=image::DynamicImage::ImageRgba8(img).resize(MAX_PREVIEW_DIM,MAX_PREVIEW_DIM,FilterType::Triangle);
        assert_eq!(preview.width(),2400);
        assert_eq!(preview.height(),1200);
    }
}
