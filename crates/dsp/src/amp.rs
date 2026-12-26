//! A guitar amp and speaker cabinet, modelled stage by stage the way a valve amp is built:
//!
//! noise gate → input filter and mid push → valve preamp stages (4× oversampled) → tone stack →
//! power amp that sags under load → presence → cabinet and microphone.
//!
//! Each preamp stage is a gain, an asymmetric valve curve (soft on top, the sharper grid-current
//! knee below, which gives the even harmonics of a real valve) and the coupling and Miller filters
//! between stages. The cabinet is a set of filters fitted to the response of typical speakers: the
//! low resonance, the cone break-up dip, the presence peak and the steep roll-off above 5 kHz.

use audio3ditor_types::{AmpModel, Cabinet, db_to_gain};

use crate::effects::{Biquad, FilterType};

const OVERSAMPLE: usize = 4;
/// Q values of an eighth-order Butterworth low-pass built from four biquads.
const BUTTERWORTH_8: [f32; 4] = [0.5098, 0.6013, 0.9000, 2.5629];
const MAX_STAGES: usize = 4;

/// How an amp model is voiced.
struct Voicing {
    /// Input high-pass: higher keeps a high-gain amp tight on low notes.
    tight_hz: f32,
    /// Mid push before the preamp, at 720 Hz, like a boost pedal in front of the amp.
    push_db: f32,
    stages: usize,
    /// Pre-gain at the gain knob's 0 and 1.
    gain_db: (f32, f32),
    /// Offset of the valve's operating point: more is more asymmetric.
    bias: f32,
    /// Miller low-pass between stages: lower tames fizz.
    stage_lp_hz: f32,
    /// Centre of the tone stack's mid control.
    mid_hz: f32,
    /// How hard the power amp is driven, and how much it sags.
    power_drive: f32,
    sag: f32,
}

fn voicing(model: AmpModel) -> Voicing {
    match model {
        AmpModel::Clean => Voicing {
            tight_hz: 40.0,
            push_db: 0.0,
            stages: 1,
            gain_db: (0.0, 20.0),
            bias: 0.08,
            stage_lp_hz: 12000.0,
            mid_hz: 500.0,
            power_drive: 1.2,
            sag: 0.15,
        },
        AmpModel::Crunch => Voicing {
            tight_hz: 70.0,
            push_db: 2.0,
            stages: 2,
            gain_db: (6.0, 34.0),
            bias: 0.15,
            stage_lp_hz: 9000.0,
            mid_hz: 650.0,
            power_drive: 2.0,
            sag: 0.3,
        },
        AmpModel::Lead => Voicing {
            tight_hz: 100.0,
            push_db: 4.0,
            stages: 3,
            gain_db: (12.0, 46.0),
            bias: 0.2,
            stage_lp_hz: 7500.0,
            mid_hz: 750.0,
            power_drive: 2.5,
            sag: 0.25,
        },
        AmpModel::HighGain => Voicing {
            tight_hz: 140.0,
            push_db: 6.0,
            stages: 4,
            gain_db: (18.0, 58.0),
            bias: 0.22,
            stage_lp_hz: 6500.0,
            mid_hz: 550.0,
            power_drive: 3.0,
            sag: 0.2,
        },
    }
}

/// One filter of a cabinet's response.
struct CabFilter {
    kind: FilterType,
    hz: f32,
    q: f32,
    gain_db: f32,
}

const fn cab(kind: FilterType, hz: f32, q: f32, gain_db: f32) -> CabFilter {
    CabFilter { kind, hz, q, gain_db }
}

/// The cabinet's filters, in order. The last two are the roll-off, which the microphone moves.
fn cabinet_filters(cabinet: Cabinet) -> Option<[CabFilter; 6]> {
    use FilterType::*;
    Some(match cabinet {
        Cabinet::Direct => return None,
        Cabinet::Open1x12 => [
            cab(HighPass, 70.0, 0.7, 0.0),
            cab(Peak, 115.0, 1.2, 3.0),
            cab(Peak, 520.0, 1.0, -3.0),
            cab(Peak, 2200.0, 1.5, 4.0),
            cab(LowPass, 5800.0, 0.7, 0.0),
            cab(LowPass, 6500.0, 0.6, 0.0),
        ],
        Cabinet::Closed2x12 => [
            cab(HighPass, 75.0, 1.0, 0.0),
            cab(Peak, 100.0, 1.4, 4.0),
            cab(Peak, 450.0, 1.0, -4.0),
            cab(Peak, 2500.0, 1.6, 4.5),
            cab(LowPass, 5200.0, 0.75, 0.0),
            cab(LowPass, 6000.0, 0.6, 0.0),
        ],
        Cabinet::Closed4x12 => [
            cab(HighPass, 80.0, 1.2, 0.0),
            cab(Peak, 95.0, 1.6, 5.0),
            cab(Peak, 400.0, 0.9, -5.0),
            cab(Peak, 2800.0, 1.8, 5.0),
            cab(LowPass, 4600.0, 0.8, 0.0),
            cab(LowPass, 5400.0, 0.6, 0.0),
        ],
    })
}

/// The settings of an `EffectKind::Amp`, gathered to pass around.
#[derive(Debug, Clone, Copy)]
pub struct AmpSettings {
    pub model: AmpModel,
    pub gain: f32,
    pub bass_db: f32,
    pub mid_db: f32,
    pub treble_db: f32,
    pub presence_db: f32,
    pub cabinet: Cabinet,
    pub mic: f32,
    pub gate_db: f32,
    pub level_db: f32,
}

/// The valve curve: `tanh` above the operating point, the sharper exponential knee of grid current
/// below. Both have slope 1 at zero, so small signals pass cleanly.
#[inline]
fn valve(x: f32, bias: f32) -> f32 {
    let curve = |y: f32| if y >= 0.0 { y.tanh() } else { y.exp() - 1.0 };
    curve(x + bias) - curve(bias)
}

/// A one-pole DC blocker, standing in for a stage's coupling capacitor.
#[derive(Debug, Clone, Copy, Default)]
struct DcBlock {
    x1: f32,
    y1: f32,
}

impl DcBlock {
    #[inline]
    fn process(&mut self, x: f32, r: f32) -> f32 {
        let y = x - self.x1 + r * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

#[derive(Debug, Clone, Default)]
struct Channel {
    gate_env: f32,
    gate_gain: f32,
    tight: Biquad,
    push: Biquad,
    up: [Biquad; 4],
    down: [Biquad; 4],
    coupling: [DcBlock; MAX_STAGES],
    miller: [Biquad; MAX_STAGES],
    bass: Biquad,
    mid: Biquad,
    treble: Biquad,
    sag_env: f32,
    power_dc: DcBlock,
    presence: Biquad,
    cab: [Biquad; 6],
}

/// The running state of an amp, one channel per side.
#[derive(Debug, Clone, Default)]
pub struct Amp {
    channels: [Channel; 2],
}

impl Amp {
    pub fn process(&mut self, s: &AmpSettings, l: &mut [f32], r: &mut [f32], sample_rate: f32) {
        let v = voicing(s.model);
        let os_rate = sample_rate * OVERSAMPLE as f32;
        let cab = cabinet_filters(s.cabinet);
        let mic = s.mic.clamp(0.0, 1.0);
        let gain = s.gain.clamp(0.0, 1.0);
        let pre_db = v.gain_db.0 + (v.gain_db.1 - v.gain_db.0) * gain;
        let stage_gain = db_to_gain(pre_db / v.stages as f32);
        // The coupling capacitors: a few tens of Hz, rising with the stage so bass doesn't flub.
        let coupling: [f32; MAX_STAGES] =
            std::array::from_fn(|i| (-std::f32::consts::TAU * (20.0 + 25.0 * i as f32) / os_rate).exp());
        let power_dc = (-std::f32::consts::TAU * 10.0 / os_rate).exp();
        let gate_threshold = db_to_gain(s.gate_db);
        let gate_on = s.gate_db > -95.0;
        let gate_release = (-1.0 / (0.08 * sample_rate)).exp();
        let (gate_open, gate_close) = (
            (-1.0 / (0.001 * sample_rate)).exp(),
            (-1.0 / (0.05 * sample_rate)).exp(),
        );
        let (sag_attack, sag_release) = ((-1.0 / (0.005 * os_rate)).exp(), (-1.0 / (0.15 * os_rate)).exp());
        let level = db_to_gain(s.level_db) * 0.5;
        // Each stage's output is about ±1; scale it so the next stage sees the gain it's set to.
        let between = 0.6;

        for (ch, buf) in [l, r].into_iter().enumerate() {
            let c = &mut self.channels[ch];
            c.tight
                .set(FilterType::HighPass, v.tight_hz, 0.7, 0.0, sample_rate);
            c.push.set(FilterType::Peak, 720.0, 0.7, v.push_db, sample_rate);
            for (f, q) in
                c.up.iter_mut()
                    .chain(c.down.iter_mut())
                    .zip(BUTTERWORTH_8.iter().cycle())
            {
                f.set(FilterType::LowPass, sample_rate * 0.45, *q, 0.0, os_rate);
            }
            for f in &mut c.miller {
                f.set(FilterType::LowPass, v.stage_lp_hz, 0.6, 0.0, os_rate);
            }
            c.bass.set(FilterType::LowShelf, 110.0, 0.7, s.bass_db, os_rate);
            c.mid.set(FilterType::Peak, v.mid_hz, 0.8, s.mid_db, os_rate);
            c.treble
                .set(FilterType::HighShelf, 2800.0, 0.7, s.treble_db, os_rate);
            c.presence
                .set(FilterType::HighShelf, 4500.0, 0.7, s.presence_db, sample_rate);
            if let Some(filters) = &cab {
                for (i, (f, p)) in c.cab.iter_mut().zip(filters).enumerate() {
                    // Moving the microphone off the cone's centre darkens it.
                    let (hz, gain_db) = if i >= 4 {
                        (p.hz * (1.0 - 0.45 * mic), p.gain_db)
                    } else if i == 3 {
                        (p.hz, p.gain_db - 4.0 * mic)
                    } else {
                        (p.hz, p.gain_db)
                    };
                    f.set(p.kind, hz, p.q, gain_db, sample_rate);
                }
            }

            for x in buf.iter_mut() {
                let mut input = *x;
                if gate_on {
                    let a = input.abs();
                    c.gate_env = if a > c.gate_env {
                        a
                    } else {
                        a + (c.gate_env - a) * gate_release
                    };
                    let (target, coef) = if c.gate_env >= gate_threshold {
                        (1.0, gate_open)
                    } else {
                        (0.0, gate_close)
                    };
                    c.gate_gain = target + (c.gate_gain - target) * coef;
                    input *= c.gate_gain;
                }
                input = c.push.process(c.tight.process(input));

                let mut out = 0.0;
                for k in 0..OVERSAMPLE {
                    // Zero-stuffing: the filters' gain makes up for the samples left at zero.
                    let mut y = if k == 0 { input * OVERSAMPLE as f32 } else { 0.0 };
                    for f in &mut c.up {
                        y = f.process(y);
                    }
                    for stage in 0..v.stages {
                        y = valve(y * stage_gain, v.bias);
                        y = c.coupling[stage].process(y, coupling[stage]);
                        y = c.miller[stage].process(y) * between;
                    }
                    y = c.treble.process(c.mid.process(c.bass.process(y)));
                    // The power supply sags as the amp works hard, softening the attack.
                    let a = y.abs();
                    let coef = if a > c.sag_env { sag_attack } else { sag_release };
                    c.sag_env = a + (c.sag_env - a) * coef;
                    let drive = v.power_drive / (1.0 + v.sag * c.sag_env);
                    y = c.power_dc.process((y * drive).tanh(), power_dc);
                    for f in &mut c.down {
                        y = f.process(y);
                    }
                    if k == 0 {
                        out = y;
                    }
                }

                out = c.presence.process(out);
                if cab.is_some() {
                    for f in &mut c.cab {
                        out = f.process(out);
                    }
                }
                *x = out * level;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48000.0;

    fn settings(model: AmpModel, gain: f32, cabinet: Cabinet) -> AmpSettings {
        AmpSettings {
            model,
            gain,
            bass_db: 0.0,
            mid_db: 0.0,
            treble_db: 0.0,
            presence_db: 0.0,
            cabinet,
            mic: 0.3,
            gate_db: -96.0,
            level_db: 0.0,
        }
    }

    fn sine(hz: f32, amp: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (i as f32 * hz * std::f32::consts::TAU / SR).sin() * amp)
            .collect()
    }

    fn run(s: &AmpSettings, input: &[f32]) -> Vec<f32> {
        let (mut l, mut r) = (input.to_vec(), input.to_vec());
        let mut amp = Amp::default();
        for (a, b) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
            amp.process(s, a, b, SR);
        }
        l
    }

    /// The level of `hz` in `x`, by correlating with a sine and a cosine.
    fn level_at(x: &[f32], hz: f32) -> f32 {
        let w = std::f32::consts::TAU * hz / SR;
        let (mut s, mut c) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().enumerate() {
            s += (*v * (w * i as f32).sin()) as f64;
            c += (*v * (w * i as f32).cos()) as f64;
        }
        (2.0 * (s * s + c * c).sqrt() / x.len() as f64) as f32
    }

    #[test]
    fn valve_is_linear_near_zero_and_bounded() {
        assert!(valve(0.0, 0.2).abs() < 1e-7);
        assert!((valve(1e-4, 0.2) / 1e-4 - 1.0).abs() < 0.1);
        for x in [-100.0, -3.0, 3.0, 100.0] {
            assert!(valve(x, 0.2).abs() <= 2.0, "{x}");
        }
    }

    #[test]
    fn output_is_finite_and_bounded() {
        for model in [
            AmpModel::Clean,
            AmpModel::Crunch,
            AmpModel::Lead,
            AmpModel::HighGain,
        ] {
            for cabinet in [
                Cabinet::Direct,
                Cabinet::Open1x12,
                Cabinet::Closed2x12,
                Cabinet::Closed4x12,
            ] {
                let out = run(&settings(model, 1.0, cabinet), &sine(110.0, 1.0, 9600));
                let peak = out.iter().fold(0.0f32, |a, v| a.max(v.abs()));
                assert!(peak.is_finite() && peak < 2.0, "{model:?} {cabinet:?}: {peak}");
                assert!(peak > 0.01, "{model:?} {cabinet:?} passes sound");
            }
        }
    }

    #[test]
    fn gain_adds_harmonics() {
        let harmonics = |gain| {
            let out = run(
                &settings(AmpModel::Lead, gain, Cabinet::Direct),
                &sine(220.0, 0.3, 48000),
            );
            let tail = &out[24000..];
            let h: f32 = (2..=5).map(|k| level_at(tail, 220.0 * k as f32)).sum();
            h / level_at(tail, 220.0)
        };
        let (low, high) = (harmonics(0.0), harmonics(1.0));
        assert!(high > 2.0 * low, "{high} > {low}");
    }

    #[test]
    fn valve_asymmetry_makes_even_harmonics() {
        let out = run(
            &settings(AmpModel::Crunch, 0.6, Cabinet::Direct),
            &sine(220.0, 0.3, 48000),
        );
        let tail = &out[24000..];
        assert!(level_at(tail, 440.0) > 0.01 * level_at(tail, 220.0));
    }

    #[test]
    fn cabinet_rolls_off_highs() {
        let s = settings(AmpModel::Clean, 0.0, Cabinet::Closed4x12);
        let at = |hz| level_at(&run(&s, &sine(hz, 0.05, 48000))[24000..], hz);
        assert!(
            at(10000.0) < 0.1 * at(1000.0),
            "{} vs {}",
            at(10000.0),
            at(1000.0)
        );
    }

    #[test]
    fn gate_silences_noise_below_threshold() {
        let mut s = settings(AmpModel::HighGain, 1.0, Cabinet::Closed4x12);
        let hiss = sine(3000.0, 0.001, 24000);
        let open = run(&s, &hiss);
        s.gate_db = -40.0;
        let gated = run(&s, &hiss);
        let tail = |x: &[f32]| x[12000..].iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!(
            tail(&gated) < 0.01 * tail(&open),
            "{} vs {}",
            tail(&gated),
            tail(&open)
        );
    }
}
