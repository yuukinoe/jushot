//! Hyprland window geometry and pointer position. `hyprctl`'s human-readable
//! output is parsed so this feature adds no JSON or process-runtime dependency.
//! Absence of Hyprland (or changed output) simply disables window snapping.
use super::WindowCandidate;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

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

/// Query the Hyprland command socket directly rather than spawning `hyprctl`
/// for every pointer movement. The response is a pair of global desktop
/// coordinates, independent of GTK's moving widget-local coordinate system.
fn cursor_socket_path() -> Option<PathBuf> {
    let signature = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let path = PathBuf::from(runtime_dir).join("hypr").join(&signature).join(".socket.sock");
    if path.exists() { Some(path) }
    else {
        let legacy = PathBuf::from("/tmp/hypr").join(signature).join(".socket.sock");
        legacy.exists().then_some(legacy)
    }
}

fn parse_cursor_response(response: &str) -> Option<(f64, f64)> {
    let (x, y) = response.trim().split_once(',')?;
    let (x, y) = (x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?);
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

pub fn cursor_position() -> Option<(f64, f64)> {
    let mut socket = UnixStream::connect(cursor_socket_path()?).ok()?;
    // The compositor handles its command socket synchronously. Always apply
    // a short deadline, and let the socket close on every code path.
    socket.set_read_timeout(Some(Duration::from_millis(12))).ok()?;
    socket.set_write_timeout(Some(Duration::from_millis(12))).ok()?;
    socket.write_all(b"cursorpos").ok()?;
    let mut response = String::new();
    socket.take(128).read_to_string(&mut response).ok()?;
    parse_cursor_response(&response)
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
    fn cursor_reply_parses_signed_global_coordinates() {
        assert_eq!(parse_cursor_response("-1600, 225\n"), Some((-1600.0, 225.0)));
        assert_eq!(parse_cursor_response("12.5, -31.25"), Some((12.5, -31.25)));
        assert_eq!(parse_cursor_response("unknown request"), None);
        assert_eq!(parse_cursor_response("nan, 23"), None);
    }
}
