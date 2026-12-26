//! The bottom editor: a piano roll and synth panel for MIDI clips, and gain, fades and processing for
//! audio clips.

use audio3ditor_core::edit;
use audio3ditor_types::{ClipKind, FadeCurve, Id, Note, Synth, TrackKind, Waveform, db_to_gain, note_name};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};

use crate::{App, plugins, theme, timeline, waveform, widgets};

const KEY_W: f32 = 46.0;
const KEY_H: f32 = 12.0;
const EDGE: f32 = 6.0;

#[derive(Debug, Clone, Copy)]
pub enum NoteDrag {
    Move { index: usize, grab: f64 },
    Resize { index: usize },
}

pub fn delete_note(app: &mut App, clip: Id, index: usize) {
    if let Some(audio3ditor_types::Clip {
        kind: ClipKind::Midi(m),
        ..
    }) = app.session.project.clip_mut(clip)
    {
        if index < m.notes.len() {
            m.notes.remove(index);
        }
    }
    app.piano.selected_note = None;
}

pub fn show(app: &mut App, ui: &mut Ui) {
    app.forget_stale_note();
    let clip = app
        .selection
        .primary()
        .and_then(|id| app.session.project.clip(id).map(|c| (id, c.kind.clone())));
    match clip {
        Some((id, ClipKind::Midi(_))) => {
            let track = app.session.project.find_clip(id).map(|(t, _)| t);
            let panel_w = 300.0;
            let avail = ui.available_rect_before_wrap();
            let roll = Rect::from_min_max(avail.min, pos2(avail.right() - panel_w - 8.0, avail.bottom()));
            let side = Rect::from_min_max(pos2(avail.right() - panel_w, avail.top()), avail.max);
            ui.allocate_rect(avail, Sense::hover());
            let mut roll_ui = ui.new_child(egui::UiBuilder::new().max_rect(roll));
            piano_roll(app, &mut roll_ui, id);
            if let Some(t) = track {
                let mut side_ui = ui.new_child(egui::UiBuilder::new().max_rect(side));
                let name = &app.session.project.tracks[t].name;
                side_ui.label(RichText::new(format!("{name} · Instrument")).strong());
                plugins::instrument_panel(app, &mut side_ui, t);
            }
        }
        Some((id, ClipKind::Audio(_))) => audio_editor(app, ui, id),
        None => {
            let track = app.selected_track.and_then(|id| {
                app.session
                    .project
                    .tracks
                    .iter()
                    .position(|t| t.id == id && t.kind == TrackKind::Instrument)
            });
            if let Some(t) = track {
                let name = &app.session.project.tracks[t].name;
                ui.label(RichText::new(format!("{name} · Instrument")).strong());
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(300.0);
                        plugins::instrument_panel(app, ui, t);
                    });
                    ui.label(RichText::new("Double-click the track's lane to create a MIDI clip, then select it to edit its notes.").color(theme::TEXT_DIM));
                });
            } else {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new("Select a clip to edit it. Double-click an instrument lane to create a MIDI clip.")
                            .color(theme::TEXT_DIM),
                    );
                });
            }
        }
    }
}

pub fn synth_panel(ui: &mut Ui, synth: &mut Synth) {
    ui.horizontal(|ui| {
        for w in Waveform::ALL {
            ui.selectable_value(&mut synth.waveform, w, w.label());
        }
    });
    ui.add_space(4.0);
    let d = Synth::default();
    ui.horizontal_wrapped(|ui| {
        let secs = |v: f32| {
            if v < 1.0 {
                format!("{:.0} ms", v * 1000.0)
            } else {
                format!("{v:.2} s")
            }
        };
        widgets::knob(ui, &mut synth.attack, 0.001..=2.0, d.attack, "Attack", secs);
        widgets::knob(ui, &mut synth.decay, 0.01..=2.0, d.decay, "Decay", secs);
        widgets::knob(ui, &mut synth.sustain, 0.0..=1.0, d.sustain, "Sustain", |v| {
            format!("{:.0}%", v * 100.0)
        });
        widgets::knob(ui, &mut synth.release, 0.01..=4.0, d.release, "Release", secs);
        let mut cutoff = synth.cutoff_hz.log10();
        if widgets::knob(ui, &mut cutoff, 1.5..=4.25, d.cutoff_hz.log10(), "Cutoff", |v| {
            hz(10f32.powf(v))
        })
        .changed()
        {
            synth.cutoff_hz = 10f32.powf(cutoff);
        }
        widgets::knob(ui, &mut synth.resonance, 0.3..=8.0, d.resonance, "Reso", |v| {
            format!("{v:.2}")
        });
        widgets::knob(
            ui,
            &mut synth.detune_cents,
            0.0..=50.0,
            d.detune_cents,
            "Detune",
            |v| format!("{v:.0} ct"),
        );
        widgets::knob(ui, &mut synth.gain_db, -36.0..=0.0, d.gain_db, "Level", |v| {
            format!("{v:.1} dB")
        });
    });
}

fn hz(v: f32) -> String {
    if v >= 1000.0 {
        format!("{:.1} kHz", v / 1000.0)
    } else {
        format!("{v:.0} Hz")
    }
}

fn audio_editor(app: &mut App, ui: &mut Ui, id: Id) {
    let bpm = app.session.project.bpm;
    let playhead = app.position_beats();
    let mut action = None;
    {
        let Some(clip) = app.session.project.clip_mut(id) else {
            return;
        };
        let start = clip.start;
        let ClipKind::Audio(a) = &mut clip.kind else {
            return;
        };
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut clip.name).desired_width(180.0));
            ui.separator();
            ui.label("Gain");
            ui.add(
                egui::Slider::new(&mut a.gain_db, -24.0..=24.0)
                    .suffix(" dB")
                    .fixed_decimals(1),
            );
            ui.separator();
            let half = a.length / 2.0;
            ui.label("Fade in");
            ui.add(
                egui::Slider::new(&mut a.fade_in, 0.0..=half)
                    .suffix(" s")
                    .fixed_decimals(2),
            );
            ui.label("Fade out");
            ui.add(
                egui::Slider::new(&mut a.fade_out, 0.0..=half)
                    .suffix(" s")
                    .fixed_decimals(2),
            );
            ui.label("Curve");
            egui::ComboBox::from_id_salt(("fade-curve", id))
                .selected_text(a.fade_curve.label())
                .show_ui(ui, |ui| {
                    for curve in FadeCurve::ALL {
                        ui.selectable_value(&mut a.fade_curve, curve, curve.label());
                    }
                })
                .response
                .on_hover_text(
                    "The shape of the fades, and of the crossfades where the clip overlaps another",
                );
        });
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "Starts at beat {:.2} · {:.2} s long · {:.2} s into the source",
                    start, a.length, a.offset
                ))
                .color(theme::TEXT_DIM),
            );
            ui.separator();
            if ui.button("Normalize").clicked() {
                action = Some(0);
            }
            if ui.button("Reverse").clicked() {
                action = Some(1);
            }
            let can_split = playhead > start && playhead < start + a.length * bpm / 60.0;
            if ui
                .add_enabled(can_split, egui::Button::new("Split at Playhead"))
                .clicked()
            {
                action = Some(2);
            }
            if ui.button("Delete").clicked() {
                action = Some(3);
            }
        });
    }
    match action {
        Some(0) => {
            edit::normalize_clip(&mut app.session.project, id);
        }
        Some(1) => {
            edit::reverse_clip(&mut app.session.project, id);
        }
        Some(2) => {
            edit::split_clip(&mut app.session.project, id, playhead);
        }
        Some(3) => {
            app.delete_selection();
            return;
        }
        _ => {}
    }
    let p = &app.session.project;
    let Some(clip) = p.clip(id) else { return };
    let ClipKind::Audio(a) = &clip.kind else { return };
    let Some(source) = p.sources.get(&a.source) else {
        return;
    };
    let color = p
        .find_clip(id)
        .map_or(theme::ACCENT, |(t, _)| theme::track_color(p.tracks[t].color));
    let rect = ui.available_rect_before_wrap().shrink(2.0);
    ui.allocate_rect(rect, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(4), theme::BG);
    painter.line_segment(
        [
            pos2(rect.left(), rect.center().y),
            pos2(rect.right(), rect.center().y),
        ],
        Stroke::new(1.0_f32, theme::GRID_BEAT),
    );
    let secs_per_px = a.length / rect.width() as f64;
    let peaks = app.peaks.get(source.id, &source.data);
    waveform::draw(
        &painter,
        peaks,
        rect,
        rect,
        a.offset,
        secs_per_px,
        db_to_gain(a.gain_db),
        color,
    );
    let fade = Stroke::new(1.5_f32, theme::TEXT.gamma_multiply(0.8));
    if a.fade_in > 0.0 {
        let w = (a.fade_in / secs_per_px) as f32;
        let line = timeline::fade_line(rect, rect.left(), w, a.fade_curve, true);
        painter.add(egui::Shape::line(line, fade));
    }
    if a.fade_out > 0.0 {
        let w = (a.fade_out / secs_per_px) as f32;
        let line = timeline::fade_line(rect, rect.right() - w, w, a.fade_curve, false);
        painter.add(egui::Shape::line(line, fade));
    }
    let local = (app.position_beats() - clip.start) * 60.0 / p.bpm;
    if local >= 0.0 && local <= a.length {
        let x = rect.left() + (local / secs_per_px) as f32;
        painter.line_segment(
            [pos2(x, rect.top()), pos2(x, rect.bottom())],
            Stroke::new(1.5_f32, theme::PLAYHEAD),
        );
    }
}

fn piano_roll(app: &mut App, ui: &mut Ui, clip_id: Id) {
    let bpb = app.session.project.beats_per_bar.max(1) as f64;
    // Toolbar.
    let mut quantize = false;
    let mut transpose = 0;
    let mut tool = None;
    {
        let Some(clip) = app.session.project.clip_mut(clip_id) else {
            return;
        };
        let ClipKind::Midi(m) = &mut clip.kind else { return };
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut clip.name).desired_width(140.0));
            ui.label("Length");
            ui.add(
                egui::DragValue::new(&mut m.length)
                    .range(0.25..=4096.0)
                    .speed(0.25)
                    .suffix(" beats"),
            );
            ui.separator();
            ui.label("New notes");
            egui::ComboBox::from_id_salt("note-length")
                .width(58.0)
                .selected_text(length_label(app.piano.note_length))
                .show_ui(ui, |ui| {
                    for l in [0.125, 0.25, 0.5, 1.0, 2.0, 4.0] {
                        ui.selectable_value(&mut app.piano.note_length, l, length_label(l));
                    }
                });
            ui.label("Velocity");
            let target = match app.piano.selected_note.and_then(|i| m.notes.get_mut(i)) {
                Some(n) => &mut n.velocity,
                None => &mut app.piano.velocity,
            };
            ui.add(egui::DragValue::new(target).range(1..=127));
            ui.separator();
            if ui
                .button("Quantize")
                .on_hover_text("Snap notes to the grid, with the swing set next to it")
                .clicked()
            {
                quantize = true;
            }
            ui.add(
                egui::DragValue::new(&mut app.piano.tools.swing)
                    .range(50.0..=75.0)
                    .speed(0.25)
                    .fixed_decimals(0)
                    .prefix("Swing ")
                    .suffix("%"),
            )
            .on_hover_text(
                "How Quantize splits each pair of grid steps: 50% is straight, 67% a triplet feel",
            );
            for (label, by) in [("−12", -12), ("−1", -1), ("+1", 1), ("+12", 12)] {
                if ui.small_button(label).on_hover_text("Transpose").clicked() {
                    transpose = by;
                }
            }
            ui.menu_button("Tools", |ui| tool = tools_menu(ui, &mut app.piano.tools));
        });
    }
    if quantize {
        let grid = app.snap_beats().max(0.125);
        let swing = app.piano.tools.swing as f64 / 100.0;
        edit::swing_quantize_notes(&mut app.session.project, clip_id, grid, swing);
    }
    if let Some(tool) = tool {
        let p = &mut app.session.project;
        match tool {
            Tool::Humanize => {
                let t = &app.piano.tools;
                // Milliseconds to beats at the current tempo.
                let timing = t.humanize_ms as f64 / 1000.0 * p.bpm / 60.0;
                let seed = ui.input(|i| i.time.to_bits());
                edit::humanize_notes(p, clip_id, timing, t.humanize_velocity, seed);
            }
            Tool::Velocity(change) => edit::change_velocities(p, clip_id, change),
            Tool::Legato => edit::legato_notes(p, clip_id),
            Tool::Length => edit::set_note_lengths(p, clip_id, app.piano.note_length),
        }
    }
    if transpose != 0 {
        edit::transpose_notes(&mut app.session.project, clip_id, transpose);
    }

    // A drum kit names its pads on the keys, which need room for the names.
    let pads: Vec<Option<String>> = {
        let p = &app.session.project;
        let track = p.find_clip(clip_id).map(|(t, _)| &p.tracks[t]);
        (0..=127u8)
            .map(|pitch| track.and_then(|t| plugins::pad_name(t, pitch)).map(str::to_owned))
            .collect()
    };
    let drums = pads.iter().any(Option::is_some);
    let key_w = if drums { KEY_W * 2.0 } else { KEY_W };
    let area = ui.available_rect_before_wrap();
    ui.allocate_rect(area, Sense::hover());
    let keys = Rect::from_min_max(area.min, pos2(area.left() + key_w, area.bottom()));
    let grid = Rect::from_min_max(pos2(area.left() + key_w, area.top()), area.max);

    let Some(clip) = app.session.project.clip(clip_id) else {
        return;
    };
    let ClipKind::Midi(m) = &clip.kind else { return };
    let clip_start = clip.start;
    let color = {
        let p = &app.session.project;
        p.find_clip(clip_id)
            .map_or(theme::ACCENT, |(t, _)| theme::track_color(p.tracks[t].color))
    };

    // Centre the notes the first time a clip is shown.
    if app.piano.centered_on != Some(clip_id) {
        app.piano.centered_on = Some(clip_id);
        let mid = if m.notes.is_empty() {
            60.0
        } else {
            m.notes.iter().map(|n| n.pitch as f32).sum::<f32>() / m.notes.len() as f32
        };
        app.piano.scroll_y = ((127.0 - mid) * KEY_H - grid.height() / 2.0).max(0.0);
        app.piano.scroll_beats = 0.0;
    }

    // Scroll and zoom.
    let (scroll, zoom, hover) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
    if hover.is_some_and(|h| area.contains(h)) {
        if zoom != 1.0 {
            app.piano.px_per_beat = (app.piano.px_per_beat * zoom).clamp(12.0, 600.0);
        }
        app.piano.scroll_beats =
            (app.piano.scroll_beats - scroll.x as f64 / app.piano.px_per_beat as f64).max(0.0);
        let max = (128.0 * KEY_H - grid.height()).max(0.0);
        app.piano.scroll_y = (app.piano.scroll_y - scroll.y).clamp(0.0, max);
    }
    let ppb = app.piano.px_per_beat;
    let (sb, sy) = (app.piano.scroll_beats, app.piano.scroll_y);
    let x_of = |b: f64| grid.left() + ((b - sb) * ppb as f64) as f32;
    let beat_of = |x: f32| sb + (x - grid.left()) as f64 / ppb as f64;
    let y_of = |pitch: u8| grid.top() + (127 - pitch) as f32 * KEY_H - sy;
    let pitch_of = |y: f32| (127.0 - ((y - grid.top() + sy) / KEY_H).floor()).clamp(0.0, 127.0) as u8;
    let note_rect = |n: &Note| {
        Rect::from_min_max(
            pos2(x_of(n.start), y_of(n.pitch) + 1.0),
            pos2(
                x_of(n.end()).max(x_of(n.start) + 4.0),
                y_of(n.pitch) + KEY_H - 1.0,
            ),
        )
    };
    let hit = |notes: &[Note], pos: egui::Pos2| {
        notes.iter().enumerate().rev().find_map(|(i, n)| {
            let r = note_rect(n);
            r.contains(pos)
                .then_some((i, pos.x > r.right() - EDGE && r.width() > EDGE * 2.0))
        })
    };

    // Input.
    let response = ui.interact(grid, egui::Id::new(("piano", clip_id)), Sense::click_and_drag());
    let modifiers = ui.input(|i| i.modifiers);
    let g = if modifiers.alt { 0.0 } else { app.snap_beats() };
    let snap = move |b: f64| if g <= 0.0 { b } else { (b / g).round() * g };
    let floor_snap = move |b: f64| if g <= 0.0 { b } else { (b / g).floor() * g };
    let notes_now = m.notes.clone();
    if let Some(pos) = response.hover_pos() {
        ui.ctx()
            .set_cursor_icon(match (app.note_drag, hit(&notes_now, pos)) {
                (Some(NoteDrag::Resize { .. }), _) | (None, Some((_, true))) => CursorIcon::ResizeHorizontal,
                (Some(NoteDrag::Move { .. }), _) => CursorIcon::Grabbing,
                (None, Some((_, false))) => CursorIcon::Grab,
                _ => CursorIcon::Crosshair,
            });
    }
    let new_note = |pos: egui::Pos2, app: &mut App| -> Option<usize> {
        let start = floor_snap(beat_of(pos.x)).max(0.0);
        let note = Note {
            pitch: pitch_of(pos.y),
            velocity: app.piano.velocity,
            start,
            length: app.piano.note_length,
        };
        let clip = app.session.project.clip_mut(clip_id)?;
        let ClipKind::Midi(m) = &mut clip.kind else {
            return None;
        };
        m.notes.push(note);
        if note.end() > m.length {
            m.length = (note.end() / bpb).ceil() * bpb;
        }
        Some(m.notes.len() - 1)
    };
    if response.drag_started() {
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(grid.center());
        app.note_drag = match hit(&notes_now, origin) {
            Some((index, true)) => Some(NoteDrag::Resize { index }),
            Some((index, false)) => Some(NoteDrag::Move {
                index,
                grab: beat_of(origin.x) - notes_now[index].start,
            }),
            None => new_note(origin, app).map(|index| NoteDrag::Resize { index }),
        };
        app.piano.selected_note = app.note_drag.map(|d| match d {
            NoteDrag::Move { index, .. } | NoteDrag::Resize { index } => index,
        });
    }
    if response.dragged() {
        if let (Some(drag), Some(pos)) = (app.note_drag, response.interact_pointer_pos()) {
            let beat = beat_of(pos.x);
            let pitch = pitch_of(pos.y);
            let grid_len = app.snap_beats();
            if let Some(audio3ditor_types::Clip {
                kind: ClipKind::Midi(m),
                ..
            }) = app.session.project.clip_mut(clip_id)
            {
                match drag {
                    NoteDrag::Move { index, grab } => {
                        if let Some(n) = m.notes.get_mut(index) {
                            n.start = snap(beat - grab).max(0.0);
                            n.pitch = pitch;
                        }
                    }
                    NoteDrag::Resize { index } => {
                        if let Some(n) = m.notes.get_mut(index) {
                            let min = if grid_len > 0.0 { grid_len } else { 1.0 / 32.0 };
                            n.length = (snap(beat) - n.start).max(min);
                        }
                    }
                }
                let end = m.notes.iter().map(|n| n.end()).fold(0.0, f64::max);
                if end > m.length {
                    m.length = (end / bpb).ceil() * bpb;
                }
            }
        }
    }
    if response.drag_stopped() {
        if let Some(NoteDrag::Resize { index }) = app.note_drag {
            if let Some(n) = notes_now.get(index) {
                app.piano.note_length = n.length;
            }
        }
        app.note_drag = None;
    }
    if response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            app.piano.selected_note = match hit(&notes_now, pos) {
                Some((i, _)) => Some(i),
                None => new_note(pos, app),
            };
        }
    }
    if response.secondary_clicked() || response.double_clicked() {
        if let Some((i, _)) = response
            .interact_pointer_pos()
            .and_then(|pos| hit(&notes_now, pos))
        {
            delete_note(app, clip_id, i);
        }
    }

    // Drawing.
    let Some(clip) = app.session.project.clip(clip_id) else {
        return;
    };
    let ClipKind::Midi(m) = &clip.kind else { return };
    let painter = ui.painter_at(grid);
    painter.rect_filled(grid, CornerRadius::ZERO, theme::LANE);
    for pitch in 0..=127u8 {
        let y = y_of(pitch);
        if y > grid.bottom() || y + KEY_H < grid.top() {
            continue;
        }
        let black = matches!(pitch % 12, 1 | 3 | 6 | 8 | 10);
        let row = Rect::from_min_size(pos2(grid.left(), y), vec2(grid.width(), KEY_H));
        if black {
            painter.rect_filled(row, CornerRadius::ZERO, theme::BG);
        }
        if pitch % 12 == 0 {
            painter.line_segment(
                [row.left_bottom(), row.right_bottom()],
                Stroke::new(1.0_f32, theme::GRID_BAR),
            );
        }
    }
    let sub = if ppb > 120.0 {
        0.25
    } else if ppb > 40.0 {
        0.5
    } else {
        1.0
    };
    let mut b = (beat_of(grid.left()) / sub).floor() * sub;
    while b <= beat_of(grid.right()) {
        let x = x_of(b);
        let color = if (b / bpb).fract().abs() < 1e-9 {
            theme::GRID_BAR
        } else if b.fract().abs() < 1e-9 {
            theme::GRID_BEAT
        } else {
            theme::GRID_SUB
        };
        painter.line_segment(
            [pos2(x, grid.top()), pos2(x, grid.bottom())],
            Stroke::new(1.0_f32, color),
        );
        if (b / bpb).fract().abs() < 1e-9 {
            painter.text(
                pos2(x + 3.0, grid.top() + 8.0),
                Align2::LEFT_CENTER,
                format!("{}", (b / bpb) as u64 + 1),
                FontId::proportional(10.0),
                theme::TEXT_DIM,
            );
        }
        b += sub;
    }
    let end_x = x_of(m.length);
    if end_x < grid.right() {
        painter.rect_filled(
            Rect::from_min_max(pos2(end_x, grid.top()), grid.max),
            CornerRadius::ZERO,
            Color32::from_black_alpha(110),
        );
        painter.line_segment(
            [pos2(end_x, grid.top()), pos2(end_x, grid.bottom())],
            Stroke::new(1.5_f32, color),
        );
    }
    for (i, n) in m.notes.iter().enumerate() {
        let r = note_rect(n);
        if !r.intersects(grid) {
            continue;
        }
        let alpha = 0.45 + 0.55 * n.velocity as f32 / 127.0;
        painter.rect_filled(r, CornerRadius::same(2), color.gamma_multiply(alpha));
        let selected = app.piano.selected_note == Some(i);
        let stroke = if selected {
            Stroke::new(1.5_f32, theme::TEXT)
        } else {
            Stroke::new(1.0_f32, Color32::from_black_alpha(120))
        };
        painter.rect_stroke(r, CornerRadius::same(2), stroke, StrokeKind::Inside);
        if r.width() > 34.0 {
            painter.text(
                r.left_center() + vec2(3.0, 0.0),
                Align2::LEFT_CENTER,
                pads[n.pitch as usize]
                    .clone()
                    .unwrap_or_else(|| note_name(n.pitch)),
                FontId::proportional(9.0),
                Color32::from_black_alpha(200),
            );
        }
    }
    let local = app.position_beats() - clip_start;
    if local >= 0.0 {
        let x = x_of(local);
        if x >= grid.left() && x <= grid.right() {
            painter.line_segment(
                [pos2(x, grid.top()), pos2(x, grid.bottom())],
                Stroke::new(1.5_f32, theme::PLAYHEAD),
            );
        }
    }

    // Keyboard.
    let kp = ui.painter_at(keys);
    kp.rect_filled(keys, CornerRadius::ZERO, theme::PANEL);
    for pitch in 0..=127u8 {
        let y = y_of(pitch);
        if y > keys.bottom() || y + KEY_H < keys.top() {
            continue;
        }
        let black = matches!(pitch % 12, 1 | 3 | 6 | 8 | 10);
        let r = Rect::from_min_size(
            pos2(keys.left(), y),
            vec2(if black && !drums { KEY_W * 0.62 } else { key_w }, KEY_H),
        );
        kp.rect_filled(
            r.shrink2(vec2(0.0, 0.5)),
            CornerRadius::same(1),
            if black {
                Color32::from_gray(30)
            } else {
                Color32::from_gray(214)
            },
        );
        if let Some(name) = &pads[pitch as usize] {
            kp.text(
                pos2(keys.left() + 4.0, y + KEY_H / 2.0),
                Align2::LEFT_CENTER,
                name,
                FontId::proportional(9.0),
                if black {
                    Color32::from_gray(220)
                } else {
                    Color32::from_gray(30)
                },
            );
        } else if pitch % 12 == 0 {
            kp.text(
                pos2(keys.right() - 3.0, y + KEY_H / 2.0),
                Align2::RIGHT_CENTER,
                note_name(pitch),
                FontId::proportional(9.0),
                Color32::from_gray(60),
            );
        }
    }
}

/// The settings of the piano roll's Tools menu and swing, kept between uses.
pub struct NoteTools {
    /// Percent, 50 (straight) to 75.
    pub swing: f32,
    pub humanize_ms: f32,
    pub humanize_velocity: u8,
    pub velocity: u8,
    pub scale: f32,
    pub ramp: (u8, u8),
}

impl Default for NoteTools {
    fn default() -> Self {
        Self {
            swing: 50.0,
            humanize_ms: 10.0,
            humanize_velocity: 8,
            velocity: 100,
            scale: 1.2,
            ramp: (40, 120),
        }
    }
}

enum Tool {
    Humanize,
    Velocity(edit::VelocityChange),
    Legato,
    Length,
}

/// The Tools menu: each row sets a tool's amount and applies it to every note of the clip.
fn tools_menu(ui: &mut Ui, t: &mut NoteTools) -> Option<Tool> {
    use edit::VelocityChange;
    let mut tool = None;
    let mut pick = |ui: &mut Ui, label: &str, hover: &str, what: Tool| {
        if ui.button(label).on_hover_text(hover).clicked() {
            tool = Some(what);
            ui.close_menu();
        }
    };
    ui.label(
        RichText::new("Applies to every note of the clip")
            .small()
            .color(theme::TEXT_DIM),
    );
    ui.horizontal(|ui| {
        pick(
            ui,
            "Humanize",
            "Moves notes and changes their velocity a little, at random",
            Tool::Humanize,
        );
        ui.add(
            egui::DragValue::new(&mut t.humanize_ms)
                .range(0.0..=100.0)
                .prefix("±")
                .suffix(" ms"),
        );
        ui.add(
            egui::DragValue::new(&mut t.humanize_velocity)
                .range(0..=64)
                .prefix("vel ±"),
        );
    });
    ui.separator();
    ui.horizontal(|ui| {
        pick(
            ui,
            "Set Velocity",
            "Every note at this velocity",
            Tool::Velocity(VelocityChange::Set(t.velocity)),
        );
        ui.add(egui::DragValue::new(&mut t.velocity).range(1..=127));
    });
    ui.horizontal(|ui| {
        pick(
            ui,
            "Scale Velocity",
            "Multiplies every velocity",
            Tool::Velocity(VelocityChange::Scale(t.scale)),
        );
        ui.add(
            egui::DragValue::new(&mut t.scale)
                .range(0.1..=4.0)
                .speed(0.01)
                .prefix("×"),
        );
    });
    ui.horizontal(|ui| {
        let (from, to) = t.ramp;
        pick(
            ui,
            "Velocity Ramp",
            "From the first velocity at the earliest note to the second at the latest",
            Tool::Velocity(VelocityChange::Ramp(from, to)),
        );
        ui.add(egui::DragValue::new(&mut t.ramp.0).range(1..=127));
        ui.label("→");
        ui.add(egui::DragValue::new(&mut t.ramp.1).range(1..=127));
    });
    ui.separator();
    pick(
        ui,
        "Legato",
        "Each note lasts until the next one starts",
        Tool::Legato,
    );
    pick(
        ui,
        "Fixed Length",
        "Every note as long as the New notes length",
        Tool::Length,
    );
    tool
}

fn length_label(beats: f64) -> &'static str {
    match beats {
        b if b <= 0.125 => "1/32",
        b if b <= 0.25 => "1/16",
        b if b <= 0.5 => "1/8",
        b if b <= 1.0 => "1/4",
        b if b <= 2.0 => "1/2",
        _ => "1 bar",
    }
}
