//! CoreAudio I/O through cpal: the output stream that plays the project, and the input stream that
//! records into an audio track.
//!
//! The UI publishes a fresh `Project` snapshot whenever it changes; the output callback picks it up
//! lock-free. The UI keeps the last few snapshots alive, so the audio thread never frees one.
//!
//! A recording is put where it was played against: the output tells when each stretch of the song
//! reaches the device, the input when each sample was captured, both on the host's clock, so every
//! sample of the input has its place in the song (see [`Takes`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result, anyhow, bail};
use arc_swap::ArcSwap;
use audio3ditor_dsp::{CountIn, Engine, Meters, add_count_in};
use audio3ditor_types::{AudioData, Project};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample, StreamInstant};

/// The instant both streams measure time from: the first time the output played.
type Origin = Arc<OnceLock<StreamInstant>>;

/// Nanoseconds from `origin` to `t`, negative when `t` is earlier.
fn nanos(origin: &StreamInstant, t: &StreamInstant) -> i64 {
    match t.duration_since(origin) {
        Some(d) => d.as_nanos() as i64,
        None => -(origin.duration_since(t).unwrap_or_default().as_nanos() as i64),
    }
}

/// A stretch of the song the output played: `frames` frames at the output's rate from `pos`
/// seconds, reaching the device `at` nanoseconds after the origin. `pass` counts the times the
/// loop went round, and `pos` is before the playback start during a count-in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub at: i64,
    pub pos: f64,
    pub frames: u32,
    pub pass: u32,
}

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
    /// Seconds of count-in left before the song plays.
    count_left: AtomicU64,
    count_beats: AtomicU32,
    count_beat_secs: AtomicU64,
    count_beats_per_bar: AtomicU32,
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

    /// Plays from the playhead, after `count` clicks when there is one.
    pub fn play_after(&self, count: Option<CountIn>) {
        let secs = match count {
            Some(c) => {
                self.count_beats.store(c.beats, Ordering::Relaxed);
                self.count_beat_secs
                    .store(c.beat_secs.to_bits(), Ordering::Relaxed);
                self.count_beats_per_bar.store(c.beats_per_bar, Ordering::Relaxed);
                c.secs()
            }
            None => 0.0,
        };
        self.count_left.store(secs.to_bits(), Ordering::Relaxed);
        self.play();
    }

    /// Whether the count-in is still clicking.
    pub fn counting_in(&self) -> bool {
        self.is_playing() && f64::from_bits(self.count_left.load(Ordering::Relaxed)) > 0.0
    }

    fn count_in(&self) -> CountIn {
        CountIn {
            beats: self.count_beats.load(Ordering::Relaxed),
            beat_secs: f64::from_bits(self.count_beat_secs.load(Ordering::Relaxed)),
            beats_per_bar: self.count_beats_per_bar.load(Ordering::Relaxed),
        }
    }

    pub fn stop(&self) {
        self.playing.store(false, Ordering::Release);
        self.count_left.store(0.0f64.to_bits(), Ordering::Relaxed);
    }
}

pub struct Output {
    _stream: cpal::Stream,
    pub transport: Arc<Transport>,
    origin: Origin,
    segments: rtrb::Consumer<Segment>,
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
        let origin = Origin::default();
        let (segments_in, segments) = rtrb::RingBuffer::new(SEGMENTS);
        let ctx = Callback {
            engine: Engine::new(sample_rate),
            project: shared.clone(),
            transport: transport.clone(),
            meters: meters.clone(),
            channels,
            l: vec![0.0; 8192],
            r: vec![0.0; 8192],
            origin: origin.clone(),
            segments: segments_in,
            pass: 0,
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
            origin,
            segments,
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

    /// Forgets the stretches played so far, before a recording starts.
    fn clear_segments(&mut self) {
        let n = self.segments.slots();
        if let Ok(chunk) = self.segments.read_chunk(n) {
            chunk.commit_all();
        }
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
    origin: Origin,
    segments: rtrb::Producer<Segment>,
    /// The times the loop has gone round.
    pass: u32,
}

impl Callback {
    fn fill<T: SizedSample + cpal::FromSample<f32>>(&mut self, data: &mut [T], playback: StreamInstant) {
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
        let origin = *self.origin.get_or_init(|| playback);
        let at = nanos(&origin, &playback);
        let project = self.project.load();
        let sr = self.engine.sample_rate() as f64;
        let mut pos = t.position();
        let mut done = 0;
        let mut segment = |done: usize, pos: f64, n: usize, pass: u32| {
            // When the UI hasn't kept up the stretch is lost, and so is what was recorded over it.
            let _ = self.segments.push(Segment {
                at: at + (done as f64 * 1e9 / sr) as i64,
                pos,
                frames: n as u32,
                pass,
            });
        };
        let count_left = f64::from_bits(t.count_left.load(Ordering::Relaxed));
        if count_left > 0.0 {
            let count = t.count_in();
            let n = frames.min((count_left * sr).ceil() as usize);
            let (l, r) = (&mut self.l[..n], &mut self.r[..n]);
            l.fill(0.0);
            r.fill(0.0);
            add_count_in(&project, count, count.secs() - count_left, sr, l, r);
            segment(0, pos - count_left, n, self.pass);
            let left = (count_left - n as f64 / sr).max(0.0);
            t.count_left.store(left.to_bits(), Ordering::Relaxed);
            done = n;
        }
        let looping = project.looping;
        let (loop_start, loop_end) = (
            project.beats_to_secs(looping.start),
            project.beats_to_secs(looping.end),
        );
        let wrap = looping.enabled && loop_end > loop_start;
        while done < frames {
            let mut n = frames - done;
            let in_loop = wrap && pos < loop_end;
            if in_loop {
                n = n.min((((loop_end - pos) * sr).ceil() as usize).max(1));
            }
            let (l, r) = (&mut self.l[done..done + n], &mut self.r[done..done + n]);
            self.engine.render(&project, pos, l, r, Some(&self.meters));
            segment(done, pos, n, self.pass);
            pos += n as f64 / sr;
            done += n;
            if in_loop && pos >= loop_end - 0.5 / sr {
                pos = loop_start;
                self.pass += 1;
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
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| ctx.fill(data, info.timestamp().playback),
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

/// How many stretches of playback the output keeps for a recording: tens of seconds of them even
/// at the smallest buffers, should the UI fall behind.
const SEGMENTS: usize = 1 << 15;

/// How far apart, in seconds, two samples of the song can be for the second to follow on from
/// the first in a take: further, and the playhead has moved.
const JUMP: f64 = 0.05;

/// What a recording keeps: the samples played against `from` to `to` seconds of the song.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Punch {
    pub from: f64,
    pub to: f64,
    /// Latency the devices don't report, in seconds: a sample captured at `t` was played at
    /// `t - offset`.
    pub offset: f64,
}

/// One pass of a recording, from `start` seconds into the song.
#[derive(Debug)]
pub struct Take {
    /// Which time round the loop it was recorded.
    pub pass: u32,
    pub start: f64,
    pub audio: AudioData,
}

/// Puts captured samples where the song was when they were played against, keeping those inside
/// the punch, one take for each pass of the loop.
pub struct Takes {
    punch: Punch,
    rate: u32,
    out_rate: f64,
    keep: usize,
    segments: VecDeque<Segment>,
    takes: Vec<Take>,
}

impl Takes {
    /// For input at `rate` with `channels` channels (the first two are kept), against an output at
    /// `out_rate`.
    pub fn new(punch: Punch, rate: u32, out_rate: u32, channels: usize) -> Self {
        Self {
            punch,
            rate,
            out_rate: out_rate as f64,
            keep: channels.clamp(1, 2),
            segments: VecDeque::new(),
            takes: Vec::new(),
        }
    }

    /// Adds what the output has played since. Add it before the input captured while it played.
    pub fn add_segments(&mut self, segments: impl IntoIterator<Item = Segment>) {
        self.segments.extend(segments);
    }

    /// Adds interleaved frames of `channels` channels, the first captured `at` nanoseconds after
    /// the origin.
    pub fn add(&mut self, at: i64, samples: &[f32], channels: usize) {
        let channels = channels.max(1);
        let offset = (self.punch.offset * 1e9) as i64;
        for (i, frame) in samples.chunks_exact(channels).enumerate() {
            let t = at + (i as f64 * 1e9 / self.rate as f64) as i64 - offset;
            while let Some(s) = self.segments.front() {
                if t < s.at + (s.frames as f64 * 1e9 / self.out_rate) as i64 {
                    break;
                }
                self.segments.pop_front();
            }
            // Before the output played, or after it stopped.
            let Some(s) = self.segments.front().filter(|s| t >= s.at) else {
                continue;
            };
            let pos = s.pos + (t - s.at) as f64 / 1e9;
            if pos < self.punch.from || pos >= self.punch.to {
                continue;
            }
            // A new pass of the loop, or the playhead moved.
            let fresh = self.takes.last().is_none_or(|k| {
                let end = k.start + k.audio.frames() as f64 / self.rate as f64;
                k.pass != s.pass || (pos - end).abs() > JUMP
            });
            if fresh {
                self.takes.push(Take {
                    pass: s.pass,
                    start: pos,
                    audio: AudioData {
                        sample_rate: self.rate,
                        channels: vec![Vec::new(); self.keep],
                    },
                });
            }
            let take = self.takes.last_mut().expect("just pushed");
            for (ch, out) in take.audio.channels.iter_mut().enumerate() {
                out.push(frame[ch.min(channels - 1)]);
            }
        }
    }

    /// The take being recorded: where it starts and how long it is so far, in seconds.
    pub fn current(&self) -> Option<(f64, f64)> {
        self.takes
            .last()
            .map(|k| (k.start, k.audio.frames() as f64 / self.rate as f64))
    }

    /// The takes, leaving out any too short to hear, such as the start of a pass the recording
    /// stopped in.
    pub fn finish(self) -> Vec<Take> {
        let min = self.rate as usize / 20;
        self.takes
            .into_iter()
            .filter(|k| k.audio.frames() >= min)
            .collect()
    }
}

/// Records the input device chosen in the settings until finished.
pub struct Recorder {
    _stream: cpal::Stream,
    samples: rtrb::Consumer<f32>,
    /// Where each callback's samples start in `samples`: when they were captured, and how many
    /// frames.
    blocks: rtrb::Consumer<(i64, u32)>,
    channels: usize,
    pub sample_rate: u32,
    pub device_name: String,
    takes: Takes,
    pub peak: f32,
}

impl Recorder {
    /// Opens the input device chosen in `settings` (or the default one), at the output's sample
    /// rate when the input supports it, so the recording needs no conversion, to record what
    /// `output` plays inside `punch`.
    pub fn start(settings: &DeviceSettings, output: &mut Output, punch: Punch) -> Result<Self> {
        let (device, device_name) = find_device(true, settings.input.as_deref())?;
        let default = device
            .default_input_config()
            .context("couldn't read the input configuration")?;
        let ranges = supported(&device, true).unwrap_or_default();
        let config = choose_config(default, &ranges, Some(output.sample_rate));
        let sample_rate = config.sample_rate().0;
        let channels = (config.channels() as usize).max(1);
        let (producer, samples) = rtrb::RingBuffer::new(sample_rate as usize * channels * 4);
        let (blocks_in, blocks) = rtrb::RingBuffer::new(4096);
        let input = Input {
            samples: producer,
            blocks: blocks_in,
            origin: output.origin.clone(),
            channels,
        };
        let stream_config = stream_config(&config, settings.buffer_frames);
        let stream = match config.sample_format() {
            SampleFormat::F32 => build_input::<f32>(&device, &stream_config, input),
            SampleFormat::I16 => build_input::<i16>(&device, &stream_config, input),
            SampleFormat::I32 => build_input::<i32>(&device, &stream_config, input),
            other => bail!("unsupported input sample format {other:?}"),
        }?;
        output.clear_segments();
        stream.play().context("couldn't start recording")?;
        Ok(Self {
            _stream: stream,
            samples,
            blocks,
            channels,
            sample_rate,
            device_name,
            takes: Takes::new(punch, sample_rate, output.sample_rate, channels),
            peak: 0.0,
        })
    }

    /// Moves what the input has captured so far into the takes. Call it often.
    pub fn drain(&mut self, output: &mut Output) {
        let mut captured = Vec::new();
        while let Ok((at, frames)) = self.blocks.pop() {
            let n = frames as usize * self.channels;
            let Ok(chunk) = self.samples.read_chunk(n) else {
                break;
            };
            let samples: Vec<f32> = chunk.into_iter().collect();
            self.peak = samples.iter().fold(self.peak, |p, s| p.max(s.abs()));
            captured.push((at, samples));
        }
        // Read after the input, so they cover everything it captured.
        let n = output.segments.slots();
        if let Ok(chunk) = output.segments.read_chunk(n) {
            self.takes.add_segments(chunk);
        }
        for (at, samples) in captured {
            self.takes.add(at, &samples, self.channels);
        }
    }

    /// The take being recorded: where it starts and how long it is so far, in seconds.
    pub fn current(&self) -> Option<(f64, f64)> {
        self.takes.current()
    }

    pub fn finish(mut self, output: &mut Output) -> Vec<Take> {
        self.drain(output);
        self.takes.finish()
    }
}

/// The input callback's side of a [`Recorder`].
struct Input {
    samples: rtrb::Producer<f32>,
    blocks: rtrb::Producer<(i64, u32)>,
    origin: Origin,
    channels: usize,
}

fn build_input<T: SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut input: Input,
) -> Result<cpal::Stream>
where
    f32: cpal::FromSample<T>,
{
    device
        .build_input_stream(
            config,
            move |data: &[T], info: &cpal::InputCallbackInfo| {
                // Until the output has played there is nothing to record against.
                let Some(origin) = input.origin.get() else { return };
                let frames = data.len() / input.channels;
                let n = frames * input.channels;
                // A full buffer drops the whole callback rather than blocking the audio thread.
                if input.blocks.is_full() {
                    return;
                }
                let Ok(chunk) = input.samples.write_chunk_uninit(n) else {
                    return;
                };
                chunk.fill_from_iter(
                    data[..n]
                        .iter()
                        .map(|&s| <f32 as cpal::FromSample<T>>::from_sample_(s)),
                );
                let at = nanos(origin, &info.timestamp().capture);
                let _ = input.blocks.push((at, frames as u32));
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

    const MS: i64 = 1_000_000;

    fn segment(at_ms: i64, pos: f64, frames: u32, pass: u32) -> Segment {
        Segment {
            at: at_ms * MS,
            pos,
            frames,
            pass,
        }
    }

    #[test]
    fn puts_a_recording_where_it_was_played_against() {
        // At 1 kHz a frame is a millisecond. A second of count-in, then the song from 2 s.
        let punch = Punch {
            from: 2.0,
            to: f64::INFINITY,
            offset: 0.1,
        };
        let mut takes = Takes::new(punch, 1000, 1000, 1);
        takes.add_segments([
            segment(0, 1.0, 1000, 0),
            segment(1000, 2.0, 1000, 0),
            segment(2000, 3.0, 1000, 0),
        ]);
        let input: Vec<f32> = (0..3000).map(|i| i as f32).collect();
        // Captured from 0.5 s, in two callbacks; the offset makes it 0.4 s.
        takes.add(500 * MS, &input[..1000], 1);
        assert_eq!(takes.current(), Some((2.0, 0.4)));
        takes.add(1500 * MS, &input[1000..], 1);
        let takes = takes.finish();
        assert_eq!(takes.len(), 1);
        let take = &takes[0];
        assert!((take.start - 2.0).abs() < 1e-9);
        // The first frame kept was played against 2 s, and the output stopped at 4 s.
        let kept = &take.audio.channels[0];
        assert_eq!(kept.len(), 2000);
        assert_eq!((kept[0], kept[1999]), (600.0, 2599.0));
    }

    #[test]
    fn records_a_take_for_each_pass_of_the_loop() {
        let punch = Punch {
            from: 1.0,
            to: 2.0,
            offset: 0.0,
        };
        let mut takes = Takes::new(punch, 1000, 1000, 2);
        takes.add_segments([
            segment(0, 0.5, 500, 0),
            segment(500, 1.0, 1000, 0),
            segment(1500, 1.0, 1000, 1),
            segment(2500, 1.0, 400, 2),
            segment(2900, 1.0, 20, 3),
        ]);
        let input: Vec<f32> = (0..3000).flat_map(|i| [i as f32, -(i as f32)]).collect();
        takes.add(0, &input, 2);
        let takes = takes.finish();
        let summary: Vec<(u32, f64, usize, f32)> = takes
            .iter()
            .map(|k| (k.pass, k.start, k.audio.frames(), k.audio.channels[0][0]))
            .collect();
        // The 20 ms of the last pass is too short to keep.
        assert_eq!(
            summary,
            [
                (0, 1.0, 1000, 500.0),
                (1, 1.0, 1000, 1500.0),
                (2, 1.0, 400, 2500.0)
            ]
        );
        assert_eq!(takes[1].audio.channels[1][0], -1500.0);
    }

    #[test]
    fn starts_a_new_take_where_the_playhead_moved() {
        let punch = Punch {
            from: 0.0,
            to: f64::INFINITY,
            offset: 0.0,
        };
        let mut takes = Takes::new(punch, 1000, 1000, 1);
        takes.add_segments([segment(0, 1.0, 500, 0), segment(500, 8.0, 500, 0)]);
        takes.add(0, &[0.5; 1000], 1);
        let starts: Vec<(f64, usize)> = takes
            .finish()
            .iter()
            .map(|k| (k.start, k.audio.frames()))
            .collect();
        assert_eq!(starts, [(1.0, 500), (8.0, 500)]);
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
