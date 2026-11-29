//! Small native post-recording editor. The original MP4 is always preserved.
//! Playback is GTK4 MediaStream/GStreamer; FFmpeg handles frame-accurate-ish
//! trimmed export on a worker so neither seeking nor encoding blocks GTK.
use anyhow::{bail, Context, Result};
use crate::animation::{self, AnimationFormat};
use gtk::glib;
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow};
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const MIN_TRIM: f64 = 0.15;
const TRACK_PAD: f64 = 18.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct TrimRange {
    start: f64,
    end: f64,
    duration: f64,
}

impl TrimRange {
    fn new(duration: f64) -> Result<Self> {
        if !duration.is_finite() || duration < MIN_TRIM {
            bail!("Recording is too short to trim or has an invalid duration");
        }
        Ok(Self { start: 0.0, end: duration, duration })
    }
    fn set_start(&mut self, at: f64) {
        if at.is_finite() { self.start = at.clamp(0.0, self.end - MIN_TRIM); }
    }
    fn set_end(&mut self, at: f64) {
        if at.is_finite() { self.end = at.clamp(self.start + MIN_TRIM, self.duration); }
    }
    fn changed(&self) -> bool {
        self.start > 0.01 || self.end < self.duration - 0.01
    }
    fn length(&self) -> f64 { self.end - self.start }
}

#[derive(Clone, Copy)]
enum DragPart { In, Out, Playhead }

struct Timeline {
    trim: TrimRange,
    playhead: f64,
    drag: Option<(DragPart, f64)>,
}

fn format_time(seconds: f64) -> String {
    let millis = (seconds.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}.{:03}", millis / 60_000, millis / 1000 % 60, millis % 1000)
}
fn px_at(t: f64, duration: f64, width: f64) -> f64 {
    TRACK_PAD + (t / duration) * (width - 2.0 * TRACK_PAD).max(1.0)
}
fn time_at(x: f64, duration: f64, width: f64) -> f64 {
    ((x - TRACK_PAD) / (width - 2.0 * TRACK_PAD).max(1.0)).clamp(0.0, 1.0) * duration
}

fn duration_from_ffprobe(path: &Path) -> Result<f64> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=noprint_wrappers=1:nokey=1"])
        .arg(path).output().context("ffprobe is not installed")?;
    if !out.status.success() { bail!("ffprobe could not read this recording"); }
    let seconds: f64 = String::from_utf8_lossy(&out.stdout).trim().parse()
        .context("ffprobe returned an invalid video duration")?;
    TrimRange::new(seconds)?;
    Ok(seconds)
}

fn choose_clip_path(original: &Path) -> Result<(PathBuf, PathBuf)> {
    let dir = original.parent().context("Recording has no parent folder")?;
    let stem = original.file_stem().context("Recording has no filename")?.to_string_lossy();
    for index in 0..1000 {
        let postfix = if index == 0 { String::new() } else { format!("-{index}") };
        let base = format!("{stem}-trimmed{postfix}");
        let final_path = dir.join(format!("{base}.mp4"));
        let temp_path = dir.join(format!(".{base}.partial.mp4"));
        if !final_path.exists() && !temp_path.exists() { return Ok((final_path, temp_path)); }
    }
    bail!("Too many trimmed clips with the same filename")
}

fn render_trim(original: &Path, trim: TrimRange, cancel: &AtomicBool) -> Result<PathBuf> {
    if cancel.load(Ordering::Relaxed) { bail!("Trim canceled"); }
    let (finished, partial) = choose_clip_path(original)?;
    let log = partial.with_extension("ffmpeg.log");
    let log_file = fs::File::create(&log).context("Cannot create temporary encoding log")?;
    // Seek before the input for faster decoding; with re-encoding FFmpeg decodes
    // forward to the requested timestamp instead of just copying keyframes.
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-n", "-ss"])
        .arg(format!("{:.3}", trim.start))
        .arg("-i").arg(original)
        .arg("-t").arg(format!("{:.3}", trim.length()))
        .args(["-map", "0:v:0", "-map", "0:a?", "-c:v", "libx264",
            "-preset", "veryfast", "-crf", "19", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"])
        .arg(&partial)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(log_file));
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => { let _ = fs::remove_file(&log); return Err(error).context("Cannot start FFmpeg"); }
    };
    let outcome = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            break Err(anyhow::anyhow!("Trim canceled"));
        }
        match child.try_wait() {
            Ok(Some(exit)) if exit.success() => break Ok(()),
            Ok(Some(exit)) => {
                let error = fs::read_to_string(&log).unwrap_or_default();
                break Err(anyhow::anyhow!("FFmpeg failed ({exit}): {}", error.trim()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(85)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(error).context("Cannot check FFmpeg export status");
            }
        }
    };
    let _ = fs::remove_file(&log);
    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&partial);
        bail!("Trim canceled");
    }
    if let Err(error) = outcome {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    if !fs::metadata(&partial).is_ok_and(|meta| meta.len() > 0) {
        let _ = fs::remove_file(&partial);
        bail!("FFmpeg produced an empty clip");
    }
    // Do not accidentally overwrite an existing clip if another process made
    // the same name during the export. hard_link is atomic / no-replace.
    if let Err(error) = fs::hard_link(&partial, &finished) {
        let _ = fs::remove_file(&partial);
        return Err(error).context("Cannot safely save trimmed clip");
    }
    let _ = fs::remove_file(&partial);
    Ok(finished)
}

fn copy_video_file(path: &Path) -> Result<()> {
    let display = gtk::gdk::Display::default().context("No GTK display")?;
    let file = gtk::gio::File::for_path(path);
    let files = gtk::gdk::FileList::from_array(&[file]);
    let provider = gtk::gdk::ContentProvider::for_value(&files.to_value());
    display.clipboard().set_content(Some(&provider))?;
    Ok(())
}

fn open_externally(path: &Path) {
    let path = path.to_path_buf();
    // The app stays alive between captures, so reap helpers instead of
    // accumulating child processes whose handles were dropped.
    std::thread::spawn(move || {
        if let Err(error) = Command::new("xdg-open").arg(&path).stdin(Stdio::null())
            .stdout(Stdio::null()).stderr(Stdio::null()).status() {
            eprintln!("jushot: cannot open {}: {error}", path.display());
        }
    });
}

fn create_button(label: &str, css: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class(css);
    button.set_focus_on_click(false);
    button
}

fn update_timeline_labels(t: &Timeline, in_label: &gtk::Label, out_label: &gtk::Label,
    selection_label: &gtk::Label, trim_button: &gtk::Button, busy: bool, format: u32) {
    in_label.set_label(&format!("IN  {}", format_time(t.trim.start)));
    out_label.set_label(&format!("OUT  {}", format_time(t.trim.end)));
    selection_label.set_label(&format!("{} selected", format_time(t.trim.length())));
    trim_button.set_sensitive(!busy && (format != 0 || t.trim.changed()));
}

fn styling() {
    let css = gtk::CssProvider::new();
    css.load_from_data(r#"
        window.jushot-review { background-color: #121419; color: #e9ebef; }
        box.jushot-review-root { padding: 14px 16px 14px; }
        label.jushot-title { color: #eceef2; font-size: 15px; font-weight: 650; }
        label.jushot-subtitle { color: #9299a7; font-size: 11px; }
        label.jushot-time { color: #aab1bd; font-size: 10px; font-weight: 500; font-family: monospace; }
        label.jushot-status { color: #9ca5b2; font-size: 11px; }
        video.jushot-preview { background: #07080b; border-radius: 10px; }
        button.jushot-secondary { background: #22252c; color: #dce0e7; padding: 6px 9px;
            border-radius: 8px; border: 1px solid #393e48; box-shadow: none; }
        button.jushot-secondary:hover { background: #373d48; }
        button.jushot-primary { background: #d9dce2; color: #171a21; padding: 6px 12px;
            border-radius: 8px; border: none; box-shadow: none; font-weight: 700; }
        button.jushot-primary:hover { background: #f2f3f5; }
        button.jushot-primary:disabled { opacity: 0.32; }
        button.jushot-quiet { background: transparent; color: #aeb5c1; border: none;
            padding: 5px 7px; box-shadow: none; }
        button.jushot-quiet:hover { background: #252a33; }
        dropdown.jushot-export-option { background: #22252c; color: #dce0e7;
            border: 1px solid #393e48; border-radius: 8px; padding: 2px 4px; }
    "#);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

/// Open only after wf-recorder has finished writing its container trailer.
/// Failures to probe or preview never remove the original recording.
pub fn show(app: &Application, original: PathBuf) {
    // ffprobe can block while reading a slow or damaged file. Do not stall
    // the GTK main thread (including stop/start actions) to open a preview.
    let input = original.clone();
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let result = duration_from_ffprobe(&input).map_err(|error| format!("{error:#}"));
        let _ = sender.send(result);
    });
    let app = app.clone();
    glib::timeout_add_local(Duration::from_millis(75), move || {
        match receiver.try_recv() {
            Ok(Ok(duration)) => show_ready(&app, original.clone(), duration),
            Ok(Err(error)) => {
                eprintln!("jushot: cannot open recording editor: {error}");
                crate::recording::notify(&format!("Recording saved; preview unavailable: {error}"));
            }
            Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                crate::recording::notify("Recording saved, but video probing stopped unexpectedly");
            }
        }
        glib::ControlFlow::Break
    });
}

fn show_ready(app: &Application, original: PathBuf, duration: f64) {
    let trim = match TrimRange::new(duration) { Ok(range) => range, Err(_) => return };
    styling();
    let window = ApplicationWindow::new(app);
    window.set_title(Some("Jushot · Recording"));
    window.add_css_class("jushot-review");
    window.set_default_size(780, 545);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
    root.add_css_class("jushot-review-root");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let headings = gtk::Box::new(gtk::Orientation::Vertical, 3);
    let title = gtk::Label::new(Some("Recording saved"));
    title.add_css_class("jushot-title");
    title.set_halign(gtk::Align::Start);
    let filename = original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "recording.mp4".to_owned());
    let subtitle = gtk::Label::new(Some(&filename));
    subtitle.add_css_class("jushot-subtitle");
    subtitle.set_halign(gtk::Align::Start);
    subtitle.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    headings.append(&title);
    headings.append(&subtitle);
    headings.set_hexpand(true);
    header.append(&headings);
    let folder = create_button("Open folder", "jushot-quiet");
    let parent = original.parent().unwrap_or(&original).to_path_buf();
    folder.connect_clicked(move |_| open_externally(&parent));
    header.append(&folder);
    root.append(&header);

    let media = gtk::MediaFile::for_filename(&original);
    let video = gtk::Video::for_media_stream(Some(&media));
    video.add_css_class("jushot-preview");
    video.set_hexpand(true);
    video.set_vexpand(true);
    video.set_size_request(500, 250);
    video.set_autoplay(false);
    root.append(&video);

    let timeline_state = Rc::new(RefCell::new(Timeline { trim, playhead: 0.0, drag: None }));
    // GTK Video already provides play/pause, seek and time controls.
    // The trim strip only needs two precise boundary actions, not a second player.
    let tools = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let in_button = create_button("Set in", "jushot-quiet");
    let out_button = create_button("Set out", "jushot-quiet");
    in_button.set_tooltip_text(Some("Start the clip at the current video position"));
    out_button.set_tooltip_text(Some("End the clip at the current video position"));
    tools.append(&in_button);
    tools.append(&out_button);

    let labels = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let in_label = gtk::Label::new(None);
    let selected_label = gtk::Label::new(None);
    let out_label = gtk::Label::new(None);
    for label in [&in_label, &selected_label, &out_label] { label.add_css_class("jushot-time"); }
    out_label.set_hexpand(true);
    out_label.set_halign(gtk::Align::End);
    labels.append(&in_label);
    labels.append(&out_label);

    let timeline = gtk::DrawingArea::new();
    timeline.set_content_height(42);
    timeline.set_hexpand(true);
    {
        let state = timeline_state.clone();
        timeline.set_draw_func(move |_, cr, width, height| {
            let t = state.borrow();
            let w = width as f64;
            let y = height as f64 / 2.0;
            let start = px_at(t.trim.start, t.trim.duration, w);
            let end = px_at(t.trim.end, t.trim.duration, w);
            let head = px_at(t.playhead, t.trim.duration, w);
            cr.set_source_rgb(0.16, 0.18, 0.22);
            cr.rectangle(TRACK_PAD, y - 4.0, (w - TRACK_PAD * 2.0).max(1.0), 8.0);
            let _ = cr.fill();
            cr.set_source_rgb(0.52, 0.56, 0.62);
            cr.rectangle(start, y - 4.0, (end - start).max(0.0), 8.0);
            let _ = cr.fill();
            for x in [start, end] {
                cr.set_source_rgb(0.92, 0.94, 0.98);
                cr.rectangle(x - 4.0, y - 13.0, 8.0, 26.0);
                let _ = cr.fill();
                cr.set_source_rgb(0.32, 0.37, 0.45);
                cr.rectangle(x - 1.0, y - 6.0, 2.0, 12.0);
                let _ = cr.fill();
            }
            cr.set_source_rgb(0.89, 0.79, 0.83);
            cr.set_line_width(2.0);
            cr.move_to(head, y - 15.0);
            cr.line_to(head, y + 15.0);
            let _ = cr.stroke();
        });
    }
    timeline.set_tooltip_text(Some("Drag the edge handles to trim; click the track to seek"));
    root.append(&timeline);
    root.append(&labels);
    selected_label.set_hexpand(true);
    selected_label.set_halign(gtk::Align::End);
    tools.append(&selected_label);
    let status = gtk::Label::new(Some("Original file saved · Adjust handles to create a shorter clip"));
    status.add_css_class("jushot-status");
    status.set_halign(gtk::Align::Start);
    status.set_wrap(true);
    root.append(&status);
    {
        let status = status.clone();
        media.connect_error_notify(move |stream| {
            if let Some(error) = stream.error() {
                status.set_label(&format!("Preview unavailable ({error}). Use Open video for your system player."));
            }
        });
    }

    // Export configuration stays beneath the timeline rather than creating
    // another dialog. MP4 uses the selected trim; animated formats can also
    // export the full recording and deliberately omit audio.
    let export_options = gtk::Box::new(gtk::Orientation::Horizontal, 9);
    let format_choice = gtk::DropDown::from_strings(&["MP4 (trim)", "GIF", "Animated WebP"]);
    let rate_choice = gtk::DropDown::from_strings(&["8 fps", "12 fps", "18 fps", "24 fps"]);
    rate_choice.set_selected(1);
    let size_choice = gtk::DropDown::from_strings(&["480 px", "720 px", "960 px", "Original size"]);
    size_choice.set_selected(1);
    for dropdown in [&format_choice, &rate_choice, &size_choice] {
        dropdown.add_css_class("jushot-export-option");
        export_options.append(dropdown);
    }
    export_options.set_halign(gtk::Align::Start);
    tools.append(&export_options);
    root.append(&tools);
    let export_kind = Rc::new(Cell::new(0u32));
    // MP4 is the default. Only reveal animation-specific settings when the
    // user explicitly selects GIF or WebP; disabled controls still clutter UI.
    rate_choice.set_visible(false);
    size_choice.set_visible(false);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let open = create_button("Open video", "jushot-quiet");
    let copy = create_button("Copy file", "jushot-quiet");
    let save = create_button("Save clip", "jushot-primary");
    open.set_tooltip_text(Some("Open the latest saved video in your default player"));
    copy.set_tooltip_text(Some("Copy the saved video file to the clipboard"));
    save.set_tooltip_text(Some("Drag trim handles first; the original video is already saved"));
    footer.append(&open);
    footer.append(&copy);
    save.set_hexpand(true);
    save.set_halign(gtk::Align::End);
    footer.append(&save);
    root.append(&footer);
    window.set_child(Some(&root));

    {
        let chosen = export_kind.clone();
        let save_button = save.clone();
        let timeline_state = timeline_state.clone();
        let (rate, size) = (rate_choice.clone(), size_choice.clone());
        let (in_label, out_label, selected_label) = (in_label.clone(), out_label.clone(), selected_label.clone());
        format_choice.connect_selected_notify(move |drop| {
            let format = drop.selected();
            chosen.set(format);
            rate.set_visible(format != 0);
            size.set_visible(format != 0);
            save_button.set_label(match format {
                1 => "Export GIF", 2 => "Export WebP", _ => "Save clip",
            });
            update_timeline_labels(&timeline_state.borrow(), &in_label, &out_label,
                &selected_label, &save_button, false, format);
        });
    }

    let displayed_file = Rc::new(RefCell::new(original.clone()));
    {
        let file = displayed_file.clone();
        open.connect_clicked(move |_| open_externally(&file.borrow()));
    }
    {
        let file = displayed_file.clone();
        let status = status.clone();
        copy.connect_clicked(move |_| match copy_video_file(&file.borrow()) {
            Ok(()) => status.set_label("Video file copied — paste it in your file manager or chat."),
            Err(err) => status.set_label(&format!("Could not copy file: {err}")),
        });
    }
    update_timeline_labels(&timeline_state.borrow(), &in_label, &out_label, &selected_label, &save, false, export_kind.get());

    for (button, is_in) in [(in_button, true), (out_button, false)] {
        let state = timeline_state.clone();
        let area = timeline.clone();
        let (start_label, end_label, selected, save_btn) = (in_label.clone(), out_label.clone(), selected_label.clone(), save.clone());
        let export_kind = export_kind.clone();
        button.connect_clicked(move |_| {
            let mut s = state.borrow_mut();
            let position = s.playhead;
            if is_in { s.trim.set_start(position); } else { s.trim.set_end(position); }
            update_timeline_labels(&s, &start_label, &end_label, &selected, &save_btn, false, export_kind.get());
            area.queue_draw();
        });
    }
    {
        let gesture = gtk::GestureDrag::new();
        let last_seek = Rc::new(Cell::new(None::<Instant>));
        let state = timeline_state.clone();
        let media_start = media.clone();
        let area = timeline.clone();
        let (start_label, end_label, selected, save_btn) = (in_label.clone(), out_label.clone(), selected_label.clone(), save.clone());
        let export_kind_for_begin = Rc::clone(&export_kind);
        gesture.connect_drag_begin(move |_, x, _| {
            let mut t = state.borrow_mut();
            let w = area.width() as f64;
            let lo = px_at(t.trim.start, t.trim.duration, w);
            let hi = px_at(t.trim.end, t.trim.duration, w);
            let part = if (x - lo).abs() < 14.0 && (x - lo).abs() <= (x - hi).abs() {
                DragPart::In
            } else if (x - hi).abs() < 14.0 { DragPart::Out } else { DragPart::Playhead };
            t.drag = Some((part, x));
            let at = time_at(x, t.trim.duration, w);
            match part {
                DragPart::In => t.trim.set_start(at),
                DragPart::Out => t.trim.set_end(at),
                DragPart::Playhead => {
                    t.playhead = at;
                    media_start.pause();
                    media_start.seek((at * 1_000_000.0) as i64);
                }
            }
            update_timeline_labels(&t, &start_label, &end_label, &selected, &save_btn, false, export_kind_for_begin.get());
            area.queue_draw();
        });
        let state = timeline_state.clone();
        let media_update = media.clone();
        let seek_time = last_seek.clone();
        let area = timeline.clone();
        let (start_label, end_label, selected, save_btn) = (in_label.clone(), out_label.clone(), selected_label.clone(), save.clone());
        let export_kind = export_kind.clone();
        gesture.connect_drag_update(move |_, dx, _| {
            let mut t = state.borrow_mut();
            if let Some((part, origin)) = t.drag {
                let at = time_at(origin + dx, t.trim.duration, area.width() as f64);
                match part {
                    DragPart::In => { t.trim.set_start(at); t.playhead = t.trim.start; },
                    DragPart::Out => { t.trim.set_end(at); t.playhead = t.trim.end; },
                    DragPart::Playhead => t.playhead = at,
                }
                media_update.pause();
                // Keep live preview, but don't flood GStreamer with a seek
                // for every high-frequency mouse event.
                if seek_time.get().is_none_or(|at| at.elapsed() >= Duration::from_millis(85)) {
                    media_update.seek((t.playhead * 1_000_000.0) as i64);
                    seek_time.set(Some(Instant::now()));
                }
                update_timeline_labels(&t, &start_label, &end_label, &selected, &save_btn, false, export_kind.get());
                area.queue_draw();
            }
        });
        let state = timeline_state.clone();
        let media_end = media.clone();
        gesture.connect_drag_end(move |_, _, _| {
            let mut t = state.borrow_mut();
            if t.drag.take().is_some() {
                // Always show the exact final frame, even when last motion
                // was throttled above.
                media_end.seek((t.playhead * 1_000_000.0) as i64);
            }
        });
        timeline.add_controller(gesture);
    }

    let exporting = Rc::new(Cell::new(false));
    let canceled = Arc::new(AtomicBool::new(false));
    {
        let canceled = canceled.clone();
        window.connect_close_request(move |_| {
            canceled.store(true, Ordering::Relaxed);
            glib::Propagation::Proceed
        });
    }
    {
        let state = timeline_state.clone();
        let file = displayed_file.clone();
        let (start_label, end_label, selected) = (in_label.clone(), out_label.clone(), selected_label.clone());
        let status = status.clone();
        let export_button = save.clone();
        let busy = exporting.clone();
        let canceled = canceled.clone();
        let original = original.clone();
        let format = export_kind.clone();
        let rate = rate_choice.clone();
        let size = size_choice.clone();
        save.connect_clicked(move |_| {
            if busy.get() { return; }
            let trim = state.borrow().trim;
            let kind = format.get();
            if kind == 0 && !trim.changed() { return; }
            busy.set(true);
            canceled.store(false, Ordering::Relaxed);
            export_button.set_sensitive(false);
            export_button.set_label("Exporting…");
            status.set_label("Exporting selected range — the original recording is preserved.");
            let (tx, rx) = mpsc::channel();
            let input = original.clone();
            let canceled_worker = canceled.clone();
            let fps = [8, 12, 18, 24][(rate.selected() as usize).min(3)];
            let width = [480, 720, 960, 0][(size.selected() as usize).min(3)];
            std::thread::spawn(move || {
                let result = match kind {
                    0 => render_trim(&input, trim, &canceled_worker),
                    1 | 2 => animation::render(&input, trim.start, trim.length(),
                        if kind == 1 { AnimationFormat::Gif } else { AnimationFormat::Webp },
                        fps, width, &canceled_worker),
                    _ => Err(anyhow::anyhow!("Unsupported export format")),
                };
                let _ = tx.send(result.map_err(|err| format!("{err:#}")));
            });
            let status = status.clone();
            let file = file.clone();
            let export_button = export_button.clone();
            let busy = busy.clone();
            let state = state.clone();
            let format = format.clone();
            let (start_label, end_label, selected) = (start_label.clone(), end_label.clone(), selected.clone());
            glib::timeout_add_local(Duration::from_millis(100), move || {
                match rx.try_recv() {
                    Ok(Ok(path)) => {
                        *file.borrow_mut() = path.clone();
                        status.set_label(&format!("Saved: {} · Open video and Copy file now use this version", path.file_name().unwrap_or_default().to_string_lossy()));
                    }
                    Ok(Err(error)) => status.set_label(&format!("Export failed: {error}")),
                    Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected) => status.set_label("Export process exited unexpectedly"),
                }
                busy.set(false);
                export_button.set_label(match format.get() {
                    1 => "Export GIF", 2 => "Export WebP", _ => "Save clip",
                });
                update_timeline_labels(&state.borrow(), &start_label, &end_label,
                    &selected, &export_button, false, format.get());
                glib::ControlFlow::Break
            });
        });
    }
    {
        let state = timeline_state.clone();
        let area = timeline.clone();
        let win = window.clone();
        glib::timeout_add_local(Duration::from_millis(75), move || {
            if !win.is_visible() { return glib::ControlFlow::Break; }
            let mut t = state.borrow_mut();
            if t.drag.is_none() {
                let previous = t.playhead;
                let current = (media.timestamp().max(0) as f64 / 1_000_000.0).min(t.trim.duration);
                t.playhead = current;
                if media.is_playing() && current >= t.trim.end - 0.02 {
                    media.pause();
                    media.seek((t.trim.start * 1_000_000.0) as i64);
                    t.playhead = t.trim.start;
                }
                // If playback is idle there is no reason to repaint a 820px
                // timeline 13 times a second.
                if (t.playhead - previous).abs() > 0.015 || media.is_playing() {
                    area.queue_draw();
                }
            }
            glib::ControlFlow::Continue
        });
    }
    window.present();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trim_start_end_clamped() {
        let mut t = TrimRange::new(10.0).unwrap();
        t.set_start(4.0);
        assert_eq!(t.start, 4.0);
        t.set_end(3.0);
        assert!((t.end - 4.0 - MIN_TRIM).abs() < 1e-9);
        t.set_start(99.0);
        assert!(t.start <= t.end - MIN_TRIM);
        t.set_end(1000.0);
        assert_eq!(t.end, 10.0);
    }
    #[test]
    fn unedited_full_clip_is_not_changed() {
        let mut t = TrimRange::new(5.0).unwrap();
        assert!(!t.changed());
        t.set_end(4.0);
        assert!(t.changed());
    }
    #[test]
    fn rejects_unusable_durations() {
        assert!(TrimRange::new(f64::NAN).is_err());
        assert!(TrimRange::new(0.0).is_err());
        assert!(TrimRange::new(25.0).is_ok());
    }
    #[test]
    fn clip_filenames_do_not_overwrite_existing_copies() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("recording.mp4");
        let (first, _) = choose_clip_path(&source).unwrap();
        std::fs::write(&first, b"saved clip").unwrap();
        let (second, partial) = choose_clip_path(&source).unwrap();
        assert_eq!(second.file_name().unwrap().to_str().unwrap(), "recording-trimmed-1.mp4");
        assert_ne!(first, second);
        assert_ne!(partial, second);
    }
    #[test]
    fn mapping_clamps_to_timeline() {
        assert_eq!(time_at(-100.0, 60.0, 400.0), 0.0);
        assert_eq!(time_at(500.0, 60.0, 400.0), 60.0);
        assert!((time_at(px_at(35.0, 60.0, 400.0), 60.0, 400.0) - 35.0).abs() < 1e-8);
    }
}
