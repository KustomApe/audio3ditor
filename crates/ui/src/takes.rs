//! A track's take lanes, under its clips: each recorded take in its own lane, with where it plays
//! on the track lit up. Dragging across a take plays it there instead; clicking one plays it all.

use audio3ditor_core::edit;
use audio3ditor_types::{ClipKind, Id, db_to_gain};
use egui::{Align2, CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::i18n::tr;
use crate::timeline::Geometry;
use crate::{App, theme, waveform};

/// The height of a take's lane.
pub const LANE_H: f32 = 30.0;

/// A drag across take `take` of track `track`, from `from` beats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TakeDrag {
    pub track: Id,
    pub take: usize,
    pub from: f64,
}

/// The height of `track`'s take lanes.
pub fn height(track: &audio3ditor_types::Track) -> f32 {
    track.takes.len() as f32 * LANE_H
}

/// Each take lane on screen: its track, its take and where it is.
fn rows(app: &App, geo: &Geometry) -> Vec<(usize, usize, Rect)> {
    let p = &app.session.project;
    let mut rows = Vec::new();
    for (i, t) in p.tracks.iter().enumerate() {
        let area = geo.takes_area(i);
        if area.height() <= 0.0 {
            continue;
        }
        for k in 0..t.takes.len() {
            let top = area.top() + k as f32 * LANE_H;
            rows.push((
                i,
                k,
                Rect::from_min_max(pos2(area.left(), top), pos2(area.right(), top + LANE_H)),
            ));
        }
    }
    rows
}

pub fn input(app: &mut App, ui: &mut Ui, geo: &Geometry) {
    let modifiers = ui.input(|i| i.modifiers);
    for (i, k, rect) in rows(app, geo) {
        let visible = rect.intersect(geo.lanes);
        if visible.height() <= 0.0 {
            continue;
        }
        let track = app.session.project.tracks[i].id;
        let response = ui.interact(
            visible,
            egui::Id::new(("take", track, k)),
            Sense::click_and_drag(),
        );
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
        let beat = |app: &App, x: f32| app.snap_round(geo.beat(x), modifiers).max(0.0);
        if response.drag_started() {
            // From where the button went down, not where the drag was first noticed.
            if let Some(pos) = ui.input(|i| i.pointer.press_origin()) {
                app.take_drag = Some(TakeDrag {
                    track,
                    take: k,
                    from: beat(app, pos.x),
                });
            }
        }
        if response.drag_stopped() {
            let pointer = ui.input(|i| i.pointer.latest_pos());
            if let (Some(d), Some(pos)) = (app.take_drag.take(), pointer) {
                let to = beat(app, pos.x);
                edit::comp_take(
                    &mut app.session.project,
                    d.track,
                    d.take,
                    d.from.min(to),
                    d.from.max(to),
                );
            }
        }
        if response.clicked() {
            // The whole take.
            edit::comp_take(&mut app.session.project, track, k, 0.0, f64::INFINITY);
        }
    }
}

pub fn draw(app: &mut App, ui: &Ui, geo: &Geometry) {
    let painter = ui.painter_at(geo.lanes);
    let rows = rows(app, geo);
    let p = &app.session.project;
    let tempo = p.tempo();
    let pointer = ui.input(|i| i.pointer.latest_pos());
    let mut spans = None;
    for (i, k, rect) in rows {
        if !rect.intersects(geo.lanes) {
            continue;
        }
        let track = &p.tracks[i];
        if k == 0 {
            spans = Some(edit::comped_spans(p, track));
        }
        painter.rect_filled(rect, CornerRadius::ZERO, theme::BG);
        painter.line_segment(
            [rect.left_top(), rect.right_top()],
            Stroke::new(1.0_f32, theme::GRID_BEAT),
        );
        let take = &track.takes[k];
        let ClipKind::Audio(a) = &take.kind else { continue };
        let color = theme::track_color(track.color);
        let body = Rect::from_min_max(
            pos2(geo.x(take.start), rect.top() + 2.0),
            pos2(geo.x(take.end(&tempo)), rect.bottom() - 2.0),
        );
        painter.rect_filled(
            body,
            CornerRadius::same(theme::ROUND_SMALL),
            color.gamma_multiply(0.12),
        );
        // Where it plays on the track.
        for &(from, to) in spans.as_ref().and_then(|s| s.get(k)).into_iter().flatten() {
            let lit = Rect::from_min_max(pos2(geo.x(from), body.top()), pos2(geo.x(to), body.bottom()));
            painter.rect_filled(
                lit,
                CornerRadius::same(theme::ROUND_SMALL),
                color.gamma_multiply(0.45),
            );
        }
        if let Some(source) = p.sources.get(&a.source) {
            let peaks = app.peaks.get(source.id, &source.data);
            let secs_per_px = a.length / (body.width().max(1.0) as f64);
            waveform::draw(
                &painter.with_clip_rect(body.intersect(geo.lanes)),
                peaks,
                body,
                geo.lanes,
                a.offset,
                secs_per_px,
                db_to_gain(a.gain_db),
                theme::TEXT.gamma_multiply(0.6),
            );
        }
        // The span being dragged across.
        if let (Some(d), Some(pos)) = (app.take_drag, pointer) {
            if d.track == track.id && d.take == k {
                let (a, b) = (geo.x(d.from), pos.x);
                let span = Rect::from_min_max(pos2(a.min(b), body.top()), pos2(a.max(b), body.bottom()));
                painter.rect_stroke(
                    span,
                    CornerRadius::same(theme::ROUND_SMALL),
                    Stroke::new(1.5_f32, theme::ACCENT),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
}

pub fn headers(app: &mut App, ui: &mut Ui, geo: &Geometry) {
    let mut flatten = None;
    for (i, k, rect) in rows(app, geo) {
        let rect = Rect::from_min_max(
            pos2(geo.headers.left(), rect.top()),
            pos2(geo.headers.right(), rect.bottom()),
        );
        if !rect.intersects(geo.headers) {
            continue;
        }
        let track = &app.session.project.tracks[i];
        let painter = ui.painter_at(geo.headers);
        painter.rect_filled(rect, CornerRadius::ZERO, theme::BG);
        painter.rect_filled(
            Rect::from_min_size(rect.min, vec2(5.0, rect.height())),
            CornerRadius::ZERO,
            theme::track_color(track.color).gamma_multiply(0.5),
        );
        painter.text(
            pos2(rect.left() + 14.0, rect.center().y),
            Align2::LEFT_CENTER,
            &track.takes[k].name,
            theme::font(theme::SIZE_LABEL),
            theme::TEXT_DIM,
        );
        if k == 0 {
            let button = Rect::from_min_size(pos2(rect.right() - 74.0, rect.top() + 5.0), vec2(66.0, 20.0));
            let id = track.id;
            if ui
                .put(button, egui::Button::new(tr("Flatten")).small())
                .on_hover_text(tr("Keep the track's clips as they are and remove the take lanes"))
                .clicked()
            {
                flatten = Some(id);
            }
        }
    }
    if let Some(id) = flatten {
        edit::flatten_takes(&mut app.session.project, id);
    }
}
