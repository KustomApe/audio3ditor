//! Insert effects. Each `EffectState` keeps the memory (filters, delay lines) of one slot in a
//! chain; its settings come from the project on every block, so knobs take effect immediately.

use audio3ditor_types::{Effect, EffectKind, db_to_gain, gain_to_db};

#[derive(Debug, Clone, Copy)]
pub enum FilterType {
    LowPass,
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

#[derive(Debug, Clone)]
pub enum EffectState {
    Eq([[Biquad; 3]; 2]),
    Compressor { env_db: f32 },
    Delay { buf: [Vec<f32>; 2], pos: usize },
    Reverb(Box<Reverb>),
    Distortion,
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
                let coeff = |ms: f32| (-1.0 / (ms.max(0.1) * 0.001 * sample_rate)).exp();
                let (att, rel) = (coeff(*attack_ms), coeff(*release_ms));
                let slope = 1.0 - 1.0 / ratio.max(1.0);
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    let level = gain_to_db(a.abs().max(b.abs()));
                    let target = (level - threshold_db).max(0.0) * slope;
                    let c = if target > *env_db { att } else { rel };
                    *env_db = c * *env_db + (1.0 - c) * target;
                    let g = db_to_gain(makeup_db - *env_db);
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
