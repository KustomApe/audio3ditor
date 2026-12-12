//! A stateless subtractive voice: each sample is a function of the time since the note started, so
//! playback can start anywhere on the timeline and render the same as from the beginning.

use audio3ditor_types::{Synth, Waveform, midi_to_hz};

/// PolyBLEP residual that rounds off the discontinuity of a saw or square at phase 0.
#[inline]
fn poly_blep(t: f64, dt: f64) -> f64 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

/// One oscillator cycle position `phase` (in cycles) at `dt` cycles per sample.
#[inline]
pub fn oscillator(waveform: Waveform, phase: f64, dt: f64) -> f64 {
    let t = phase.fract();
    match waveform {
        Waveform::Sine => (t * std::f64::consts::TAU).sin(),
        Waveform::Triangle => 1.0 - 4.0 * (t - 0.5).abs(),
        Waveform::Saw => 2.0 * t - 1.0 - poly_blep(t, dt),
        Waveform::Square => {
            let v = if t < 0.5 { 1.0 } else { -1.0 };
            v + poly_blep(t, dt) - poly_blep((t + 0.5).fract(), dt)
        }
    }
}

/// ADSR level `t` seconds after note-on for a key held `gate` seconds.
#[inline]
pub fn envelope(synth: &Synth, t: f64, gate: f64) -> f64 {
    let attack = synth.attack.max(0.001) as f64;
    let decay = synth.decay.max(0.001) as f64;
    let sustain = synth.sustain.clamp(0.0, 1.0) as f64;
    let held = |t: f64| {
        if t < attack {
            t / attack
        } else if t < attack + decay {
            1.0 - (1.0 - sustain) * (t - attack) / decay
        } else {
            sustain
        }
    };
    if t < 0.0 {
        0.0
    } else if t < gate {
        held(t)
    } else {
        let release = synth.release.max(0.001) as f64;
        let since = t - gate;
        if since >= release {
            0.0
        } else {
            held(gate) * (1.0 - since / release)
        }
    }
}

/// The voice of `pitch` at `velocity` (0–1), `t` seconds after note-on.
#[inline]
pub fn voice(synth: &Synth, pitch: u8, velocity: f64, t: f64, gate: f64, sample_rate: f64) -> f64 {
    let env = envelope(synth, t, gate);
    if env <= 0.0 {
        return 0.0;
    }
    let hz = midi_to_hz(pitch as f64);
    let mut v = oscillator(synth.waveform, hz * t, hz / sample_rate);
    if synth.detune_cents.abs() > 0.01 {
        let hz2 = hz * 2f64.powf(synth.detune_cents as f64 / 1200.0);
        v = 0.5 * (v + oscillator(synth.waveform, hz2 * t + 0.25, hz2 / sample_rate));
    }
    v * env * velocity
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_shape() {
        let s = Synth {
            attack: 0.1,
            decay: 0.1,
            sustain: 0.5,
            release: 0.2,
            ..Synth::default()
        };
        assert!((envelope(&s, 0.05, 1.0) - 0.5).abs() < 1e-6);
        assert!((envelope(&s, 0.1, 1.0) - 1.0).abs() < 1e-6);
        assert!((envelope(&s, 0.5, 1.0) - 0.5).abs() < 1e-6);
        assert!((envelope(&s, 1.1, 1.0) - 0.25).abs() < 1e-6);
        assert_eq!(envelope(&s, 1.3, 1.0), 0.0);
    }

    #[test]
    fn oscillators_stay_in_range() {
        for w in Waveform::ALL {
            for i in 0..1000 {
                let v = oscillator(w, i as f64 * 0.013, 0.01);
                assert!(v.abs() <= 1.01, "{w:?} at {i}: {v}");
            }
        }
    }
}
