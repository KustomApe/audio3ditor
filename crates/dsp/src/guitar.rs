//! The guitar engine: a plucked string made of decaying harmonics, followed (per track, in the
//! engine) by an amp: drive, a mid control and a cabinet low-pass.
//!
//! The string is additive rather than a delay-line model so that, like the synth, a note is a
//! function of the time since it was picked and playback can start anywhere.

use std::f64::consts::{PI, TAU};

use audio3ditor_types::{Guitar, midi_to_hz};

const MAX_HARMONICS: usize = 40;
const SIXTY_DB: f64 = 6.907_755;
const ATTACK: f64 = 0.002;

/// Seconds a note of `pitch` rings before falling 60 dB: high notes and palm muting shorten it.
pub fn ring_time(g: &Guitar, pitch: u8) -> f64 {
    let hz = midi_to_hz(pitch as f64);
    let register = (110.0 / hz).sqrt().clamp(0.3, 1.5);
    let mute = 1.0 - 0.9 * g.mute.clamp(0.0, 1.0) as f64;
    (g.sustain.max(0.05) as f64 * register * mute).max(0.02)
}

/// How long a note lasts after its key is released.
pub fn release(g: &Guitar) -> f64 {
    g.release.max(0.005) as f64
}

/// The string `t` seconds after it was picked at `velocity` (0–1), held `gate` seconds; before the
/// amp.
pub fn voice(g: &Guitar, pitch: u8, velocity: f64, t: f64, gate: f64, sr: f64) -> f64 {
    voice_bent(g, pitch, velocity, t, gate, sr, t)
}

/// [`voice`] bent: by `t` the string has gone through `bent` seconds of its unbent cycles (see
/// [`crate::synth::Expression::bent`]).
pub fn voice_bent(g: &Guitar, pitch: u8, velocity: f64, t: f64, gate: f64, sr: f64, bent: f64) -> f64 {
    if t < 0.0 {
        return 0.0;
    }
    let mut env = (t / ATTACK).min(1.0) * velocity;
    if t > gate {
        let rel = release(g);
        let since = t - gate;
        if since >= rel {
            return 0.0;
        }
        env *= 1.0 - since / rel;
    }

    let hz = midi_to_hz(pitch as f64);
    let fundamental = (-SIXTY_DB * t / ring_time(g, pitch)).exp();
    if fundamental * env < 1e-5 {
        return 0.0;
    }
    let mute = g.mute.clamp(0.0, 1.0) as f64;
    let damping = g.damping.clamp(0.0, 1.0) as f64 * (1.0 + 2.0 * mute);
    // Each harmonic decays `1 + damping·(k-1)` times faster than the fundamental, so its level is
    // the fundamental's raised to that power: fundamental · step^(k-1).
    let step = fundamental.powf(damping);
    let pick = (g.pick_position as f64).clamp(0.02, 0.5);

    // sin(kθ) and sin(kπp) by the Chebyshev recurrence sin((k+1)x) = 2cos(x)sin(kx) - sin((k-1)x).
    let theta = TAU * hz * bent;
    let (s1, c1) = theta.sin_cos();
    let (p1, pc) = (PI * pick).sin_cos();
    let (mut s_prev, mut s) = (0.0, s1);
    let (mut p_prev, mut p) = (0.0, p1);
    let mut level = fundamental;
    let mute_step = (-mute * 0.25).exp();
    let mut muted = 1.0;
    let (mut sum, mut norm) = (0.0, 0.0);
    let count = ((0.45 * sr / hz) as usize).clamp(1, MAX_HARMONICS);
    for k in 1..=count {
        let kf = k as f64;
        // A string plucked at one point has harmonics falling as 1/k²; a softer 1/k^1.5 sounds closer
        // to a pick, and muting rounds the top off.
        let amp = p / (kf * kf.sqrt()) * muted;
        muted *= mute_step;
        sum += amp * level * s;
        norm += amp.abs();
        let s_next = 2.0 * c1 * s - s_prev;
        (s_prev, s) = (s, s_next);
        let p_next = 2.0 * pc * p - p_prev;
        (p_prev, p) = (p, p_next);
        level *= step;
    }
    if norm <= 0.0 {
        return 0.0;
    }
    sum / norm * env
}

/// The amp's distortion: clean at `drive` 1 and below, a soft clipper above.
#[inline]
pub fn drive(x: f32, drive: f32) -> f32 {
    if drive <= 1.0 {
        x
    } else {
        (x * drive).tanh() / (1.0 + 0.15 * drive.ln())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(g: &Guitar, pitch: u8, from: f64, to: f64) -> f64 {
        let sr = 48000.0;
        let n = ((to - from) * sr) as usize;
        let sum: f64 = (0..n)
            .map(|i| voice(g, pitch, 1.0, from + i as f64 / sr, 10.0, sr).powi(2))
            .sum();
        (sum / n as f64).sqrt()
    }

    #[test]
    fn plucks_ring_and_decay() {
        let g = Guitar::default();
        let early = rms(&g, 40, 0.0, 0.1);
        let late = rms(&g, 40, 2.0, 2.1);
        assert!(early > 0.1, "{early}");
        assert!(late < early * 0.5, "{late} < {early}");
        for i in 0..48000 {
            assert!(voice(&g, 64, 1.0, i as f64 / 48000.0, 10.0, 48000.0).abs() <= 1.0);
        }
    }

    #[test]
    fn palm_muting_shortens_notes() {
        let open = Guitar::default();
        let muted = Guitar {
            mute: 0.8,
            ..Guitar::default()
        };
        assert!(ring_time(&muted, 40) < ring_time(&open, 40) / 2.0);
        assert!(rms(&muted, 40, 0.5, 0.6) < rms(&open, 40, 0.5, 0.6));
    }

    #[test]
    fn stops_after_release() {
        let g = Guitar::default();
        let after = 0.5 + release(&g) + 0.001;
        assert_eq!(voice(&g, 52, 1.0, after, 0.5, 48000.0), 0.0);
        assert!(voice(&g, 52, 1.0, 0.25, 0.5, 48000.0) != 0.0);
    }

    #[test]
    fn drive_is_clean_at_one_and_bounded_above() {
        assert_eq!(drive(0.3, 1.0), 0.3);
        for d in [2.0, 10.0, 50.0] {
            assert!(drive(10.0, d).abs() <= 1.0);
        }
    }
}
