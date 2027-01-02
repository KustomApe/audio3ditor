//! Automation lanes on the timeline: points that move a strip's volume, pan or effect settings
//! over time. A track's lanes are under its clips; the buses' and the master's are in rows of
//! their own below the last track.

use crate::i18n::tr;
use audio3ditor_core::edit;
use audio3ditor_types::{Automatable, AutomationLane, AutomationParam, ParamSpec, Project, Strip, Unit};
use egui::{Align2, Color32, CornerRadius, CursorIcon, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::{App, theme, timeline::Geometry};

/// The height of one automation lane.
pub const LANE_H: f32 = 44.0;
/// How near, in pixels, the pointer must be to a point to take hold of it.
const GRAB: f32 = 6.0;
/// The space above and below the line, so points at the ends of the range can be grabbed.
const PAD: f32 = 5.0;

/// A point being dragged.
#[derive(Debug, Clone, Copy)]
pub struct PointDrag {
    strip: Strip,
    param: AutomationParam,
    index: usize,
}

/// The parameters of `strip`'s open lanes, top to bottom.
pub fn shown(strip: &dyn Automatable) -> impl Iterator<Item = AutomationParam> + '_ {
    strip
        .automation()
        .iter()
        .filter(|l| l.shown && strip.spec(l.param).is_some())
        .map(|l| l.param)
}

/// The buses and the master, with their names and colours.
fn others(project: &Project) -> Vec<(Strip, String, Color32)> {
    project
        .buses
        .iter()
        .map(|b| (Strip::Bus(b.id), b.name.clone(), theme::track_color(b.color)))
        .chain([(Strip::Master, tr("Master").to_owned(), theme::ACCENT)])
        .collect()
}

/// How tall the buses' and the master's open lanes are, below the tracks.
pub fn others_height(project: &Project) -> f32 {
    others(project)
        .iter()
        .filter_map(|(s, ..)| project.strip(*s))
        .map(|s| shown(s).count() as f32 * LANE_H)
        .sum()
}

/// One open lane: whose it is, what it moves and where it is.
struct Row {
    strip: Strip,
    param: AutomationParam,
    spec: ParamSpec,
    rect: Rect,
    color: Color32,
    /// The name in the headers: the setting's, after the bus's or the master's name for theirs.
    title: String,
}

/// Stacks `strip`'s open lanes from the top of `area` down, and returns where they end.
fn stack(
    project: &Project,
    area: Rect,
    strip: Strip,
    color: Color32,
    owner: Option<&str>,
    rows: &mut Vec<Row>,
) -> f32 {
    let mut top = area.top();
    let Some(s) = project.strip(strip) else {
        return top;
    };
    for param in shown(s) {
        let Some(spec) = s.spec(param) else { continue };
        let title = match owner {
            Some(owner) => format!("{owner} · {}", spec.name),
            None => spec.name.clone(),
        };
        rows.push(Row {
            strip,
            param,
            spec,
            rect: Rect::from_min_max(pos2(area.left(), top), pos2(area.right(), top + LANE_H)),
            color,
            title,
        });
        top += LANE_H;
    }
    top
}

/// Every open lane, top to bottom.
fn rows(project: &Project, geo: &Geometry) -> Vec<Row> {
    let mut rows = Vec::new();
    for (i, t) in project.tracks.iter().enumerate() {
        let color = theme::track_color(t.color);
        stack(
            project,
            geo.automation_area(i),
            Strip::Track(t.id),
            color,
            None,
            &mut rows,
        );
    }
    let mut top = geo.end_of_tracks();
    for (strip, name, color) in others(project) {
        let area = Rect::from_min_max(pos2(geo.lanes.left(), top), pos2(geo.lanes.right(), top));
        top = stack(project, area, strip, color, Some(&name), &mut rows);
    }
    rows
}

fn y_of(rect: Rect, spec: &ParamSpec, value: f32) -> f32 {
    rect.bottom() - PAD - spec.to_unit(value) * (rect.height() - 2.0 * PAD)
}

fn value_of(rect: Rect, spec: &ParamSpec, y: f32) -> f32 {
    spec.from_unit((rect.bottom() - PAD - y) / (rect.height() - 2.0 * PAD))
}

/// The point of `lane` within reach of `pos`, the nearest one.
fn point_at(geo: &Geometry, rect: Rect, spec: &ParamSpec, lane: &AutomationLane, pos: Pos2) -> Option<usize> {
    lane.points
        .iter()
        .enumerate()
        .map(|(i, p)| (i, pos2(geo.x(p.beat), y_of(rect, spec, p.value)).distance(pos)))
        .filter(|(_, d)| *d <= GRAB)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Clicking a lane adds a point and dragging moves one; ⌥-click or right-click deletes it.
pub fn input(app: &mut App, ui: &mut Ui, geo: &Geometry) {
    let modifiers = ui.input(|i| i.modifiers);
    for row in rows(&app.session.project, geo) {
        let Row {
            strip,
            param,
            spec,
            rect,
            title,
            ..
        } = row;
        let visible = rect.intersect(geo.lanes);
        if visible.height() <= 0.0 {
            continue;
        }
        let response = ui.interact(
            visible,
            egui::Id::new(("automation", strip, param)),
            Sense::click_and_drag(),
        );
        let Some(lane) = app
            .session
            .project
            .strip(strip)
            .and_then(|s| s.lane(param))
            .cloned()
        else {
            continue;
        };
        let hovered = response
            .hover_pos()
            .and_then(|pos| point_at(geo, rect, &spec, &lane, pos));
        if response.hovered() {
            ui.ctx().set_cursor_icon(match (app.automation_drag, hovered) {
                (Some(_), _) => CursorIcon::Grabbing,
                (None, Some(_)) => CursorIcon::Grab,
                (None, None) => CursorIcon::Crosshair,
            });
        }
        if response.is_pointer_button_down_on() {
            app.piano.focused = false;
            if let Strip::Track(id) = strip {
                app.selected_track = Some(id);
            }
        }
        let place = |app: &App, pos: Pos2| {
            let beat = app.snap_round(geo.beat(pos.x), modifiers).max(0.0);
            (beat, value_of(rect, &spec, pos.y))
        };
        if response.drag_started() {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(rect.center());
            let index = match point_at(geo, rect, &spec, &lane, origin) {
                Some(index) => Some(index),
                None => {
                    let (beat, value) = place(app, origin);
                    edit::add_automation_point(&mut app.session.project, strip, param, beat, value)
                }
            };
            app.automation_drag = index.map(|index| PointDrag { strip, param, index });
        } else if response.clicked() {
            let pos = response.interact_pointer_pos().unwrap_or(rect.center());
            match point_at(geo, rect, &spec, &lane, pos) {
                Some(index) if modifiers.alt => {
                    edit::delete_automation_point(&mut app.session.project, strip, param, index)
                }
                Some(_) => {}
                None => {
                    let (beat, value) = place(app, pos);
                    edit::add_automation_point(&mut app.session.project, strip, param, beat, value);
                }
            }
        } else if response.secondary_clicked() {
            if let Some(index) = hovered {
                edit::delete_automation_point(&mut app.session.project, strip, param, index);
            }
        }
        if let (Some(drag), Some(pos)) = (app.automation_drag, response.interact_pointer_pos()) {
            if drag.strip == strip && drag.param == param && response.dragged() {
                let (beat, value) = place(app, pos);
                edit::move_automation_point(&mut app.session.project, strip, param, drag.index, beat, value);
            }
        }
        if response.drag_stopped() {
            app.automation_drag = None;
        }
        if hovered.is_none() {
            response.context_menu(|ui| lane_menu(app, ui, strip, param, &title));
        }
    }
}

fn lane_menu(app: &mut App, ui: &mut Ui, strip: Strip, param: AutomationParam, name: &str) {
    let p = &mut app.session.project;
    if ui.button(trf!("Clear {name} Automation", name = name)).clicked() {
        edit::clear_automation(p, strip, param);
        ui.close_menu();
    }
    if ui.button(tr("Hide Lane")).clicked() {
        edit::show_automation(p, strip, param, false);
        ui.close_menu();
    }
}

/// The menu that opens and closes `strip`'s lanes: its fader and pan, then each effect's
/// settings. Returns the lane to open or close.
pub fn menu(ui: &mut Ui, strip: &dyn Automatable) -> Option<(AutomationParam, bool)> {
    let mut toggle = None;
    let mut item = |ui: &mut Ui, param: AutomationParam, name: &str| {
        let mut on = strip.lane(param).is_some_and(|l| l.shown);
        let label = if strip.is_automated(param) {
            format!("{name} ●")
        } else {
            name.to_owned()
        };
        if ui.checkbox(&mut on, label).clicked() {
            toggle = Some((param, on));
            ui.close_menu();
        }
    };
    ui.menu_button(tr("Automation"), |ui| {
        for param in AutomationParam::MIX {
            if let Some(spec) = strip.spec(param) {
                item(ui, param, &spec.name);
            }
        }
        let effects = strip
            .chain()
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.kind.params().is_empty())
            .collect::<Vec<_>>();
        if !effects.is_empty() {
            ui.separator();
        }
        for (slot, effect) in effects {
            let mark = if strip.automates_effect(slot) { " ●" } else { "" };
            let title = format!("{}. {}{mark}", slot + 1, effect.kind.name());
            let slot = slot as u16;
            ui.menu_button(title, |ui| {
                for (param, def) in effect.kind.params().iter().enumerate() {
                    item(
                        ui,
                        AutomationParam::Effect {
                            slot,
                            param: param as u16,
                        },
                        def.name,
                    );
                }
            });
        }
    });
    toggle
}

pub fn draw(app: &App, ui: &Ui, geo: &Geometry) {
    let painter = ui.painter_at(geo.lanes);
    let p = &app.session.project;
    let position = app.position_beats();
    for row in rows(p, geo) {
        let Row {
            strip,
            param,
            spec,
            rect,
            color,
            ..
        } = row;
        if !rect.intersects(geo.lanes) {
            continue;
        }
        let Some(s) = p.strip(strip) else { continue };
        painter.rect_filled(rect, CornerRadius::ZERO, theme::BG);
        painter.line_segment(
            [rect.left_top(), rect.right_top()],
            Stroke::new(1.0_f32, theme::GRID_BEAT),
        );
        // A guide at 0 dB, or the centre for pan.
        if matches!(spec.unit, Unit::Db | Unit::Pan) && spec.min < 0.0 && spec.max > 0.0 {
            let mid = y_of(rect, &spec, 0.0);
            painter.line_segment(
                [pos2(rect.left(), mid), pos2(rect.right(), mid)],
                Stroke::new(1.0_f32, theme::GRID_SUB),
            );
        }
        let Some(lane) = s.lane(param) else { continue };
        if lane.points.is_empty() {
            let y = y_of(rect, &spec, s.automated(param, 0.0));
            painter.line_segment(
                [pos2(rect.left(), y), pos2(rect.right(), y)],
                Stroke::new(1.0_f32, color.gamma_multiply(0.35)),
            );
            painter.text(
                pos2(rect.left() + 8.0, rect.center().y),
                Align2::LEFT_CENTER,
                tr("Click to add a point"),
                theme::font(theme::SIZE_SMALL),
                theme::TEXT_DIM,
            );
            continue;
        }
        let at = |beat: f64| pos2(geo.x(beat), y_of(rect, &spec, s.automated(param, beat)));
        let mut line = vec![at(geo.beat(rect.left()).min(lane.points[0].beat))];
        line.extend(
            lane.points
                .iter()
                .map(|pt| pos2(geo.x(pt.beat), y_of(rect, &spec, pt.value))),
        );
        line.push(at(geo
            .beat(rect.right())
            .max(lane.points[lane.points.len() - 1].beat)));
        // The area under the line, so the shape reads at a glance.
        for pair in line.windows(2) {
            let quad = vec![
                pair[0],
                pair[1],
                pos2(pair[1].x, rect.bottom()),
                pos2(pair[0].x, rect.bottom()),
            ];
            painter.add(egui::Shape::convex_polygon(
                quad,
                color.gamma_multiply(0.12),
                Stroke::NONE,
            ));
        }
        painter.add(egui::Shape::line(line, Stroke::new(1.5_f32, color)));
        let dragging = app
            .automation_drag
            .filter(|d| d.strip == strip && d.param == param)
            .map(|d| d.index);
        for (k, pt) in lane.points.iter().enumerate() {
            let c = pos2(geo.x(pt.beat), y_of(rect, &spec, pt.value));
            if !rect.expand(4.0).contains(c) {
                continue;
            }
            painter.circle_filled(
                c,
                3.5,
                if dragging == Some(k) {
                    Color32::WHITE
                } else {
                    color
                },
            );
            painter.circle_stroke(c, 3.5, Stroke::new(1.0_f32, theme::BG));
            if dragging == Some(k) {
                painter.text(
                    c + vec2(6.0, -6.0),
                    Align2::LEFT_BOTTOM,
                    spec.format(pt.value),
                    theme::font(theme::SIZE_SMALL),
                    theme::TEXT,
                );
            }
        }
        // The value now, while it plays.
        let c = pos2(geo.x(position), y_of(rect, &spec, s.automated(param, position)));
        if rect.contains(c) {
            painter.circle_stroke(c, 2.5, Stroke::new(1.0_f32, theme::PLAYHEAD));
        }
    }
}

/// The name and current value of each open lane, beside it in the track headers, with a button
/// that closes it.
pub fn headers(app: &mut App, ui: &mut Ui, geo: &Geometry) {
    let painter = ui.painter_at(geo.headers);
    let position = app.position_beats();
    let mut hide = None;
    let p = &app.session.project;
    for row in rows(p, geo) {
        let Some(s) = p.strip(row.strip) else { continue };
        let rect = Rect::from_min_max(
            pos2(geo.headers.left(), row.rect.top()),
            pos2(geo.headers.right(), row.rect.bottom()),
        );
        if !rect.intersects(geo.headers) {
            continue;
        }
        painter.rect_filled(rect, CornerRadius::ZERO, theme::BG);
        painter.rect_filled(
            Rect::from_min_size(rect.min, vec2(5.0, rect.height())),
            CornerRadius::ZERO,
            row.color.gamma_multiply(0.5),
        );
        painter.text(
            pos2(rect.left() + 14.0, rect.center().y - 7.0),
            Align2::LEFT_CENTER,
            &row.title,
            theme::font(theme::SIZE_LABEL),
            theme::TEXT,
        );
        let (text, tint) = if s.is_automated(row.param) {
            (row.spec.format(s.automated(row.param, position)), theme::TEXT)
        } else {
            (tr("not automated").to_owned(), theme::TEXT_DIM)
        };
        painter.text(
            pos2(rect.left() + 14.0, rect.center().y + 8.0),
            Align2::LEFT_CENTER,
            text,
            theme::font(theme::SIZE_SMALL),
            tint,
        );
        let close = Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(18.0, 18.0));
        let r = ui
            .interact(
                close,
                egui::Id::new(("hide-automation", row.strip, row.param)),
                Sense::click(),
            )
            .on_hover_text(tr("Hide this lane; its points stay"));
        painter.text(
            close.center(),
            Align2::CENTER_CENTER,
            "×",
            theme::font(theme::SIZE_NAME),
            if r.hovered() { theme::TEXT } else { theme::TEXT_DIM },
        );
        if r.clicked() {
            hide = Some((row.strip, row.param));
        }
    }
    if let Some((strip, param)) = hide {
        edit::show_automation(&mut app.session.project, strip, param, false);
    }
}
