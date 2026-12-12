//! The mixing engine: renders a span of the project's timeline to stereo, with clips, the built-in
//! synth, insert effects, volume, pan, solo/mute, the metronome and peak meters. The same engine
//! drives realtime playback and offline export.

pub mod effects;
pub mod synth;

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use audio3ditor_types::{ClipKind, Id, Project, Track, TrackKind, db_to_gain};

use effects::{Biquad, Chain, FilterType};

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
    chain: Chain,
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
        }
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
                let synth = &track.synth;
                for (ch, buf) in [&mut *l, &mut *r].into_iter().enumerate() {
                    let f = &mut state.filter[ch];
                    f.set(FilterType::LowPass, synth.cutoff_hz, synth.resonance, 0.0, srf);
                    for x in buf.iter_mut() {
                        *x = f.process(*x);
                    }
                }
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
                buf[i] = v.clamp(-1.0, 1.0);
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
                if track.kind != TrackKind::Instrument {
                    continue;
                }
                let synth = &track.synth;
                let release = synth.release.max(0.001) as f64;
                let level = db_to_gain(synth.gain_db) as f64;
                let clip_end = start + project.beats_to_secs(m.length);
                if clip_end + release <= t0 || start >= t1 {
                    continue;
                }
                for note in &m.notes {
                    if note.start >= m.length || note.length <= 0.0 {
                        continue;
                    }
                    let on = start + project.beats_to_secs(note.start);
                    let gate = project.beats_to_secs(note.length.min(m.length - note.start));
                    let off = on + gate + release;
                    if off <= t0 || on >= t1 {
                        continue;
                    }
                    let velocity = note.velocity as f64 / 127.0;
                    for i in frame(on)..frame(off) {
                        let t = t0 + i as f64 / sr - on;
                        let v = (synth::voice(synth, note.pitch, velocity, t, gate, sr) * level) as f32;
                        l[i] += v;
                        r[i] += v;
                    }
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

    use audio3ditor_types::{AudioClip, AudioData, Clip, MidiClip, Note, Source};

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
