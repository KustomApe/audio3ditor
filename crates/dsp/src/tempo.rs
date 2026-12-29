//! Finding the tempo of a recording, and where its beats fall, from its attacks.

/// A recording's tempo and the time of its first beat, in seconds from where it was read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TempoEstimate {
    pub bpm: f64,
    pub first_beat: f64,
}

/// The tempos an estimate is folded into, as [`audio3ditor_types::guess_bpm`] does.
const SLOWEST: f64 = 70.0;
const FASTEST: f64 = 180.0;
/// How many seconds are read at most.
const LONGEST: f64 = 60.0;

/// How strongly something starts at each step of `hop` samples of `mono`: the rise in the level
/// of its high frequencies, above the average rise around it.
fn onsets(mono: &[f32], hop: usize) -> Vec<f32> {
    let frames = mono.len() / hop;
    let mut level = Vec::with_capacity(frames);
    let mut previous = 0.0f32;
    for frame in mono.chunks_exact(hop) {
        // The difference of successive samples: a high-pass that brings out attacks.
        let mut energy = 0.0f32;
        for &x in frame {
            let d = x - previous;
            previous = x;
            energy += d * d;
        }
        level.push((energy / hop as f32 + 1e-10).ln());
    }
    // Before the first step, as quiet as the quietest: a sound from the very start is an onset.
    let quietest = level.iter().copied().fold(f32::INFINITY, f32::min);
    let mut rise: Vec<f32> = level
        .first()
        .map(|&l| (l - quietest).max(0.0))
        .into_iter()
        .chain(level.windows(2).map(|w| (w[1] - w[0]).max(0.0)))
        .collect();
    // Above the average of the quarter second either side.
    let reach = (rise.len() / 2).clamp(1, (0.25 * 1000.0 / 4.0) as usize);
    let mut sums = vec![0.0f32; rise.len() + 1];
    for (i, &r) in rise.iter().enumerate() {
        sums[i + 1] = sums[i] + r;
    }
    let mean: Vec<f32> = (0..rise.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(reach), (i + reach + 1).min(rise.len()));
            (sums[b] - sums[a]) / (b - a) as f32
        })
        .collect();
    for (r, m) in rise.iter_mut().zip(mean) {
        *r = (*r - m).max(0.0);
    }
    rise
}

/// `signal` at fractional index `at`, linearly between samples; 0 past its end.
fn at(signal: &[f32], at: f64) -> f32 {
    let i = at.floor() as usize;
    let t = (at - i as f64) as f32;
    match (signal.get(i), signal.get(i + 1)) {
        (Some(&a), Some(&b)) => a + (b - a) * t,
        (Some(&a), None) => a,
        _ => 0.0,
    }
}

/// How well a beat every `period` steps lines up with `onsets`, at its best phase: the mean onset
/// on the beats, and that phase.
fn pulse(onsets: &[f32], period: f64) -> (f32, f64) {
    let mut best = (0.0, 0.0);
    let mut phase = 0.0;
    while phase < period {
        let (mut sum, mut count) = (0.0, 0);
        let mut t = phase;
        while t < onsets.len() as f64 {
            // Half as much for the off-beat, so a beat beats its half.
            sum += at(onsets, t) + 0.5 * at(onsets, t + period / 2.0);
            count += 1;
            t += period;
        }
        let score = sum / count.max(1) as f32;
        if score > best.0 {
            best = (score, phase);
        }
        phase += 1.0;
    }
    best
}

/// The tempo of `channels` at `rate` samples a second, read from `from` seconds for `length`
/// seconds (at most a minute), between 70 and 180 BPM; none when nothing in it keeps a beat.
pub fn estimate(channels: &[Vec<f32>], rate: u32, from: f64, length: f64) -> Option<TempoEstimate> {
    let rate_f = rate.max(1) as f64;
    let start = (from.max(0.0) * rate_f) as usize;
    let frames = channels.iter().map(Vec::len).min()?;
    let end = (start + (length.min(LONGEST) * rate_f) as usize).min(frames);
    if end <= start {
        return None;
    }
    let mono: Vec<f32> = (start..end)
        .map(|i| channels.iter().map(|c| c[i]).sum::<f32>() / channels.len() as f32)
        .collect();
    // Steps of about 4 ms.
    let hop = (rate / 250).max(1) as usize;
    let steps_per_sec = rate_f / hop as f64;
    let onsets = onsets(&mono, hop);
    let period = |bpm: f64| steps_per_sec * 60.0 / bpm;
    // At least four beats of the slowest tempo.
    if onsets.len() as f64 <= period(SLOWEST) * 4.0 {
        return None;
    }

    // Roughly: the lag at which the onsets repeat best, with its double to favour whole beats.
    let correlation = |lag: usize| {
        if lag >= onsets.len() {
            return 0.0;
        }
        let n = onsets.len() - lag;
        onsets[..n]
            .iter()
            .zip(&onsets[lag..])
            .map(|(a, b)| a * b)
            .sum::<f32>()
            / n as f32
    };
    let (short, long) = (
        period(FASTEST * 2.0) as usize,
        period(SLOWEST / 2.0).ceil() as usize,
    );
    let scores: Vec<(usize, f32)> = (short.max(1)..=long)
        .map(|l| (l, correlation(l) + 0.5 * correlation(2 * l)))
        .collect();
    // The strongest few peaks, each folded into the tempos looked for.
    let mut peaks: Vec<(usize, f32)> = scores
        .windows(3)
        .filter(|w| w[1].1 > w[0].1 && w[1].1 >= w[2].1 && w[1].1 > 0.0)
        .map(|w| w[1])
        .collect();
    peaks.sort_by(|a, b| b.1.total_cmp(&a.1));
    let roughs = peaks.iter().take(6).map(|&(lag, _)| {
        let mut bpm = 60.0 * steps_per_sec / lag as f64;
        while bpm < SLOWEST {
            bpm *= 2.0;
        }
        while bpm >= FASTEST {
            bpm /= 2.0;
        }
        bpm
    });

    // Then finely: of the tempos near those, the one whose beats land on the most onsets.
    let mut best = (0.0f32, 0.0, 0.0);
    for rough in roughs {
        let mut bpm = rough * 0.97;
        while bpm <= rough * 1.03 {
            let (score, phase) = pulse(&onsets, period(bpm));
            if score > best.0 {
                best = (score, bpm, phase);
            }
            bpm += 0.02;
        }
    }
    let (score, bpm, phase) = best;
    // The earliest beat of that grid: one a step or two before the start is on it.
    let phase = if phase - period(bpm) > -2.0 {
        (phase - period(bpm)).max(0.0)
    } else {
        phase
    };
    (score > 0.0).then(|| TempoEstimate {
        bpm: (bpm * 100.0).round() / 100.0,
        first_beat: phase / steps_per_sec,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `bars` bars of four beats of a drum loop at `bpm`, starting `first` seconds in: a kick on
    /// each beat, a snare on two and four, a hi-hat on each eighth, at 44.1 kHz.
    fn drum_loop(bpm: f64, first: f64, bars: usize) -> Vec<f32> {
        let rate = 44_100.0;
        let beat = 60.0 / bpm;
        let len = ((first + bars as f64 * 4.0 * beat) * rate) as usize;
        let mut out = vec![0.0f32; len];
        let mut seed = 1u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 * 2.0 - 1.0
        };
        let hit = |out: &mut [f32], at: f64, secs: f64, f: &mut dyn FnMut(f64) -> f32| {
            let from = (at * rate) as usize;
            for i in 0..(secs * rate) as usize {
                if let Some(o) = out.get_mut(from + i) {
                    *o += f(i as f64 / rate);
                }
            }
        };
        for k in 0..bars * 8 {
            let at = first + k as f64 * beat / 2.0;
            hit(&mut out, at, 0.04, &mut |t| {
                0.2 * noise() * (-t * 80.0).exp() as f32
            });
            if k % 2 == 0 {
                hit(&mut out, at, 0.3, &mut |t| {
                    0.8 * ((t * 55.0 * std::f64::consts::TAU).sin() * (-t * 12.0).exp()) as f32
                });
            }
            if k % 4 == 2 {
                hit(&mut out, at, 0.15, &mut |t| {
                    0.5 * noise() * (-t * 25.0).exp() as f32
                });
            }
        }
        out
    }

    #[test]
    fn finds_the_tempo_and_first_beat_of_a_drum_loop() {
        for (bpm, first) in [(123.0, 0.15), (92.0, 0.0), (140.0, 0.31), (75.5, 0.05)] {
            let audio = drum_loop(bpm, first, 8);
            let found = estimate(&[audio], 44_100, 0.0, 600.0).expect("a beat");
            assert!((found.bpm - bpm).abs() < 1.0, "{bpm}: found {}", found.bpm);
            assert!(
                (found.first_beat - first).abs() < 0.02,
                "{bpm}: first beat at {} not {first}",
                found.first_beat
            );
        }
    }

    #[test]
    fn reads_from_where_it_is_asked_and_finds_nothing_in_silence() {
        let audio = drum_loop(110.0, 0.0, 8);
        // From half a beat in, the next beat is half a beat later.
        let half = 30.0 / 110.0;
        let found = estimate(&[audio.clone(), audio], 44_100, half, 600.0).unwrap();
        assert!((found.bpm - 110.0).abs() < 1.0);
        assert!((found.first_beat - half).abs() < 0.02, "{}", found.first_beat);
        assert_eq!(estimate(&[vec![0.0; 44_100 * 8]], 44_100, 0.0, 8.0), None);
        assert_eq!(estimate(&[vec![0.0; 100]], 44_100, 0.0, 8.0), None);
    }
}
