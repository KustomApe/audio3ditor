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
}

impl Output {
    /// Opens the default output device.
    pub fn start(project: Project) -> Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| anyhow!("no audio output device"))?;
        let device_name = device.name().unwrap_or_else(|_| "Output".into());
        let config = device
            .default_output_config()
            .context("couldn't read the output configuration")?;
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
        let stream_config: cpal::StreamConfig = config.config();
        let stream = match config.sample_format() {
            SampleFormat::F32 => build_output::<f32>(&device, &stream_config, ctx),
            SampleFormat::I16 => build_output::<i16>(&device, &stream_config, ctx),
            SampleFormat::I32 => build_output::<i32>(&device, &stream_config, ctx),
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
        })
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
) -> Result<cpal::Stream> {
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| ctx.fill(data),
            |e| eprintln!("audio output error: {e}"),
            None,
        )
        .context("couldn't open the audio output")
}

/// Records the default input device until finished.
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
    pub fn start() -> Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| anyhow!("no audio input device"))?;
        let device_name = device.name().unwrap_or_else(|_| "Input".into());
        let config = device
            .default_input_config()
            .context("couldn't read the input configuration")?;
        let sample_rate = config.sample_rate().0;
        let channels = config.channels() as usize;
        let (producer, consumer) = rtrb::RingBuffer::new(sample_rate as usize * channels.max(1) * 4);
        let stream_config: cpal::StreamConfig = config.config();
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
