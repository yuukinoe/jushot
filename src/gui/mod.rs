//! `jushot --gui`: a ShareX-style main window built with GPUI.
//!
//! This process never captures anything itself. Every tool starts `jushot`
//! again with the matching flags (see `launch`), so captures behave the same
//! as from a keyboard shortcut.
mod icons;
mod launch;
mod library;
mod settings;
mod view;

use crate::recording::RecordingSettings;
use crate::session_signal;
use anyhow::Result;
use gpui::{
    actions, prelude::*, px, size, App, AsyncApp, Bounds, Context, Entity, FocusHandle, KeyBinding,
    QuitMode, SharedString, TitlebarOptions, WeakEntity, WindowBounds, WindowOptions,
};
use launch::Tool;
use library::{Capture, Filter, Thumbnail};
use settings::GuiSettings;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

const WINDOW_APP_ID: &str = "com.jukis.jushot.gui";
/// Time for the compositor to remove this window, including its closing
/// animation, before the capture reads the screen.
const HIDE_TIME: Duration = Duration::from_millis(if cfg!(target_os = "linux") { 600 } else { 300 });
/// How long a capture may take to begin after its command returned. The first
/// one also starts the resident process.
const START_TIMEOUT: Duration = Duration::from_secs(5);
const SAVE_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(150);
const REFRESH: Duration = Duration::from_secs(2);

actions!(jushot, [FocusNext, FocusPrevious]);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page { Captures, Settings }

/// A thumbnail stays valid only while the file is unchanged.
struct CachedThumbnail { modified: SystemTime, content: Option<Thumbnail> }

pub struct MainWindow {
    page: Page,
    settings: GuiSettings,
    recording: RecordingSettings,
    captures: Vec<Capture>,
    thumbnails: HashMap<PathBuf, CachedThumbnail>,
    loaded: bool,
    filter: Filter,
    search: String,
    search_focus: FocusHandle,
    /// The newest pick comes last. Two images can be compared.
    selected: Vec<PathBuf>,
    /// This window started a capture that has not ended.
    capturing: bool,
    /// The resident reports a capture or recording, whoever started it.
    busy: bool,
    /// The resident saves files in the background after a capture has ended.
    select_new_until: Option<Instant>,
    message: Option<(SharedString, bool)>,
    bounds: WindowBounds,
}

/// Open the window and block until the user closes it.
pub fn run() -> Result<()> {
    let failure = Rc::new(RefCell::new(None));
    let reported = failure.clone();
    gpui_platform::application()
        .with_assets(icons::Icons)
        // Hiding for a capture closes the window, which must not end the app.
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            cx.bind_keys([KeyBinding::new("tab", FocusNext, None), KeyBinding::new("shift-tab", FocusPrevious, None)]);
            let bounds = WindowBounds::Windowed(Bounds::centered(None, size(px(1080.), px(720.)), cx));
            let main = cx.new(|cx| MainWindow::new(bounds, cx));
            cx.on_window_closed({
                let main = main.clone();
                move |cx, _| if cx.windows().is_empty() && !main.read(cx).capturing { cx.quit(); }
            }).detach();
            cx.spawn(async move |cx| {
                if let Err(error) = show(&main, cx).await {
                    *reported.borrow_mut() = Some(error);
                    cx.update(|cx| cx.quit());
                }
            }).detach();
        });
    let failure = failure.borrow_mut().take();
    match failure {
        Some(error) => Err(error.context("could not open the jushot window")),
        None => Ok(()),
    }
}

async fn show(main: &Entity<MainWindow>, cx: &mut AsyncApp) -> Result<()> {
    let opening = cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(main.read(cx).bounds),
            titlebar: Some(TitlebarOptions { title: Some("Jushot".into()), ..Default::default() }),
            window_min_size: Some(size(px(760.), px(480.))),
            app_id: Some(WINDOW_APP_ID.into()),
            ..Default::default()
        };
        let main = main.clone();
        cx.open_window(options, move |_, _| main)
    });
    opening.await?;
    cx.update(|cx: &mut App| cx.activate(true));
    Ok(())
}

impl MainWindow {
    fn new(bounds: WindowBounds, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| Self::keep_fresh(this, cx).await).detach();
        Self {
            page: Page::Captures,
            settings: GuiSettings::load(),
            recording: RecordingSettings::load(),
            captures: Vec::new(),
            thumbnails: HashMap::new(),
            loaded: false,
            filter: Filter::All,
            search: String::new(),
            search_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            selected: Vec::new(),
            capturing: false,
            busy: false,
            select_new_until: None,
            message: None,
            bounds,
        }
    }

    /// Follow the capture folders, so captures started with a keyboard
    /// shortcut show up too, and decode the thumbnails that are missing.
    async fn keep_fresh(this: WeakEntity<Self>, cx: &mut AsyncApp) {
        loop {
            let (captures, busy) = cx.background_executor()
                .spawn(async { (library::scan(), session_signal::status().busy) }).await;
            let Ok(missing) = this.update(cx, |this, cx| this.apply_scan(captures, busy, cx)) else { return; };
            let started = Instant::now();
            for capture in missing {
                let (capture, content) = cx.background_executor().spawn(async move {
                    let content = library::thumbnail(&capture);
                    (capture, content)
                }).await;
                let updated = this.update(cx, |this, cx| {
                    let cached = CachedThumbnail { modified: capture.modified, content };
                    if let Some(old) = this.thumbnails.insert(capture.path, cached) { release(old, cx); }
                    cx.notify();
                });
                if updated.is_err() { return; }
                // Let new files in between when there are many to decode.
                if started.elapsed() > REFRESH { break; }
            }
            cx.background_executor().timer(REFRESH.saturating_sub(started.elapsed())).await;
        }
    }

    /// Returns the captures that need a new thumbnail.
    fn apply_scan(&mut self, captures: Vec<Capture>, busy: bool, cx: &mut Context<Self>) -> Vec<Capture> {
        if !self.loaded || captures != self.captures || busy != self.busy {
            self.loaded = true;
            self.busy = busy;
            // Offer the actions for a capture made here as soon as it is saved.
            if self.select_new_until.is_some_and(|until| Instant::now() < until) {
                let new = captures.first().filter(|c| !self.captures.iter().any(|old| old.path == c.path));
                if let Some(new) = new {
                    self.selected = vec![new.path.clone()];
                    self.select_new_until = None;
                }
            }
            self.captures = captures;
            let captures = &self.captures;
            self.selected.retain(|path| captures.iter().any(|capture| capture.path == *path));
            let gone: Vec<_> = self.thumbnails.keys()
                .filter(|path| !captures.iter().any(|capture| capture.path == **path)).cloned().collect();
            for path in gone {
                if let Some(old) = self.thumbnails.remove(&path) { release(old, cx); }
            }
            cx.notify();
        }
        self.captures.iter()
            // A recording in progress changes all the time and cannot be read yet.
            .filter(|capture| !(self.busy && capture.kind == crate::history::Kind::Video))
            .filter(|capture| self.thumbnails.get(&capture.path).is_none_or(|t| t.modified != capture.modified))
            .cloned().collect()
    }

    fn thumbnail(&self, capture: &Capture) -> Option<&Thumbnail> {
        self.thumbnails.get(&capture.path)?.content.as_ref()
    }

    fn visible(&self) -> Vec<Capture> {
        self.captures.iter().filter(|capture| self.filter.accepts(capture, &self.search)).cloned().collect()
    }

    fn selection(&self) -> Vec<&Capture> {
        self.selected.iter().filter_map(|path| self.captures.iter().find(|c| c.path == *path)).collect()
    }

    fn select(&mut self, path: PathBuf, add: bool, cx: &mut Context<Self>) {
        let was_selected = self.selected.contains(&path);
        if add { self.selected.retain(|other| *other != path); } else { self.selected.clear(); }
        if !(add && was_selected) { self.selected.push(path); }
        cx.notify();
    }

    fn say(&mut self, text: impl Into<SharedString>, is_error: bool, cx: &mut Context<Self>) {
        self.message = Some((text.into(), is_error));
        cx.notify();
    }

    fn change_settings(&mut self, change: impl FnOnce(&mut GuiSettings), cx: &mut Context<Self>) {
        change(&mut self.settings);
        if let Err(error) = self.settings.save() { self.say(format!("Could not save settings: {error}"), true, cx); }
        cx.notify();
    }

    fn change_recording(&mut self, change: impl FnOnce(&mut RecordingSettings), cx: &mut Context<Self>) {
        // The recording toolbar writes the same file, so start from its state.
        self.recording = RecordingSettings::load();
        change(&mut self.recording);
        self.recording.save();
        cx.notify();
    }

    fn open_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.recording = RecordingSettings::load();
        cx.notify();
    }

    /// Hide this window, run the capture, and come back when it has ended.
    fn start_tool(&mut self, tool: Tool, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.capturing { return; }
        if self.busy || session_signal::status().busy {
            self.busy = true;
            return self.say("Another capture is still running", true, cx);
        }
        self.capturing = true;
        self.message = None;
        cx.notify();
        let args = tool.args(&self.settings);
        let hide = self.settings.hide_window;
        if hide {
            self.bounds = window.window_bounds();
            window.remove_window();
        }
        let main = cx.entity();
        cx.spawn(async move |_, cx| {
            if hide { cx.background_executor().timer(HIDE_TIME).await; }
            let result = Self::run_capture(args, cx).await;
            main.update(cx, |this, cx| {
                this.capturing = false;
                this.select_new_until = Some(Instant::now() + SAVE_TIMEOUT);
                if let Err(error) = result { this.say(error, true, cx); }
                cx.notify();
            });
            if hide {
                if let Err(error) = show(&main, cx).await {
                    eprintln!("jushot: could not reopen the window: {error:#}");
                    cx.update(|cx| cx.quit());
                }
            }
        }).detach();
    }

    async fn run_capture(args: Vec<String>, cx: &mut AsyncApp) -> Result<(), String> {
        let before = session_signal::status().last_start;
        cx.background_executor().spawn(async move { launch::run(&args) }).await?;
        let launched = Instant::now();
        while session_signal::status().last_start == before {
            if launched.elapsed() > START_TIMEOUT {
                return Err("The capture did not start. Run jushot --quit, then try again".into());
            }
            cx.background_executor().timer(POLL).await;
        }
        while session_signal::status().busy { cx.background_executor().timer(POLL).await; }
        Ok(())
    }

    /// Run a command that needs no hidden window, such as `--compare`.
    fn run_command(&mut self, args: Vec<String>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { launch::run(&args) }).await;
            if let Err(error) = result { let _ = this.update(cx, |this, cx| this.say(error, true, cx)); }
        }).detach();
    }

    fn compare(&mut self, cx: &mut Context<Self>) {
        let mut args = vec!["--compare".to_owned()];
        let images: Vec<_> = self.selection().into_iter()
            .filter(|c| c.kind == crate::history::Kind::Image).map(|c| c.path.to_string_lossy().into_owned()).collect();
        if images.len() == 2 { args.extend(images); }
        self.run_command(args, cx);
    }

    fn copy_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let decoded = cx.background_executor().spawn(async move { image::open(path) }).await;
            let _ = this.update(cx, |this, cx| match decoded {
                Ok(image) => {
                    // The shared helper hands the image to a process that
                    // outlives this window, and it notifies about the result.
                    crate::export::copy_clipboard(&image.to_rgba8());
                    this.say("Copying image…", false, cx);
                }
                Err(error) => this.say(format!("Could not read the image: {error}"), true, cx),
            });
        }).detach();
    }

    fn trash_selected(&mut self, cx: &mut Context<Self>) {
        use gtk::prelude::FileExt;
        let paths = self.selected.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move {
                for path in &paths {
                    gtk::gio::File::for_path(path).trash(None::<&gtk::gio::Cancellable>).map_err(|e| e.to_string())?;
                }
                Ok::<_, String>((paths.len(), library::scan()))
            }).await;
            let _ = this.update(cx, |this, cx| match result {
                Ok((count, captures)) => {
                    let busy = this.busy;
                    this.apply_scan(captures, busy, cx);
                    this.say(if count == 1 { "Moved to trash".to_owned() } else { format!("Moved {count} files to trash") }, false, cx);
                }
                Err(error) => this.say(format!("Could not move to trash: {error}"), true, cx),
            });
        }).detach();
    }

    fn open_folder(&mut self, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(folder) = folder else { return self.say("The folder is unknown because HOME is not set", true, cx); };
        match std::fs::create_dir_all(&folder) {
            Ok(()) => cx.open_with_system(&folder),
            Err(error) => self.say(format!("Could not open {}: {error}", folder.display()), true, cx),
        }
    }
}

fn release(thumbnail: CachedThumbnail, cx: &mut App) {
    if let Some(content) = thumbnail.content { cx.drop_image(content.image, None); }
}
