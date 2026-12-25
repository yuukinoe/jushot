//! Screen recording with FFmpeg's own capture devices: `gdigrab` on Windows
//! and `avfoundation` on macOS.
//!
//! Pausing finishes the current file and resuming starts another one. The
//! parts are joined without re-encoding when the recording stops, so a pause
//! leaves no frozen picture or timestamp gap behind.
use crate::platform;
use anyhow::{Context, Result};
use std::any::Any;
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Raw audio handed to FFmpeg over a loopback connection. Loopback devices
/// deliver nothing at all during silence, so gaps are filled by the clock;
/// otherwise later sound would move forward against the picture.
pub struct AudioFeed {
    port: u16,
    rate: u32,
    sink: AudioSink,
    stop: Arc<AtomicBool>,
    stream: Option<Box<dyn Any>>,
}

#[derive(Clone)]
pub struct AudioSink { queue: Arc<Mutex<VecDeque<[f32; 2]>>>, connected: Arc<AtomicBool>, limit: usize }

impl AudioSink {
    pub fn push(&self, frames: impl Iterator<Item = [f32; 2]>) {
        // Sound from before FFmpeg is ready would only delay everything else.
        if !self.connected.load(Ordering::Relaxed) { return; }
        let Ok(mut queue) = self.queue.lock() else { return; };
        queue.extend(frames);
        let excess = queue.len().saturating_sub(self.limit);
        queue.drain(..excess);
    }
}

/// Silent frames to insert before `available` captured ones. Device callbacks
/// arrive in bursts, so small deficits are normal and must not be padded.
fn missing_frames(elapsed: Duration, rate: u32, sent: u64, available: u64) -> u64 {
    let due = (elapsed.as_secs_f64() * f64::from(rate)) as u64;
    let deficit = due.saturating_sub(sent + available);
    if deficit > u64::from(rate) * 60 / 1000 { deficit } else { 0 }
}

impl AudioFeed {
    pub fn new(rate: u32) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).context("cannot open the audio connection")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let sink = AudioSink { queue: Arc::default(), connected: Arc::default(), limit: rate as usize * 2 };
        let stop = Arc::new(AtomicBool::new(false));
        std::thread::spawn({
            let (sink, stop) = (sink.clone(), stop.clone());
            move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => { let _ = send_audio(stream, &sink, &stop, rate); return; }
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            }
        });
        Ok(Self { port, rate, sink, stop, stream: None })
    }
    pub fn sink(&self) -> AudioSink { self.sink.clone() }
    /// Own the capture stream for as long as the feed exists.
    pub fn keep_alive(&mut self, stream: impl Any) { self.stream = Some(Box::new(stream)); }
}
impl Drop for AudioFeed {
    fn drop(&mut self) { self.stop.store(true, Ordering::Relaxed); }
}

fn send_audio(mut stream: TcpStream, sink: &AudioSink, stop: &AtomicBool, rate: u32) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    sink.connected.store(true, Ordering::Relaxed);
    let started = Instant::now();
    let mut sent = 0u64;
    let mut bytes = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let frames: Vec<[f32; 2]> = sink.queue.lock().map(|mut queue| queue.drain(..).collect()).unwrap_or_default();
        let silence = missing_frames(started.elapsed(), rate, sent, frames.len() as u64);
        bytes.clear();
        bytes.resize(silence as usize * 8, 0);
        for sample in frames.iter().flatten() { bytes.extend_from_slice(&sample.to_le_bytes()); }
        stream.write_all(&bytes)?;
        sent += silence + frames.len() as u64;
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// Region in physical pixels, relative to the recorded display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region { pub x: i32, pub y: i32, pub width: i32, pub height: i32 }

impl Region {
    /// Keep the region on the display and make its size even, which 4:2:0
    /// video requires.
    pub fn fit(self, width: i32, height: i32) -> Self {
        let (x, y) = (self.x.clamp(0, (width - 2).max(0)), self.y.clamp(0, (height - 2).max(0)));
        let even = |length: i32, limit: i32| (length.min(limit) & !1).max(2);
        Self { x, y, width: even(self.width, width - x), height: even(self.height, height - y) }
    }
}

/// What FFmpeg records: input options, and filters that select the region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoInput { pub args: Vec<String>, pub filter: String }

fn strings<const N: usize>(args: [&str; N]) -> Vec<String> { args.map(str::to_owned).to_vec() }

/// `origin` is the display's position on the Windows desktop.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_input(origin: (i32, i32), region: Region, fps: u32) -> VideoInput {
    let mut args = strings(["-f", "gdigrab", "-draw_mouse", "1", "-framerate"]);
    args.extend([fps.to_string(), "-offset_x".into(), (origin.0 + region.x).to_string(),
        "-offset_y".into(), (origin.1 + region.y).to_string(),
        "-video_size".into(), format!("{}x{}", region.width, region.height), "-i".into(), "desktop".into()]);
    VideoInput { args, filter: "null".into() }
}

/// `screen` is the display's position in the system's list.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn macos_input(screen: usize, region: Region, fps: u32) -> VideoInput {
    let mut args = strings(["-f", "avfoundation", "-capture_cursor", "1", "-pixel_format", "bgr0", "-framerate"]);
    args.extend([fps.to_string(), "-i".into(), format!("Capture screen {screen}:none")]);
    // The device ignores the requested rate while nothing on screen changes.
    let Region { x, y, width, height } = region;
    VideoInput { args, filter: format!("crop={width}:{height}:{x}:{y},fps={fps}") }
}

pub fn encoder_args(codec: &str, region: Region, fps: u32) -> Vec<String> {
    let mut args = strings(["-c:v", codec, "-pix_fmt", "yuv420p"]);
    if codec.ends_with("_nvenc") || codec.ends_with("_qsv") || codec.ends_with("_amf") || codec.ends_with("_videotoolbox") {
        // Hardware encoders share no quality option, and their default bit
        // rates are far too low for text. About 0.12 bits per pixel.
        let bits = i64::from(region.width) * i64::from(region.height) * i64::from(fps) * 12 / 100;
        args.extend(["-b:v".into(), bits.clamp(2_000_000, 60_000_000).to_string()]);
    } else {
        args.extend(match codec {
            "libsvtav1" => strings(["-preset", "9", "-crf", "32"]),
            "libaom-av1" => strings(["-cpu-used", "8", "-usage", "realtime", "-crf", "32"]),
            _ => strings(["-preset", "veryfast", "-crf", "21"]),
        });
    }
    // QuickTime does not play HEVC with FFmpeg's default tag.
    if codec.contains("hevc") || codec == "libx265" { args.extend(strings(["-tag:v", "hvc1"])); }
    args
}

/// Everything needed to start another part of the same recording.
pub struct Plan {
    pub video: VideoInput,
    pub encoder: Vec<String>,
    /// Opens the audio devices again for every part.
    pub audio: Box<dyn Fn() -> Result<Vec<AudioFeed>>>,
    /// Finished file.
    pub output: PathBuf,
    pub log: Option<PathBuf>,
}

fn command_for(plan: &Plan, feeds: &[AudioFeed], part: &Path) -> Command {
    let mut command = platform::command("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "warning", "-y", "-thread_queue_size", "64"]).args(&plan.video.args);
    for feed in feeds {
        command.args(["-thread_queue_size", "1024", "-probesize", "32", "-analyzeduration", "0", "-f", "f32le", "-ar"])
            .arg(feed.rate.to_string()).args(["-ac", "2", "-i"])
            .arg(format!("tcp://127.0.0.1:{}", feed.port));
    }
    let mut graph = format!("[0:v]{}[v]", plan.video.filter);
    match feeds.len() {
        0 => {}
        1 => graph += ";[1:a]anull[a]",
        count => {
            graph += ";";
            for index in 1..=count { graph += &format!("[{index}:a]"); }
            graph += &format!("amix=inputs={count}:duration=longest:normalize=0[a]");
        }
    }
    command.arg("-filter_complex").arg(graph).args(["-map", "[v]"]).args(&plan.encoder);
    if !feeds.is_empty() { command.args(["-map", "[a]", "-c:a", "aac", "-b:a", "192k"]); }
    command.args(["-movflags", "+faststart", "-f", "mp4"]).arg(part);
    command
}

struct Running { child: Child, input: Option<ChildStdin>, _audio: Vec<AudioFeed> }
impl Running {
    /// FFmpeg finishes its file when it reads `q`. This works on every
    /// system, unlike signals.
    fn finish(&mut self) {
        if let Some(mut input) = self.input.take() { let _ = input.write_all(b"q\n"); }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Recording, Paused, Stopping, Joining }

pub struct Recorder {
    plan: Plan,
    parts: Vec<PathBuf>,
    running: Option<Running>,
    phase: Phase,
    list: Option<tempfile::NamedTempFile>,
}

impl Recorder {
    pub fn start(plan: Plan) -> Result<Self> {
        let mut recorder = Self { plan, parts: Vec::new(), running: None, phase: Phase::Recording, list: None };
        recorder.start_part()?;
        Ok(recorder)
    }

    fn log(&self) -> Stdio {
        self.plan.log.as_ref()
            .and_then(|path| fs::File::options().create(true).append(true).open(path).ok())
            .map_or_else(Stdio::null, Stdio::from)
    }

    fn spawn(&mut self, mut command: Command, audio: Vec<AudioFeed>) -> Result<()> {
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(self.log())
            .spawn().context("failed to launch ffmpeg")?;
        let input = child.stdin.take();
        self.running = Some(Running { child, input, _audio: audio });
        Ok(())
    }

    fn start_part(&mut self) -> Result<()> {
        let name = self.plan.output.file_stem().context("recording has no filename")?.to_string_lossy();
        let part = self.plan.output.with_file_name(format!(".{name}.part{}.mp4", self.parts.len()));
        let feeds = (self.plan.audio)()?;
        let command = command_for(&self.plan, &feeds, &part);
        self.spawn(command, feeds)?;
        self.parts.push(part);
        Ok(())
    }

    fn join_parts(&mut self) -> Result<()> {
        let mut list = tempfile::Builder::new().prefix("jushot-parts-").suffix(".txt").tempfile()?;
        for part in &self.parts {
            // FFmpeg's list syntax: quoted, with ' written as '\''.
            let path = part.to_string_lossy().replace('\'', "'\\''");
            writeln!(list, "file '{path}'")?;
        }
        list.flush()?;
        let mut command = platform::command("ffmpeg");
        command.args(["-hide_banner", "-loglevel", "warning", "-y", "-f", "concat", "-safe", "0", "-i"])
            .arg(list.path()).args(["-map", "0", "-c", "copy", "-movflags", "+faststart", "-f", "mp4"])
            .arg(&self.plan.output);
        self.list = Some(list);
        self.phase = Phase::Joining;
        self.spawn(command, Vec::new())
    }

    /// Keep what was recorded so that the caller can preserve it.
    fn fail(&mut self) -> Option<bool> {
        self.running = None;
        // A failed join leaves the parts, which are worth more than its output.
        if self.phase != Phase::Joining {
            let size = |path: &PathBuf| fs::metadata(path).map_or(0, |meta| meta.len());
            if let [part] = self.parts.as_slice() {
                if size(part) > 0 { let _ = fs::rename(part, &self.plan.output); }
                else { let _ = fs::remove_file(part); }
            }
        }
        Some(false)
    }

    /// None while recording, paused or finishing; then whether it succeeded.
    pub fn try_wait(&mut self) -> io::Result<Option<bool>> {
        if let Some(running) = &mut self.running {
            let Some(status) = running.child.try_wait()? else { return Ok(None); };
            self.running = None;
            // A part that ends by itself means the capture broke.
            if !status.success() || self.phase == Phase::Recording { return Ok(self.fail()); }
        }
        match self.phase {
            Phase::Recording | Phase::Paused => Ok(None),
            Phase::Stopping if self.parts.len() == 1 => {
                Ok(Some(fs::rename(&self.parts[0], &self.plan.output).is_ok()))
            }
            Phase::Stopping => match self.join_parts() {
                Ok(()) => Ok(None),
                Err(error) => { eprintln!("jushot: cannot join the recording: {error:#}"); Ok(self.fail()) }
            },
            Phase::Joining => {
                for part in &self.parts { let _ = fs::remove_file(part); }
                Ok(Some(true))
            }
        }
    }

    pub fn stop(&mut self) {
        if matches!(self.phase, Phase::Stopping | Phase::Joining) { return; }
        self.phase = Phase::Stopping;
        if let Some(running) = &mut self.running { running.finish(); }
    }

    pub fn pause(&mut self) -> bool {
        if self.phase != Phase::Recording { return false; }
        self.phase = Phase::Paused;
        if let Some(running) = &mut self.running { running.finish(); }
        true
    }

    /// Fails while the part before the pause is still being written.
    pub fn resume(&mut self) -> bool {
        if self.phase != Phase::Paused || !matches!(self.try_wait(), Ok(None)) || self.running.is_some() { return false; }
        if let Err(error) = self.start_part() {
            eprintln!("jushot: cannot resume recording: {error:#}");
            return false;
        }
        self.phase = Phase::Recording;
        true
    }

    /// There is no gentler signal than `q` that works everywhere.
    pub fn terminate(&mut self) { self.kill(); }
    pub fn kill(&mut self) {
        if let Some(running) = &mut self.running { let _ = running.child.kill(); }
    }
    pub fn wait(&mut self) {
        if let Some(running) = &mut self.running { let _ = running.child.wait(); }
    }
}

/// Encoders FFmpeg lists may have no matching hardware, so try each one.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn encoder_works(codec: &str) -> bool {
    static KNOWN: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());
    let mut known = KNOWN.lock().expect("encoder cache");
    if let Some((_, works)) = known.iter().find(|(name, _)| name == codec) { return *works; }
    let works = platform::command("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "lavfi", "-i", "color=black:s=640x360:r=30:d=0.2",
            "-pix_fmt", "yuv420p", "-c:v", codec, "-f", "null", "-"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .status().is_ok_and(|status| status.success());
    known.push((codec.to_owned(), works));
    works
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for(recorder: &mut Recorder) -> bool {
        for _ in 0..600 {
            if let Some(success) = recorder.try_wait().unwrap() { return success; }
            std::thread::sleep(Duration::from_millis(25));
        }
        recorder.kill();
        panic!("recording did not finish");
    }

    fn probe(path: &Path) -> (f64, String) {
        let output = Command::new("ffprobe").args(["-v", "error", "-show_entries", "stream=codec_type:format=duration",
            "-of", "default=noprint_wrappers=1:nokey=1"]).arg(path).output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let duration = text.lines().last().unwrap().parse().unwrap();
        (duration, text)
    }

    /// The real recorder with a generated picture instead of the screen.
    fn plan(output: PathBuf, tone: bool) -> Plan {
        let region = Region { x: 0, y: 0, width: 320, height: 240 };
        let args = ["-re", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=30"].map(str::to_owned).to_vec();
        Plan {
            video: VideoInput { args, filter: "null".into() }, encoder: encoder_args("libx264", region, 30),
            audio: Box::new(move || {
                if !tone { return Ok(Vec::new()); }
                let mut feeds = Vec::new();
                for _ in 0..2 {
                    let feed = AudioFeed::new(48_000)?;
                    let (sink, stop) = (feed.sink(), feed.stop.clone());
                    std::thread::spawn(move || while !stop.load(Ordering::Relaxed) {
                        sink.push((0..480).map(|n| [(n as f32 * 0.06).sin() * 0.2; 2]));
                        std::thread::sleep(Duration::from_millis(10));
                    });
                    feeds.push(feed);
                }
                Ok(feeds)
            }),
            output, log: None,
        }
    }

    fn have_ffmpeg() -> bool {
        let found = Command::new("ffmpeg").arg("-version").output().is_ok();
        if !found { eprintln!("skipped: ffmpeg is not installed"); }
        found
    }

    #[test]
    fn pause_leaves_no_gap_and_parts_are_joined() {
        if !have_ffmpeg() { return; }
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("Jushot_it's.mp4");
        let logs = tempfile::tempdir().unwrap();
        let log = logs.path().join("ffmpeg.log");
        let mut recorder = Recorder::start(Plan { log: Some(log.clone()), ..plan(output.clone(), true) }).unwrap();
        #[track_caller]
        fn recorded_for(recorder: &mut Recorder, time: Duration, log: &Path) {
            std::thread::sleep(time);
            assert_eq!(recorder.try_wait().unwrap(), None, "{}", fs::read_to_string(log).unwrap_or_default());
        }
        let recorded = |recorder: &mut Recorder, time: Duration| recorded_for(recorder, time, &log);
        recorded(&mut recorder, Duration::from_millis(1500));
        assert!(recorder.pause());
        assert!(!recorder.pause());
        recorded(&mut recorder, Duration::from_millis(3000));
        assert!(recorder.resume());
        recorded(&mut recorder, Duration::from_millis(1500));
        recorder.stop();
        assert!(wait_for(&mut recorder));
        let (duration, streams) = probe(&output);
        assert!((1.5..4.5).contains(&duration), "the 3 s pause is not part of the video: {duration}");
        assert!(streams.contains("video") && streams.contains("audio"), "{streams}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no parts are left behind");
    }

    #[test]
    fn broken_capture_is_reported_as_failure() {
        if !have_ffmpeg() { return; }
        let dir = tempfile::tempdir().unwrap();
        let mut broken = plan(dir.path().join("Jushot_x.mp4"), false);
        broken.video.args = strings(["-f", "lavfi", "-i", "no_such_source"]);
        let mut recorder = Recorder::start(broken).unwrap();
        assert!(!wait_for(&mut recorder));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn regions_become_even_and_stay_on_the_display() {
        let region = Region { x: 1801, y: -4, width: 641, height: 361 };
        assert_eq!(region.fit(1920, 1080), Region { x: 1801, y: 0, width: 118, height: 360 });
        let region = Region { x: 10, y: 20, width: 100, height: 50 };
        let input = windows_input((-1920, 40), region, 60);
        assert_eq!(input.args[4..].join(" "),
            "-framerate 60 -offset_x -1910 -offset_y 60 -video_size 100x50 -i desktop");
        assert_eq!(macos_input(1, region, 30).filter, "crop=100:50:10:20,fps=30");
    }

    #[test]
    fn only_real_gaps_are_filled_with_silence() {
        let second = Duration::from_secs(1);
        assert_eq!(missing_frames(second, 48_000, 47_000, 480), 0);
        assert_eq!(missing_frames(second, 48_000, 24_000, 480), 23_520);
        assert_eq!(missing_frames(second, 48_000, 50_000, 0), 0);
    }
}
