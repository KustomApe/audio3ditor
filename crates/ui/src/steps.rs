//! The step sequencer: a drum clip's notes as a grid of pads by steps, for building beats. The
//! notes stay the clip's notes, so the piano roll shows the same pattern.

use crate::i18n::tr;
use audio3ditor_core::edit;
use audio3ditor_types::{ClipKind, Id, note_name};
use egui::{Align2, CornerRadius, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::{App, plugins, theme};

const NAME_W: f32 = 92.0;
const MIN_ROW: f32 = 14.0;
const MAX_ROW: f32 = 28.0;
const MIN_CELL: f32 = 12.0;
const MAX_CELL: f32 = 40.0;
/// How far, in pixels, the pointer moves up or down a lit step before the drag sets its velocity.
const VELOCITY_START: f32 = 4.0;

/// The step sequencer's settings, kept between clips.
pub struct StepView {
    /// Whether a drum clip opens in the step sequencer rather than the piano roll.
    pub on: bool,
    /// Beats per step.
    pub step: f64,
    /// Percent, 50 (straight) to 75.
    pub swing: f32,
    pub velocity: u8,
    pub scroll_y: f32,
    pub scroll_x: f32,
    drag: Option<StepDrag>,
}

impl Default for StepView {
    fn default() -> Self {
        Self {
            on: true,
            step: 0.25,
            swing: 50.0,
            velocity: 100,
            scroll_y: 0.0,
            scroll_x: 0.0,
            drag: None,
        }
    }
}

/// A drag in the step grid.
#[derive(Debug, Clone, Copy)]
enum StepDrag {
    /// Turning the steps the pointer passes on (`Some` velocity) or off.
    Paint(Option<u8>),
    /// Pressed on a lit step: a click turns it off, a drag up or down sets its velocity, and a
    /// drag to other steps turns them off.
    Pressed {
        pitch: u8,
        cell: usize,
        from: egui::Pos2,
        velocity: u8,
    },
    /// Setting the velocity of a lit step.
    Velocity {
        pitch: u8,
        cell: usize,
        from: f32,
        velocity: u8,
    },
}

/// Whether `track`'s clips can open in the step sequencer: it plays a drum kit.
pub fn available(app: &App, clip: Id) -> bool {
    let p = &app.session.project;
    p.find_clip(clip)
        .is_some_and(|(t, _)| !plugins::pads(&p.tracks[t]).is_empty())
}

pub fn show(app: &mut App, ui: &mut Ui, clip_id: Id) {
    let p = &app.session.project;
    let Some((t, _)) = p.find_clip(clip_id) else {
        return;
    };
    let Some(clip) = p.clip(clip_id) else { return };
    let ClipKind::Midi(m) = &clip.kind else { return };
    let color = theme::track_color(p.tracks[t].color);
    let clip_start = clip.start;
    let bpb = p.beats_per_bar_at(clip_start) as f64;
    // One row per pad, and one for each other pitch the clip plays.
    let mut rows = plugins::pads(&p.tracks[t]);
    let mut others: Vec<u8> = m
        .notes
        .iter()
        .map(|n| n.pitch)
        .filter(|&pitch| rows.iter().all(|(r, _)| *r != pitch))
        .collect();
    others.sort_unstable();
    others.dedup();
    rows.extend(others.into_iter().map(|pitch| (pitch, note_name(pitch))));
    let step = app.steps.step;
    let length = m.length;
    let cells = (length / step).ceil().max(1.0) as usize;
    let lit: Vec<Vec<Option<u8>>> = rows
        .iter()
        .map(|&(pitch, _)| lit_row(&m.notes, pitch, step, cells))
        .collect();

    toolbar(app, ui, clip_id, length);

    let area = ui.available_rect_before_wrap();
    ui.allocate_rect(area, Sense::hover());
    let names = Rect::from_min_max(area.min, pos2(area.left() + NAME_W, area.bottom()));
    let grid = Rect::from_min_max(pos2(area.left() + NAME_W, area.top()), area.max);
    let row_h = (grid.height() / rows.len().max(1) as f32).clamp(MIN_ROW, MAX_ROW);
    let cell_w = (grid.width() / cells as f32).clamp(MIN_CELL, MAX_CELL);

    // Scroll when the grid doesn't fit.
    let (scroll, hover) = ui.input(|i| (i.smooth_scroll_delta, i.pointer.hover_pos()));
    let max_y = (rows.len() as f32 * row_h - grid.height()).max(0.0);
    let max_x = (cells as f32 * cell_w - grid.width()).max(0.0);
    if hover.is_some_and(|h| area.contains(h)) {
        app.steps.scroll_y -= scroll.y;
        app.steps.scroll_x -= scroll.x;
    }
    app.steps.scroll_y = app.steps.scroll_y.clamp(0.0, max_y);
    app.steps.scroll_x = app.steps.scroll_x.clamp(0.0, max_x);
    let (sx, sy) = (app.steps.scroll_x, app.steps.scroll_y);
    let cell_rect = |row: usize, cell: usize| {
        Rect::from_min_size(
            pos2(
                grid.left() + cell as f32 * cell_w - sx,
                grid.top() + row as f32 * row_h - sy,
            ),
            vec2(cell_w, row_h),
        )
    };
    let cell_at = |pos: egui::Pos2| {
        let row = ((pos.y - grid.top() + sy) / row_h).floor();
        let cell = ((pos.x - grid.left() + sx) / cell_w).floor();
        (row >= 0.0 && cell >= 0.0 && (row as usize) < rows.len() && (cell as usize) < cells)
            .then_some((row as usize, cell as usize))
    };

    // Input.
    let response = ui.interact(grid, egui::Id::new(("steps", clip_id)), Sense::click_and_drag());
    // Pasted notes go to the playhead, not to where the piano roll last had the pointer.
    app.piano.hover_beat = None;
    if response.is_pointer_button_down_on() {
        app.piano.focused = true;
    }
    let swing = app.steps.swing as f64 / 100.0;
    let pointer = response.interact_pointer_pos();
    let mut changed = false;
    if response.drag_started() || (response.clicked() && app.steps.drag.is_none()) {
        let origin = ui.input(|i| i.pointer.press_origin()).or(pointer);
        if let Some((row, cell)) = origin.and_then(cell_at) {
            let pitch = rows[row].0;
            app.steps.drag = Some(match lit[row][cell] {
                Some(velocity) => StepDrag::Pressed {
                    pitch,
                    cell,
                    from: origin.unwrap_or_default(),
                    velocity,
                },
                None => {
                    let v = Some(app.steps.velocity);
                    changed |= edit::set_step(&mut app.session.project, clip_id, pitch, step, cell, swing, v);
                    StepDrag::Paint(v)
                }
            });
        }
    }
    if let (Some(drag), Some(pos)) = (app.steps.drag, pointer) {
        let p = &mut app.session.project;
        match drag {
            StepDrag::Pressed {
                pitch,
                cell,
                from,
                velocity,
            } => {
                let at = cell_at(pos);
                if at.is_some_and(|(r, c)| rows[r].0 != pitch || c != cell) {
                    changed |= edit::set_step(p, clip_id, pitch, step, cell, swing, None);
                    app.steps.drag = Some(StepDrag::Paint(None));
                } else if (pos.y - from.y).abs() > VELOCITY_START {
                    app.steps.drag = Some(StepDrag::Velocity {
                        pitch,
                        cell,
                        from: from.y,
                        velocity,
                    });
                }
            }
            StepDrag::Velocity {
                pitch,
                cell,
                from,
                velocity,
            } => {
                let v = (velocity as f32 + (from - pos.y) * 0.75)
                    .round()
                    .clamp(1.0, 127.0) as u8;
                edit::set_step_velocity(p, clip_id, pitch, step, cell, v);
                app.steps.velocity = v;
                changed = true;
            }
            StepDrag::Paint(v) => {
                if let Some((row, cell)) = cell_at(pos) {
                    changed |= edit::set_step(p, clip_id, rows[row].0, step, cell, swing, v);
                }
            }
        }
    }
    if response.drag_stopped() || response.clicked() {
        // A click on a lit step turns it off.
        if let Some(StepDrag::Pressed { pitch, cell, .. }) = app.steps.drag {
            changed |= edit::set_step(&mut app.session.project, clip_id, pitch, step, cell, swing, None);
        }
        app.steps.drag = None;
    }
    if changed {
        // The notes' indices have changed.
        app.piano.selected.clear();
    }

    // Draw the pattern as it is now.
    let painter = ui.painter_at(grid);
    painter.rect_filled(grid, CornerRadius::ZERO, theme::BG);
    let Some(ClipKind::Midi(m)) = app.session.project.clip(clip_id).map(|c| &c.kind) else {
        return;
    };
    let steps_per_beat = (1.0 / step).round().max(1.0) as usize;
    let steps_per_bar = (bpb / step).round().max(1.0) as usize;
    let local = app.position_beats() - clip_start;
    let playing = (0.0..length).contains(&local).then(|| edit::step_of(local, step));
    for (row, &(pitch, _)) in rows.iter().enumerate() {
        for (cell, velocity) in lit_row(&m.notes, pitch, step, cells).into_iter().enumerate() {
            let r = cell_rect(row, cell);
            if !r.intersects(grid) {
                continue;
            }
            // Beats alternate in shade, so the steps read in groups.
            let base = if (cell / steps_per_beat) % 2 == 0 {
                theme::LANE
            } else {
                theme::LANE_ALT
            };
            let inner = r.shrink(1.5);
            painter.rect_filled(inner, CornerRadius::same(theme::ROUND_SMALL), base);
            if let Some(v) = velocity {
                // Softer hits are dimmer and shorter.
                let level = v as f32 / 127.0;
                let lit = Rect::from_min_max(
                    pos2(
                        inner.left(),
                        inner.bottom() - inner.height() * (0.35 + 0.65 * level),
                    ),
                    inner.max,
                );
                painter.rect_filled(
                    inner,
                    CornerRadius::same(theme::ROUND_SMALL),
                    color.gamma_multiply(0.25),
                );
                painter.rect_filled(
                    lit,
                    CornerRadius::same(theme::ROUND_SMALL),
                    color.gamma_multiply(0.45 + 0.55 * level),
                );
            }
            if playing == Some(cell) {
                painter.rect_stroke(
                    inner,
                    CornerRadius::same(theme::ROUND_SMALL),
                    Stroke::new(1.0_f32, theme::PLAYHEAD),
                    StrokeKind::Inside,
                );
            }
        }
    }
    for cell in (0..=cells).step_by(steps_per_bar) {
        let x = grid.left() + cell as f32 * cell_w - sx;
        painter.line_segment(
            [pos2(x, grid.top()), pos2(x, grid.bottom())],
            Stroke::new(1.0_f32, theme::GRID_BAR),
        );
    }

    // Pad names.
    let np = ui.painter_at(names);
    np.rect_filled(names, CornerRadius::ZERO, theme::PANEL);
    for (row, (_, name)) in rows.iter().enumerate() {
        let y = grid.top() + row as f32 * row_h - sy;
        if y > names.bottom() || y + row_h < names.top() {
            continue;
        }
        np.text(
            pos2(names.left() + 6.0, y + row_h / 2.0),
            Align2::LEFT_CENTER,
            name,
            theme::font(theme::SIZE_LABEL),
            if row % 2 == 0 {
                theme::TEXT
            } else {
                theme::TEXT_SOFT
            },
        );
    }
}

/// The velocity of each step of `pitch`, `None` where it is off: the loudest note's when a step
/// has several.
fn lit_row(notes: &[audio3ditor_types::Note], pitch: u8, step: f64, cells: usize) -> Vec<Option<u8>> {
    let mut row = vec![None; cells];
    for n in notes.iter().filter(|n| n.pitch == pitch) {
        if let Some(c) = row.get_mut(edit::step_of(n.start, step)) {
            *c = Some(c.map_or(n.velocity, |v: u8| v.max(n.velocity)));
        }
    }
    row
}

fn toolbar(app: &mut App, ui: &mut Ui, clip_id: Id, length: f64) {
    let step = app.steps.step;
    let mut count = (length / step).round().max(1.0) as u32;
    let mut swing = app.steps.swing;
    let mut new_step = step;
    ui.horizontal(|ui| {
        if ui
            .button(tr("Piano Roll"))
            .on_hover_text(tr("Show this clip's notes on a keyboard"))
            .clicked()
        {
            app.steps.on = false;
        }
        ui.separator();
        ui.label(tr("Steps"));
        if ui
            .add(egui::DragValue::new(&mut count).range(1..=1024))
            .on_hover_text(tr("The clip's length in steps"))
            .changed()
        {
            if let Some(ClipKind::Midi(m)) = app.session.project.clip_mut(clip_id).map(|c| &mut c.kind) {
                m.length = count as f64 * step;
            }
        }
        egui::ComboBox::from_id_salt("step-length")
            .width(58.0)
            .selected_text(step_label(step))
            .show_ui(ui, |ui| {
                for s in [0.5, 0.25, 0.125] {
                    ui.selectable_value(&mut new_step, s, step_label(s));
                }
            });
        ui.add(
            egui::DragValue::new(&mut swing)
                .range(50.0..=75.0)
                .speed(0.25)
                .fixed_decimals(0)
                .prefix(tr("Swing "))
                .suffix("%"),
        )
        .on_hover_text(tr("Delays every second step: 50% is straight, 67% a triplet feel. Moves the clip's notes to their swung steps."));
        ui.label(tr("Velocity"));
        ui.add(egui::DragValue::new(&mut app.steps.velocity).range(1..=127))
            .on_hover_text(tr("New steps' velocity. Drag a lit step up or down to change its own."));
        ui.label(
            RichText::new(tr("Click or drag to turn steps on and off"))
                .color(theme::TEXT_DIM)
                .small(),
        );
    });
    app.steps.step = new_step;
    if swing != app.steps.swing {
        app.steps.swing = swing;
        edit::swing_steps(&mut app.session.project, clip_id, new_step, swing as f64 / 100.0);
        app.piano.selected.clear();
    }
}

fn step_label(beats: f64) -> &'static str {
    match beats {
        b if b <= 0.125 => "1/32",
        b if b <= 0.25 => "1/16",
        _ => "1/8",
    }
}
