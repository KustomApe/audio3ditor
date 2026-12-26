//! Editing operations on a project. They change the project in place; `Session::commit` records
//! them as an undo step.

use std::sync::Arc;

use audio3ditor_types::{
    AudioClip, AudioData, Clip, ClipKind, FadeCurve, Id, LoopRegion, Marker, MidiClip, Note, PluginInstance,
    Project, Source, TrackKind, gain_to_db,
};

/// The shortest a clip may be trimmed to, in beats.
pub const MIN_CLIP_BEATS: f64 = 1.0 / 16.0;

pub fn add_source(project: &mut Project, name: impl Into<String>, data: AudioData) -> Id {
    let id = project.alloc_id();
    project.sources.insert(
        id,
        Source {
            id,
            name: name.into(),
            data: Arc::new(data),
        },
    );
    id
}

/// Places the whole of `source` on `track` at `start` beats and returns the clip.
pub fn add_audio_clip(project: &mut Project, track: Id, source: Id, start: f64) -> Option<Id> {
    let src = project.sources.get(&source)?;
    let (name, length) = (src.name.clone(), src.data.duration());
    let id = project.alloc_id();
    project.track_mut(track)?.clips.push(Clip {
        id,
        name,
        start: start.max(0.0),
        kind: ClipKind::Audio(AudioClip {
            source,
            offset: 0.0,
            length,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            fade_curve: FadeCurve::default(),
        }),
    });
    Some(id)
}

pub fn add_midi_clip(
    project: &mut Project,
    track: Id,
    start: f64,
    length: f64,
    notes: Vec<Note>,
) -> Option<Id> {
    let id = project.alloc_id();
    let t = project.track_mut(track)?;
    if t.kind != TrackKind::Instrument {
        return None;
    }
    let name = format!("{} clip", t.name);
    t.clips.push(Clip {
        id,
        name,
        start: start.max(0.0),
        kind: ClipKind::Midi(MidiClip {
            length: length.max(MIN_CLIP_BEATS),
            notes,
        }),
    });
    Some(id)
}

pub fn delete_clip(project: &mut Project, clip: Id) -> bool {
    match project.find_clip(clip) {
        Some((t, c)) => {
            project.tracks[t].clips.remove(c);
            true
        }
        None => false,
    }
}

/// Splits `clip` at `at` beats on the timeline; returns the right-hand clip.
pub fn split_clip(project: &mut Project, clip: Id, at: f64) -> Option<Id> {
    let bpm = project.bpm;
    let (t, c) = project.find_clip(clip)?;
    let original = &project.tracks[t].clips[c];
    if at <= original.start + 1e-9 || at >= original.end(bpm) - 1e-9 {
        return None;
    }
    let cut = at - original.start;
    let mut right = original.clone();
    let id = project.alloc_id();
    right.id = id;
    right.start = at;
    let left = &mut project.tracks[t].clips[c];
    match (&mut left.kind, &mut right.kind) {
        (ClipKind::Audio(l), ClipKind::Audio(r)) => {
            let secs = cut * 60.0 / bpm;
            r.offset = l.offset + secs;
            r.length = l.length - secs;
            l.length = secs;
            r.fade_in = 0.0;
            l.fade_out = 0.0;
        }
        (ClipKind::Midi(l), ClipKind::Midi(r)) => {
            r.length = l.length - cut;
            l.length = cut;
            r.notes = l
                .notes
                .iter()
                .filter(|n| n.start >= cut)
                .map(|n| Note {
                    start: n.start - cut,
                    ..*n
                })
                .collect();
            l.notes.retain(|n| n.start < cut);
            for n in &mut l.notes {
                n.length = n.length.min(cut - n.start);
            }
        }
        _ => unreachable!("a clone has the same kind"),
    }
    project.tracks[t].clips.insert(c + 1, right);
    Some(id)
}

/// Copies `clip` to the space right after it.
pub fn duplicate_clip(project: &mut Project, clip: Id) -> Option<Id> {
    let bpm = project.bpm;
    let (t, c) = project.find_clip(clip)?;
    let mut copy = project.tracks[t].clips[c].clone();
    copy.start = copy.end(bpm);
    let id = project.alloc_id();
    copy.id = id;
    project.tracks[t].clips.push(copy);
    Some(id)
}

/// Moves `clip` to `start` beats on `track`. Audio clips go only to audio tracks and MIDI clips only
/// to instrument tracks; otherwise the clip stays on its track.
pub fn move_clip(project: &mut Project, clip: Id, start: f64, track: Id) -> bool {
    let Some((t, c)) = project.find_clip(clip) else {
        return false;
    };
    project.tracks[t].clips[c].start = start.max(0.0);
    let Some(dest) = project.tracks.iter().position(|tr| tr.id == track) else {
        return true;
    };
    if dest == t {
        return true;
    }
    let wanted = match project.tracks[t].clips[c].kind {
        ClipKind::Audio(_) => TrackKind::Audio,
        ClipKind::Midi(_) => TrackKind::Instrument,
    };
    if project.tracks[dest].kind == wanted {
        let moved = project.tracks[t].clips.remove(c);
        project.tracks[dest].clips.push(moved);
    }
    true
}

/// The track a clip of `kind` may go on: audio clips on audio tracks, MIDI clips on instrument
/// tracks.
fn track_kind_for(kind: &ClipKind) -> TrackKind {
    match kind {
        ClipKind::Audio(_) => TrackKind::Audio,
        ClipKind::Midi(_) => TrackKind::Instrument,
    }
}

/// Moves `clips` together by `beats` and `tracks` places down (up when negative). The move in time
/// is held back so no clip goes before the start; a clip whose destination track is missing or
/// of the other kind stays on its track.
pub fn move_clips(project: &mut Project, clips: &[Id], beats: f64, tracks: isize) {
    let origins = clip_origins(project, clips);
    place_clips(project, &origins, beats, tracks);
}

/// Where a clip was when a move began.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipOrigin {
    pub id: Id,
    /// Beats.
    pub start: f64,
    /// The index of its track.
    pub track: usize,
}

/// Where `clips` are now, to move them from with [`place_clips`].
pub fn clip_origins(project: &Project, clips: &[Id]) -> Vec<ClipOrigin> {
    clips
        .iter()
        .filter_map(|&id| {
            let (t, c) = project.find_clip(id)?;
            Some(ClipOrigin {
                id,
                start: project.tracks[t].clips[c].start,
                track: t,
            })
        })
        .collect()
}

/// Puts each clip `beats` and `tracks` places away from its origin, as [`move_clips`] does. A drag
/// calls this with the whole offset since it began, so a clip held back on one frame still lines
/// up with the rest once the offset allows it again.
pub fn place_clips(project: &mut Project, origins: &[ClipOrigin], beats: f64, tracks: isize) {
    let earliest = origins.iter().map(|o| o.start).fold(f64::INFINITY, f64::min);
    if !earliest.is_finite() {
        return;
    }
    let beats = beats.max(-earliest);
    for o in origins {
        let Some(clip) = project.clip(o.id) else {
            continue;
        };
        let wanted = track_kind_for(&clip.kind);
        let fits = |i: isize| {
            usize::try_from(i)
                .ok()
                .and_then(|i| project.tracks.get(i))
                .filter(|tr| tr.kind == wanted)
                .map(|tr| tr.id)
        };
        let Some(track) = fits(o.track as isize + tracks).or_else(|| fits(o.track as isize)) else {
            continue;
        };
        move_clip(project, o.id, o.start + beats, track);
    }
}

/// Copies `clips` together to the space right after the last of them ends, each on its own track.
/// Returns the copies.
pub fn duplicate_clips(project: &mut Project, clips: &[Id]) -> Vec<Id> {
    let bpm = project.bpm;
    let found: Vec<&Clip> = clips.iter().filter_map(|&id| project.clip(id)).collect();
    let start = found.iter().map(|c| c.start).fold(f64::INFINITY, f64::min);
    let end = found.iter().map(|c| c.end(bpm)).fold(f64::NEG_INFINITY, f64::max);
    if found.is_empty() {
        return Vec::new();
    }
    let by = end - start;
    let mut copies = Vec::new();
    for &id in clips {
        let Some((t, c)) = project.find_clip(id) else {
            continue;
        };
        let mut copy = project.tracks[t].clips[c].clone();
        copy.start += by;
        copy.id = project.alloc_id();
        copies.push(copy.id);
        project.tracks[t].clips.push(copy);
    }
    copies
}

/// Pastes copied clips, each with the id of the track it was copied from, so the earliest starts at
/// `at` and the rest keep their places relative to it. Clips copied from a single track go on
/// `onto` when that track takes them; otherwise each goes back to its own track, if it still
/// exists. Returns the new clips.
pub fn paste_clips(project: &mut Project, clips: &[(Clip, Id)], at: f64, onto: Option<Id>) -> Vec<Id> {
    let Some(first) = clips.iter().map(|(c, _)| c.start).reduce(f64::min) else {
        return Vec::new();
    };
    let single_track = clips.windows(2).all(|w| w[0].1 == w[1].1);
    let onto = onto.filter(|&id| {
        single_track
            && project
                .track(id)
                .is_some_and(|t| clips.iter().all(|(c, _)| track_kind_for(&c.kind) == t.kind))
    });
    let mut pasted = Vec::new();
    for (clip, from) in clips {
        let Some(track) = onto.or_else(|| project.track(*from).map(|t| t.id)) else {
            continue;
        };
        let id = project.alloc_id();
        let Some(t) = project.track_mut(track) else {
            continue;
        };
        t.clips.push(Clip {
            id,
            start: (at + clip.start - first).max(0.0),
            ..clip.clone()
        });
        pasted.push(id);
    }
    pasted
}

/// Moves the clip's left edge to `start` beats, keeping its content in place on the timeline.
pub fn trim_start(project: &mut Project, clip: Id, start: f64) {
    let bpm = project.bpm;
    let Some(clip) = project.clip_mut(clip) else {
        return;
    };
    let end = clip.end(bpm);
    let mut start = start.min(end - MIN_CLIP_BEATS).max(0.0);
    let delta = start - clip.start;
    match &mut clip.kind {
        ClipKind::Audio(a) => {
            let mut secs = delta * 60.0 / bpm;
            if a.offset + secs < 0.0 {
                secs = -a.offset;
                start = clip.start + secs * bpm / 60.0;
            }
            a.offset += secs;
            a.length -= secs;
        }
        ClipKind::Midi(m) => {
            m.length -= delta;
            for n in &mut m.notes {
                n.start -= delta;
            }
            m.notes.retain(|n| n.end() > 0.0);
            for n in &mut m.notes {
                if n.start < 0.0 {
                    n.length += n.start;
                    n.start = 0.0;
                }
            }
        }
    }
    clip.start = start;
}

/// Moves the clip's right edge to `end` beats. Audio clips stop at the end of their source.
pub fn trim_end(project: &mut Project, clip: Id, end: f64) {
    let bpm = project.bpm;
    let Some((t, c)) = project.find_clip(clip) else {
        return;
    };
    let source_len = match &project.tracks[t].clips[c].kind {
        ClipKind::Audio(a) => project.sources.get(&a.source).map(|s| s.data.duration()),
        ClipKind::Midi(_) => None,
    };
    let clip = &mut project.tracks[t].clips[c];
    let length = (end - clip.start).max(MIN_CLIP_BEATS);
    match &mut clip.kind {
        ClipKind::Audio(a) => {
            let mut secs = length * 60.0 / bpm;
            if let Some(max) = source_len {
                secs = secs.min(max - a.offset);
            }
            a.length = secs.max(0.001);
        }
        ClipKind::Midi(m) => m.length = length,
    }
}

/// Sets the clip's gain so its loudest sample reaches -0.3 dBFS.
pub fn normalize_clip(project: &mut Project, clip: Id) -> bool {
    let Some(Clip {
        kind: ClipKind::Audio(a),
        ..
    }) = project.clip(clip)
    else {
        return false;
    };
    let Some(source) = project.sources.get(&a.source) else {
        return false;
    };
    let data = &source.data;
    let rate = data.sample_rate as f64;
    let from = (a.offset * rate) as usize;
    let to = (((a.offset + a.length) * rate) as usize).min(data.frames());
    let peak = data
        .channels
        .iter()
        .flat_map(|ch| ch.get(from..to).unwrap_or_default())
        .fold(0.0f32, |m, v| m.max(v.abs()));
    if peak <= 1e-6 {
        return false;
    }
    let gain = -0.3 - gain_to_db(peak);
    if let Some(Clip {
        kind: ClipKind::Audio(a),
        ..
    }) = project.clip_mut(clip)
    {
        a.gain_db = gain;
    }
    true
}

/// Replaces the clip's audio with a reversed copy of the part it plays.
pub fn reverse_clip(project: &mut Project, clip: Id) -> bool {
    let Some(Clip {
        kind: ClipKind::Audio(a),
        name,
        ..
    }) = project.clip(clip)
    else {
        return false;
    };
    let Some(source) = project.sources.get(&a.source) else {
        return false;
    };
    let data = &source.data;
    let rate = data.sample_rate as f64;
    let from = ((a.offset * rate) as usize).min(data.frames());
    let to = (((a.offset + a.length) * rate) as usize).clamp(from, data.frames());
    let channels = data
        .channels
        .iter()
        .map(|ch| ch[from..to].iter().rev().copied().collect())
        .collect();
    let reversed = AudioData {
        sample_rate: data.sample_rate,
        channels,
    };
    let name = format!("{name} (reversed)");
    let id = add_source(project, name.clone(), reversed);
    if let Some(clip) = project.clip_mut(clip) {
        clip.name = name;
        if let ClipKind::Audio(a) = &mut clip.kind {
            a.source = id;
            a.offset = 0.0;
            std::mem::swap(&mut a.fade_in, &mut a.fade_out);
        }
    }
    true
}

pub fn quantize_notes(project: &mut Project, clip: Id, grid: f64) {
    if grid <= 0.0 {
        return;
    }
    if let Some(Clip {
        kind: ClipKind::Midi(m),
        ..
    }) = project.clip_mut(clip)
    {
        for n in &mut m.notes {
            n.start = (n.start / grid).round() * grid;
            n.length = ((n.length / grid).round() * grid).max(grid);
        }
    }
}

pub fn transpose_notes(project: &mut Project, clip: Id, semitones: i32) {
    if let Some(Clip {
        kind: ClipKind::Midi(m),
        ..
    }) = project.clip_mut(clip)
    {
        for n in &mut m.notes {
            n.pitch = (n.pitch as i32 + semitones).clamp(0, 127) as u8;
        }
    }
}

/// Plays instrument track `track` with `plugin`, or with the built-in synth when `None`. A track
/// still named after its old instrument takes the new one's name.
pub fn set_plugin(project: &mut Project, track: Id, plugin: Option<PluginInstance>) -> bool {
    let Some(t) = project.track_mut(track) else {
        return false;
    };
    if t.kind != TrackKind::Instrument {
        return false;
    }
    let old_name = t.plugin.as_ref().map(|p| p.name.clone());
    let auto_named = old_name.as_deref() == Some(t.name.as_str()) || t.name.starts_with("Synth ");
    if auto_named {
        if let Some(p) = &plugin {
            t.name = p.name.clone();
        }
    }
    t.plugin = plugin;
    true
}

/// Adds an instrument track played by `plugin`.
pub fn add_plugin_track(project: &mut Project, plugin: PluginInstance) -> Id {
    let id = project.add_track(TrackKind::Instrument);
    set_plugin(project, id, Some(plugin));
    id
}

pub fn delete_track(project: &mut Project, track: Id) {
    project.tracks.retain(|t| t.id != track);
}

/// Moves `track` one place up (`-1`) or down (`1`).
pub fn move_track(project: &mut Project, track: Id, by: isize) {
    let Some(i) = project.tracks.iter().position(|t| t.id == track) else {
        return;
    };
    let j = i as isize + by;
    if j >= 0 && (j as usize) < project.tracks.len() {
        project.tracks.swap(i, j as usize);
    }
}

/// Two positions closer than this, in beats, are the same place.
const SAME_BEAT: f64 = 1e-6;

/// Adds a marker at `beat`, named after its place in the list, or returns the one already there.
pub fn add_marker(project: &mut Project, beat: f64) -> Id {
    let beat = beat.max(0.0);
    if let Some(m) = project.markers.iter().find(|m| (m.beat - beat).abs() < SAME_BEAT) {
        return m.id;
    }
    let id = project.alloc_id();
    let number = project.markers.len() + 1;
    project.markers.push(Marker {
        id,
        name: format!("Marker {number}"),
        beat,
    });
    sort_markers(project);
    id
}

pub fn delete_marker(project: &mut Project, marker: Id) {
    project.markers.retain(|m| m.id != marker);
}

pub fn move_marker(project: &mut Project, marker: Id, beat: f64) {
    if let Some(m) = project.markers.iter_mut().find(|m| m.id == marker) {
        m.beat = beat.max(0.0);
    }
    sort_markers(project);
}

fn sort_markers(project: &mut Project) {
    project.markers.sort_by(|a, b| a.beat.total_cmp(&b.beat));
}

/// The first marker after `beat`.
pub fn next_marker(project: &Project, beat: f64) -> Option<f64> {
    project
        .markers
        .iter()
        .map(|m| m.beat)
        .find(|&b| b > beat + SAME_BEAT)
}

/// The last marker before `beat`.
pub fn previous_marker(project: &Project, beat: f64) -> Option<f64> {
    project
        .markers
        .iter()
        .rev()
        .map(|m| m.beat)
        .find(|&b| b < beat - SAME_BEAT)
}

/// Loops from `marker` to the next marker, or to the end of the song after the last one.
pub fn loop_marker(project: &mut Project, marker: Id) -> bool {
    let Some(start) = project.markers.iter().find(|m| m.id == marker).map(|m| m.beat) else {
        return false;
    };
    let bar = project.beats_per_bar.max(1) as f64;
    let end = next_marker(project, start).unwrap_or_else(|| project.end_beats().max(start + bar));
    project.looping = LoopRegion {
        enabled: true,
        start,
        end,
    };
    true
}

/// Drops sources no clip uses.
pub fn prune_sources(project: &mut Project) {
    let used: std::collections::HashSet<Id> = project
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter_map(|c| match &c.kind {
            ClipKind::Audio(a) => Some(a.source),
            ClipKind::Midi(_) => None,
        })
        .collect();
    project.sources.retain(|id, _| used.contains(id));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> (Project, Id, Id) {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Audio);
        let data = AudioData {
            sample_rate: 100,
            channels: vec![(0..400).map(|i| i as f32 / 800.0).collect()],
        };
        let source = add_source(&mut p, "ramp", data);
        let clip = add_audio_clip(&mut p, track, source, 2.0).unwrap();
        (p, track, clip)
    }

    fn audio(p: &Project, id: Id) -> AudioClip {
        match &p.clip(id).unwrap().kind {
            ClipKind::Audio(a) => a.clone(),
            ClipKind::Midi(_) => panic!(),
        }
    }

    #[test]
    fn split_keeps_the_audio_in_place() {
        let (mut p, _, clip) = project();
        // 4 s of audio at 120 BPM is 8 beats, from beat 2 to beat 10.
        let right = split_clip(&mut p, clip, 4.0).unwrap();
        assert_eq!(audio(&p, clip).length, 1.0);
        let r = audio(&p, right);
        assert_eq!((r.offset, r.length), (1.0, 3.0));
        assert_eq!(p.clip(right).unwrap().start, 4.0);
        assert!(split_clip(&mut p, clip, 2.0).is_none(), "no split at the edge");
    }

    #[test]
    fn trims_within_the_source() {
        let (mut p, _, clip) = project();
        trim_start(&mut p, clip, 0.0);
        assert_eq!(
            p.clip(clip).unwrap().start,
            2.0,
            "cannot reveal audio before the source"
        );
        trim_start(&mut p, clip, 4.0);
        assert_eq!(audio(&p, clip).offset, 1.0);
        trim_end(&mut p, clip, 100.0);
        assert_eq!(audio(&p, clip).length, 3.0, "cannot extend past the source");
    }

    #[test]
    fn splits_midi_notes() {
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Instrument);
        let notes = vec![
            Note {
                pitch: 60,
                velocity: 100,
                start: 0.0,
                length: 3.0,
            },
            Note {
                pitch: 62,
                velocity: 100,
                start: 2.5,
                length: 1.0,
            },
        ];
        let c = add_midi_clip(&mut p, t, 0.0, 4.0, notes).unwrap();
        let r = split_clip(&mut p, c, 2.0).unwrap();
        let ClipKind::Midi(left) = &p.clip(c).unwrap().kind else {
            panic!()
        };
        assert_eq!(left.notes.len(), 1);
        assert_eq!(left.notes[0].length, 2.0);
        let ClipKind::Midi(right) = &p.clip(r).unwrap().kind else {
            panic!()
        };
        assert_eq!(right.notes[0].start, 0.5);
    }

    #[test]
    fn normalizes_and_reverses() {
        let (mut p, _, clip) = project();
        assert!(normalize_clip(&mut p, clip));
        assert!((audio(&p, clip).gain_db - (-0.3 - gain_to_db(399.0 / 800.0))).abs() < 1e-4);
        assert!(reverse_clip(&mut p, clip));
        let a = audio(&p, clip);
        assert_eq!(p.sources[&a.source].data.channels[0][0], 399.0 / 800.0);
        prune_sources(&mut p);
        assert_eq!(p.sources.len(), 1);
    }

    #[test]
    fn moves_only_to_matching_tracks() {
        let (mut p, track, clip) = project();
        let synth = p.add_track(TrackKind::Instrument);
        move_clip(&mut p, clip, 8.0, synth);
        assert_eq!(p.find_clip(clip).unwrap().0, 0);
        assert_eq!(p.clip(clip).unwrap().start, 8.0);
        let other = p.add_track(TrackKind::Audio);
        move_clip(&mut p, clip, 8.0, other);
        assert_eq!(p.tracks[2].clips.len(), 1);
        assert!(p.track(track).unwrap().clips.is_empty());
    }

    #[test]
    fn moves_duplicates_and_pastes_clips_together() {
        let mut p = Project::default();
        let a = p.add_track(TrackKind::Instrument);
        let b = p.add_track(TrackKind::Instrument);
        let audio = p.add_track(TrackKind::Audio);
        let x = add_midi_clip(&mut p, a, 4.0, 4.0, Vec::new()).unwrap();
        let y = add_midi_clip(&mut p, b, 6.0, 2.0, Vec::new()).unwrap();
        let track_of = |p: &Project, id| p.find_clip(id).map(|(t, _)| p.tracks[t].id);

        // Down one track: x goes to b, y can't go to the audio track and stays.
        move_clips(&mut p, &[x, y], 2.0, 1);
        assert_eq!((p.clip(x).unwrap().start, track_of(&p, x)), (6.0, Some(b)));
        assert_eq!((p.clip(y).unwrap().start, track_of(&p, y)), (8.0, Some(b)));
        // Held back at the start of the song, keeping the gap between them.
        move_clips(&mut p, &[x, y], -100.0, -1);
        assert_eq!((p.clip(x).unwrap().start, track_of(&p, x)), (0.0, Some(a)));
        assert_eq!((p.clip(y).unwrap().start, track_of(&p, y)), (2.0, Some(a)));

        // A drag places clips from where they began, so going past the last track and back
        // keeps them on their own tracks.
        move_clip(&mut p, y, 2.0, b);
        let origins = clip_origins(&p, &[x, y]);
        place_clips(&mut p, &origins, 0.0, 1);
        assert_eq!((track_of(&p, x), track_of(&p, y)), (Some(b), Some(b)));
        place_clips(&mut p, &origins, 0.0, 0);
        assert_eq!((track_of(&p, x), track_of(&p, y)), (Some(a), Some(b)));
        // Repeating a frame changes nothing.
        place_clips(&mut p, &origins, 0.0, 1);
        place_clips(&mut p, &origins, 0.0, 1);
        assert_eq!((track_of(&p, x), track_of(&p, y)), (Some(b), Some(b)));
        place_clips(&mut p, &origins, 0.0, 0);

        // The copies go after the whole group: it spans beats 0 to 4.
        let copies = duplicate_clips(&mut p, &[x, y]);
        let starts: Vec<f64> = copies.iter().map(|&c| p.clip(c).unwrap().start).collect();
        assert_eq!(starts, vec![4.0, 6.0]);

        // Pasting keeps the spacing; clips from one track go on the chosen track.
        let copied: Vec<(Clip, Id)> = [x, y].iter().map(|&c| (p.clip(c).unwrap().clone(), a)).collect();
        let pasted = paste_clips(&mut p, &copied, 10.0, Some(b));
        assert_eq!(pasted.len(), 2);
        assert_eq!(p.clip(pasted[0]).unwrap().start, 10.0);
        assert_eq!(p.clip(pasted[1]).unwrap().start, 12.0);
        assert!(pasted.iter().all(|&c| track_of(&p, c) == Some(b)));
        // A track of the wrong kind is ignored: they go back to their own track.
        let pasted = paste_clips(&mut p, &copied, 20.0, Some(audio));
        assert!(pasted.iter().all(|&c| track_of(&p, c) == Some(a)));
    }

    #[test]
    fn markers_stay_sorted_and_jump() {
        let mut p = Project::default();
        let b = add_marker(&mut p, 8.0);
        let a = add_marker(&mut p, 0.0);
        assert_eq!(add_marker(&mut p, 8.0), b);
        assert_eq!(p.markers.iter().map(|m| m.id).collect::<Vec<_>>(), vec![a, b]);
        assert_eq!(p.markers[0].name, "Marker 2");

        assert_eq!(next_marker(&p, 0.0), Some(8.0));
        assert_eq!(next_marker(&p, 8.0), None);
        assert_eq!(previous_marker(&p, 8.0), Some(0.0));
        assert_eq!(previous_marker(&p, 4.0), Some(0.0));
        assert_eq!(previous_marker(&p, 0.0), None);

        move_marker(&mut p, a, 12.0);
        assert_eq!(p.markers[0].id, b);
        assert!(loop_marker(&mut p, b));
        assert_eq!(
            (p.looping.start, p.looping.end, p.looping.enabled),
            (8.0, 12.0, true)
        );
        // After the last marker the loop runs to the end of the song, at least a bar.
        assert!(loop_marker(&mut p, a));
        assert_eq!((p.looping.start, p.looping.end), (12.0, 16.0));

        delete_marker(&mut p, a);
        assert_eq!(p.markers.len(), 1);
        assert!(!loop_marker(&mut p, a));
    }
}
