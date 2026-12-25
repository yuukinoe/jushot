//! Choices made in the `--gui` window, kept in `gui.conf` beside the other
//! jushot settings. Recording choices stay in `recording.conf`.
use std::path::PathBuf;

pub const DELAYS: [u64; 5] = [0, 1, 3, 5, 10];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterCapture { SaveAndCopy, Save, Copy, SaveAndOpen }

impl AfterCapture {
    pub const ALL: [Self; 4] = [Self::SaveAndCopy, Self::Save, Self::Copy, Self::SaveAndOpen];
    pub fn label(self) -> &'static str {
        match self {
            Self::SaveAndCopy => "Save and copy",
            Self::Save => "Save",
            Self::Copy => "Copy",
            Self::SaveAndOpen => "Save and open",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::SaveAndCopy => "both",
            Self::Save => "save",
            Self::Copy => "clipboard",
            Self::SaveAndOpen => "open",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuiSettings {
    pub after_capture: AfterCapture,
    pub delay: u64,
    pub hide_window: bool,
}

impl Default for GuiSettings {
    fn default() -> Self { Self { after_capture: AfterCapture::SaveAndCopy, delay: 0, hide_window: true } }
}

impl GuiSettings {
    fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue; };
            let value = value.trim();
            match key.trim() {
                "after_capture" => if let Some(choice) = AfterCapture::ALL.into_iter().find(|c| c.key() == value) {
                    settings.after_capture = choice;
                },
                "delay" => if let Some(delay) = value.parse().ok().filter(|d| DELAYS.contains(d)) {
                    settings.delay = delay;
                },
                "hide_window" => settings.hide_window = value != "false",
                _ => {}
            }
        }
        settings
    }

    fn to_text(self) -> String {
        format!("after_capture={}\ndelay={}\nhide_window={}\n", self.after_capture.key(), self.delay, self.hide_window)
    }

    pub fn load() -> Self {
        config_path().and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| Self::parse(&text)).unwrap_or_default()
    }

    pub fn save(self) -> std::io::Result<()> {
        use std::io::Write;
        let Some(path) = config_path() else { return Ok(()); };
        let parent = path.parent().expect("gui.conf has a folder");
        std::fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(self.to_text().as_bytes())?;
        file.persist(&path).map_err(|error| error.error)?;
        Ok(())
    }
}

fn config_path() -> Option<PathBuf> {
    crate::presets::config_path().map(|path| path.with_file_name("gui.conf"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        for after_capture in AfterCapture::ALL {
            let settings = GuiSettings { after_capture, delay: 5, hide_window: false };
            assert_eq!(GuiSettings::parse(&settings.to_text()), settings);
        }
    }

    #[test]
    fn unknown_values_fall_back_to_defaults() {
        assert_eq!(GuiSettings::parse("after_capture=upload\ndelay=999\nnonsense\n"), GuiSettings::default());
    }
}
