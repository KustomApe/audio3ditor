//! What an undo step changed, for the undo history to name it.

use std::collections::HashMap;

use audio3ditor_types::{Clip, ClipKind, Id, Project};

/// What one undo step changed. Where it changed several things, the first that applies of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    AddTrack,
    DeleteTrack,
    ReorderTracks,
    AddClips,
    DeleteClips,
    MoveClips,
    EditNotes,
    EditClips,
    Freeze,
    Instrument,
    Effects,
    Automation,
    Mix,
    TrackSettings,
    Buses,
    Master,
    Tempo,
    TimeSignature,
    Markers,
    Loop,
    Metronome,
    Rename,
    Other,
}

/// Every clip of `p` by its id, with its track's.
fn clips(p: &Project) -> HashMap<Id, (Id, &Clip)> {
    p.tracks
        .iter()
        .flat_map(|t| t.clips.iter().map(move |c| (c.id, (t.id, c))))
        .collect()
}

/// What changed from `before` to `after`.
pub fn describe(before: &Project, after: &Project) -> Change {
    let ids = |p: &Project| p.tracks.iter().map(|t| t.id).collect::<Vec<_>>();
    let (was, is) = (ids(before), ids(after));
    if is.iter().any(|id| !was.contains(id)) {
        return Change::AddTrack;
    }
    if was.iter().any(|id| !is.contains(id)) {
        return Change::DeleteTrack;
    }
    if was != is {
        return Change::ReorderTracks;
    }
    let (was, is) = (clips(before), clips(after));
    if is.keys().any(|id| !was.contains_key(id)) {
        return Change::AddClips;
    }
    if was.keys().any(|id| !is.contains_key(id)) {
        return Change::DeleteClips;
    }
    let pairs = || was.iter().map(|(id, a)| (a, &is[id]));
    if pairs().any(|((ta, a), (tb, b))| ta != tb || a.start != b.start) {
        return Change::MoveClips;
    }
    let notes_changed = pairs().any(|((_, a), (_, b))| match (&a.kind, &b.kind) {
        (ClipKind::Midi(x), ClipKind::Midi(y)) => x.notes != y.notes,
        _ => false,
    });
    if notes_changed {
        return Change::EditNotes;
    }
    if pairs().any(|((_, a), (_, b))| a != b) {
        return Change::EditClips;
    }
    let tracks = || before.tracks.iter().zip(&after.tracks);
    if tracks().any(|(a, b)| a.frozen != b.frozen) {
        return Change::Freeze;
    }
    if tracks().any(|(a, b)| a.synth != b.synth || a.plugin != b.plugin) {
        return Change::Instrument;
    }
    if tracks().any(|(a, b)| a.effects != b.effects) {
        return Change::Effects;
    }
    if tracks().any(|(a, b)| a.automation != b.automation) {
        return Change::Automation;
    }
    if tracks().any(|(a, b)| a.volume_db != b.volume_db || a.pan != b.pan || a.sends != b.sends) {
        return Change::Mix;
    }
    if before.tracks != after.tracks {
        return Change::TrackSettings;
    }
    if before.buses != after.buses {
        return Change::Buses;
    }
    if before.master != after.master {
        return Change::Master;
    }
    if before.bpm != after.bpm || before.tempo_changes != after.tempo_changes {
        return Change::Tempo;
    }
    if before.beats_per_bar != after.beats_per_bar || before.meter_changes != after.meter_changes {
        return Change::TimeSignature;
    }
    if before.markers != after.markers {
        return Change::Markers;
    }
    if before.looping != after.looping {
        return Change::Loop;
    }
    if before.metronome != after.metronome || before.click != after.click {
        return Change::Metronome;
    }
    if before.name != after.name {
        return Change::Rename;
    }
    Change::Other
}

#[cfg(test)]
mod tests {
    use audio3ditor_types::{Note, TrackKind};

    use super::*;
    use crate::edit;

    #[test]
    fn names_what_changed() {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Instrument);
        let clip = edit::add_midi_clip(&mut p, track, 0.0, 4.0, Vec::new()).unwrap();
        let before = p.clone();
        let change = |f: &dyn Fn(&mut Project)| {
            let mut after = before.clone();
            f(&mut after);
            describe(&before, &after)
        };
        assert_eq!(change(&|p| p.tracks.clear()), Change::DeleteTrack);
        assert_eq!(
            change(&|p| p.clip_mut(clip).unwrap().start = 1.0),
            Change::MoveClips
        );
        assert_eq!(
            change(&|p| {
                let ClipKind::Midi(m) = &mut p.clip_mut(clip).unwrap().kind else {
                    unreachable!()
                };
                m.notes.push(Note {
                    pitch: 60,
                    velocity: 100,
                    start: 0.0,
                    length: 1.0,
                });
            }),
            Change::EditNotes
        );
        assert_eq!(
            change(&|p| p.clip_mut(clip).unwrap().name = "x".into()),
            Change::EditClips
        );
        assert_eq!(change(&|p| p.tracks[0].volume_db = -6.0), Change::Mix);
        assert_eq!(change(&|p| p.tracks[0].mute = true), Change::TrackSettings);
        assert_eq!(change(&|p| p.master.volume_db = -3.0), Change::Master);
        assert_eq!(change(&|p| p.beats_per_bar = 3), Change::TimeSignature);
        assert_eq!(change(&|p| p.metronome = !p.metronome), Change::Metronome);
        assert_eq!(change(&|p| p.name = "Song".into()), Change::Rename);
        // Of several changes, the first that applies.
        assert_eq!(
            change(&|p| {
                p.clip_mut(clip).unwrap().start = 2.0;
                p.tracks[0].mute = true;
            }),
            Change::MoveClips
        );
    }
}
