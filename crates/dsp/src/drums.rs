//! The drum engine. Like the synth, each hit is a function of the time since it began, so playback
//! can start anywhere. Noise comes from hashing the sample index, so it is the same on every pass.

use std::f64::consts::TAU;

use audio3ditor_types::DrumSound;

/// Level that counts as silence when deciding how long a sound lasts: 60 dB down.
const SIXTY_DB: f64 = 6.907_755;

/// The 808's six square-wave frequencies, relative to the lowest.
const METAL_RATIOS: [f64; 6] = [1.0, 1.4827, 1.8003, 2.5461, 2.6303, 3.8968];

/// White noise in [-1, 1) for sample `n`.
#[inline]
fn noise(n: i64, seed: u64) -> f64 {
    let mut x = (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ seed;
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 52) as f64 - 1.0
}

/// Noise with the lows taken out (a first difference), which sounds like a snare's wires or a
/// cymbal's sizzle rather than a hiss.
#[inline]
fn bright_noise(t: f64, sr: f64, seed: u64) -> f64 {
    let n = (t * sr).round() as i64;
    0.5 * (noise(n, seed) - noise(n - 1, seed))
}

/// Exponential decay reaching -60 dB after `secs`.
#[inline]
fn decay(t: f64, secs: f32) -> f64 {
    (-SIXTY_DB * t / (secs.max(0.005) as f64)).exp()
}

/// The phase in cycles of a sine whose frequency glides exponentially from `from` to `to` with time
/// constant `sweep`.
#[inline]
fn glide_phase(t: f64, from: f64, to: f64, sweep: f64) -> f64 {
    let sweep = sweep.max(1e-4);
    to * t + (from - to) * sweep * (1.0 - (-t / sweep).exp())
}

#[inline]
fn square(phase: f64) -> f64 {
    if phase.fract() < 0.5 { 1.0 } else { -1.0 }
}

/// How long `sound` lasts, in seconds.
pub fn length(sound: &DrumSound) -> f64 {
    match sound {
        DrumSound::Kick { decay, .. } | DrumSound::Tom { decay, .. } | DrumSound::Metal { decay, .. } => {
            *decay as f64
        }
        DrumSound::Snare {
            tone_decay,
            noise_decay,
            ..
        } => tone_decay.max(*noise_decay) as f64,
        DrumSound::Clap { decay } => 0.03 + *decay as f64,
        DrumSound::Sample(s) => s.data.duration(),
    }
    .max(0.0)
}

/// The left and right output of `sound`, `t` seconds after it was hit, before velocity and gain.
pub fn voice(sound: &DrumSound, t: f64, sr: f64) -> (f64, f64) {
    if t < 0.0 {
        return (0.0, 0.0);
    }
    let mono = match sound {
        DrumSound::Kick {
            start_hz,
            end_hz,
            sweep,
            decay: d,
            click,
            drive,
        } => {
            let phase = glide_phase(t, *start_hz as f64, *end_hz as f64, *sweep as f64);
            let body = (phase * TAU).sin() * decay(t, *d);
            let click = *click as f64 * bright_noise(t, sr, 1) * (-t * 400.0).exp();
            let x = body + click;
            let drive = (*drive as f64).max(1.0);
            if drive > 1.0 {
                ((x * drive).tanh() / drive.tanh()).clamp(-1.0, 1.0)
            } else {
                x.clamp(-1.0, 1.0)
            }
        }
        DrumSound::Snare {
            tone_hz,
            tone_decay,
            noise_decay,
            snappy,
        } => {
            let hz = *tone_hz as f64;
            let tone =
                0.6 * (glide_phase(t, hz * 1.3, hz, 0.01) * TAU).sin() + 0.4 * (hz * 1.62 * t * TAU).sin();
            let tone = tone * decay(t, *tone_decay);
            let wires = bright_noise(t, sr, 2) * decay(t, *noise_decay) * *snappy as f64 * 1.6;
            (tone + wires).clamp(-1.0, 1.0)
        }
        DrumSound::Metal { tone_hz, decay: d } => {
            let hz = *tone_hz as f64;
            // The squares summed, minus the same sum one sample earlier: a cheap high-pass that
            // keeps only the metallic upper partials.
            let sum = |t: f64| -> f64 { METAL_RATIOS.iter().map(|r| square(hz * r * t)).sum() };
            let hp = (sum(t) - sum(t - 1.0 / sr)) / 6.0;
            (0.7 * hp + 0.5 * bright_noise(t, sr, 3)) * decay(t, *d)
        }
        DrumSound::Tom { hz, decay: d } => {
            let hz = *hz as f64;
            (glide_phase(t, hz * 1.6, hz, 0.06) * TAU).sin() * decay(t, *d)
        }
        DrumSound::Clap { decay: d } => {
            let bursts = [0.0, 0.011, 0.023]
                .iter()
                .filter(|start| t >= **start)
                .map(|start| (-(t - start) * 250.0).exp())
                .sum::<f64>();
            let tail = if t >= 0.03 { decay(t - 0.03, *d) } else { 0.0 };
            (bright_noise(t, sr, 4) * (bursts + 0.7 * tail) * 1.4).clamp(-1.0, 1.0)
        }
        DrumSound::Sample(s) => {
            let data = &s.data;
            if data.sample_rate == 0 {
                return (0.0, 0.0);
            }
            let pos = t * data.sample_rate as f64;
            return (data.sample_at(0, pos) as f64, data.sample_at(1, pos) as f64);
        }
    };
    (mono, mono)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use audio3ditor_types::{AudioData, SampleRef};

    use super::*;

    fn sounds() -> Vec<DrumSound> {
        vec![
            DrumSound::Kick {
                start_hz: 180.0,
                end_hz: 50.0,
                sweep: 0.04,
                decay: 0.5,
                click: 0.4,
                drive: 2.0,
            },
            DrumSound::Snare {
                tone_hz: 190.0,
                tone_decay: 0.15,
                noise_decay: 0.25,
                snappy: 0.8,
            },
            DrumSound::Metal {
                tone_hz: 320.0,
                decay: 0.08,
            },
            DrumSound::Tom {
                hz: 120.0,
                decay: 0.4,
            },
            DrumSound::Clap { decay: 0.2 },
        ]
    }

    #[test]
    fn hits_sound_then_fade_and_stay_in_range() {
        let sr = 48000.0;
        for sound in sounds() {
            let len = length(&sound);
            let peak = (0..(len * sr) as usize)
                .map(|i| voice(&sound, i as f64 / sr, sr).0.abs())
                .fold(0.0, f64::max);
            assert!(peak > 0.1, "{sound:?} is audible ({peak})");
            assert!(peak <= 1.0 + 1e-9, "{sound:?} stays in range ({peak})");
            let end = voice(&sound, len, sr).0.abs();
            assert!(end < 0.01, "{sound:?} has faded at its length ({end})");
        }
    }

    #[test]
    fn noise_is_repeatable() {
        assert_eq!(noise(1234, 9), noise(1234, 9));
        assert_ne!(noise(1234, 9), noise(1235, 9));
        let mean = (0..10000).map(|n| noise(n, 1)).sum::<f64>() / 10000.0;
        assert!(mean.abs() < 0.05);
    }

    #[test]
    fn plays_samples_in_stereo() {
        let sound = DrumSound::Sample(SampleRef {
            file: "a.wav".into(),
            data: Arc::new(AudioData {
                sample_rate: 10,
                channels: vec![vec![1.0; 10], vec![0.5; 10]],
            }),
        });
        assert_eq!(length(&sound), 1.0);
        assert_eq!(voice(&sound, 0.25, 48000.0), (1.0, 0.5));
        assert_eq!(voice(&sound, 2.0, 48000.0), (0.0, 0.0));
    }
}
