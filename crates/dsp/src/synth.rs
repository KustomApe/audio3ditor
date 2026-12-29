//! A stateless subtractive voice: each sample is a function of the time since the note started, so
//! playback can start anywhere on the timeline and render the same as from the beginning.

use audio3ditor_types::{LfoTarget, Synth, SynthFilter, Waveform, midi_to_hz};

use crate::effects::{Biquad, FilterType};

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

/// The level of an ADSR envelope `t` seconds after note-on for a key held `gate` seconds.
#[inline]
fn adsr(attack: f32, decay: f32, sustain: f32, release: f32, t: f64, gate: f64) -> f64 {
    let attack = attack.max(0.001) as f64;
    let decay = decay.max(0.001) as f64;
    let sustain = sustain.clamp(0.0, 1.0) as f64;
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
        let release = release.max(0.001) as f64;
        let since = t - gate;
        if since >= release {
            0.0
        } else {
            held(gate) * (1.0 - since / release)
        }
    }
}

/// ADSR level `t` seconds after note-on for a key held `gate` seconds.
#[inline]
pub fn envelope(synth: &Synth, t: f64, gate: f64) -> f64 {
    adsr(synth.attack, synth.decay, synth.sustain, synth.release, t, gate)
}

/// The filter envelope's level, 0 to 1, `t` seconds after note-on.
#[inline]
pub fn filter_envelope(synth: &Synth, t: f64, gate: f64) -> f64 {
    adsr(
        synth.filter_attack,
        synth.filter_decay,
        synth.filter_sustain,
        synth.filter_release,
        t,
        gate,
    )
}

/// The LFO, -1 to 1, `t` seconds after note-on: each note starts it from the beginning.
#[inline]
pub fn lfo(synth: &Synth, t: f64) -> f64 {
    // A sine and a triangle start at their middle, so a note starts in tune.
    let offset = match synth.lfo_waveform {
        Waveform::Triangle => 0.25,
        _ => 0.0,
    };
    oscillator(
        synth.lfo_waveform,
        synth.lfo_rate_hz.max(0.0) as f64 * t + offset,
        0.0,
    )
}

/// The integral over cycles of the LFO's wave from 0 to `phase`, which is 0 at every whole cycle.
fn lfo_integral(waveform: Waveform, phase: f64) -> f64 {
    let u = phase.rem_euclid(1.0);
    match waveform {
        Waveform::Sine => (1.0 - (u * std::f64::consts::TAU).cos()) / std::f64::consts::TAU,
        Waveform::Triangle if u < 0.5 => 2.0 * u * u - u,
        Waveform::Triangle => -2.0 * u * u + 3.0 * u - 1.0,
        Waveform::Saw => u * u - u,
        Waveform::Square => u.min(1.0 - u),
    }
}

/// How a note is played as it sounds: the pitch bend and modulation after note-on.
#[derive(Debug, Clone, Copy, Default)]
pub struct Expression<'a> {
    /// The pitch bend from note-on, in order: from `t` seconds after it the frequency is `ratio`
    /// times the note's, and by `t` the note has gone through `bent` seconds of its unbent cycles.
    /// The first is at 0; none for no bend.
    pub bend: &'a [Bend],
    /// The modulation, 0 to 1, from `t` seconds after note-on, in order; none for none.
    pub modulation: &'a [(f64, f64)],
}

/// A change of pitch bend, see [`Expression::bend`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bend {
    pub t: f64,
    pub ratio: f64,
    pub bent: f64,
}

/// How much full modulation adds to the LFO's depth, in its target's units: semitones of
/// vibrato, the share of the volume, octaves of the cutoff.
const MOD_PITCH: f64 = 0.5;
const MOD_VOLUME: f64 = 0.5;
const MOD_CUTOFF: f64 = 1.0;

impl Expression<'_> {
    /// The bends of a note whose bend in semitones is `first` at note-on and changes to each of
    /// `changes` (seconds after note-on, semitones) in order.
    pub fn bends(first: f64, changes: impl IntoIterator<Item = (f64, f64)>) -> Vec<Bend> {
        let ratio = |semitones: f64| 2f64.powf(semitones / 12.0);
        let mut out = vec![Bend {
            t: 0.0,
            ratio: ratio(first),
            bent: 0.0,
        }];
        for (t, semitones) in changes {
            let last = *out.last().expect("one at least");
            if t <= last.t {
                out.last_mut().expect("one at least").ratio = ratio(semitones);
                continue;
            }
            out.push(Bend {
                t,
                ratio: ratio(semitones),
                bent: last.bent + (t - last.t) * last.ratio,
            });
        }
        out
    }

    /// Seconds of the note's unbent cycles gone through `t` seconds after note-on.
    #[inline]
    pub fn bent(&self, t: f64) -> f64 {
        let i = self.bend.partition_point(|b| b.t <= t);
        match i.checked_sub(1) {
            Some(i) => {
                let b = self.bend[i];
                b.bent + (t - b.t) * b.ratio
            }
            None => t,
        }
    }

    /// How much the frequency is bent `t` seconds after note-on, as a ratio.
    #[inline]
    fn ratio(&self, t: f64) -> f64 {
        let i = self.bend.partition_point(|b| b.t <= t);
        i.checked_sub(1).map_or(1.0, |i| self.bend[i].ratio)
    }

    /// The modulation `t` seconds after note-on.
    #[inline]
    fn modulation(&self, t: f64) -> f64 {
        let i = self.modulation.partition_point(|m| m.0 <= t);
        i.checked_sub(1).map_or(0.0, |i| self.modulation[i].1)
    }

    /// The LFO's depth `t` seconds after note-on: the synth's, and the modulation's on top.
    #[inline]
    fn lfo_depth(&self, synth: &Synth, t: f64) -> f64 {
        let depth = synth.lfo_depth as f64;
        if self.modulation.is_empty() {
            return depth;
        }
        let per = match synth.lfo_target {
            LfoTarget::Pitch => MOD_PITCH,
            LfoTarget::Volume => MOD_VOLUME,
            LfoTarget::Cutoff => MOD_CUTOFF,
        };
        depth + per * self.modulation(t)
    }
}

/// How many cycles a note of `hz` has gone through `t` seconds after note-on, bent by `expr`, with
/// the LFO's vibrato. The phase is the bend's and the vibrato's integral, so it needs no state.
#[inline]
fn cycles(synth: &Synth, hz: f64, t: f64, expr: &Expression) -> f64 {
    let depth = expr.lfo_depth(synth, t);
    let bent = expr.bent(t);
    if synth.lfo_target != LfoTarget::Pitch || depth <= 1e-3 {
        return hz * bent;
    }
    let rate = synth.lfo_rate_hz.max(0.01) as f64;
    let offset = match synth.lfo_waveform {
        Waveform::Triangle => 0.25,
        _ => 0.0,
    };
    // The frequency swings by `depth` semitones either way, linearly.
    let swing = depth * std::f64::consts::LN_2 / 12.0;
    let integral =
        lfo_integral(synth.lfo_waveform, rate * t + offset) - lfo_integral(synth.lfo_waveform, offset);
    hz * (bent + swing * integral / rate)
}

/// White noise for sample `index` of a note, the same every time it is played.
#[inline]
fn noise(seed: u64, index: u64) -> f64 {
    let mut x = seed ^ index.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 33;
    x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    x ^= x >> 33;
    x = x.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    x ^= x >> 33;
    (x >> 11) as f64 / (1u64 << 52) as f64 - 1.0
}

/// The voice of `pitch` at `velocity` (0–1), `t` seconds after note-on, before the filter.
#[inline]
pub fn voice(synth: &Synth, pitch: u8, velocity: f64, t: f64, gate: f64, sample_rate: f64) -> f64 {
    voice_with(
        synth,
        pitch,
        velocity,
        t,
        gate,
        sample_rate,
        &Expression::default(),
    )
}

/// [`voice`], played with `expr`.
#[inline]
pub fn voice_with(
    synth: &Synth,
    pitch: u8,
    velocity: f64,
    t: f64,
    gate: f64,
    sample_rate: f64,
    expr: &Expression,
) -> f64 {
    let env = envelope(synth, t, gate);
    if env <= 0.0 {
        return 0.0;
    }
    let hz = midi_to_hz(pitch as f64) * expr.ratio(t);
    let phase = cycles(synth, midi_to_hz(pitch as f64), t, expr);
    let mut v = oscillator(synth.waveform, phase, hz / sample_rate);
    if synth.detune_cents.abs() > 0.01 {
        let ratio = 2f64.powf(synth.detune_cents as f64 / 1200.0);
        v = 0.5 * (v + oscillator(synth.waveform, phase * ratio + 0.25, hz * ratio / sample_rate));
    }
    let mix = synth.osc2_mix.clamp(0.0, 1.0) as f64;
    if mix > 0.0 {
        let ratio = 2f64.powi(synth.osc2_octave.clamp(-2, 2) as i32);
        let v2 = oscillator(synth.osc2_waveform, phase * ratio, hz * ratio / sample_rate);
        v = v * (1.0 - mix) + v2 * mix;
    }
    let level = synth.noise.clamp(0.0, 1.0) as f64;
    if level > 0.0 {
        let index = (t * sample_rate).round() as u64;
        v += level * noise(pitch as u64 + 1, index);
    }
    let depth = expr.lfo_depth(synth, t);
    if synth.lfo_target == LfoTarget::Volume && depth > 1e-3 {
        let depth = depth.clamp(0.0, 1.0);
        v *= 1.0 - depth * (0.5 - 0.5 * lfo(synth, t));
    }
    v * env * velocity
}

/// The filter's kind for the effects' biquads.
pub fn filter_type(synth: &Synth) -> FilterType {
    match synth.filter {
        SynthFilter::LowPass => FilterType::LowPass,
        SynthFilter::HighPass => FilterType::HighPass,
        SynthFilter::BandPass => FilterType::BandPass,
    }
}

/// The cutoff `t` seconds after note-on, moved by the filter envelope and the LFO.
#[inline]
pub fn cutoff(synth: &Synth, t: f64, gate: f64, sample_rate: f64) -> f32 {
    cutoff_with(synth, t, gate, sample_rate, &Expression::default())
}

/// [`cutoff`], played with `expr`.
#[inline]
fn cutoff_with(synth: &Synth, t: f64, gate: f64, sample_rate: f64, expr: &Expression) -> f32 {
    let mut octaves = synth.filter_env as f64 * filter_envelope(synth, t, gate);
    if synth.lfo_target == LfoTarget::Cutoff {
        octaves += expr.lfo_depth(synth, t) * lfo(synth, t);
    }
    (synth.cutoff_hz as f64 * 2f64.powf(octaves)).clamp(20.0, sample_rate * 0.45) as f32
}

/// How long a voice's own filter runs before the block it plays in, so it has settled into the
/// same state it would have reached playing from the note's start.
pub const FILTER_SETTLE: f64 = 0.03;
/// How many samples the cutoff of a voice's own filter holds between updates.
const CUTOFF_EVERY: i64 = 16;

/// Adds one synth voice to `l` and `r`, through its own filter when the cutoff moves. Sample `i`
/// is `t0 + i / sample_rate` seconds after note-on; the filter starts up to [`FILTER_SETTLE`]
/// seconds earlier, so playing from anywhere sounds as playing from the start.
#[allow(clippy::too_many_arguments)]
pub fn render_voice(
    synth: &Synth,
    pitch: u8,
    velocity: f64,
    gate: f64,
    sample_rate: f64,
    t0: f64,
    level: f64,
    expr: &Expression,
    l: &mut [f32],
    r: &mut [f32],
) {
    let modulated_cutoff = synth.lfo_target == LfoTarget::Cutoff && !expr.modulation.is_empty();
    if !synth.moving_cutoff() && !modulated_cutoff {
        for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
            let t = t0 + i as f64 / sample_rate;
            let v = (voice_with(synth, pitch, velocity, t, gate, sample_rate, expr) * level) as f32;
            *a += v;
            *b += v;
        }
        return;
    }
    let kind = filter_type(synth);
    let srf = sample_rate as f32;
    let settle = (FILTER_SETTLE.min(t0.max(0.0)) * sample_rate).ceil() as i64;
    let mut f = Biquad::default();
    for k in -settle..l.len().min(r.len()) as i64 {
        let t = t0 + k as f64 / sample_rate;
        // The cutoff changes on the same samples of the note however the blocks fall.
        let index = (t * sample_rate).round() as i64;
        if k == -settle || index % CUTOFF_EVERY == 0 {
            f.set(
                kind,
                cutoff_with(synth, t, gate, sample_rate, expr),
                synth.resonance,
                0.0,
                srf,
            );
        }
        let y = f.process((voice_with(synth, pitch, velocity, t, gate, sample_rate, expr) * level) as f32);
        if k >= 0 {
            l[k as usize] += y;
            r[k as usize] += y;
        }
    }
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

    #[test]
    fn a_default_synth_sounds_as_before() {
        let s = Synth::default();
        let (sr, hz) = (48_000.0, midi_to_hz(57.0));
        let hz2 = hz * 2f64.powf(s.detune_cents as f64 / 1200.0);
        for i in 0..2000 {
            let t = i as f64 / sr;
            let old = 0.5
                * (oscillator(s.waveform, hz * t, hz / sr)
                    + oscillator(s.waveform, hz2 * t + 0.25, hz2 / sr))
                * envelope(&s, t, 1.0)
                * 0.8;
            assert!((voice(&s, 57, 0.8, t, 1.0, sr) - old).abs() < 1e-9, "sample {i}");
        }
        assert!(!s.moving_cutoff());
    }

    #[test]
    fn the_lfo_integral_follows_the_wave() {
        for w in Waveform::ALL {
            assert!(
                lfo_integral(w, 0.0).abs() < 1e-12 && lfo_integral(w, 3.0).abs() < 1e-9,
                "{w:?}"
            );
            for i in 1..99 {
                let x = i as f64 / 100.0 + 0.003;
                let slope = (lfo_integral(w, x + 1e-6) - lfo_integral(w, x - 1e-6)) / 2e-6;
                let want = oscillator(w, x, 0.0);
                // The square jumps at half a cycle.
                if (x - 0.5).abs() > 1e-3 {
                    assert!((slope - want).abs() < 1e-3, "{w:?} at {x}: {slope} vs {want}");
                }
            }
        }
    }

    #[test]
    fn vibrato_swings_the_pitch_and_comes_back() {
        let s = Synth {
            lfo_depth: 1.0,
            lfo_rate_hz: 4.0,
            ..Synth::default()
        };
        let hz = 440.0;
        // After whole LFO cycles the note has made as many cycles as without vibrato.
        assert!((cycles(&s, hz, 0.5, &Expression::default()) - hz * 0.5).abs() < 1e-9);
        // A quarter of the way through the LFO is at its highest: about a semitone sharp.
        let dt = 1e-5;
        let now = (cycles(&s, hz, 0.0625 + dt, &Expression::default())
            - cycles(&s, hz, 0.0625 - dt, &Expression::default()))
            / (2.0 * dt);
        assert!((now / hz - 2f64.powf(1.0 / 12.0)).abs() < 0.003, "{now}");
    }

    #[test]
    fn tremolo_noise_and_the_second_oscillator() {
        let quiet = Synth {
            lfo_target: LfoTarget::Volume,
            lfo_depth: 1.0,
            lfo_rate_hz: 2.0,
            sustain: 1.0,
            ..Synth::default()
        };
        // At the LFO's lowest, a quarter-cycle before its start again, the note is silent.
        assert!(voice(&quiet, 60, 1.0, 0.375, 1.0, 48_000.0).abs() < 1e-9);
        let noisy = Synth {
            noise: 1.0,
            ..Synth::default()
        };
        let a = voice(&noisy, 60, 1.0, 0.1, 1.0, 48_000.0);
        assert_eq!(
            a,
            voice(&noisy, 60, 1.0, 0.1, 1.0, 48_000.0),
            "the same every time"
        );
        assert_ne!(a, voice(&Synth::default(), 60, 1.0, 0.1, 1.0, 48_000.0));
        assert!((0..1000).all(|i| noise(3, i).abs() <= 1.0));
        let only_osc2 = Synth {
            osc2_mix: 1.0,
            osc2_waveform: Waveform::Sine,
            osc2_octave: 1,
            detune_cents: 0.0,
            ..Synth::default()
        };
        let t = 0.123;
        let want = (midi_to_hz(69.0) * 2.0 * t * std::f64::consts::TAU).sin() * envelope(&only_osc2, t, 1.0);
        assert!((voice(&only_osc2, 69, 1.0, t, 1.0, 48_000.0) - want).abs() < 1e-9);
    }

    #[test]
    fn a_moving_filter_sounds_the_same_however_the_blocks_fall() {
        let s = Synth {
            filter_env: 3.0,
            cutoff_hz: 300.0,
            resonance: 2.0,
            lfo_target: LfoTarget::Cutoff,
            lfo_depth: 1.0,
            ..Synth::default()
        };
        let sr = 48_000.0;
        let n = 8192;
        let (mut whole_l, mut whole_r) = (vec![0.0; n], vec![0.0; n]);
        let none = Expression::default();
        render_voice(&s, 48, 1.0, 0.1, sr, 0.0, 1.0, &none, &mut whole_l, &mut whole_r);
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        for at in (0..n).step_by(300) {
            let end = (at + 300).min(n);
            render_voice(
                &s,
                48,
                1.0,
                0.1,
                sr,
                at as f64 / sr,
                1.0,
                &none,
                &mut l[at..end],
                &mut r[at..end],
            );
        }
        let worst = whole_l
            .iter()
            .zip(&l)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-3, "{worst}");
        assert_eq!(l, r);
        assert!(whole_l.iter().any(|v| v.abs() > 0.05), "it sounds");
    }

    #[test]
    fn the_filter_envelope_opens_and_closes_the_cutoff() {
        let s = Synth {
            filter_env: 2.0,
            filter_attack: 0.01,
            filter_decay: 0.1,
            filter_sustain: 0.5,
            ..Synth::default()
        };
        assert_eq!(cutoff(&s, 0.0, 1.0, 48_000.0), 4000.0);
        assert!((cutoff(&s, 0.01, 1.0, 48_000.0) - 16_000.0).abs() < 1.0);
        assert!((cutoff(&s, 0.5, 1.0, 48_000.0) - 8000.0).abs() < 1.0);
        let shut = Synth {
            filter_env: -8.0,
            ..s
        };
        assert_eq!(cutoff(&shut, 0.01, 1.0, 48_000.0), 20.0);
    }
}
