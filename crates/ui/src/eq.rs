//! The parametric EQ's editor: its frequency response drawn as a curve with a handle per band, and
//! a row of controls per band.

use crate::i18n::tr;
use audio3ditor_dsp::effects::eq_response_db;
use audio3ditor_types::{BandShape, EqBand};
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::{theme, widgets};

/// The rate the curve is drawn for. The response barely depends on it below 20 kHz.
const CURVE_RATE: f32 = 48000.0;
/// How close, in pixels, the pointer must come to a handle to grab it.
const GRAB: f32 = 10.0;

/// Where `hz` lies across `rect`, on a log scale from 20 Hz to 20 kHz.
pub fn freq_x(rect: Rect, hz: f32) -> f32 {
    let t = (hz.max(1.0) / EqBand::MIN_HZ).log10() / (EqBand::MAX_HZ / EqBand::MIN_HZ).log10();
    rect.left() + t * rect.width()
}

/// The frequency at `x` across `rect`.
pub fn x_freq(rect: Rect, x: f32) -> f32 {
    let t = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);
    EqBand::MIN_HZ * (EqBand::MAX_HZ / EqBand::MIN_HZ).powf(t)
}

/// Grid lines at 100 Hz, 1 kHz and 10 kHz, with labels.
pub fn draw_freq_grid(painter: &egui::Painter, rect: Rect) {
    for hz in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0] {
        let x = freq_x(rect, hz);
        let major = [100.0, 1000.0, 10000.0].contains(&hz);
        painter.line_segment(
            [pos2(x, rect.top()), pos2(x, rect.bottom())],
            Stroke::new(1.0_f32, if major { theme::GRID_BAR } else { theme::GRID_SUB }),
        );
        if major {
            let label = if hz >= 1000.0 {
                format!("{}k", hz / 1000.0)
            } else {
                format!("{hz}")
            };
            painter.text(
                pos2(x + 3.0, rect.bottom() - 2.0),
                Align2::LEFT_BOTTOM,
                label,
                FontId::proportional(9.0),
                theme::TEXT_DIM,
            );
        }
    }
}

/// Where the handle of `band` sits: at its frequency, and at its gain if it has one.
fn handle(rect: Rect, band: &EqBand) -> Pos2 {
    let db = if band.has_gain() { band.gain_db } else { 0.0 };
    pos2(freq_x(rect, band.hz), db_y(rect, db))
}

fn db_y(rect: Rect, db: f32) -> f32 {
    rect.center().y - db / EqBand::MAX_DB * rect.height() * 0.5
}

fn y_db(rect: Rect, y: f32) -> f32 {
    ((rect.center().y - y) / (rect.height() * 0.5) * EqBand::MAX_DB).clamp(-EqBand::MAX_DB, EqBand::MAX_DB)
}

/// The colour of band `i`'s handle.
fn band_color(i: usize) -> Color32 {
    const COLORS: [Color32; 8] = [
        Color32::from_rgb(0xef, 0x6b, 0x5b),
        Color32::from_rgb(0xf2, 0x9b, 0x38),
        Color32::from_rgb(0xf2, 0xd3, 0x38),
        Color32::from_rgb(0x4c, 0xd1, 0x7a),
        Color32::from_rgb(0x4c, 0xd4, 0xd0),
        Color32::from_rgb(0x4f, 0x9d, 0xf7),
        Color32::from_rgb(0x9b, 0x7b, 0xf2),
        Color32::from_rgb(0xe0, 0x6f, 0xc8),
    ];
    COLORS[i % COLORS.len()]
}

/// The response curve: drag a handle to move its band's frequency and gain, scroll over it to
/// change its Q, and double-click empty space to add a bell there.
fn curve(ui: &mut Ui, bands: &mut Vec<EqBand>) {
    let width = ui.available_width().clamp(280.0, 520.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 150.0), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(3), theme::LANE);
    draw_freq_grid(&painter, rect);
    for db in [-12.0, 0.0, 12.0] {
        let y = db_y(rect, db);
        painter.line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(
                1.0_f32,
                if db == 0.0 {
                    theme::GRID_BAR
                } else {
                    theme::GRID_SUB
                },
            ),
        );
        painter.text(
            pos2(rect.left() + 3.0, y - 1.0),
            Align2::LEFT_BOTTOM,
            format!("{db:+}"),
            FontId::proportional(9.0),
            theme::TEXT_DIM,
        );
    }

    // Which band is held, kept between frames.
    let held_id = response.id.with("held");
    let pointer = response.interact_pointer_pos().or(response.hover_pos());
    let nearest = |bands: &[EqBand], at: Pos2| {
        bands
            .iter()
            .enumerate()
            .filter(|(_, b)| b.enabled)
            .map(|(i, b)| (i, handle(rect, b).distance(at)))
            .filter(|(_, d)| *d <= GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    if response.drag_started() {
        let held = pointer.and_then(|p| nearest(bands, p));
        ui.data_mut(|d| d.insert_temp(held_id, held));
    }
    let held: Option<usize> = ui.data(|d| d.get_temp(held_id)).flatten();
    if response.dragged() {
        if let (Some(i), Some(p)) = (held, pointer) {
            if let Some(band) = bands.get_mut(i) {
                band.hz = x_freq(rect, p.x).clamp(EqBand::MIN_HZ, EqBand::MAX_HZ);
                if band.has_gain() {
                    band.gain_db = y_db(rect, p.y);
                }
            }
        }
    }
    if response.drag_stopped() {
        ui.data_mut(|d| d.remove::<Option<usize>>(held_id));
    }
    if let Some(i) = response.hover_pos().and_then(|p| nearest(bands, p)) {
        let scroll = ui.input(|inp| inp.smooth_scroll_delta.y);
        if scroll != 0.0 {
            let band = &mut bands[i];
            band.q = (band.q * (scroll * 0.01).exp()).clamp(0.1, 18.0);
        }
        let b = bands[i];
        response.clone().on_hover_text(trf!(
            "{label} · {hz} Hz{gain} · Q {q}\nScroll to change the Q",
            label = b.shape.label(),
            hz = format!("{:.0}", b.hz),
            gain = if b.has_gain() {
                format!(" · {:+.1} dB", b.gain_db)
            } else {
                String::new()
            },
            q = format!("{:.2}", b.q)
        ));
    } else if response.double_clicked() && bands.len() < EqBand::MAX {
        if let Some(p) = pointer {
            bands.push(EqBand {
                gain_db: y_db(rect, p.y),
                ..EqBand::new(BandShape::Bell, x_freq(rect, p.x))
            });
        }
    }

    let points: Vec<Pos2> = (0..=160)
        .map(|k| {
            let x = rect.left() + rect.width() * k as f32 / 160.0;
            let db = eq_response_db(bands, x_freq(rect, x), CURVE_RATE).clamp(-60.0, 60.0);
            pos2(x, db_y(rect, db))
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(2.0_f32, theme::ACCENT)));
    for (i, band) in bands.iter().enumerate().filter(|(_, b)| b.enabled) {
        let at = handle(rect, band);
        let color = band_color(i);
        painter.circle_filled(at, if held == Some(i) { 6.0 } else { 5.0 }, color);
        painter.text(
            at,
            Align2::CENTER_CENTER,
            format!("{}", i + 1),
            FontId::proportional(8.0),
            Color32::BLACK,
        );
    }
}

/// The parametric EQ's whole editor.
pub fn editor(ui: &mut Ui, bands: &mut Vec<EqBand>) {
    ui.vertical(|ui| {
        curve(ui, bands);
        ui.label(
            egui::RichText::new(tr(
                "Drag a point to move it, scroll over it for Q, double-click to add a band",
            ))
            .small()
            .color(theme::TEXT_DIM),
        );
        let mut remove = None;
        for (i, band) in bands.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!("{}", i + 1))
                        .color(band_color(i))
                        .strong(),
                );
                ui.checkbox(&mut band.enabled, "");
                egui::ComboBox::from_id_salt(ui.next_auto_id())
                    .width(90.0)
                    .selected_text(band.shape.label())
                    .show_ui(ui, |ui| {
                        for s in BandShape::ALL {
                            ui.selectable_value(&mut band.shape, s, s.label());
                        }
                    });
                let mut f = band.hz.log10();
                let range = EqBand::MIN_HZ.log10()..=EqBand::MAX_HZ.log10();
                if widgets::knob(ui, &mut f, range, 3.0, "Freq", |v| {
                    let hz = 10f32.powf(v);
                    if hz >= 1000.0 {
                        format!("{:.1}k", hz / 1000.0)
                    } else {
                        format!("{hz:.0}")
                    }
                })
                .changed()
                {
                    band.hz = 10f32.powf(f);
                }
                if band.has_gain() {
                    widgets::knob(
                        ui,
                        &mut band.gain_db,
                        -EqBand::MAX_DB..=EqBand::MAX_DB,
                        0.0,
                        "Gain",
                        |v| format!("{v:+.1} dB"),
                    );
                }
                widgets::knob(ui, &mut band.q, 0.1..=18.0, 0.707, "Q", |v| format!("{v:.2}"));
                if ui
                    .small_button("×")
                    .on_hover_text(tr("Remove the band"))
                    .clicked()
                {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            bands.remove(i);
        }
        if bands.len() < EqBand::MAX && ui.button(tr("＋ Band")).clicked() {
            bands.push(EqBand::new(BandShape::Bell, 1000.0));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequencies_and_positions_round_trip() {
        let rect = Rect::from_min_size(pos2(10.0, 0.0), vec2(300.0, 100.0));
        assert!((freq_x(rect, 20.0) - 10.0).abs() < 1e-3);
        assert!((freq_x(rect, 20000.0) - 310.0).abs() < 1e-3);
        for hz in [30.0, 440.0, 5000.0] {
            assert!((x_freq(rect, freq_x(rect, hz)) / hz - 1.0).abs() < 1e-4);
        }
        for db in [-18.0, 0.0, 6.5] {
            assert!((y_db(rect, db_y(rect, db)) - db).abs() < 1e-4);
        }
    }
}
