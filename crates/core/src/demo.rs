//! A short song made with the built-in synth, so a new install has something to play.

use audio3ditor_types::{Effect, EffectKind, Note, Project, Synth, TrackKind, Waveform};

use crate::edit;

fn note(pitch: u8, start: f64, length: f64, velocity: u8) -> Note {
    Note {
        pitch,
        velocity,
        start,
        length,
    }
}

pub fn demo_project() -> Project {
    let mut p = Project {
        name: "Demo".into(),
        bpm: 108.0,
        ..Project::default()
    };
    // Am – F – C – G, one bar each, played twice.
    let chords: [[u8; 3]; 4] = [[57, 60, 64], [53, 57, 60], [55, 60, 64], [55, 59, 62]];
    let roots: [u8; 4] = [45, 41, 48, 43];
    let bars = 8;

    let pad = p.add_track(TrackKind::Instrument);
    let mut pad_notes = Vec::new();
    for bar in 0..bars {
        for &pitch in &chords[bar % 4] {
            pad_notes.push(note(pitch, bar as f64 * 4.0, 3.9, 80));
        }
    }
    edit::add_midi_clip(&mut p, pad, 0.0, bars as f64 * 4.0, pad_notes);
    let t = p.track_mut(pad).unwrap();
    t.name = "Pad".into();
    t.volume_db = -4.0;
    t.synth = Synth {
        waveform: Waveform::Saw,
        detune_cents: 9.0,
        attack: 0.08,
        decay: 0.6,
        sustain: 0.7,
        release: 0.8,
        cutoff_hz: 1800.0,
        resonance: 0.7,
        gain_db: -14.0,
        ..Synth::default()
    };
    t.effects.push(Effect {
        enabled: true,
        kind: EffectKind::Reverb {
            room: 0.8,
            damping: 0.5,
            mix: 0.35,
        },
    });

    let bass = p.add_track(TrackKind::Instrument);
    let mut bass_notes = Vec::new();
    for bar in 0..bars {
        let root = roots[bar % 4];
        for (i, step) in [0.0, 1.5, 2.0, 3.0, 3.5].into_iter().enumerate() {
            let pitch = if i == 3 { root + 12 } else { root };
            bass_notes.push(note(
                pitch,
                bar as f64 * 4.0 + step,
                0.4,
                if i == 0 { 120 } else { 95 },
            ));
        }
    }
    edit::add_midi_clip(&mut p, bass, 0.0, bars as f64 * 4.0, bass_notes);
    let t = p.track_mut(bass).unwrap();
    t.name = "Bass".into();
    t.synth = Synth {
        waveform: Waveform::Square,
        detune_cents: 0.0,
        attack: 0.003,
        decay: 0.2,
        sustain: 0.4,
        release: 0.08,
        cutoff_hz: 700.0,
        resonance: 1.2,
        gain_db: -10.0,
        ..Synth::default()
    };
    t.effects.push(Effect {
        enabled: true,
        kind: EffectKind::Compressor {
            threshold_db: -20.0,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 100.0,
            makeup_db: 3.0,
            sidechain: None,
        },
    });

    let arp = p.add_track(TrackKind::Instrument);
    let mut arp_notes = Vec::new();
    for bar in 4..bars {
        let chord = chords[bar % 4];
        for step in 0..8 {
            let pitch = chord[[0, 1, 2, 1][step % 4]] + 12;
            arp_notes.push(note(pitch, step as f64 * 0.5 + (bar - 4) as f64 * 4.0, 0.3, 90));
        }
    }
    edit::add_midi_clip(&mut p, arp, 16.0, 16.0, arp_notes);
    let t = p.track_mut(arp).unwrap();
    t.name = "Arp".into();
    t.pan = 0.3;
    t.volume_db = -3.0;
    t.synth = Synth {
        waveform: Waveform::Triangle,
        detune_cents: 0.0,
        attack: 0.002,
        decay: 0.15,
        sustain: 0.3,
        release: 0.2,
        cutoff_hz: 6000.0,
        resonance: 0.7,
        gain_db: -10.0,
        ..Synth::default()
    };
    t.effects.push(Effect {
        enabled: true,
        kind: EffectKind::Delay {
            time_ms: 417.0,
            feedback: 0.4,
            mix: 0.3,
        },
    });

    for track in &mut p.tracks {
        for clip in &mut track.clips {
            clip.name = track.name.clone();
        }
    }
    p.add_track(TrackKind::Audio);
    p.looping = audio3ditor_types::LoopRegion {
        enabled: false,
        start: 0.0,
        end: bars as f64 * 4.0,
    };
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_renders_sound() {
        let p = demo_project();
        let mut engine = audio3ditor_dsp::Engine::new(48000);
        let (mut l, mut r) = (vec![0.0; 48000], vec![0.0; 48000]);
        engine.render(&p, 0.0, &mut l, &mut r, None);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.05 && peak < 1.0, "peak {peak}");
    }
}
