//! Starts captures by running this same executable with its normal flags, so
//! the window needs no capture code and behaves like the command line.
use super::settings::{AfterCapture, GuiSettings};
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool { Region, FullScreen, Annotate, Scrolling, Text, Pin, Record, ColorPicker }

impl Tool {
    pub const CAPTURE: [Self; 7] = [Self::Region, Self::FullScreen, Self::Annotate, Self::Scrolling,
        Self::Text, Self::Pin, Self::Record];

    pub fn label(self) -> &'static str {
        match self {
            Self::Region => "Region",
            Self::FullScreen => "All monitors",
            Self::Annotate => "Annotate",
            Self::Scrolling => "Scrolling capture",
            Self::Text => "Copy text (OCR)",
            Self::Pin => "Pin to screen",
            Self::Record => "Record screen",
            Self::ColorPicker => "Color picker",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Region => "region",
            Self::FullScreen => "monitor",
            Self::Annotate => "pencil",
            Self::Scrolling => "scroll",
            Self::Text => "text",
            Self::Pin => "pin",
            Self::Record => "record",
            Self::ColorPicker => "pipette",
        }
    }

    pub fn args(self, settings: &GuiSettings) -> Vec<String> {
        let mut args: Vec<String> = match self {
            Self::Region => vec![],
            Self::FullScreen => vec!["--all-monitors".into()],
            Self::Annotate => vec!["--annotate".into()],
            Self::Scrolling => vec!["--scroll".into()],
            Self::Text => vec!["--ocr".into()],
            Self::Pin => vec!["--pin".into()],
            Self::Record => vec!["--record".into()],
            Self::ColorPicker => vec!["--color-picker".into()],
        };
        if matches!(self, Self::Region | Self::FullScreen | Self::Annotate) {
            args.extend(match settings.after_capture {
                AfterCapture::SaveAndCopy => ["--output".into(), "both".into()],
                AfterCapture::Save => ["--output".into(), "save".into()],
                AfterCapture::Copy => ["--output".into(), "clipboard".into()],
                AfterCapture::SaveAndOpen => ["--open-with".into(), system_opener().into()],
            });
        }
        // The recorder has its own countdown, and the color picker no delay.
        if settings.delay > 0 && !matches!(self, Self::Record | Self::ColorPicker) {
            args.extend(["--delay".into(), settings.delay.to_string()]);
        }
        args
    }
}

fn system_opener() -> &'static str {
    if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer" } else { "xdg-open" }
}

/// Run jushot with `args` and wait for that short-lived client, not for the
/// capture itself. A failure returns the client's own error message.
pub fn run(args: &[String]) -> Result<(), String> {
    let executable = match std::env::var_os("APPIMAGE") {
        Some(appimage) => PathBuf::from(appimage),
        None => std::env::current_exe().map_err(|error| error.to_string())?,
    };
    // stderr goes to a file and not a pipe: the resident that a client starts
    // may inherit it, and a pipe would then stay open as long as that runs.
    let log = tempfile::tempfile().map_err(|error| error.to_string())?;
    let stderr = log.try_clone().map_err(|error| error.to_string())?;
    let status = command(executable).args(args)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(stderr)
        .status().map_err(|error| format!("could not start jushot: {error}"))?;
    if status.success() { return Ok(()); }
    Err(read_log(log).unwrap_or_else(|| format!("jushot stopped with {status}")))
}

fn read_log(mut log: std::fs::File) -> Option<String> {
    use std::io::{Read, Seek};
    let mut text = String::new();
    log.rewind().ok()?;
    log.read_to_string(&mut text).ok()?;
    let line = text.lines().map(str::trim).find(|line| line.starts_with("Error:"))
        .or_else(|| text.lines().map(str::trim).find(|line| !line.is_empty()))?;
    Some(line.trim_start_matches("Error:").trim().to_owned())
}

/// Like `Command::new`, without a console window flashing up on Windows.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn args(tool: Tool, after_capture: AfterCapture, delay: u64) -> String {
        tool.args(&GuiSettings { after_capture, delay, ..Default::default() }).join(" ")
    }

    #[test]
    fn screenshots_follow_the_after_capture_choice() {
        assert_eq!(args(Tool::Region, AfterCapture::SaveAndCopy, 0), "--output both");
        assert_eq!(args(Tool::FullScreen, AfterCapture::Save, 0), "--all-monitors --output save");
        assert_eq!(args(Tool::Annotate, AfterCapture::Copy, 3), "--annotate --output clipboard --delay 3");
        // The command line rejects --open-with together with --output.
        assert!(!args(Tool::Region, AfterCapture::SaveAndOpen, 0).contains("--output"));
    }

    #[test]
    fn other_tools_only_get_flags_they_accept() {
        assert_eq!(args(Tool::Record, AfterCapture::Save, 5), "--record");
        assert_eq!(args(Tool::ColorPicker, AfterCapture::Save, 5), "--color-picker");
        assert_eq!(args(Tool::Text, AfterCapture::Save, 5), "--ocr --delay 5");
        assert_eq!(args(Tool::Scrolling, AfterCapture::Save, 1), "--scroll --delay 1");
        assert_eq!(args(Tool::Pin, AfterCapture::Copy, 0), "--pin");
    }
}
