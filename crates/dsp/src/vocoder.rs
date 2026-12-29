//! Time-stretching and pitch-shifting of audio clips in the frequency domain: a phase vocoder
//! with identity phase locking, for chords and pads that a time-domain stretch makes waver.
//!
//! The clip's source is stretched by `stretch × ratio` into frames a quarter of a frame apart,
//! then read `ratio` times as fast: the stretch sets the speed and the ratio the pitch. Each frame
//! keeps the source's magnitudes and moves on each peak's phase by its own frequency, the bins
//! around a peak keeping their phase to it, so partials stay whole and steady. As with the
//! time-domain stretch, the phases go on from frame to frame as the clip plays and start again
//! where playback jumps, so a clip played from the same place sounds the same in any blocks and
//! in an export.

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use audio3ditor_types::{AudioData, Id};

use crate::stretch::Stretch;

/// Samples in a frame.
const N: usize = 2048;
/// Samples between frames of the stretched signal.
const HOP: usize = N / 4;
const BINS: usize = N / 2 + 1;
/// How many frames are kept, of the four that sound at once and those before.
const KEPT: usize = 8;
/// How many frames past those worked out are worked out in turn rather than starting again.
const REACH: i64 = 64;
/// What overlapping Hann windows, applied twice, add up to at a quarter-frame hop.
const OVERLAP: f32 = 1.5;

/// A radix-2 FFT of [`N`] points with its tables worked out once.
struct Fft {
    twiddles: Vec<(f32, f32)>,
    reversed: Vec<usize>,
    window: Vec<f32>,
}

impl Fft {
    fn new() -> Self {
        let bits = N.trailing_zeros();
        Self {
            twiddles: (0..N / 2)
                .map(|k| {
                    let (s, c) = (-TAU * k as f64 / N as f64).sin_cos();
                    (c as f32, s as f32)
                })
                .collect(),
            reversed: (0..N).map(|i| i.reverse_bits() >> (usize::BITS - bits)).collect(),
            window: (0..N)
                .map(|i| (0.5 - 0.5 * (TAU * i as f64 / N as f64).cos()) as f32)
                .collect(),
        }
    }

    /// In place, forward; for the inverse, conjugate before and after and divide by [`N`].
    fn transform(&self, re: &mut [f32], im: &mut [f32]) {
        for (i, &j) in self.reversed.iter().enumerate() {
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= N {
            let step = N / len;
            for start in (0..N).step_by(len) {
                for k in 0..len / 2 {
                    let (c, s) = self.twiddles[k * step];
                    let (a, b) = (start + k, start + k + len / 2);
                    let tr = re[b] * c - im[b] * s;
                    let ti = re[b] * s + im[b] * c;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            len <<= 1;
        }
    }
}

/// The phases of one channel as the frames go on.
#[derive(Clone)]
struct Phases {
    /// Of the source where the last frame read it.
    analysis: Vec<f64>,
    /// Given to the last frame.
    synthesis: Vec<f64>,
}

/// A clip's frames: how it played its source when they were worked out, the next frame to work
/// out and the phases before it, and the last frames, each channel's [`N`] samples.
struct Frames {
    source: Id,
    stretch: Stretch,
    rate: u32,
    next: i64,
    phases: Vec<Phases>,
    kept: Vec<(i64, Vec<Vec<f32>>)>,
}

/// The phase vocoder's frames of each clip that uses it, as they are worked out.
pub struct Vocoder {
    clips: HashMap<Id, Frames>,
    fft: Fft,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Default for Vocoder {
    fn default() -> Self {
        Self {
            clips: HashMap::new(),
            fft: Fft::new(),
            re: vec![0.0; N],
            im: vec![0.0; N],
        }
    }
}

impl Vocoder {
    /// Clip `clip`'s sound `local` seconds into it, left and right, playing `data` (source
    /// `source`) as `s`. Asked for in order, as playback goes on, the frames carry on from one
    /// another; asked for far from those worked out, as after a seek, they start again there.
    pub fn sample(&mut self, clip: Id, source: Id, data: &AudioData, s: &Stretch, local: f64) -> (f32, f32) {
        if self.clips.len() > 256 {
            self.clips.clear();
        }
        let channels = data.channels.len().clamp(1, 2);
        let fresh = |next| Frames {
            source,
            stretch: *s,
            rate: data.sample_rate,
            next,
            phases: Vec::new(),
            kept: Vec::new(),
        };
        // Where in the stretched signal, in its samples, and the frames that sound there.
        let pos = local * s.ratio * data.sample_rate as f64;
        let n = pos.floor() as i64;
        let first = (n + 1 - (N / 2) as i64).div_euclid(HOP as i64) + 1;
        let last = (n + 1 + (N / 2) as i64).div_euclid(HOP as i64);
        let frames = self.clips.entry(clip).or_insert_with(|| fresh(first));
        if frames.source != source || frames.stretch != *s || frames.rate != data.sample_rate {
            *frames = fresh(first);
        }
        for m in first..=last {
            let kept = frames.kept.iter().any(|(k, _)| *k == m);
            if kept {
                continue;
            }
            if m < frames.next || m > frames.next + REACH {
                *frames = fresh(m);
            }
            while frames.next <= m {
                let k = frames.next;
                let made = make_frame(
                    &self.fft,
                    &mut self.re,
                    &mut self.im,
                    frames,
                    data,
                    s,
                    k,
                    channels,
                );
                if frames.kept.len() >= KEPT {
                    frames.kept.remove(0);
                }
                frames.kept.push((k, made));
                frames.next += 1;
            }
        }
        // The stretched signal at `n` and `n + 1`, between them.
        let t = (pos - n as f64) as f32;
        let mut out = [0.0f32; 2];
        for (ch, out) in out.iter_mut().enumerate() {
            let ch = ch.min(channels - 1);
            let at = |n: i64| {
                frames
                    .kept
                    .iter()
                    .filter_map(|(m, f)| {
                        let i = n - m * HOP as i64 + (N / 2) as i64;
                        (0..N as i64).contains(&i).then(|| f[ch][i as usize])
                    })
                    .sum::<f32>()
            };
            let (a, b) = (at(n), at(n + 1));
            *out = a + (b - a) * t;
        }
        (out[0], out[1])
    }
}

/// Works out frame `m` of each of `channels` channels: the source around where it reads it,
/// with its peaks' phases carried on from the frame before and the bins around each locked to
/// their peak.
#[allow(clippy::too_many_arguments)]
fn make_frame(
    fft: &Fft,
    re: &mut [f32],
    im: &mut [f32],
    frames: &mut Frames,
    data: &AudioData,
    s: &Stretch,
    m: i64,
    channels: usize,
) -> Vec<Vec<f32>> {
    let rate = data.sample_rate as f64;
    let factor = (s.stretch * s.ratio).max(1e-6);
    let analysis_hop = HOP as f64 / factor;
    let centre = s.offset * rate + m as f64 * analysis_hop;
    let from = s.offset * rate;
    let first = frames.phases.is_empty();
    let mut out = Vec::with_capacity(channels);
    for ch in 0..channels {
        for i in 0..N {
            let at = centre - (N / 2) as f64 + i as f64;
            // Nothing before the clip's start in its source.
            let x = if at < from { 0.0 } else { data.sample_at(ch, at) };
            re[i] = x * fft.window[i];
            im[i] = 0.0;
        }
        fft.transform(re, im);
        let magnitude: Vec<f32> = (0..BINS).map(|k| re[k].hypot(im[k])).collect();
        let analysis: Vec<f64> = (0..BINS).map(|k| (im[k] as f64).atan2(re[k] as f64)).collect();
        let synthesis = if first {
            analysis.clone()
        } else {
            let before = &frames.phases[ch];
            // Each peak's phase moves on by its own frequency.
            let mut synthesis = vec![0.0; BINS];
            let peaks: Vec<usize> = (0..BINS)
                .filter(|&k| {
                    let m = magnitude[k];
                    m > 0.0
                        && (k < 1 || m > magnitude[k - 1])
                        && (k < 2 || m > magnitude[k - 2])
                        && magnitude.get(k + 1).is_none_or(|&n| m >= n)
                        && magnitude.get(k + 2).is_none_or(|&n| m >= n)
                })
                .collect();
            for &k in &peaks {
                let expected = TAU * k as f64 / N as f64 * analysis_hop;
                let wander = wrap(analysis[k] - before.analysis[k] - expected);
                let frequency = (expected + wander) / analysis_hop;
                synthesis[k] = before.synthesis[k] + frequency * HOP as f64;
            }
            // The bins between keep their phase to the nearest peak, by the lowest point between.
            let mut region = 0;
            for k in 0..BINS {
                if peaks.is_empty() {
                    synthesis[k] = analysis[k];
                    continue;
                }
                while region + 1 < peaks.len() {
                    let (a, b) = (peaks[region], peaks[region + 1]);
                    let low = (a..=b)
                        .min_by(|&x, &y| magnitude[x].total_cmp(&magnitude[y]))
                        .unwrap_or(a);
                    if k > low { region += 1 } else { break }
                }
                let p = peaks[region];
                if k != p {
                    synthesis[k] = synthesis[p] + analysis[k] - analysis[p];
                }
            }
            synthesis
        };
        for k in 0..BINS {
            let (sin, cos) = synthesis[k].sin_cos();
            re[k] = magnitude[k] * cos as f32;
            im[k] = -(magnitude[k] * sin as f32);
        }
        // The other half mirrors it, conjugated for the inverse.
        for k in BINS..N {
            re[k] = re[N - k];
            im[k] = -im[N - k];
        }
        fft.transform(re, im);
        let scale = 1.0 / (N as f32 * OVERLAP);
        out.push((0..N).map(|i| re[i] * fft.window[i] * scale).collect());
        let phases = Phases {
            analysis,
            synthesis: synthesis.iter().map(|p| wrap(*p)).collect(),
        };
        if first {
            frames.phases.push(phases);
        } else {
            frames.phases[ch] = phases;
        }
    }
    out
}

/// `phase` brought within -π to π.
fn wrap(phase: f64) -> f64 {
    phase - TAU * ((phase + PI) / TAU).floor()
}
