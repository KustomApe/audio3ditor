//! The spectrum analyser window: the master's spectrum, with the selected track's over it.

use crate::i18n::tr;
use audio3ditor_dsp::spectrum::spectrum_db;
use egui::{Align2, Context, CornerRadius, Pos2, Rect, Stroke, pos2, vec2};

use crate::eq::{draw_freq_grid, x_freq};
use crate::{App, theme};

/// The quietest level shown, in dB.
const FLOOR: f32 = -90.0;
/// How far a level falls between frames, in dB, so peaks linger a moment.
const FALL: f32 = 1.5;
/// How many points a curve is drawn with.
const POINTS: usize = 240;

#[derive(Default)]
pub(crate) struct Analyzer {
    pub(crate) open: bool,
    master: Vec<f32>,
    track: Vec<f32>,
}

/// The level at each of [`POINTS`] across `rect`, from `spectrum` (bins of `rate / 2 / (len - 1)`
/// Hz): the loudest bin under each point.
fn levels(spectrum: &[f32], rate: f32, rect: Rect) -> Vec<f32> {
    let bin_hz = rate / 2.0 / (spectrum.len() - 1) as f32;
    (0..POINTS)
        .map(|k| {
            let at = |k: f32| x_freq(rect, rect.left() + rect.width() * k / POINTS as f32) / bin_hz;
            let lo = (at(k as f32 - 0.5).floor() as usize).max(1);
            let hi = (at(k as f32 + 0.5).ceil() as usize)
                .max(lo + 1)
                .min(spectrum.len());
            spectrum[lo.min(hi - 1)..hi].iter().copied().fold(FLOOR, f32::max)
        })
        .collect()
}

/// Lets each level fall slowly towards the new one.
fn settle(old: &mut Vec<f32>, new: Vec<f32>) {
    if old.len() != new.len() {
        *old = new;
        return;
    }
    for (o, n) in old.iter_mut().zip(new) {
        *o = n.max(*o - FALL);
    }
}

fn curve(rect: Rect, levels: &[f32]) -> Vec<Pos2> {
    levels
        .iter()
        .enumerate()
        .map(|(k, db)| {
            let x = rect.left() + rect.width() * (k as f32 + 0.5) / POINTS as f32;
            let t = ((db - FLOOR) / -FLOOR).clamp(0.0, 1.0);
            pos2(x, rect.bottom() - t * rect.height())
        })
        .collect()
}

pub(crate) fn window(app: &mut App, ctx: &Context) {
    let Some(output) = &app.output else {
        return;
    };
    let meters = output.meters.clone();
    let rate = output.sample_rate as f32;
    if !app.analyzer.open {
        meters.watch(None);
        return;
    }
    meters.watch(app.selected_track);
    let track_name = app
        .selected_track
        .and_then(|id| app.session.project.track(id))
        .map(|t| (t.name.clone(), theme::track_color(t.color)));
    let mut open = true;
    egui::Window::new(tr("Spectrum Analyzer"))
        // The same window whatever the language.
        .id(egui::Id::new("Spectrum Analyzer window"))
        .open(&mut open)
        .default_size(vec2(520.0, 260.0))
        .min_size(vec2(320.0, 160.0))
        .resizable(true)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, CornerRadius::same(theme::ROUND), theme::LANE);
            draw_freq_grid(&painter, rect);
            for db in [-72.0, -54.0, -36.0, -18.0] {
                let y = rect.bottom() - (db - FLOOR) / -FLOOR * rect.height();
                painter.line_segment(
                    [pos2(rect.left(), y), pos2(rect.right(), y)],
                    Stroke::new(1.0_f32, theme::GRID_SUB),
                );
                painter.text(
                    pos2(rect.right() - 3.0, y - 1.0),
                    Align2::RIGHT_BOTTOM,
                    format!("{db}"),
                    theme::font(theme::SIZE_TAG),
                    theme::TEXT_DIM,
                );
            }
            let (master, track) = meters.scopes();
            settle(
                &mut app.analyzer.master,
                levels(&spectrum_db(&master), rate, rect),
            );
            let mut legend = vec![(tr("Master"), theme::TEXT)];
            if let Some((name, color)) = &track_name {
                settle(&mut app.analyzer.track, levels(&spectrum_db(&track), rate, rect));
                let fill: Vec<Pos2> = curve(rect, &app.analyzer.track);
                painter.add(egui::Shape::line(fill, Stroke::new(1.5_f32, *color)));
                legend.push((name.as_str(), *color));
            }
            painter.add(egui::Shape::line(
                curve(rect, &app.analyzer.master),
                Stroke::new(1.5_f32, theme::TEXT.gamma_multiply(0.9)),
            ));
            let mut y = rect.top() + 4.0;
            for (name, color) in legend {
                painter.text(
                    pos2(rect.left() + 6.0, y),
                    Align2::LEFT_TOP,
                    name,
                    theme::font(theme::SIZE_SMALL),
                    color,
                );
                y += 13.0;
            }
        });
    if !open {
        app.analyzer.open = false;
        meters.watch(None);
    }
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eq::freq_x;

    #[test]
    fn each_point_shows_the_loudest_bin_under_it() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(480.0, 100.0));
        // 2049 bins at 48 kHz: about 11.7 Hz each. One loud bin at 1 kHz.
        let mut spectrum = vec![-120.0; 2049];
        spectrum[85] = -6.0;
        let lv = levels(&spectrum, 48000.0, rect);
        assert_eq!(lv.len(), POINTS);
        let k = (freq_x(rect, 85.0 * 48000.0 / 4096.0) / rect.width() * POINTS as f32) as usize;
        assert!(lv[k.saturating_sub(1)..=k + 1].contains(&-6.0));
        assert_eq!(lv[10], FLOOR, "quiet bins sit on the floor");
    }

    #[test]
    fn levels_fall_slowly_and_rise_at_once() {
        let mut old = vec![-10.0, -50.0];
        settle(&mut old, vec![-80.0, -20.0]);
        assert_eq!(old, vec![-10.0 - FALL, -20.0]);
    }
}
