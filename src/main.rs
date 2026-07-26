// The crate on crates.io is named `gtk4`, but all our modules refer to it as
// `gtk::...`. This old-style `extern crate` alias puts it in the extern
// prelude under that name for the whole crate, so every `use gtk::...` below
// (in this file and in overlay.rs/toolbar.rs/export.rs) resolves correctly
// without having to rewrite every import site.
extern crate gtk4 as gtk;

mod capture;
mod export;
mod overlay;
mod state;
mod toolbar;

use anyhow::Result;
use gtk::prelude::*;
use state::AppState;
use std::cell::RefCell;
use std::rc::Rc;

const APP_ID: &str = "com.jukis.hyprshot-rs";

fn main() -> Result<()> {
    // Capture *before* starting GTK: we want one atomic snapshot of every
    // output, taken before our own overlay windows exist.
    let monitors = capture::get_monitors()?;
    if monitors.is_empty() {
        anyhow::bail!("hyprctl reported no monitors");
    }
    let full_image = capture::capture_all_outputs()?;

    let state = Rc::new(RefCell::new(AppState::new(monitors, full_image)));

    let app = gtk::Application::builder().application_id(APP_ID).build();

    {
        let state = state.clone();
        app.connect_activate(move |app| {
            overlay::build_windows(app, state.clone());
        });
    }

    // No args of our own -- avoid GTK trying to parse CLI args meant for us.
    let empty: [&str; 0] = [];
    app.run_with_args(&empty);

    Ok(())
}
