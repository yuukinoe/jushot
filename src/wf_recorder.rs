//! Linux recording through wf-recorder, with PulseAudio/PipeWire sources.
//! SIGINT allows wf-recorder to finish its container cleanly.
use crate::recording::{ffmpeg_encoder_available, AudioMode, Encoder, Source, VideoCodec};
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub const LOG_NAME: &str = "wf-recorder.log";

/// Check the recorder and audio devices before the selection closes.
pub fn check(source: &Source) -> Result<()> {
    match Command::new("wf-recorder").arg("--version")
        .stdout(Stdio::null()).stderr(Stdio::null()).status()
    {
        Ok(status) if status.success() => {}
        Ok(_) => bail!("wf-recorder is installed but could not start correctly"),
        Err(error) => {
            eprintln!("jushot: wf-recorder unavailable: {error}");
            bail!("Recording requires wf-recorder. Install it first");
        }
    }
    if source.audio == AudioMode::Mixed {
        resolve_audio_device(AudioMode::Microphone)?;
        resolve_audio_device(AudioMode::Desktop)?;
    } else { resolve_audio_device(source.audio)?; }
    Ok(())
}

pub struct Recorder {
    child: Child,
    paused: bool,
    // Keep virtual PulseAudio/PipeWire modules alive until wf-recorder exits.
    _audio_mixer: Option<AudioMixer>,
}

pub fn start(source: &Source, encoder: &Encoder, path: &Path, log: Option<PathBuf>) -> Result<Recorder> {
    let (audio_device, audio_mixer) = prepare_audio(source.audio)?;
    let mut command = Command::new("wf-recorder");
    command.arg("--output").arg(&source.output)
        .arg("--file").arg(path)
        .arg("--codec").arg(&encoder.codec)
        .arg("--framerate").arg(source.fps.to_string())
        .arg("--pixel-format").arg("yuv420p")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    if let Some(geometry) = &source.geometry {
        command.arg("--geometry").arg(geometry);
    }
    if let Some(device) = &encoder.device { command.arg("--device").arg(device); }
    if let Some(device) = audio_device { command.arg(format!("--audio={device}")); }
    if let Some(file) = log.and_then(|log| fs::File::create(log).ok()) { command.stderr(Stdio::from(file)); }
    let child = command.spawn().context("failed to launch wf-recorder")?;
    Ok(Recorder { child, paused: false, _audio_mixer: audio_mixer })
}

impl Recorder {
    fn signal(&self, signal: i32) -> bool {
        unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
        if unsafe { kill(self.child.id() as i32, signal) } == 0 { return true; }
        eprintln!("jushot: signal {signal} failed: {}", std::io::Error::last_os_error());
        false
    }
    pub fn try_wait(&mut self) -> std::io::Result<Option<bool>> {
        Ok(self.child.try_wait()?.map(|status| status.success()))
    }
    pub fn stop(&mut self) {
        // SIGCONT is required before SIGINT when the encoder is paused.
        if self.paused { self.resume(); }
        self.signal(2); // SIGINT flushes the MP4 trailer
    }
    pub fn pause(&mut self) -> bool {
        let done = self.signal(19); // SIGSTOP on Linux
        self.paused |= done;
        done
    }
    pub fn resume(&mut self) -> bool {
        let done = self.signal(18); // SIGCONT on Linux
        if done { self.paused = false; }
        done
    }
    pub fn terminate(&mut self) { self.signal(15); }
    pub fn kill(&mut self) { let _ = self.child.kill(); }
    pub fn wait(&mut self) { let _ = self.child.wait(); }
}

/// pactl's short source list contains device names in the second column.
/// Monitor sources are desktop loopback; non-monitor sources are microphones.
fn audio_sources(output: &str) -> Vec<String> {
    output.lines().filter_map(|line| line.split_whitespace().nth(1).map(str::to_owned)).collect()
}
fn resolve_audio_device(mode: AudioMode) -> Result<Option<String>> {
    if mode == AudioMode::Off { return Ok(None); }
    if mode == AudioMode::Mixed { bail!("Mixed audio requires a temporary virtual sink"); }
    let output = Command::new("pactl").args(["list", "short", "sources"]).output()
        .context("pactl unavailable: install libpulse or select audio Off")?;
    if !output.status.success() { bail!("cannot enumerate audio sources using pactl"); }
    let sources = audio_sources(&String::from_utf8_lossy(&output.stdout));
    let is_monitor = |s: &str| s.ends_with(".monitor");
    let device = match mode {
        AudioMode::Off => None,
        AudioMode::Microphone => {
            let default = Command::new("pactl").args(["get-default-source"]).output().ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
            default.filter(|d| !is_monitor(d) && sources.contains(d))
                .or_else(|| sources.iter().find(|d| !is_monitor(d)).cloned())
        }
        AudioMode::Desktop => {
            let default = Command::new("pactl").args(["get-default-sink"]).output().ok()
                .filter(|o| o.status.success())
                .map(|o| format!("{}.monitor", String::from_utf8_lossy(&o.stdout).trim()));
            default.filter(|d| sources.contains(d))
                .or_else(|| sources.iter().find(|d| is_monitor(d)).cloned())
        }
        AudioMode::Mixed => unreachable!("handled before source enumeration"),
    };
    device.map(Some).context(format!("No {} audio source found. Choose Off or configure a PipeWire/PulseAudio source", mode.label()))
}


/// wf-recorder can capture only one audio source. For mixed audio we route the
/// microphone and speaker monitor to a private null sink and capture its monitor.
/// Module IDs, not device names, are used for teardown so user devices remain untouched.
struct AudioMixer {
    modules: Vec<u32>,
}
impl Drop for AudioMixer {
    fn drop(&mut self) {
        for id in self.modules.iter().rev() {
            let output = Command::new("pactl").args(["unload-module", &id.to_string()])
                .stdin(Stdio::null()).output();
            if !matches!(output, Ok(ref result) if result.status.success()) {
                eprintln!("jushot: unable to unload temporary audio module {id}");
            }
        }
    }
}
fn load_audio_module(mixer: &mut AudioMixer, name: &str, args: &[String]) -> Result<()> {
    let output = Command::new("pactl").arg("load-module").arg(name).args(args)
        .stdin(Stdio::null()).output().context("pactl unavailable for mixed audio")?;
    if !output.status.success() {
        bail!("{}: {}", name, String::from_utf8_lossy(&output.stderr).trim());
    }
    let id: u32 = String::from_utf8_lossy(&output.stdout).trim().parse()
        .context("pactl did not return a module ID")?;
    mixer.modules.push(id);
    Ok(())
}
fn create_audio_mixer() -> Result<(String, AudioMixer)> {
    // Check both sources before creating any virtual devices.
    let mic = resolve_audio_device(AudioMode::Microphone)?.context("Microphone not available")?;
    let desktop = resolve_audio_device(AudioMode::Desktop)?.context("Desktop audio not available")?;
    let sink = format!("jushot_capture_{}", std::process::id());
    let mut mixer = AudioMixer { modules: Vec::new() };
    load_audio_module(&mut mixer, "module-null-sink", &[
        format!("sink_name={sink}"), "sink_properties=device.description=JushotCapture".into(),
    ]).context("Could not create the mixed-audio sink (PipeWire/PulseAudio compatibility required)")?;
    for source in [&mic, &desktop] {
        load_audio_module(&mut mixer, "module-loopback", &[
            format!("source={source}"), format!("sink={sink}"), "latency_msec=60".into(),
        ]).context("Could not connect both audio sources to the mix")?;
    }
    Ok((format!("{sink}.monitor"), mixer))
}

fn prepare_audio(mode: AudioMode) -> Result<(Option<String>, Option<AudioMixer>)> {
    if mode == AudioMode::Mixed {
        let (device, mixer) = create_audio_mixer()?;
        Ok((Some(device), Some(mixer)))
    } else {
        Ok((resolve_audio_device(mode)?, None))
    }
}

fn gpu_codecs(codec: VideoCodec) -> (&'static str, &'static str) {
    match codec { VideoCodec::H264 => ("h264_nvenc", "h264_vaapi"), VideoCodec::Hevc => ("hevc_nvenc", "hevc_vaapi"), VideoCodec::Av1 => ("av1_nvenc", "av1_vaapi") }
}
fn candidate_gpu_encoder(encoders: &str, codec: VideoCodec, has_nvidia: bool, vaapi_device: Option<&str>) -> Option<Encoder> {
    // Advertising a codec does not guarantee that the device can encode it.
    let (nvenc, vaapi) = gpu_codecs(codec);
    if has_nvidia && ffmpeg_encoder_available(encoders, nvenc) {
        return Some(Encoder { codec: nvenc.into(), device: None });
    }
    if let Some(device) = vaapi_device {
        if ffmpeg_encoder_available(encoders, vaapi) {
            return Some(Encoder { codec: vaapi.into(), device: Some(device.into()) });
        }
    }
    None
}
pub fn gpu_encoder(encoders: &str, codec: VideoCodec) -> Option<Encoder> {
    let nvidia = Command::new("nvidia-smi").arg("-L").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    let device = ["/dev/dri/renderD128", "/dev/dri/renderD129", "/dev/dri/renderD130"].iter()
        .find(|p| fs::OpenOptions::new().read(true).write(true).open(p).is_ok()).copied();
    candidate_gpu_encoder(encoders, codec, nvidia, device)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_encoder_selection() {
        let formats = " V..... h264_nvenc NVIDIA\n V..... h264_vaapi VAAPI";
        assert_eq!(candidate_gpu_encoder(formats, VideoCodec::H264, true, None).unwrap().codec, "h264_nvenc");
        assert_eq!(candidate_gpu_encoder(formats, VideoCodec::H264, false, Some("/dev/dri/renderD128")).unwrap().codec, "h264_vaapi");
        assert!(candidate_gpu_encoder(" V..... libx264 CPU", VideoCodec::H264, false, None).is_none());
        assert!(candidate_gpu_encoder(formats, VideoCodec::Av1, true, None).is_none());
        assert_eq!(VideoCodec::Av1.software_codec(" V..... libsvtav1 Encoder").unwrap(), "libsvtav1");
    }

    #[test]
    fn parses_audio_sources() {
        let s = audio_sources("12 alsa_output.pci.monitor PipeWire\n13 alsa_input.usb-0 PipeWire\n");
        assert_eq!(s, vec!["alsa_output.pci.monitor".to_owned(), "alsa_input.usb-0".to_owned()]);
    }
}
