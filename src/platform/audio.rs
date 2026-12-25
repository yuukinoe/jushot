//! Microphone and desktop audio on macOS and Windows.
//!
//! FFmpeg has no input for desktop audio on either system. `cpal` can record
//! both, including loopback of the default output device, and `AudioFeed`
//! hands the samples to FFmpeg.
use crate::ffmpeg_recorder::AudioFeed;
use crate::recording::AudioMode;
use anyhow::{bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

struct Input { device: cpal::Device, config: cpal::SupportedStreamConfig }

fn input(mode: AudioMode) -> Result<Input> {
    let host = cpal::default_host();
    let (device, config) = match mode {
        AudioMode::Desktop => {
            let device = host.default_output_device().context("No audio output device found. Choose another audio mode")?;
            // An input stream on an output device records what it plays.
            let config = device.default_output_config();
            (device, config)
        }
        _ => {
            let device = host.default_input_device().context("No microphone found. Choose another audio mode")?;
            let config = device.default_input_config();
            (device, config)
        }
    };
    let config = config.with_context(|| format!("{} audio is not available", mode.label()))?;
    Ok(Input { device, config })
}

fn sources(mode: AudioMode) -> &'static [AudioMode] {
    match mode {
        AudioMode::Off => &[],
        AudioMode::Microphone => &[AudioMode::Microphone],
        AudioMode::Desktop => &[AudioMode::Desktop],
        AudioMode::Mixed => &[AudioMode::Microphone, AudioMode::Desktop],
    }
}

/// Fail before the selection closes if a chosen device does not exist.
pub fn check(mode: AudioMode) -> Result<()> {
    sources(mode).iter().try_for_each(|source| input(*source).map(drop))
}

/// Start capturing. Dropping the feeds stops it.
pub fn open(mode: AudioMode) -> Result<Vec<AudioFeed>> {
    sources(mode).iter().map(|source| {
        let Input { device, config } = input(*source)?;
        let mut feed = AudioFeed::new(config.sample_rate())?;
        let stream = match config.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, &config, &feed),
            SampleFormat::I16 => build::<i16>(&device, &config, &feed),
            SampleFormat::U16 => build::<u16>(&device, &config, &feed),
            SampleFormat::I32 => build::<i32>(&device, &config, &feed),
            format => bail!("unsupported audio sample format {format}"),
        }.with_context(|| format!("Cannot record {} audio", source.label()))?;
        stream.play().with_context(|| format!("Cannot start {} audio", source.label()))?;
        feed.keep_alive(stream);
        Ok(feed)
    }).collect()
}

fn build<T>(device: &cpal::Device, config: &cpal::SupportedStreamConfig, feed: &AudioFeed) -> Result<cpal::Stream>
where T: SizedSample, f32: FromSample<T> {
    let channels = config.channels().max(1) as usize;
    let sink = feed.sink();
    Ok(device.build_input_stream(config.clone().into(), move |data: &[T], _: &_| {
        sink.push(data.chunks_exact(channels).map(|frame| {
            let left = f32::from_sample(frame[0]);
            [left, frame.get(1).map_or(left, |right| f32::from_sample(*right))]
        }));
    }, |error| eprintln!("jushot: audio capture: {error}"), None)?)
}
