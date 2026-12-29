//! The mixing engine: renders a span of the project's timeline to stereo, with clips, the built-in
//! synth, insert effects, volume, pan, solo/mute, sends to buses, the metronome, peak meters and a
//! loudness meter on the master. The same engine drives realtime playback and offline export.

pub mod amp;
pub mod drums;
pub mod effects;
pub mod guitar;
pub mod loudness;
pub mod spectrum;
pub mod stretch;
pub mod synth;
pub mod tempo;
pub mod vocoder;

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use audio3ditor_types::{
    Automatable, BEND_SEMITONES, ClickSound, ClipKind, ControlPoint, Controller, Effect, Frozen, Id,
    MidiClip, PluginEngine, Project, Track, TrackKind, db_to_gain,
};

use effects::{Biquad, Chain, Clock, FilterType, Keys, Reverb};
pub use loudness::{Loudness, LoudnessReading};

pub const MAX_BLOCK: usize = 512;

/// Peak levels of tracks, buses and the master since the UI last read them, and the latest loudness
/// of the master.
#[derive(Debug)]
pub struct Meters {
    tracks: Mutex<HashMap<Id, [f32; 2]>>,
    master: [AtomicU32; 2],
    loudness: [AtomicU32; 4],
    /// The last moments of the master and of the watched track, for the spectrum analyser.
    scopes: Mutex<(spectrum::Ring, spectrum::Ring)>,
    /// The track whose sound goes to the second scope, or 0 for none.
    watched: AtomicU64,
}

impl Default for Meters {
    fn default() -> Self {
        let none = f32::NEG_INFINITY.to_bits();
        Self {
            tracks: Mutex::default(),
            master: Default::default(),
            loudness: [0; 4].map(|_| AtomicU32::new(none)),
            scopes: Mutex::default(),
            watched: AtomicU64::new(0),
        }
    }
}

impl Meters {
    /// The master's loudness as of the last block played.
    pub fn loudness(&self) -> LoudnessReading {
        let [m, s, i, p] = [0, 1, 2, 3].map(|k| f32::from_bits(self.loudness[k].load(Ordering::Relaxed)));
        LoudnessReading {
            momentary: m,
            short_term: s,
            integrated: i,
            peak_db: p,
        }
    }

    fn post_loudness(&self, r: LoudnessReading) {
        for (slot, v) in self
            .loudness
            .iter()
            .zip([r.momentary, r.short_term, r.integrated, r.peak_db])
        {
            slot.store(v.to_bits(), Ordering::Relaxed);
        }
    }

    fn post(&self, tracks: &[(Id, [f32; 2])], master: [f32; 2]) {
        if let Ok(mut map) = self.tracks.try_lock() {
            for (id, peak) in tracks {
                let slot = map.entry(*id).or_default();
                slot[0] = slot[0].max(peak[0]);
                slot[1] = slot[1].max(peak[1]);
            }
        }
        for (slot, peak) in self.master.iter().zip(master) {
            let old = f32::from_bits(slot.load(Ordering::Relaxed));
            slot.store(old.max(peak).to_bits(), Ordering::Relaxed);
        }
    }

    /// Sets the track whose sound the analyser shows next to the master's.
    pub fn watch(&self, track: Option<Id>) {
        let id = track.unwrap_or(0);
        if self.watched.swap(id, Ordering::Relaxed) != id {
            if let Ok(mut s) = self.scopes.lock() {
                s.1.clear();
            }
        }
    }

    fn watched(&self) -> Option<Id> {
        Some(self.watched.load(Ordering::Relaxed)).filter(|&id| id != 0)
    }

    /// The last [`spectrum::SCOPE_LEN`] samples of the master and of the watched track, in mono.
    pub fn scopes(&self) -> (Vec<f32>, Vec<f32>) {
        self.scopes
            .lock()
            .map(|s| (s.0.ordered(), s.1.ordered()))
            .unwrap_or_default()
    }

    fn post_scopes(&self, master: (&[f32], &[f32]), track: Option<&[f32]>) {
        if let Ok(mut s) = self.scopes.try_lock() {
            s.0.push(master.0.iter().zip(master.1).map(|(a, b)| (a + b) * 0.5));
            if let Some(t) = track {
                s.1.push(t.iter().copied());
            }
        }
    }

    /// Takes the peaks and resets them.
    pub fn take(&self) -> (HashMap<Id, [f32; 2]>, [f32; 2]) {
        let tracks = self
            .tracks
            .lock()
            .map(|mut m| std::mem::take(&mut *m))
            .unwrap_or_default();
        let master = [0, 1].map(|i| f32::from_bits(self.master[i].swap(0, Ordering::Relaxed)));
        (tracks, master)
    }
}

#[derive(Default)]
struct TrackState {
    filter: [Biquad; 2],
    mid: [Biquad; 2],
    rack: Rack,
    /// The room around a drum kit.
    room: Option<Reverb>,
}

struct BusState {
    rack: Rack,
    l: Vec<f32>,
    r: Vec<f32>,
}

impl Default for BusState {
    fn default() -> Self {
        Self {
            rack: Rack::default(),
            l: vec![0.0; MAX_BLOCK],
            r: vec![0.0; MAX_BLOCK],
        }
    }
}

/// Left and right gains for `pan` from -1 to 1: the far side fades out, the near side stays.
fn pan_gains(gain: f32, pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    (gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0))
}

pub struct Engine {
    sample_rate: f64,
    tracks: HashMap<Id, TrackState>,
    buses: HashMap<Id, BusState>,
    master: Rack,
    loudness: Loudness,
    track_l: Vec<f32>,
    track_r: Vec<f32>,
    /// The left and right gains of the track being mixed, sample by sample, from its fader and
    /// pan or their automation.
    gain_l: Vec<f32>,
    gain_r: Vec<f32>,
    mix_l: Vec<f32>,
    mix_r: Vec<f32>,
    /// The watched track's sound this block, in mono.
    watched: Vec<f32>,
    /// The sound this block of each track a compressor listens to, after its effects and before
    /// its fader.
    keys: Vec<(Id, Vec<f32>, Vec<f32>)>,
    peaks: Vec<(Id, [f32; 2])>,
    limit: bool,
    /// Notes played live, as from a MIDI keyboard, until they have died away.
    notes: Vec<LiveNote>,
    /// The controllers played live on each track: pitch bend, modulation and the sustain pedal.
    live_controls: HashMap<Id, [f32; 3]>,
    /// Where the grains of stretched clips start.
    aligner: stretch::Aligner,
    /// The frames of clips stretched in the frequency domain.
    vocoder: vocoder::Vocoder,
    /// What the tracks in each folder send it this block, after their faders.
    folders: HashMap<Id, (Vec<f32>, Vec<f32>)>,
}

/// A key pressed on `track`, `age` seconds ago; `gate` is how long it was held, or infinite while
/// it still is.
#[derive(Debug, Clone, Copy)]
struct LiveNote {
    track: Id,
    pitch: u8,
    velocity: f64,
    age: f64,
    gate: f64,
    seed: u64,
    /// Seconds of its unbent cycles it has gone through, bent by the pitch bend as it changed.
    bent: f64,
    /// Let go while the sustain pedal was down: it sounds on until the pedal comes up.
    pedalled: bool,
}

/// At most this many live notes sound at once; another takes the place of the oldest.
const MAX_LIVE_NOTES: usize = 64;

impl Engine {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate as f64,
            tracks: HashMap::new(),
            buses: HashMap::new(),
            master: Rack::default(),
            loudness: Loudness::new(sample_rate),
            track_l: vec![0.0; MAX_BLOCK],
            track_r: vec![0.0; MAX_BLOCK],
            gain_l: vec![0.0; MAX_BLOCK],
            gain_r: vec![0.0; MAX_BLOCK],
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            watched: vec![0.0; MAX_BLOCK],
            keys: Vec::new(),
            peaks: Vec::new(),
            limit: true,
            notes: Vec::with_capacity(MAX_LIVE_NOTES),
            live_controls: HashMap::new(),
            aligner: stretch::Aligner::default(),
            vocoder: vocoder::Vocoder::default(),
            folders: HashMap::new(),
        }
    }

    /// Starts `pitch` on `track`'s instrument, as a key pressed now.
    pub fn note_on(&mut self, track: Id, pitch: u8, velocity: u8) {
        self.note_off(pitch);
        if self.notes.len() >= MAX_LIVE_NOTES {
            self.notes.remove(0);
        }
        let seed = self.notes.len() as u64 ^ ((pitch as u64) << 56) ^ 0x9e37_79b9;
        self.notes.push(LiveNote {
            track,
            pitch,
            velocity: velocity as f64 / 127.0,
            age: 0.0,
            gate: f64::INFINITY,
            seed,
            bent: 0.0,
            pedalled: false,
        });
    }

    /// Lets go of `pitch`, on whichever track it was played. With that track's sustain pedal down
    /// it sounds on until the pedal comes up.
    pub fn note_off(&mut self, pitch: u8) {
        let controls = &self.live_controls;
        for note in &mut self.notes {
            if note.pitch == pitch && note.gate.is_infinite() && !note.pedalled {
                let pedal = controls
                    .get(&note.track)
                    .map_or(0.0, |v| v[Controller::Sustain as usize]);
                if pedal >= 0.5 {
                    note.pedalled = true;
                } else {
                    note.gate = note.age;
                }
            }
        }
    }

    /// Sets controller `c` of the notes played live on `track` to `value`.
    pub fn control(&mut self, track: Id, c: Controller, value: f32) {
        let slot = self.live_controls.entry(track).or_insert([0.0; 3]);
        slot[c as usize] = value;
        if c == Controller::Sustain && value < 0.5 {
            for note in self.notes.iter_mut().filter(|n| n.track == track && n.pedalled) {
                note.gate = note.age;
                note.pedalled = false;
            }
        }
    }

    /// Whether any live note still sounds.
    pub fn has_live_notes(&self) -> bool {
        !self.notes.is_empty()
    }

    /// Whether the master output is clamped to ±1 (the default). Offline export turns this off so
    /// it can measure the true peak and apply its own gain before quantising.
    pub fn set_limit(&mut self, limit: bool) {
        self.limit = limit;
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate as u32
    }

    /// Clears filter, delay and reverb memory and the loudness meter, as when playback restarts.
    pub fn reset(&mut self) {
        self.tracks.clear();
        self.buses.clear();
        self.keys.clear();
        self.master = Rack::default();
        self.loudness = Loudness::new(self.sample_rate as u32);
    }

    /// The loudness of everything rendered since the engine was made or reset, before the
    /// metronome.
    pub fn loudness(&self) -> LoudnessReading {
        self.loudness.reading()
    }

    /// Renders `out_l.len()` frames starting `start` seconds into the timeline.
    pub fn render(
        &mut self,
        project: &Project,
        start: f64,
        out_l: &mut [f32],
        out_r: &mut [f32],
        meters: Option<&Meters>,
    ) {
        self.render_live(project, start, out_l, out_r, meters, true, None);
    }

    /// Renders like [`Engine::render`], with `live` input played through its track and the live
    /// notes through theirs. When not `playing`, only those sound.
    #[allow(clippy::too_many_arguments)]
    pub fn render_live(
        &mut self,
        project: &Project,
        start: f64,
        out_l: &mut [f32],
        out_r: &mut [f32],
        meters: Option<&Meters>,
        playing: bool,
        live: Option<Live>,
    ) {
        let frames = out_l.len().min(out_r.len());
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(MAX_BLOCK);
            let t0 = start + done as f64 / self.sample_rate;
            let live = live.map(|v| {
                let channels = v.channels.max(1);
                let to = ((done + n) * channels).min(v.samples.len());
                Live {
                    samples: &v.samples[(done * channels).min(to)..to],
                    channels,
                }
            });
            self.render_block(project, t0, n, meters, playing, live);
            out_l[done..done + n].copy_from_slice(&self.mix_l[..n]);
            out_r[done..done + n].copy_from_slice(&self.mix_r[..n]);
            done += n;
        }
    }

    fn render_block(
        &mut self,
        project: &Project,
        t0: f64,
        n: usize,
        meters: Option<&Meters>,
        playing: bool,
        live: Option<Live>,
    ) {
        let sr = self.sample_rate;
        let srf = sr as f32;
        self.mix_l[..n].fill(0.0);
        self.mix_r[..n].fill(0.0);
        self.peaks.clear();
        self.tracks
            .retain(|id, _| project.tracks.iter().any(|t| t.id == *id));
        self.buses
            .retain(|id, _| project.buses.iter().any(|b| b.id == *id));
        for bus in &project.buses {
            let state = self.buses.entry(bus.id).or_default();
            state.l[..n].fill(0.0);
            state.r[..n].fill(0.0);
        }
        self.folders
            .retain(|id, _| project.track(*id).is_some_and(|t| t.kind == TrackKind::Folder));
        for t in project.tracks.iter().filter(|t| t.kind == TrackKind::Folder) {
            let (l, r) = self
                .folders
                .entry(t.id)
                .or_insert_with(|| (vec![0.0; MAX_BLOCK], vec![0.0; MAX_BLOCK]));
            l[..n].fill(0.0);
            r[..n].fill(0.0);
        }
        let watch = meters.and_then(Meters::watched);
        let mut heard = false;
        let beat = project.secs_to_beats(t0);
        let clock = Clock {
            seconds: t0,
            beats: beat,
            beats_per_second: project.bpm_at(beat) / 60.0,
        };
        // Silence until their tracks play this block, which is also what a loop hears.
        let sources = project.sidechain_keys();
        self.keys.retain(|(id, ..)| sources.contains(id));
        for &id in &sources {
            if !self.keys.iter().any(|(k, ..)| *k == id) {
                self.keys.push((id, vec![0.0; MAX_BLOCK], vec![0.0; MAX_BLOCK]));
            }
        }
        for (_, l, r) in &mut self.keys {
            l[..n].fill(0.0);
            r[..n].fill(0.0);
        }

        // Tracks that others listen to come first, and folders after the tracks in them.
        let mut order = project.mix_order();
        order.sort_by_key(|&i| project.tracks[i].kind == TrackKind::Folder);
        for index in order {
            let track = &project.tracks[index];
            let state = self.tracks.entry(track.id).or_default();
            let (l, r) = (&mut self.track_l[..n], &mut self.track_r[..n]);
            l.fill(0.0);
            r.fill(0.0);
            let audible = project.audible(track);
            let folder = project.folder_of(track).map(|f| f.id);
            let key = sources.contains(&track.id);
            if !audible && !key {
                self.peaks.push((track.id, [0.0; 2]));
                continue;
            }
            if track.kind == TrackKind::Folder {
                if let Some((fl, fr)) = self.folders.get(&track.id) {
                    l.copy_from_slice(&fl[..n]);
                    r.copy_from_slice(&fr[..n]);
                }
                state.rack.process(project, track, l, r, srf, clock, &self.keys);
            } else if let Some(frozen) = &track.frozen {
                if playing {
                    render_frozen(project, frozen, t0, sr, l, r);
                }
            } else {
                if playing {
                    render_clips(project, track, t0, sr, l, r, &mut self.aligner, &mut self.vocoder);
                }
                if track.kind == TrackKind::Instrument {
                    let controls = self.live_controls.get(&track.id).copied().unwrap_or_default();
                    render_live_notes(track, &self.notes, controls, sr, l, r);
                    instrument_post(track, state, srf, l, r);
                }
                if let Some(v) = live.filter(|_| track.monitor && track.records_audio()) {
                    v.add_to(track, l, r);
                }
                state.rack.process(project, track, l, r, srf, clock, &self.keys);
            }
            if key {
                if let Some((_, kl, kr)) = self.keys.iter_mut().find(|(id, ..)| *id == track.id) {
                    kl[..n].copy_from_slice(l);
                    kr[..n].copy_from_slice(r);
                }
            }
            if !audible {
                // Heard only by the compressors listening to it.
                self.peaks.push((track.id, [0.0; 2]));
                continue;
            }
            let (gl, gr) = (&mut self.gain_l[..n], &mut self.gain_r[..n]);
            strip_gains(project, track, t0, sr, gl, gr);
            for send in &track.sends {
                let Some(bus) = self.buses.get_mut(&send.bus) else {
                    continue;
                };
                let level = db_to_gain(send.level_db);
                for i in 0..n {
                    let (sl, sr) = if send.pre_fader {
                        (level, level)
                    } else {
                        (level * gl[i], level * gr[i])
                    };
                    bus.l[i] += l[i] * sl;
                    bus.r[i] += r[i] * sr;
                }
            }
            let mut peak = [0.0f32; 2];
            let watched = watch == Some(track.id);
            heard |= watched;
            // Into its folder, or the mix.
            let (out_l, out_r) = match folder.and_then(|f| self.folders.get_mut(&f)) {
                Some((fl, fr)) => (&mut fl[..n], &mut fr[..n]),
                None => (&mut self.mix_l[..n], &mut self.mix_r[..n]),
            };
            for i in 0..n {
                let (a, b) = (l[i] * gl[i], r[i] * gr[i]);
                peak[0] = peak[0].max(a.abs());
                peak[1] = peak[1].max(b.abs());
                out_l[i] += a;
                out_r[i] += b;
                if watched {
                    self.watched[i] = (a + b) * 0.5;
                }
            }
            self.peaks.push((track.id, peak));
        }

        // Buses stay audible while tracks are soloed, so a soloed track keeps its reverb.
        for bus in &project.buses {
            let Some(state) = self.buses.get_mut(&bus.id) else {
                continue;
            };
            if bus.mute {
                self.peaks.push((bus.id, [0.0; 2]));
                continue;
            }
            let (l, r) = (&mut state.l[..n], &mut state.r[..n]);
            state.rack.process(project, bus, l, r, srf, clock, &self.keys);
            let (gl, gr) = (&mut self.gain_l[..n], &mut self.gain_r[..n]);
            strip_gains(project, bus, t0, sr, gl, gr);
            let mut peak = [0.0f32; 2];
            for i in 0..n {
                let (a, b) = (l[i] * gl[i], r[i] * gr[i]);
                peak[0] = peak[0].max(a.abs());
                peak[1] = peak[1].max(b.abs());
                self.mix_l[i] += a;
                self.mix_r[i] += b;
            }
            self.peaks.push((bus.id, peak));
        }

        self.master.process(
            project,
            &project.master,
            &mut self.mix_l[..n],
            &mut self.mix_r[..n],
            srf,
            clock,
            &self.keys,
        );
        let (gl, gr) = (&mut self.gain_l[..n], &mut self.gain_r[..n]);
        strip_gains(project, &project.master, t0, sr, gl, gr);
        for i in 0..n {
            self.mix_l[i] *= gl[i];
            self.mix_r[i] *= gr[i];
        }
        // The click follows the master fader, not its automation.
        let gain = db_to_gain(project.master.volume_db);
        self.loudness.process(&self.mix_l[..n], &self.mix_r[..n]);
        if project.metronome && playing {
            add_metronome(project, t0, sr, gain, &mut self.mix_l[..n], &mut self.mix_r[..n]);
        }
        let mut peak = [0.0f32; 2];
        for i in 0..n {
            for (ch, buf) in [&mut self.mix_l, &mut self.mix_r].into_iter().enumerate() {
                peak[ch] = peak[ch].max(buf[i].abs());
                if self.limit {
                    buf[i] = buf[i].clamp(-1.0, 1.0);
                }
            }
        }
        if let Some(meters) = meters {
            meters.post(&self.peaks, peak);
            meters.post_loudness(self.loudness.reading());
            if watch.is_some() && !heard {
                // A muted track is silent.
                self.watched[..n].fill(0.0);
            }
            meters.post_scopes(
                (&self.mix_l[..n], &self.mix_r[..n]),
                watch.map(|_| &self.watched[..n]),
            );
        }
        // Live notes go on whether or not their track is heard, and stop once they have died away.
        for note in &mut self.notes {
            let semitones = self
                .live_controls
                .get(&note.track)
                .map_or(0.0, |v| v[Controller::PitchBend as usize]) as f64
                * BEND_SEMITONES;
            note.bent += n as f64 / sr * 2f64.powf(semitones / 12.0);
            note.age += n as f64 / sr;
        }
        self.notes.retain(|note| {
            project
                .track(note.track)
                .is_some_and(|t| note.age < live_note_end(t, note))
        });
    }
}

/// The span in seconds of an audio clip on the timeline.
fn audio_span(project: &Project, clip: &audio3ditor_types::Clip) -> Option<(f64, f64)> {
    match &clip.kind {
        ClipKind::Audio(a) => {
            let start = project.beats_to_secs(clip.start);
            Some((start, start + a.duration(project.bpm_at(clip.start)) * a.repeat))
        }
        ClipKind::Midi(_) => None,
    }
}

/// How long, in seconds, audio clip `index` of `track` crossfades with its neighbours: with a clip
/// that starts before it and ends inside it (its crossfade in), and with one that starts inside it
/// and ends after it (its crossfade out). A clip lying wholly inside another is not crossfaded.
pub fn crossfades(project: &Project, track: &Track, index: usize) -> (f64, f64) {
    let Some((start, end)) = track.clips.get(index).and_then(|c| audio_span(project, c)) else {
        return (0.0, 0.0);
    };
    let (mut fade_in, mut fade_out) = (0.0f64, 0.0f64);
    for (j, other) in track.clips.iter().enumerate() {
        let Some((s, e)) = audio_span(project, other).filter(|_| j != index) else {
            continue;
        };
        // Of two clips starting together, the one listed first counts as the earlier.
        let before = s < start || (s == start && j < index);
        if before && e > start && e < end {
            fade_in = fade_in.max(e - start);
        } else if !before && s < end && e > end {
            fade_out = fade_out.max(end - s);
        }
    }
    (fade_in, fade_out)
}

#[allow(clippy::too_many_arguments)]
fn render_clips(
    project: &Project,
    track: &Track,
    t0: f64,
    sr: f64,
    l: &mut [f32],
    r: &mut [f32],
    aligner: &mut stretch::Aligner,
    vocoder: &mut vocoder::Vocoder,
) {
    let n = l.len();
    let t1 = t0 + n as f64 / sr;
    // The first frame at or after `t`, within the block.
    let frame = |t: f64| (((t - t0) * sr - 1e-6).ceil().max(0.0) as usize).min(n);
    for (index, clip) in track.clips.iter().enumerate() {
        let start = project.beats_to_secs(clip.start);
        match &clip.kind {
            ClipKind::Audio(a) => {
                let bpm = project.bpm_at(clip.start);
                // Each time the clip plays its content, and all of them.
                let period = a.duration(bpm);
                let total = period * a.repeat;
                let end = start + total;
                if end <= t0 || start >= t1 || period <= 0.0 {
                    continue;
                }
                let altered = a.is_altered(bpm).then(|| stretch::Stretch {
                    offset: a.offset,
                    stretch: a.stretch_at(bpm),
                    ratio: a.pitch_ratio(),
                });
                // The time through, the grain sounding and where it and the one before start, as
                // they change.
                let mut grain: Option<(f64, u64, f64, f64)> = None;
                let Some(source) = project.sources.get(&a.source) else {
                    continue;
                };
                let data = &source.data;
                let rate = data.sample_rate as f64;
                let gain = db_to_gain(a.gain_db);
                let stretch = a.stretch_at(bpm);
                let (cross_in, cross_out) = crossfades(project, track, index);
                let fade_in = a.fade_in.max(cross_in);
                let fade_out = a.fade_out.max(cross_out);
                let curve = a.fade_curve;
                for i in frame(start)..frame(end) {
                    let elapsed = t0 + i as f64 / sr - start;
                    let time = (elapsed / period).floor().min(a.repeat.ceil() - 1.0).max(0.0);
                    let local = elapsed - time * period;
                    // This time through, cut short if it is the last and a fraction.
                    let duration = period.min(total - time * period);
                    let first = time == 0.0;
                    let last = time + 1.0 >= a.repeat;
                    let fade_in = if first { fade_in } else { a.fade_in };
                    let fade_out = if last { fade_out } else { a.fade_out };
                    let mut g = gain;
                    if fade_in > 0.0 && local < fade_in {
                        g *= curve.gain(local / fade_in) as f32;
                    }
                    let left = duration - local;
                    if fade_out > 0.0 && left < fade_out {
                        g *= curve.gain(left / fade_out) as f32;
                    }
                    if duration < period && left < CUT_FADE {
                        // The cut of a fraction of the content, without a click.
                        g *= (left / CUT_FADE) as f32;
                    }
                    if !a.envelope.is_empty() {
                        g *= db_to_gain(a.envelope_db(a.offset + local / stretch));
                    }
                    let Some(s) = &altered else {
                        let pos = (a.offset + local) * rate;
                        l[i] += data.sample_at(0, pos) * g;
                        r[i] += data.sample_at(1, pos) * g;
                        continue;
                    };
                    if a.stretch_mode == audio3ditor_types::StretchMode::Tonal {
                        let (vl, vr) = vocoder.sample(clip.id, a.source, data, s, local);
                        l[i] += vl * g;
                        r[i] += vr * g;
                        continue;
                    }
                    let (k, w) = stretch::grain_at(local);
                    let (start, before) = match grain {
                        Some((t, j, start, before)) if t == time && j == k => (start, before),
                        _ => {
                            // The one before first, so a seek starts lining up from there.
                            let before = match k {
                                0 => f64::NAN,
                                _ => aligner.start(clip.id, a.source, data, s, k - 1),
                            };
                            let start = aligner.start(clip.id, a.source, data, s, k);
                            grain = Some((time, k, start, before));
                            (start, before)
                        }
                    };
                    let now = stretch::grain_pos(s, k, start, local);
                    let then = if k == 0 {
                        stretch::before_first(s, local)
                    } else {
                        stretch::grain_pos(s, k - 1, before, local)
                    };
                    for (pos, w) in [(now, w), (then, 1.0 - w)] {
                        let w = g * w as f32;
                        l[i] += data.sample_at(0, pos * rate) * w;
                        r[i] += data.sample_at(1, pos * rate) * w;
                    }
                }
            }
            ClipKind::Midi(m) => {
                if track.kind == TrackKind::Instrument && m.length > 0.0 {
                    // Each time through the notes, the last cut short if it is a fraction.
                    let mut time = 0.0;
                    while time < m.repeat {
                        let from = clip.start + time * m.length;
                        let cut = m.length * (m.repeat - time).min(1.0);
                        if project.beats_to_secs(from) >= t1 {
                            break;
                        }
                        render_notes(project, track, m, from, cut, t0, sr, l, r);
                        time += 1.0;
                    }
                }
            }
        }
    }
}

/// How long, in seconds, the cut of a repeating audio clip partway through its content fades out.
const CUT_FADE: f64 = 0.005;

/// How many frames the effects play with the same automated settings.
const AUTOMATION_STEP: usize = 32;

/// A strip's effect chain, with the copy of it that automation moves.
#[derive(Default)]
struct Rack {
    chain: Chain,
    /// The effects with their automated settings, for the piece of the block being played.
    automated: Vec<Effect>,
}

impl Rack {
    /// Plays `strip`'s effects over the block starting at `clock`: in one go, or, when automation
    /// moves their settings, in pieces of [`AUTOMATION_STEP`] frames of the song, each with the
    /// settings at the step's start. The steps fall on the same frames however the song is split
    /// into blocks, so playback and export sound the same.
    #[allow(clippy::too_many_arguments)]
    fn process(
        &mut self,
        project: &Project,
        strip: &dyn Automatable,
        l: &mut [f32],
        r: &mut [f32],
        srf: f32,
        clock: Clock,
        keys: &[(Id, Vec<f32>, Vec<f32>)],
    ) {
        if !strip.automates_effects() {
            self.chain.process(strip.chain(), l, r, srf, clock, Keys(keys, 0));
            return;
        }
        let n = l.len();
        let frame = (clock.seconds * srf as f64).round().max(0.0) as usize;
        let mut i = 0;
        while i < n {
            let m = (AUTOMATION_STEP - (frame + i) % AUTOMATION_STEP).min(n - i);
            let seconds = clock.seconds + i as f64 / srf as f64;
            let beats = project.secs_to_beats(seconds);
            // The settings at the first frame of the step, which a block may start partway into.
            let step = (frame + i) / AUTOMATION_STEP * AUTOMATION_STEP;
            let set_at = project.secs_to_beats(step as f64 / srf as f64);
            sync_effects(&mut self.automated, strip.chain());
            strip.automate_effects(set_at, &mut self.automated);
            let clock = Clock {
                seconds,
                beats,
                beats_per_second: project.bpm_at(beats) / 60.0,
            };
            self.chain.process(
                &self.automated,
                &mut l[i..i + m],
                &mut r[i..i + m],
                srf,
                clock,
                Keys(keys, i),
            );
            i += m;
        }
    }
}

/// Makes `copy` the same as `effects`, cloning only the effects that differ, so the audio thread
/// rarely allocates.
fn sync_effects(copy: &mut Vec<Effect>, effects: &[Effect]) {
    copy.truncate(effects.len());
    for (i, e) in effects.iter().enumerate() {
        match copy.get_mut(i) {
            Some(c) if c == e => {}
            Some(c) => c.clone_from(e),
            None => copy.push(e.clone()),
        }
    }
}

/// The left and right gains of `strip` for each sample of the block starting `t0` seconds into
/// the timeline: its fader and pan, or their automation where it has some. The master has no pan,
/// so its gains are the same on both sides.
fn strip_gains(project: &Project, strip: &dyn Automatable, t0: f64, sr: f64, gl: &mut [f32], gr: &mut [f32]) {
    use audio3ditor_types::AutomationParam::{Pan, Volume};
    let gains = |volume: f32, pan: Option<f32>| match pan {
        Some(pan) => pan_gains(db_to_gain(volume), pan),
        None => (db_to_gain(volume), db_to_gain(volume)),
    };
    let has_pan = strip.control(Pan).is_some();
    if !strip.is_automated(Volume) && !(has_pan && strip.is_automated(Pan)) {
        let (a, b) = gains(strip.automated(Volume, 0.0), strip.control(Pan));
        gl.fill(a);
        gr.fill(b);
        return;
    }
    for (i, (a, b)) in gl.iter_mut().zip(gr.iter_mut()).enumerate() {
        let beat = project.secs_to_beats(t0 + i as f64 / sr);
        (*a, *b) = gains(
            strip.automated(Volume, beat),
            has_pan.then(|| strip.automated(Pan, beat)),
        );
    }
}

/// Plays a frozen track's render.
fn render_frozen(project: &Project, frozen: &Frozen, t0: f64, sr: f64, l: &mut [f32], r: &mut [f32]) {
    let Some(source) = project.sources.get(&frozen.source) else {
        return;
    };
    let data = &source.data;
    let start = project.beats_to_secs(frozen.start);
    let rate = data.sample_rate as f64;
    for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
        let local = t0 + i as f64 / sr - start;
        if local < 0.0 || local >= data.duration() {
            continue;
        }
        *a += data.sample_at(0, local * rate);
        *b += data.sample_at(1, local * rate);
    }
}

/// The amp after a guitar, or the filter after the synth.
fn instrument_post(track: &Track, state: &mut TrackState, srf: f32, l: &mut [f32], r: &mut [f32]) {
    match track.plugin.as_ref().map(|p| &p.engine) {
        None => {
            let synth = &track.synth;
            // A moving cutoff is filtered voice by voice instead.
            if synth.moving_cutoff() {
                state.filter = Default::default();
                return;
            }
            for (ch, buf) in [l, r].into_iter().enumerate() {
                let f = &mut state.filter[ch];
                f.set(
                    synth::filter_type(synth),
                    synth.cutoff_hz,
                    synth.resonance,
                    0.0,
                    srf,
                );
                for x in buf.iter_mut() {
                    *x = f.process(*x);
                }
            }
        }
        Some(PluginEngine::Guitar(g)) => {
            let gain = db_to_gain(g.gain_db);
            for (ch, buf) in [l, r].into_iter().enumerate() {
                let mid = &mut state.mid[ch];
                mid.set(FilterType::Peak, 800.0, 0.8, g.mid_db, srf);
                let cab = &mut state.filter[ch];
                cab.set(FilterType::LowPass, g.cabinet_hz, 0.9, 0.0, srf);
                for x in buf.iter_mut() {
                    *x = cab.process(mid.process(guitar::drive(*x, g.drive))) * gain;
                }
            }
        }
        Some(PluginEngine::Drums(kit)) => {
            let room = kit.room.clamp(0.0, 1.0);
            if room <= 0.0 {
                state.room = None;
                return;
            }
            let reverb = state.room.get_or_insert_with(|| Reverb::new(srf));
            for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                let (wl, wr) = reverb.process(*a, *b, 0.0, 0.85);
                *a += wl * room;
                *b += wr * room;
            }
        }
    }
}

/// Seconds an instrument keeps sounding after a clip's last note ends.
fn tail_secs(track: &Track) -> f64 {
    match track.plugin.as_ref().map(|p| &p.engine) {
        None => track.synth.release.max(0.001) as f64,
        Some(PluginEngine::Guitar(g)) => guitar::release(g),
        Some(PluginEngine::Drums(kit)) => kit
            .pads
            .iter()
            .map(|p| drums::length(&p.sound))
            .fold(0.0, f64::max),
    }
}

/// The points of a controller's `lane` after `from` and before `to` beats.
fn points_between(lane: &[ControlPoint], from: f64, to: f64) -> &[ControlPoint] {
    let a = lane.partition_point(|p| p.at <= from);
    let b = lane.partition_point(|p| p.at < to).max(a);
    &lane[a..b]
}

/// Plays the notes of MIDI clip `m` that start before beat `cut` of it, the clip starting on beat
/// `clip_start`, through the track's synth or plugin.
#[allow(clippy::too_many_arguments)]
fn render_notes(
    project: &Project,
    track: &Track,
    m: &MidiClip,
    clip_start: f64,
    cut: f64,
    t0: f64,
    sr: f64,
    l: &mut [f32],
    r: &mut [f32],
) {
    let start = project.beats_to_secs(clip_start);
    let n = l.len();
    let t1 = t0 + n as f64 / sr;
    let frame = |t: f64| (((t - t0) * sr - 1e-6).ceil().max(0.0) as usize).min(n);
    let clip_end = project.beats_to_secs(clip_start + cut);
    if clip_end + tail_secs(track) <= t0 || start >= t1 {
        return;
    }
    let engine = track.plugin.as_ref().map(|p| &p.engine);
    for note in &m.notes {
        if note.start >= cut || note.length <= 0.0 {
            continue;
        }
        let on = project.beats_to_secs(clip_start + note.start);
        if on >= t1 {
            continue;
        }
        // Let go, or later when the sustain pedal holds it.
        let end = note.start + note.length.min(cut - note.start);
        let end = m.controls.released(end).map_or(cut, |at| at.min(cut)).max(end);
        let gate = project.beats_to_secs(clip_start + end) - on;
        let velocity = note.velocity as f64 / 127.0;
        let secs = |at: f64| project.beats_to_secs(clip_start + at) - on;
        let after = |lane| points_between(lane, note.start, cut);
        let bends = if m.controls.pitch_bend.is_empty() {
            Vec::new()
        } else {
            let first = m.controls.value(Controller::PitchBend, note.start) as f64 * BEND_SEMITONES;
            synth::Expression::bends(
                first,
                after(&m.controls.pitch_bend)
                    .iter()
                    .map(|p| (secs(p.at), p.value as f64 * BEND_SEMITONES)),
            )
        };
        let modulation: Vec<(f64, f64)> = if m.controls.modulation.is_empty() {
            Vec::new()
        } else {
            let first = m.controls.value(Controller::Modulation, note.start) as f64;
            std::iter::once((0.0, first))
                .chain(
                    after(&m.controls.modulation)
                        .iter()
                        .map(|p| (secs(p.at), p.value as f64)),
                )
                .collect()
        };
        let expr = synth::Expression {
            bend: &bends,
            modulation: &modulation,
        };
        match engine {
            None => {
                let synth = &track.synth;
                let off = on + gate + synth.release.max(0.001) as f64;
                if off <= t0 {
                    continue;
                }
                let level = db_to_gain(synth.gain_db) as f64;
                let (a, b) = (frame(on), frame(off));
                let from = t0 + a as f64 / sr - on;
                synth::render_voice(
                    synth,
                    note.pitch,
                    velocity,
                    gate,
                    sr,
                    from,
                    level,
                    &expr,
                    &mut l[a..b],
                    &mut r[a..b],
                );
            }
            Some(PluginEngine::Guitar(g)) => {
                let off = on + gate + guitar::release(g);
                if off <= t0 {
                    continue;
                }
                for i in frame(on)..frame(off) {
                    let t = t0 + i as f64 / sr - on;
                    let v = guitar::voice_bent(g, note.pitch, velocity, t, gate, sr, expr.bent(t)) as f32;
                    l[i] += v;
                    r[i] += v;
                }
            }
            Some(PluginEngine::Drums(kit)) => {
                let Some(pad) = kit.pad(note.pitch) else { continue };
                let mut off = on + drums::length(&pad.sound);
                if off <= t0 {
                    continue;
                }
                // The next hit in the same choke group cuts this one off.
                const CHOKE_FADE: f64 = 0.005;
                let choke = (pad.choke != 0)
                    .then(|| {
                        m.notes
                            .iter()
                            .filter(|o| o.start > note.start && o.start < cut)
                            .filter(|o| kit.pad(o.pitch).is_some_and(|p| p.choke == pad.choke))
                            .map(|o| project.beats_to_secs(clip_start + o.start))
                            .fold(f64::INFINITY, f64::min)
                    })
                    .filter(|at| at.is_finite());
                if let Some(at) = choke {
                    off = off.min(at + CHOKE_FADE);
                }
                let gain = velocity * db_to_gain(pad.gain_db + kit.gain_db) as f64;
                let hit = drums::Hit {
                    velocity,
                    seed: note.start.to_bits() ^ ((note.pitch as u64) << 56),
                };
                let pan = pad.pan.clamp(-1.0, 1.0) as f64;
                let (gl, gr) = (gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0));
                for i in frame(on)..frame(off) {
                    let now = t0 + i as f64 / sr;
                    let (a, b) = drums::voice(&pad.sound, now - on, sr, hit);
                    let fade = choke.map_or(1.0, |at| (1.0 - (now - at) / CHOKE_FADE).clamp(0.0, 1.0));
                    l[i] += (a * gl * fade) as f32;
                    r[i] += (b * gr * fade) as f32;
                }
            }
        }
    }
}

/// The metronome's sound `t` seconds into a click, on the first beat of a bar when `downbeat`.
fn click_sample(sound: ClickSound, downbeat: bool, t: f64) -> f64 {
    use std::f64::consts::TAU;
    match sound {
        ClickSound::Click => {
            let hz = if downbeat { 1600.0 } else { 1000.0 };
            (t * hz * TAU).sin() * (-t * 80.0).exp() * 0.5
        }
        ClickSound::Woodblock => {
            // A hollow knock: two inharmonic partials that die away fast.
            let hz = if downbeat { 1250.0 } else { 900.0 };
            let body = (t * hz * TAU).sin() + 0.4 * (t * hz * 2.76 * TAU).sin() * (-t * 90.0).exp();
            body * (-t * 140.0).exp() * 0.5
        }
        ClickSound::Beep => {
            let hz = if downbeat { 1760.0 } else { 880.0 };
            // Flat for most of its length, with 3 ms edges so it doesn't click.
            let edge = (t / 0.003).min((CLICK - t) / 0.003).clamp(0.0, 1.0);
            (t * hz * TAU).sin() * edge * 0.3
        }
    }
}

/// How long each metronome click lasts, in seconds.
const CLICK: f64 = 0.05;

/// Adds a click of `sound` that starts at `at` seconds to the block of `l.len()` frames from `t0`.
#[allow(clippy::too_many_arguments)]
fn add_click(
    sound: ClickSound,
    downbeat: bool,
    at: f64,
    t0: f64,
    sr: f64,
    level: f32,
    l: &mut [f32],
    r: &mut [f32],
) {
    let n = l.len();
    let from = (((at - t0) * sr).ceil().max(0.0) as usize).min(n);
    let to = (((at + CLICK - t0) * sr).ceil().max(0.0) as usize).min(n);
    for i in from..to {
        let t = t0 + i as f64 / sr - at;
        let v = click_sample(sound, downbeat, t) as f32 * level;
        l[i] += v;
        r[i] += v;
    }
}

/// The audio input as it arrives, interleaved frames of `channels` channels, played through the
/// tracks that monitor it (see [`Project::monitored_tracks`]), each its own channels of it.
#[derive(Debug, Clone, Copy)]
pub struct Live<'a> {
    pub samples: &'a [f32],
    pub channels: usize,
}

impl Live<'_> {
    /// Adds the channels `track` takes to `l` and `r`: a stereo pair to each side, one channel to
    /// both.
    fn add_to(&self, track: &Track, l: &mut [f32], r: &mut [f32]) {
        let channels = self.channels.max(1);
        let picked = track.input.channels(channels);
        let (a, b) = (picked[0], *picked.last().expect("one at least"));
        for (i, frame) in self.samples.chunks_exact(channels).take(l.len()).enumerate() {
            l[i] += frame[a];
            r[i] += frame[b];
        }
    }
}

/// When a live note on `track` has died away, in seconds after it was pressed.
fn live_note_end(track: &Track, note: &LiveNote) -> f64 {
    match track.plugin.as_ref().map(|p| &p.engine) {
        None => note.gate + track.synth.release.max(0.001) as f64,
        Some(PluginEngine::Guitar(g)) => note.gate + guitar::release(g),
        Some(PluginEngine::Drums(kit)) => kit.pad(note.pitch).map_or(0.0, |p| drums::length(&p.sound)),
    }
}

/// Adds the live notes played on `track` to its block, each from where it has got to.
fn render_live_notes(
    track: &Track,
    notes: &[LiveNote],
    controls: [f32; 3],
    sr: f64,
    l: &mut [f32],
    r: &mut [f32],
) {
    let n = l.len();
    let ratio = 2f64.powf(controls[Controller::PitchBend as usize] as f64 * BEND_SEMITONES / 12.0);
    let modulation = [(0.0, controls[Controller::Modulation as usize] as f64)];
    for note in notes.iter().filter(|v| v.track == track.id) {
        let k = (((live_note_end(track, note) - note.age) * sr).ceil().max(0.0) as usize).min(n);
        let bend = [
            synth::Bend {
                t: 0.0,
                ratio: 1.0,
                bent: 0.0,
            },
            synth::Bend {
                t: note.age,
                ratio,
                bent: note.bent,
            },
        ];
        let expr = synth::Expression {
            bend: &bend,
            modulation: if modulation[0].1 > 0.0 { &modulation } else { &[] },
        };
        match track.plugin.as_ref().map(|p| &p.engine) {
            None => {
                let synth = &track.synth;
                let level = db_to_gain(synth.gain_db) as f64;
                synth::render_voice(
                    synth,
                    note.pitch,
                    note.velocity,
                    note.gate,
                    sr,
                    note.age,
                    level,
                    &expr,
                    &mut l[..k],
                    &mut r[..k],
                );
            }
            Some(PluginEngine::Guitar(g)) => {
                for i in 0..k {
                    let t = note.age + i as f64 / sr;
                    let bent = expr.bent(t);
                    let v = guitar::voice_bent(g, note.pitch, note.velocity, t, note.gate, sr, bent) as f32;
                    l[i] += v;
                    r[i] += v;
                }
            }
            Some(PluginEngine::Drums(kit)) => {
                let Some(pad) = kit.pad(note.pitch) else { continue };
                let gain = note.velocity * db_to_gain(pad.gain_db + kit.gain_db) as f64;
                let pan = pad.pan.clamp(-1.0, 1.0) as f64;
                let (gl, gr) = (gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0));
                let hit = drums::Hit {
                    velocity: note.velocity,
                    seed: note.seed,
                };
                for i in 0..k {
                    let (a, b) = drums::voice(&pad.sound, note.age + i as f64 / sr, sr, hit);
                    l[i] += (a * gl) as f32;
                    r[i] += (b * gr) as f32;
                }
            }
        }
    }
}

/// The clicks before a recording starts: `beats` beats of `beat_secs` seconds, the first of every
/// `beats_per_bar` accented.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CountIn {
    pub beats: u32,
    pub beat_secs: f64,
    pub beats_per_bar: u32,
}

impl CountIn {
    /// `bars` bars in the tempo and time signature at `beat`, or none for no bars.
    pub fn new(project: &Project, beat: f64, bars: u32) -> Option<Self> {
        let beats_per_bar = project.beats_per_bar_at(beat).max(1);
        (bars > 0).then(|| Self {
            beats: bars * beats_per_bar,
            beat_secs: 60.0 / project.bpm_at(beat),
            beats_per_bar,
        })
    }

    pub fn secs(&self) -> f64 {
        self.beats as f64 * self.beat_secs
    }
}

/// Adds the count-in's clicks to `l.len()` frames from `elapsed` seconds into it, in the
/// metronome's sound and at its level, whether or not the metronome is on.
pub fn add_count_in(project: &Project, count: CountIn, elapsed: f64, sr: f64, l: &mut [f32], r: &mut [f32]) {
    let settings = project.click;
    let level = db_to_gain(project.master.volume_db) * db_to_gain(settings.volume_db);
    let t1 = elapsed + l.len() as f64 / sr;
    let first = ((elapsed - CLICK) / count.beat_secs).ceil().max(0.0) as u32;
    for beat in first..count.beats {
        let at = beat as f64 * count.beat_secs;
        if at >= t1 {
            break;
        }
        let downbeat = settings.accent && beat % count.beats_per_bar.max(1) == 0;
        add_click(settings.sound, downbeat, at, elapsed, sr, level, l, r);
    }
}

fn add_metronome(project: &Project, t0: f64, sr: f64, level: f32, l: &mut [f32], r: &mut [f32]) {
    let settings = project.click;
    let level = level * db_to_gain(settings.volume_db);
    let t1 = t0 + l.len() as f64 / sr;
    // Each beat clicks when the tempo map puts it, so a click still sounding from the last block
    // is finished.
    let first = project.secs_to_beats(t0 - CLICK).ceil().max(0.0) as i64;
    let mut beat = first;
    loop {
        let at = project.beats_to_secs(beat as f64);
        if at >= t1 {
            break;
        }
        let downbeat = settings.accent && project.bar_at(beat as f64).start == beat as f64;
        add_click(settings.sound, downbeat, at, t0, sr, level, l, r);
        beat += 1;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use audio3ditor_types::{
        AudioClip, AudioData, Clip, DrumKit, DrumPad, DrumSound, Effect, EffectKind, FadeCurve, Guitar, Note,
        Source,
    };

    use audio3ditor_types::gain_to_db;

    use super::*;

    #[test]
    fn metronome_settings() {
        let mut p = Project {
            metronome: true,
            ..Project::default()
        };
        // At a rate high enough for the clicks' pitches.
        let render = |p: &Project, at: f64| {
            let mut e = Engine::new(48_000);
            let (mut l, mut r) = (vec![0.0; 2400], vec![0.0; 2400]);
            e.render(p, at, &mut l, &mut r, None);
            l
        };
        // 120 BPM: beats at 0, 0.5, 1 and 1.5 s; the bar starts at 0.
        let peak = |p: &Project, at: f64| render(p, at).iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let loud = peak(&p, 0.0);
        assert!(loud > 0.1);
        p.click.volume_db = -20.0;
        assert!((peak(&p, 0.0) / loud - 0.1).abs() < 0.01, "-20 dB is a tenth");

        // The accent makes the downbeat a different pitch from the other beats.
        let zero_crossings = |p: &Project, at: f64| {
            render(p, at)
                .windows(2)
                .filter(|w| (w[0] > 0.0) != (w[1] > 0.0))
                .count()
        };
        for sound in ClickSound::ALL {
            p.click.sound = sound;
            p.click.accent = true;
            assert!(zero_crossings(&p, 0.0) > zero_crossings(&p, 0.5), "{sound:?}");
            p.click.accent = false;
            assert_eq!(zero_crossings(&p, 0.0), zero_crossings(&p, 0.5), "{sound:?}");
        }
    }

    #[test]
    fn the_metronome_accents_the_first_beat_of_every_bar() {
        let mut p = Project {
            metronome: true,
            ..Project::default()
        };
        p.click.accent = true;
        // 4/4 for a bar, then 3/4: bars start on beats 0, 4, 7 and 10.
        p.set_meter(1, 3);
        let crossings = |p: &Project, beat: f64| {
            let mut e = Engine::new(48_000);
            let (mut l, mut r) = (vec![0.0; 2400], vec![0.0; 2400]);
            e.render(p, p.beats_to_secs(beat), &mut l, &mut r, None);
            l.windows(2).filter(|w| (w[0] > 0.0) != (w[1] > 0.0)).count()
        };
        let accent = crossings(&p, 0.0);
        let plain = crossings(&p, 1.0);
        assert!(accent > plain);
        for beat in [4.0, 7.0, 10.0] {
            assert_eq!(crossings(&p, beat), accent, "beat {beat}");
        }
        for beat in [5.0, 6.0, 8.0, 9.0] {
            assert_eq!(crossings(&p, beat), plain, "beat {beat}");
        }
    }

    #[test]
    fn counts_in_a_bar_of_the_time_signature_where_recording_starts() {
        let mut p = Project::default();
        p.click.accent = true;
        // Two bars of 4/4, then 3/4 from beat 8.
        p.set_meter(2, 3);
        assert_eq!(CountIn::new(&p, 8.0, 0), None);
        let count = CountIn::new(&p, 8.0, 1).unwrap();
        assert_eq!((count.beats, count.beats_per_bar), (3, 3));
        assert!((count.secs() - 1.5).abs() < 1e-9);
        let sr = 48_000.0;
        let frames = (count.secs() * sr) as usize;
        let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
        // In uneven blocks, as the output callback renders it.
        let mut done = 0;
        while done < frames {
            let n = 700.min(frames - done);
            let elapsed = done as f64 / sr;
            add_count_in(
                &p,
                count,
                elapsed,
                sr,
                &mut l[done..done + n],
                &mut r[done..done + n],
            );
            done += n;
        }
        let onsets: Vec<usize> = (1..frames)
            .filter(|&i| {
                l[i] != 0.0 && l[i - 1] == 0.0 && l[i.saturating_sub(500)..i].iter().all(|&v| v == 0.0)
            })
            .collect();
        assert_eq!(onsets.len(), 3, "{onsets:?}");
        for (k, &at) in onsets.iter().enumerate() {
            assert!(at.abs_diff(k * 24_000) <= 1, "click {k} at {at}");
        }
        let crossings = |from: usize| {
            l[from..from + 2400]
                .windows(2)
                .filter(|w| (w[0] > 0.0) != (w[1] > 0.0))
                .count()
        };
        assert!(crossings(0) > crossings(24_000));
        assert_eq!(crossings(24_000), crossings(48_000));
    }

    #[test]
    fn plays_live_input_through_its_track() {
        let mut p = project_with_tone();
        p.metronome = true;
        let track = p.tracks[0].id;
        p.track_mut(track).unwrap().volume_db = -6.0;
        let gain = db_to_gain(-6.0);
        // The clip plays from beat 2, one second in at 120 BPM.
        let at = p.beats_to_secs(2.0) + 0.1;
        // Three channels of input: 0.25, 0.5 and 0.125.
        use audio3ditor_types::TrackInput;
        let input: Vec<f32> = [0.25f32, 0.5, 0.125].repeat(256);
        let live = |playing| {
            (
                playing,
                Some(Live {
                    samples: &input,
                    channels: 3,
                }),
            )
        };
        let render = |e: &mut Engine, p: &Project, (playing, live): (bool, Option<Live>)| {
            let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
            e.render_live(p, at, &mut l, &mut r, None, playing, live);
            (l[200], r[200])
        };
        let mut e = Engine::new(48_000);
        // Not armed and monitoring, nothing.
        assert_eq!(render(&mut e, &p, live(false)), (0.0, 0.0));
        let t = p.track_mut(track).unwrap();
        (t.armed, t.monitor) = (true, true);
        // Stopped, only the input sounds, channels 1 and 2 through the track's fader.
        let (l, r) = render(&mut e, &p, live(false));
        assert!((l - 0.25 * gain).abs() < 1e-4 && (r - 0.5 * gain).abs() < 1e-4);
        // Playing, the clip too.
        assert!((render(&mut e, &p, live(true)).0 - 0.75 * gain).abs() < 1e-4);
        assert!((render(&mut e, &p, (true, None)).0 - 0.5 * gain).abs() < 1e-4);
        // Another track takes channel 3 alone, to both sides.
        let other = p.add_track(TrackKind::Audio);
        let t = p.track_mut(other).unwrap();
        (t.armed, t.monitor) = (true, true);
        t.input = TrackInput {
            first: 2,
            stereo: false,
        };
        p.track_mut(track).unwrap().mute = true;
        assert_eq!(render(&mut e, &p, live(false)), (0.125, 0.125));
    }

    #[test]
    fn the_sustain_pedal_and_pitch_bend_play_in_clips_and_live() {
        // A quarter-beat note at 120 BPM, an eighth of a second, with a short release.
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Instrument);
        p.track_mut(track).unwrap().synth.release = 0.01;
        let note = Note {
            pitch: 69,
            velocity: 100,
            start: 0.0,
            length: 0.25,
        };
        let mut m = MidiClip::new(4.0, vec![note]);
        let point = |at, value| ControlPoint { at, value };
        let play = |m: &MidiClip| {
            let mut p = p.clone();
            p.track_mut(track).unwrap().clips.push(Clip {
                id: 50,
                name: "m".into(),
                start: 0.0,
                kind: ClipKind::Midi(m.clone()),
            });
            let (mut l, mut r) = (vec![0.0; 48_000], vec![0.0; 48_000]);
            Engine::new(48_000).render(&p, 0.0, &mut l, &mut r, None);
            l
        };
        let loud = |l: &[f32], from: usize| l[from..from + 2400].iter().any(|v| v.abs() > 0.01);
        // Half a second in, the note has gone; with the pedal down to beat 1.5 it still sounds.
        assert!(!loud(&play(&m), 24_000));
        m.controls.sustain = vec![point(0.0, 1.0), point(1.5, 0.0)];
        let held = play(&m);
        assert!(loud(&held, 24_000));
        assert!(!loud(&held, 38_000), "the pedal came up at beat 1.5");

        // Bent up a whole tone from the start: as many crossings as a B.
        let crossings = |l: &[f32]| l[..4800].windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        m.controls.sustain.clear();
        m.notes[0].length = 0.25;
        m.controls.pitch_bend = vec![point(0.0, 1.0)];
        let bent = crossings(&play(&m));
        m.controls.pitch_bend.clear();
        m.notes[0].pitch = 71;
        assert_eq!(bent, crossings(&play(&m)));

        // Live: let go with the pedal down, the key sounds on until it comes up.
        let mut e = Engine::new(48_000);
        let block = |e: &mut Engine| {
            let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
            e.render_live(&p, 0.0, &mut l, &mut r, None, false, None);
            l.iter().any(|v| v.abs() > 0.01)
        };
        e.control(track, Controller::Sustain, 1.0);
        e.note_on(track, 60, 100);
        e.note_off(60);
        assert!(block(&mut e) && block(&mut e));
        e.control(track, Controller::Sustain, 0.0);
        block(&mut e);
        assert!(!e.has_live_notes());
    }

    #[test]
    fn a_live_note_sounds_as_the_same_note_in_a_clip() {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Instrument);
        p.track_mut(track).unwrap().synth.release = 0.2;
        let mut clip = p.clone();
        // One beat at 120 BPM: half a second.
        let note = Note {
            pitch: 60,
            velocity: 100,
            start: 0.0,
            length: 1.0,
        };
        clip.track_mut(track).unwrap().clips.push(Clip {
            id: 50,
            name: "notes".into(),
            start: 0.0,
            kind: ClipKind::Midi(MidiClip::new(4.0, vec![note])),
        });
        let frames = 48_000;
        let mut expected = (vec![0.0; frames], vec![0.0; frames]);
        Engine::new(48_000).render(&clip, 0.0, &mut expected.0, &mut expected.1, None);

        let mut e = Engine::new(48_000);
        let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
        e.note_on(track, 60, 100);
        for (k, (l, r)) in l.chunks_mut(480).zip(r.chunks_mut(480)).enumerate() {
            if k == 50 {
                e.note_off(60);
            }
            // Stopped: the song is silent, the note isn't.
            e.render_live(&p, 3.0, l, r, None, false, None);
        }
        assert!(expected.0.iter().any(|&v| v.abs() > 0.01));
        for i in 0..frames {
            assert!(
                (l[i] - expected.0[i]).abs() < 1e-5,
                "frame {i}: {} vs {}",
                l[i],
                expected.0[i]
            );
        }
        // Released for longer than its release, it has gone.
        assert!(!e.has_live_notes());
    }

    /// A project whose one audio clip plays `secs` of a 440 Hz sine from beat 0.
    fn project_with_sine(secs: f64) -> (Project, Id) {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Audio);
        let rate = 48_000;
        let sine = (0..(secs * rate as f64) as usize)
            .map(|i| (i as f64 / rate as f64 * 440.0 * std::f64::consts::TAU).sin() as f32 * 0.5)
            .collect();
        p.sources.insert(
            7,
            Source {
                id: 7,
                name: "sine".into(),
                data: Arc::new(AudioData {
                    sample_rate: rate,
                    channels: vec![sine],
                }),
            },
        );
        let clip = p.alloc_id();
        p.track_mut(track).unwrap().clips.push(Clip {
            id: clip,
            name: "sine".into(),
            start: 0.0,
            kind: ClipKind::Audio(AudioClip::new(7, secs)),
        });
        (p, clip)
    }

    /// How often the signal crosses zero going up in `l`, per second at 48 kHz.
    fn frequency(l: &[f32]) -> f64 {
        let ups = l.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        ups as f64 * 48_000.0 / l.len() as f64
    }

    #[test]
    fn repeating_clips_play_like_copies_of_them() {
        // A second at 48 kHz, in blocks of 512 frames.
        let play = |p: &Project| {
            let mut e = Engine::new(48_000);
            let (mut l, mut r) = (vec![0.0; 48_000], vec![0.0; 48_000]);
            for (k, (l, r)) in l.chunks_mut(512).zip(r.chunks_mut(512)).enumerate() {
                e.render(p, (k * 512) as f64 / 48_000.0, l, r, None);
            }
            l
        };
        let same = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        // Copies of `clip` for the times it repeats after the first, each `part` of it.
        let copies = |p: &mut Project, clip: Id, parts: &[f64]| {
            let tempo = p.tempo();
            let (t, _) = p.find_clip(clip).unwrap();
            let original = p.clip(clip).unwrap().clone();
            for (time, part) in parts.iter().enumerate() {
                let mut copy = original.clone();
                copy.id = p.alloc_id();
                copy.start = original.end_after(&tempo, time as f64 + 1.0);
                copy.set_repeat(1.0);
                if let ClipKind::Midi(m) = &mut copy.kind {
                    m.length *= part;
                }
                p.tracks[t].clips.push(copy);
            }
            p.clip_mut(clip).unwrap().set_repeat(1.0);
        };

        // A quarter of a second of sine, three times.
        let (mut p, clip) = project_with_sine(0.25);
        p.clip_mut(clip).unwrap().set_repeat(3.0);
        let looped = play(&p);
        assert!(
            looped[36_100..].iter().all(|&v| v == 0.0),
            "it stops after three times"
        );
        copies(&mut p, clip, &[1.0, 1.0]);
        assert!(same(&looped, &play(&p)) < 1e-6);

        // A beat of notes, two and a half times: the last time stops halfway through it.
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Instrument);
        let clip = p.alloc_id();
        let note = |start| Note {
            pitch: 69,
            velocity: 100,
            start,
            length: 0.25,
        };
        p.track_mut(track).unwrap().clips.push(Clip {
            id: clip,
            name: "m".into(),
            start: 0.0,
            kind: ClipKind::Midi(MidiClip::new(1.0, vec![note(0.0), note(0.5)])),
        });
        p.clip_mut(clip).unwrap().set_repeat(2.5);
        assert_eq!(p.clip_end(p.clip(clip).unwrap()), 2.5);
        let looped = play(&p);
        copies(&mut p, clip, &[1.0, 0.5]);
        assert!(same(&looped, &play(&p)) < 1e-6);
        // The note half a beat into the last time is cut.
        assert_eq!(p.tracks[0].clips.len(), 3);
    }

    #[test]
    fn the_phase_vocoder_keeps_a_chord_steady_when_stretched() {
        use audio3ditor_types::StretchMode;
        // A second of C major at 48 kHz.
        let rate = 48_000;
        let chord = [261.63, 329.63, 392.0];
        let samples: Vec<f32> = (0..rate)
            .map(|i| {
                let t = i as f64 / rate as f64;
                chord
                    .iter()
                    .map(|f| (t * f * std::f64::consts::TAU).sin() * 0.2)
                    .sum::<f64>() as f32
            })
            .collect();
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Audio);
        p.sources.insert(
            7,
            Source {
                id: 7,
                name: "chord".into(),
                data: Arc::new(AudioData {
                    sample_rate: rate as u32,
                    channels: vec![samples],
                }),
            },
        );
        let mut clip = AudioClip::new(7, 1.0);
        (clip.stretch, clip.stretch_mode) = (2.0, StretchMode::Tonal);
        p.track_mut(track).unwrap().clips.push(Clip {
            id: 9,
            name: "chord".into(),
            start: 0.0,
            kind: ClipKind::Audio(clip),
        });
        let play = |p: &Project, block: usize| {
            let mut e = Engine::new(48_000);
            let (mut l, mut r) = (vec![0.0; 96_000], vec![0.0; 96_000]);
            for (k, (l, r)) in l.chunks_mut(block).zip(r.chunks_mut(block)).enumerate() {
                e.render(p, (k * block) as f64 / 48_000.0, l, r, None);
            }
            l
        };
        let out = play(&p, 512);
        // The same in any blocks.
        let other = play(&p, 300);
        let worst = out
            .iter()
            .zip(&other)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 1e-4, "blocks differ by {worst}");

        // Twice as long, its level steady within 1 dB through the middle.
        let rms: Vec<f32> = out[12_000..84_000]
            .chunks(2400)
            .map(|c| (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt())
            .collect();
        let (low, high) = rms
            .iter()
            .fold((f32::MAX, 0.0f32), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(high / low < 1.122, "level wavers from {low} to {high}");

        // The chord's notes stay where they were, all the way through.
        let peaks = |at: usize, len: usize| {
            let db = spectrum::spectrum_db(&out[at..at + len]);
            let hz = |k: usize| k as f64 * 48_000.0 / len as f64;
            let mut found: Vec<(f32, f64)> = (1..db.len() - 1)
                .filter(|&k| db[k] > db[k - 1] && db[k] >= db[k + 1])
                .map(|k| (db[k], hz(k)))
                .collect();
            found.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut top: Vec<f64> = found.iter().take(3).map(|f| f.1).collect();
            top.sort_by(f64::total_cmp);
            top
        };
        for at in [16_000, 40_000, 64_000] {
            let top = peaks(at, 16_384);
            for (found, want) in top.iter().zip(chord) {
                assert!((found - want).abs() < 4.0, "at {at}: {top:?}");
            }
        }

        // An octave up at the same speed: the notes twice as high.
        if let ClipKind::Audio(a) = &mut p.clip_mut(9).unwrap().kind {
            (a.stretch, a.pitch) = (1.0, 12.0);
        }
        let out = play(&p, 512);
        let db = spectrum::spectrum_db(&out[8_000..8_000 + 16_384]);
        let k = |hz: f64| (hz * 16_384.0 / 48_000.0).round() as usize;
        for f in chord {
            assert!(db[k(f * 2.0)] > db[k(f)] + 30.0, "{f} Hz not an octave up");
        }
    }

    #[test]
    fn stretches_and_shifts_the_pitch_of_audio_clips() {
        let (mut p, clip) = project_with_sine(1.0);
        let set = |p: &mut Project, f: &dyn Fn(&mut AudioClip)| {
            if let ClipKind::Audio(a) = &mut p.clip_mut(clip).unwrap().kind {
                f(a);
            }
        };
        // Three seconds, in blocks of `block` frames.
        let render = |p: &Project, block: usize| {
            let mut e = Engine::new(48_000);
            let (mut l, mut r) = (vec![0.0; 144_000], vec![0.0; 144_000]);
            for (k, (l, r)) in l.chunks_mut(block).zip(r.chunks_mut(block)).enumerate() {
                e.render(p, (k * block) as f64 / 48_000.0, l, r, None);
            }
            l
        };
        // Twice as long, at the same pitch, and the same in any blocks.
        set(&mut p, &|a| a.stretch = 2.0);
        let l = render(&p, 512);
        let other = render(&p, 700);
        let diff = l
            .iter()
            .zip(&other)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        // Within the rounding of where the source ends.
        assert!(diff < 1e-4, "{diff}");
        let f = frequency(&l[4_800..91_200]);
        assert!((f - 440.0).abs() < 5.0, "{f} Hz");
        // Steady in level, without the grains beating against each other.
        for (k, w) in l[..95_000].chunks(480).enumerate() {
            let level = w.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!((level - 0.5).abs() < 0.03, "level {level} at {} ms", k * 10);
        }
        assert!(l[96_001..].iter().all(|&v| v == 0.0), "it ends after two seconds");
        assert_eq!(p.clip_end(p.clip(clip).unwrap()), 4.0);

        // An octave up, as long as before, keeping the attack.
        set(&mut p, &|a| (a.stretch, a.pitch) = (1.0, 12.0));
        let l = render(&p, 512);
        let f = frequency(&l[4_800..43_200]);
        assert!((f - 880.0).abs() < 10.0, "{f} Hz");
        assert!(l[48_100..].iter().all(|&v| v == 0.0));
        let first = 0.5 * (10.0 / 48_000.0 * 880.0 * std::f64::consts::TAU).sin() as f32;
        assert!((l[10] - first).abs() < 1e-3);
    }

    fn project_with_tone() -> Project {
        let mut p = Project::default();
        let track = p.add_track(TrackKind::Audio);
        let data = AudioData {
            sample_rate: 1000,
            channels: vec![vec![0.5; 1000]],
        };
        p.sources.insert(
            7,
            Source {
                id: 7,
                name: "dc".into(),
                data: Arc::new(data),
            },
        );
        p.track_mut(track).unwrap().clips.push(Clip {
            id: 9,
            name: "dc".into(),
            start: 2.0,
            kind: ClipKind::Audio(AudioClip::new(7, 0.5)),
        });
        p
    }

    fn render(p: &Project, start: f64, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let mut e = Engine::new(1000);
        let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
        e.render(p, start, &mut l, &mut r, None);
        (l, r)
    }

    /// Adds an audio track playing `level` from `start` beats for `secs` seconds, at 1 kHz.
    #[test]
    fn gain_envelopes_shape_the_level_through_a_clip() {
        let mut p = Project::default();
        let track = dc_track(&mut p, 0.5, 0.0, 1.0);
        let plain = render(&p, 0.0, 1000).0;
        let clip = p.track(track).unwrap().clips[0].id;
        let ClipKind::Audio(a) = &mut p.clip_mut(clip).unwrap().kind else {
            unreachable!()
        };
        a.envelope = vec![
            audio3ditor_types::GainPoint { at: 0.25, db: 0.0 },
            audio3ditor_types::GainPoint { at: 0.75, db: -12.0 },
        ];
        let shaped = render(&p, 0.0, 1000).0;
        let ratio = |i: usize| shaped[i] / plain[i];
        assert!(
            (ratio(100) - 1.0).abs() < 1e-4,
            "the first point's level before it"
        );
        assert!((ratio(500) - db_to_gain(-6.0)).abs() < 1e-3, "halfway in dB");
        assert!(
            (ratio(900) - db_to_gain(-12.0)).abs() < 1e-4,
            "the last point's level after it"
        );
        // The points are in seconds of the source: a clip trimmed to start later keeps them there.
        let ClipKind::Audio(a) = &mut p.clip_mut(clip).unwrap().kind else {
            unreachable!()
        };
        a.offset = 0.5;
        a.length = 0.5;
        let trimmed = render(&p, 0.0, 1000).0;
        assert!((trimmed[0] / plain[0] - db_to_gain(-6.0)).abs() < 1e-3);
    }

    fn dc_track(p: &mut Project, level: f32, start: f64, secs: f64) -> Id {
        let track = p.add_track(TrackKind::Audio);
        let source = p.alloc_id();
        let frames = (secs * 1000.0) as usize;
        p.sources.insert(
            source,
            Source {
                id: source,
                name: "dc".into(),
                data: Arc::new(AudioData {
                    sample_rate: 1000,
                    channels: vec![vec![level; frames]],
                }),
            },
        );
        let clip = p.alloc_id();
        p.track_mut(track).unwrap().clips.push(Clip {
            id: clip,
            name: "dc".into(),
            start,
            kind: ClipKind::Audio(AudioClip::new(source, secs)),
        });
        track
    }

    fn ducker(sidechain: Option<Id>) -> Effect {
        Effect {
            enabled: true,
            kind: EffectKind::Compressor {
                threshold_db: -20.0,
                ratio: 10.0,
                attack_ms: 0.1,
                release_ms: 20.0,
                makeup_db: 0.0,
                sidechain,
            },
        }
    }

    #[test]
    fn automation_moves_volume_and_pan_the_same_however_it_is_rendered() {
        use audio3ditor_types::{AutomationLane, AutomationParam, AutomationPoint};
        let mut p = Project::default();
        // 120 bpm: two beats a second.
        let t = dc_track(&mut p, 0.5, 0.0, 4.0);
        let track = p.track_mut(t).unwrap();
        track.volume_db = 6.0;
        let mut volume = AutomationLane::new(AutomationParam::Volume);
        volume.points = vec![
            AutomationPoint {
                beat: 0.0,
                value: 0.0,
            },
            AutomationPoint {
                beat: 4.0,
                value: -40.0,
            },
        ];
        let mut pan = AutomationLane::new(AutomationParam::Pan);
        pan.points = vec![AutomationPoint {
            beat: 6.0,
            value: 1.0,
        }];
        track.automation = vec![volume, pan];
        let (l, r) = render(&p, 0.0, 4000);
        // Panned hard right all along: before its only point, the lane holds its value.
        assert!(l.iter().all(|&x| x == 0.0));
        // The volume follows the automation, not the fader.
        assert!((r[0] - 0.5).abs() < 1e-4, "{}", r[0]);
        assert!((r[1000] - 0.05).abs() < 1e-4, "-20 dB halfway: {}", r[1000]);
        assert!(
            (r[3000] - 0.005).abs() < 1e-5,
            "held after the last point: {}",
            r[3000]
        );
        // Started anywhere and in blocks of any size, the result is the same.
        let mut e = Engine::new(1000);
        let (mut l2, mut r2) = (vec![0.0; 4000], vec![0.0; 4000]);
        let mut at = 0;
        for size in [7, 300, 1, 999].into_iter().cycle() {
            if at >= 4000 {
                break;
            }
            let end = (at + size).min(4000);
            e.render(&p, at as f64 / 1000.0, &mut l2[at..end], &mut r2[at..end], None);
            at = end;
        }
        assert_eq!((l, r), (l2, r2));
    }

    #[test]
    fn automation_moves_effect_settings_the_same_however_it_is_rendered() {
        use audio3ditor_types::{AutomationLane, AutomationParam, AutomationPoint};
        let makeup = |db: f32| Effect {
            enabled: true,
            kind: EffectKind::Compressor {
                threshold_db: 0.0,
                ratio: 4.0,
                attack_ms: 1.0,
                release_ms: 50.0,
                makeup_db: db,
                sidechain: None,
            },
        };
        let mut p = Project::default();
        let t = dc_track(&mut p, 0.25, 0.0, 4.0);
        p.track_mut(t).unwrap().effects = vec![makeup(0.0)];
        let (plain, _) = render(&p, 0.0, 4000);
        let mut loud = p.clone();
        loud.track_mut(t).unwrap().effects = vec![makeup(12.0)];
        let (loud, _) = render(&loud, 0.0, 4000);

        // Makeup gain from 0 dB at beat 0 to 12 dB at beat 4 (two seconds at 120 bpm).
        let param = AutomationParam::Effect { slot: 0, param: 4 };
        let mut lane = AutomationLane::new(param);
        lane.points = vec![
            AutomationPoint {
                beat: 0.0,
                value: 0.0,
            },
            AutomationPoint {
                beat: 4.0,
                value: 12.0,
            },
        ];
        p.track_mut(t).unwrap().automation = vec![lane];
        let (l, r) = render(&p, 0.0, 4000);
        assert!(
            (l[10] - plain[10]).abs() < 1e-3,
            "starts at the knob's 0 dB: {}",
            l[10]
        );
        // Halfway, 6 dB up, give or take the step the settings move in.
        let half = l[1000] / plain[1000];
        assert!((half - db_to_gain(6.0)).abs() < 0.05, "{half}");
        assert!(
            l.windows(2).take(2000).all(|w| w[1] >= w[0] - 1e-6),
            "rises steadily"
        );
        assert!((l[3000] - loud[3000]).abs() < 1e-6, "held after the last point");

        // Started anywhere and in blocks of any size, the result is the same.
        let mut e = Engine::new(1000);
        let (mut l2, mut r2) = (vec![0.0; 4000], vec![0.0; 4000]);
        let mut at = 0;
        for size in [7, 300, 1, 999].into_iter().cycle() {
            if at >= 4000 {
                break;
            }
            let end = (at + size).min(4000);
            e.render(&p, at as f64 / 1000.0, &mut l2[at..end], &mut r2[at..end], None);
            at = end;
        }
        assert_eq!((l, r), (l2, r2));
    }

    /// The frames where sound starts after at least `gap` silent frames.
    fn onsets(x: &[f32], gap: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut quiet = gap;
        for (i, v) in x.iter().enumerate() {
            if v.abs() > 1e-4 {
                if quiet >= gap {
                    out.push(i);
                }
                quiet = 0;
            } else {
                quiet += 1;
            }
        }
        out
    }

    #[test]
    fn the_metronome_and_notes_follow_tempo_changes() {
        let mut p = Project::default();
        // 120 bpm for four beats (two seconds), then 60.
        p.set_tempo(4.0, 60.0);
        p.metronome = true;
        // Fast enough a rate that the click's tones don't fold onto silence.
        const SR: usize = 8000;
        let play = |p: &Project, from: usize, block: usize| {
            let mut e = Engine::new(SR as u32);
            let (mut l, mut r) = (vec![0.0; 8 * SR], vec![0.0; 8 * SR]);
            for at in (from..8 * SR).step_by(block) {
                let end = (at + block).min(8 * SR);
                e.render(p, at as f64 / SR as f64, &mut l[at..end], &mut r[at..end], None);
            }
            l
        };
        let l = play(&p, 0, 512);
        let clicks: Vec<usize> = onsets(&l, 800);
        let want = [0.0, 0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];
        assert_eq!(clicks.len(), want.len(), "{clicks:?}");
        for (got, want) in clicks.iter().zip(want) {
            let want = (want * SR as f64) as usize;
            assert!(got.abs_diff(want) <= 2, "a click at {got}, not {want}");
        }
        // Started in the middle, in odd blocks, it clicks in the same places.
        let l2 = play(&p, 20_000, 333);
        let worst = l[20_000..]
            .iter()
            .zip(&l2[20_000..])
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-4, "{worst}");

        // A note on beat 6 starts four seconds in and lasts a beat: a second.
        p.metronome = false;
        let t = p.add_track(TrackKind::Instrument);
        let note = Note {
            pitch: 60,
            velocity: 100,
            start: 2.0,
            length: 1.0,
        };
        let clip = p.alloc_id();
        p.track_mut(t).unwrap().clips.push(Clip {
            id: clip,
            name: "n".into(),
            start: 4.0,
            kind: ClipKind::Midi(MidiClip::new(4.0, vec![note])),
        });
        p.track_mut(t).unwrap().synth.release = 0.01;
        let (l, _) = render(&p, 0.0, 8000);
        assert!(l[..3999].iter().all(|v| *v == 0.0), "silent before");
        assert!(l[4002..4100].iter().any(|v| v.abs() > 1e-3), "playing");
        // The filter after the synth rings on a little.
        assert!(
            l[5100..].iter().all(|v| v.abs() < 1e-4),
            "over after a second and the release"
        );
        assert!(
            l[4900..4990].iter().any(|v| v.abs() > 1e-3),
            "still held at the end of the second"
        );
    }

    #[test]
    fn a_sidechained_bass_ducks_under_the_kick() {
        let mut p = Project::default();
        // The bass comes first, so the kick it listens to has to be mixed before it.
        let bass = dc_track(&mut p, 0.25, 0.0, 3.0);
        let kick = dc_track(&mut p, 1.0, 2.0, 0.2);
        p.track_mut(kick).unwrap().mute = true;
        p.track_mut(bass).unwrap().effects.push(ducker(Some(kick)));
        let (l, _) = render(&p, 0.0, 2000);
        assert!(
            (l[500] - 0.25).abs() < 1e-3,
            "untouched between kicks: {}",
            l[500]
        );
        assert!(l[1100] < 0.04, "ducked under the kick: {}", l[1100]);
        assert!((l[1600] - 0.25).abs() < 1e-3, "back after it: {}", l[1600]);

        // Listening to itself, the bass is compressed all the time.
        p.track_mut(bass).unwrap().effects[0] = ducker(None);
        let (l, _) = render(&p, 0.0, 2000);
        assert!((l[500] - 0.109).abs() < 0.005, "7.2 dB down: {}", l[500]);

        // A sidechain loop, or a track that no longer exists, still renders.
        p.track_mut(bass).unwrap().effects[0] = ducker(Some(kick));
        p.track_mut(kick).unwrap().effects.push(ducker(Some(bass)));
        p.track_mut(kick).unwrap().mute = false;
        let (l, _) = render(&p, 0.0, 2000);
        assert!(l.iter().all(|x| x.is_finite()));
        p.track_mut(bass).unwrap().effects[0] = ducker(Some(999));
        let (l, _) = render(&p, 0.0, 2000);
        assert!(
            (l[500] - 0.109).abs() < 0.005,
            "a missing key falls back to the bass itself"
        );
    }

    #[test]
    fn places_audio_clips_on_the_timeline() {
        let p = project_with_tone();
        // Beat 2 at 120 BPM is 1 s; the clip plays 0.5 s.
        let (l, r) = render(&p, 0.9, 700);
        assert_eq!(l[99], 0.0);
        assert_eq!(l[100], 0.5);
        assert_eq!(r[599], 0.5);
        assert_eq!(l[600], 0.0);
    }

    #[test]
    fn crossfades_overlapping_clips() {
        let mut p = project_with_tone();
        let track = &mut p.tracks[0];
        let mut second = track.clips[0].clone();
        second.id = 10;
        // Starts 0.2 s into the first clip (beat 2.4 = 1.2 s) and runs 0.5 s.
        second.start = 2.4;
        track.clips.push(second);
        assert!(close(crossfades(&p, &p.tracks[0], 0), (0.0, 0.3)));
        assert!(close(crossfades(&p, &p.tracks[0], 1), (0.3, 0.0)));

        // The same sound overlapped with a linear crossfade sums to a steady level.
        let (l, _) = render(&p, 1.0, 700);
        for (i, v) in l.iter().enumerate() {
            assert!((v - 0.5).abs() < 1e-3, "frame {i}: {v}");
        }

        // Equal power keeps the power steady instead: the middle is 3 dB up for one sound.
        for c in &mut p.tracks[0].clips {
            if let ClipKind::Audio(a) = &mut c.kind {
                a.fade_curve = FadeCurve::EqualPower;
            }
        }
        let (l, _) = render(&p, 1.0, 700);
        assert!((l[350] - 0.5 * std::f32::consts::SQRT_2).abs() < 1e-2);

        // A clip lying wholly inside another is not crossfaded.
        p.tracks[0].clips[1].start = 2.1;
        if let ClipKind::Audio(a) = &mut p.tracks[0].clips[1].kind {
            a.length = 0.1;
        }
        assert_eq!(crossfades(&p, &p.tracks[0], 0), (0.0, 0.0));
        assert_eq!(crossfades(&p, &p.tracks[0], 1), (0.0, 0.0));
    }

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
    }

    #[test]
    fn mute_solo_and_pan() {
        let mut p = project_with_tone();
        let other = p.add_track(TrackKind::Audio);
        p.track_mut(other).unwrap().solo = true;
        let (l, _) = render(&p, 1.0, 10);
        assert_eq!(l[0], 0.0, "a soloed track silences the others");
        p.track_mut(other).unwrap().solo = false;
        p.tracks[0].pan = 1.0;
        let (l, r) = render(&p, 1.0, 10);
        assert_eq!((l[0], r[0]), (0.0, 0.5));
        p.tracks[0].mute = true;
        let (_, r) = render(&p, 1.0, 10);
        assert_eq!(r[0], 0.0);
    }

    #[test]
    fn renders_midi_notes() {
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Instrument);
        p.track_mut(t).unwrap().clips.push(Clip {
            id: 1,
            name: "m".into(),
            start: 0.0,
            kind: ClipKind::Midi(MidiClip::new(
                4.0,
                vec![Note {
                    pitch: 69,
                    velocity: 127,
                    start: 1.0,
                    length: 1.0,
                }],
            )),
        });
        let mut e = Engine::new(48000);
        let (mut l, mut r) = (vec![0.0; 48000], vec![0.0; 48000]);
        e.render(&p, 0.0, &mut l, &mut r, None);
        assert!(l[..23990].iter().all(|v| *v == 0.0), "silent before the note");
        assert!(
            l[24000..30000].iter().any(|v| v.abs() > 0.01),
            "sounds during the note"
        );
    }

    fn plugin_track(engine: PluginEngine, notes: Vec<Note>) -> Project {
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Instrument);
        let track = p.track_mut(t).unwrap();
        track.plugin = Some(audio3ditor_types::PluginInstance {
            id: "test".into(),
            name: "Test".into(),
            version: "1".into(),
            engine,
        });
        track.clips.push(Clip {
            id: 1,
            name: "m".into(),
            start: 0.0,
            kind: ClipKind::Midi(MidiClip::new(8.0, notes)),
        });
        p
    }

    fn note(pitch: u8, start: f64) -> Note {
        Note {
            pitch,
            velocity: 127,
            start,
            length: 0.25,
        }
    }

    fn hat_kit() -> DrumKit {
        let hat = |note, decay| DrumPad {
            note,
            name: "Hat".into(),
            gain_db: 0.0,
            pan: 0.0,
            choke: 1,
            sound: DrumSound::Metal {
                tone_hz: 300.0,
                decay,
            },
        };
        DrumKit {
            gain_db: 0.0,
            room: 0.0,
            pads: vec![hat(42, 0.1), hat(46, 1.5)],
        }
    }

    #[test]
    fn plays_drum_pads_and_chokes_open_hats() {
        // At 120 BPM a beat is 0.5 s: the open hat at beat 0 is choked by the closed hat at beat 1.
        let p = plugin_track(
            PluginEngine::Drums(hat_kit()),
            vec![note(46, 0.0), note(42, 1.0), note(60, 2.0)],
        );
        let mut e = Engine::new(8000);
        let (mut l, mut r) = (vec![0.0; 16000], vec![0.0; 16000]);
        e.render(&p, 0.0, &mut l, &mut r, None);
        assert!(l[100..2000].iter().any(|v| v.abs() > 0.05), "the open hat sounds");
        assert!(
            l[3800..3990].iter().any(|v| v.abs() > 0.01),
            "and rings until choked"
        );
        assert!(
            l[4000 + 800 + 40..8000].iter().all(|v| v.abs() < 1e-3),
            "both have stopped once the closed hat fades"
        );
        assert!(
            l[8000..].iter().all(|v| *v == 0.0),
            "a note without a pad is silent"
        );
    }

    #[test]
    fn renders_guitar_through_the_amp() {
        let clean = plugin_track(
            PluginEngine::Guitar(Guitar::default()),
            vec![Note {
                velocity: 40,
                ..note(40, 0.0)
            }],
        );
        let mut driven = clean.clone();
        if let Some(plugin) = &mut driven.tracks[0].plugin {
            plugin.engine = PluginEngine::Guitar(Guitar {
                drive: 30.0,
                ..Guitar::default()
            });
        }
        let peak = |p: &Project| {
            let mut e = Engine::new(48000);
            let (mut l, mut r) = (vec![0.0; 9600], vec![0.0; 9600]);
            e.render(p, 0.0, &mut l, &mut r, None);
            assert_eq!(l, r);
            l.iter().fold(0.0f32, |a, v| a.max(v.abs()))
        };
        let (a, b) = (peak(&clean), peak(&driven));
        assert!(a > 0.01, "{a}");
        assert!(b > 1.5 * a, "drive brings a soft pick up: {b} > {a}");
    }

    #[test]
    fn folders_mix_their_tracks_as_a_bus() {
        let mut p = Project::default();
        let a = dc_track(&mut p, 0.25, 0.0, 1.0);
        let b = dc_track(&mut p, 0.125, 0.0, 1.0);
        dc_track(&mut p, 0.0625, 0.0, 1.0);
        let folder = p.add_track(TrackKind::Folder);
        for t in [a, b] {
            p.track_mut(t).unwrap().parent = Some(folder);
        }
        let at = |p: &Project| render(p, 0.0, 10).0[5];
        assert_eq!(at(&p), 0.4375, "everything plays");
        p.track_mut(folder).unwrap().volume_db = -96.0;
        assert!(
            (at(&p) - 0.0625).abs() < 1e-4,
            "the folder's fader turns its tracks down"
        );
        p.track_mut(folder).unwrap().volume_db = 0.0;
        p.track_mut(folder).unwrap().pan = 1.0;
        assert_eq!(at(&p), 0.0625, "it pans its tracks");
        assert_eq!(render(&p, 0.0, 10).1[5], 0.4375);
        p.track_mut(folder).unwrap().pan = 0.0;
        p.track_mut(folder).unwrap().mute = true;
        assert_eq!(at(&p), 0.0625, "muting it mutes its tracks");
        p.track_mut(folder).unwrap().mute = false;
        p.track_mut(folder).unwrap().solo = true;
        assert_eq!(at(&p), 0.375, "soloing it solos its tracks");
        p.track_mut(folder).unwrap().solo = false;
        p.track_mut(b).unwrap().solo = true;
        p.track_mut(folder).unwrap().volume_db = -6.0206;
        assert!(
            (at(&p) - 0.0625).abs() < 1e-4,
            "a soloed track still plays through its folder"
        );
    }

    #[test]
    fn sends_feed_buses() {
        let mut p = project_with_tone();
        let echo = p.add_bus("Bus", Vec::new());
        p.tracks[0].volume_db = -96.0;
        p.tracks[0].sends.push(audio3ditor_types::TrackSend {
            bus: echo,
            level_db: 0.0,
            pre_fader: false,
        });
        let (l, _) = render(&p, 1.0, 10);
        assert_eq!(l[0], 0.0, "a post-fader send follows the fader");
        p.tracks[0].sends[0].pre_fader = true;
        let (l, _) = render(&p, 1.0, 10);
        assert_eq!(l[0], 0.5, "a pre-fader send doesn't");
        p.buses[0].pan = 1.0;
        let (l, r) = render(&p, 1.0, 10);
        assert_eq!((l[0], r[0]), (0.0, 0.5), "the bus pans its return");
        let other = p.add_track(TrackKind::Audio);
        p.track_mut(other).unwrap().solo = true;
        p.tracks[0].solo = true;
        let (_, r) = render(&p, 1.0, 10);
        assert_eq!(r[0], 0.5, "buses stay audible under solo");
        p.buses[0].mute = true;
        let (_, r) = render(&p, 1.0, 10);
        assert_eq!(r[0], 0.0);
        p.remove_bus(echo);
        assert!(p.tracks[0].sends.is_empty());
    }

    #[test]
    fn automation_moves_buses_and_the_master() {
        use audio3ditor_types::{AutomationLane, AutomationParam, AutomationPoint};
        let lane = |param, points: &[(f64, f32)]| AutomationLane {
            points: points
                .iter()
                .map(|&(beat, value)| AutomationPoint { beat, value })
                .collect(),
            ..AutomationLane::new(param)
        };
        let mut p = Project::default();
        let t = dc_track(&mut p, 0.25, 0.0, 4.0);
        let bus = p.add_bus("Bus", Vec::new());
        let track = p.track_mut(t).unwrap();
        track.volume_db = -96.0;
        track.sends.push(audio3ditor_types::TrackSend {
            bus,
            level_db: 0.0,
            pre_fader: true,
        });
        // The bus pans from hard left to hard right over the first four beats (two seconds), and
        // the master comes down 12 dB over the last two.
        p.buses[0].automation = vec![lane(AutomationParam::Pan, &[(0.0, -1.0), (4.0, 1.0)])];
        p.master.automation = vec![lane(AutomationParam::Volume, &[(4.0, 0.0), (8.0, -12.0)])];
        let (l, r) = render(&p, 0.0, 4000);
        assert!(
            (l[0] - 0.25).abs() < 1e-4 && r[0].abs() < 1e-4,
            "{} {}",
            l[0],
            r[0]
        );
        assert!(
            (l[1000] - 0.25).abs() < 1e-3 && (r[1000] - 0.25).abs() < 1e-3,
            "centred halfway"
        );
        assert!(
            l[2000].abs() < 1e-4 && (r[2000] - 0.25).abs() < 1e-4,
            "{} {}",
            l[2000],
            r[2000]
        );
        assert!((r[3000] - 0.25 * db_to_gain(-6.0)).abs() < 1e-4, "{}", r[3000]);
        assert!((r[3999] - 0.25 * db_to_gain(-12.0)).abs() < 1e-3, "{}", r[3999]);

        // Effect settings on the master follow automation too, the same in blocks of any size.
        p.master.effects.push(Effect {
            enabled: true,
            kind: EffectKind::StereoWidth { width: 1.0 },
        });
        p.master.automation.push(lane(
            AutomationParam::Effect { slot: 0, param: 0 },
            &[(0.0, 1.0), (4.0, 0.0)],
        ));
        let (l, r) = render(&p, 0.0, 4000);
        assert!((l[2500] - r[2500]).abs() < 1e-6, "mono once the width is 0");
        assert!((l[100] - r[100]).abs() > 0.1, "wide at first");
        let mut e = Engine::new(1000);
        let (mut l2, mut r2) = (vec![0.0; 4000], vec![0.0; 4000]);
        let mut at = 0;
        for size in [7, 300, 1, 999].into_iter().cycle() {
            if at >= 4000 {
                break;
            }
            let end = (at + size).min(4000);
            e.render(&p, at as f64 / 1000.0, &mut l2[at..end], &mut r2[at..end], None);
            at = end;
        }
        assert_eq!((l, r), (l2, r2));
    }

    #[test]
    fn measures_master_loudness() {
        // A 0.5 sine from 1 s to 2 s; the DC tone of `project_with_tone` would be weighted away.
        let mut p = project_with_tone();
        let sine = (0..48000)
            .map(|i| (i as f32 * 997.0 * std::f32::consts::TAU / 48000.0).sin() * 0.5)
            .collect();
        p.sources.get_mut(&7).unwrap().data = Arc::new(AudioData {
            sample_rate: 48000,
            channels: vec![sine],
        });
        if let ClipKind::Audio(a) = &mut p.tracks[0].clips[0].kind {
            a.length = 1.0;
        }
        let meters = Meters::default();
        assert_eq!(meters.loudness(), LoudnessReading::default());
        let mut e = Engine::new(48000);
        let (mut l, mut r) = (vec![0.0; 48000], vec![0.0; 48000]);
        e.render(&p, 1.0, &mut l, &mut r, Some(&meters));
        let reading = meters.loudness();
        // Half scale in both channels: -3 LUFS for one full-scale channel, +3 for two, -6 for half.
        assert!((reading.integrated + 6.02).abs() < 0.1, "{reading:?}");
        assert_eq!(reading, e.loudness());
        assert!((reading.peak_db - gain_to_db(0.5)).abs() < 1e-4);
        e.reset();
        assert_eq!(e.loudness(), LoudnessReading::default());
    }

    #[test]
    fn meters_capture_the_master_and_the_watched_track() {
        let mut p = Project::default();
        let a = p.add_track(TrackKind::Instrument);
        let b = p.add_track(TrackKind::Instrument);
        let note = |pitch| Note {
            pitch,
            velocity: 100,
            start: 0.0,
            length: 4.0,
        };
        let clip = |id, pitch| Clip {
            id,
            name: String::new(),
            start: 0.0,
            kind: ClipKind::Midi(MidiClip::new(4.0, vec![note(pitch)])),
        };
        p.track_mut(a).unwrap().clips.push(clip(100, 57));
        p.track_mut(b).unwrap().clips.push(clip(101, 81));
        let meters = Meters::default();
        meters.watch(Some(b));
        let mut e = Engine::new(48000);
        let (mut l, mut r) = (vec![0.0; 8192], vec![0.0; 8192]);
        e.render(&p, 0.1, &mut l, &mut r, Some(&meters));
        let (master, track) = meters.scopes();
        let (ms, ts) = (spectrum::spectrum_db(&master), spectrum::spectrum_db(&track));
        // A3 (220 Hz, bin 19) is in the master but not in track b, which plays A5 (880 Hz, bin 75).
        let level = |s: &[f32], bin: usize| s[bin - 1..=bin + 1].iter().copied().fold(f32::MIN, f32::max);
        assert!(level(&ms, 19) > -40.0 && level(&ms, 75) > -40.0);
        assert!(level(&ts, 75) > -40.0);
        assert!(level(&ts, 19) < level(&ms, 19) - 30.0);
        meters.watch(None);
        assert!(
            meters.scopes().1.iter().all(|&x| x == 0.0),
            "switching tracks clears the scope"
        );
    }

    #[test]
    fn meters_report_peaks() {
        let p = project_with_tone();
        let meters = Meters::default();
        let mut e = Engine::new(1000);
        let (mut l, mut r) = (vec![0.0; 100], vec![0.0; 100]);
        e.render(&p, 1.0, &mut l, &mut r, Some(&meters));
        let (tracks, master) = meters.take();
        assert_eq!(tracks[&p.tracks[0].id], [0.5, 0.5]);
        assert_eq!(master, [0.5, 0.5]);
        assert_eq!(meters.take().1, [0.0, 0.0]);
    }
}
