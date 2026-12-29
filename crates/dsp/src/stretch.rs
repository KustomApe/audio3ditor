//! Time-stretching and pitch-shifting of audio clips, in the time domain (WSOLA).
//!
//! A stretched clip plays its source in grains, each faded in and out so two overlapping ones
//! always add up to one. A grain starts every half grain on the timeline, from where the stretch
//! has got to in the source, and plays it `ratio` times as fast: the stretch sets the speed and
//! the ratio the pitch. Each grain is moved a little, up to a period of a low note, to where the
//! source sounds most like the grain before it carrying on, so their waves line up instead of
//! cancelling. The line-up goes on from grain to grain as the clip plays and starts again where
//! playback jumps, so a clip played from the same place sounds the same in any blocks and in an
//! export.

use std::collections::HashMap;

use audio3ditor_types::{AudioData, Id};

/// How long each grain is, in seconds.
pub const GRAIN: f64 = 0.06;
const HOP: f64 = GRAIN / 2.0;
/// How far a grain may move to line up with the one before, either way, in seconds: a period of
/// 50 Hz.
const SEEK: f64 = 0.01;
/// How much of the source is compared when lining up, in seconds.
const WINDOW: f64 = 0.012;
/// The most samples a second compared when lining up.
const COMPARE_RATE: f64 = 8000.0;

/// How a clip plays its source: from `offset` seconds, `stretch` seconds on the timeline for each
/// of the source, and its waves `ratio` times as fast.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stretch {
    pub offset: f64,
    pub stretch: f64,
    pub ratio: f64,
}

impl Stretch {
    /// Where in `data` grain `j` starts before it is lined up, in seconds. A grain near the end
    /// plays the end of the source rather than running off it.
    fn plain(&self, data: &AudioData, j: u64) -> f64 {
        let at = self.offset + j as f64 * HOP / self.stretch;
        let last = data.duration() - GRAIN * self.ratio;
        if at > last && last > self.offset { last } else { at }
    }
}

/// The two grains sounding `local` seconds into a clip: grain `k` and how loud it is, the one
/// before it being as loud as the rest.
pub fn grain_at(local: f64) -> (u64, f64) {
    let k = (local / HOP).floor().max(0.0);
    let into = local - k * HOP;
    (k as u64, (std::f64::consts::PI * into / GRAIN).sin().powi(2))
}

/// Where in the source, in seconds, grain `k` plays `local` seconds into the clip, given where
/// it starts.
pub fn grain_pos(s: &Stretch, k: u64, start: f64, local: f64) -> f64 {
    start + (local - k as f64 * HOP) * s.ratio
}

/// The grain before the first plays on from the clip's start, so its attack is kept.
pub fn before_first(s: &Stretch, local: f64) -> f64 {
    s.offset + local * s.ratio
}

/// Where the grains of each stretched clip start, as they are worked out.
#[derive(Default)]
pub struct Aligner {
    clips: HashMap<Id, Lined>,
}

/// A clip's grain starts: how it played its source when they were worked out, and the moves of
/// the grains from `first` on, each lined up with the one before.
struct Lined {
    source: Id,
    stretch: Stretch,
    rate: u32,
    first: u64,
    moves: Vec<f64>,
}

impl Aligner {
    /// Where grain `j` of clip `clip`, which plays `data` (source `source`) as `s`, starts in
    /// the source, in seconds. Asked for grain after grain, as playback goes on, each is lined up
    /// with the one before; asked for one far from those worked out, as after a seek, it starts
    /// again from there.
    pub fn start(&mut self, clip: Id, source: Id, data: &AudioData, s: &Stretch, j: u64) -> f64 {
        if self.clips.len() > 256 {
            self.clips.clear();
        }
        let fresh = || Lined {
            source,
            stretch: *s,
            rate: data.sample_rate,
            first: j,
            moves: Vec::new(),
        };
        let lined = self.clips.entry(clip).or_insert_with(fresh);
        let next = lined.first + lined.moves.len() as u64;
        if lined.source != source
            || lined.stretch != *s
            || lined.rate != data.sample_rate
            || j < lined.first
            || j > next + REACH
        {
            *lined = fresh();
        }
        while lined.first + (lined.moves.len() as u64) <= j {
            let g = lined.first + lined.moves.len() as u64;
            let shift = match lined.moves.last() {
                None => 0.0,
                Some(&last) => {
                    // Where the grain before has got to when this one starts.
                    let on = s.plain(data, g - 1) + last + HOP * s.ratio;
                    best_shift(data, on, s.plain(data, g))
                }
            };
            lined.moves.push(shift);
        }
        s.plain(data, j) + lined.moves[(j - lined.first) as usize]
    }
}

/// How many grains past those worked out are lined up in turn rather than starting again.
const REACH: u64 = 64;

/// The move, within [`SEEK`] either way, after which the source from `plain` seconds sounds most
/// like it does from `target`.
fn best_shift(data: &AudioData, target: f64, plain: f64) -> f64 {
    const POINTS: usize = (WINDOW * COMPARE_RATE) as usize;
    let rate = data.sample_rate as f64;
    let step = (rate / COMPARE_RATE).round().max(1.0);
    let at = |pos: f64| {
        (0..data.channels.len().min(2))
            .map(|ch| data.sample_at(ch, pos))
            .sum::<f32>()
    };
    let mut reference = [0.0f32; POINTS];
    for (i, v) in reference.iter_mut().enumerate() {
        *v = at(target * rate + i as f64 * step);
    }
    if reference.iter().all(|&v| v == 0.0) {
        return 0.0;
    }
    let reach = (SEEK * rate / step) as i64;
    // Not before the start of the source.
    let lowest = (-(plain * rate / step).floor() as i64).max(-reach);
    let (mut best, mut best_score) = (0i64, f32::NEG_INFINITY);
    for d in lowest..=reach {
        let from = plain * rate + d as f64 * step;
        let (mut dot, mut energy) = (0.0f32, 1e-9f32);
        for (i, r) in reference.iter().enumerate() {
            let x = at(from + i as f64 * step);
            dot += r * x;
            energy += x * x;
        }
        let score = dot / energy.sqrt();
        // The smallest move wins a tie, so a still source isn't moved.
        if score > best_score + 1e-6 || (score >= best_score - 1e-6 && d.abs() < best.abs()) {
            (best, best_score) = (d, score.max(best_score));
        }
    }
    best as f64 * step / rate
}
