//! Capture-time Hyprland window geometry. `hyprctl`'s human-readable output
//! is parsed so this feature adds no JSON or process-runtime dependency.
//! Absence of Hyprland (or changed output) simply disables window snapping.
use crate::state::GlobalRect;
use std::collections::HashMap;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq)]
pub struct WindowCandidate {
    pub rect: GlobalRect,
    pub title: String,
}

#[derive(Default)]
struct ParsedWindow {
    pos: Option<(f64, f64)>,
    size: Option<(f64, f64)>,
    workspace: Option<i32>,
    monitor: Option<i32>,
    title: String,
    mapped: bool,
    hidden: bool,
    pinned: bool,
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.trim().strip_prefix(key).map(str::trim)
}

fn pair(value: &str) -> Option<(f64, f64)> {
    let (a, b) = value.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn workspace_id(value: &str) -> Option<i32> {
    value.split_whitespace().next()?.parse().ok()
}

fn monitor_id(line: &str) -> Option<i32> {
    line.strip_prefix("Monitor ")?.split("(ID ").nth(1)?.split(')').next()?.parse().ok()
}

fn active_workspaces(s: &str) -> HashMap<i32, i32> {
    let mut out = HashMap::new();
    let mut monitor = None;
    for line in s.lines() {
        if line.starts_with("Monitor ") { monitor = monitor_id(line); }
        if let (Some(mon), Some(ws)) = (monitor, field(line, "active workspace:").and_then(workspace_id)) {
            out.insert(mon, ws);
        }
    }
    out
}

fn parse_clients(s: &str, active: &HashMap<i32, i32>) -> Vec<WindowCandidate> {
    let mut windows = Vec::new();
    let mut pending: Option<ParsedWindow> = None;
    let mut commit = |p: ParsedWindow| {
        let (Some((x,y)), Some((w,h)), Some(mon), Some(ws)) = (p.pos,p.size,p.monitor,p.workspace) else {return;};
        if !p.mapped || p.hidden || w <= 5.0 || h <= 5.0 || !p.pinned && active.get(&mon) != Some(&ws) {return;}
        windows.push(WindowCandidate {rect:(x,y,w,h), title:p.title});
    };
    for line in s.lines() {
        if line.starts_with("Window ") {
            if let Some(p) = pending.take() { commit(p); }
            pending = Some(ParsedWindow {mapped: true, title: line.split_once(" -> ").map(|(_, rest)| rest.trim_end_matches(':').to_owned()).unwrap_or_default(), ..Default::default()});
        }
        if let Some(p) = pending.as_mut() {
            if let Some(value) = field(line, "at:") { p.pos = pair(value); }
            if let Some(value) = field(line, "size:") { p.size = pair(value); }
            if let Some(value) = field(line, "workspace:") { p.workspace = workspace_id(value); }
            if let Some(value) = field(line, "monitor:") { p.monitor = value.parse().ok(); }
            if let Some(value) = field(line, "mapped:") { p.mapped = value == "1" || value == "true"; }
            if let Some(value) = field(line, "hidden:") { p.hidden = value == "1" || value == "true"; }
            if let Some(value) = field(line, "pinned:") { p.pinned = value == "1" || value == "true"; }
            if let Some(value) = field(line, "title:") { p.title = value.to_owned(); }
        }
    }
    if let Some(p) = pending {commit(p)}
    windows
}

pub fn detect() -> Vec<WindowCandidate> {
    fn run(name: &str) -> Option<String> {
        let out = Command::new("hyprctl").arg(name).stdin(Stdio::null()).output().ok()?;
        if !out.status.success() {return None;}
        String::from_utf8(out.stdout).ok()
    }
    let Some(monitors) = run("monitors") else {return Vec::new()};
    let Some(clients) = run("clients") else {return Vec::new()};
    parse_clients(&clients, &active_workspaces(&monitors))
}

pub fn at(windows: &[WindowCandidate], point: (f64,f64)) -> Option<&WindowCandidate> {
    // Among overlapping visible windows prefer the smallest. Hyprland's
    // textual clients listing does not guarantee stacking order.
    windows.iter().filter(|c| {
        let (x,y,w,h) = c.rect;
        point.0 >= x && point.1 >= y && point.0 < x+w && point.1 < y+h
    }).min_by(|a,b| {
        let size = |c: &WindowCandidate| c.rect.2 * c.rect.3;
        size(a).total_cmp(&size(b))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_only_visible_current_workspace_windows_and_negative_coordinates() {
        let monitors = "Monitor DP-1 (ID 0):\n active workspace: 2 (main)\nMonitor HDMI-A-1 (ID 1):\n active workspace: 5 (web)\n";
        let clients = "Window aa -> Editor:\n mapped: 1\n hidden: 0\n at: -1600,20\n size: 800,600\n workspace: 2 (main)\n monitor: 0\n title: Editor\n\nWindow bb -> hidden:\n mapped: 1\n hidden: 1\n at: 0,0\n size: 400,200\n workspace: 2 (main)\n monitor: 0\n\nWindow cc -> Other workspace:\n mapped: 1\n at: 0,0\n size: 600,200\n workspace: 4 (other)\n monitor: 1\n";
        let result = parse_clients(clients, &active_workspaces(monitors));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].rect, (-1600.0,20.0,800.0,600.0));
    }
    #[test]
    fn pointer_prefers_smallest_overlapping_window() {
        let items = vec![WindowCandidate { rect:(0.0,0.0,100.0,100.0),title:"a".into() },WindowCandidate { rect:(10.0,10.0,30.0,30.0),title:"b".into() }];
        assert_eq!(at(&items,(12.0,12.0)).unwrap().title,"b");
        assert!(at(&items,(105.0,12.0)).is_none());
    }
}
