//! One resident process per user, and actions sent to it from later launches.
use anyhow::Result;
use gtk::prelude::*;

const APP_ID: &str = "com.jukis.jushot";

pub fn application() -> gtk::Application {
    let builder = gtk::Application::builder().application_id(APP_ID);
    // GApplication finds its primary instance over D-Bus, which macOS and
    // Windows do not have. `ipc` does that job there.
    #[cfg(not(target_os = "linux"))]
    let builder = builder.flags(gtk::gio::ApplicationFlags::NON_UNIQUE);
    builder.build()
}

/// The application of this process. `gtk::Application::default()` would create
/// another, unregistered one instead.
pub fn current() -> gtk::Application {
    gtk::gio::Application::default().and_downcast().expect("the application was created")
}

/// Send an action to the running resident. Returns false when none runs.
#[cfg(target_os = "linux")]
pub fn send(action: &str, parameter: Option<&str>) -> Result<bool> {
    let app = application();
    crate::profiling::mark("GTK application created");
    app.register(None::<&gtk::gio::Cancellable>)?;
    crate::profiling::mark("application registered");
    // Dropping a primary application releases APP_ID again, so that a new
    // resident process can claim it.
    if !app.is_remote() { return Ok(false); }
    app.activate_action(action, parameter.map(|value| value.to_variant()).as_ref());
    // A registered remote GApplication normally expects to enter
    // g_application_run(). This one-shot client exits immediately, so leave
    // cleanup to the process instead of producing a GLib warning.
    std::mem::forget(app);
    Ok(true)
}

#[cfg(not(target_os = "linux"))]
pub fn send(action: &str, parameter: Option<&str>) -> Result<bool> {
    use anyhow::Context;
    let dir = super::cache_dir().context("no folder for the resident address")?;
    // Windows only lets the foreground process hand the focus to another one.
    #[cfg(windows)]
    if let Some(pid) = super::ipc::resident_pid(&dir) { super::native::allow_foreground(pid); }
    super::ipc::send(&dir, action, parameter)
}

/// Make `app` the resident. The guard must live as long as the resident;
/// None means another process already is the resident.
#[cfg(target_os = "linux")]
pub fn become_resident(app: &gtk::Application) -> Result<Option<()>> {
    app.register(None::<&gtk::gio::Cancellable>)?;
    Ok((!app.is_remote()).then_some(()))
}

#[cfg(not(target_os = "linux"))]
pub fn become_resident(app: &gtk::Application) -> Result<Option<super::ipc::Server>> {
    use anyhow::Context;
    let dir = super::cache_dir().context("no folder for the resident address")?;
    let server = super::ipc::serve(&dir, |(action, parameter)| {
        // Not `invoke`: until the main loop runs, that would call GTK on the
        // thread that received the request. The priority is above drawing, so
        // a slow window cannot hold up --stop-recording or --quit.
        gtk::glib::idle_add_full(gtk::glib::Priority::DEFAULT, move || {
            current().activate_action(&action, parameter.as_deref().map(|value| value.to_variant()).as_ref());
            gtk::glib::ControlFlow::Break
        });
    })?;
    if server.is_some() { app.register(None::<&gtk::gio::Cancellable>)?; }
    Ok(server)
}
