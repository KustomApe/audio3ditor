use crate::i18n::tr;
use audio3ditor_types::gain_to_db;
use egui::{Color32, CornerRadius, Painter, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use crate::theme;

/// Where a level sits on a meter, from -60 dBFS (0) to +6 dBFS (1).
pub fn meter_fraction(peak: f32) -> f32 {
    ((gain_to_db(peak) + 60.0) / 66.0).clamp(0.0, 1.0)
}

fn level_color(peak: f32) -> Color32 {
    let db = gain_to_db(peak);
    if db > -0.1 {
        theme::METER_HIGH
    } else if db > -9.0 {
        theme::METER_MID
    } else {
        theme::METER_LOW
    }
}

/// A stereo meter in `rect`, vertical when taller than wide.
pub fn draw_meter(painter: &Painter, rect: Rect, peaks: [f32; 2]) {
    painter.rect_filled(rect, CornerRadius::same(theme::ROUND_SMALL), theme::BG);
    let vertical = rect.height() > rect.width();
    for (i, peak) in peaks.into_iter().enumerate() {
        let f = meter_fraction(peak);
        let bar = if vertical {
            let w = (rect.width() - 3.0) / 2.0;
            let x = rect.left() + 1.0 + i as f32 * (w + 1.0);
            Rect::from_min_max(
                pos2(x, rect.bottom() - 1.0 - (rect.height() - 2.0) * f),
                pos2(x + w, rect.bottom() - 1.0),
            )
        } else {
            let h = (rect.height() - 3.0) / 2.0;
            let y = rect.top() + 1.0 + i as f32 * (h + 1.0);
            Rect::from_min_max(
                pos2(rect.left() + 1.0, y),
                pos2(rect.left() + 1.0 + (rect.width() - 2.0) * f, y + h),
            )
        };
        if f > 0.0 {
            painter.rect_filled(bar, CornerRadius::ZERO, level_color(peak));
        }
    }
    // 0 dBFS mark.
    let zero = 60.0 / 66.0;
    let stroke = Stroke::new(1.0_f32, theme::TEXT_DIM.gamma_multiply(0.6));
    if vertical {
        let y = rect.bottom() - rect.height() * zero;
        painter.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], stroke);
    } else {
        let x = rect.left() + rect.width() * zero;
        painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], stroke);
    }
}

pub fn meter(ui: &mut Ui, size: Vec2, peaks: [f32; 2]) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    draw_meter(ui.painter(), rect, peaks);
    response.on_hover_text(format!("{:.1} dB", gain_to_db(peaks[0].max(peaks[1]))))
}

/// A small toggle button drawn in a colour when on.
pub fn toggle(ui: &mut Ui, rect: Rect, on: bool, label: &str, color: Color32, tip: &str) -> Response {
    let response = ui.interact(
        rect,
        ui.id().with((label, rect.min.x as i32, rect.min.y as i32)),
        Sense::click(),
    );
    let fill = if on {
        color
    } else if response.hovered() {
        theme::GRID_BAR
    } else {
        theme::GRID_BEAT
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(theme::ROUND), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(theme::ROUND),
        Stroke::new(1.0_f32, theme::BG),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        theme::font(theme::SIZE_LABEL),
        if on { theme::BG } else { theme::TEXT },
    );
    response.on_hover_text(tip)
}

/// A rotary knob for `value` in `range`, dragged vertically. Double-click resets to `default`.
pub fn knob(
    ui: &mut Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    label: &str,
    format: impl Fn(f32) -> String,
) -> Response {
    let size = vec2(48.0, 58.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let (lo, hi) = (*range.start(), *range.end());
    if response.dragged() {
        let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
        let delta = -response.drag_delta().y / 150.0 * (hi - lo) * fine;
        *value = (*value + delta).clamp(lo, hi);
        response.mark_changed();
    }
    if response.double_clicked() {
        *value = default;
        response.mark_changed();
    }
    let painter = ui.painter();
    let center = pos2(rect.center().x, rect.top() + 20.0);
    let radius = 15.0;
    let frac = ((*value - lo) / (hi - lo)).clamp(0.0, 1.0);
    let start = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    let point = |a: f32, r: f32| center + vec2(a.cos(), a.sin()) * r;
    let arc = |from: f32, to: f32, color: Color32, width: f32| {
        let steps = 24;
        let pts: Vec<_> = (0..=steps)
            .map(|i| point(from + (to - from) * i as f32 / steps as f32, radius))
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(width, color)));
    };
    arc(start, start + sweep, theme::GRID_BAR, 3.0);
    arc(start, start + sweep * frac, theme::ACCENT, 3.0);
    painter.circle_filled(center, radius - 4.0, theme::GRID_BEAT);
    painter.line_segment(
        [
            point(start + sweep * frac, 4.0),
            point(start + sweep * frac, radius - 4.0),
        ],
        Stroke::new(2.0_f32, theme::TEXT),
    );
    painter.text(
        pos2(rect.center().x, rect.bottom() - 13.0),
        egui::Align2::CENTER_CENTER,
        label,
        theme::font(theme::SIZE_SMALL),
        theme::TEXT_DIM,
    );
    let shown = if response.dragged() || response.hovered() {
        format(*value)
    } else {
        String::new()
    };
    if !shown.is_empty() {
        painter.text(
            pos2(rect.center().x, rect.bottom() - 2.0),
            egui::Align2::CENTER_CENTER,
            shown,
            theme::font(theme::SIZE_TAG),
            theme::TEXT,
        );
    }
    response.on_hover_text(tr("Drag up or down · Shift for fine · double-click to reset"))
}

/// The items of a menu choosing which channels of an `available`-channel audio input a track
/// takes. Returns whether one was chosen.
pub fn input_choices(ui: &mut Ui, input: &mut audio3ditor_types::TrackInput, available: usize) -> bool {
    let mut chosen = false;
    ui.label(
        egui::RichText::new(tr("Input channels"))
            .small()
            .color(theme::TEXT_DIM),
    );
    for choice in audio3ditor_types::TrackInput::choices(available) {
        let label = if choice.stereo {
            trf!("{channels} (stereo)", channels = choice.label())
        } else {
            choice.label()
        };
        if ui.selectable_label(*input == choice, label).clicked() {
            *input = choice;
            chosen = true;
            ui.close_menu();
        }
    }
    chosen
}

/// The tag that names a track's kind, the same in the track header and the mixer.
pub fn kind_tag(track: &audio3ditor_types::Track) -> &'static str {
    use audio3ditor_types::{PluginEngine, TrackKind};
    match (&track.kind, &track.plugin) {
        (TrackKind::Folder, _) => "FOLDER",
        _ if track.frozen.is_some() => "❄ FROZEN",
        (TrackKind::Audio, _) => "AUDIO",
        (_, None) => "SYNTH",
        (_, Some(p)) => match p.engine {
            PluginEngine::Drums(_) => "DRUMS",
            PluginEngine::Guitar(_) => "GUITAR",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio3ditor_types::{Project, TrackKind};

    #[test]
    fn kind_tags_name_each_kind() {
        let mut p = Project::default();
        for (kind, tag) in [
            (TrackKind::Audio, "AUDIO"),
            (TrackKind::Instrument, "SYNTH"),
            (TrackKind::Folder, "FOLDER"),
        ] {
            let id = p.add_track(kind);
            assert_eq!(kind_tag(p.track(id).unwrap()), tag);
        }
    }
}
