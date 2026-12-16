//! The mixing engine: renders a span of the project's timeline to stereo, with clips, the built-in
//! synth, insert effects, volume, pan, solo/mute, the metronome and peak meters. The same engine
//! drives realtime playback and offline export.

pub mod drums;
pub mod effects;
pub mod guitar;
pub mod synth;

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use audio3ditor_types::{ClipKind, Id, MidiClip, PluginEngine, Project, Track, TrackKind, db_to_gain};

use effects::{Biquad, Chain, FilterType, Reverb};

pub const MAX_BLOCK: usize = 512;

/// Peak levels since the UI last read them.
#[derive(Debug, Default)]
pub struct Meters {
    tracks: Mutex<HashMap<Id, [f32; 2]>>,
    master: [AtomicU32; 2],
}

impl Meters {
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
    chain: Chain,
    /// The room around a drum kit.
    room: Option<Reverb>,
}

pub struct Engine {
    sample_rate: f64,
    tracks: HashMap<Id, TrackState>,
    master: Chain,
    track_l: Vec<f32>,
    track_r: Vec<f32>,
    mix_l: Vec<f32>,
    mix_r: Vec<f32>,
    peaks: Vec<(Id, [f32; 2])>,
    limit: bool,
}

impl Engine {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate as f64,
            tracks: HashMap::new(),
            master: Chain::default(),
            track_l: vec![0.0; MAX_BLOCK],
            track_r: vec![0.0; MAX_BLOCK],
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            peaks: Vec::new(),
            limit: true,
        }
    }

    /// Whether the master output is clamped to ±1 (the default). Offline export turns this off so
    /// it can measure the true peak and apply its own gain before quantising.
    pub fn set_limit(&mut self, limit: bool) {
        self.limit = limit;
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate as u32
    }

    /// Clears filter, delay and reverb memory, as when playback restarts.
    pub fn reset(&mut self) {
        self.tracks.clear();
        self.master = Chain::default();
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
        let frames = out_l.len().min(out_r.len());
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(MAX_BLOCK);
            let t0 = start + done as f64 / self.sample_rate;
            self.render_block(project, t0, n, meters);
            out_l[done..done + n].copy_from_slice(&self.mix_l[..n]);
            out_r[done..done + n].copy_from_slice(&self.mix_r[..n]);
            done += n;
        }
    }

    fn render_block(&mut self, project: &Project, t0: f64, n: usize, meters: Option<&Meters>) {
        let sr = self.sample_rate;
        let srf = sr as f32;
        self.mix_l[..n].fill(0.0);
        self.mix_r[..n].fill(0.0);
        self.peaks.clear();
        self.tracks
            .retain(|id, _| project.tracks.iter().any(|t| t.id == *id));
        let any_solo = project.any_solo();

        for track in &project.tracks {
            let state = self.tracks.entry(track.id).or_default();
            let (l, r) = (&mut self.track_l[..n], &mut self.track_r[..n]);
            l.fill(0.0);
            r.fill(0.0);
            let audible = !track.mute && (!any_solo || track.solo);
            if !audible {
                self.peaks.push((track.id, [0.0; 2]));
                continue;
            }
            render_clips(project, track, t0, sr, l, r);
            if track.kind == TrackKind::Instrument {
                instrument_post(track, state, srf, l, r);
            }
            state.chain.process(&track.effects, l, r, srf);
            let gain = db_to_gain(track.volume_db);
            let pan = track.pan.clamp(-1.0, 1.0);
            let (gl, gr) = (gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0));
            let mut peak = [0.0f32; 2];
            for i in 0..n {
                let (a, b) = (l[i] * gl, r[i] * gr);
                peak[0] = peak[0].max(a.abs());
                peak[1] = peak[1].max(b.abs());
                self.mix_l[i] += a;
                self.mix_r[i] += b;
            }
            self.peaks.push((track.id, peak));
        }

        self.master.process(
            &project.master.effects,
            &mut self.mix_l[..n],
            &mut self.mix_r[..n],
            srf,
        );
        let gain = db_to_gain(project.master.volume_db);
        if project.metronome {
            add_metronome(project, t0, sr, &mut self.mix_l[..n], &mut self.mix_r[..n]);
        }
        let mut peak = [0.0f32; 2];
        for i in 0..n {
            for (ch, buf) in [&mut self.mix_l, &mut self.mix_r].into_iter().enumerate() {
                let v = buf[i] * gain;
                peak[ch] = peak[ch].max(v.abs());
                buf[i] = if self.limit { v.clamp(-1.0, 1.0) } else { v };
            }
        }
        if let Some(meters) = meters {
            meters.post(&self.peaks, peak);
        }
    }
}

fn render_clips(project: &Project, track: &Track, t0: f64, sr: f64, l: &mut [f32], r: &mut [f32]) {
    let n = l.len();
    let t1 = t0 + n as f64 / sr;
    // The first frame at or after `t`, within the block.
    let frame = |t: f64| (((t - t0) * sr - 1e-6).ceil().max(0.0) as usize).min(n);
    for clip in &track.clips {
        let start = project.beats_to_secs(clip.start);
        match &clip.kind {
            ClipKind::Audio(a) => {
                let end = start + a.length;
                if end <= t0 || start >= t1 {
                    continue;
                }
                let Some(source) = project.sources.get(&a.source) else {
                    continue;
                };
                let data = &source.data;
                let rate = data.sample_rate as f64;
                let gain = db_to_gain(a.gain_db);
                for i in frame(start)..frame(end) {
                    let local = t0 + i as f64 / sr - start;
                    let mut g = gain;
                    if a.fade_in > 0.0 && local < a.fade_in {
                        g *= (local / a.fade_in) as f32;
                    }
                    let left = a.length - local;
                    if a.fade_out > 0.0 && left < a.fade_out {
                        g *= (left / a.fade_out).max(0.0) as f32;
                    }
                    let pos = (a.offset + local) * rate;
                    l[i] += data.sample_at(0, pos) * g;
                    r[i] += data.sample_at(1, pos) * g;
                }
            }
            ClipKind::Midi(m) => {
                if track.kind == TrackKind::Instrument {
                    render_notes(project, track, m, start, t0, sr, l, r);
                }
            }
        }
    }
}

/// The amp after a guitar, or the filter after the synth.
fn instrument_post(track: &Track, state: &mut TrackState, srf: f32, l: &mut [f32], r: &mut [f32]) {
    match track.plugin.as_ref().map(|p| &p.engine) {
        None => {
            let synth = &track.synth;
            for (ch, buf) in [l, r].into_iter().enumerate() {
                let f = &mut state.filter[ch];
                f.set(FilterType::LowPass, synth.cutoff_hz, synth.resonance, 0.0, srf);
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

/// Plays the notes of MIDI clip `m`, which starts `start` seconds into the timeline, through the
/// track's synth or plugin.
#[allow(clippy::too_many_arguments)]
fn render_notes(
    project: &Project,
    track: &Track,
    m: &MidiClip,
    start: f64,
    t0: f64,
    sr: f64,
    l: &mut [f32],
    r: &mut [f32],
) {
    let n = l.len();
    let t1 = t0 + n as f64 / sr;
    let frame = |t: f64| (((t - t0) * sr - 1e-6).ceil().max(0.0) as usize).min(n);
    let clip_end = start + project.beats_to_secs(m.length);
    if clip_end + tail_secs(track) <= t0 || start >= t1 {
        return;
    }
    let engine = track.plugin.as_ref().map(|p| &p.engine);
    for note in &m.notes {
        if note.start >= m.length || note.length <= 0.0 {
            continue;
        }
        let on = start + project.beats_to_secs(note.start);
        if on >= t1 {
            continue;
        }
        let gate = project.beats_to_secs(note.length.min(m.length - note.start));
        let velocity = note.velocity as f64 / 127.0;
        match engine {
            None => {
                let synth = &track.synth;
                let off = on + gate + synth.release.max(0.001) as f64;
                if off <= t0 {
                    continue;
                }
                let level = db_to_gain(synth.gain_db) as f64;
                for i in frame(on)..frame(off) {
                    let t = t0 + i as f64 / sr - on;
                    let v = (synth::voice(synth, note.pitch, velocity, t, gate, sr) * level) as f32;
                    l[i] += v;
                    r[i] += v;
                }
            }
            Some(PluginEngine::Guitar(g)) => {
                let off = on + gate + guitar::release(g);
                if off <= t0 {
                    continue;
                }
                for i in frame(on)..frame(off) {
                    let t = t0 + i as f64 / sr - on;
                    let v = guitar::voice(g, note.pitch, velocity, t, gate, sr) as f32;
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
                            .filter(|o| o.start > note.start && o.start < m.length)
                            .filter(|o| kit.pad(o.pitch).is_some_and(|p| p.choke == pad.choke))
                            .map(|o| start + project.beats_to_secs(o.start))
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

fn add_metronome(project: &Project, t0: f64, sr: f64, l: &mut [f32], r: &mut [f32]) {
    const CLICK: f64 = 0.05;
    let spb = project.seconds_per_beat();
    let n = l.len();
    let t1 = t0 + n as f64 / sr;
    let first = ((t0 - CLICK) / spb).ceil().max(0.0) as i64;
    let mut beat = first;
    while (beat as f64) * spb < t1 {
        let at = beat as f64 * spb;
        let hz = if beat % project.beats_per_bar.max(1) as i64 == 0 {
            1600.0
        } else {
            1000.0
        };
        let from = (((at - t0) * sr).ceil().max(0.0) as usize).min(n);
        let to = (((at + CLICK - t0) * sr).ceil().max(0.0) as usize).min(n);
        for i in from..to {
            let t = t0 + i as f64 / sr - at;
            let v = ((t * hz * std::f64::consts::TAU).sin() * (-t * 80.0).exp() * 0.5) as f32;
            l[i] += v;
            r[i] += v;
        }
        beat += 1;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use audio3ditor_types::{AudioClip, AudioData, Clip, DrumKit, DrumPad, DrumSound, Guitar, Note, Source};

    use super::*;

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
            kind: ClipKind::Audio(AudioClip {
                source: 7,
                offset: 0.0,
                length: 0.5,
                gain_db: 0.0,
                fade_in: 0.0,
                fade_out: 0.0,
            }),
        });
        p
    }

    fn render(p: &Project, start: f64, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let mut e = Engine::new(1000);
        let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
        e.render(p, start, &mut l, &mut r, None);
        (l, r)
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
            kind: ClipKind::Midi(MidiClip {
                length: 4.0,
                notes: vec![Note {
                    pitch: 69,
                    velocity: 127,
                    start: 1.0,
                    length: 1.0,
                }],
            }),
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
            kind: ClipKind::Midi(MidiClip { length: 8.0, notes }),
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
