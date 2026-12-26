//! The drum engine. Like the synth, each hit is a function of the time since it began, so playback
//! can start anywhere. Noise comes from hashing the sample index, so it is the same on every pass.

use std::f64::consts::TAU;

use audio3ditor_types::DrumSound;

/// Level that counts as silence when deciding how long a sound lasts: 60 dB down.
const SIXTY_DB: f64 = 6.907_755;

/// The 808's six square-wave frequencies, relative to the lowest.
const METAL_RATIOS: [f64; 6] = [1.0, 1.4827, 1.8003, 2.5461, 2.6303, 3.8968];

/// The modes of a struck circular membrane, as (frequency relative to the fundamental, level).
const MEMBRANE_MODES: [(f64, f64); 8] = [
    (1.0, 1.0),
    (1.593, 0.6),
    (2.136, 0.45),
    (2.296, 0.4),
    (2.653, 0.3),
    (2.918, 0.25),
    (3.156, 0.2),
    (3.501, 0.15),
];

/// Number of partials in a cymbal.
const CYMBAL_PARTIALS: u64 = 40;

/// Partials of a cymbal's bell, relative to its lowest partial.
const BELL_PARTIALS: [f64; 3] = [2.0, 2.76, 5.4];

/// How one hit is played: its strength, 0–1, and a seed that makes each hit slightly different,
/// as no two strokes on a real drum are the same.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub velocity: f64,
    pub seed: u64,
}

impl Default for Hit {
    fn default() -> Self {
        Self {
            velocity: 1.0,
            seed: 0,
        }
    }
}

/// A number in [0, 1) drawn from `seed`.
#[inline]
fn unit(seed: u64) -> f64 {
    0.5 * (noise(0, seed) + 1.0)
}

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

/// Noise averaged over `width` samples and with the lows taken out: a band of noise that is darker
/// the wider it is.
#[inline]
fn band_noise(t: f64, sr: f64, seed: u64, width: i64) -> f64 {
    let n = (t * sr).round() as i64;
    let width = width.max(1);
    let avg = |n: i64| (0..width).map(|k| noise(n - k, seed)).sum::<f64>() / width as f64;
    (avg(n) - avg(n - width)) * (width as f64).sqrt() * 0.5
}

/// [`band_noise`] smoothed once more, so little leaks above its band: a darker, rounder noise.
#[inline]
fn soft_band_noise(t: f64, sr: f64, seed: u64, width: i64) -> f64 {
    let width = width.max(1);
    (0..width)
        .map(|k| band_noise(t - k as f64 / sr, sr, seed, width))
        .sum::<f64>()
        / (width as f64).sqrt()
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
        DrumSound::Drum {
            decay,
            wires,
            wire_decay,
            ..
        } => {
            let wires = if *wires > 0.0 { wire_secs(*wire_decay) } else { 0.0 };
            (*decay as f64).max(wires).max(0.05)
        }
        DrumSound::Cymbal { decay, .. } => *decay as f64,
        DrumSound::Sample(s) => s.data.duration(),
    }
    .max(0.0)
}

fn wire_secs(wire_decay: f32) -> f64 {
    if wire_decay > 0.0 { wire_decay as f64 } else { 0.25 }
}

/// An acoustic drum head, `t` seconds after `hit`.
#[allow(clippy::too_many_arguments)]
fn drum(
    hz: f32,
    d: f32,
    bend: f32,
    overtones: f32,
    attack: f32,
    wires: f32,
    wire_decay: f32,
    click_hz: f32,
    drive: f32,
    t: f64,
    sr: f64,
    hit: Hit,
) -> f64 {
    let v = hit.velocity.clamp(0.0, 1.0);
    // Harder hits excite the upper modes and the attack more than the fundamental.
    let bright = 0.35 + 0.65 * v;
    // No two strokes land on the same spot: a little tuning and level drift per hit.
    let detune = 1.0 + 0.006 * (unit(hit.seed ^ 11) - 0.5);
    let hz = hz as f64 * detune;
    let base = glide_phase(t, hz * (1.0 + bend as f64 * v), hz, 0.03);
    let overtones = overtones.clamp(0.0, 1.0) as f64;
    let mut head = 0.0;
    for (k, (ratio, level)) in MEMBRANE_MODES.iter().enumerate() {
        let level = if k == 0 {
            1.0
        } else {
            level * overtones * bright * (1.0 + 0.3 * (unit(hit.seed ^ k as u64) - 0.5))
        };
        let env = decay(t, d / (1.0 + 0.9 * k as f32));
        if env < 1e-4 {
            continue;
        }
        head += level * env * (base * ratio * TAU).sin();
    }
    head /= 1.0 + overtones;
    // The stick or beater: a short burst of noise, brighter on harder hits, or centred where the
    // kit asks, with a pitched snap there as a hard beater on a click pad has.
    let click = if click_hz > 0.0 {
        let f = click_hz as f64;
        let snap = (f * t * TAU).sin() * (-t / 0.0015).exp();
        band_noise(t, sr, hit.seed ^ 21, band_width(sr, f)) * 2.0 + snap
    } else {
        let width = (5.0 - 4.0 * v).round() as i64;
        band_noise(t, sr, hit.seed ^ 21, width) * 2.5
    };
    let click = attack as f64 * bright * click * (-t / 0.004).exp();
    // The wires buzz as the head drives them, so they start a moment late.
    let wires = if wires > 0.0 {
        let rise = 1.0 - (-t / 0.002).exp();
        wires as f64
            * (0.6 + 0.4 * v)
            // Most of a snare's buzz lies between 2 and 8 kHz: a thin, fizzy band alone sounds
            // like a drum machine.
            * (0.8 * soft_band_noise(t, sr, hit.seed ^ 31, band_width(sr, 3000.0))
                + 0.3 * band_noise(t, sr, hit.seed ^ 33, band_width(sr, 6000.0)))
            * 1.6
            * rise
            * decay(t, wire_secs(wire_decay) as f32)
    } else {
        0.0
    };
    saturate(head + click + wires, drive)
}

/// `tanh` with more gain before it for a `drive` above 1, scaled so quiet signals keep their level
/// relative to `drive` 1: louder drive squashes the peak and lifts the ring under it.
#[inline]
fn saturate(x: f64, drive: f32) -> f64 {
    let d = (drive as f64).max(1.0);
    if d > 1.0 {
        (x * d).tanh() * 1f64.tanh() / d.tanh()
    } else {
        x.tanh()
    }
}

/// The averaging width for [`band_noise`] whose band is centred near `hz`.
fn band_width(sr: f64, hz: f64) -> i64 {
    (sr / (2.0 * hz.max(1.0))).round().clamp(1.0, 64.0) as i64
}

/// An acoustic cymbal, `t` seconds after `hit`, in stereo: a real cymbal is too big to sound the
/// same from two microphones.
fn cymbal(hz: f32, d: f32, bell: f32, trash: f32, t: f64, sr: f64, hit: Hit) -> (f64, f64) {
    let v = hit.velocity.clamp(0.0, 1.0);
    let hz = hz as f64;
    let nyquist = sr * 0.45;
    // The partials are fixed for a given cymbal, so the same cymbal always has the same voice.
    let voice_seed = hz.to_bits();
    // The metal takes a moment to break into its full shimmer.
    let rise = 1.0 - (-t / 0.0015).exp();
    let (mut ring_l, mut ring_r) = (0.0, 0.0);
    for i in 0..CYMBAL_PARTIALS {
        // A cymbal's modes crowd together higher up.
        let u = unit(voice_seed ^ (i * 0x5151)).powf(0.7);
        let f = hz * 20f64.powf(u) * (1.0 + 0.002 * (unit(hit.seed ^ i) - 0.5));
        if f > nyquist {
            continue;
        }
        // Higher partials die sooner, and soft hits barely reach them.
        let env = decay(t, d * (1.0 - 0.5 * u as f32));
        if env < 1e-4 {
            continue;
        }
        let level = (0.5 + 0.5 * u) * (1.0 - 0.7 * u * (1.0 - v));
        let pl = unit(hit.seed ^ voice_seed ^ (i << 8));
        let pr = unit(hit.seed ^ voice_seed ^ (i << 8) ^ 0x77);
        ring_l += level * env * ((f * t + pl) * TAU).sin();
        ring_r += level * env * ((f * t + pr) * TAU).sin();
    }
    let norm = 1.6 / (CYMBAL_PARTIALS as f64).sqrt();
    let (mut ring_l, mut ring_r) = (ring_l * norm * rise, ring_r * norm * rise);
    // A trashy cymbal's bent edge makes its modes beat against each other: ring modulation by an
    // inharmonic tone gives the clashing sum and difference partials, and the roar dies sooner.
    let trash = trash.clamp(0.0, 1.0) as f64;
    if trash > 0.0 {
        let clash = (hz * 2.71 * t * TAU).sin() * 1.4;
        let fade = 1.0 - trash + trash * (-t / (0.35 * d.max(0.01) as f64)).exp();
        ring_l *= (1.0 - trash + trash * clash) * fade;
        ring_r *= (1.0 - trash - trash * clash) * fade;
    }
    // The wash: noise in the cymbal's main band, which carries most of its sound.
    let wide = band_width(sr, hz * 16.0);
    let wash_env =
        decay(t, d * 0.7 * (1.0 - 0.4 * trash as f32)) * rise * (0.55 + 0.45 * v) * (1.0 + 0.6 * trash);
    let wash = |seed: u64| {
        wash_env * (0.7 * band_noise(t, sr, seed, wide) + 0.4 * band_noise(t, sr, seed ^ 5, wide * 2))
    };
    let (wash_l, wash_r) = (wash(hit.seed ^ 41), wash(hit.seed ^ 47));
    // The stick: a short tick where it lands.
    let ping = 0.5 * v * band_noise(t, sr, hit.seed ^ 43, band_width(sr, 9000.0)) * (-t / 0.002).exp();
    let bell = bell.clamp(0.0, 1.0) as f64;
    let bell = if bell > 0.0 {
        bell * decay(t, d * 0.7)
            * BELL_PARTIALS
                .iter()
                .map(|r| (hz * r * t * TAU).sin())
                .sum::<f64>()
            / BELL_PARTIALS.len() as f64
    } else {
        0.0
    };
    let mid = ping + bell;
    let (l, r) = (ring_l + wash_l, ring_r + wash_r);
    // Two microphones over one cymbal hear partly the same thing.
    const BLEED: f64 = 0.25;
    let (l, r) = ((l + BLEED * r) / (1.0 + BLEED), (r + BLEED * l) / (1.0 + BLEED));
    ((l + mid).tanh(), (r + mid).tanh())
}

/// The left and right output of `sound`, `t` seconds after `hit`, before velocity and gain.
pub fn voice(sound: &DrumSound, t: f64, sr: f64, hit: Hit) -> (f64, f64) {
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
        DrumSound::Drum {
            hz,
            decay: d,
            bend,
            overtones,
            attack,
            wires,
            wire_decay,
            click_hz,
            drive,
        } => drum(
            *hz,
            *d,
            *bend,
            *overtones,
            *attack,
            *wires,
            *wire_decay,
            *click_hz,
            *drive,
            t,
            sr,
            hit,
        ),
        DrumSound::Cymbal {
            hz,
            decay: d,
            bell,
            trash,
        } => return cymbal(*hz, *d, *bell, *trash, t, sr, hit),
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
            DrumSound::Drum {
                hz: 190.0,
                decay: 0.3,
                bend: 0.1,
                overtones: 0.6,
                attack: 0.6,
                wires: 0.8,
                wire_decay: 0.25,
                click_hz: 0.0,
                drive: 0.0,
            },
            DrumSound::Drum {
                hz: 55.0,
                decay: 0.4,
                bend: 0.3,
                overtones: 0.2,
                attack: 0.8,
                wires: 0.0,
                wire_decay: 0.0,
                click_hz: 0.0,
                drive: 0.0,
            },
            DrumSound::Cymbal {
                hz: 400.0,
                decay: 2.0,
                bell: 0.0,
                trash: 0.0,
            },
            DrumSound::Cymbal {
                hz: 700.0,
                decay: 0.9,
                bell: 0.8,
                trash: 0.0,
            },
            // A metal kick: a click pad and heavy drive.
            DrumSound::Drum {
                hz: 52.0,
                decay: 0.3,
                bend: 0.2,
                overtones: 0.15,
                attack: 1.0,
                wires: 0.0,
                wire_decay: 0.0,
                click_hz: 4000.0,
                drive: 3.0,
            },
            // A china.
            DrumSound::Cymbal {
                hz: 230.0,
                decay: 1.4,
                bell: 0.0,
                trash: 0.9,
            },
        ]
    }

    #[test]
    fn hits_sound_then_fade_and_stay_in_range() {
        let sr = 48000.0;
        for sound in sounds() {
            let len = length(&sound);
            let peak = (0..(len * sr) as usize)
                .map(|i| voice(&sound, i as f64 / sr, sr, Hit::default()).0.abs())
                .fold(0.0, f64::max);
            assert!(peak > 0.1, "{sound:?} is audible ({peak})");
            assert!(peak <= 1.0 + 1e-9, "{sound:?} stays in range ({peak})");
            let end = voice(&sound, len, sr, Hit::default()).0.abs();
            assert!(end < 0.01, "{sound:?} has faded at its length ({end})");
        }
    }

    #[test]
    fn acoustic_hits_vary_and_brighten_with_velocity() {
        let sr = 48000.0;
        let snare = &sounds()[5];
        let render = |hit: Hit| -> Vec<f64> {
            (0..4800)
                .map(|i| voice(snare, i as f64 / sr, sr, hit).0)
                .collect()
        };
        let a = render(Hit {
            velocity: 1.0,
            seed: 1,
        });
        let b = render(Hit {
            velocity: 1.0,
            seed: 2,
        });
        assert_ne!(a, b, "each hit is a little different");
        assert_eq!(
            a,
            render(Hit {
                velocity: 1.0,
                seed: 1
            }),
            "but the same hit repeats exactly"
        );
        // Brightness: the share of energy in the sample-to-sample differences.
        let bright = |x: &[f64]| {
            let diff: f64 = x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum();
            diff / x.iter().map(|v| v * v).sum::<f64>()
        };
        let soft = render(Hit {
            velocity: 0.2,
            seed: 1,
        });
        assert!(bright(&a) > bright(&soft), "hard hits are brighter");
    }

    #[test]
    fn cymbals_ring_in_stereo() {
        let sr = 48000.0;
        let crash = &sounds()[7];
        let (mut same, mut energy) = (0.0, 0.0);
        for i in 0..9600 {
            let (l, r) = voice(crash, i as f64 / sr, sr, Hit::default());
            same += l * r;
            energy += 0.5 * (l * l + r * r);
        }
        let correlation = same / energy;
        assert!(
            correlation > 0.1 && correlation < 0.8,
            "left and right differ, but not entirely ({correlation})"
        );
    }

    /// The sound of `sound` over `secs`, left channel only.
    fn render(sound: &DrumSound, secs: f64) -> Vec<f64> {
        let sr = 48000.0;
        (0..(secs * sr) as usize)
            .map(|i| voice(sound, i as f64 / sr, sr, Hit::default()).0)
            .collect()
    }

    fn rms(x: &[f64]) -> f64 {
        (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
    }

    #[test]
    fn drive_lifts_the_ring_under_the_peak() {
        let with = |drive| {
            let DrumSound::Drum {
                hz,
                decay,
                bend,
                overtones,
                attack,
                wires,
                wire_decay,
                click_hz,
                ..
            } = sounds()[5].clone()
            else {
                unreachable!()
            };
            DrumSound::Drum {
                hz,
                decay,
                bend,
                overtones,
                attack,
                wires,
                wire_decay,
                click_hz,
                drive,
            }
        };
        let (clean, driven) = (render(&with(1.0), 0.3), render(&with(3.0), 0.3));
        let peak = |x: &[f64]| x.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let crest = |x: &[f64]| peak(x) / rms(x);
        assert!(crest(&driven) < crest(&clean), "driven hits are denser");
        assert_eq!(render(&with(0.0), 0.3), clean, "drive 0 and 1 are both clean");
    }

    #[test]
    fn click_pads_snap_where_asked() {
        let at = |click_hz| {
            let DrumSound::Drum {
                hz,
                decay,
                bend,
                overtones,
                attack,
                wires,
                wire_decay,
                drive,
                ..
            } = sounds()[9].clone()
            else {
                unreachable!()
            };
            DrumSound::Drum {
                hz,
                decay,
                bend,
                overtones,
                attack,
                wires,
                wire_decay,
                drive,
                click_hz,
            }
        };
        // Brightness of the first 5 ms: the share of energy in the sample-to-sample differences.
        let bright = |x: &[f64]| {
            let x = &x[..240];
            x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f64>() / x.iter().map(|v| v * v).sum::<f64>()
        };
        assert!(bright(&render(&at(6000.0), 0.01)) > bright(&render(&at(1500.0), 0.01)));
    }

    #[test]
    fn trashy_cymbals_roar_then_fade_sooner() {
        let china = &sounds()[10];
        let DrumSound::Cymbal { hz, decay, bell, .. } = china.clone() else {
            unreachable!()
        };
        let clean = DrumSound::Cymbal {
            hz,
            decay,
            bell,
            trash: 0.0,
        };
        let (a, b) = (render(china, 1.0), render(&clean, 1.0));
        assert_ne!(a, b);
        let tail = |x: &[f64]| rms(&x[36000..]) / rms(&x[..4800]);
        assert!(tail(&a) < tail(&b), "the china dies away sooner");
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
        assert_eq!(voice(&sound, 0.25, 48000.0, Hit::default()), (1.0, 0.5));
        assert_eq!(voice(&sound, 2.0, 48000.0, Hit::default()), (0.0, 0.0));
    }
}
