//! Placement rules shared by the macOS and Windows layer-shell replacement.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect { pub x: i32, pub y: i32, pub width: i32, pub height: i32 }

/// Left, right, top, bottom. Margins only apply to anchored edges.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Anchors { pub edges: [bool; 4], pub margins: [i32; 4] }

impl Anchors {
    pub fn fills_monitor(&self) -> bool { self.edges == [true; 4] }

    /// Top-left corner of a window. `unit` converts margins to native units.
    /// Like layer-shell, an axis without exactly one anchored edge is centered.
    pub fn origin(&self, monitor: Rect, size: (i32, i32), unit: f64) -> (i32, i32) {
        let axis = |start: usize, end: usize, origin: i32, length: i32, size: i32| {
            let margin = |edge: usize| (f64::from(self.margins[edge]) * unit).round() as i32;
            match (self.edges[start], self.edges[end]) {
                (true, false) => origin + margin(start),
                (false, true) => origin + length - size - margin(end),
                _ => origin + (length - size) / 2,
            }
        };
        (axis(0, 1, monitor.x, monitor.width, size.0),
         axis(2, 3, monitor.y, monitor.height, size.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MONITOR: Rect = Rect { x: -1920, y: 100, width: 1920, height: 1080 };

    #[test]
    fn corners_and_centering_follow_layer_shell() {
        let mut anchors = Anchors { edges: [false, true, true, false], margins: [0, 12, 12, 0] };
        assert_eq!(anchors.origin(MONITOR, (200, 40), 1.0), (-212, 112));
        assert_eq!(anchors.origin(MONITOR, (200, 40), 1.5), (-218, 118));
        anchors.edges = [false, false, true, false];
        assert_eq!(anchors.origin(MONITOR, (200, 40), 1.0), (-1060, 112));
        anchors = Anchors { edges: [true, false, true, false], margins: [56, 0, 80, 0] };
        assert_eq!(anchors.origin(MONITOR, (600, 400), 1.0), (-1864, 180));
        assert!(!anchors.fills_monitor());
        assert!(Anchors { edges: [true; 4], margins: [0; 4] }.fills_monitor());
    }
}
