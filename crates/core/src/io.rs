//! Reading and writing files: audio import (WAV, AIFF, MP3, FLAC, Ogg Vorbis, AAC/ALAC in M4A), MIDI
//! import, WAV export and project bundles.
//!
//! A project is a folder ending in `.a3d` that holds `project.json` and an `audio/` folder with one
//! 32-bit float WAV per source.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use audio3ditor_dsp::Engine;
use audio3ditor_types::{AudioData, Note, Project};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const PROJECT_EXTENSION: &str = "a3d";
pub const AUDIO_EXTENSIONS: [&str; 10] = [
    "wav", "wave", "aif", "aiff", "mp3", "flac", "ogg", "m4a", "aac", "caf",
];
pub const MIDI_EXTENSIONS: [&str; 2] = ["mid", "midi"];

pub fn has_extension(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| list.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// Decodes an audio file to at most two channels.
pub fn decode_audio(path: &Path) -> Result<AudioData> {
    let file = fs::File::open(path).with_context(|| format!("couldn't open {}", path.display()))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .context("unsupported audio format")?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("no audio track"))?;
    let track_id = track.id;
    let mut sample_rate = track.codec_params.sample_rate.unwrap_or(0);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context("unsupported codec")?;
    let mut channels: Vec<Vec<f32>> = Vec::new();
    let mut buffer: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymphoniaError::ResetRequired) => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        let spec = *decoded.spec();
        sample_rate = spec.rate;
        let count = spec.channels.count().max(1);
        if channels.is_empty() {
            channels = vec![Vec::new(); count.min(2)];
        }
        let buf = match &mut buffer {
            Some(b) if b.capacity() >= decoded.capacity() * count => b,
            _ => buffer.insert(SampleBuffer::new(decoded.capacity() as u64, spec)),
        };
        buf.copy_interleaved_ref(decoded);
        for frame in buf.samples().chunks(count) {
            for (ch, out) in channels.iter_mut().enumerate() {
                out.push(frame[ch]);
            }
        }
    }
    if channels.is_empty() || sample_rate == 0 {
        bail!("{} contains no audio", path.display());
    }
    Ok(AudioData {
        sample_rate,
        channels,
    })
}

/// The notes of each MIDI track that has any, with the track's name, and the file's first tempo.
pub struct MidiImport {
    pub bpm: Option<f64>,
    pub tracks: Vec<(String, Vec<Note>)>,
}

pub fn import_midi(path: &Path) -> Result<MidiImport> {
    use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
    let bytes = fs::read(path).with_context(|| format!("couldn't read {}", path.display()))?;
    let smf = Smf::parse(&bytes).context("not a standard MIDI file")?;
    let Timing::Metrical(tpb) = smf.header.timing else {
        bail!("SMPTE-timed MIDI files are not supported")
    };
    let tpb = tpb.as_int().max(1) as f64;
    let mut bpm = None;
    let mut tracks = Vec::new();
    for (i, track) in smf.tracks.iter().enumerate() {
        let mut name = format!("MIDI {}", i + 1);
        let mut tick: u64 = 0;
        let mut open: Vec<(u8, u8, u8, u64)> = Vec::new();
        let mut notes = Vec::new();
        for event in track {
            tick += event.delta.as_int() as u64;
            match event.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(us)) if bpm.is_none() => {
                    bpm = Some(60_000_000.0 / us.as_int().max(1) as f64);
                }
                TrackEventKind::Meta(MetaMessage::TrackName(n)) => {
                    if let Ok(s) = std::str::from_utf8(n) {
                        if !s.trim().is_empty() {
                            name = s.trim().to_string();
                        }
                    }
                }
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    let key = match message {
                        MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                            open.push((ch, key.as_int(), vel.as_int(), tick));
                            continue;
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => key.as_int(),
                        _ => continue,
                    };
                    if let Some(pos) = open.iter().position(|o| o.0 == ch && o.1 == key) {
                        let (_, pitch, velocity, start) = open.remove(pos);
                        notes.push(Note {
                            pitch,
                            velocity,
                            start: start as f64 / tpb,
                            length: ((tick - start) as f64 / tpb).max(1.0 / 64.0),
                        });
                    }
                }
                _ => {}
            }
        }
        if !notes.is_empty() {
            notes.sort_by(|a, b| a.start.total_cmp(&b.start));
            tracks.push((name, notes));
        }
    }
    if tracks.is_empty() {
        bail!("{} contains no notes", path.display());
    }
    Ok(MidiImport { bpm, tracks })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavFormat {
    Int16,
    Int24,
    Float32,
}

impl WavFormat {
    pub const ALL: [WavFormat; 3] = [WavFormat::Int16, WavFormat::Int24, WavFormat::Float32];

    pub fn label(self) -> &'static str {
        match self {
            WavFormat::Int16 => "16-bit",
            WavFormat::Int24 => "24-bit",
            WavFormat::Float32 => "32-bit float",
        }
    }
}

fn wav_spec(sample_rate: u32, channels: u16, format: WavFormat) -> hound::WavSpec {
    let (bits_per_sample, sample_format) = match format {
        WavFormat::Int16 => (16, hound::SampleFormat::Int),
        WavFormat::Int24 => (24, hound::SampleFormat::Int),
        WavFormat::Float32 => (32, hound::SampleFormat::Float),
    };
    hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample,
        sample_format,
    }
}

fn write_sample<W: std::io::Write + std::io::Seek>(
    writer: &mut hound::WavWriter<W>,
    v: f32,
    format: WavFormat,
) -> Result<()> {
    let v = v.clamp(-1.0, 1.0);
    match format {
        WavFormat::Int16 => writer.write_sample((v * i16::MAX as f32) as i16)?,
        WavFormat::Int24 => writer.write_sample((v * 8_388_607.0) as i32)?,
        WavFormat::Float32 => writer.write_sample(v)?,
    }
    Ok(())
}

pub struct ExportOptions {
    pub sample_rate: u32,
    pub format: WavFormat,
    /// Beats.
    pub start: f64,
    pub end: f64,
    /// Seconds rendered past `end` for reverb and delay tails.
    pub tail: f64,
}

/// Mixes the project down to a stereo WAV, reporting progress from 0 to 1.
pub fn export_wav(
    project: &Project,
    path: &Path,
    options: &ExportOptions,
    mut progress: impl FnMut(f32),
) -> Result<()> {
    let spec = wav_spec(options.sample_rate, 2, options.format);
    let mut writer = hound::WavWriter::create(path, spec)
        .with_context(|| format!("couldn't create {}", path.display()))?;
    let mut engine = Engine::new(options.sample_rate);
    let start = project.beats_to_secs(options.start);
    let end = project.beats_to_secs(options.end.max(options.start)) + options.tail.max(0.0);
    let total = ((end - start) * options.sample_rate as f64).ceil() as usize;
    const CHUNK: usize = 4096;
    let (mut l, mut r) = (vec![0.0f32; CHUNK], vec![0.0f32; CHUNK]);
    let mut done = 0;
    while done < total {
        let n = (total - done).min(CHUNK);
        let t = start + done as f64 / options.sample_rate as f64;
        engine.render(project, t, &mut l[..n], &mut r[..n], None);
        for i in 0..n {
            write_sample(&mut writer, l[i], options.format)?;
            write_sample(&mut writer, r[i], options.format)?;
        }
        done += n;
        progress(done as f32 / total.max(1) as f32);
    }
    writer.finalize()?;
    Ok(())
}

fn write_source(path: &Path, data: &AudioData) -> Result<()> {
    let channels = data.channels.len().max(1) as u16;
    let mut writer =
        hound::WavWriter::create(path, wav_spec(data.sample_rate, channels, WavFormat::Float32))?;
    for i in 0..data.frames() {
        for ch in &data.channels {
            writer.write_sample(ch[i])?;
        }
    }
    writer.finalize()?;
    Ok(())
}

fn read_source(path: &Path) -> Result<AudioData> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let count = spec.channels.max(1) as usize;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()?
        }
    };
    let mut channels = vec![Vec::with_capacity(samples.len() / count); count];
    for frame in samples.chunks(count) {
        for (ch, v) in channels.iter_mut().zip(frame) {
            ch.push(*v);
        }
    }
    Ok(AudioData {
        sample_rate: spec.sample_rate,
        channels,
    })
}

/// Adds the project extension when `path` lacks it.
pub fn project_path(path: &Path) -> PathBuf {
    if has_extension(path, &[PROJECT_EXTENSION]) {
        path.to_path_buf()
    } else {
        let mut p = path.as_os_str().to_owned();
        p.push(".");
        p.push(PROJECT_EXTENSION);
        PathBuf::from(p)
    }
}

/// Writes the project bundle. Sources are immutable, so a source already saved is not written again.
pub fn save_project(project: &Project, path: &Path) -> Result<()> {
    let mut project = project.clone();
    crate::edit::prune_sources(&mut project);
    let audio = path.join("audio");
    fs::create_dir_all(&audio).with_context(|| format!("couldn't create {}", audio.display()))?;
    for (id, source) in &project.sources {
        let file = audio.join(format!("{id}.wav"));
        if !file.exists() {
            write_source(&file, &source.data)
                .with_context(|| format!("couldn't write {}", file.display()))?;
        }
    }
    let json = serde_json::to_string_pretty(&project)?;
    let tmp = path.join("project.json.tmp");
    fs::write(&tmp, json)?;
    fs::rename(&tmp, path.join("project.json"))?;
    Ok(())
}

pub fn load_project(path: &Path) -> Result<Project> {
    let json = fs::read_to_string(path.join("project.json"))
        .with_context(|| format!("{} is not an Audio3ditor project", path.display()))?;
    let mut project: Project = serde_json::from_str(&json).context("the project file is damaged")?;
    for (id, source) in project.sources.iter_mut() {
        let file = path.join("audio").join(format!("{id}.wav"));
        source.data =
            Arc::new(read_source(&file).with_context(|| format!("missing audio {}", file.display()))?);
    }
    Ok(project)
}

#[cfg(test)]
mod tests {
    use audio3ditor_types::TrackKind;

    use super::*;
    use crate::edit;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("audio3ditor-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tone(rate: u32) -> AudioData {
        let ch: Vec<f32> = (0..rate).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        AudioData {
            sample_rate: rate,
            channels: vec![ch.clone(), ch],
        }
    }

    #[test]
    fn decodes_wav() {
        let dir = temp_dir("decode");
        let file = dir.join("tone.wav");
        write_source(&file, &tone(8000)).unwrap();
        let data = decode_audio(&file).unwrap();
        assert_eq!(data.sample_rate, 8000);
        assert_eq!(data.channels.len(), 2);
        assert_eq!(data.frames(), 8000);
        assert!((data.channels[1][10] - (0.5f32).sin() * 0.5).abs() < 1e-6);
    }

    #[test]
    fn round_trips_projects() {
        let dir = temp_dir("project");
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Audio);
        let s = edit::add_source(&mut p, "tone", tone(8000));
        edit::add_audio_clip(&mut p, t, s, 1.0).unwrap();
        let path = project_path(&dir.join("song"));
        save_project(&p, &path).unwrap();
        let loaded = load_project(&path).unwrap();
        assert_eq!(loaded.tracks, p.tracks);
        assert_eq!(loaded.sources[&s].data.channels, p.sources[&s].data.channels);
    }

    #[test]
    fn exports_the_mix() {
        let dir = temp_dir("export");
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Audio);
        let s = edit::add_source(&mut p, "tone", tone(8000));
        edit::add_audio_clip(&mut p, t, s, 0.0).unwrap();
        let file = dir.join("mix.wav");
        let options = ExportOptions {
            sample_rate: 8000,
            format: WavFormat::Int16,
            start: 0.0,
            end: p.end_beats(),
            tail: 0.0,
        };
        let mut last = 0.0;
        export_wav(&p, &file, &options, |f| last = f).unwrap();
        assert_eq!(last, 1.0);
        let reader = hound::WavReader::open(&file).unwrap();
        assert_eq!(reader.spec().channels, 2);
        assert_eq!(reader.duration(), 8000);
    }

    #[test]
    fn imports_midi() {
        use midly::num::{u4, u7, u15, u24, u28};
        use midly::{Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind};
        let ev = |delta: u32, kind| TrackEvent {
            delta: u28::new(delta),
            kind,
        };
        let note = |on: bool| TrackEventKind::Midi {
            channel: u4::new(0),
            message: if on {
                MidiMessage::NoteOn {
                    key: u7::new(60),
                    vel: u7::new(100),
                }
            } else {
                MidiMessage::NoteOff {
                    key: u7::new(60),
                    vel: u7::new(0),
                }
            },
        };
        let track = vec![
            ev(0, TrackEventKind::Meta(MetaMessage::Tempo(u24::new(500_000 * 2)))),
            ev(0, TrackEventKind::Meta(MetaMessage::TrackName(b"Lead"))),
            ev(480, note(true)),
            ev(240, note(false)),
            ev(0, TrackEventKind::Meta(MetaMessage::EndOfTrack)),
        ];
        let smf = Smf {
            header: Header::new(Format::SingleTrack, Timing::Metrical(u15::new(480))),
            tracks: vec![track],
        };
        let dir = temp_dir("midi");
        let file = dir.join("a.mid");
        smf.save(&file).unwrap();
        let import = import_midi(&file).unwrap();
        assert_eq!(import.bpm, Some(60.0));
        assert_eq!(import.tracks[0].0, "Lead");
        assert_eq!(
            import.tracks[0].1,
            vec![Note {
                pitch: 60,
                velocity: 100,
                start: 1.0,
                length: 0.5
            }]
        );
    }
}
