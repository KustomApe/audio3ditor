//! Loudness as ITU-R BS.1770 / EBU R128 measures it: K-weighted power over 400 ms (momentary) and
//! 3 s (short-term) windows, and the gated integrated loudness of everything since the last reset.
//! Nothing allocates after `new`, so the meter runs on the audio thread.

use audio3ditor_types::gain_to_db;

use crate::effects::Biquad;

/// Integrated loudness is kept as a histogram of 400 ms blocks, in steps of 0.1 LU.
const FLOOR: f32 = -70.0;
const BIN: f32 = 0.1;
const BINS: usize = 800;
/// The 100 ms steps in the short-term window.
const SHORT: usize = 30;
const MOMENTARY: usize = 4;

/// One reading of the meter; quantities with nothing to measure yet are negative infinity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessReading {
    /// LUFS over the last 400 ms.
    pub momentary: f32,
    /// LUFS over the last 3 s.
    pub short_term: f32,
    /// Gated LUFS since the last reset.
    pub integrated: f32,
    /// The highest sample since the last reset, in dBFS.
    pub peak_db: f32,
}

impl Default for LoudnessReading {
    fn default() -> Self {
        Self {
            momentary: f32::NEG_INFINITY,
            short_term: f32::NEG_INFINITY,
            integrated: f32::NEG_INFINITY,
            peak_db: f32::NEG_INFINITY,
        }
    }
}

fn lufs(power: f64) -> f32 {
    if power <= 1e-12 {
        f32::NEG_INFINITY
    } else {
        (-0.691 + 10.0 * power.log10()) as f32
    }
}

/// The two K-weighting stages for `sample_rate`, from the analogue prototypes behind the 48 kHz
/// coefficients in BS.1770 (which they reproduce at 48 kHz).
fn k_weighting(sample_rate: f64) -> [Biquad; 2] {
    let shelf = {
        let (fc, q, gain_db) = (
            1_681.974_450_955_533,
            0.707_175_236_955_419_6,
            3.999_843_853_973_347,
        );
        let k = (std::f64::consts::PI * fc / sample_rate).tan();
        let vh = 10f64.powf(gain_db / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        Biquad::from_coefficients(
            ((vh + vb * k / q + k * k) / a0) as f32,
            (2.0 * (k * k - vh) / a0) as f32,
            ((vh - vb * k / q + k * k) / a0) as f32,
            (2.0 * (k * k - 1.0) / a0) as f32,
            ((1.0 - k / q + k * k) / a0) as f32,
        )
    };
    let high_pass = {
        let (fc, q) = (38.135_470_876_024_44, 0.500_327_037_323_877_3);
        let k = (std::f64::consts::PI * fc / sample_rate).tan();
        let a0 = 1.0 + k / q + k * k;
        Biquad::from_coefficients(
            1.0,
            -2.0,
            1.0,
            (2.0 * (k * k - 1.0) / a0) as f32,
            ((1.0 - k / q + k * k) / a0) as f32,
        )
    };
    [shelf, high_pass]
}

#[derive(Debug, Clone)]
pub struct Loudness {
    /// The K-weighting (a high shelf, then a high-pass) per channel.
    filters: [[Biquad; 2]; 2],
    step: usize,
    acc: f64,
    acc_n: usize,
    /// Mean power of the last `SHORT` 100 ms steps, oldest overwritten first.
    steps: [f64; SHORT],
    pos: usize,
    filled: usize,
    hist_count: Box<[u32; BINS]>,
    hist_power: Box<[f64; BINS]>,
    peak: f32,
}

impl Loudness {
    pub fn new(sample_rate: u32) -> Self {
        let stage = k_weighting(sample_rate.max(1) as f64);
        Self {
            filters: [stage; 2],
            step: (sample_rate as usize / 10).max(1),
            acc: 0.0,
            acc_n: 0,
            steps: [0.0; SHORT],
            pos: 0,
            filled: 0,
            hist_count: Box::new([0; BINS]),
            hist_power: Box::new([0.0; BINS]),
            peak: 0.0,
        }
    }

    pub fn process(&mut self, l: &[f32], r: &[f32]) {
        for (&a, &b) in l.iter().zip(r) {
            self.peak = self.peak.max(a.abs()).max(b.abs());
            let mut power = 0.0;
            for (ch, x) in [a, b].into_iter().enumerate() {
                let [shelf, hp] = &mut self.filters[ch];
                let y = hp.process(shelf.process(x)) as f64;
                power += y * y;
            }
            self.acc += power;
            self.acc_n += 1;
            if self.acc_n == self.step {
                self.finish_step();
            }
        }
    }

    fn finish_step(&mut self) {
        self.steps[self.pos] = self.acc / self.acc_n as f64;
        self.pos = (self.pos + 1) % SHORT;
        self.filled = (self.filled + 1).min(SHORT);
        self.acc = 0.0;
        self.acc_n = 0;
        // Every 100 ms a new 400 ms block (75 % overlap) joins the integrated measurement.
        if self.filled >= MOMENTARY {
            let power = self.window(MOMENTARY);
            let loudness = lufs(power);
            if loudness > FLOOR {
                let bin = (((loudness - FLOOR) / BIN) as usize).min(BINS - 1);
                self.hist_count[bin] += 1;
                self.hist_power[bin] += power;
            }
        }
    }

    /// Mean power of the last `n` steps.
    fn window(&self, n: usize) -> f64 {
        let n = n.min(self.filled);
        if n == 0 {
            return 0.0;
        }
        (1..=n)
            .map(|k| self.steps[(self.pos + SHORT - k) % SHORT])
            .sum::<f64>()
            / n as f64
    }

    fn integrated(&self) -> f32 {
        let gated = |from: usize| {
            let (count, power) = (from..BINS).fold((0u64, 0.0), |(c, p), i| {
                (c + self.hist_count[i] as u64, p + self.hist_power[i])
            });
            (count > 0).then_some(power / count as f64)
        };
        let Some(absolute) = gated(0) else {
            return f32::NEG_INFINITY;
        };
        let relative = lufs(absolute) - 10.0;
        let from = (((relative - FLOOR) / BIN).ceil().max(0.0) as usize).min(BINS);
        gated(from).map_or(f32::NEG_INFINITY, lufs)
    }

    pub fn reading(&self) -> LoudnessReading {
        LoudnessReading {
            momentary: if self.filled >= MOMENTARY {
                lufs(self.window(MOMENTARY))
            } else {
                f32::NEG_INFINITY
            },
            short_term: if self.filled > 0 {
                lufs(self.window(SHORT))
            } else {
                f32::NEG_INFINITY
            },
            integrated: self.integrated(),
            peak_db: if self.peak > 0.0 {
                gain_to_db(self.peak)
            } else {
                f32::NEG_INFINITY
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(amp: f32, secs: f32) -> Vec<f32> {
        (0..(48000.0 * secs) as usize)
            .map(|i| (i as f32 * 997.0 * std::f32::consts::TAU / 48000.0).sin() * amp)
            .collect()
    }

    #[test]
    fn full_scale_sine_in_one_channel_is_minus_three() {
        // BS.1770: a 0 dBFS 1 kHz sine in one channel reads -3.01 LKFS.
        let mut m = Loudness::new(48000);
        let l = sine(1.0, 5.0);
        m.process(&l, &vec![0.0; l.len()]);
        let r = m.reading();
        for v in [r.momentary, r.short_term, r.integrated] {
            assert!((v + 3.01).abs() < 0.1, "{r:?}");
        }
        assert!(r.peak_db.abs() < 0.01);
    }

    #[test]
    fn gates_silence_and_quiet_passages() {
        let mut m = Loudness::new(48000);
        let loud = sine(0.5, 4.0);
        m.process(&loud, &loud);
        let before = m.reading().integrated;
        // Silence is under the absolute gate and a passage 20 dB down is under the relative one.
        let silence = vec![0.0; 48000 * 4];
        m.process(&silence, &silence);
        let quiet = sine(0.05, 4.0);
        m.process(&quiet, &quiet);
        let after = m.reading();
        assert!((after.integrated - before).abs() < 0.2, "{before} {after:?}");
        assert!(after.momentary < before - 15.0);
    }

    #[test]
    fn reads_nothing_before_any_sound() {
        let m = Loudness::new(48000);
        assert_eq!(m.reading(), LoudnessReading::default());
    }
}
