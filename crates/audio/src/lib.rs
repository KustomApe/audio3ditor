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
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use arc_swap::ArcSwap;
use audio3ditor_dsp::{CountIn, Engine, Live, Meters, add_count_in};
use audio3ditor_types::{AudioData, Controller, Id, Project};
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

/// How many channels the input device chosen in `settings` (or the default one) records, when it
/// can be opened.
pub fn input_channels(settings: &DeviceSettings) -> Option<usize> {
    let (device, _) = find_device(true, settings.input.as_deref()).ok()?;
    let config = device.default_input_config().ok()?;
    Some((config.channels() as usize).max(1))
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
    monitors: rtrb::Producer<Option<Monitor>>,
    /// Where MIDI inputs send the keys played, for the output to play them.
    notes: Arc<Mutex<rtrb::Producer<NoteEvent>>>,
    played: rtrb::Consumer<Played>,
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
        let (monitors, monitors_out) = rtrb::RingBuffer::new(4);
        let (notes, notes_out) = rtrb::RingBuffer::new(1024);
        let (played_in, played) = rtrb::RingBuffer::new(4096);
        let ctx = Callback {
            engine: Engine::new(sample_rate),
            project: shared.clone(),
            transport: transport.clone(),
            meters: meters.clone(),
            channels,
            l: vec![0.0; 8192],
            r: vec![0.0; 8192],
            input: vec![0.0; 8192 * 2],
            origin: origin.clone(),
            segments: segments_in,
            pass: 0,
            monitor: None,
            monitors: monitors_out,
            notes: notes_out,
            played: played_in,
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
            monitors,
            notes: Arc::new(Mutex::new(notes)),
            played,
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

    /// Plays `monitor` through the tracks that monitor it (see `Project::monitored_tracks`), or
    /// nothing.
    pub fn set_monitor(&mut self, monitor: Option<Monitor>) {
        // The callback takes them a buffer at a time, so the box never stays full.
        let _ = self.monitors.push(monitor);
    }

    /// The keys played on MIDI inputs since the last call, while the song played.
    pub fn played(&mut self) -> Vec<Played> {
        let n = self.played.slots();
        self.played
            .read_chunk(n)
            .map(|c| c.into_iter().collect())
            .unwrap_or_default()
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

/// Input on its way to the output to be heard, as [`Input`] captures it.
pub struct Monitor {
    samples: rtrb::Consumer<f32>,
    channels: usize,
}

/// How many frames the monitored input may fall behind the output before the extra is skipped.
const MONITOR_SLACK: usize = 512;

impl Monitor {
    /// Reads `frames` frames of input into `out`, interleaved, with silence for any not captured
    /// yet. When the input has run ahead, as two devices' clocks drift apart, it skips to keep the
    /// delay short.
    fn read(&mut self, out: &mut [f32], frames: usize) {
        let channels = self.channels.max(1);
        let mut available = self.samples.slots() / channels;
        if available > frames + MONITOR_SLACK {
            let skip = available - frames - MONITOR_SLACK / 4;
            if let Ok(chunk) = self.samples.read_chunk(skip * channels) {
                chunk.commit_all();
            }
            available -= skip;
        }
        let n = available.min(frames);
        let out = &mut out[..frames * channels];
        out.fill(0.0);
        if let Ok(chunk) = self.samples.read_chunk(n * channels) {
            let (a, b) = chunk.as_slices();
            out[..a.len()].copy_from_slice(a);
            out[a.len()..a.len() + b.len()].copy_from_slice(b);
            chunk.commit_all();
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
    /// The monitored input of this callback.
    input: Vec<f32>,
    origin: Origin,
    segments: rtrb::Producer<Segment>,
    /// The times the loop has gone round.
    pass: u32,
    monitor: Option<Monitor>,
    /// A new [`Monitor`], or none to stop, from [`Output::set_monitor`].
    monitors: rtrb::Consumer<Option<Monitor>>,
    notes: rtrb::Consumer<NoteEvent>,
    played: rtrb::Producer<Played>,
}

impl Callback {
    fn fill<T: SizedSample + cpal::FromSample<f32>>(
        &mut self,
        data: &mut [T],
        time: cpal::OutputStreamTimestamp,
    ) {
        let playback = time.playback;
        let channels = self.channels.max(1);
        let frames = data.len() / channels;
        let t = &self.transport;
        if t.seek_pending.swap(false, Ordering::Acquire) {
            t.position
                .store(t.seek_to.load(Ordering::Relaxed), Ordering::Relaxed);
            self.engine.reset();
        }
        while let Ok(m) = self.monitors.pop() {
            self.monitor = m;
        }
        let origin = *self.origin.get_or_init(|| playback);
        let at = nanos(&origin, &playback);
        // Keys pressed since the last buffer sound from the start of this one.
        let lead = playback
            .duration_since(&time.callback)
            .map_or(0.0, |d| d.as_secs_f64());
        let now = Instant::now();
        while let Ok(e) = self.notes.pop() {
            match e.event {
                MidiEvent::Note { pitch, velocity } if velocity > 0 => {
                    self.engine.note_on(e.track, pitch, velocity)
                }
                MidiEvent::Note { pitch, .. } => self.engine.note_off(pitch),
                MidiEvent::Control(c, value) => self.engine.control(e.track, c, value),
            }
            if t.is_playing() {
                // Where the song was heard when the key was pressed: this buffer plays `lead`
                // after now, and the key has waited since it was pressed.
                let waited = now.saturating_duration_since(e.at).as_secs_f64();
                let count_left = f64::from_bits(t.count_left.load(Ordering::Relaxed));
                let _ = self.played.push(Played {
                    event: e.event,
                    pos: t.position() - count_left - lead - waited,
                });
            }
        }
        if self.l.len() < frames {
            for buf in [&mut self.l, &mut self.r] {
                buf.resize(frames, 0.0);
            }
        }
        let project = self.project.load();
        // The input, read even when no track plays it so that it doesn't fall behind.
        let in_channels = self.monitor.as_ref().map_or(1, |m| m.channels.max(1));
        if self.input.len() < frames * in_channels {
            self.input.resize(frames * in_channels, 0.0);
        }
        let monitored = match &mut self.monitor {
            Some(m) => {
                m.read(&mut self.input, frames);
                project.monitored_tracks().next().is_some()
            }
            None => false,
        };
        let live_track = monitored.then_some(());
        let live = |from: usize, n: usize| {
            live_track.map(|()| Live {
                samples: &self.input[from * in_channels..(from + n) * in_channels],
                channels: in_channels,
            })
        };
        let sr = self.engine.sample_rate() as f64;
        let mut pos = t.position();
        if !t.is_playing() {
            if live_track.is_some() || self.engine.has_live_notes() {
                let (l, r) = (&mut self.l[..frames], &mut self.r[..frames]);
                self.engine
                    .render_live(&project, pos, l, r, Some(&self.meters), false, live(0, frames));
                write(data, channels, &self.l, &self.r);
            } else {
                data.fill(T::EQUILIBRIUM);
            }
            return;
        }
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
            if live_track.is_some() || self.engine.has_live_notes() {
                self.engine
                    .render_live(&project, pos, l, r, Some(&self.meters), false, live(0, n));
            } else {
                l.fill(0.0);
                r.fill(0.0);
            }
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
            self.engine
                .render_live(&project, pos, l, r, Some(&self.meters), true, live(done, n));
            segment(done, pos, n, self.pass);
            pos += n as f64 / sr;
            done += n;
            if in_loop && pos >= loop_end - 0.5 / sr {
                pos = loop_start;
                self.pass += 1;
            }
        }
        t.position.store(pos.to_bits(), Ordering::Relaxed);
        write(data, channels, &self.l, &self.r);
    }
}

/// Interleaves `l` and `r` into the device's buffer, mixed to one channel for a mono device.
fn write<T: SizedSample + cpal::FromSample<f32>>(data: &mut [T], channels: usize, l: &[f32], r: &[f32]) {
    for (i, frame) in data.chunks_mut(channels).enumerate() {
        let (l, r) = (l[i], r[i]);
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

fn build_output<T: SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut ctx: Callback,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream> {
    device
        .build_output_stream(
            config,
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| ctx.fill(data, info.timestamp()),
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

/// What is played on a MIDI input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MidiEvent {
    /// A key pressed (`velocity` above 0) or let go (0).
    Note { pitch: u8, velocity: u8 },
    /// A controller moved to a value in its range (see [`Controller`]).
    Control(Controller, f32),
}

/// A MIDI event on an input, to play on `track`.
#[derive(Debug, Clone, Copy)]
pub struct NoteEvent {
    pub track: Id,
    pub event: MidiEvent,
    at: Instant,
}

/// A MIDI event played while the song played, at `pos` seconds of the song as it was heard then.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Played {
    pub event: MidiEvent,
    pub pos: f64,
}

/// The note or controller in a MIDI message: a key and its velocity, 0 when it is let go; the
/// pitch bend, the modulation wheel (CC 1) or the sustain pedal (CC 64).
pub fn parse_midi(message: &[u8]) -> Option<MidiEvent> {
    let note = |pitch: u8, velocity: u8| {
        Some(MidiEvent::Note {
            pitch: pitch & 0x7F,
            velocity: velocity & 0x7F,
        })
    };
    match *message {
        [status, pitch, velocity, ..] if status & 0xF0 == 0x90 => note(pitch, velocity),
        [status, pitch, _, ..] if status & 0xF0 == 0x80 => note(pitch, 0),
        [status, lsb, msb, ..] if status & 0xF0 == 0xE0 => {
            let bend = (((msb as i32 & 0x7F) << 7) | (lsb as i32 & 0x7F)) - 8192;
            Some(MidiEvent::Control(
                Controller::PitchBend,
                (bend as f32 / 8192.0).clamp(-1.0, 1.0),
            ))
        }
        [status, cc, value, ..] if status & 0xF0 == 0xB0 => {
            let c = match cc {
                1 => Controller::Modulation,
                64 => Controller::Sustain,
                _ => return None,
            };
            Some(MidiEvent::Control(c, (value & 0x7F) as f32 / 127.0))
        }
        _ => None,
    }
}

/// The names of the MIDI inputs connected now.
pub fn midi_port_names() -> Vec<String> {
    let Ok(midi) = midir::MidiInput::new("Audio3ditor") else {
        return Vec::new();
    };
    midi.ports()
        .iter()
        .filter_map(|p| midi.port_name(p).ok())
        .collect()
}

/// No track to play MIDI on.
const NO_TRACK: u64 = u64::MAX;

/// The MIDI inputs being listened to, which play the keys pressed on a track through the output.
pub struct MidiIn {
    _connections: Vec<midir::MidiInputConnection<()>>,
    /// The names of the inputs listened to.
    pub ports: Vec<String>,
    track: Arc<AtomicU64>,
}

impl MidiIn {
    /// Listens to the MIDI input named `port`, or to every one when it is `None`.
    pub fn open(output: &Output, port: Option<&str>) -> Self {
        let track = Arc::new(AtomicU64::new(NO_TRACK));
        let mut connections = Vec::new();
        let mut ports = Vec::new();
        for name in midi_port_names() {
            if port.is_some_and(|p| p != name) {
                continue;
            }
            // Each connection takes its own client.
            let Ok(midi) = midir::MidiInput::new("Audio3ditor") else {
                continue;
            };
            let Some(found) = midi
                .ports()
                .into_iter()
                .find(|p| midi.port_name(p).is_ok_and(|n| n == name))
            else {
                continue;
            };
            let (sink, target) = (output.notes.clone(), track.clone());
            let connection = midi.connect(
                &found,
                "Audio3ditor input",
                move |_, message, _| {
                    let Some(event) = parse_midi(message) else {
                        return;
                    };
                    let track = target.load(Ordering::Relaxed);
                    // Let go of keys even with no track, so none is left sounding.
                    if track == NO_TRACK && matches!(event, MidiEvent::Note { velocity, .. } if velocity > 0)
                    {
                        return;
                    }
                    if let Ok(mut sink) = sink.lock() {
                        let _ = sink.push(NoteEvent {
                            track,
                            event,
                            at: Instant::now(),
                        });
                    }
                },
                (),
            );
            if let Ok(c) = connection {
                connections.push(c);
                ports.push(name);
            }
        }
        Self {
            _connections: connections,
            ports,
            track,
        }
    }

    /// Plays the keys pressed from now on `track`, or nowhere.
    pub fn set_track(&self, track: Option<Id>) {
        self.track.store(track.unwrap_or(NO_TRACK), Ordering::Relaxed);
    }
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
    keep: Vec<usize>,
    segments: VecDeque<Segment>,
    takes: Vec<Take>,
}

impl Takes {
    /// For input at `rate`, keeping its channels `keep` (from 0) in that order, against an output
    /// at `out_rate`.
    pub fn new(punch: Punch, rate: u32, out_rate: u32, keep: Vec<usize>) -> Self {
        Self {
            punch,
            rate,
            out_rate: out_rate as f64,
            keep: if keep.is_empty() { vec![0] } else { keep },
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
                        channels: vec![Vec::new(); self.keep.len()],
                    },
                });
            }
            let take = self.takes.last_mut().expect("just pushed");
            for (&ch, out) in self.keep.iter().zip(&mut take.audio.channels) {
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

/// The input device chosen in the settings, open while a track is armed: it records when asked,
/// passes what it hears to the output to monitor, and measures its level.
pub struct Input {
    _stream: cpal::Stream,
    samples: rtrb::Consumer<f32>,
    /// Where each callback's samples start in `samples`: when they were captured, and how many
    /// frames.
    blocks: rtrb::Consumer<(i64, u32)>,
    pub channels: usize,
    pub sample_rate: u32,
    pub device_name: String,
    /// Whether the output plays the input: only at the output's sample rate.
    pub monitors: bool,
    /// The loudest sample of each channel since the levels were last read, as `f32` bits.
    levels: Arc<[AtomicU32]>,
    takes: Option<Takes>,
}

impl Input {
    /// Opens the input device chosen in `settings` (or the default one), at the output's sample
    /// rate when the input supports it, so recordings need no conversion and can be monitored.
    pub fn open(settings: &DeviceSettings, output: &mut Output) -> Result<Self> {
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
        let monitors = sample_rate == output.sample_rate;
        let (monitor_in, monitor) = rtrb::RingBuffer::new(8192 * channels);
        let levels: Arc<[AtomicU32]> = (0..channels).map(|_| AtomicU32::new(0)).collect();
        let capture = Capture {
            samples: producer,
            blocks: blocks_in,
            monitor: monitors.then_some(monitor_in),
            levels: levels.clone(),
            origin: output.origin.clone(),
            channels,
        };
        let stream_config = stream_config(&config, settings.buffer_frames);
        let stream = match config.sample_format() {
            SampleFormat::F32 => build_input::<f32>(&device, &stream_config, capture),
            SampleFormat::I16 => build_input::<i16>(&device, &stream_config, capture),
            SampleFormat::I32 => build_input::<i32>(&device, &stream_config, capture),
            other => bail!("unsupported input sample format {other:?}"),
        }?;
        stream.play().context("couldn't open the audio input")?;
        output.set_monitor(monitors.then_some(Monitor {
            samples: monitor,
            channels,
        }));
        Ok(Self {
            _stream: stream,
            samples,
            blocks,
            channels,
            sample_rate,
            device_name,
            monitors,
            levels,
            takes: None,
        })
    }

    /// Closes the input, and stops `output` playing it.
    pub fn close(self, output: Option<&mut Output>) {
        if let Some(o) = output {
            o.set_monitor(None);
        }
    }

    /// The loudest sample of each channel since the last call.
    pub fn levels(&self) -> Vec<f32> {
        self.levels
            .iter()
            .map(|l| f32::from_bits(l.swap(0, Ordering::Relaxed)))
            .collect()
    }

    /// Starts recording what `output` plays inside `punch`, keeping the input's channels `keep`
    /// (from 0) in that order.
    pub fn record(&mut self, output: &mut Output, punch: Punch, keep: Vec<usize>) {
        output.clear_segments();
        self.takes = Some(Takes::new(punch, self.sample_rate, output.sample_rate, keep));
    }

    pub fn is_recording(&self) -> bool {
        self.takes.is_some()
    }

    /// Moves what the input has captured so far into the takes, or lets it go when not recording.
    /// Call it often.
    pub fn drain(&mut self, output: &mut Output) {
        let mut captured = Vec::new();
        while let Ok((at, frames)) = self.blocks.pop() {
            let n = frames as usize * self.channels;
            let Ok(chunk) = self.samples.read_chunk(n) else {
                break;
            };
            if self.takes.is_some() {
                captured.push((at, chunk.into_iter().collect::<Vec<f32>>()));
            } else {
                chunk.commit_all();
            }
        }
        let Some(takes) = &mut self.takes else { return };
        // Read after the input, so they cover everything it captured.
        let n = output.segments.slots();
        if let Ok(chunk) = output.segments.read_chunk(n) {
            takes.add_segments(chunk);
        }
        for (at, samples) in captured {
            takes.add(at, &samples, self.channels);
        }
    }

    /// The take being recorded: where it starts and how long it is so far, in seconds.
    pub fn current(&self) -> Option<(f64, f64)> {
        self.takes.as_ref()?.current()
    }

    /// Stops recording and returns the takes.
    pub fn finish(&mut self, output: &mut Output) -> Vec<Take> {
        self.drain(output);
        self.takes.take().map(Takes::finish).unwrap_or_default()
    }
}

/// The input callback's side of an [`Input`].
struct Capture {
    samples: rtrb::Producer<f32>,
    blocks: rtrb::Producer<(i64, u32)>,
    monitor: Option<rtrb::Producer<f32>>,
    levels: Arc<[AtomicU32]>,
    origin: Origin,
    channels: usize,
}

impl Capture {
    fn take<T: SizedSample>(&mut self, data: &[T], capture: StreamInstant)
    where
        f32: cpal::FromSample<T>,
    {
        let frames = data.len() / self.channels;
        let n = frames * self.channels;
        let sample = |&s: &T| <f32 as cpal::FromSample<T>>::from_sample_(s);
        for (ch, level) in self.levels.iter().enumerate() {
            let peak = data[..n]
                .iter()
                .skip(ch)
                .step_by(self.channels)
                .map(sample)
                .fold(0.0f32, |p, s| p.max(s.abs()));
            // The bits of positive floats are in the same order as the floats.
            level.fetch_max(peak.to_bits(), Ordering::Relaxed);
        }
        if let Some(monitor) = &mut self.monitor {
            // Full when the output has stopped reading, as it does while it is opened again.
            if let Ok(chunk) = monitor.write_chunk_uninit(n) {
                chunk.fill_from_iter(data[..n].iter().map(sample));
            }
        }
        // Until the output has played there is nothing to record against.
        let Some(origin) = self.origin.get() else { return };
        // A full buffer drops the whole callback rather than blocking the audio thread.
        if self.blocks.is_full() {
            return;
        }
        let Ok(chunk) = self.samples.write_chunk_uninit(n) else {
            return;
        };
        chunk.fill_from_iter(data[..n].iter().map(sample));
        let _ = self.blocks.push((nanos(origin, &capture), frames as u32));
    }
}

fn build_input<T: SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut capture: Capture,
) -> Result<cpal::Stream>
where
    f32: cpal::FromSample<T>,
{
    device
        .build_input_stream(
            config,
            move |data: &[T], info: &cpal::InputCallbackInfo| capture.take(data, info.timestamp().capture),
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
        let mut takes = Takes::new(punch, 1000, 1000, vec![0]);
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
        let mut takes = Takes::new(punch, 1000, 1000, vec![0, 1]);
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
        let mut takes = Takes::new(punch, 1000, 1000, vec![0]);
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
    fn keeps_the_channels_the_tracks_take() {
        let punch = Punch {
            from: 0.0,
            to: f64::INFINITY,
            offset: 0.0,
        };
        // Four channels in, keeping the third and the first.
        let mut takes = Takes::new(punch, 1000, 1000, vec![2, 0]);
        takes.add_segments([segment(0, 0.0, 1000, 0)]);
        let frames: Vec<f32> = [1.0, 2.0, 3.0, 4.0].repeat(100);
        takes.add(0, &frames, 4);
        let take = &takes.finish()[0];
        assert_eq!(take.audio.channels.len(), 2);
        assert_eq!((take.audio.channels[0][0], take.audio.channels[1][0]), (3.0, 1.0));
    }

    fn monitor(channels: usize, samples: &[f32]) -> Monitor {
        let (mut producer, consumer) = rtrb::RingBuffer::new(1 << 14);
        for &s in samples {
            producer.push(s).unwrap();
        }
        Monitor {
            samples: consumer,
            channels,
        }
    }

    #[test]
    fn monitors_the_input_with_little_delay() {
        let mut out = vec![9.0; 12];
        // Stereo, with a frame missing: silence until it comes.
        monitor(2, &[1.0, -1.0, 2.0, -2.0, 3.0, -3.0]).read(&mut out, 4);
        assert_eq!(out[..8], [1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 0.0, 0.0]);
        // Every channel, for the tracks to take theirs.
        monitor(3, &[1.0, 2.0, 7.0, 3.0, 4.0, 7.0]).read(&mut out, 2);
        assert_eq!(out[..6], [1.0, 2.0, 7.0, 3.0, 4.0, 7.0]);

        // An input that has run ahead skips to a short delay.
        let behind = 100 + MONITOR_SLACK + 50;
        let input: Vec<f32> = (0..behind).map(|i| i as f32).collect();
        let mut m = monitor(1, &input);
        let mut out = vec![0.0; 100];
        m.read(&mut out, 100);
        let left = MONITOR_SLACK / 4;
        assert_eq!(m.samples.slots(), left);
        assert_eq!(out[99], (behind - left - 1) as f32);
    }

    #[test]
    fn reads_notes_and_controllers_from_midi_messages() {
        // Note on, on any channel; note on at velocity 0 and note off both let go.
        let note = |pitch, velocity| Some(MidiEvent::Note { pitch, velocity });
        let parse_note = parse_midi;
        assert_eq!(parse_note(&[0x90, 60, 100]), note(60, 100));
        assert_eq!(parse_note(&[0x9F, 61, 1]), note(61, 1));
        assert_eq!(parse_note(&[0x90, 60, 0]), note(60, 0));
        assert_eq!(parse_note(&[0x83, 62, 64]), note(62, 0));
        // The pitch bend, centred at 8192, and the modulation wheel and sustain pedal.
        let control = |c, v| Some(MidiEvent::Control(c, v));
        assert_eq!(parse_midi(&[0xE0, 0, 64]), control(Controller::PitchBend, 0.0));
        assert_eq!(parse_midi(&[0xE3, 0, 0]), control(Controller::PitchBend, -1.0));
        assert_eq!(parse_midi(&[0xB0, 64, 127]), control(Controller::Sustain, 1.0));
        assert_eq!(parse_midi(&[0xB0, 1, 0]), control(Controller::Modulation, 0.0));
        // Other controllers, clock and short messages are left out.
        assert_eq!(parse_midi(&[0xB0, 7, 100]), None);
        assert_eq!(parse_note(&[0xF8]), None);
        assert_eq!(parse_note(&[0x90, 60]), None);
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
