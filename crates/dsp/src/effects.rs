//! Insert effects. Each `EffectState` keeps the memory (filters, delay lines) of one slot in a
//! chain; its settings come from the project on every block, so knobs take effect immediately.

use audio3ditor_types::{Effect, EffectKind, db_to_gain, gain_to_db};

use crate::amp::{Amp, AmpSettings};

#[derive(Debug, Clone, Copy)]
pub enum FilterType {
    LowPass,
    HighPass,
    Peak,
    LowShelf,
    HighShelf,
}

/// RBJ cookbook biquad in transposed direct form II.
#[derive(Debug, Clone, Copy, Default)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    /// A filter with coefficients already divided by `a0`.
    pub fn from_coefficients(b0: f32, b1: f32, b2: f32, a1: f32, a2: f32) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn set(&mut self, kind: FilterType, hz: f32, q: f32, gain_db: f32, sample_rate: f32) {
        let hz = hz.clamp(10.0, sample_rate * 0.49);
        let w0 = std::f32::consts::TAU * hz / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let q = q.max(0.05);
        let alpha = sin / (2.0 * q);
        let a = 10f32.powf(gain_db / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match kind {
            FilterType::LowPass => (
                (1.0 - cos) / 2.0,
                1.0 - cos,
                (1.0 - cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterType::HighPass => (
                (1.0 + cos) / 2.0,
                -(1.0 + cos),
                (1.0 + cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterType::Peak => (
                1.0 + alpha * a,
                -2.0 * cos,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos,
                1.0 - alpha / a,
            ),
            FilterType::LowShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos + s),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - s),
                    (a + 1.0) + (a - 1.0) * cos + s,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - s,
                )
            }
            FilterType::HighShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos + s),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - s),
                    (a + 1.0) - (a - 1.0) * cos + s,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - s,
                )
            }
        };
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

#[derive(Debug, Clone)]
struct Comb {
    buf: Vec<f32>,
    pos: usize,
    store: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            pos: 0,
            store: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.pos];
        self.store = out * (1.0 - damp) + self.store * damp;
        self.buf[self.pos] = x + self.store * feedback;
        self.pos = (self.pos + 1) % self.buf.len();
        out
    }
}

#[derive(Debug, Clone)]
struct AllPass {
    buf: Vec<f32>,
    pos: usize,
}

impl AllPass {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            pos: 0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let delayed = self.buf[self.pos];
        self.buf[self.pos] = x + delayed * 0.5;
        self.pos = (self.pos + 1) % self.buf.len();
        delayed - x
    }
}

/// Freeverb: eight parallel combs into four series all-passes per channel.
#[derive(Debug, Clone)]
pub struct Reverb {
    combs: [Vec<Comb>; 2],
    allpasses: [Vec<AllPass>; 2],
}

impl Reverb {
    pub(crate) fn new(sample_rate: f32) -> Self {
        const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
        const SPREAD: usize = 23;
        let scale = sample_rate / 44100.0;
        let len = |n: usize| (n as f32 * scale) as usize;
        let side = |spread: usize| {
            (
                COMBS.iter().map(|&n| Comb::new(len(n + spread))).collect(),
                ALLPASSES.iter().map(|&n| AllPass::new(len(n + spread))).collect(),
            )
        };
        let (cl, al) = side(0);
        let (cr, ar) = side(SPREAD);
        Self {
            combs: [cl, cr],
            allpasses: [al, ar],
        }
    }

    pub(crate) fn process(&mut self, l: f32, r: f32, room: f32, damping: f32) -> (f32, f32) {
        let input = (l + r) * 0.015;
        let feedback = room.clamp(0.0, 1.0) * 0.28 + 0.7;
        let damp = damping.clamp(0.0, 1.0) * 0.4;
        let mut out = [0.0f32; 2];
        for ((combs, allpasses), out) in self.combs.iter_mut().zip(&mut self.allpasses).zip(&mut out) {
            let mut acc = 0.0;
            for comb in combs {
                acc += comb.process(input, feedback, damp);
            }
            for ap in allpasses {
                acc = ap.process(acc);
            }
            *out = acc * 3.0;
        }
        (out[0], out[1])
    }
}

/// The gain reduction, in dB, of a compressor whose envelope is `env_db`, after a sample at
/// `level_db`. `att` and `rel` are one-pole coefficients.
#[inline]
fn compress(env_db: &mut f32, level_db: f32, threshold_db: f32, slope: f32, att: f32, rel: f32) -> f32 {
    let target = (level_db - threshold_db).max(0.0) * slope;
    let c = if target > *env_db { att } else { rel };
    *env_db = c * *env_db + (1.0 - c) * target;
    *env_db
}

fn one_pole(ms: f32, sample_rate: f32) -> f32 {
    (-1.0 / (ms.max(0.1) * 0.001 * sample_rate)).exp()
}

/// A fourth-order Linkwitz-Riley crossover: low and high outputs that sum to an all-pass.
#[derive(Debug, Clone, Copy, Default)]
struct Crossover {
    low: [Biquad; 2],
    high: [Biquad; 2],
}

impl Crossover {
    fn set(&mut self, hz: f32, sample_rate: f32) {
        for f in &mut self.low {
            f.set(
                FilterType::LowPass,
                hz,
                std::f32::consts::FRAC_1_SQRT_2,
                0.0,
                sample_rate,
            );
        }
        for f in &mut self.high {
            f.set(
                FilterType::HighPass,
                hz,
                std::f32::consts::FRAC_1_SQRT_2,
                0.0,
                sample_rate,
            );
        }
    }

    #[inline]
    fn split(&mut self, x: f32) -> (f32, f32) {
        let low = self.low[0].process(x);
        let low = self.low[1].process(low);
        let high = self.high[0].process(x);
        let high = self.high[1].process(high);
        (low, high)
    }
}

/// One channel of the multiband splitter. The low band also goes through the upper crossover's
/// all-pass so the three bands stay in phase and sum flat.
#[derive(Debug, Clone, Copy, Default)]
struct Bands {
    lower: Crossover,
    upper: Crossover,
    phase: Crossover,
}

impl Bands {
    #[inline]
    fn split(&mut self, x: f32) -> [f32; 3] {
        let (low, rest) = self.lower.split(x);
        let (mid, high) = self.upper.split(rest);
        let (a, b) = self.phase.split(low);
        [a + b, mid, high]
    }
}

#[derive(Debug, Clone)]
pub struct Multiband {
    bands: [Bands; 2],
    env_db: [f32; 3],
}

/// A look-ahead brickwall limiter. The gain needed by each sample is held for the look-ahead and
/// then smoothed by a moving average of the same length, so the gain is already down when the peak
/// leaves the delay line.
#[derive(Debug, Clone)]
pub struct Limiter {
    delay: [Vec<f32>; 2],
    /// Held gain over the window, as a monotonic queue of (gain, sample index).
    queue: Vec<(f32, u64)>,
    head: usize,
    len: usize,
    average: Vec<f32>,
    sum: f64,
    pos: usize,
    count: u64,
    release: f32,
}

impl Limiter {
    /// Look-ahead in seconds.
    pub const LOOKAHEAD: f32 = 0.005;

    fn new(sample_rate: f32) -> Self {
        let n = ((sample_rate * Self::LOOKAHEAD) as usize).max(1);
        Self {
            delay: [vec![0.0; n], vec![0.0; n]],
            queue: vec![(1.0, 0); n],
            head: 0,
            len: 0,
            average: vec![1.0; n],
            sum: n as f64,
            pos: 0,
            count: 0,
            release: 1.0,
        }
    }

    #[inline]
    fn process(&mut self, l: f32, r: f32, ceiling: f32, release: f32) -> (f32, f32) {
        let n = self.average.len();
        let peak = l.abs().max(r.abs());
        let want = if peak > ceiling { ceiling / peak } else { 1.0 };
        // Push into the monotonic queue of minimums over the last `n` samples.
        let cap = self.queue.len();
        while self.len > 0 {
            let back = (self.head + self.len - 1) % cap;
            if self.queue[back].0 >= want {
                self.len -= 1;
            } else {
                break;
            }
        }
        self.queue[(self.head + self.len) % cap] = (want, self.count);
        self.len += 1;
        if self.queue[self.head].1 + n as u64 <= self.count {
            self.head = (self.head + 1) % cap;
            self.len -= 1;
        }
        let held = self.queue[self.head].0;
        self.count += 1;
        // Recover at the release rate, never above what the window needs.
        self.release = if held < self.release {
            held
        } else {
            held + (self.release - held) * release
        };
        self.sum += (self.release - self.average[self.pos]) as f64;
        self.average[self.pos] = self.release;
        let gain = ((self.sum / n as f64) as f32).min(1.0);
        let out_l = std::mem::replace(&mut self.delay[0][self.pos], l);
        let out_r = std::mem::replace(&mut self.delay[1][self.pos], r);
        self.pos = (self.pos + 1) % n;
        (
            (out_l * gain).clamp(-ceiling, ceiling),
            (out_r * gain).clamp(-ceiling, ceiling),
        )
    }
}

#[derive(Debug, Clone)]
pub enum EffectState {
    Eq([[Biquad; 3]; 2]),
    Compressor { env_db: f32 },
    Delay { buf: [Vec<f32>; 2], pos: usize },
    Reverb(Box<Reverb>),
    Distortion,
    Multiband(Box<Multiband>),
    StereoWidth,
    Limiter(Box<Limiter>),
    Amp(Box<Amp>),
}

impl EffectState {
    pub fn new(kind: &EffectKind, sample_rate: f32) -> Self {
        match kind {
            EffectKind::Eq { .. } => EffectState::Eq([[Biquad::default(); 3]; 2]),
            EffectKind::Compressor { .. } => EffectState::Compressor { env_db: 0.0 },
            EffectKind::Delay { .. } => {
                let len = (sample_rate * 2.0) as usize + 1;
                EffectState::Delay {
                    buf: [vec![0.0; len], vec![0.0; len]],
                    pos: 0,
                }
            }
            EffectKind::Reverb { .. } => EffectState::Reverb(Box::new(Reverb::new(sample_rate))),
            EffectKind::Distortion { .. } => EffectState::Distortion,
            EffectKind::Multiband { .. } => EffectState::Multiband(Box::new(Multiband {
                bands: [Bands::default(); 2],
                env_db: [0.0; 3],
            })),
            EffectKind::StereoWidth { .. } => EffectState::StereoWidth,
            EffectKind::Limiter { .. } => EffectState::Limiter(Box::new(Limiter::new(sample_rate))),
            EffectKind::Amp { .. } => EffectState::Amp(Box::default()),
        }
    }

    fn matches(&self, kind: &EffectKind) -> bool {
        matches!(
            (self, kind),
            (EffectState::Eq(_), EffectKind::Eq { .. })
                | (EffectState::Compressor { .. }, EffectKind::Compressor { .. })
                | (EffectState::Delay { .. }, EffectKind::Delay { .. })
                | (EffectState::Reverb(_), EffectKind::Reverb { .. })
                | (EffectState::Distortion, EffectKind::Distortion { .. })
                | (EffectState::Multiband(_), EffectKind::Multiband { .. })
                | (EffectState::StereoWidth, EffectKind::StereoWidth { .. })
                | (EffectState::Limiter(_), EffectKind::Limiter { .. })
                | (EffectState::Amp(_), EffectKind::Amp { .. })
        )
    }

    pub fn process(&mut self, kind: &EffectKind, l: &mut [f32], r: &mut [f32], sample_rate: f32) {
        match (self, kind) {
            (
                EffectState::Eq(filters),
                EffectKind::Eq {
                    low_db,
                    mid_hz,
                    mid_db,
                    mid_q,
                    high_db,
                },
            ) => {
                for (ch, buf) in [l, r].into_iter().enumerate() {
                    let [low, mid, high] = &mut filters[ch];
                    low.set(FilterType::LowShelf, 120.0, 0.707, *low_db, sample_rate);
                    mid.set(FilterType::Peak, *mid_hz, *mid_q, *mid_db, sample_rate);
                    high.set(FilterType::HighShelf, 8000.0, 0.707, *high_db, sample_rate);
                    for x in buf.iter_mut() {
                        *x = high.process(mid.process(low.process(*x)));
                    }
                }
            }
            (
                EffectState::Compressor { env_db },
                EffectKind::Compressor {
                    threshold_db,
                    ratio,
                    attack_ms,
                    release_ms,
                    makeup_db,
                },
            ) => {
                let (att, rel) = (
                    one_pole(*attack_ms, sample_rate),
                    one_pole(*release_ms, sample_rate),
                );
                let slope = 1.0 - 1.0 / ratio.max(1.0);
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    let level = gain_to_db(a.abs().max(b.abs()));
                    let reduction = compress(env_db, level, *threshold_db, slope, att, rel);
                    let g = db_to_gain(makeup_db - reduction);
                    *a *= g;
                    *b *= g;
                }
            }
            (
                EffectState::Delay { buf, pos },
                EffectKind::Delay {
                    time_ms,
                    feedback,
                    mix,
                },
            ) => {
                let len = buf[0].len();
                let delay = ((time_ms * 0.001 * sample_rate) as usize).clamp(1, len - 1);
                let fb = feedback.clamp(0.0, 0.95);
                let mix = mix.clamp(0.0, 1.0);
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    let read = (*pos + len - delay) % len;
                    for (ch, x) in [a, b].into_iter().enumerate() {
                        let wet = buf[ch][read];
                        buf[ch][*pos] = *x + wet * fb;
                        *x = *x * (1.0 - mix) + wet * mix;
                    }
                    *pos = (*pos + 1) % len;
                }
            }
            (EffectState::Reverb(rev), EffectKind::Reverb { room, damping, mix }) => {
                let mix = mix.clamp(0.0, 1.0);
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    let (wl, wr) = rev.process(*a, *b, *room, *damping);
                    *a = *a * (1.0 - mix) + wl * mix;
                    *b = *b * (1.0 - mix) + wr * mix;
                }
            }
            (EffectState::Distortion, EffectKind::Distortion { drive, mix }) => {
                let drive = drive.max(1.0);
                let norm = 1.0 / drive.tanh();
                let mix = mix.clamp(0.0, 1.0);
                for x in l.iter_mut().chain(r.iter_mut()) {
                    *x = *x * (1.0 - mix) + (*x * drive).tanh() * norm * mix;
                }
            }
            (
                EffectState::Multiband(mb),
                EffectKind::Multiband {
                    low_hz,
                    high_hz,
                    threshold_db,
                    ratio,
                    attack_ms,
                    release_ms,
                    makeup_db,
                },
            ) => {
                let low = low_hz.clamp(20.0, sample_rate * 0.45);
                let high = high_hz.clamp(low * 1.5, sample_rate * 0.45);
                for bands in &mut mb.bands {
                    bands.lower.set(low, sample_rate);
                    bands.upper.set(high, sample_rate);
                    bands.phase.set(high, sample_rate);
                }
                let (att, rel) = (
                    one_pole(*attack_ms, sample_rate),
                    one_pole(*release_ms, sample_rate),
                );
                let slope = 1.0 - 1.0 / ratio.max(1.0);
                let makeup = db_to_gain(*makeup_db);
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    let left = mb.bands[0].split(*a);
                    let right = mb.bands[1].split(*b);
                    let (mut out_l, mut out_r) = (0.0, 0.0);
                    for band in 0..3 {
                        let level = gain_to_db(left[band].abs().max(right[band].abs()));
                        let reduction =
                            compress(&mut mb.env_db[band], level, threshold_db[band], slope, att, rel);
                        let g = db_to_gain(-reduction);
                        out_l += left[band] * g;
                        out_r += right[band] * g;
                    }
                    *a = out_l * makeup;
                    *b = out_r * makeup;
                }
            }
            (EffectState::StereoWidth, EffectKind::StereoWidth { width }) => {
                let width = width.clamp(0.0, 2.0);
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    let mid = (*a + *b) * 0.5;
                    let side = (*a - *b) * 0.5 * width;
                    *a = mid + side;
                    *b = mid - side;
                }
            }
            (
                EffectState::Limiter(lim),
                EffectKind::Limiter {
                    gain_db,
                    ceiling_db,
                    release_ms,
                },
            ) => {
                let gain = db_to_gain(*gain_db);
                let ceiling = db_to_gain(ceiling_db.min(0.0)).max(1e-4);
                let release = one_pole(*release_ms, sample_rate);
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    (*a, *b) = lim.process(*a * gain, *b * gain, ceiling, release);
                }
            }
            (
                EffectState::Amp(amp),
                &EffectKind::Amp {
                    model,
                    gain,
                    bass_db,
                    mid_db,
                    treble_db,
                    presence_db,
                    cabinet,
                    mic,
                    gate_db,
                    level_db,
                },
            ) => {
                let settings = AmpSettings {
                    model,
                    gain,
                    bass_db,
                    mid_db,
                    treble_db,
                    presence_db,
                    cabinet,
                    mic,
                    gate_db,
                    level_db,
                };
                amp.process(&settings, l, r, sample_rate);
            }
            _ => {}
        }
    }
}

/// The running state of an effect chain, kept in step with the project's list of effects.
#[derive(Debug, Default, Clone)]
pub struct Chain {
    slots: Vec<EffectState>,
}

impl Chain {
    pub fn process(&mut self, effects: &[Effect], l: &mut [f32], r: &mut [f32], sample_rate: f32) {
        self.slots.truncate(effects.len());
        for (i, effect) in effects.iter().enumerate() {
            match self.slots.get(i) {
                Some(state) if state.matches(&effect.kind) => {}
                Some(_) => self.slots[i] = EffectState::new(&effect.kind, sample_rate),
                None => self.slots.push(EffectState::new(&effect.kind, sample_rate)),
            }
            if effect.enabled {
                self.slots[i].process(&effect.kind, l, r, sample_rate);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_eq_passes_signal() {
        let mut chain = Chain::default();
        let fx = [Effect {
            enabled: true,
            kind: EffectKind::defaults()[0].clone(),
        }];
        let mut l: Vec<f32> = (0..256).map(|i| (i as f32 * 0.1).sin()).collect();
        let mut r = l.clone();
        let expected = l.clone();
        chain.process(&fx, &mut l, &mut r, 48000.0);
        for (a, b) in l.iter().zip(&expected) {
            assert!((a - b).abs() < 1e-4);
        }
    }

    #[test]
    fn compressor_reduces_loud_signal() {
        let mut chain = Chain::default();
        let fx = [Effect {
            enabled: true,
            kind: EffectKind::Compressor {
                threshold_db: -20.0,
                ratio: 10.0,
                attack_ms: 0.1,
                release_ms: 50.0,
                makeup_db: 0.0,
            },
        }];
        let mut l = vec![1.0f32; 4800];
        let mut r = l.clone();
        chain.process(&fx, &mut l, &mut r, 48000.0);
        assert!(l[4799] < 0.2, "{}", l[4799]);
    }

    fn run(kind: EffectKind, l: &mut [f32], r: &mut [f32], sample_rate: f32) {
        let fx = [Effect { enabled: true, kind }];
        Chain::default().process(&fx, l, r, sample_rate);
    }

    fn sine(hz: f32, amp: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (i as f32 * hz * std::f32::consts::TAU / 48000.0).sin() * amp)
            .collect()
    }

    #[test]
    fn limiter_holds_the_ceiling_without_clipping_the_start() {
        let mut l = sine(100.0, 2.0, 48000);
        let mut r = l.clone();
        run(
            EffectKind::Limiter {
                gain_db: 6.0,
                ceiling_db: -1.0,
                release_ms: 50.0,
            },
            &mut l,
            &mut r,
            48000.0,
        );
        let ceiling = db_to_gain(-1.0);
        assert!(l.iter().all(|v| v.abs() <= ceiling + 1e-6));
        let delay = (48000.0 * Limiter::LOOKAHEAD) as usize;
        assert!(
            l[..delay].iter().all(|v| *v == 0.0),
            "the look-ahead delays the signal"
        );
        // The gain is already down when the first peak comes out, so the wave isn't squared off.
        let flat = l.windows(2).filter(|w| w[0] == w[1] && w[0].abs() > 0.5).count();
        assert!(flat < 10, "{flat} clipped samples");
        assert!(l.iter().fold(0.0f32, |a, v| a.max(v.abs())) > ceiling * 0.95);
    }

    #[test]
    fn limiter_leaves_quiet_signal_alone() {
        let input = sine(440.0, 0.25, 4800);
        let (mut l, mut r) = (input.clone(), input.clone());
        run(EffectKind::defaults()[7].clone(), &mut l, &mut r, 48000.0);
        let delay = (48000.0 * Limiter::LOOKAHEAD) as usize;
        for (a, b) in l[delay..].iter().zip(&input) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn stereo_width_zero_is_mono() {
        let (mut l, mut r) = (vec![1.0, 0.5], vec![0.0, 0.5]);
        run(EffectKind::StereoWidth { width: 0.0 }, &mut l, &mut r, 48000.0);
        assert_eq!((l, r), (vec![0.5, 0.5], vec![0.5, 0.5]));
    }

    #[test]
    fn multiband_bands_sum_flat() {
        // Above every threshold nothing is compressed, so the bands must add back up.
        let kind = EffectKind::Multiband {
            low_hz: 200.0,
            high_hz: 3000.0,
            threshold_db: [0.0; 3],
            ratio: 4.0,
            attack_ms: 10.0,
            release_ms: 100.0,
            makeup_db: 0.0,
        };
        for hz in [60.0, 200.0, 1000.0, 3000.0, 9000.0] {
            let input = sine(hz, 0.5, 48000);
            let (mut l, mut r) = (input.clone(), input.clone());
            run(kind.clone(), &mut l, &mut r, 48000.0);
            let peak = l[24000..].iter().fold(0.0f32, |a, v| a.max(v.abs()));
            assert!((peak - 0.5).abs() < 0.01, "{hz} Hz: {peak}");
        }
    }

    #[test]
    fn multiband_compresses_only_the_loud_band() {
        let kind = EffectKind::Multiband {
            low_hz: 200.0,
            high_hz: 3000.0,
            threshold_db: [-30.0, 0.0, 0.0],
            ratio: 10.0,
            attack_ms: 1.0,
            release_ms: 100.0,
            makeup_db: 0.0,
        };
        let level = |hz: f32| {
            let mut l = sine(hz, 0.5, 48000);
            let mut r = l.clone();
            run(kind.clone(), &mut l, &mut r, 48000.0);
            l[24000..].iter().fold(0.0f32, |a, v| a.max(v.abs()))
        };
        assert!(level(50.0) < 0.15, "the low band is held down");
        assert!((level(1000.0) - 0.5).abs() < 0.02, "the mids pass");
    }

    #[test]
    fn delay_echoes() {
        let mut chain = Chain::default();
        let fx = [Effect {
            enabled: true,
            kind: EffectKind::Delay {
                time_ms: 1.0,
                feedback: 0.0,
                mix: 1.0,
            },
        }];
        let mut l = vec![0.0f32; 100];
        l[0] = 1.0;
        let mut r = l.clone();
        chain.process(&fx, &mut l, &mut r, 48000.0);
        assert_eq!(l[0], 0.0);
        assert_eq!(l[48], 1.0);
    }
}
