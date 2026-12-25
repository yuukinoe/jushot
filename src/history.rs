//! Local history indexes files already saved by Jushot; it never duplicates
//! clipboard-only captures or records an unredacted screenshot behind the UI.
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow};
use image::imageops::FilterType;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::SystemTime;

const MAX_ENTRIES: usize = 250;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind { Image, Video, Animation }
pub(crate) struct Entry {
    pub(crate) path: PathBuf,
    pub(crate) kind: Kind,
    pub(crate) modified: SystemTime,
    pub(crate) bytes: u64,
    thumbnail: Option<image::RgbaImage>,
}
/// The screenshot folder, then the video folder.
pub(crate) fn source_dirs() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return Vec::new(); };
    let videos = std::env::var_os("XDG_VIDEOS_DIR")
        .map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join("Videos"));
    vec![home.join("Pictures/Screenshots"), videos.join("Jushot")]
}
fn is_ours(path: &Path) -> bool {
    // Both output directories may contain files saved by other applications.
    // Only list captures using Jushot's own explicit filename prefix.
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("Jushot_"))
}
/// Saved captures, newest first, without decoding any of them.
pub(crate) fn list_captures() -> Vec<Entry> {
    let mut files = Vec::new();
    for dir in source_dirs() {
        let Ok(read) = fs::read_dir(dir) else { continue; };
        for item in read.flatten() {
            let path = item.path();
            if !is_ours(&path) { continue; }
            let kind = match path.extension().and_then(|s| s.to_str()).map(str::to_ascii_lowercase).as_deref() {
                Some("png" | "jpg" | "jpeg") => Kind::Image,
                Some("gif" | "webp") => Kind::Animation,
                Some("mp4" | "mkv" | "webm") => Kind::Video,
                _ => continue,
            };
            let Ok(meta) = item.metadata() else { continue; };
            if !meta.is_file() || meta.len() == 0 { continue; }
            files.push(Entry { path, kind, modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), bytes: meta.len(), thumbnail: None });
        }
    }
    files.sort_by(|a,b| b.modified.cmp(&a.modified).then_with(|| b.path.cmp(&a.path)));
    files.truncate(MAX_ENTRIES);
    files
}
fn scan() -> Vec<Entry> {
    let mut files = list_captures();
    // Thumbnail decoding happens on a worker, outside the GTK main loop.
    for entry in &mut files {
        if matches!(entry.kind, Kind::Image | Kind::Animation) {
            entry.thumbnail = image::open(&entry.path).ok().map(|img| img.resize(112, 72, FilterType::Triangle).to_rgba8());
        }
    }
    files
}

fn image_preview(img: image::RgbaImage) -> gtk::Picture {
    let w = img.width(); let h = img.height();
    let bytes = gtk::glib::Bytes::from_owned(img.into_raw());
    let texture = gtk::gdk::MemoryTexture::new(w as i32, h as i32,
        gtk::gdk::MemoryFormat::R8g8b8a8, &bytes, (w*4) as usize);
    let picture = gtk::Picture::for_paintable(&texture);
    picture.set_content_fit(gtk::ContentFit::Contain);
    picture.set_size_request(112, 72);
    picture
}
fn open(path: &Path) {
    let file = gtk::gio::File::for_path(path);
    if let Err(error) = gtk::gio::AppInfo::launch_default_for_uri(
        &file.uri(), None::<&gtk::gio::AppLaunchContext>) {
        eprintln!("jushot: could not open {}: {error}", path.display());
    }
}

pub fn show(app: &Application) {
    // Reuse the existing window when the shortcut is pressed repeatedly.
    if let Some(existing) = app.windows().into_iter().find(|w| w.widget_name() == "jushot-history") {
        existing.present(); return;
    }
    let window = ApplicationWindow::new(app);
    window.set_widget_name("jushot-history");
    window.set_title(Some("Jushot · History"));
    window.set_default_size(720, 530);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.set_margin_start(16); column.set_margin_end(16);
    column.set_margin_top(16); column.set_margin_bottom(16);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search saved captures by name…"));
    column.append(&search);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_vexpand(true);
    let rows = gtk::ListBox::new();
    rows.set_selection_mode(gtk::SelectionMode::None);
    rows.add_css_class("boxed-list");
    scroll.set_child(Some(&rows));
    column.append(&scroll);
    let status = gtk::Label::new(Some("Loading saved captures…"));
    status.add_css_class("dim-label");
    status.set_xalign(0.0);
    column.append(&status);
    window.set_child(Some(&column));
    window.present();

    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || { let _ = sender.send(scan()); });
    gtk::glib::timeout_add_local(std::time::Duration::from_millis(60), move || {
        match receiver.try_recv() {
            Ok(entries) => {
                let total = entries.len();
                for entry in entries {
                    let filename = entry.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let row = gtk::ListBoxRow::new();
                    row.set_tooltip_text(Some(&entry.path.to_string_lossy()));
                    let h = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                    h.set_margin_start(10); h.set_margin_end(10);
                    h.set_margin_top(6); h.set_margin_bottom(6);
                    if let Some(img) = entry.thumbnail { h.append(&image_preview(img)); }
                    else {
                        let icon = gtk::Label::new(Some(if entry.kind == Kind::Animation { "ANIM" } else { "VIDEO" }));
                        icon.set_size_request(112, 72);
                        icon.add_css_class("dim-label");
                        h.append(&icon);
                    }
                    let name = gtk::Label::new(Some(&filename));
                    name.set_hexpand(true);
                    name.set_xalign(0.0);
                    name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                    h.append(&name);
                    {
                        let open_button = gtk::Button::with_label("Open");
                        { let path = entry.path.clone(); open_button.connect_clicked(move |_| open(&path)); }
                        h.append(&open_button);
                    }
                    if entry.kind == Kind::Image {
                        let compare_button = gtk::Button::with_label("Compare");
                        compare_button.set_tooltip_text(Some("Open this image in comparison view; select the second image there"));
                        { let path=entry.path.clone(); compare_button.connect_clicked(move |_| {
                            crate::compare::show(&gtk::Application::default(),Some(path.clone()),None);
                        }); }
                        h.append(&compare_button);
                        let pin_button = gtk::Button::with_label("Pin");
                        { let path = entry.path.clone(); pin_button.connect_clicked(move |_| {
                            let path=path.clone();
                            std::thread::spawn(move || {
                                let result=image::open(&path).map(|img|img.to_rgba8());
                                gtk::glib::idle_add_once(move || match result {
                                    Ok(img)=>crate::pin::show(img),
                                    Err(err)=>eprintln!("jushot: pin failed: {err}"),
                                });
                            });
                        }); }
                        h.append(&pin_button);
                        let copy_button = gtk::Button::with_label("Copy");
                        { let path = entry.path.clone(); copy_button.connect_clicked(move |_| {
                            let path=path.clone();
                            std::thread::spawn(move || {
                                match image::open(&path) {
                                    Ok(img) => crate::export::copy_clipboard(&img.to_rgba8()),
                                    Err(error) => eprintln!("jushot: cannot copy {}: {error}",path.display()),
                                }
                            });
                        }); }
                        h.append(&copy_button);
                    }
                    if entry.kind == Kind::Animation {
                        // Copy the file, not a flattened first frame.
                        let copy_button = gtk::Button::with_label("Copy file");
                        let path = entry.path.clone();
                        copy_button.connect_clicked(move |_| {
                            if let Some(display) = gtk::gdk::Display::default() {
                                let file = gtk::gio::File::for_path(&path);
                                let files = gtk::gdk::FileList::from_array(&[file]);
                                let provider = gtk::gdk::ContentProvider::for_value(&files.to_value());
                                if let Err(err) = display.clipboard().set_content(Some(&provider)) {
                                    eprintln!("jushot: cannot copy animation: {err}");
                                }
                            }
                        });
                        h.append(&copy_button);
                    }
                    row.set_child(Some(&h));
                    rows.append(&row);
                }
                status.set_label(&format!("{total} saved captures · Files stay in their original folders · Clipboard-only captures are not stored"));
                let list = rows.clone();
                search.connect_search_changed(move |search| {
                    let term = search.text().to_lowercase();
                    let mut current = list.first_child();
                    while let Some(widget) = current {
                        let next = widget.next_sibling();
                        if let Some(path) = widget.tooltip_text() {
                            widget.set_visible(path.to_lowercase().contains(&term));
                        }
                        current = next;
                    }
                });
                gtk::glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => gtk::glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                status.set_label("Could not load capture history");
                gtk::glib::ControlFlow::Break
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_limits_display_items() { assert!(MAX_ENTRIES >= 100 && MAX_ENTRIES <= 1000); }
    #[test]
    fn does_not_index_other_apps_private_screenshots() {
        assert!(is_ours(Path::new("/home/test/Pictures/Screenshots/Jushot_2026-10-20.png")));
        assert!(!is_ours(Path::new("/home/test/Pictures/Screenshots/OtherApp_2026-10-20.png")));
        assert!(is_ours(Path::new("/home/test/Videos/Jushot/Jushot_2026-10-20.mp4")));
        assert!(is_ours(Path::new("/home/test/Videos/Jushot/Jushot_2026-10-20-animated.gif")));
        assert!(!is_ours(Path::new("/home/test/Videos/Jushot/other_video.mp4")));
    }
}
