//! The spectrum analyser: the last moments of the master and of one watched track, captured on the
//! audio thread, and their spectra worked out on the UI's.

/// How many samples a spectrum is taken over: about 85 ms at 48 kHz.
pub const SCOPE_LEN: usize = 4096;

/// The last [`SCOPE_LEN`] samples of a signal, in mono.
#[derive(Debug, Clone)]
pub struct Ring {
    buf: Vec<f32>,
    pos: usize,
}

impl Default for Ring {
    fn default() -> Self {
        Self {
            buf: vec![0.0; SCOPE_LEN],
            pos: 0,
        }
    }
}

impl Ring {
    pub fn push(&mut self, samples: impl IntoIterator<Item = f32>) {
        for x in samples {
            self.buf[self.pos] = x;
            self.pos = (self.pos + 1) % SCOPE_LEN;
        }
    }

    /// The samples, oldest first.
    pub fn ordered(&self) -> Vec<f32> {
        let mut out = self.buf[self.pos..].to_vec();
        out.extend_from_slice(&self.buf[..self.pos]);
        out
    }

    pub fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

/// An in-place radix-2 FFT; `re.len()` must be a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -std::f64::consts::TAU / len as f64;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (s, c) = (angle * k as f64).sin_cos();
                let (s, c) = (s as f32, c as f32);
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

/// The level of each frequency bin of `samples` (a power of two long) through a Hann window, in
/// dB, where a full-scale sine reads 0 dB. Bin `k` is at `k * sample_rate / samples.len()` Hz;
/// there are `samples.len() / 2 + 1` of them.
pub fn spectrum_db(samples: &[f32]) -> Vec<f32> {
    let n = samples.len();
    assert!(
        n.is_power_of_two(),
        "the spectrum needs a power of two of samples"
    );
    let window: Vec<f32> = (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect();
    let sum: f32 = window.iter().sum();
    let mut re: Vec<f32> = samples.iter().zip(&window).map(|(x, w)| x * w).collect();
    let mut im = vec![0.0; n];
    fft(&mut re, &mut im);
    (0..=n / 2)
        .map(|k| {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() * 2.0 / sum;
            20.0 * mag.max(1e-10).log10()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sine_shows_at_its_frequency() {
        let rate = 48000.0;
        let hz = 1500.0; // exactly bin 128 of 4096
        let x: Vec<f32> = (0..SCOPE_LEN)
            .map(|i| (std::f32::consts::TAU * hz * i as f32 / rate).sin() * 0.5)
            .collect();
        let s = spectrum_db(&x);
        assert_eq!(s.len(), SCOPE_LEN / 2 + 1);
        let bin = (hz * SCOPE_LEN as f32 / rate) as usize;
        let loudest = s.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert_eq!(loudest, bin);
        assert!((s[bin] + 6.02).abs() < 0.1, "half scale reads -6 dB: {}", s[bin]);
        assert!(s[bin + 20] < -80.0 && s[bin - 20] < -80.0, "leakage stays low");
    }

    #[test]
    fn rings_keep_the_newest_samples_in_order() {
        let mut ring = Ring::default();
        ring.push((0..SCOPE_LEN + 10).map(|i| i as f32));
        let out = ring.ordered();
        assert_eq!(out[0], 10.0);
        assert_eq!(out[SCOPE_LEN - 1], (SCOPE_LEN + 9) as f32);
    }
}
