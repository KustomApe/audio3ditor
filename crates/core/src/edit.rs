//! Editing operations on a project. They change the project in place; `Session::commit` records
//! them as an undo step.

use std::sync::Arc;

use audio3ditor_types::{
    AudioClip, AudioData, Clip, ClipKind, Id, MidiClip, Note, PluginInstance, Project, Source, TrackKind,
    gain_to_db,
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
    swing_quantize_notes(project, clip, grid, 0.5);
}

/// Snaps notes to `grid` like [`quantize_notes`], then delays every second grid step so the pair
/// splits `swing` to `1 - swing`: 0.5 is straight, about 0.67 a triplet feel, up to 0.75.
pub fn swing_quantize_notes(project: &mut Project, clip: Id, grid: f64, swing: f64) {
    if grid <= 0.0 {
        return;
    }
    let delay = (swing.clamp(0.5, 0.75) * 2.0 - 1.0) * grid;
    with_notes(project, clip, |_, notes| {
        for n in notes {
            let step = (n.start / grid).round();
            n.start = step * grid + if step as i64 % 2 == 1 { delay } else { 0.0 };
            n.length = ((n.length / grid).round() * grid).max(grid);
        }
    });
}

/// Runs `f` on the notes of MIDI clip `clip`, with the clip's length.
fn with_notes(project: &mut Project, clip: Id, f: impl FnOnce(f64, &mut Vec<Note>)) {
    if let Some(Clip {
        kind: ClipKind::Midi(m),
        ..
    }) = project.clip_mut(clip)
    {
        f(m.length, &mut m.notes);
    }
}

/// A small, seeded random number generator (SplitMix64), so humanizing can be tested.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Evenly between -1 and 1.
    fn signed(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }
}

/// Moves each note by up to `timing` beats either way and changes its velocity by up to `velocity`,
/// at random. Notes stay inside the clip and velocities within 1–127. The same `seed` gives the
/// same result.
pub fn humanize_notes(project: &mut Project, clip: Id, timing: f64, velocity: u8, seed: u64) {
    let mut random = Random(seed);
    with_notes(project, clip, |length, notes| {
        for n in notes {
            let shift = random.signed() * timing.max(0.0);
            n.start = (n.start + shift).clamp(0.0, (length - MIN_NOTE).max(0.0));
            let change = (random.signed() * velocity as f64).round() as i32;
            n.velocity = (n.velocity as i32 + change).clamp(1, 127) as u8;
        }
    });
}

/// The shortest a note gets from the MIDI tools, in beats.
const MIN_NOTE: f64 = 1.0 / 64.0;

/// A change to the velocities of a clip's notes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VelocityChange {
    /// Every note at this velocity.
    Set(u8),
    /// Multiplied by this.
    Scale(f32),
    /// This much added (or taken away).
    Add(i32),
    /// From the first velocity at the earliest note to the second at the latest, in a straight
    /// line, for a crescendo or diminuendo.
    Ramp(u8, u8),
}

pub fn change_velocities(project: &mut Project, clip: Id, change: VelocityChange) {
    with_notes(project, clip, |_, notes| {
        let first = notes.iter().map(|n| n.start).fold(f64::INFINITY, f64::min);
        let last = notes.iter().map(|n| n.start).fold(f64::NEG_INFINITY, f64::max);
        for n in notes {
            let v = match change {
                VelocityChange::Set(v) => v as f64,
                VelocityChange::Scale(k) => n.velocity as f64 * k as f64,
                VelocityChange::Add(d) => n.velocity as f64 + d as f64,
                VelocityChange::Ramp(from, to) => {
                    let t = if last > first {
                        (n.start - first) / (last - first)
                    } else {
                        0.0
                    };
                    from as f64 + (to as f64 - from as f64) * t
                }
            };
            n.velocity = v.round().clamp(1.0, 127.0) as u8;
        }
    });
}

/// Lengthens or shortens each note to end where the next later note starts, so the notes join.
/// Notes starting together (a chord) all reach the next one; the last notes keep their length.
pub fn legato_notes(project: &mut Project, clip: Id) {
    with_notes(project, clip, |length, notes| {
        let mut starts: Vec<f64> = notes.iter().map(|n| n.start).collect();
        starts.sort_by(f64::total_cmp);
        for n in notes {
            if let Some(&next) = starts.iter().find(|&&s| s > n.start + 1e-9) {
                n.length = (next - n.start).max(MIN_NOTE);
            } else {
                n.length = n.length.min(length - n.start).max(MIN_NOTE);
            }
        }
    });
}

/// Sets every note to `length` beats.
pub fn set_note_lengths(project: &mut Project, clip: Id, length: f64) {
    let length = length.max(MIN_NOTE);
    with_notes(project, clip, |_, notes| {
        for n in notes {
            n.length = length;
        }
    });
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

    fn midi_project(notes: Vec<Note>) -> (Project, Id) {
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Instrument);
        let c = add_midi_clip(&mut p, t, 0.0, 8.0, notes).unwrap();
        (p, c)
    }

    fn notes_of(p: &Project, c: Id) -> Vec<Note> {
        match &p.clip(c).unwrap().kind {
            ClipKind::Midi(m) => m.notes.clone(),
            ClipKind::Audio(_) => unreachable!(),
        }
    }

    fn n(pitch: u8, start: f64, length: f64, velocity: u8) -> Note {
        Note {
            pitch,
            velocity,
            start,
            length,
        }
    }

    #[test]
    fn swing_quantizes_every_second_step() {
        let (mut p, c) = midi_project(vec![
            n(60, 0.02, 0.5, 90),
            n(62, 0.49, 0.5, 90),
            n(64, 1.04, 0.5, 90),
        ]);
        swing_quantize_notes(&mut p, c, 0.5, 0.75);
        let starts: Vec<f64> = notes_of(&p, c).iter().map(|n| n.start).collect();
        assert_eq!(starts, vec![0.0, 0.75, 1.0]);
        quantize_notes(&mut p, c, 0.5);
        let starts: Vec<f64> = notes_of(&p, c).iter().map(|n| n.start).collect();
        assert_eq!(
            starts,
            vec![0.0, 1.0, 1.0],
            "straight quantize moves the swung note on"
        );
    }

    #[test]
    fn humanizes_within_limits_and_repeatably() {
        let notes: Vec<Note> = (0..32)
            .map(|i| n(60, i as f64 * 0.25, 0.25, if i == 0 { 1 } else { 120 }))
            .collect();
        let (mut p, c) = midi_project(notes.clone());
        humanize_notes(&mut p, c, 0.05, 10, 7);
        let a = notes_of(&p, c);
        for (before, after) in notes.iter().zip(&a) {
            assert!((after.start - before.start).abs() <= 0.05 + 1e-12);
            assert!(after.start >= 0.0);
            assert!((after.velocity as i32 - before.velocity as i32).abs() <= 10);
            assert!((1..=127).contains(&after.velocity));
        }
        assert!(
            a.iter().zip(&notes).any(|(x, y)| x.start != y.start),
            "something moved"
        );
        let (mut q, d) = midi_project(notes);
        humanize_notes(&mut q, d, 0.05, 10, 7);
        assert_eq!(notes_of(&q, d), a, "the same seed gives the same result");
    }

    #[test]
    fn changes_velocities() {
        let (mut p, c) = midi_project(vec![
            n(60, 0.0, 1.0, 100),
            n(62, 2.0, 1.0, 50),
            n(64, 4.0, 1.0, 10),
        ]);
        let velocities = |p: &Project| notes_of(p, c).iter().map(|n| n.velocity).collect::<Vec<_>>();
        change_velocities(&mut p, c, VelocityChange::Scale(1.5));
        assert_eq!(velocities(&p), vec![127, 75, 15]);
        change_velocities(&mut p, c, VelocityChange::Add(-20));
        assert_eq!(velocities(&p), vec![107, 55, 1]);
        change_velocities(&mut p, c, VelocityChange::Ramp(40, 120));
        assert_eq!(velocities(&p), vec![40, 80, 120]);
        change_velocities(&mut p, c, VelocityChange::Set(0));
        assert_eq!(velocities(&p), vec![1, 1, 1]);
    }

    #[test]
    fn legato_and_fixed_lengths() {
        let (mut p, c) = midi_project(vec![
            n(60, 0.0, 0.25, 90),
            n(64, 0.0, 0.5, 90),
            n(67, 1.5, 0.25, 90),
            n(72, 7.5, 2.0, 90),
        ]);
        legato_notes(&mut p, c);
        let lengths: Vec<f64> = notes_of(&p, c).iter().map(|n| n.length).collect();
        assert_eq!(
            lengths,
            vec![1.5, 1.5, 6.0, 0.5],
            "the last note is cut at the clip's end"
        );
        set_note_lengths(&mut p, c, 0.25);
        assert!(notes_of(&p, c).iter().all(|n| n.length == 0.25));
    }
}
