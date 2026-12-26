//! Tap tempo: a tempo from the times of key presses or button clicks.

/// Taps further apart than this, in seconds, start a new count.
const RESET_AFTER: f64 = 2.0;
/// How many of the latest taps the tempo is averaged over.
const KEEP: usize = 8;

/// The times of the latest taps.
#[derive(Debug, Default, Clone)]
pub struct TapTempo {
    taps: Vec<f64>,
}

impl TapTempo {
    /// Records a tap at `now` seconds (any clock that only goes forward) and returns the tempo in
    /// BPM once there are two taps, rounded to 0.1 and kept within 20–300.
    pub fn tap(&mut self, now: f64) -> Option<f64> {
        if self
            .taps
            .last()
            .is_some_and(|&last| now - last > RESET_AFTER || now <= last)
        {
            self.taps.clear();
        }
        self.taps.push(now);
        if self.taps.len() > KEEP {
            self.taps.remove(0);
        }
        let (first, last) = (*self.taps.first()?, *self.taps.last()?);
        let beats = self.taps.len() - 1;
        if beats == 0 {
            return None;
        }
        let bpm = 60.0 * beats as f64 / (last - first);
        Some(((bpm * 10.0).round() / 10.0).clamp(20.0, 300.0))
    }

    /// How many taps count towards the tempo.
    pub fn count(&self) -> usize {
        self.taps.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_the_latest_taps() {
        let mut t = TapTempo::default();
        assert_eq!(t.tap(10.0), None);
        assert_eq!(t.tap(10.5), Some(120.0));
        // Uneven taps average out: 2 beats over 1.1 s, then 3 beats over 1.5 s.
        assert_eq!(t.tap(11.1), Some(109.1));
        assert_eq!(t.tap(11.5), Some(120.0));
        // Only the latest taps count.
        for i in 1..=KEEP {
            t.tap(11.5 + i as f64);
        }
        assert_eq!(t.count(), KEEP);
        assert_eq!(t.tap(11.5 + KEEP as f64 + 1.0), Some(60.0));
    }

    #[test]
    fn starts_over_after_a_pause() {
        let mut t = TapTempo::default();
        t.tap(0.0);
        t.tap(0.5);
        assert_eq!(t.tap(5.0), None);
        assert_eq!(t.count(), 1);
        assert_eq!(t.tap(5.25), Some(240.0));
        assert_eq!(t.tap(5.25), None, "a clock that went back starts over");
    }
}
