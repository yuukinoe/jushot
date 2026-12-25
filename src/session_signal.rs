//! Lets the `--gui` window see whether the resident is busy with a capture.
//!
//! The resident holds a file lock from the start of a capture until its last
//! window or recording is gone. The system drops the lock if the resident
//! dies, so a crash never looks like an endless capture. The file's
//! modification time marks the newest start, which makes captures shorter
//! than one poll visible too.
use std::cell::RefCell;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

thread_local! {
    static HELD: RefCell<Option<File>> = const { RefCell::new(None) };
}

fn path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
        .join("jushot-session.lock")
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).truncate(false).write(true).open(path)
}

fn lock(path: &Path) -> io::Result<File> {
    let file = open(path)?;
    file.set_modified(SystemTime::now())?;
    // A reader may hold the lock for an instant while it tests it.
    file.lock()?;
    Ok(file)
}

/// Mark the resident as busy until `still_busy` returns false.
/// Runs on the GTK main loop, and polls only during a capture.
pub fn hold_while(still_busy: impl Fn() -> bool + 'static) {
    if HELD.with(|slot| slot.borrow().is_some()) { return; }
    match lock(&path()) {
        Ok(file) => HELD.with(|slot| *slot.borrow_mut() = Some(file)),
        Err(error) => { eprintln!("jushot: cannot signal the capture window: {error}"); return; }
    }
    gtk::glib::timeout_add_local(Duration::from_millis(200), move || {
        if still_busy() { return gtk::glib::ControlFlow::Continue; }
        HELD.with(|slot| slot.borrow_mut().take());
        gtk::glib::ControlFlow::Break
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status { pub busy: bool, pub last_start: Option<SystemTime> }

pub fn status() -> Status { status_of(&path()) }

fn status_of(path: &Path) -> Status {
    let last_start = std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
    let busy = last_start.is_some() && OpenOptions::new().write(true).open(path)
        .is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)));
    Status { busy, last_start }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capture_is_visible_while_it_runs_and_after_it_ended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.lock");
        assert_eq!(status_of(&path), Status { busy: false, last_start: None });
        let held = lock(&path).unwrap();
        let running = status_of(&path);
        assert!(running.busy);
        drop(held);
        let ended = status_of(&path);
        assert!(!ended.busy);
        assert_eq!(ended.last_start, running.last_start);
        std::thread::sleep(Duration::from_millis(20));
        drop(lock(&path).unwrap());
        assert_ne!(status_of(&path).last_start, ended.last_start);
    }
}
