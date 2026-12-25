//! Capture-time window geometry, used to snap a selection to a window.
use crate::state::GlobalRect;
#[cfg(target_os = "linux")]
mod hyprland;
#[cfg(target_os = "linux")]
pub use hyprland::{cursor_position, detect};

#[derive(Debug, Clone, PartialEq)]
pub struct WindowCandidate {
    pub rect: GlobalRect,
    pub title: String,
}

#[cfg(not(target_os = "linux"))]
pub fn detect() -> Vec<WindowCandidate> {
    crate::platform::capture::windows().into_iter()
        .map(|(rect, title)| WindowCandidate { rect, title }).collect()
}

pub fn at(windows: &[WindowCandidate], point: (f64,f64)) -> Option<&WindowCandidate> {
    let mut under_pointer = windows.iter().filter(|c| {
        let (x,y,w,h) = c.rect;
        point.0 >= x && point.1 >= y && point.0 < x+w && point.1 < y+h
    });
    // macOS and Windows list windows from the top down.
    if cfg!(not(target_os = "linux")) { return under_pointer.next(); }
    // Among overlapping visible windows prefer the smallest. Hyprland's
    // textual clients listing does not guarantee stacking order.
    under_pointer.min_by(|a,b| {
        let size = |c: &WindowCandidate| c.rect.2 * c.rect.3;
        size(a).total_cmp(&size(b))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn pointer_prefers_smallest_overlapping_window() {
        let items = vec![WindowCandidate { rect:(0.0,0.0,100.0,100.0),title:"a".into() },WindowCandidate { rect:(10.0,10.0,30.0,30.0),title:"b".into() }];
        assert_eq!(at(&items,(12.0,12.0)).unwrap().title,"b");
        assert!(at(&items,(105.0,12.0)).is_none());
    }
}
