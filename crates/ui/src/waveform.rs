//! Min/max overviews of sources, so long files draw quickly at any zoom.

use std::collections::HashMap;
use std::sync::Arc;

use audio3ditor_types::{AudioData, Id};
use egui::{Color32, Painter, Pos2, Rect, Stroke};

const BLOCK: usize = 256;

pub struct Peaks {
    data: Arc<AudioData>,
    min: Vec<f32>,
    max: Vec<f32>,
}

impl Peaks {
    fn new(data: Arc<AudioData>) -> Self {
        let blocks = data.frames().div_ceil(BLOCK);
        let (mut min, mut max) = (vec![0.0f32; blocks], vec![0.0f32; blocks]);
        for ch in &data.channels {
            for (b, chunk) in ch.chunks(BLOCK).enumerate() {
                for &v in chunk {
                    min[b] = min[b].min(v);
                    max[b] = max[b].max(v);
                }
            }
        }
        Self { data, min, max }
    }

    /// The lowest and highest sample between frames `from` and `to`.
    fn range(&self, from: f64, to: f64) -> (f32, f32) {
        let frames = self.data.frames();
        let from = (from.max(0.0) as usize).min(frames);
        let to = (to.max(0.0).ceil() as usize).clamp(from, frames);
        if to <= from {
            return (0.0, 0.0);
        }
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        if to - from >= BLOCK * 2 {
            for b in from / BLOCK..to.div_ceil(BLOCK).min(self.min.len()) {
                lo = lo.min(self.min[b]);
                hi = hi.max(self.max[b]);
            }
        } else {
            for ch in &self.data.channels {
                for &v in &ch[from..to] {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
        }
        (lo, hi)
    }
}

#[derive(Default)]
pub struct PeakCache {
    peaks: HashMap<Id, Peaks>,
}

impl PeakCache {
    pub fn get(&mut self, id: Id, data: &Arc<AudioData>) -> &Peaks {
        let stale = self.peaks.get(&id).is_none_or(|p| !Arc::ptr_eq(&p.data, data));
        if stale {
            self.peaks.insert(id, Peaks::new(data.clone()));
        }
        &self.peaks[&id]
    }
}

/// Draws the part of the source from `offset` seconds that spans `rect`, `secs_per_px` per pixel,
/// clipped to `visible`.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    painter: &Painter,
    peaks: &Peaks,
    rect: Rect,
    visible: Rect,
    offset: f64,
    secs_per_px: f64,
    gain: f32,
    color: Color32,
) {
    let rate = peaks.data.sample_rate as f64;
    let mid = rect.center().y;
    let half = rect.height() * 0.48;
    let x0 = rect.left().max(visible.left()).floor() as i32;
    let x1 = rect.right().min(visible.right()).ceil() as i32;
    let stroke = Stroke::new(1.0_f32, color);
    for x in x0..x1 {
        let t = offset + (x as f64 - rect.left() as f64) * secs_per_px;
        let (lo, hi) = peaks.range(t * rate, (t + secs_per_px) * rate);
        let (lo, hi) = ((lo * gain).clamp(-1.0, 1.0), (hi * gain).clamp(-1.0, 1.0));
        let (y0, y1) = (mid - hi * half, mid - lo * half);
        painter.line_segment(
            [
                Pos2::new(x as f32 + 0.5, y0),
                Pos2::new(x as f32 + 0.5, y1.max(y0 + 1.0)),
            ],
            stroke,
        );
    }
}
