//! Reading and writing files: audio import (WAV, AIFF, MP3, FLAC, Ogg Vorbis, AAC/ALAC in M4A), MIDI
//! import and export, and project bundles. Rendering the mix to a file lives in [`crate::export`].
//!
//! A project is a folder ending in `.a3d` that holds `project.json` and an `audio/` folder with one
//! 32-bit float WAV per source.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use audio3ditor_types::{
    AudioData, ClipKind, ControlPoint, Controller, Controls, Id, MAX_BEATS_PER_BAR, Note, PluginEngine,
    Project, TempoChange, TrackKind,
};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_AAC, CODEC_TYPE_NULL, DecoderOptions};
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
            // Drop the encoder's delay and padding that MP3 and Ogg files name, so the audio
            // starts and ends where it was recorded.
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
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
    // symphonia trims MP3 and Ogg itself, but not AAC in MP4.
    let trim = if track.codec_params.codec == CODEC_TYPE_AAC {
        crate::m4a::trim(path)
    } else {
        None
    };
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
    if let Some(trim) = trim {
        let (start, frames) = trim.at_rate(sample_rate);
        let len = channels[0].len();
        // A trim that would leave nothing is wrong about this file: keep the audio as decoded.
        if start < len {
            for ch in &mut channels {
                ch.drain(..start);
                if let Some(frames) = frames {
                    ch.truncate(frames);
                }
            }
        }
    }
    Ok(AudioData {
        sample_rate,
        channels,
    })
}

/// The notes of each MIDI track that has any, with the track's name and its pitch bend,
/// modulation and sustain pedal, and the file's tempo and time signature: the first, and where
/// they change after that.
pub struct MidiImport {
    pub bpm: Option<f64>,
    pub tempo_changes: Vec<TempoChange>,
    /// Beats (quarter notes) per bar.
    pub beats_per_bar: Option<u32>,
    /// Where the time signature changes, by beat.
    pub meter_changes: Vec<(f64, u32)>,
    pub tracks: Vec<(String, Vec<Note>, Controls)>,
}

pub fn import_midi(path: &Path) -> Result<MidiImport> {
    use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
    let bytes = fs::read(path).with_context(|| format!("couldn't read {}", path.display()))?;
    let smf = Smf::parse(&bytes).context("not a standard MIDI file")?;
    let Timing::Metrical(tpb) = smf.header.timing else {
        bail!("SMPTE-timed MIDI files are not supported")
    };
    let tpb = tpb.as_int().max(1) as f64;
    let mut tempos: Vec<TempoChange> = Vec::new();
    let mut meters: Vec<(f64, u32)> = Vec::new();
    let mut tracks = Vec::new();
    for (i, track) in smf.tracks.iter().enumerate() {
        let mut name = format!("MIDI {}", i + 1);
        let mut tick: u64 = 0;
        let mut open: Vec<(u8, u8, u8, u64)> = Vec::new();
        let mut notes = Vec::new();
        let mut controls = Controls::default();
        for event in track {
            tick += event.delta.as_int() as u64;
            match event.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(us)) => {
                    // Tempos are whole microseconds per beat: round off the error that leaves.
                    let exact = 60_000_000.0 / us.as_int().max(1) as f64;
                    let bpm = (exact * 1000.0).round() / 1000.0;
                    tempos.push(TempoChange {
                        beat: tick as f64 / tpb,
                        bpm,
                    });
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(num, den, ..)) => {
                    // Bars are counted in quarter notes: 6/8 is three beats a bar.
                    let quarters = num as f64 * 4.0 / 2f64.powi(den.min(6) as i32);
                    let beats = (quarters.round() as u32).clamp(1, MAX_BEATS_PER_BAR);
                    meters.push((tick as f64 / tpb, beats));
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
                    let at = tick as f64 / tpb;
                    let control = match message {
                        MidiMessage::PitchBend { bend } => Some((
                            Controller::PitchBend,
                            ((bend.0.as_int() as f32 - 8192.0) / 8192.0).clamp(-1.0, 1.0),
                        )),
                        MidiMessage::Controller { controller, value } => match controller.as_int() {
                            1 => Some((Controller::Modulation, value.as_int() as f32 / 127.0)),
                            64 => Some((Controller::Sustain, value.as_int() as f32 / 127.0)),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some((c, value)) = control {
                        controls.lane_mut(c).push(ControlPoint { at, value });
                        continue;
                    }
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
            for c in Controller::ALL {
                controls.lane_mut(c).sort_by(|a, b| a.at.total_cmp(&b.at));
            }
            tracks.push((name, notes, controls));
        }
    }
    if tracks.is_empty() {
        bail!("{} contains no notes", path.display());
    }
    // In time order, the last of several on one beat winning; one before the first change holds
    // from the start.
    tempos.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    let mut tempo_changes: Vec<TempoChange> = Vec::new();
    for t in tempos {
        match tempo_changes.last_mut() {
            Some(last) if (last.beat - t.beat).abs() < 1e-9 => last.bpm = t.bpm,
            _ => tempo_changes.push(t),
        }
    }
    let bpm = tempo_changes.first().map(|t| t.bpm);
    if !tempo_changes.is_empty() {
        tempo_changes.remove(0);
    }
    // A run of changes to the same tempo is one tempo.
    let mut current = bpm;
    tempo_changes.retain(|t| {
        let changes = Some(t.bpm) != current;
        current = Some(t.bpm);
        changes
    });
    // As for the tempo: in time order, the last on one beat winning, repeats dropped.
    meters.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut meter_changes: Vec<(f64, u32)> = Vec::new();
    for m in meters {
        match meter_changes.last_mut() {
            Some(last) if (last.0 - m.0).abs() < 1e-9 => last.1 = m.1,
            _ => meter_changes.push(m),
        }
    }
    let beats_per_bar = meter_changes.first().map(|m| m.1);
    if !meter_changes.is_empty() {
        meter_changes.remove(0);
    }
    let mut current = beats_per_bar;
    meter_changes.retain(|m| {
        let changes = Some(m.1) != current;
        current = Some(m.1);
        changes
    });
    Ok(MidiImport {
        bpm,
        tempo_changes,
        beats_per_bar,
        meter_changes,
        tracks,
    })
}

/// Ticks per beat in exported MIDI files.
const MIDI_TICKS_PER_BEAT: u16 = 480;

/// The General MIDI percussion channel (channel 10), used for tracks that play a drum kit.
const DRUM_CHANNEL: u8 = 9;

/// What a MIDI export writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiScope {
    /// Every instrument track with notes, at its place on the timeline.
    All,
    /// One instrument track, at its place on the timeline.
    Track(Id),
    /// One MIDI clip, starting at beat 0.
    Clip(Id),
}

/// A track of an exported MIDI file: its name, channel, and notes and controller changes in beats
/// from the file's start.
struct MidiTrack {
    name: String,
    channel: u8,
    notes: Vec<Note>,
    controls: Vec<(f64, Controller, f32)>,
}

/// The notes of `scope` as they play: notes past their clip's end are left out and notes that
/// run past it are cut at the end, as playback does.
fn midi_tracks(project: &Project, scope: MidiScope) -> Vec<MidiTrack> {
    let mut out = Vec::new();
    let mut melodic = (0..16u8).filter(|&c| c != DRUM_CHANNEL).cycle();
    for track in project.tracks.iter().filter(|t| t.kind == TrackKind::Instrument) {
        let wanted = match scope {
            MidiScope::All => true,
            MidiScope::Track(id) => track.id == id,
            MidiScope::Clip(id) => track.clips.iter().any(|c| c.id == id),
        };
        let drums = matches!(
            track.plugin.as_ref().map(|p| &p.engine),
            Some(PluginEngine::Drums(_))
        );
        let channel = if drums {
            DRUM_CHANNEL
        } else {
            melodic.next().unwrap_or(0)
        };
        if !wanted {
            continue;
        }
        let mut notes = Vec::new();
        let mut controls = Vec::new();
        for clip in &track.clips {
            let ClipKind::Midi(m) = &clip.kind else {
                continue;
            };
            let offset = match scope {
                MidiScope::Clip(id) if clip.id != id => continue,
                MidiScope::Clip(_) => 0.0,
                _ => clip.start,
            };
            // Each time the clip plays its notes, the last cut short if it is a fraction.
            let mut time = 0.0;
            while time < m.repeat && m.length > 0.0 {
                let from = offset + time * m.length;
                let cut = m.length * (m.repeat - time).min(1.0);
                for n in &m.notes {
                    if n.start >= cut || n.length <= 0.0 {
                        continue;
                    }
                    notes.push(Note {
                        start: from + n.start,
                        length: n.length.min(cut - n.start),
                        ..*n
                    });
                }
                for c in Controller::ALL {
                    let lane = m.controls.lane(c);
                    controls.extend(
                        lane.iter()
                            .filter(|p| p.at < cut)
                            .map(|p| (from + p.at, c, p.value)),
                    );
                    // Back to rest at the end, as playback is after the clip.
                    if lane.last().is_some_and(|p| p.value != 0.0) {
                        controls.push((from + cut, c, 0.0));
                    }
                }
                time += 1.0;
            }
        }
        if !notes.is_empty() {
            let name = match scope {
                MidiScope::Clip(id) => project.clip(id).map_or(track.name.clone(), |c| c.name.clone()),
                _ => track.name.clone(),
            };
            out.push(MidiTrack {
                name,
                channel,
                notes,
                controls,
            });
        }
    }
    out
}

/// Writes `scope` as a standard MIDI file (format 1): a first track with the song's name, tempo
/// and time signature, then one track per instrument track. Returns the number of notes written.
pub fn export_midi(project: &Project, scope: MidiScope, path: &Path) -> Result<usize> {
    let tracks = midi_tracks(project, scope);
    let count: usize = tracks.iter().map(|t| t.notes.len()).sum();
    if count == 0 {
        bail!("there are no notes to export");
    }
    // A clip is written from its own start.
    let from = match scope {
        MidiScope::Clip(id) => project.clip(id).map_or(0.0, |c| c.start),
        _ => 0.0,
    };
    let bytes = midi_bytes(project, &tracks, from)?;
    fs::write(path, bytes).with_context(|| format!("couldn't write {}", path.display()))?;
    Ok(count)
}

/// The file of `tracks`, whose beat 0 is beat `from` of the song.
fn midi_bytes(project: &Project, tracks: &[MidiTrack], from: f64) -> Result<Vec<u8>> {
    use midly::num::{u4, u7, u14, u15, u24};
    use midly::{Format, Header, MetaMessage, MidiMessage, PitchBend, Smf, Timing, TrackEventKind};

    let tpb = MIDI_TICKS_PER_BEAT as f64;
    let tick = |beats: f64| (beats.max(0.0) * tpb).round() as u64;
    let tempo = |bpm: f64| {
        let us = (60_000_000.0 / bpm.max(1.0)).round() as u32;
        TrackEventKind::Meta(MetaMessage::Tempo(u24::new(us.min(0xFF_FFFF))))
    };
    let meter = |beats: u32| {
        TrackEventKind::Meta(MetaMessage::TimeSignature(
            beats.clamp(1, 255) as u8,
            2, // a quarter note per beat
            24,
            8,
        ))
    };
    let mut conductor = vec![
        (
            0,
            TrackEventKind::Meta(MetaMessage::TrackName(project.name.as_bytes())),
        ),
        (0, tempo(project.bpm_at(from))),
        (0, meter(project.beats_per_bar_at(from))),
    ];
    for change in project.tempo_changes.iter().filter(|c| c.beat > from) {
        conductor.push((tick(change.beat - from), tempo(change.bpm)));
    }
    for (beat, n) in project.meter_beats().into_iter().filter(|m| m.0 > from) {
        conductor.push((tick(beat - from), meter(n)));
    }
    let mut smf = Smf {
        header: Header::new(Format::Parallel, Timing::Metrical(u15::new(MIDI_TICKS_PER_BEAT))),
        tracks: vec![midi_track(conductor, 0)],
    };
    for track in tracks {
        let channel = u4::new(track.channel);
        let mut offs = Vec::new();
        let mut ons = Vec::new();
        let mut end = 0;
        for n in &track.notes {
            let on = tick(n.start);
            let off = tick(n.end()).max(on + 1);
            end = end.max(off);
            let key = u7::new(n.pitch.min(127));
            ons.push((
                on,
                TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::NoteOn {
                        key,
                        vel: u7::new(n.velocity.clamp(1, 127)),
                    },
                },
            ));
            offs.push((
                off,
                TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::NoteOff { key, vel: u7::new(0) },
                },
            ));
        }
        let mut events = vec![(
            0,
            TrackEventKind::Meta(MetaMessage::TrackName(track.name.as_bytes())),
        )];
        events.extend(offs);
        for &(at, c, value) in &track.controls {
            let message = match c {
                Controller::PitchBend => {
                    let bend = (8192.0 + value.clamp(-1.0, 1.0) * 8192.0)
                        .round()
                        .clamp(0.0, 16383.0);
                    MidiMessage::PitchBend {
                        bend: PitchBend(u14::new(bend as u16)),
                    }
                }
                Controller::Modulation | Controller::Sustain => MidiMessage::Controller {
                    controller: u7::new(if c == Controller::Modulation { 1 } else { 64 }),
                    value: u7::new((value.clamp(0.0, 1.0) * 127.0).round() as u8),
                },
            };
            let at = tick(at);
            end = end.max(at);
            events.push((at, TrackEventKind::Midi { channel, message }));
        }
        events.extend(ons);
        smf.tracks.push(midi_track(events, end));
    }
    let mut bytes = Vec::new();
    smf.write_std(&mut bytes)
        .context("couldn't encode the MIDI file")?;
    Ok(bytes)
}

/// Turns events at absolute ticks into a track ending at `end` (or its last event).
fn midi_track(mut events: Vec<(u64, midly::TrackEventKind<'_>)>, end: u64) -> midly::Track<'_> {
    use midly::num::u28;
    use midly::{MetaMessage, TrackEvent, TrackEventKind};
    // Stable, so a note-off sorts before a note-on at the same tick when pushed first.
    events.sort_by_key(|e| e.0);
    let mut last = 0;
    let mut track: Vec<TrackEvent<'_>> = events
        .into_iter()
        .map(|(t, kind)| {
            let delta = u28::new((t - last) as u32);
            last = t;
            TrackEvent { delta, kind }
        })
        .collect();
    track.push(TrackEvent {
        delta: u28::new(end.saturating_sub(last) as u32),
        kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
    });
    track
}

fn write_source(path: &Path, data: &AudioData) -> Result<()> {
    let channels = data.channels.len().max(1) as u16;
    let spec = hound::WavSpec {
        channels,
        sample_rate: data.sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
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

    #[test]
    fn midi_files_keep_tempo_changes() {
        let mut p = Project {
            bpm: 100.0,
            ..Project::default()
        };
        p.set_tempo(8.0, 140.0);
        p.set_tempo(16.0, 70.0);
        let t = p.add_track(TrackKind::Instrument);
        let note = Note {
            pitch: 60,
            velocity: 90,
            start: 0.0,
            length: 1.0,
        };
        let clip = edit::add_midi_clip(&mut p, t, 12.0, 8.0, vec![note]).unwrap();
        let dir = temp_dir("midi-tempo");
        let file = dir.join("song.mid");
        export_midi(&p, MidiScope::All, &file).unwrap();
        let import = import_midi(&file).unwrap();
        assert_eq!(import.bpm, Some(100.0));
        assert_eq!(import.tempo_changes, p.tempo_changes);
        // A clip starts from its own beat, at the tempo there.
        export_midi(&p, MidiScope::Clip(clip), &file).unwrap();
        let import = import_midi(&file).unwrap();
        assert_eq!(import.bpm, Some(140.0));
        assert_eq!(import.tempo_changes, vec![TempoChange { beat: 4.0, bpm: 70.0 }]);
    }

    #[test]
    fn midi_files_keep_time_signature_changes() {
        let mut p = Project::default();
        // 4/4, then 3/4 from bar 3 (beat 8), then 6/4 from bar 5 (beat 14).
        p.set_meter(2, 3);
        p.set_meter(4, 6);
        let t = p.add_track(TrackKind::Instrument);
        let note = Note {
            pitch: 60,
            velocity: 90,
            start: 0.0,
            length: 1.0,
        };
        let clip = edit::add_midi_clip(&mut p, t, 11.0, 8.0, vec![note]).unwrap();
        let file = temp_dir("midi-meter").join("song.mid");
        export_midi(&p, MidiScope::All, &file).unwrap();
        let import = import_midi(&file).unwrap();
        assert_eq!(import.beats_per_bar, Some(4));
        assert_eq!(import.meter_changes, vec![(8.0, 3), (14.0, 6)]);
        // A clip starts from its own beat, in the time signature there.
        export_midi(&p, MidiScope::Clip(clip), &file).unwrap();
        let import = import_midi(&file).unwrap();
        assert_eq!(import.beats_per_bar, Some(3));
        assert_eq!(import.meter_changes, vec![(3.0, 6)]);
    }

    #[test]
    fn exports_midi_that_imports_back() {
        let mut p = Project {
            bpm: 90.0,
            ..Project::default()
        };
        let lead = p.add_track(TrackKind::Instrument);
        p.track_mut(lead).unwrap().name = "Lead".into();
        let note = |pitch, start, length| Note {
            pitch,
            velocity: 90,
            start,
            length,
        };
        let notes = vec![
            note(60, 0.0, 1.0),
            note(60, 1.0, 0.5),
            note(64, 3.5, 2.0), // cut at the clip's end
            note(67, 5.0, 1.0), // past the clip's end
        ];
        let clip = edit::add_midi_clip(&mut p, lead, 4.0, 4.0, notes).unwrap();
        let point = |at, value| ControlPoint { at, value };
        if let ClipKind::Midi(m) = &mut p.clip_mut(clip).unwrap().kind {
            m.controls.sustain = vec![point(0.0, 1.0), point(2.0, 0.0)];
            m.controls.pitch_bend = vec![point(1.0, -1.0), point(1.5, 0.5)];
        }
        p.add_track(TrackKind::Instrument); // no notes, left out

        let dir = temp_dir("midi-export");
        let file = dir.join("song.mid");
        assert_eq!(export_midi(&p, MidiScope::All, &file).unwrap(), 3);
        let import = import_midi(&file).unwrap();
        assert_eq!(import.bpm, Some(90.0));
        assert_eq!(import.tracks.len(), 1);
        assert_eq!(import.tracks[0].0, "Lead");
        assert_eq!(
            import.tracks[0].1,
            vec![note(60, 4.0, 1.0), note(60, 5.0, 0.5), note(64, 7.5, 0.5)]
        );
        // The controllers, where they were and back to rest at the clip's end; a bend of 0.5 is
        // as near as 14 bits come.
        let controls = &import.tracks[0].2;
        assert_eq!(controls.sustain, [point(4.0, 1.0), point(6.0, 0.0)]);
        let bends: Vec<(f64, f32)> = controls.pitch_bend.iter().map(|p| (p.at, p.value)).collect();
        assert_eq!(bends, [(5.0, -1.0), (5.5, 0.5), (8.0, 0.0)]);

        let file = dir.join("clip.mid");
        export_midi(&p, MidiScope::Clip(clip), &file).unwrap();
        let import = import_midi(&file).unwrap();
        assert_eq!(import.tracks[0].1[0], note(60, 0.0, 1.0));

        assert!(export_midi(&Project::default(), MidiScope::All, &file).is_err());
    }
}
