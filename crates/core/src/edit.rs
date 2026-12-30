//! Editing operations on a project. They change the project in place; `Session::commit` records
//! them as an undo step.

use std::sync::Arc;

use audio3ditor_dsp::tempo::{self, TempoEstimate};
use audio3ditor_types::{
    AudioClip, AudioData, AutomationLane, AutomationParam, AutomationPoint, Clip, ClipKind, ControlPoint,
    Controller, Controls, EffectKind, GainPoint, Id, LoopRegion, MAX_BPM, MIN_BPM, Marker, MidiClip, Note,
    PluginInstance, Project, Scale, Source, Strip, Track, TrackKind, gain_to_db,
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
    // A folder has no clips of its own.
    if project.track(track)?.kind == TrackKind::Folder {
        return None;
    }
    let id = project.alloc_id();
    project.track_mut(track)?.clips.push(Clip {
        id,
        name,
        start: start.max(0.0),
        kind: ClipKind::Audio(AudioClip::new(source, length)),
    });
    Some(id)
}

/// Adds recorded takes, in the order they were recorded, each at its start beat. The last goes on
/// `track`; with more than one, all of them also go in its take lanes, to put the best of each
/// together with [`comp_take`]. Returns the clip on `track`.
pub fn add_takes(project: &mut Project, track: Id, takes: Vec<(f64, AudioData)>) -> Option<Id> {
    project.track(track)?;
    let count = takes.len();
    let mut number = project
        .sources
        .values()
        .filter(|s| s.name.starts_with("Take "))
        .count();
    let mut last = None;
    for (start, data) in takes {
        number += 1;
        let source = add_source(project, format!("Take {number}"), data);
        let clip = add_audio_clip(project, track, source, start)?;
        if count > 1 {
            let mut take = project.clip(clip)?.clone();
            take.id = project.alloc_id();
            project.track_mut(track)?.takes.push(take);
        }
        // Only the last stays on the track.
        if let Some(before) = last.replace(clip) {
            project.track_mut(track)?.clips.retain(|c| c.id != before);
        }
    }
    last
}

/// How long, in seconds, the seams between pieces of takes crossfade.
pub const COMP_CROSSFADE: f64 = 0.01;

/// Puts take `take` of `track`'s take lanes on the track from `from` to `to` beats, in place of
/// what was there, and returns its piece. The piece reaches [`COMP_CROSSFADE`] past each end, so
/// that it crossfades with the pieces either side.
pub fn comp_take(project: &mut Project, track: Id, take: usize, from: f64, to: f64) -> Option<Id> {
    let tempo = project.tempo();
    let t = project.track(track)?;
    let mut piece = t.takes.get(take)?.clone();
    let (from, to) = (from.max(piece.start), to.min(piece.end(&tempo)));
    if to - from < MIN_CLIP_BEATS {
        return None;
    }
    // Cut the span out of the clips there.
    let there: Vec<(Id, f64, f64)> = t
        .clips
        .iter()
        .map(|c| (c.id, c.start, c.end(&tempo)))
        .filter(|&(_, s, e)| s < to && e > from)
        .collect();
    for (id, start, end) in there {
        if start < from && end > to {
            split_clip(project, id, to);
            trim_end(project, id, from);
        } else if start < from {
            trim_end(project, id, from);
        } else if end > to {
            trim_start(project, id, to);
        } else {
            project.track_mut(track)?.clips.retain(|c| c.id != id);
        }
    }
    let id = project.alloc_id();
    piece.id = id;
    if let ClipKind::Audio(a) = &mut piece.kind {
        (a.fade_in, a.fade_out) = (0.0, 0.0);
    }
    project.track_mut(track)?.clips.push(piece);
    let overlap = |beat: f64, by: f64| tempo.secs_to_beats(tempo.beats_to_secs(beat) + by);
    trim_end(project, id, overlap(to, COMP_CROSSFADE));
    trim_start(project, id, overlap(from, -COMP_CROSSFADE));
    Some(id)
}

/// Which of `track`'s takes play where, from the start of the song: for each, the spans of the
/// track's clips that come from it.
pub fn comped_spans(project: &Project, track: &audio3ditor_types::Track) -> Vec<Vec<(f64, f64)>> {
    let tempo = project.tempo();
    let source = |c: &Clip| match &c.kind {
        ClipKind::Audio(a) => Some(a.source),
        ClipKind::Midi(_) => None,
    };
    track
        .takes
        .iter()
        .map(|take| {
            track
                .clips
                .iter()
                .filter(|c| source(c).is_some() && source(c) == source(take))
                .map(|c| (c.start, c.end(&tempo)))
                .collect()
        })
        .collect()
}

/// Keeps `track`'s clips as they are and lets its takes go.
pub fn flatten_takes(project: &mut Project, track: Id) {
    if let Some(t) = project.track_mut(track) {
        t.takes.clear();
    }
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
        kind: ClipKind::Midi(MidiClip::new(length.max(MIN_CLIP_BEATS), notes)),
    });
    Some(id)
}

/// The keys played during a MIDI recording, in seconds of the song: those pressed from `from` up to
/// `to` are kept.
#[derive(Debug, Clone)]
pub struct RecordedNotes {
    from: f64,
    to: f64,
    /// Keys still held: pitch, velocity and when they were pressed.
    held: Vec<(u8, u8, f64)>,
    /// Pitch, velocity, and when they were pressed and let go.
    notes: Vec<(u8, u8, f64, f64)>,
    /// The controllers moved: which, to what, and when.
    controls: Vec<(Controller, f32, f64)>,
}

impl RecordedNotes {
    pub fn new(from: f64, to: f64) -> Self {
        Self {
            from,
            to,
            held: Vec::new(),
            notes: Vec::new(),
            controls: Vec::new(),
        }
    }

    /// Controller `c` moved to `value` at `pos`.
    pub fn control(&mut self, c: Controller, value: f32, pos: f64) {
        if pos >= self.from && pos < self.to {
            self.controls.push((c, value, pos));
        }
    }

    /// A key pressed (`velocity` above 0) or let go at `pos`.
    pub fn key(&mut self, pitch: u8, velocity: u8, pos: f64) {
        self.release(pitch, pos);
        if velocity > 0 && pos >= self.from && pos < self.to {
            self.held.push((pitch, velocity, pos));
        }
    }

    fn release(&mut self, pitch: u8, pos: f64) {
        let Some(i) = self.held.iter().position(|h| h.0 == pitch) else {
            return;
        };
        let (pitch, velocity, on) = self.held.remove(i);
        // Let go after the loop went round: held to the end of it.
        let off = if pos > on {
            pos.min(self.to)
        } else if self.to.is_finite() {
            self.to
        } else {
            on
        };
        self.notes.push((pitch, velocity, on, off));
    }

    /// The part of the song kept, in seconds.
    pub fn range(&self) -> (f64, f64) {
        (self.from, self.to)
    }

    /// How many notes have been played so far.
    pub fn len(&self) -> usize {
        self.notes.len() + self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Lets go of the keys still held at `pos`, and puts the notes on `track` in a clip from the
    /// start of the bar the first begins in to the bar line after the last ends. Returns the clip,
    /// or none when nothing was played.
    pub fn finish(mut self, project: &mut Project, track: Id, pos: f64) -> Option<Id> {
        while let Some(&(pitch, ..)) = self.held.first() {
            self.release(pitch, pos);
        }
        let beats: Vec<(u8, u8, f64, f64)> = self
            .notes
            .iter()
            .map(|&(p, v, on, off)| (p, v, project.secs_to_beats(on), project.secs_to_beats(off)))
            .collect();
        let first = beats.iter().map(|n| n.2).reduce(f64::min)?;
        // To the last key let go, or the pedal coming up after it so the notes it holds sound.
        let last = beats.iter().map(|n| n.3).fold(first, f64::max);
        let last = self
            .controls
            .iter()
            .filter(|c| c.0 == Controller::Sustain)
            .map(|c| project.secs_to_beats(c.2))
            .fold(last, f64::max);
        let start = project.bar_at(first).start;
        let bar = project.bar_at(last);
        let end = if bar.start < last - 1e-9 {
            bar.end()
        } else {
            bar.start
        };
        let mut notes: Vec<Note> = beats
            .into_iter()
            .map(|(pitch, velocity, on, off)| Note {
                pitch,
                velocity,
                start: on - start,
                length: (off - on).max(MIN_NOTE_BEATS),
            })
            .collect();
        notes.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut controls = Controls::default();
        for &(c, value, pos) in &self.controls {
            let at = project.secs_to_beats(pos) - start;
            if at >= 0.0 && at < end - start {
                controls.lane_mut(c).push(ControlPoint { at, value });
            }
        }
        for c in Controller::ALL {
            controls.lane_mut(c).sort_by(|a, b| a.at.total_cmp(&b.at));
        }
        let clip = add_midi_clip(project, track, start, end - start, notes)?;
        if let Some(ClipKind::Midi(m)) = project.clip_mut(clip).map(|c| &mut c.kind) {
            m.controls = controls;
        }
        Some(clip)
    }
}

/// The shortest note a recording keeps, in beats: a key let go as soon as it was pressed.
const MIN_NOTE_BEATS: f64 = 1.0 / 64.0;

pub fn delete_clip(project: &mut Project, clip: Id) -> bool {
    match project.find_clip(clip) {
        Some((t, c)) => {
            project.tracks[t].clips.remove(c);
            true
        }
        None => false,
    }
}

/// Repeats `clip`'s content until `end` beats: as many times as fit, the last cut short. It
/// always plays its content once at least.
pub fn loop_to(project: &mut Project, clip: Id, end: f64) {
    let tempo = project.tempo();
    let Some(clip) = project.clip_mut(clip) else {
        return;
    };
    let times = match &clip.kind {
        ClipKind::Audio(a) => {
            let period = a.duration(tempo.bpm_at(clip.start));
            (tempo.beats_to_secs(end) - tempo.beats_to_secs(clip.start)) / period
        }
        ClipKind::Midi(m) => (end - clip.start) / m.length,
    };
    if times.is_finite() {
        // A whole number of times when the end is within a hair of one.
        let whole = times.round();
        clip.set_repeat(if (times - whole).abs() < 1e-6 {
            whole
        } else {
            times
        });
    }
}

/// Turns a repeating clip into a clip for each time it plays its content, the last cut short if
/// it is a fraction. Returns them in order, `clip` first; a clip that plays once is left alone.
pub fn unroll(project: &mut Project, clip: Id) -> Vec<Id> {
    let Some(original) = project.clip(clip).cloned() else {
        return Vec::new();
    };
    let repeat = original.repeat();
    if repeat <= 1.0 {
        return vec![clip];
    }
    let tempo = project.tempo();
    let mut ids = vec![clip];
    let mut copies = Vec::new();
    let mut time = 1.0;
    while time < repeat {
        let mut copy = original.clone();
        copy.id = project.alloc_id();
        copy.start = original.end_after(&tempo, time);
        copy.set_repeat(1.0);
        ids.push(copy.id);
        copies.push((copy, (repeat - time).min(1.0)));
        time += 1.0;
    }
    let Some((t, c)) = project.find_clip(clip) else {
        return Vec::new();
    };
    project.tracks[t].clips[c].set_repeat(1.0);
    for (i, (copy, part)) in copies.into_iter().enumerate() {
        let (id, start) = (copy.id, copy.start);
        project.tracks[t].clips.insert(c + 1 + i, copy);
        if part < 1.0 {
            let end = project
                .clip(id)
                .map(|c| c.end_after(&tempo, part))
                .unwrap_or(start);
            trim_end(project, id, end);
        }
    }
    ids
}

/// Splits `clip` at `at` beats on the timeline; returns the right-hand clip. A repeating clip is
/// first unrolled into a clip for each time through.
pub fn split_clip(project: &mut Project, clip: Id, at: f64) -> Option<Id> {
    let tempo = project.tempo();
    let whole = project.clip(clip)?;
    if at <= whole.start + 1e-9 || at >= whole.end(&tempo) - 1e-9 {
        return None;
    }
    let mut clip = clip;
    if whole.repeat() > 1.0 {
        for id in unroll(project, clip) {
            match project.clip(id) {
                // Exactly on a seam, the pieces are already split.
                Some(c) if (c.start - at).abs() < 1e-9 => return Some(id),
                Some(c) if c.start < at => clip = id,
                _ => break,
            }
        }
    }
    let (t, c) = project.find_clip(clip)?;
    let original = &project.tracks[t].clips[c];
    if at <= original.start + 1e-9 || at >= original.end(&tempo) - 1e-9 {
        return None;
    }
    let cut = at - original.start;
    let original_start = original.start;
    let secs = tempo.beats_to_secs(at) - tempo.beats_to_secs(original.start);
    let mut right = original.clone();
    let id = project.alloc_id();
    right.id = id;
    right.start = at;
    let left = &mut project.tracks[t].clips[c];
    match (&mut left.kind, &mut right.kind) {
        (ClipKind::Audio(l), ClipKind::Audio(r)) => {
            // Seconds of the source, which a stretched clip plays slower or faster.
            let secs = secs / l.stretch_at(tempo.bpm_at(original_start));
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
            r.controls = l.controls.shifted(-cut, r.length);
            l.controls = l.controls.shifted(0.0, cut);
        }
        _ => unreachable!("a clone has the same kind"),
    }
    project.tracks[t].clips.insert(c + 1, right);
    Some(id)
}

/// The clips that start before `at` and end after it, on every track.
fn clips_across(project: &Project, at: f64) -> Vec<Id> {
    let tempo = project.tempo();
    project
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter(|c| c.start < at - 1e-9 && c.end(&tempo) > at + 1e-9)
        .map(|c| c.id)
        .collect()
}

/// Moves frozen renders that lie wholly after `end` by `by` beats as time from `start` to `end` is
/// inserted or deleted. A render the edit cuts through can't follow it, so its track is unfrozen
/// and plays its clips again.
fn frozen_follow(project: &mut Project, start: f64, end: f64, by: f64) {
    let spans: Vec<Option<(f64, f64)>> = project
        .tracks
        .iter()
        .map(|t| {
            t.frozen
                .map(|f| (f.start, crate::bounce::frozen_end(project, &f)))
        })
        .collect();
    for (track, span) in project.tracks.iter_mut().zip(spans) {
        let Some((from, to)) = span else {
            continue;
        };
        if from >= end - 1e-9 {
            if let Some(f) = &mut track.frozen {
                f.start += by;
            }
        } else if to > start + 1e-9 {
            track.frozen = None;
        }
    }
}

/// Inserts `beats` of silence at `at` on every track: clips from there on move later, and a clip
/// across `at` is split there. Markers from there on and the loop region move or grow with them.
/// Moves the take lanes from `end` beats on by `by` beats as time from `start` to `end` is taken
/// out or put in. A track whose takes lie across that time is flattened, as they no longer line
/// up with its clips.
fn takes_follow(project: &mut Project, start: f64, end: f64, by: f64) {
    let tempo = project.tempo();
    for track in &mut project.tracks {
        let across = track
            .takes
            .iter()
            .any(|t| t.start < end - 1e-9 && t.end(&tempo) > start + 1e-9);
        if across {
            track.takes.clear();
        }
        for take in &mut track.takes {
            if take.start >= end - 1e-9 {
                take.start += by;
            }
        }
    }
}

pub fn insert_time(project: &mut Project, at: f64, beats: f64) {
    if beats <= 0.0 {
        return;
    }
    let at = at.max(0.0);
    frozen_follow(project, at, at, beats);
    takes_follow(project, at, at, beats);
    for id in clips_across(project, at) {
        split_clip(project, id, at);
    }
    for clip in project.tracks.iter_mut().flat_map(|t| &mut t.clips) {
        if clip.start >= at - 1e-9 {
            clip.start += beats;
        }
    }
    for m in &mut project.markers {
        if m.beat >= at - SAME_BEAT {
            m.beat += beats;
        }
    }
    for lane in project.lanes_mut() {
        insert_automation_time(lane, at, beats);
    }
    for c in &mut project.tempo_changes {
        if c.beat >= at - 1e-9 {
            c.beat += beats;
        }
    }
    // A change on `at` itself stays, so the inserted bars are in the time signature there.
    let meters: Vec<(f64, u32)> = project
        .meter_beats()
        .into_iter()
        .map(|(b, n)| (if b > at + 1e-9 { b + beats } else { b }, n))
        .collect();
    project.set_meter_beats(&meters);
    let l = &mut project.looping;
    if l.start >= at {
        l.start += beats;
    }
    if l.end > at {
        l.end += beats;
    }
}

/// Removes the time from `start` to `end` beats on every track and closes the gap: what lies in it
/// is deleted, clips across its edges are cut there, and later clips move earlier. Markers inside
/// the span are deleted and later ones move earlier; the loop region shrinks or moves with them.
pub fn delete_time(project: &mut Project, start: f64, end: f64) {
    let start = start.max(0.0);
    if end <= start {
        return;
    }
    for at in [start, end] {
        for id in clips_across(project, at) {
            split_clip(project, id, at);
        }
    }
    let tempo = project.tempo();
    let gap = end - start;
    frozen_follow(project, start, end, -gap);
    takes_follow(project, start, end, -gap);
    for track in &mut project.tracks {
        track
            .clips
            .retain(|c| !(c.start >= start - 1e-9 && c.end(&tempo) <= end + 1e-9));
        for clip in &mut track.clips {
            if clip.start >= end - 1e-9 {
                clip.start -= gap;
            }
        }
    }
    // A marker at the start stays and one at the end moves onto it: keep only the first there.
    project
        .markers
        .retain(|m| m.beat <= start + SAME_BEAT || m.beat >= end - SAME_BEAT);
    for m in &mut project.markers {
        if m.beat >= end - SAME_BEAT {
            m.beat = (m.beat - gap).max(start);
        }
    }
    sort_markers(project);
    project
        .markers
        .dedup_by(|later, earlier| (later.beat - earlier.beat).abs() < SAME_BEAT);
    for lane in project.lanes_mut() {
        delete_automation_time(lane, start, end);
    }
    // What follows the span keeps its time signature, as it keeps its tempo below.
    let meter_after = project.beats_per_bar_at(end);
    let mut meters: Vec<(f64, u32)> = Vec::new();
    let mut crossed = false;
    for (b, n) in project.meter_beats() {
        if b < start - 1e-9 {
            meters.push((b, n));
        } else if b < end - 1e-9 {
            crossed = true;
        } else {
            meters.push((b - gap, n));
        }
    }
    if crossed {
        let i = meters.partition_point(|m| m.0 < start - 1e-9);
        meters.insert(i, (start, meter_after));
    }
    project.set_meter_beats(&meters);
    // What follows the span keeps its tempo: the one in force at its end starts where it began.
    let after = project.bpm_at(end);
    let changed = project
        .tempo_changes
        .iter()
        .any(|c| c.beat >= start - 1e-9 && c.beat < end - 1e-9);
    project
        .tempo_changes
        .retain(|c| c.beat < start - 1e-9 || c.beat >= end - 1e-9);
    for c in &mut project.tempo_changes {
        if c.beat >= end - 1e-9 {
            c.beat -= gap;
        }
    }
    if changed {
        project.set_tempo(start, after);
    }
    project
        .tempo_changes
        .dedup_by(|later, earlier| (later.beat - earlier.beat).abs() < 1e-9);
    // A position in the removed span goes to its start; one after it moves earlier.
    let shift = |b: f64| if b >= end { b - gap } else { b.min(start) };
    let l = &mut project.looping;
    let (a, b) = (shift(l.start), shift(l.end));
    if b > a {
        l.start = a;
        l.end = b;
    } else {
        l.enabled = false;
    }
}

/// Moves the points from `at` on `beats` later, holding the value at `at` over the gap.
fn insert_automation_time(lane: &mut AutomationLane, at: f64, beats: f64) {
    let across =
        lane.points.first().is_some_and(|p| p.beat < at) && lane.points.last().is_some_and(|p| p.beat >= at);
    let held = lane.value_at(at);
    for p in &mut lane.points {
        if p.beat >= at {
            p.beat += beats;
        }
    }
    if let (true, Some(value)) = (across, held) {
        let i = lane.points.partition_point(|p| p.beat < at);
        lane.points.insert(
            i,
            AutomationPoint {
                beat: at + beats,
                value,
            },
        );
        lane.points.insert(i, AutomationPoint { beat: at, value });
    }
}

/// Removes the points from `start` to `end` and moves later ones earlier. The values at both
/// edges are kept at `start`, so the lane jumps there as the audio does.
fn delete_automation_time(lane: &mut AutomationLane, start: f64, end: f64) {
    let (Some(at_start), Some(at_end)) = (lane.value_at(start), lane.value_at(end)) else {
        return;
    };
    let changes_after = |beat: f64| lane.points.last().is_some_and(|p| p.beat > beat);
    let (keep_start, keep_end) = (changes_after(start), changes_after(end));
    let gap = end - start;
    lane.points.retain(|p| p.beat < start || p.beat > end);
    for p in &mut lane.points {
        if p.beat > end {
            p.beat -= gap;
        }
    }
    let i = lane.points.partition_point(|p| p.beat < start);
    if keep_end {
        lane.points.insert(
            i,
            AutomationPoint {
                beat: start,
                value: at_end,
            },
        );
    }
    if keep_start {
        lane.points.insert(
            i,
            AutomationPoint {
                beat: start,
                value: at_start,
            },
        );
    }
}

/// The automation lane of `param` on `strip`, made (hidden) if it has none; `None` if the strip
/// has no such setting.
fn lane_mut(project: &mut Project, strip: Strip, param: AutomationParam) -> Option<&mut AutomationLane> {
    let s = project.strip_mut(strip)?;
    s.spec(param)?;
    let lanes = s.automation_mut();
    let i = match lanes.iter().position(|l| l.param == param) {
        Some(i) => i,
        None => {
            lanes.push(AutomationLane {
                shown: false,
                ..AutomationLane::new(param)
            });
            lanes.len() - 1
        }
    };
    Some(&mut lanes[i])
}

/// Opens or closes the lane of `param` on `strip`.
pub fn show_automation(project: &mut Project, strip: Strip, param: AutomationParam, shown: bool) {
    if let Some(lane) = lane_mut(project, strip, param) {
        lane.shown = shown;
    }
}

/// Adds a point of `value` at `beat` to `strip`'s `param` lane, after any on the same beat, and
/// returns its index.
pub fn add_automation_point(
    project: &mut Project,
    strip: Strip,
    param: AutomationParam,
    beat: f64,
    value: f32,
) -> Option<usize> {
    let spec = project.strip(strip)?.spec(param)?;
    let lane = lane_mut(project, strip, param)?;
    let beat = beat.max(0.0);
    let i = lane.points.partition_point(|p| p.beat <= beat);
    lane.points.insert(
        i,
        AutomationPoint {
            beat,
            value: spec.clamp(value),
        },
    );
    Some(i)
}

/// Moves point `index` of `strip`'s `param` lane to `value` at `beat`, kept between the points
/// either side so the order stays.
pub fn move_automation_point(
    project: &mut Project,
    strip: Strip,
    param: AutomationParam,
    index: usize,
    beat: f64,
    value: f32,
) {
    let Some(spec) = project.strip(strip).and_then(|s| s.spec(param)) else {
        return;
    };
    let Some(lane) = lane_mut(project, strip, param) else {
        return;
    };
    let earliest = index
        .checked_sub(1)
        .and_then(|i| lane.points.get(i))
        .map_or(0.0, |p| p.beat);
    let latest = lane.points.get(index + 1).map_or(f64::INFINITY, |p| p.beat);
    if let Some(p) = lane.points.get_mut(index) {
        p.beat = beat.clamp(earliest, latest);
        p.value = spec.clamp(value);
    }
}

/// Deletes point `index` of `strip`'s `param` lane.
pub fn delete_automation_point(project: &mut Project, strip: Strip, param: AutomationParam, index: usize) {
    if let Some(lane) = lane_mut(project, strip, param) {
        if index < lane.points.len() {
            lane.points.remove(index);
        }
    }
}

/// Deletes every point of `strip`'s `param` lane, so its control sets it again.
pub fn clear_automation(project: &mut Project, strip: Strip, param: AutomationParam) {
    if let Some(lane) = lane_mut(project, strip, param) {
        lane.points.clear();
    }
}

/// Copies `clip` to the space right after it.
pub fn duplicate_clip(project: &mut Project, clip: Id) -> Option<Id> {
    let tempo = project.tempo();
    let (t, c) = project.find_clip(clip)?;
    let mut copy = project.tracks[t].clips[c].clone();
    copy.start = copy.end(&tempo);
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
                .filter(|tr| tr.kind == wanted && tr.frozen.is_none())
                .map(|tr| tr.id)
        };
        let Some(track) = fits(o.track as isize + tracks).or_else(|| fits(o.track as isize)) else {
            continue;
        };
        move_clip(project, o.id, o.start + beats, track);
    }
}

/// The beats a dragged clip edge can snap to: where every clip other than `moving` starts and ends,
/// the markers, and the loop region's ends when it has any length.
pub fn snap_targets(project: &Project, moving: &[Id]) -> Vec<f64> {
    let tempo = project.tempo();
    let mut targets: Vec<f64> = project
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter(|c| !moving.contains(&c.id))
        .flat_map(|c| [c.start, c.end(&tempo)])
        .chain(project.markers.iter().map(|m| m.beat))
        .collect();
    let l = project.looping;
    if l.end > l.start {
        targets.extend([l.start, l.end]);
    }
    targets
}

/// Of the `edges` (beats) being dragged, the one nearest to a target within `tolerance` beats:
/// how far to move them all to meet it, and the target.
pub fn snap_to_targets(edges: &[f64], targets: &[f64], tolerance: f64) -> Option<(f64, f64)> {
    edges
        .iter()
        .flat_map(|&e| targets.iter().map(move |&t| (t - e, t)))
        .filter(|(d, _)| d.abs() <= tolerance)
        .min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
}

/// The span from the start of the earliest of `clips` to the end of the latest, in beats.
pub fn clips_span(project: &Project, clips: &[Id]) -> Option<(f64, f64)> {
    let tempo = project.tempo();
    let found: Vec<&Clip> = clips.iter().filter_map(|&id| project.clip(id)).collect();
    let start = found.iter().map(|c| c.start).reduce(f64::min)?;
    let end = found.iter().map(|c| c.end(&tempo)).reduce(f64::max)?;
    (end > start).then_some((start, end))
}

/// Copies `clips` together to the space right after the last of them ends, each on its own track.
/// Returns the copies.
pub fn duplicate_clips(project: &mut Project, clips: &[Id]) -> Vec<Id> {
    let tempo = project.tempo();
    let found: Vec<&Clip> = clips.iter().filter_map(|&id| project.clip(id)).collect();
    let start = found.iter().map(|c| c.start).fold(f64::INFINITY, f64::min);
    let end = found
        .iter()
        .map(|c| c.end(&tempo))
        .fold(f64::NEG_INFINITY, f64::max);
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
            && project.track(id).is_some_and(|t| {
                t.frozen.is_none() && clips.iter().all(|(c, _)| track_kind_for(&c.kind) == t.kind)
            })
    });
    let mut pasted = Vec::new();
    for (clip, from) in clips {
        let Some(track) = onto.or_else(|| project.track(*from).filter(|t| t.frozen.is_none()).map(|t| t.id))
        else {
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
    let tempo = project.tempo();
    let Some(clip) = project.clip_mut(clip) else {
        return;
    };
    // Of a repeating clip, the content: each time through starts later by as much.
    let end = clip.content_end(&tempo);
    let mut start = start.min(end - MIN_CLIP_BEATS).max(0.0);
    let delta = start - clip.start;
    match &mut clip.kind {
        ClipKind::Audio(a) => {
            let stretch = a.stretch_at(tempo.bpm_at(clip.start));
            let mut secs = (tempo.beats_to_secs(start) - tempo.beats_to_secs(clip.start)) / stretch;
            if a.offset + secs < 0.0 {
                secs = -a.offset;
                start = tempo.secs_to_beats(tempo.beats_to_secs(clip.start) + secs * stretch);
            }
            a.offset += secs;
            a.length -= secs;
        }
        ClipKind::Midi(m) => {
            m.length -= delta;
            m.controls = m.controls.shifted(-delta, m.length);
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
    let tempo = project.tempo();
    let Some((t, c)) = project.find_clip(clip) else {
        return;
    };
    // The right edge of a repeating clip sets how far it repeats, down to the end of its content
    // the first time through, where it plays once and is trimmed as usual.
    let looped = &project.tracks[t].clips[c];
    if looped.repeat() > 1.0 {
        if end > looped.content_end(&tempo) + 1e-9 {
            loop_to(project, clip, end);
            return;
        }
        project.tracks[t].clips[c].set_repeat(1.0);
    }
    let source_len = match &project.tracks[t].clips[c].kind {
        ClipKind::Audio(a) => project.sources.get(&a.source).map(|s| s.data.duration()),
        ClipKind::Midi(_) => None,
    };
    let clip = &mut project.tracks[t].clips[c];
    let length = (end - clip.start).max(MIN_CLIP_BEATS);
    match &mut clip.kind {
        ClipKind::Audio(a) => {
            let stretch = a.stretch_at(tempo.bpm_at(clip.start));
            let mut secs =
                (tempo.beats_to_secs(clip.start + length) - tempo.beats_to_secs(clip.start)) / stretch;
            if let Some(max) = source_len {
                secs = secs.min(max - a.offset);
            }
            a.length = secs.max(0.001);
        }
        ClipKind::Midi(m) => m.length = length,
    }
}

/// Stretches audio clip `clip` so it ends on `end` beats, playing the same part of its source
/// slower or faster at the same pitch. It no longer follows the tempo.
pub fn stretch_end(project: &mut Project, clip: Id, end: f64) {
    let tempo = project.tempo();
    let Some(clip) = project.clip_mut(clip) else {
        return;
    };
    let start = clip.start;
    let ClipKind::Audio(a) = &mut clip.kind else {
        return;
    };
    let secs = tempo.beats_to_secs(end.max(start + MIN_CLIP_BEATS)) - tempo.beats_to_secs(start);
    if a.length > 0.0 {
        // Each time through a repeating clip stretches alike.
        let secs = secs / a.repeat;
        a.stretch = (secs / a.length).clamp(AudioClip::MIN_STRETCH, AudioClip::MAX_STRETCH);
        a.source_bpm = None;
    }
}

/// Makes audio clip `clip` follow the song's tempo, its source having been played at
/// `source_bpm`, or stop following it (keeping how it sounds now) when that is `None`.
pub fn follow_tempo(project: &mut Project, clip: Id, source_bpm: Option<f64>) {
    let tempo = project.tempo();
    let Some(clip) = project.clip_mut(clip) else {
        return;
    };
    let bpm = tempo.bpm_at(clip.start);
    let ClipKind::Audio(a) = &mut clip.kind else {
        return;
    };
    match source_bpm {
        Some(source) => a.source_bpm = Some(source.clamp(MIN_BPM, MAX_BPM)),
        None => {
            a.stretch = a.stretch_at(bpm);
            a.source_bpm = None;
        }
    }
}

/// The tempo audio clip `clip` was played at, and when its first beat comes in seconds of the
/// clip as its source plays (before any stretch), from its sound; none when it keeps no beat.
pub fn detect_tempo(project: &Project, clip: Id) -> Option<TempoEstimate> {
    let ClipKind::Audio(a) = &project.clip(clip)?.kind else {
        return None;
    };
    let data = &project.sources.get(&a.source)?.data;
    tempo::estimate(&data.channels, data.sample_rate, a.offset, a.length)
}

/// Makes audio clip `clip` follow the song's tempo from the tempo detected in it, and moves it so
/// its first beat falls on the nearest bar line. Returns the tempo, none when it keeps no beat.
pub fn follow_detected_tempo(project: &mut Project, clip: Id) -> Option<f64> {
    let found = detect_tempo(project, clip)?;
    follow_tempo(project, clip, Some(found.bpm));
    line_up_first_beat(project, clip, found.first_beat);
    Some(found.bpm)
}

/// Sets the song's tempo where audio clip `clip` starts (the whole song's when it has no tempo
/// changes before it) to the tempo detected in the clip, which then plays unstretched and
/// follows it, its first beat on the nearest bar line. Returns the tempo.
pub fn match_song_tempo(project: &mut Project, clip: Id) -> Option<f64> {
    let found = detect_tempo(project, clip)?;
    let start = project.clip(clip)?.start;
    let at = project
        .tempo_changes
        .iter()
        .rev()
        .find(|c| c.beat <= start + 1e-9)
        .map_or(0.0, |c| c.beat);
    project.set_tempo(at, found.bpm);
    follow_tempo(project, clip, Some(found.bpm));
    line_up_first_beat(project, clip, found.first_beat);
    Some(found.bpm)
}

/// Moves audio clip `clip` so that `first_beat` seconds of it as its source plays falls on the
/// nearest bar line, the next one when that would start it before the song.
fn line_up_first_beat(project: &mut Project, clip: Id, first_beat: f64) {
    let Some(c) = project.clip(clip) else { return };
    let ClipKind::Audio(a) = &c.kind else { return };
    let stretch = a.stretch_at(project.bpm_at(c.start));
    let beat = project.secs_to_beats(project.beats_to_secs(c.start) + first_beat * stretch);
    let mut bar = project.nearest_bar_line(beat);
    if c.start + bar - beat < 0.0 {
        bar = project.bar_at(beat).end();
    }
    let start = (c.start + bar - beat).max(0.0);
    if let Some(c) = project.clip_mut(clip) {
        c.start = start;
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
            // The envelope's points mirror with the sound.
            let end = a.offset + a.length;
            for p in &mut a.envelope {
                p.at = end - p.at;
            }
            a.envelope.reverse();
            a.source = id;
            a.offset = 0.0;
            std::mem::swap(&mut a.fade_in, &mut a.fade_out);
        }
    }
    true
}

/// Adds a point to audio clip `clip`'s gain envelope, at `at` seconds of its source with level
/// `db`. Returns its index among the points, which stay in order.
pub fn add_gain_point(project: &mut Project, clip: Id, at: f64, db: f32) -> Option<usize> {
    let ClipKind::Audio(a) = &mut project.clip_mut(clip)?.kind else {
        return None;
    };
    let point = GainPoint {
        at: at.max(0.0),
        db: db.clamp(GainPoint::MIN_DB, GainPoint::MAX_DB),
    };
    let i = a.envelope.partition_point(|p| p.at <= point.at);
    a.envelope.insert(i, point);
    Some(i)
}

/// Moves point `index` of audio clip `clip`'s gain envelope to `at` seconds of its source and
/// level `db`, staying between the points either side of it.
pub fn move_gain_point(project: &mut Project, clip: Id, index: usize, at: f64, db: f32) {
    let Some(ClipKind::Audio(a)) = project.clip_mut(clip).map(|c| &mut c.kind) else {
        return;
    };
    let low = index
        .checked_sub(1)
        .and_then(|i| a.envelope.get(i))
        .map_or(0.0, |p| p.at);
    let high = a.envelope.get(index + 1).map_or(f64::INFINITY, |p| p.at);
    if let Some(p) = a.envelope.get_mut(index) {
        p.at = at.clamp(low, high);
        p.db = db.clamp(GainPoint::MIN_DB, GainPoint::MAX_DB);
    }
}

/// Removes point `index` of audio clip `clip`'s gain envelope.
pub fn remove_gain_point(project: &mut Project, clip: Id, index: usize) {
    if let Some(ClipKind::Audio(a)) = project.clip_mut(clip).map(|c| &mut c.kind) {
        if index < a.envelope.len() {
            a.envelope.remove(index);
        }
    }
}

/// Adds a point to MIDI clip `clip`'s controller `c`, at `at` beats of it with `value`. Returns
/// its index among the points, which stay in order; a point already at `at` takes the value.
pub fn add_control_point(
    project: &mut Project,
    clip: Id,
    c: Controller,
    at: f64,
    value: f32,
) -> Option<usize> {
    let ClipKind::Midi(m) = &mut project.clip_mut(clip)?.kind else {
        return None;
    };
    let point = ControlPoint {
        at: at.clamp(0.0, m.length),
        value: value.clamp(c.min(), 1.0),
    };
    let lane = m.controls.lane_mut(c);
    if let Some(i) = lane.iter().position(|p| (p.at - point.at).abs() < 1e-9) {
        lane[i].value = point.value;
        return Some(i);
    }
    let i = lane.partition_point(|p| p.at <= point.at);
    lane.insert(i, point);
    Some(i)
}

/// Moves point `index` of MIDI clip `clip`'s controller `c` to `at` beats and `value`, staying
/// between the points either side of it.
pub fn move_control_point(project: &mut Project, clip: Id, c: Controller, index: usize, at: f64, value: f32) {
    let Some(ClipKind::Midi(m)) = project.clip_mut(clip).map(|c| &mut c.kind) else {
        return;
    };
    let length = m.length;
    let lane = m.controls.lane_mut(c);
    let low = index
        .checked_sub(1)
        .and_then(|i| lane.get(i))
        .map_or(0.0, |p| p.at);
    let high = lane.get(index + 1).map_or(length, |p| p.at);
    if let Some(p) = lane.get_mut(index) {
        p.at = at.clamp(low, high);
        p.value = value.clamp(c.min(), 1.0);
    }
}

/// Removes point `index` of MIDI clip `clip`'s controller `c`.
pub fn remove_control_point(project: &mut Project, clip: Id, c: Controller, index: usize) {
    if let Some(ClipKind::Midi(m)) = project.clip_mut(clip).map(|c| &mut c.kind) {
        let lane = m.controls.lane_mut(c);
        if index < lane.len() {
            lane.remove(index);
        }
    }
}

/// Snaps every note to `grid`, see [`swing_quantize_notes`].
pub fn quantize_notes(project: &mut Project, clip: Id, only: &[usize], grid: f64) {
    swing_quantize_notes(project, clip, only, grid, 0.5);
}

/// Snaps notes to `grid` like [`quantize_notes`], then delays every second grid step so the pair
/// splits `swing` to `1 - swing`: 0.5 is straight, about 0.67 a triplet feel, up to 0.75.
///
/// This and the other note tools change the notes at the indices in `only`, or every note of the
/// clip when `only` is empty.
pub fn swing_quantize_notes(project: &mut Project, clip: Id, only: &[usize], grid: f64, swing: f64) {
    if grid <= 0.0 {
        return;
    }
    let delay = (swing.clamp(0.5, 0.75) * 2.0 - 1.0) * grid;
    with_notes(project, clip, only, |_, notes| {
        for n in notes {
            let step = (n.start / grid).round();
            n.start = step * grid + if step as i64 % 2 == 1 { delay } else { 0.0 };
            n.length = ((n.length / grid).round() * grid).max(grid);
        }
    });
}

/// Runs `f` on the notes of MIDI clip `clip` at the indices in `only` (every note when it is
/// empty), with the clip's length.
fn with_notes(project: &mut Project, clip: Id, only: &[usize], f: impl FnOnce(f64, Vec<&mut Note>)) {
    if let Some(m) = midi_mut(project, clip) {
        let notes = m
            .notes
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| only.is_empty() || only.contains(i))
            .map(|(_, n)| n)
            .collect();
        f(m.length, notes);
    }
}

fn midi(project: &Project, clip: Id) -> Option<&MidiClip> {
    match &project.clip(clip)?.kind {
        ClipKind::Midi(m) => Some(m),
        ClipKind::Audio(_) => None,
    }
}

fn midi_mut(project: &mut Project, clip: Id) -> Option<&mut MidiClip> {
    match &mut project.clip_mut(clip)?.kind {
        ClipKind::Midi(m) => Some(m),
        ClipKind::Audio(_) => None,
    }
}

/// Lengthens MIDI clip `clip` to the end of the song's bar its last note ends in, when a note
/// ends past it.
fn fit_notes(project: &mut Project, clip: Id) {
    let Some(c) = project.clip(clip) else { return };
    let ClipKind::Midi(m) = &c.kind else { return };
    let end = m.notes.iter().map(Note::end).fold(0.0, f64::max);
    if end <= m.length {
        return;
    }
    let length = project.bar_at(c.start + end - 1e-9).end() - c.start;
    if let Some(m) = midi_mut(project, clip) {
        m.length = length;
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
pub fn humanize_notes(project: &mut Project, clip: Id, only: &[usize], timing: f64, velocity: u8, seed: u64) {
    let mut random = Random(seed);
    with_notes(project, clip, only, |length, notes| {
        for n in notes {
            let shift = random.signed() * timing.max(0.0);
            n.start = (n.start + shift).clamp(0.0, (length - MIN_NOTE).max(0.0));
            let change = (random.signed() * velocity as f64).round() as i32;
            n.velocity = (n.velocity as i32 + change).clamp(1, 127) as u8;
        }
    });
}

/// The shortest a note gets from the MIDI tools, in beats.
pub const MIN_NOTE: f64 = 1.0 / 64.0;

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

pub fn change_velocities(project: &mut Project, clip: Id, only: &[usize], change: VelocityChange) {
    with_notes(project, clip, only, |_, notes| {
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
pub fn legato_notes(project: &mut Project, clip: Id, only: &[usize]) {
    with_notes(project, clip, only, |length, notes| {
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
pub fn set_note_lengths(project: &mut Project, clip: Id, only: &[usize], length: f64) {
    let length = length.max(MIN_NOTE);
    with_notes(project, clip, only, |_, notes| {
        for n in notes {
            n.length = length;
        }
    });
}

/// Moves notes up or down by `semitones`, keeping the intervals between them: the move stops
/// where the highest or lowest note reaches the end of the MIDI range.
pub fn transpose_notes(project: &mut Project, clip: Id, only: &[usize], semitones: i32) {
    move_notes(project, clip, only, 0.0, semitones);
}

/// Moves notes together by `beats` and `degrees` steps of `scale`, each to the note of the
/// scale that many steps from its own, so they stay in the key. A move that would take a note past
/// the MIDI range keeps every note at its pitch.
pub fn move_notes_in_scale(
    project: &mut Project,
    clip: Id,
    only: &[usize],
    beats: f64,
    degrees: i32,
    scale: &Scale,
) {
    move_notes(project, clip, only, beats, 0);
    let Some(m) = midi_mut(project, clip) else { return };
    let chosen = |i: usize| only.is_empty() || only.contains(&i);
    let moved: Option<Vec<u8>> = m
        .notes
        .iter()
        .enumerate()
        .filter(|(i, _)| chosen(*i))
        .map(|(_, n)| scale.step(n.pitch, degrees))
        .collect();
    let Some(moved) = moved else { return };
    let mut moved = moved.into_iter();
    for (i, n) in m.notes.iter_mut().enumerate() {
        if chosen(i) {
            n.pitch = moved.next().unwrap_or(n.pitch);
        }
    }
}

/// The notes of `clip` that overlap beats `from..to` and lie within pitches `low..=high`, for
/// selecting with a rectangle.
pub fn notes_in(project: &Project, clip: Id, (from, to): (f64, f64), (low, high): (u8, u8)) -> Vec<usize> {
    let Some(m) = midi(project, clip) else {
        return Vec::new();
    };
    m.notes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.start < to && n.end() > from && (low..=high).contains(&n.pitch))
        .map(|(i, _)| i)
        .collect()
}

/// Moves notes together by `beats` and `semitones`. They keep their places relative to each
/// other: the move stops where the earliest note reaches the clip's start or a note the end of
/// the MIDI range. The clip grows to fit notes moved past its end.
pub fn move_notes(project: &mut Project, clip: Id, only: &[usize], beats: f64, semitones: i32) {
    let Some(m) = midi_mut(project, clip) else { return };
    let chosen = |i: usize| only.is_empty() || only.contains(&i);
    let notes: Vec<&Note> = m
        .notes
        .iter()
        .enumerate()
        .filter(|(i, _)| chosen(*i))
        .map(|(_, n)| n)
        .collect();
    let Some(earliest) = notes.iter().map(|n| n.start).reduce(f64::min) else {
        return;
    };
    let low = notes.iter().map(|n| n.pitch as i32).min().unwrap_or(0);
    let high = notes.iter().map(|n| n.pitch as i32).max().unwrap_or(127);
    let beats = beats.max(-earliest);
    let semitones = semitones.clamp(-low, 127 - high);
    for (i, n) in m.notes.iter_mut().enumerate() {
        if chosen(i) {
            n.start = (n.start + beats).max(0.0);
            n.pitch = (n.pitch as i32 + semitones) as u8;
        }
    }
    fit_notes(project, clip);
}

/// Lengthens (or with a negative `by`, shortens) each note by `by` beats, down to the shortest a
/// note gets. The clip grows to fit.
pub fn resize_notes(project: &mut Project, clip: Id, only: &[usize], by: f64) {
    with_notes(project, clip, only, |_, notes| {
        for n in notes {
            n.length = (n.length + by).max(MIN_NOTE);
        }
    });
    fit_notes(project, clip);
}

/// Deletes the notes at the indices in `only`; the indices of the notes after them change.
pub fn delete_notes(project: &mut Project, clip: Id, only: &[usize]) {
    if let Some(m) = midi_mut(project, clip) {
        let mut i = 0;
        m.notes.retain(|_| {
            i += 1;
            !only.contains(&(i - 1))
        });
    }
}

/// How far past the start of a step, in steps, a note may sit early and still count as in it: so a
/// humanized note just before its step, or a swung one up to half a step late, is still in it.
const STEP_SLACK: f64 = 0.25;

/// Which step of a `step`-beat grid a note starting at `start` is in.
pub fn step_of(start: f64, step: f64) -> usize {
    (start / step + STEP_SLACK).floor().max(0.0) as usize
}

/// Where step `cell` of a `step`-beat grid starts: every second step is delayed by `swing`, from
/// 0.5 (straight) to 0.75 (half a step late), as Quantize swings.
pub fn step_start(cell: usize, step: f64, swing: f64) -> f64 {
    let delay = (swing.clamp(0.5, 0.75) * 2.0 - 1.0) * step;
    cell as f64 * step + if cell % 2 == 1 { delay } else { 0.0 }
}

/// The notes of `pitch` in step `cell` of a `step`-beat grid.
pub fn notes_in_step(project: &Project, clip: Id, pitch: u8, step: f64, cell: usize) -> Vec<usize> {
    midi(project, clip).map_or_else(Vec::new, |m| {
        m.notes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.pitch == pitch && step_of(n.start, step) == cell)
            .map(|(i, _)| i)
            .collect()
    })
}

/// Turns step `cell` of `pitch` on with a step-long note of `velocity`, or off when `velocity` is
/// `None` by deleting its notes. Returns whether anything changed; a step already on keeps its
/// note.
pub fn set_step(
    project: &mut Project,
    clip: Id,
    pitch: u8,
    step: f64,
    cell: usize,
    swing: f64,
    velocity: Option<u8>,
) -> bool {
    if step <= 0.0 {
        return false;
    }
    let there = notes_in_step(project, clip, pitch, step, cell);
    match velocity {
        Some(_) if !there.is_empty() => false,
        Some(velocity) => {
            let note = Note {
                pitch,
                velocity: velocity.clamp(1, 127),
                start: step_start(cell, step, swing),
                length: step,
            };
            !paste_notes(project, clip, &[note], 0.0).is_empty()
        }
        None if there.is_empty() => false,
        None => {
            delete_notes(project, clip, &there);
            true
        }
    }
}

/// Sets the velocity of the notes in step `cell` of `pitch`.
pub fn set_step_velocity(project: &mut Project, clip: Id, pitch: u8, step: f64, cell: usize, velocity: u8) {
    let there = notes_in_step(project, clip, pitch, step, cell);
    if !there.is_empty() {
        change_velocities(project, clip, &there, VelocityChange::Set(velocity));
    }
}

/// Moves every note to the start of its step of a `step`-beat grid, swung by `swing`. Lengths
/// stay as they are.
pub fn swing_steps(project: &mut Project, clip: Id, step: f64, swing: f64) {
    if step <= 0.0 {
        return;
    }
    with_notes(project, clip, &[], |_, notes| {
        for n in notes {
            n.start = step_start(step_of(n.start, step), step, swing);
        }
    });
}

/// Copies of the notes at the indices in `only`, in time order and moved so the earliest starts
/// at beat 0, ready for [`paste_notes`].
pub fn copy_notes(project: &Project, clip: Id, only: &[usize]) -> Vec<Note> {
    let Some(m) = midi(project, clip) else {
        return Vec::new();
    };
    let mut notes: Vec<Note> = only.iter().filter_map(|&i| m.notes.get(i).copied()).collect();
    notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    let earliest = notes.first().map_or(0.0, |n| n.start);
    for n in &mut notes {
        n.start -= earliest;
    }
    notes
}

/// Adds copied notes to `clip`, the earliest at beat `at` of the clip, and returns their indices.
/// The clip grows to fit them.
pub fn paste_notes(project: &mut Project, clip: Id, notes: &[Note], at: f64) -> Vec<usize> {
    let Some(m) = midi_mut(project, clip) else {
        return Vec::new();
    };
    let first = m.notes.len();
    m.notes.extend(notes.iter().map(|n| Note {
        start: n.start + at.max(0.0),
        ..*n
    }));
    let last = m.notes.len();
    fit_notes(project, clip);
    (first..last).collect()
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

/// Deletes `track`, and a folder's tracks with it. Compressors that listened to them listen to
/// their own input again.
pub fn delete_track(project: &mut Project, track: Id) {
    let members: Vec<Id> = project.folder_tracks(track).map(|t| t.id).collect();
    for member in members {
        delete_track(project, member);
    }
    project.tracks.retain(|t| t.id != track);
    let effects = project
        .tracks
        .iter_mut()
        .flat_map(|t| &mut t.effects)
        .chain(project.buses.iter_mut().flat_map(|b| &mut b.effects))
        .chain(&mut project.master.effects);
    for e in effects {
        if let EffectKind::Compressor { sidechain, .. } | EffectKind::Multiband { sidechain, .. } =
            &mut e.kind
        {
            if *sidechain == Some(track) {
                *sidechain = None;
            }
        }
    }
}

/// Copies `track` with its clips, effects, sends and instrument to just below it, sharing the
/// source audio; a folder with its tracks, below them. Returns the copy.
pub fn duplicate_track(project: &mut Project, track: Id) -> Option<Id> {
    let (i, end) = track_block(project, track)?;
    let mut copies: Vec<Track> = project.tracks[i..end].to_vec();
    let folder = project.alloc_id();
    for (k, copy) in copies.iter_mut().enumerate() {
        copy.id = if k == 0 { folder } else { project.alloc_id() };
        if k > 0 {
            copy.parent = Some(folder);
        }
        copy.solo = false;
        copy.armed = false;
        for clip in &mut copy.clips {
            clip.id = project.alloc_id();
        }
    }
    copies[0].name = format!("{} copy", copies[0].name);
    project.tracks.splice(end..end, copies);
    Some(folder)
}

/// Where `track` and, for a folder, the tracks in it are in the list: the first index and the one
/// after the last.
fn track_block(project: &Project, track: Id) -> Option<(usize, usize)> {
    let i = project.tracks.iter().position(|t| t.id == track)?;
    let end = i
        + 1
        + project.tracks[i + 1..]
            .iter()
            .take_while(|t| t.parent == Some(track))
            .count();
    Some((i, end))
}

/// Puts `track` into `folder`, as its last track, or into a new folder just above it when that is
/// none. A folder can't go into a folder. Returns the folder.
pub fn move_to_folder(project: &mut Project, track: Id, folder: Option<Id>) -> Option<Id> {
    let t = project.track(track)?;
    if t.kind == TrackKind::Folder || folder == Some(track) {
        return None;
    }
    let color = t.color;
    let folder = match folder {
        Some(f) => {
            (project.track(f)?.kind == TrackKind::Folder).then_some(())?;
            f
        }
        None => {
            let f = project.add_track(TrackKind::Folder);
            let mut new = project.tracks.pop().expect("just added");
            new.color = color;
            let i = project.tracks.iter().position(|t| t.id == track)?;
            // Above the track, outside any folder it was in.
            let i = match project.tracks[i].parent {
                Some(p) => project.tracks.iter().position(|t| t.id == p).unwrap_or(i),
                None => i,
            };
            project.tracks.insert(i, new);
            f
        }
    };
    let i = project.tracks.iter().position(|t| t.id == track)?;
    let mut moved = project.tracks.remove(i);
    moved.parent = Some(folder);
    let (_, end) = track_block(project, folder)?;
    project.tracks.insert(end, moved);
    Some(folder)
}

/// Takes `track` out of its folder, to just below the folder's tracks.
pub fn remove_from_folder(project: &mut Project, track: Id) {
    let Some(folder) = project.track(track).and_then(|t| t.parent) else {
        return;
    };
    let Some(i) = project.tracks.iter().position(|t| t.id == track) else {
        return;
    };
    let mut moved = project.tracks.remove(i);
    moved.parent = None;
    let end = track_block(project, folder).map_or(project.tracks.len(), |(_, end)| end);
    project.tracks.insert(end, moved);
}

/// Takes the tracks out of folder `folder` where they are, and deletes the folder.
pub fn ungroup_folder(project: &mut Project, folder: Id) {
    if project.track(folder).is_none_or(|f| f.kind != TrackKind::Folder) {
        return;
    }
    for t in &mut project.tracks {
        if t.parent == Some(folder) {
            t.parent = None;
        }
    }
    delete_track(project, folder);
}

/// Sets `track`'s height on the timeline, as a multiple of the usual height.
pub fn set_track_height(project: &mut Project, track: Id, height: f32) {
    if let Some(t) = project.track_mut(track) {
        t.height = height.clamp(Track::MIN_HEIGHT, Track::MAX_HEIGHT);
    }
}

/// Moves `track` one place up (`-1`) or down (`1`): a track in a folder among the folder's
/// tracks, and a folder with its tracks past the track or folder beside it.
pub fn move_track(project: &mut Project, track: Id, by: isize) {
    let Some(i) = project.tracks.iter().position(|t| t.id == track) else {
        return;
    };
    if let Some(parent) = project.tracks[i].parent {
        let j = i as isize + by;
        if j >= 0
            && project
                .tracks
                .get(j as usize)
                .is_some_and(|t| t.parent == Some(parent))
        {
            project.tracks.swap(i, j as usize);
        }
        return;
    }
    let Some((from, to)) = track_block(project, track) else {
        return;
    };
    // The block beside it: a track on its own, or a folder with its tracks.
    let beside = if by < 0 {
        let Some(before) = from.checked_sub(1) else { return };
        let top = project.tracks[before].parent.unwrap_or(project.tracks[before].id);
        track_block(project, top)
    } else {
        project.tracks.get(to).and_then(|t| track_block(project, t.id))
    };
    let Some((a, b)) = beside else { return };
    let moved: Vec<Track> = project.tracks.drain(from..to).collect();
    let at = if by < 0 { a } else { b - moved.len() };
    project.tracks.splice(at..at, moved);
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

/// The beat where the tempo in force at `beat` began: the last change at or before it, or 0.
pub fn tempo_segment(project: &Project, beat: f64) -> f64 {
    project
        .tempo_changes
        .iter()
        .take_while(|c| c.beat <= beat + 1e-9)
        .last()
        .map_or(0.0, |c| c.beat)
}

/// Moves tempo change `index` to `beat`, kept between the changes either side of it and after
/// the start.
pub fn move_tempo_change(project: &mut Project, index: usize, beat: f64) {
    const GAP: f64 = 1.0 / 64.0;
    let changes = &mut project.tempo_changes;
    let earliest = index.checked_sub(1).map_or(0.0, |i| changes[i].beat) + GAP;
    let latest = changes.get(index + 1).map_or(f64::INFINITY, |c| c.beat - GAP);
    if let Some(c) = changes.get_mut(index) {
        c.beat = beat.clamp(earliest, latest.max(earliest));
    }
}

/// Deletes the tempo change on `beat`, so the tempo before it carries on.
pub fn delete_tempo_change(project: &mut Project, beat: f64) {
    project.tempo_changes.retain(|c| (c.beat - beat).abs() > 1e-9);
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
    let bar = project.beats_per_bar_at(start) as f64;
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
        .chain(project.tracks.iter().filter_map(|t| t.frozen).map(|f| f.source))
        .collect();
    project.sources.retain(|id, _| used.contains(id));
}

#[cfg(test)]
mod tests {
    use audio3ditor_types::Frozen;

    use audio3ditor_types::{Automatable, TempoChange};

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
    fn inserts_and_deletes_time() {
        use audio3ditor_types::LoopRegion;
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Instrument);
        let note = |start| Note {
            pitch: 60,
            velocity: 90,
            start,
            length: 0.5,
        };
        // Beats 0–4 with notes at 1 and 3, and beats 8–10.
        let a = add_midi_clip(&mut p, t, 0.0, 4.0, vec![note(1.0), note(3.0)]).unwrap();
        let b = add_midi_clip(&mut p, t, 8.0, 2.0, Vec::new()).unwrap();
        p.looping = LoopRegion {
            enabled: true,
            start: 0.0,
            end: 8.0,
        };
        let layout = |p: &Project| -> Vec<(f64, f64, usize)> {
            let mut v: Vec<_> = p.tracks[0]
                .clips
                .iter()
                .map(|c| match &c.kind {
                    ClipKind::Midi(m) => (c.start, m.length, m.notes.len()),
                    ClipKind::Audio(_) => unreachable!(),
                })
                .collect();
            v.sort_by(|x, y| x.0.total_cmp(&y.0));
            v
        };

        // Two bars at beat 2 split the first clip and push everything after along.
        insert_time(&mut p, 2.0, 8.0);
        assert_eq!(layout(&p), vec![(0.0, 2.0, 1), (10.0, 2.0, 1), (16.0, 2.0, 0)]);
        assert_eq!((p.looping.start, p.looping.end), (0.0, 16.0));
        assert_eq!(p.clip(a).unwrap().start, 0.0);
        assert_eq!(p.clip(b).unwrap().start, 16.0);

        // Deleting the inserted time closes the gap again.
        delete_time(&mut p, 2.0, 10.0);
        assert_eq!(layout(&p), vec![(0.0, 2.0, 1), (2.0, 2.0, 1), (8.0, 2.0, 0)]);
        assert_eq!((p.looping.start, p.looping.end), (0.0, 8.0));

        // Deleting across clips cuts them at the edges and drops what lay inside.
        delete_time(&mut p, 1.5, 8.5);
        assert_eq!(layout(&p), vec![(0.0, 1.5, 1), (1.5, 1.5, 0)]);
        assert_eq!(
            (p.looping.start, p.looping.end, p.looping.enabled),
            (0.0, 1.5, true)
        );
        delete_time(&mut p, 0.0, 4.0);
        assert!(p.tracks[0].clips.is_empty());
        assert!(!p.looping.enabled, "nothing is left of the loop");
    }

    #[test]
    fn frozen_renders_follow_time_edits_or_unfreeze() {
        let mut p = Project::default();
        let a = p.add_track(TrackKind::Instrument);
        let b = p.add_track(TrackKind::Instrument);
        let src = add_source(
            &mut p,
            "render",
            AudioData {
                sample_rate: 1000,
                channels: vec![vec![0.1; 2000]],
            },
        );
        // Two seconds at 120 BPM: 4 beats.
        p.track_mut(a).unwrap().frozen = Some(Frozen {
            source: src,
            start: 8.0,
        });
        p.track_mut(b).unwrap().frozen = Some(Frozen {
            source: src,
            start: 2.0,
        });
        insert_time(&mut p, 4.0, 4.0);
        assert_eq!(
            p.track(a).unwrap().frozen.unwrap().start,
            12.0,
            "after the edit: moves"
        );
        assert!(p.track(b).unwrap().frozen.is_none(), "cut through: unfrozen");
        delete_time(&mut p, 0.0, 2.0);
        assert_eq!(p.track(a).unwrap().frozen.unwrap().start, 10.0);
        // The render is kept when saving only while a track is frozen with it.
        prune_sources(&mut p);
        assert!(p.sources.contains_key(&src));
        p.track_mut(a).unwrap().frozen = None;
        prune_sources(&mut p);
        assert!(p.sources.is_empty());
    }

    #[test]
    fn markers_follow_inserted_and_deleted_time() {
        let mut p = Project::default();
        let beats = |p: &Project| p.markers.iter().map(|m| m.beat).collect::<Vec<_>>();
        let [a, b, c, d, e] = [0.0, 4.0, 6.0, 8.0, 20.0].map(|beat| add_marker(&mut p, beat));

        // Markers at or after the insertion point move later; earlier ones stay.
        insert_time(&mut p, 4.0, 4.0);
        assert_eq!(beats(&p), vec![0.0, 8.0, 10.0, 12.0, 24.0]);
        // Inserting at 0 moves every marker.
        insert_time(&mut p, 0.0, 2.0);
        assert_eq!(beats(&p), vec![2.0, 10.0, 12.0, 14.0, 26.0]);
        delete_time(&mut p, 0.0, 2.0);
        assert_eq!(beats(&p), vec![0.0, 8.0, 10.0, 12.0, 24.0]);

        // A marker inside the deleted span goes, one at its end moves onto the start, where the
        // marker already there is kept, and later ones move earlier.
        delete_time(&mut p, 8.0, 12.0);
        assert_eq!(beats(&p), vec![0.0, 8.0, 20.0]);
        let ids: Vec<Id> = p.markers.iter().map(|m| m.id).collect();
        assert_eq!(ids, vec![a, b, e]);
        assert!(!ids.contains(&c) && !ids.contains(&d));
    }

    #[test]
    fn snaps_to_clip_edges_markers_and_the_loop() {
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Instrument);
        let a = add_midi_clip(&mut p, t, 0.0, 4.0, Vec::new()).unwrap();
        let b = add_midi_clip(&mut p, t, 8.0, 2.0, Vec::new()).unwrap();
        add_marker(&mut p, 13.0);
        p.looping.start = 16.0;
        p.looping.end = 16.0;
        let mut targets = snap_targets(&p, &[b]);
        targets.sort_by(f64::total_cmp);
        // The moving clip's own edges and an empty loop region aren't targets.
        assert_eq!(targets, vec![0.0, 4.0, 13.0]);
        p.looping.end = 20.0;
        assert_eq!(snap_targets(&p, &[a, b]), vec![13.0, 16.0, 20.0]);

        // A clip from 4.2 to 6.2: its start is 0.2 from 4, within reach; its end is far from all.
        let targets = snap_targets(&p, &[b]);
        assert_eq!(
            snap_to_targets(&[4.2, 6.2], &targets, 0.25),
            Some((4.0 - 4.2, 4.0))
        );
        // The nearer of two edges wins: the end at 12.9 is 0.1 from the marker at 13.
        assert_eq!(
            snap_to_targets(&[10.9, 12.9], &targets, 0.25),
            Some((13.0 - 12.9, 13.0))
        );
        assert_eq!(snap_to_targets(&[6.0, 8.0], &targets, 0.25), None);

        assert_eq!(clips_span(&p, &[a, b]), Some((0.0, 10.0)));
        assert_eq!(clips_span(&p, &[]), None);
    }

    #[test]
    fn deleting_a_track_unhooks_compressors_listening_to_it() {
        let mut p = Project::default();
        let kick = p.add_track(TrackKind::Audio);
        let bass = p.add_track(TrackKind::Audio);
        let mut kind = EffectKind::defaults()[1].clone();
        if let EffectKind::Compressor { sidechain, .. } = &mut kind {
            *sidechain = Some(kick);
        }
        let fx = audio3ditor_types::Effect { enabled: true, kind };
        p.track_mut(bass).unwrap().effects.push(fx.clone());
        p.master.effects.push(fx);
        delete_track(&mut p, kick);
        assert_eq!(p.track(bass).unwrap().effects[0].kind.sidechain(), None);
        assert_eq!(p.master.effects[0].kind.sidechain(), None);
    }

    #[test]
    fn folders_group_tracks_and_move_with_them() {
        let mut p = Project::default();
        let a = p.add_track(TrackKind::Audio);
        let b = p.add_track(TrackKind::Instrument);
        let c = p.add_track(TrackKind::Audio);
        let order = |p: &Project| p.tracks.iter().map(|t| t.id).collect::<Vec<Id>>();

        // A new folder goes above the track, and the next track joins it at its end.
        let f = move_to_folder(&mut p, b, None).unwrap();
        assert_eq!(order(&p), vec![a, f, b, c]);
        assert_eq!(
            p.track(f).unwrap().name,
            "Folder 1",
            "folders are counted among themselves"
        );
        assert_eq!(p.track(f).unwrap().kind, TrackKind::Folder);
        assert_eq!(move_to_folder(&mut p, a, Some(f)), Some(f));
        assert_eq!(order(&p), vec![f, b, a, c]);
        assert_eq!(
            move_to_folder(&mut p, f, Some(f)),
            None,
            "a folder can't go in a folder"
        );
        assert_eq!(move_to_folder(&mut p, c, Some(a)), None, "only into a folder");
        let s = add_source(&mut p, "x", AudioData::default());
        assert!(
            add_audio_clip(&mut p, f, s, 0.0).is_none(),
            "a folder has no clips"
        );

        // Tracks move within their folder; the folder moves as a whole.
        move_track(&mut p, b, -1);
        assert_eq!(order(&p), vec![f, b, a, c], "not out of the top of its folder");
        move_track(&mut p, b, 1);
        assert_eq!(order(&p), vec![f, a, b, c]);
        move_track(&mut p, f, 1);
        assert_eq!(order(&p), vec![c, f, a, b], "past the track below");
        move_track(&mut p, c, 1);
        assert_eq!(order(&p), vec![f, a, b, c], "a track moves past a whole folder");

        // A copy of the folder copies its tracks, below them.
        let copy = duplicate_track(&mut p, f).unwrap();
        assert_eq!(p.tracks.len(), 7);
        assert_eq!(p.tracks[3].id, copy);
        assert_eq!(p.folder_tracks(copy).count(), 2);
        assert!(p.tracks[4..6].iter().all(|t| t.parent == Some(copy)));
        assert_eq!(p.tracks[6].id, c);

        // Out of a folder, a track goes below it.
        remove_from_folder(&mut p, a);
        assert_eq!(order(&p)[..3], [f, b, a]);
        assert_eq!(p.track(a).unwrap().parent, None);

        // Ungrouping keeps the tracks; deleting the folder deletes them.
        ungroup_folder(&mut p, copy);
        assert_eq!(p.tracks.len(), 6);
        assert!(p.tracks.iter().all(|t| t.parent != Some(copy)));
        delete_track(&mut p, f);
        assert!(p.track(b).is_none(), "its tracks go with it");
        assert_eq!(p.tracks.len(), 4);
    }

    #[test]
    fn duplicates_tracks() {
        let mut p = Project::default();
        let a = p.add_track(TrackKind::Audio);
        let b = p.add_track(TrackKind::Audio);
        let s = add_source(
            &mut p,
            "tone",
            AudioData {
                sample_rate: 100,
                channels: vec![vec![0.5; 100]],
            },
        );
        let clip = add_audio_clip(&mut p, a, s, 2.0).unwrap();
        p.track_mut(a).unwrap().solo = true;
        let copy = duplicate_track(&mut p, a).unwrap();
        let ids: Vec<Id> = p.tracks.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![a, copy, b], "the copy goes just below");
        let t = p.track(copy).unwrap();
        assert_eq!(t.name, "Audio 1 copy");
        assert!(!t.solo);
        assert_eq!(t.clips.len(), 1);
        assert_ne!(t.clips[0].id, clip, "the clips get new ids");
        assert_eq!(t.clips[0].start, 2.0);
        assert_eq!(p.sources.len(), 1, "the audio is shared");
        assert_eq!(duplicate_track(&mut p, 999), None);

        set_track_height(&mut p, copy, 10.0);
        assert_eq!(p.track(copy).unwrap().height, Track::MAX_HEIGHT);
    }

    #[test]
    fn steps_turn_on_and_off_and_swing() {
        let (mut p, c) = midi_project(vec![n(36, 0.98, 0.5, 90)]);
        // The early kick counts as step 4 of a 1/16 grid.
        assert_eq!(step_of(0.98, 0.25), 4);
        assert_eq!(notes_in_step(&p, c, 36, 0.25, 4), vec![0]);
        assert!(!set_step(&mut p, c, 36, 0.25, 4, 0.5, Some(100)), "already on");
        assert!(set_step(&mut p, c, 36, 0.25, 0, 0.5, Some(100)));
        assert!(set_step(&mut p, c, 38, 0.25, 3, 0.75, Some(80)));
        let notes = notes_of(&p, c);
        assert_eq!(notes[1], n(36, 0.0, 0.25, 100));
        // A swung odd step sits half a step late, and is still that step.
        assert_eq!(notes[2], n(38, 0.875, 0.25, 80));
        assert_eq!(notes_in_step(&p, c, 38, 0.25, 3), vec![2]);

        set_step_velocity(&mut p, c, 38, 0.25, 3, 30);
        assert_eq!(notes_of(&p, c)[2].velocity, 30);

        swing_steps(&mut p, c, 0.25, 0.5);
        let starts: Vec<f64> = notes_of(&p, c).iter().map(|n| n.start).collect();
        assert_eq!(starts, vec![1.0, 0.0, 0.75]);
        assert_eq!(notes_of(&p, c)[0].length, 0.5, "lengths stay");

        assert!(set_step(&mut p, c, 36, 0.25, 4, 0.5, None));
        assert!(!set_step(&mut p, c, 36, 0.25, 4, 0.5, None), "already off");
        assert_eq!(notes_of(&p, c).len(), 2);
        // A step past the end grows the clip to whole bars.
        assert!(set_step(&mut p, c, 36, 0.25, 40, 0.5, Some(100)));
        match &p.clip(c).unwrap().kind {
            ClipKind::Midi(m) => assert_eq!(m.length, 12.0),
            ClipKind::Audio(_) => unreachable!(),
        }
    }

    fn points(p: &Project, t: Id, param: AutomationParam) -> Vec<(f64, f32)> {
        p.track(t)
            .and_then(|t| t.lane(param))
            .map_or_else(Vec::new, |l| l.points.iter().map(|p| (p.beat, p.value)).collect())
    }

    #[test]
    fn edits_automation_points() {
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Audio);
        use AutomationParam::{Pan, Volume};
        assert_eq!(
            add_automation_point(&mut p, Strip::Track(t), Volume, 4.0, -6.0),
            Some(0)
        );
        assert_eq!(
            add_automation_point(&mut p, Strip::Track(t), Volume, 2.0, 99.0),
            Some(0),
            "in time order"
        );
        assert_eq!(
            add_automation_point(&mut p, Strip::Track(t), Volume, 8.0, -100.0),
            Some(2)
        );
        assert_eq!(
            points(&p, t, Volume),
            vec![(2.0, 6.0), (4.0, -6.0), (8.0, -60.0)],
            "clamped"
        );
        assert!(!p.track(t).unwrap().lane(Volume).unwrap().shown, "made closed");

        // A point stays between its neighbours.
        move_automation_point(&mut p, Strip::Track(t), Volume, 1, 20.0, -3.0);
        assert_eq!(points(&p, t, Volume)[1], (8.0, -3.0));
        move_automation_point(&mut p, Strip::Track(t), Volume, 0, -5.0, 0.0);
        assert_eq!(points(&p, t, Volume)[0], (0.0, 0.0));
        delete_automation_point(&mut p, Strip::Track(t), Volume, 2);
        assert_eq!(points(&p, t, Volume), vec![(0.0, 0.0), (8.0, -3.0)]);

        show_automation(&mut p, Strip::Track(t), Pan, true);
        assert!(p.track(t).unwrap().lane(Pan).unwrap().shown);
        assert!(!p.track(t).unwrap().is_automated(Pan));
        clear_automation(&mut p, Strip::Track(t), Volume);
        assert!(!p.track(t).unwrap().is_automated(Volume));
        assert_eq!(
            add_automation_point(&mut p, Strip::Track(999), Volume, 0.0, 0.0),
            None
        );

        // An effect's setting is kept in its range; one the chain doesn't have gets no lane.
        let gain = AutomationParam::Effect { slot: 0, param: 0 };
        assert_eq!(
            add_automation_point(&mut p, Strip::Track(t), gain, 0.0, 1.0),
            None
        );
        let limiter = EffectKind::defaults()
            .into_iter()
            .find(|k| k.name() == "Limiter")
            .unwrap();
        p.track_mut(t).unwrap().effects.push(audio3ditor_types::Effect {
            enabled: true,
            kind: limiter,
        });
        assert_eq!(
            add_automation_point(&mut p, Strip::Track(t), gain, 1.0, 99.0),
            Some(0)
        );
        assert_eq!(points(&p, t, gain), vec![(1.0, 24.0)]);
        assert!(p.track(t).unwrap().automates_effects());
    }

    #[test]
    fn automation_follows_inserted_and_deleted_time() {
        use AutomationParam::Volume;
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Audio);
        for (beat, value) in [(0.0, 0.0), (8.0, -16.0)] {
            add_automation_point(&mut p, Strip::Track(t), Volume, beat, value);
        }
        // The value where the gap opens is held across it.
        insert_time(&mut p, 4.0, 4.0);
        assert_eq!(
            points(&p, t, Volume),
            vec![(0.0, 0.0), (4.0, -8.0), (8.0, -8.0), (12.0, -16.0)]
        );
        // Deleting the gap again joins the edges at its start.
        delete_time(&mut p, 4.0, 8.0);
        assert_eq!(
            points(&p, t, Volume),
            vec![(0.0, 0.0), (4.0, -8.0), (4.0, -8.0), (8.0, -16.0)]
        );
        // A span after the last point changes nothing.
        delete_time(&mut p, 10.0, 12.0);
        assert_eq!(points(&p, t, Volume).len(), 4);
    }

    #[test]
    fn buses_and_the_master_have_lanes_of_their_own() {
        use AutomationParam::{Pan, Volume};
        let mut p = Project::default();
        let bus = p.add_bus("Echo", Vec::new());
        assert_eq!(
            add_automation_point(&mut p, Strip::Bus(bus), Pan, 2.0, -5.0),
            Some(0)
        );
        assert_eq!(
            add_automation_point(&mut p, Strip::Master, Volume, 4.0, -3.0),
            Some(0)
        );
        assert_eq!(
            add_automation_point(&mut p, Strip::Master, Pan, 0.0, 0.0),
            None,
            "the master has no pan"
        );
        assert_eq!(
            add_automation_point(&mut p, Strip::Bus(999), Volume, 0.0, 0.0),
            None
        );
        let lane = |p: &Project, s: Strip, param| {
            p.strip(s)
                .unwrap()
                .lane(param)
                .unwrap()
                .points
                .iter()
                .map(|x| (x.beat, x.value))
                .collect::<Vec<_>>()
        };
        assert_eq!(lane(&p, Strip::Bus(bus), Pan), vec![(2.0, -1.0)], "clamped");
        // Their points follow inserted time like the tracks'.
        insert_time(&mut p, 0.0, 4.0);
        assert_eq!(lane(&p, Strip::Bus(bus), Pan), vec![(6.0, -1.0)]);
        assert_eq!(lane(&p, Strip::Master, Volume), vec![(8.0, -3.0)]);

        // A mastering chain replaces the master's effects, and the old effects' lanes go.
        p.master.effects.push(audio3ditor_types::Effect {
            enabled: true,
            kind: EffectKind::StereoWidth { width: 1.0 },
        });
        let width = AutomationParam::Effect { slot: 0, param: 0 };
        add_automation_point(&mut p, Strip::Master, width, 0.0, 0.5).unwrap();
        crate::mixing::apply_mastering(&mut p, crate::mixing::MasteringPreset::ALL[0]);
        assert!(p.master.lane(width).is_none());
        assert!(p.master.is_automated(Volume));

        // Older projects without these lanes still load, and empty lanes aren't written.
        let mut q = Project::default();
        q.add_bus("Echo", Vec::new());
        let json = serde_json::to_string(&q).unwrap();
        assert!(!json.contains("automation"), "{json}");
        let back: Project = serde_json::from_str(&json).unwrap();
        assert!(back.buses[0].automation.is_empty() && back.master.automation.is_empty());
    }

    #[test]
    fn splits_trims_and_stretches_stretched_clips() {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Audio);
        let source = add_source(
            &mut p,
            "loop",
            AudioData {
                sample_rate: 1000,
                channels: vec![vec![0.1; 4000]],
            },
        );
        // Two seconds of the source at half speed: 4 s, 8 beats at 120 BPM.
        let clip = add_audio_clip(&mut p, track, source, 0.0).unwrap();
        trim_end(&mut p, clip, 4.0);
        stretch_end(&mut p, clip, 8.0);
        assert_eq!((audio(&p, clip).length, audio(&p, clip).stretch), (2.0, 2.0));
        assert_eq!(p.clip_end(p.clip(clip).unwrap()), 8.0);
        // Halfway on the timeline is a second into the source.
        let right = split_clip(&mut p, clip, 4.0).unwrap();
        assert_eq!((audio(&p, clip).length, audio(&p, right).offset), (1.0, 1.0));
        assert_eq!(audio(&p, right).stretch, 2.0);
        // Trimming moves the edge by beats on the timeline, so by half as much of the source.
        trim_end(&mut p, right, 6.0);
        assert_eq!(audio(&p, right).length, 0.5);
        trim_start(&mut p, right, 5.0);
        assert_eq!((audio(&p, right).offset, audio(&p, right).length), (1.25, 0.25));
        // The source runs out 2.75 s after where the clip starts in it.
        trim_end(&mut p, right, 20.0);
        assert_eq!(audio(&p, right).length, 2.75);

        // Following the tempo of a 100 BPM loop, then letting go keeps how it sounds.
        follow_tempo(&mut p, clip, Some(100.0));
        assert_eq!(audio(&p, clip).source_bpm, Some(100.0));
        follow_tempo(&mut p, clip, None);
        let a = audio(&p, clip);
        assert_eq!(a.source_bpm, None);
        assert!((a.stretch - 100.0 / 120.0).abs() < 1e-12);
        // Stretching by dragging lets go of the tempo too.
        follow_tempo(&mut p, clip, Some(100.0));
        stretch_end(&mut p, clip, 4.0);
        assert_eq!((audio(&p, clip).source_bpm, audio(&p, clip).stretch), (None, 2.0));
    }

    #[test]
    fn moves_notes_by_steps_of_a_scale() {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Instrument);
        let note = |pitch| Note {
            pitch,
            velocity: 100,
            start: 0.0,
            length: 1.0,
        };
        // C, E, G, then F♯ outside C major.
        let clip = add_midi_clip(
            &mut p,
            track,
            0.0,
            4.0,
            vec![note(60), note(64), note(67), note(66)],
        )
        .unwrap();
        let c = Scale {
            root: 0,
            mode: audio3ditor_types::ScaleMode::Major,
        };
        let pitches = |p: &Project| {
            midi(p, clip)
                .unwrap()
                .notes
                .iter()
                .map(|n| n.pitch)
                .collect::<Vec<_>>()
        };
        move_notes_in_scale(&mut p, clip, &[0, 1, 2], 1.0, 1, &c);
        assert_eq!(pitches(&p), [62, 65, 69, 66], "D minor, a step up in the key");
        assert_eq!(midi(&p, clip).unwrap().notes[0].start, 1.0);
        move_notes_in_scale(&mut p, clip, &[3], 0.0, -1, &c);
        assert_eq!(pitches(&p)[3], 64, "from F, its nearest, down to E");
        // Past the top of the range, nothing moves in pitch.
        move_notes_in_scale(&mut p, clip, &[], 0.0, 60, &c);
        assert_eq!(pitches(&p), [62, 65, 69, 64]);
    }

    #[test]
    fn loops_unrolls_splits_and_trims_repeating_clips() {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Instrument);
        let note = |start| Note {
            pitch: 60,
            velocity: 100,
            start,
            length: 0.5,
        };
        let clip = add_midi_clip(&mut p, track, 4.0, 4.0, vec![note(0.0), note(3.0)]).unwrap();
        let repeat = |p: &Project, id| p.clip(id).unwrap().repeat();
        loop_to(&mut p, clip, 14.0);
        assert_eq!(repeat(&p, clip), 2.5);
        assert_eq!(p.clip_end(p.clip(clip).unwrap()), 14.0);
        loop_to(&mut p, clip, 5.0);
        assert_eq!(repeat(&p, clip), 1.0, "once at least");
        // The right edge of a repeating clip loops it; inside its content, trims it.
        loop_to(&mut p, clip, 16.0);
        trim_end(&mut p, clip, 18.0);
        assert_eq!(repeat(&p, clip), 3.5);
        trim_end(&mut p, clip, 7.0);
        assert_eq!((repeat(&p, clip), midi(&p, clip).unwrap().length), (1.0, 3.0));
        trim_end(&mut p, clip, 8.0);

        // Splitting in the third time through unrolls it first.
        loop_to(&mut p, clip, 18.0);
        let right = split_clip(&mut p, clip, 13.0).unwrap();
        let starts: Vec<(f64, f64)> = p.tracks[0]
            .clips
            .iter()
            .map(|c| (c.start, p.clip_end(c)))
            .collect();
        assert_eq!(
            starts,
            [(4.0, 8.0), (8.0, 12.0), (12.0, 13.0), (13.0, 16.0), (16.0, 18.0)]
        );
        assert_eq!(p.clip(right).unwrap().start, 13.0);
        assert!(p.tracks[0].clips.iter().all(|c| c.repeat() == 1.0));
        // The last copy is half the content, trimmed as a clip is: its note at beat 3 is kept
        // but past its end, so it isn't heard.
        let last = p.tracks[0].clips.last().unwrap();
        let ClipKind::Midi(m) = &last.kind else {
            unreachable!()
        };
        assert_eq!((m.length, m.notes.len()), (2.0, 2));
        // On a seam, the next piece is the right-hand clip.
        let mut q = Project::default();
        let track = q.add_track(TrackKind::Instrument);
        let clip = add_midi_clip(&mut q, track, 0.0, 4.0, Vec::new()).unwrap();
        loop_to(&mut q, clip, 12.0);
        let right = split_clip(&mut q, clip, 4.0).unwrap();
        assert_eq!((q.clip(right).unwrap().start, q.tracks[0].clips.len()), (4.0, 3));
    }

    #[test]
    fn edits_gain_envelopes_and_mirrors_them_in_reverse() {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Audio);
        let source = add_source(
            &mut p,
            "s",
            AudioData {
                sample_rate: 1000,
                channels: vec![vec![0.1; 4000]],
            },
        );
        let clip = add_audio_clip(&mut p, track, source, 0.0).unwrap();
        let points = |p: &Project| {
            audio(p, clip)
                .envelope
                .iter()
                .map(|g| (g.at, g.db))
                .collect::<Vec<_>>()
        };
        assert_eq!(add_gain_point(&mut p, clip, 3.0, -6.0), Some(0));
        assert_eq!(add_gain_point(&mut p, clip, 1.0, 0.0), Some(0), "in order");
        assert_eq!(add_gain_point(&mut p, clip, 2.0, -99.0), Some(1));
        assert_eq!(points(&p), [(1.0, 0.0), (2.0, GainPoint::MIN_DB), (3.0, -6.0)]);
        move_gain_point(&mut p, clip, 1, 5.0, 3.0);
        assert_eq!(points(&p)[1], (3.0, 3.0), "not past the next point");
        remove_gain_point(&mut p, clip, 0);
        assert_eq!(points(&p).len(), 2);
        // Trimmed by two beats, a second, the clip plays 1..4 s of the source; reversed, 3 s of
        // it is 1 s from the start of the reversed source.
        trim_start(&mut p, clip, 2.0);
        reverse_clip(&mut p, clip);
        assert_eq!(points(&p), [(1.0, -6.0), (1.0, 3.0)]);
    }

    #[test]
    fn records_and_splits_the_controllers_played() {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Instrument);
        // 120 BPM: two beats a second. The pedal goes down at beat 2 and up at beat 6.
        let mut rec = RecordedNotes::new(0.0, f64::INFINITY);
        rec.key(60, 100, 1.0);
        rec.control(Controller::Sustain, 1.0, 1.0);
        rec.key(60, 0, 1.5);
        rec.control(Controller::PitchBend, 0.5, 2.0);
        rec.control(Controller::Sustain, 0.0, 3.0);
        let clip = rec.finish(&mut p, track, 3.5).unwrap();
        let ClipKind::Midi(m) = &p.clip(clip).unwrap().kind else {
            panic!()
        };
        let point = |at, value| ControlPoint { at, value };
        assert_eq!(m.controls.sustain, [point(2.0, 1.0), point(6.0, 0.0)]);
        assert_eq!(m.controls.pitch_bend, [point(4.0, 0.5)]);
        // The key let go at beat 3 is held by the pedal to beat 6.
        assert_eq!(m.controls.released(3.0), Some(6.0));
        assert_eq!(m.controls.released(7.0), Some(7.0));

        // Split at beat 5: the right-hand clip starts with the pedal still down.
        let right = split_clip(&mut p, clip, 5.0).unwrap();
        let ClipKind::Midi(r) = &p.clip(right).unwrap().kind else {
            panic!()
        };
        assert_eq!(r.controls.sustain, [point(0.0, 1.0), point(1.0, 0.0)]);
        assert_eq!(r.controls.pitch_bend, [point(0.0, 0.5)]);
        let ClipKind::Midi(l) = &p.clip(clip).unwrap().kind else {
            panic!()
        };
        assert_eq!(l.controls.sustain, [point(2.0, 1.0)]);

        // Points drawn in the lane stay in order, within the clip and its controller's range.
        assert_eq!(
            add_control_point(&mut p, right, Controller::Modulation, 2.0, 2.0),
            Some(0)
        );
        assert_eq!(
            add_control_point(&mut p, right, Controller::Modulation, 1.0, 0.25),
            Some(0)
        );
        move_control_point(&mut p, right, Controller::Modulation, 0, 9.0, -1.0);
        remove_control_point(&mut p, right, Controller::Modulation, 1);
        let ClipKind::Midi(r) = &p.clip(right).unwrap().kind else {
            panic!()
        };
        assert_eq!(r.controls.modulation, [point(2.0, 0.0)]);
    }

    #[test]
    fn follows_and_takes_on_the_tempo_detected_in_a_clip() {
        // Clicks on the beats of 100 BPM from 0.2 s, at 48 kHz, in a song at 120 BPM.
        let rate = 48_000;
        let beat = 0.6;
        let mut clicks = vec![0.0f32; (rate as f64 * (0.2 + 32.0 * beat)) as usize];
        for k in 0..32 {
            let at = ((0.2 + k as f64 * beat) * rate as f64) as usize;
            for i in 0..600 {
                let decay = (-(i as f32) / 80.0).exp();
                clicks[at + i] = if i % 2 == 0 { decay } else { -decay } * 0.8;
            }
        }
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Audio);
        let source = add_source(
            &mut p,
            "clicks",
            AudioData {
                sample_rate: rate,
                channels: vec![clicks],
            },
        );
        let clip = add_audio_clip(&mut p, track, source, 5.0).unwrap();
        let found = detect_tempo(&p, clip).unwrap();
        assert!((found.bpm - 100.0).abs() < 1.0, "{}", found.bpm);

        // Following the song's 120 BPM, the first beat lands on a bar line.
        let bpm = follow_detected_tempo(&mut p, clip).unwrap();
        let c = p.clip(clip).unwrap();
        let ClipKind::Audio(a) = &c.kind else {
            unreachable!()
        };
        assert_eq!(a.source_bpm, Some(bpm));
        let first = p.secs_to_beats(p.beats_to_secs(c.start) + found.first_beat * a.stretch_at(120.0));
        assert!(
            (first - first.round()).abs() < 0.05 && first.round() as i64 % 4 == 0,
            "{first}"
        );

        // Or the song takes on the clip's tempo, and the clip plays as recorded.
        match_song_tempo(&mut p, clip).unwrap();
        assert_eq!(p.bpm, bpm);
        let ClipKind::Audio(a) = &p.clip(clip).unwrap().kind else {
            unreachable!()
        };
        assert!((a.stretch_at(p.bpm) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn records_the_keys_played_into_a_clip_of_whole_bars() {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Instrument);
        // 120 BPM: two beats a second.
        let mut rec = RecordedNotes::new(0.0, f64::INFINITY);
        rec.key(60, 100, 1.0);
        rec.key(64, 90, 2.25);
        rec.key(60, 0, 1.5);
        assert_eq!(rec.len(), 2);
        let clip = rec.finish(&mut p, track, 3.0).unwrap();
        let c = p.clip(clip).unwrap();
        let ClipKind::Midi(m) = &c.kind else { panic!() };
        assert_eq!((c.start, m.length), (0.0, 8.0));
        let notes: Vec<(u8, u8, f64, f64)> = m
            .notes
            .iter()
            .map(|n| (n.pitch, n.velocity, n.start, n.length))
            .collect();
        assert_eq!(notes, [(60, 100, 2.0, 1.0), (64, 90, 4.5, 1.5)]);

        // Inside a loop from beat 4 to 8: a key held over the loop's end stops there, and one
        // pressed before it is left out.
        let mut rec = RecordedNotes::new(2.0, 4.0);
        rec.key(62, 80, 1.0);
        rec.key(60, 100, 3.9);
        rec.key(60, 0, 2.1);
        rec.key(62, 0, 2.2);
        let clip = rec.finish(&mut p, track, 3.0).unwrap();
        let c = p.clip(clip).unwrap();
        let ClipKind::Midi(m) = &c.kind else { panic!() };
        assert_eq!((c.start, m.length, m.notes.len()), (4.0, 4.0, 1));
        assert!((m.notes[0].start - 3.8).abs() < 1e-9 && (m.notes[0].length - 0.2).abs() < 1e-9);

        assert_eq!(RecordedNotes::new(0.0, 1.0).finish(&mut p, track, 1.0), None);
    }

    #[test]
    fn takes_go_in_lanes_to_comp_from() {
        let mut p = Project::default();
        let vox = p.add_track(TrackKind::Audio);
        let below = p.add_track(TrackKind::Audio);
        // Three takes of four beats (two seconds at 120) from beat 4, at levels 0.1, 0.2 and 0.3.
        let take = |level| AudioData {
            sample_rate: 1000,
            channels: vec![vec![level; 2000]],
        };
        let clip = add_takes(
            &mut p,
            vox,
            vec![(4.0, take(0.1)), (4.0, take(0.2)), (4.0, take(0.3))],
        )
        .unwrap();
        assert_eq!(p.tracks.len(), 2, "no tracks added");
        assert_eq!(p.tracks[1].id, below);
        let t = p.track(vox).unwrap();
        assert_eq!(t.takes.len(), 3);
        assert_eq!((t.clips.len(), t.clips[0].id, t.clips[0].start), (1, clip, 4.0));
        let source = |c: &Clip| match &c.kind {
            ClipKind::Audio(a) => a.source,
            ClipKind::Midi(_) => unreachable!(),
        };
        assert_eq!(p.sources[&source(&t.clips[0])].name, "Take 3");
        assert_eq!(source(&t.clips[0]), source(&t.takes[2]), "the last plays");
        assert_eq!(comped_spans(&p, t), vec![vec![], vec![], vec![(4.0, 8.0)]]);

        // The first bar's half from take 1, the middle from take 2, the rest stays take 3.
        let first = comp_take(&mut p, vox, 0, 3.0, 5.0).unwrap();
        comp_take(&mut p, vox, 1, 5.0, 7.0).unwrap();
        let t = p.track(vox).unwrap();
        let tempo = p.tempo();
        let xf = tempo.secs_to_beats(COMP_CROSSFADE);
        let mut spans: Vec<(f64, f64, f32)> = t
            .clips
            .iter()
            .map(|c| {
                let level = p.sources[&source(c)].data.channels[0][0];
                (c.start, c.end(&tempo), level)
            })
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert_eq!(spans.len(), 3, "{spans:?}");
        // Take 1 starts where the takes do; each later piece reaches a crossfade over the one
        // before it, and one past its end over the one after.
        assert!(
            near(spans[0].0, 4.0) && near(spans[0].1, 5.0) && spans[0].2 == 0.1,
            "{spans:?}"
        );
        assert!(
            near(spans[1].0, 5.0 - xf) && near(spans[1].1, 7.0 + xf) && spans[1].2 == 0.2,
            "{spans:?}"
        );
        assert!(
            near(spans[2].0, 7.0) && near(spans[2].1, 8.0) && spans[2].2 == 0.3,
            "{spans:?}"
        );
        let ClipKind::Audio(a) = &p.clip(first).unwrap().kind else {
            panic!()
        };
        assert!(
            near(a.offset, 0.0),
            "it plays the take from where it was at that beat"
        );
        let spans = comped_spans(&p, t);
        assert_eq!(spans[0].len(), 1);
        assert_eq!(spans[2], vec![(7.0, 8.0)]);

        // It plays each take in its span, crossfading at the seams rather than jumping.
        let mut engine = audio3ditor_dsp::Engine::new(1000);
        let (mut l, mut r) = (vec![0.0; 4000], vec![0.0; 4000]);
        engine.render(&p, 0.0, &mut l, &mut r, None);
        // Beat 5 is at 2.5 s; the level at full pan-law gain is the take's.
        let level = |at: usize| l[at] / l[2_250] * 0.1;
        assert!((level(2_400) - 0.1).abs() < 1e-3 && (level(2_700) - 0.2).abs() < 1e-3);
        assert!((level(3_700) - 0.3).abs() < 1e-3);
        for at in 2_485..2_505 {
            let (a, b) = (level(at), level(at + 1));
            assert!((b - a).abs() < 0.02, "a jump at {at}: {a} to {b}");
        }

        // Choosing again inside a piece splits it around the new one.
        comp_take(&mut p, vox, 2, 5.5, 6.0).unwrap();
        assert_eq!(p.track(vox).unwrap().clips.len(), 5);
        assert_eq!(comp_take(&mut p, vox, 5, 5.0, 6.0), None, "no such take");
        assert_eq!(comp_take(&mut p, vox, 0, 9.0, 10.0), None, "past the takes");

        // Flattening keeps the clips and lets the takes go.
        flatten_takes(&mut p, vox);
        let t = p.track(vox).unwrap();
        assert!(t.takes.is_empty());
        assert_eq!(t.clips.len(), 5);

        // Time put in before the takes moves them; time across them flattens them.
        let t = p.add_track(TrackKind::Audio);
        add_takes(&mut p, t, vec![(4.0, take(0.1)), (4.0, take(0.2))]).unwrap();
        insert_time(&mut p, 0.0, 2.0);
        assert_eq!(p.track(t).unwrap().takes[0].start, 6.0);
        delete_time(&mut p, 7.0, 8.0);
        assert!(p.track(t).unwrap().takes.is_empty());

        // A single take is just a clip.
        add_takes(&mut p, below, vec![(0.0, take(0.5))]).unwrap();
        assert!(p.track(below).unwrap().takes.is_empty());
    }

    #[test]
    fn time_signature_changes_follow_inserted_and_deleted_time() {
        let mut p = Project::default();
        // 4/4, 3/4 from bar 2 (beat 4), 5/4 from bar 4 (beat 10).
        p.set_meter(1, 3);
        p.set_meter(3, 5);
        assert_eq!(p.meter_beats(), vec![(4.0, 3), (10.0, 5)]);
        // Two bars of 3/4 inserted at beat 4 push the later change two bars on.
        insert_time(&mut p, 4.0, 6.0);
        assert_eq!(p.meter_beats(), vec![(4.0, 3), (16.0, 5)]);
        assert_eq!(p.meter_changes[1].bar, 5);
        // Deleting across the 5/4 change keeps 5/4 for what followed it.
        delete_time(&mut p, 13.0, 21.0);
        assert_eq!(p.meter_beats(), vec![(4.0, 3), (13.0, 5)]);
        assert_eq!(p.beats_per_bar_at(14.0), 5);
    }

    #[test]
    fn notes_past_a_clip_lengthen_it_to_the_song_bar_line() {
        let mut p = Project::default();
        p.set_meter(1, 3);
        let t = p.add_track(TrackKind::Instrument);
        let note = Note {
            pitch: 60,
            velocity: 90,
            start: 0.0,
            length: 1.0,
        };
        let clip = add_midi_clip(&mut p, t, 4.0, 3.0, vec![note]).unwrap();
        // A note ending at beat 4.5 of the clip (8.5 of the song) is in the bar of 3 from beat 7.
        paste_notes(&mut p, clip, &[note], 3.5);
        let ClipKind::Midi(m) = &p.clip(clip).unwrap().kind else {
            panic!()
        };
        assert_eq!(m.length, 6.0);
    }

    #[test]
    fn moves_and_deletes_tempo_changes() {
        let mut p = Project::default();
        p.set_tempo(4.0, 90.0);
        p.set_tempo(8.0, 100.0);
        assert_eq!(
            (
                tempo_segment(&p, 2.0),
                tempo_segment(&p, 4.0),
                tempo_segment(&p, 9.0)
            ),
            (0.0, 4.0, 8.0)
        );
        move_tempo_change(&mut p, 0, 12.0);
        assert!(p.tempo_changes[0].beat < 8.0, "stays before the next");
        move_tempo_change(&mut p, 0, -3.0);
        assert!(p.tempo_changes[0].beat > 0.0, "stays after the start");
        move_tempo_change(&mut p, 1, 16.0);
        assert_eq!(p.tempo_changes[1].beat, 16.0);
        delete_tempo_change(&mut p, 16.0);
        assert_eq!(p.tempo_changes.len(), 1);
        assert_eq!(p.bpm_at(20.0), 90.0);
    }

    #[test]
    fn tempo_changes_follow_inserted_and_deleted_time() {
        let mut p = Project::default();
        p.set_tempo(8.0, 90.0);
        p.set_tempo(12.0, 150.0);
        insert_time(&mut p, 8.0, 4.0);
        let beats: Vec<f64> = p.tempo_changes.iter().map(|c| c.beat).collect();
        assert_eq!(beats, vec![12.0, 16.0]);
        // Deleting across a change: what comes after keeps the tempo it had.
        delete_time(&mut p, 10.0, 14.0);
        assert_eq!(
            p.tempo_changes,
            vec![
                TempoChange {
                    beat: 10.0,
                    bpm: 90.0
                },
                TempoChange {
                    beat: 12.0,
                    bpm: 150.0
                }
            ]
        );
        delete_time(&mut p, 0.0, 11.0);
        assert_eq!(p.bpm, 90.0);
        assert_eq!(
            p.tempo_changes,
            vec![TempoChange {
                beat: 1.0,
                bpm: 150.0
            }]
        );
    }

    #[test]
    fn audio_clips_keep_their_seconds_across_a_tempo_change() {
        let mut p = Project::default();
        p.set_tempo(4.0, 60.0);
        let t = p.add_track(TrackKind::Audio);
        let data = AudioData {
            sample_rate: 1000,
            channels: vec![vec![0.0; 4000]],
        };
        let source = add_source(&mut p, "four seconds", data);
        let clip = add_audio_clip(&mut p, t, source, 2.0).unwrap();
        // One second (two beats) at 120, then three at 60.
        assert_eq!(p.clip_end(p.clip(clip).unwrap()), 7.0);
        let right = split_clip(&mut p, clip, 5.0).unwrap();
        let len = |p: &Project, id| match &p.clip(id).unwrap().kind {
            ClipKind::Audio(a) => (a.offset, a.length),
            ClipKind::Midi(_) => unreachable!(),
        };
        assert_eq!(len(&p, clip), (0.0, 2.0));
        assert_eq!(len(&p, right), (2.0, 2.0));
        trim_start(&mut p, right, 6.0);
        assert_eq!(len(&p, right), (3.0, 1.0));
        trim_end(&mut p, clip, 3.0);
        assert_eq!(len(&p, clip), (0.0, 0.5));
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
        swing_quantize_notes(&mut p, c, &[], 0.5, 0.75);
        let starts: Vec<f64> = notes_of(&p, c).iter().map(|n| n.start).collect();
        assert_eq!(starts, vec![0.0, 0.75, 1.0]);
        quantize_notes(&mut p, c, &[], 0.5);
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
        humanize_notes(&mut p, c, &[], 0.05, 10, 7);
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
        humanize_notes(&mut q, d, &[], 0.05, 10, 7);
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
        change_velocities(&mut p, c, &[], VelocityChange::Scale(1.5));
        assert_eq!(velocities(&p), vec![127, 75, 15]);
        change_velocities(&mut p, c, &[], VelocityChange::Add(-20));
        assert_eq!(velocities(&p), vec![107, 55, 1]);
        change_velocities(&mut p, c, &[], VelocityChange::Ramp(40, 120));
        assert_eq!(velocities(&p), vec![40, 80, 120]);
        change_velocities(&mut p, c, &[], VelocityChange::Set(0));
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
        legato_notes(&mut p, c, &[]);
        let lengths: Vec<f64> = notes_of(&p, c).iter().map(|n| n.length).collect();
        assert_eq!(
            lengths,
            vec![1.5, 1.5, 6.0, 0.5],
            "the last note is cut at the clip's end"
        );
        set_note_lengths(&mut p, c, &[], 0.25);
        assert!(notes_of(&p, c).iter().all(|n| n.length == 0.25));
    }

    #[test]
    fn tools_change_only_the_chosen_notes() {
        let (mut p, c) = midi_project(vec![
            n(60, 0.1, 0.5, 100),
            n(62, 1.1, 0.5, 100),
            n(64, 2.1, 0.5, 100),
        ]);
        quantize_notes(&mut p, c, &[1], 1.0);
        change_velocities(&mut p, c, &[0, 2], VelocityChange::Set(40));
        transpose_notes(&mut p, c, &[2], 12);
        let got: Vec<(u8, f64, u8)> = notes_of(&p, c)
            .iter()
            .map(|n| (n.pitch, n.start, n.velocity))
            .collect();
        assert_eq!(got, vec![(60, 0.1, 40), (62, 1.0, 100), (76, 2.1, 40)]);
    }

    #[test]
    fn selects_notes_in_a_rectangle() {
        let (p, c) = midi_project(vec![
            n(60, 0.0, 1.0, 90),
            n(64, 1.5, 0.5, 90),
            n(72, 1.0, 1.0, 90),
            n(64, 3.0, 1.0, 90),
        ]);
        assert_eq!(notes_in(&p, c, (0.5, 2.0), (60, 65)), vec![0, 1]);
        assert_eq!(
            notes_in(&p, c, (1.0, 1.5), (60, 72)),
            vec![2],
            "touching ends don't count"
        );
    }

    #[test]
    fn moves_and_resizes_notes_together() {
        let (mut p, c) = midi_project(vec![
            n(60, 1.0, 1.0, 90),
            n(120, 2.0, 1.0, 90),
            n(40, 0.0, 1.0, 90),
        ]);
        move_notes(&mut p, c, &[0, 1], -4.0, 12);
        let got: Vec<(u8, f64)> = notes_of(&p, c).iter().map(|n| (n.pitch, n.start)).collect();
        assert_eq!(
            got,
            vec![(67, 0.0), (127, 1.0), (40, 0.0)],
            "the group keeps its shape at the edges"
        );
        move_notes(&mut p, c, &[1], 8.5, 0);
        assert_eq!(notes_of(&p, c)[1].start, 9.5);
        assert_eq!(midi(&p, c).unwrap().length, 12.0, "the clip grows to whole bars");
        resize_notes(&mut p, c, &[0, 2], -2.0);
        let lengths: Vec<f64> = notes_of(&p, c).iter().map(|n| n.length).collect();
        assert_eq!(lengths, vec![MIN_NOTE, 1.0, MIN_NOTE]);
    }

    #[test]
    fn copies_pastes_and_deletes_notes() {
        let (mut p, c) = midi_project(vec![
            n(60, 2.0, 1.0, 90),
            n(62, 0.0, 1.0, 90),
            n(64, 3.0, 0.5, 70),
        ]);
        let copied = copy_notes(&p, c, &[2, 0]);
        assert_eq!(copied, vec![n(60, 0.0, 1.0, 90), n(64, 1.0, 0.5, 70)]);
        let pasted = paste_notes(&mut p, c, &copied, 7.5);
        assert_eq!(pasted, vec![3, 4]);
        assert_eq!(notes_of(&p, c)[4], n(64, 8.5, 0.5, 70));
        assert_eq!(midi(&p, c).unwrap().length, 12.0);
        delete_notes(&mut p, c, &[0, 3, 4]);
        assert_eq!(notes_of(&p, c), vec![n(62, 0.0, 1.0, 90), n(64, 3.0, 0.5, 70)]);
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
