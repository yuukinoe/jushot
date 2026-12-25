//! Everything that differs between operating systems.
//!
//! Linux talks to Wayland and the usual desktop tools. macOS and Windows use
//! native APIs through `native`, and replace layer-shell windows (`layer`) and
//! the D-Bus based single instance (`instance`) with small equivalents.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod instance;
#[cfg(any(test, not(target_os = "linux")))]
mod geometry;
#[cfg(any(test, not(target_os = "linux")))]
pub mod ipc;
#[cfg(not(target_os = "linux"))]
pub mod audio;
#[cfg(not(target_os = "linux"))]
pub mod capture;
#[cfg(not(target_os = "linux"))]
pub mod layer;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
pub mod native;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
pub mod native;

/// Layer-shell windows on Wayland, topmost native windows elsewhere.
#[cfg(target_os = "linux")]
pub mod layer {
    pub use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
}

/// Process-wide setup that must happen before GTK is initialized.
pub fn init_process() {
    #[cfg(not(target_os = "linux"))]
    native::init_process();
}

/// A helper program. On Windows the resident has no console, so every console
/// child would otherwise flash its own window.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn absolute_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute())
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    { dirs::home_dir() }
    #[cfg(not(target_os = "windows"))]
    { std::env::var_os("HOME").map(PathBuf::from) }
}

/// Jushot's configuration folder: `~/.config/jushot` on Linux and macOS (or
/// under `$XDG_CONFIG_HOME`), `%APPDATA%\jushot` on Windows.
pub fn config_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let base = absolute_env("XDG_CONFIG_HOME").or_else(dirs::config_dir);
    #[cfg(not(target_os = "windows"))]
    let base = absolute_env("XDG_CONFIG_HOME").or_else(|| home_dir().map(|home| home.join(".config")));
    base.map(|base| base.join("jushot"))
}

/// Folder for logs and the running instance's address.
pub fn cache_dir() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    let base = absolute_env("XDG_CACHE_HOME").or_else(|| home_dir().map(|home| home.join(".cache")));
    #[cfg(not(target_os = "linux"))]
    let base = absolute_env("XDG_CACHE_HOME").or_else(dirs::cache_dir);
    base.map(|base| base.join("jushot"))
}

/// Folder that receives screenshots. It is not created here.
pub fn screenshots_dir() -> Option<PathBuf> {
    // OneDrive commonly relocates Pictures, so ask Windows where it is.
    #[cfg(target_os = "windows")]
    let pictures = dirs::picture_dir().or_else(|| home_dir().map(|home| home.join("Pictures")));
    #[cfg(not(target_os = "windows"))]
    let pictures = home_dir().map(|home| home.join("Pictures"));
    pictures.map(|pictures| pictures.join("Screenshots"))
}

/// Folder that receives recordings. It is not created here.
pub fn videos_dir() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    let default = home_dir().map(|home| home.join("Videos"));
    #[cfg(target_os = "macos")]
    let default = home_dir().map(|home| home.join("Movies"));
    #[cfg(target_os = "windows")]
    let default = dirs::video_dir().or_else(|| home_dir().map(|home| home.join("Videos")));
    absolute_env("XDG_VIDEOS_DIR").or(default).map(|videos| videos.join("Jushot"))
}

/// Show a desktop notification without blocking the caller.
pub fn notify(message: &str) {
    let message = message.to_owned();
    // The resident must reap notification helpers: dropping a Child does not
    // wait for it and leaves zombies behind.
    std::thread::spawn(move || {
        #[cfg(target_os = "linux")]
        {
            use std::process::Stdio;
            let _ = Command::new("notify-send").args(["Jushot", &message])
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                .status();
        }
        #[cfg(not(target_os = "linux"))]
        native::notify(&message);
    });
}

/// Open a file with the user's default application.
pub fn open_path(path: &Path) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        use std::process::Stdio;
        #[cfg(target_os = "linux")]
        const OPENER: &str = "xdg-open";
        #[cfg(target_os = "macos")]
        const OPENER: &str = "/usr/bin/open";
        // Explorer reports a nonzero exit code even when it succeeds.
        #[cfg(target_os = "windows")]
        const OPENER: &str = "explorer.exe";
        if let Err(error) = command(OPENER).arg(&path).stdin(Stdio::null())
            .stdout(Stdio::null()).stderr(Stdio::null()).status() {
            eprintln!("jushot: cannot open {}: {error}", path.display());
        }
    });
}

/// Start a program with one file. On macOS a bare application name such as
/// `Preview` is not an executable in PATH, so fall back to `open -a`.
pub fn spawn_with_file(program: &str, path: &Path) -> std::io::Result<std::process::Child> {
    use std::process::Stdio;
    let quiet = |mut command: Command| {
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    };
    let mut direct = Command::new(program);
    direct.arg(path);
    let result = quiet(direct);
    #[cfg(target_os = "macos")]
    if matches!(&result, Err(error) if error.kind() == std::io::ErrorKind::NotFound) {
        let mut open = Command::new("/usr/bin/open");
        open.arg("-a").arg(program).arg(path);
        return quiet(open);
    }
    result
}

/// Bring Jushot's own ordinary windows (history, video review) to the front.
pub fn activate_app() {
    #[cfg(not(target_os = "linux"))]
    native::activate_app();
}

/// Remember which application had the focus before the overlay takes it.
pub fn remember_focus() {
    #[cfg(not(target_os = "linux"))]
    native::remember_focus();
}

/// Give the focus back after the overlay closed.
pub fn restore_focus() {
    #[cfg(not(target_os = "linux"))]
    native::restore_focus();
}
