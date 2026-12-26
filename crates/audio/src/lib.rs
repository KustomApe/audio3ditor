//! CoreAudio I/O through cpal: the output stream that plays the project, and the input stream that
//! records into an audio track.
//!
//! The UI publishes a fresh `Project` snapshot whenever it changes; the output callback picks it up
//! lock-free. The UI keeps the last few snapshots alive, so the audio thread never frees one.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use arc_swap::ArcSwap;
use audio3ditor_dsp::{Engine, Meters};
use audio3ditor_types::{AudioData, Project};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample};

/// Which devices to use and how, as chosen in the Audio settings. `None` means the system's
/// default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceSettings {
    pub output: Option<String>,
    pub input: Option<String>,
    pub sample_rate: Option<u32>,
    /// Frames per buffer: smaller is quicker to respond but needs more of the CPU.
    pub buffer_frames: Option<u32>,
}

/// Sample rates offered in the settings, when the device supports them.
pub const SAMPLE_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
/// Buffer sizes offered in the settings, when the device supports them.
pub const BUFFER_SIZES: [u32; 7] = [32, 64, 128, 256, 512, 1024, 2048];

/// What a device can do, for the settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    /// Of [`SAMPLE_RATES`], the ones the device supports.
    pub sample_rates: Vec<u32>,
    /// Of [`BUFFER_SIZES`], the ones the device supports; empty when it doesn't say.
    pub buffer_sizes: Vec<u32>,
}

/// The names of the output devices, or of the input devices when `input`.
pub fn device_names(input: bool) -> Vec<String> {
    let host = cpal::default_host();
    let devices = if input {
        host.input_devices().map(|d| d.collect::<Vec<_>>())
    } else {
        host.output_devices().map(|d| d.collect::<Vec<_>>())
    };
    devices
        .map(|d| d.iter().filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default()
}

/// What the named device (or the default one) can do.
pub fn device_info(input: bool, name: Option<&str>) -> Result<DeviceInfo> {
    let (device, name) = find_device(input, name)?;
    let ranges = supported(&device, input)?;
    let spans: Vec<(u32, u32)> = ranges
        .iter()
        .map(|r| (r.min_sample_rate().0, r.max_sample_rate().0))
        .collect();
    let buffers: Vec<(u32, u32)> = ranges
        .iter()
        .filter_map(|r| match r.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max } => Some((*min, *max)),
            cpal::SupportedBufferSize::Unknown => None,
        })
        .collect();
    Ok(DeviceInfo {
        name,
        sample_rates: SAMPLE_RATES
            .into_iter()
            .filter(|&r| spans.iter().any(|&(lo, hi)| (lo..=hi).contains(&r)))
            .collect(),
        buffer_sizes: BUFFER_SIZES
            .into_iter()
            .filter(|&b| buffers.iter().any(|&(lo, hi)| (lo..=hi).contains(&b)))
            .collect(),
    })
}

fn supported(device: &cpal::Device, input: bool) -> Result<Vec<cpal::SupportedStreamConfigRange>> {
    Ok(if input {
        device
            .supported_input_configs()
            .context("couldn't read the input configurations")?
            .collect()
    } else {
        device
            .supported_output_configs()
            .context("couldn't read the output configurations")?
            .collect()
    })
}

/// The named device, or the default one when it is `None` or no longer connected.
fn find_device(input: bool, name: Option<&str>) -> Result<(cpal::Device, String)> {
    let host = cpal::default_host();
    let named = name.and_then(|name| {
        let mut devices = if input {
            host.input_devices().ok()?.collect::<Vec<_>>()
        } else {
            host.output_devices().ok()?.collect::<Vec<_>>()
        };
        let i = devices.iter().position(|d| d.name().is_ok_and(|n| n == name))?;
        Some(devices.swap_remove(i))
    });
    let device = match named {
        Some(d) => d,
        None if input => host
            .default_input_device()
            .ok_or_else(|| anyhow!("no audio input device"))?,
        None => host
            .default_output_device()
            .ok_or_else(|| anyhow!("no audio output device"))?,
    };
    let name = device
        .name()
        .unwrap_or_else(|_| if input { "Input" } else { "Output" }.into());
    Ok((device, name))
}

/// Of the device's configurations, the one to open: its default, at `rate` when one of its
/// configurations supports it (preferring float samples and two channels or more).
fn choose_config(
    default: cpal::SupportedStreamConfig,
    ranges: &[cpal::SupportedStreamConfigRange],
    rate: Option<u32>,
) -> cpal::SupportedStreamConfig {
    let Some(rate) = rate.filter(|&r| r != default.sample_rate().0) else {
        return default;
    };
    ranges
        .iter()
        .filter(|r| (r.min_sample_rate().0..=r.max_sample_rate().0).contains(&rate))
        .max_by_key(|r| {
            (
                r.sample_format() == default.sample_format(),
                r.channels() >= 2,
                r.sample_format() == SampleFormat::F32,
            )
        })
        .map(|r| (*r).with_sample_rate(cpal::SampleRate(rate)))
        .unwrap_or(default)
}

/// The stream settings for `config`, with `frames` per buffer when the device allows it.
fn stream_config(config: &cpal::SupportedStreamConfig, frames: Option<u32>) -> cpal::StreamConfig {
    let mut out = config.config();
    if let (Some(frames), cpal::SupportedBufferSize::Range { min, max }) = (frames, config.buffer_size()) {
        out.buffer_size = cpal::BufferSize::Fixed(frames.clamp(*min, *max));
    }
    out
}

/// Playback state shared with the audio thread. Positions are seconds on the timeline.
#[derive(Debug, Default)]
pub struct Transport {
    playing: AtomicBool,
    position: AtomicU64,
    seek_to: AtomicU64,
    seek_pending: AtomicBool,
}

impl Transport {
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn position(&self) -> f64 {
        f64::from_bits(self.position.load(Ordering::Relaxed))
    }

    pub fn seek(&self, secs: f64) {
        let secs = secs.max(0.0);
        self.seek_to.store(secs.to_bits(), Ordering::Relaxed);
        self.position.store(secs.to_bits(), Ordering::Relaxed);
        self.seek_pending.store(true, Ordering::Release);
    }

    pub fn play(&self) {
        // Restart from where the playhead is, with fresh effect tails.
        self.seek(self.position());
        self.playing.store(true, Ordering::Release);
    }

    pub fn stop(&self) {
        self.playing.store(false, Ordering::Release);
    }
}

pub struct Output {
    _stream: cpal::Stream,
    pub transport: Arc<Transport>,
    pub meters: Arc<Meters>,
    project: Arc<ArcSwap<Project>>,
    keep: VecDeque<Arc<Project>>,
    pub sample_rate: u32,
    pub device_name: String,
    /// Frames per buffer, when set rather than left to the device.
    pub buffer_frames: Option<u32>,
    /// Set by the audio thread when the device fails, for example when it is unplugged.
    failed: Arc<AtomicBool>,
}

impl Output {
    /// Opens the output device chosen in `settings`, or the default one when that is missing.
    pub fn start(project: Project, settings: &DeviceSettings) -> Result<Self> {
        let (device, device_name) = find_device(false, settings.output.as_deref())?;
        let default = device
            .default_output_config()
            .context("couldn't read the output configuration")?;
        let ranges = supported(&device, false).unwrap_or_default();
        let config = choose_config(default, &ranges, settings.sample_rate);
        let sample_rate = config.sample_rate().0;
        let channels = config.channels() as usize;
        let snapshot = Arc::new(project);
        let shared = Arc::new(ArcSwap::new(snapshot.clone()));
        let transport = Arc::new(Transport::default());
        let meters = Arc::new(Meters::default());
        let ctx = Callback {
            engine: Engine::new(sample_rate),
            project: shared.clone(),
            transport: transport.clone(),
            meters: meters.clone(),
            channels,
            l: vec![0.0; 8192],
            r: vec![0.0; 8192],
        };
        let stream_config = stream_config(&config, settings.buffer_frames);
        let buffer_frames = match stream_config.buffer_size {
            cpal::BufferSize::Fixed(n) => Some(n),
            cpal::BufferSize::Default => None,
        };
        let failed = Arc::new(AtomicBool::new(false));
        let stream = match config.sample_format() {
            SampleFormat::F32 => build_output::<f32>(&device, &stream_config, ctx, failed.clone()),
            SampleFormat::I16 => build_output::<i16>(&device, &stream_config, ctx, failed.clone()),
            SampleFormat::I32 => build_output::<i32>(&device, &stream_config, ctx, failed.clone()),
            other => bail!("unsupported output sample format {other:?}"),
        }?;
        stream.play().context("couldn't start audio output")?;
        Ok(Self {
            _stream: stream,
            transport,
            meters,
            project: shared,
            keep: VecDeque::from([snapshot]),
            sample_rate,
            device_name,
            buffer_frames,
            failed,
        })
    }

    /// Whether the device has failed since it was opened, so the output should be opened again.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn publish(&mut self, project: Project) {
        let snapshot = Arc::new(project);
        self.project.store(snapshot.clone());
        self.keep.push_back(snapshot);
        while self.keep.len() > 4 {
            self.keep.pop_front();
        }
    }
}

struct Callback {
    engine: Engine,
    project: Arc<ArcSwap<Project>>,
    transport: Arc<Transport>,
    meters: Arc<Meters>,
    channels: usize,
    l: Vec<f32>,
    r: Vec<f32>,
}

impl Callback {
    fn fill<T: SizedSample + cpal::FromSample<f32>>(&mut self, data: &mut [T]) {
        let channels = self.channels.max(1);
        let frames = data.len() / channels;
        let t = &self.transport;
        if t.seek_pending.swap(false, Ordering::Acquire) {
            t.position
                .store(t.seek_to.load(Ordering::Relaxed), Ordering::Relaxed);
            self.engine.reset();
        }
        if !t.is_playing() {
            data.fill(T::EQUILIBRIUM);
            return;
        }
        if self.l.len() < frames {
            self.l.resize(frames, 0.0);
            self.r.resize(frames, 0.0);
        }
        let project = self.project.load();
        let sr = self.engine.sample_rate() as f64;
        let looping = project.looping;
        let (loop_start, loop_end) = (
            project.beats_to_secs(looping.start),
            project.beats_to_secs(looping.end),
        );
        let wrap = looping.enabled && loop_end > loop_start;
        let mut pos = t.position();
        let mut done = 0;
        while done < frames {
            let mut n = frames - done;
            let in_loop = wrap && pos < loop_end;
            if in_loop {
                n = n.min((((loop_end - pos) * sr).ceil() as usize).max(1));
            }
            let (l, r) = (&mut self.l[done..done + n], &mut self.r[done..done + n]);
            self.engine.render(&project, pos, l, r, Some(&self.meters));
            pos += n as f64 / sr;
            done += n;
            if in_loop && pos >= loop_end - 0.5 / sr {
                pos = loop_start;
            }
        }
        t.position.store(pos.to_bits(), Ordering::Relaxed);
        for (i, frame) in data.chunks_mut(channels).enumerate() {
            let (l, r) = (self.l[i], self.r[i]);
            if channels == 1 {
                frame[0] = T::from_sample((l + r) * 0.5);
                continue;
            }
            for (ch, out) in frame.iter_mut().enumerate() {
                *out = T::from_sample(match ch {
                    0 => l,
                    1 => r,
                    _ => 0.0,
                });
            }
        }
    }
}

fn build_output<T: SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut ctx: Callback,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream> {
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| ctx.fill(data),
            move |e| {
                eprintln!("audio output error: {e}");
                if matches!(e, cpal::StreamError::DeviceNotAvailable) {
                    failed.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .context("couldn't open the audio output")
}

/// Records the input device chosen in the settings until finished.
pub struct Recorder {
    _stream: cpal::Stream,
    consumer: rtrb::Consumer<f32>,
    channels: usize,
    pub sample_rate: u32,
    pub device_name: String,
    data: Vec<Vec<f32>>,
    pending: Vec<f32>,
    pub peak: f32,
}

impl Recorder {
    /// Opens the input device chosen in `settings` (or the default one), at the output's sample
    /// rate when the input supports it, so the recording needs no conversion.
    pub fn start(settings: &DeviceSettings, rate: Option<u32>) -> Result<Self> {
        let (device, device_name) = find_device(true, settings.input.as_deref())?;
        let default = device
            .default_input_config()
            .context("couldn't read the input configuration")?;
        let ranges = supported(&device, true).unwrap_or_default();
        let config = choose_config(default, &ranges, rate);
        let sample_rate = config.sample_rate().0;
        let channels = config.channels() as usize;
        let (producer, consumer) = rtrb::RingBuffer::new(sample_rate as usize * channels.max(1) * 4);
        let stream_config = stream_config(&config, settings.buffer_frames);
        let stream = match config.sample_format() {
            SampleFormat::F32 => build_input::<f32>(&device, &stream_config, producer),
            SampleFormat::I16 => build_input::<i16>(&device, &stream_config, producer),
            SampleFormat::I32 => build_input::<i32>(&device, &stream_config, producer),
            other => bail!("unsupported input sample format {other:?}"),
        }?;
        stream.play().context("couldn't start recording")?;
        Ok(Self {
            _stream: stream,
            consumer,
            channels: channels.max(1),
            sample_rate,
            device_name,
            data: vec![Vec::new(); channels.clamp(1, 2)],
            pending: Vec::new(),
            peak: 0.0,
        })
    }

    /// Moves what the input has captured so far into the recording. Call it often.
    pub fn drain(&mut self) {
        let available = self.consumer.slots();
        if let Ok(chunk) = self.consumer.read_chunk(available) {
            self.pending.extend(chunk);
        }
        let whole = self.pending.len() / self.channels * self.channels;
        for frame in self.pending[..whole].chunks(self.channels) {
            for (ch, out) in self.data.iter_mut().enumerate() {
                let v = frame[ch];
                self.peak = self.peak.max(v.abs());
                out.push(v);
            }
        }
        self.pending.drain(..whole);
    }

    pub fn seconds(&self) -> f64 {
        self.data[0].len() as f64 / self.sample_rate as f64
    }

    pub fn finish(mut self) -> AudioData {
        self.drain();
        AudioData {
            sample_rate: self.sample_rate,
            channels: self.data,
        }
    }
}

fn build_input<T: SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut producer: rtrb::Producer<f32>,
) -> Result<cpal::Stream>
where
    f32: cpal::FromSample<T>,
{
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                for &s in data {
                    // A full buffer drops samples rather than blocking the audio thread.
                    let _ = producer.push(<f32 as cpal::FromSample<T>>::from_sample_(s));
                }
            },
            |e| eprintln!("audio input error: {e}"),
            None,
        )
        .context("couldn't open the audio input")
}

#[cfg(test)]
mod tests {
    use cpal::{SampleRate, SupportedBufferSize, SupportedStreamConfig, SupportedStreamConfigRange};

    use super::*;

    fn range(channels: u16, lo: u32, hi: u32, format: SampleFormat) -> SupportedStreamConfigRange {
        let buffers = SupportedBufferSize::Range { min: 64, max: 1024 };
        SupportedStreamConfigRange::new(channels, SampleRate(lo), SampleRate(hi), buffers, format)
    }

    #[test]
    fn chooses_the_sample_rate_and_buffer() {
        let buffers = SupportedBufferSize::Range { min: 64, max: 1024 };
        let default = SupportedStreamConfig::new(2, SampleRate(48_000), buffers, SampleFormat::F32);
        let ranges = [
            range(1, 44_100, 96_000, SampleFormat::F32),
            range(2, 44_100, 96_000, SampleFormat::F32),
            range(2, 44_100, 192_000, SampleFormat::I16),
        ];
        let c = choose_config(default.clone(), &ranges, Some(96_000));
        assert_eq!(
            (c.sample_rate().0, c.channels(), c.sample_format()),
            (96_000, 2, SampleFormat::F32)
        );
        let c = choose_config(default.clone(), &ranges, Some(192_000));
        assert_eq!(
            (c.sample_rate().0, c.sample_format()),
            (192_000, SampleFormat::I16)
        );
        assert_eq!(
            choose_config(default.clone(), &ranges, Some(22_050)),
            default,
            "unsupported"
        );
        assert_eq!(choose_config(default.clone(), &ranges, None), default);

        assert_eq!(
            stream_config(&default, Some(256)).buffer_size,
            cpal::BufferSize::Fixed(256)
        );
        assert_eq!(
            stream_config(&default, Some(4096)).buffer_size,
            cpal::BufferSize::Fixed(1024)
        );
        assert_eq!(
            stream_config(&default, None).buffer_size,
            cpal::BufferSize::Default
        );
        let unknown = SupportedStreamConfig::new(
            2,
            SampleRate(48_000),
            SupportedBufferSize::Unknown,
            SampleFormat::F32,
        );
        assert_eq!(
            stream_config(&unknown, Some(256)).buffer_size,
            cpal::BufferSize::Default
        );
    }
}
