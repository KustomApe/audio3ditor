//! Insert effects. Each `EffectState` keeps the memory (filters, delay lines) of one slot in a
//! chain; its settings come from the project on every block, so knobs take effect immediately.

use audio3ditor_types::{
    BandShape, Effect, EffectKind, EqBand, FilterMode, Id, LfoShape, ModulationMode, db_to_gain, gain_to_db,
};

use crate::amp::{Amp, AmpSettings};

#[derive(Debug, Clone, Copy)]
pub enum FilterType {
    LowPass,
    HighPass,
    /// Unity gain at `hz`.
    BandPass,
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
            FilterType::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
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

    /// The filter's gain at `hz`, in dB.
    pub fn response_db(&self, hz: f32, sample_rate: f32) -> f32 {
        let w = std::f64::consts::TAU * hz as f64 / sample_rate as f64;
        let (s1, c1) = (-w).sin_cos();
        let (s2, c2) = (-2.0 * w).sin_cos();
        let [b0, b1, b2, a1, a2] = [self.b0, self.b1, self.b2, self.a1, self.a2].map(f64::from);
        let num = ((b0 + b1 * c1 + b2 * c2).powi(2) + (b1 * s1 + b2 * s2).powi(2)).sqrt();
        let den = ((1.0 + a1 * c1 + a2 * c2).powi(2) + (a1 * s1 + a2 * s2).powi(2)).sqrt();
        (20.0 * (num / den).log10()) as f32
    }

    /// A filter set to `band`.
    pub fn for_band(band: &EqBand, sample_rate: f32) -> Self {
        let mut f = Self::default();
        let kind = match band.shape {
            BandShape::Bell => FilterType::Peak,
            BandShape::LowShelf => FilterType::LowShelf,
            BandShape::HighShelf => FilterType::HighShelf,
            BandShape::HighPass => FilterType::HighPass,
            BandShape::LowPass => FilterType::LowPass,
        };
        f.set(kind, band.hz, band.q, band.gain_db, sample_rate);
        f
    }

    /// Takes the coefficients of `other` and keeps its own memory.
    fn retune(&mut self, other: &Biquad) {
        (self.b0, self.b1, self.b2, self.a1, self.a2) = (other.b0, other.b1, other.b2, other.a1, other.a2);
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

/// The gain of a parametric EQ's `bands` at `hz`, in dB: what its curve shows.
pub fn eq_response_db(bands: &[EqBand], hz: f32, sample_rate: f32) -> f32 {
    bands
        .iter()
        .take(EqBand::MAX)
        .filter(|b| b.enabled)
        .map(|b| Biquad::for_band(b, sample_rate).response_db(hz, sample_rate))
        .sum()
}

/// Where a block of audio sits on the timeline, so LFOs take their phase from the playhead and an
/// export sounds the same as playback.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    /// The time of the block's first frame, in seconds.
    pub seconds: f64,
    /// Where the block's first frame is in the song, in beats.
    pub beats: f64,
    /// The tempo at the block's first frame.
    pub beats_per_second: f64,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            seconds: 0.0,
            beats: 0.0,
            beats_per_second: 2.0,
        }
    }
}

impl Clock {
    /// The time of frame `i` of the block, in seconds.
    fn at(&self, i: usize, sample_rate: f32) -> f64 {
        self.seconds + i as f64 / sample_rate as f64
    }

    /// The beat of frame `i` of the block.
    fn beat_at(&self, i: usize, sample_rate: f32) -> f64 {
        self.beats + i as f64 / sample_rate as f64 * self.beats_per_second
    }
}

/// The sound of the tracks that compressors listen to this block, by track, so a compressor can
/// duck under another track. A compressor whose track is not here listens to its own input.
#[derive(Debug, Clone, Copy, Default)]
pub struct Keys<'a>(pub &'a [(Id, Vec<f32>, Vec<f32>)], pub usize);

impl Keys<'_> {
    fn get(&self, track: Option<Id>) -> Option<(&[f32], &[f32])> {
        let track = track?;
        self.0
            .iter()
            .find(|(id, ..)| *id == track)
            .map(|(_, l, r)| (&l[self.1..], &r[self.1..]))
    }
}

/// A noise gate's memory.
#[derive(Debug, Clone, Copy, Default)]
pub struct Gate {
    /// The gain now, from the range up to 1.
    gain: f32,
    /// Frames left before a gate whose signal dropped away starts to close.
    hold: usize,
}

/// A delay line swept by an LFO, one per channel.
#[derive(Debug, Clone)]
pub struct Modulator {
    buf: [Vec<f32>; 2],
    pos: usize,
}

impl Modulator {
    /// The longest delay, in seconds: a chorus's base delay plus its widest sweep.
    const MAX_SECONDS: f32 = 0.05;

    fn new(sample_rate: f32) -> Self {
        let len = (sample_rate * Self::MAX_SECONDS) as usize + 4;
        Self {
            buf: [vec![0.0; len], vec![0.0; len]],
            pos: 0,
        }
    }

    /// The sample `delay` frames back (with a fraction) on `ch`, linearly interpolated.
    fn read(&self, ch: usize, delay: f32) -> f32 {
        let len = self.buf[ch].len();
        let delay = delay.clamp(1.0, (len - 2) as f32);
        let whole = delay.floor();
        let frac = delay - whole;
        let a = (self.pos + len - whole as usize) % len;
        let b = (a + len - 1) % len;
        self.buf[ch][a] * (1.0 - frac) + self.buf[ch][b] * frac
    }
}

/// The base delay and the widest sweep either side of it, in seconds.
fn modulation_range(mode: ModulationMode) -> (f32, f32) {
    match mode {
        ModulationMode::Chorus => (0.02, 0.012),
        ModulationMode::Flanger => (0.003, 0.0028),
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
    /// Splits the sidechain key into the same bands.
    key_bands: [Bands; 2],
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
    Gate(Gate),
    Modulation(Box<Modulator>),
    Filter([Biquad; 2]),
    ParametricEq(Box<[[Biquad; EqBand::MAX]; 2]>),
    Tremolo,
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
                key_bands: [Bands::default(); 2],
                env_db: [0.0; 3],
            })),
            EffectKind::StereoWidth { .. } => EffectState::StereoWidth,
            EffectKind::Limiter { .. } => EffectState::Limiter(Box::new(Limiter::new(sample_rate))),
            EffectKind::Amp { .. } => EffectState::Amp(Box::default()),
            EffectKind::Gate { .. } => EffectState::Gate(Gate::default()),
            EffectKind::Modulation { .. } => EffectState::Modulation(Box::new(Modulator::new(sample_rate))),
            EffectKind::Filter { .. } => EffectState::Filter([Biquad::default(); 2]),
            EffectKind::ParametricEq { .. } => {
                EffectState::ParametricEq(Box::new([[Biquad::default(); EqBand::MAX]; 2]))
            }
            EffectKind::Tremolo { .. } => EffectState::Tremolo,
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
                | (EffectState::Gate(_), EffectKind::Gate { .. })
                | (EffectState::Modulation(_), EffectKind::Modulation { .. })
                | (EffectState::Filter(_), EffectKind::Filter { .. })
                | (EffectState::ParametricEq(_), EffectKind::ParametricEq { .. })
                | (EffectState::Tremolo, EffectKind::Tremolo { .. })
        )
    }

    pub fn process(
        &mut self,
        kind: &EffectKind,
        l: &mut [f32],
        r: &mut [f32],
        sample_rate: f32,
        clock: Clock,
        keys: Keys,
    ) {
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
                    sidechain,
                },
            ) => {
                let (att, rel) = (
                    one_pole(*attack_ms, sample_rate),
                    one_pole(*release_ms, sample_rate),
                );
                let slope = 1.0 - 1.0 / ratio.max(1.0);
                let key = keys.get(*sidechain);
                for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                    let (ka, kb) = match key {
                        Some((kl, kr)) => (kl[i], kr[i]),
                        None => (*a, *b),
                    };
                    let level = gain_to_db(ka.abs().max(kb.abs()));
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
                    sidechain,
                },
            ) => {
                let low = low_hz.clamp(20.0, sample_rate * 0.45);
                let high = high_hz.clamp(low * 1.5, sample_rate * 0.45);
                for bands in mb.bands.iter_mut().chain(&mut mb.key_bands) {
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
                let key = keys.get(*sidechain);
                for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                    let left = mb.bands[0].split(*a);
                    let right = mb.bands[1].split(*b);
                    let (key_l, key_r) = match key {
                        Some((kl, kr)) => (mb.key_bands[0].split(kl[i]), mb.key_bands[1].split(kr[i])),
                        None => (left, right),
                    };
                    let (mut out_l, mut out_r) = (0.0, 0.0);
                    for band in 0..3 {
                        let level = gain_to_db(key_l[band].abs().max(key_r[band].abs()));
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
            (
                EffectState::Gate(gate),
                &EffectKind::Gate {
                    threshold_db,
                    attack_ms,
                    hold_ms,
                    release_ms,
                    range_db,
                },
            ) => {
                let floor = db_to_gain(-range_db.max(0.0));
                let threshold = db_to_gain(threshold_db);
                let (att, rel) = (
                    one_pole(attack_ms, sample_rate),
                    one_pole(release_ms, sample_rate),
                );
                let hold = (hold_ms.max(0.0) * 0.001 * sample_rate) as usize;
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    if a.abs().max(b.abs()) >= threshold {
                        gate.hold = hold + 1;
                    }
                    let open = gate.hold > 0;
                    gate.hold = gate.hold.saturating_sub(1);
                    let (target, c) = if open { (1.0, att) } else { (floor, rel) };
                    gate.gain = (c * gate.gain + (1.0 - c) * target).max(floor);
                    *a *= gate.gain;
                    *b *= gate.gain;
                }
            }
            (
                EffectState::Modulation(m),
                &EffectKind::Modulation {
                    mode,
                    rate_hz,
                    depth,
                    feedback,
                    mix,
                },
            ) => {
                let (base, sweep) = modulation_range(mode);
                let sweep = sweep * depth.clamp(0.0, 1.0);
                let fb = feedback.clamp(-0.95, 0.95);
                let mix = mix.clamp(0.0, 1.0);
                let len = m.buf[0].len();
                for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                    let phase = clock.at(i, sample_rate) * rate_hz.max(0.0) as f64;
                    // The right channel's LFO runs a quarter cycle behind, to spread the sound.
                    for (ch, (x, offset)) in [(a, 0.0), (b, 0.25)].into_iter().enumerate() {
                        let lfo = LfoShape::Sine.at(phase - offset);
                        let delay = (base + sweep * lfo) * sample_rate;
                        let wet = m.read(ch, delay);
                        m.buf[ch][m.pos] = *x + wet * fb;
                        *x = *x * (1.0 - mix) + wet * mix;
                    }
                    m.pos = (m.pos + 1) % len;
                }
            }
            (
                EffectState::Filter(filters),
                &EffectKind::Filter {
                    mode,
                    cutoff_hz,
                    resonance,
                },
            ) => {
                let kind = match mode {
                    FilterMode::LowPass => FilterType::LowPass,
                    FilterMode::HighPass => FilterType::HighPass,
                    FilterMode::BandPass => FilterType::BandPass,
                };
                let q = resonance.clamp(0.5, 12.0);
                for (f, buf) in filters.iter_mut().zip([l, r]) {
                    f.set(kind, cutoff_hz, q, 0.0, sample_rate);
                    for x in buf.iter_mut() {
                        *x = f.process(*x);
                    }
                }
            }
            (EffectState::ParametricEq(filters), EffectKind::ParametricEq { bands }) => {
                for (ch, buf) in [l, r].into_iter().enumerate() {
                    for (f, band) in filters[ch].iter_mut().zip(bands).filter(|(_, b)| b.enabled) {
                        f.retune(&Biquad::for_band(band, sample_rate));
                        for x in buf.iter_mut() {
                            *x = f.process(*x);
                        }
                    }
                }
            }
            (
                EffectState::Tremolo,
                &EffectKind::Tremolo {
                    shape,
                    sync,
                    rate_hz,
                    beats,
                    depth,
                    pan,
                },
            ) => {
                let depth = depth.clamp(0.0, 1.0);
                // Synced to the beat, so it keeps in step across tempo changes.
                let beats = beats.max(1.0 / 64.0) as f64;
                let rate = rate_hz.max(0.0) as f64;
                for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                    let phase = if sync {
                        clock.beat_at(i, sample_rate) / beats
                    } else {
                        clock.at(i, sample_rate) * rate
                    };
                    let lfo = shape.at(phase);
                    if pan {
                        // Right at the top of the LFO, left at the bottom.
                        let p = depth * lfo;
                        *a *= (1.0 - p).min(1.0);
                        *b *= (1.0 + p).min(1.0);
                    } else {
                        // Full level at the top, `1 - depth` at the bottom.
                        let g = 1.0 - depth * (1.0 - lfo) * 0.5;
                        *a *= g;
                        *b *= g;
                    }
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
    pub fn process(
        &mut self,
        effects: &[Effect],
        l: &mut [f32],
        r: &mut [f32],
        sample_rate: f32,
        clock: Clock,
        keys: Keys,
    ) {
        self.slots.truncate(effects.len());
        for (i, effect) in effects.iter().enumerate() {
            match self.slots.get(i) {
                Some(state) if state.matches(&effect.kind) => {}
                Some(_) => self.slots[i] = EffectState::new(&effect.kind, sample_rate),
                None => self.slots.push(EffectState::new(&effect.kind, sample_rate)),
            }
            if effect.enabled {
                self.slots[i].process(&effect.kind, l, r, sample_rate, clock, keys);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use audio3ditor_types::{BandShape, EqBand, FilterMode, LfoShape, ModulationMode};

    use super::*;

    #[test]
    fn multiband_listens_to_its_sidechain() {
        let fx = [Effect {
            enabled: true,
            kind: EffectKind::Multiband {
                low_hz: 200.0,
                high_hz: 3000.0,
                threshold_db: [-30.0; 3],
                ratio: 10.0,
                attack_ms: 0.1,
                release_ms: 20.0,
                makeup_db: 0.0,
                sidechain: Some(5),
            },
        }];
        let tone = |hz: f32, level: f32| -> Vec<f32> {
            (0..9600)
                .map(|i| (i as f32 / 48000.0 * hz * std::f32::consts::TAU).sin() * level)
                .collect()
        };
        let tail_peak = |x: &[f32]| x[4800..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let run = |key: Vec<f32>| {
            let (mut l, mut r) = (tone(1000.0, 0.5), tone(1000.0, 0.5));
            let keys = [(5, key.clone(), key)];
            Chain::default().process(&fx, &mut l, &mut r, 48000.0, Clock::default(), Keys(&keys, 0));
            tail_peak(&l)
        };
        assert!(
            run(vec![0.0; 9600]) > 0.45,
            "a silent key leaves the loud input alone"
        );
        assert!(
            run(tone(60.0, 1.0)) > 0.45,
            "a key in another band leaves this band alone"
        );
        assert!(run(tone(1000.0, 1.0)) < 0.1, "a key in the same band ducks it");
    }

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
        chain.process(&fx, &mut l, &mut r, 48000.0, Clock::default(), Keys::default());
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
                sidechain: None,
            },
        }];
        let mut l = vec![1.0f32; 4800];
        let mut r = l.clone();
        chain.process(&fx, &mut l, &mut r, 48000.0, Clock::default(), Keys::default());
        assert!(l[4799] < 0.2, "{}", l[4799]);
    }

    fn run(kind: EffectKind, l: &mut [f32], r: &mut [f32], sample_rate: f32) {
        let fx = [Effect { enabled: true, kind }];
        Chain::default().process(&fx, l, r, sample_rate, Clock::default(), Keys::default());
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
            sidechain: None,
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
            sidechain: None,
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
        chain.process(&fx, &mut l, &mut r, 48000.0, Clock::default(), Keys::default());
        assert_eq!(l[0], 0.0);
        assert_eq!(l[48], 1.0);
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    #[test]
    fn gate_closes_below_the_threshold_and_holds_open() {
        let gate = EffectKind::Gate {
            threshold_db: -30.0,
            attack_ms: 0.5,
            hold_ms: 20.0,
            release_ms: 5.0,
            range_db: 40.0,
        };
        // Loud for 0.1 s, then quiet (-46 dB) for 0.2 s.
        let mut l: Vec<f32> = sine(440.0, 0.5, 4800)
            .into_iter()
            .chain(sine(440.0, 0.005, 9600))
            .collect();
        let mut r = l.clone();
        run(gate, &mut l, &mut r, 48000.0);
        assert!(peak(&l[2400..4800]) > 0.49, "the loud part passes");
        // Held open for 20 ms after the signal drops away.
        assert!(peak(&l[4800..5500]) > 0.0049);
        // Then turned down by the range, 40 dB.
        let closed = peak(&l[12000..]);
        assert!(
            (closed / 0.005 - 0.01).abs() < 0.002,
            "closed gain {}",
            closed / 0.005
        );
    }

    #[test]
    fn modulation_with_no_depth_is_a_plain_delay() {
        for (mode, base) in [(ModulationMode::Chorus, 0.02), (ModulationMode::Flanger, 0.003)] {
            let kind = EffectKind::Modulation {
                mode,
                rate_hz: 1.0,
                depth: 0.0,
                feedback: 0.0,
                mix: 1.0,
            };
            let mut l = vec![0.0; 4800];
            l[0] = 1.0;
            let mut r = l.clone();
            run(kind, &mut l, &mut r, 48000.0);
            let at = (base * 48000.0f32).round() as usize;
            assert!(
                (l[at] - 1.0).abs() < 1e-4,
                "{mode:?}: the impulse comes back at {at}"
            );
            assert!((r[at] - 1.0).abs() < 1e-4);
            assert!(peak(&l[..at]) < 1e-6 && peak(&l[at + 1..]) < 1e-4);
        }
    }

    #[test]
    fn flanger_sweeps_and_its_channels_differ() {
        let kind = EffectKind::Modulation {
            mode: ModulationMode::Flanger,
            rate_hz: 2.0,
            depth: 1.0,
            feedback: 0.5,
            mix: 0.5,
        };
        let mut l = sine(1000.0, 0.5, 48000);
        let mut r = l.clone();
        run(kind, &mut l, &mut r, 48000.0);
        // The comb filter's notches sweep across 1 kHz, so its level rises and falls.
        let levels: Vec<f32> = l[4800..].chunks(480).map(peak).collect();
        let (lo, hi) = levels
            .iter()
            .fold((f32::MAX, 0.0f32), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(hi > 2.0 * lo, "levels from {lo} to {hi}");
        assert!(l.iter().zip(&r).any(|(a, b)| (a - b).abs() > 0.05));
        assert!(l.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn filter_modes_pass_their_band() {
        let level = |mode, hz: f32| {
            let kind = EffectKind::Filter {
                mode,
                cutoff_hz: 1000.0,
                resonance: 0.707,
            };
            let mut l = sine(hz, 1.0, 24000);
            let mut r = l.clone();
            run(kind, &mut l, &mut r, 48000.0);
            peak(&l[12000..])
        };
        assert!(level(FilterMode::LowPass, 100.0) > 0.98);
        assert!(level(FilterMode::LowPass, 10000.0) < 0.02);
        assert!(level(FilterMode::HighPass, 100.0) < 0.02);
        assert!(level(FilterMode::HighPass, 10000.0) > 0.98);
        assert!((level(FilterMode::BandPass, 1000.0) - 1.0).abs() < 0.02);
        assert!(level(FilterMode::BandPass, 100.0) < 0.2);
        assert!(level(FilterMode::BandPass, 10000.0) < 0.2);
    }

    #[test]
    fn resonance_lifts_the_cutoff() {
        let level = |resonance| {
            let kind = EffectKind::Filter {
                mode: FilterMode::LowPass,
                cutoff_hz: 1000.0,
                resonance,
            };
            let mut l = sine(1000.0, 1.0, 24000);
            let mut r = l.clone();
            run(kind, &mut l, &mut r, 48000.0);
            peak(&l[12000..])
        };
        assert!(level(8.0) > 6.0 * level(0.707));
    }

    fn tremolo(sync: bool, pan: bool) -> EffectKind {
        EffectKind::Tremolo {
            shape: LfoShape::Square,
            sync,
            rate_hz: 5.0,
            beats: 1.0,
            depth: 1.0,
            pan,
        }
    }

    #[test]
    fn tremolo_follows_the_tempo() {
        // At 120 BPM a beat is 0.5 s: full level for the first quarter second, silence for the next.
        let mut l = vec![1.0; 48000];
        let mut r = l.clone();
        run(tremolo(true, false), &mut l, &mut r, 48000.0);
        assert!(l[..12000].iter().all(|&x| x == 1.0));
        assert!(l[12000..24000].iter().all(|&x| x == 0.0));
        assert!(l[24000..36000].iter().all(|&x| x == 1.0));
        // Free-running at 5 Hz instead: a cycle every 0.2 s.
        let mut l = vec![1.0; 48000];
        let mut r = l.clone();
        run(tremolo(false, false), &mut l, &mut r, 48000.0);
        assert_eq!((l[4799], l[4800], l[9600]), (1.0, 0.0, 1.0));
    }

    #[test]
    fn tremolo_takes_its_phase_from_the_playhead() {
        // Two blocks rendered one after the other match one long block, and starting playback
        // part-way in gives the same sound as reaching that point.
        let fx = [Effect {
            enabled: true,
            kind: EffectKind::Tremolo {
                shape: LfoShape::Sine,
                sync: true,
                rate_hz: 5.0,
                beats: 0.75,
                depth: 0.8,
                pan: false,
            },
        }];
        let clock = |seconds: f64| Clock {
            seconds,
            beats: seconds * 2.0,
            beats_per_second: 2.0,
        };
        let mut whole = vec![1.0; 9600];
        let mut r = whole.clone();
        Chain::default().process(&fx, &mut whole, &mut r, 48000.0, clock(1.0), Keys::default());
        let mut late = vec![1.0; 4800];
        let mut r = late.clone();
        Chain::default().process(&fx, &mut late, &mut r, 48000.0, clock(1.1), Keys::default());
        for (a, b) in whole[4800..].iter().zip(&late) {
            assert!((a - b).abs() < 1e-4);
        }
    }

    #[test]
    fn auto_pan_moves_from_side_to_side() {
        let mut l = vec![1.0; 24000];
        let mut r = l.clone();
        run(tremolo(true, true), &mut l, &mut r, 48000.0);
        // At the top of the LFO the sound is on the right, at the bottom on the left.
        assert_eq!((l[100], r[100]), (0.0, 1.0));
        assert_eq!((l[12100], r[12100]), (1.0, 0.0));
    }

    #[test]
    fn eq_curve_matches_what_the_eq_does() {
        let bands = vec![
            EqBand::new(BandShape::HighPass, 60.0),
            EqBand {
                gain_db: 6.0,
                ..EqBand::new(BandShape::LowShelf, 200.0)
            },
            EqBand {
                gain_db: -9.0,
                q: 2.0,
                ..EqBand::new(BandShape::Bell, 1500.0)
            },
            EqBand {
                gain_db: 4.0,
                ..EqBand::new(BandShape::HighShelf, 6000.0)
            },
            EqBand {
                enabled: false,
                gain_db: 18.0,
                ..EqBand::new(BandShape::Bell, 3000.0)
            },
        ];
        for hz in [40.0, 100.0, 300.0, 1500.0, 3000.0, 10000.0] {
            let mut l = sine(hz, 0.25, 48000);
            let mut r = l.clone();
            run(
                EffectKind::ParametricEq { bands: bands.clone() },
                &mut l,
                &mut r,
                48000.0,
            );
            let measured = gain_to_db(peak(&l[24000..]) / 0.25);
            let curve = eq_response_db(&bands, hz, 48000.0);
            assert!(
                (measured - curve).abs() < 0.1,
                "{hz} Hz: measured {measured}, curve {curve}"
            );
        }
        // The bell cuts by its gain at its centre; flat bands do nothing.
        assert!((eq_response_db(&bands[2..3], 1500.0, 48000.0) + 9.0).abs() < 0.01);
        assert!(eq_response_db(&[EqBand::new(BandShape::Bell, 500.0)], 2000.0, 48000.0).abs() < 1e-3);
    }
}
