//! The arrangement: ruler, track headers and lanes of clips.

use crate::i18n::tr;
use audio3ditor_core::edit;
use audio3ditor_core::io::MidiScope;
use audio3ditor_types::{
    AudioClip, Automatable, AutomationParam, ClipKind, FadeCurve, GainPoint, Id, MAX_BEATS_PER_BAR, MAX_BPM,
    MIN_BPM, Project, Strip, TRACK_COLORS, TrackKind, db_to_gain,
};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};

use crate::{App, BottomTab, automation, takes, theme, waveform, widgets};

const HEADER_W: f32 = 226.0;
const RULER_H: f32 = 54.0;
/// The band of the ruler that holds the markers, below the loop range.
const MARKER_TOP: f32 = 12.0;
const MARKER_H: f32 = 14.0;
const TEMPO_TOP: f32 = 28.0;
const TEMPO_H: f32 = 12.0;
const EDGE: f32 = 7.0;
const CLIP_HEADER: f32 = 15.0;

#[derive(Debug, Clone, Copy)]
pub enum ClipDrag {
    Move {
        grab: f64,
    },
    TrimStart,
    TrimEnd,
    /// The right edge of an audio clip, dragged with ⌥: stretches it.
    Stretch,
    /// The top of the right edge: repeats the clip's content to where it is dragged.
    Loop,
}

#[derive(Debug, Clone, Copy)]
pub enum Drag {
    Clip {
        id: Id,
        mode: ClipDrag,
    },
    Seek,
    Loop {
        anchor: f64,
    },
    /// A selection rectangle dragged over empty space.
    Marquee,
    /// `grab` is how far right of the marker, in beats, the pointer took hold of it.
    Marker {
        id: Id,
        grab: f64,
    },
    /// Moving tempo change `index`; `grab` as for a marker.
    Tempo {
        index: usize,
        grab: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Zone {
    Body,
    Left,
    Right,
    /// The right edge beside the clip's name: the loop handle.
    Loop,
}

pub(crate) struct Geometry {
    ruler: Rect,
    pub(crate) headers: Rect,
    pub(crate) lanes: Rect,
    ppb: f32,
    scroll_beats: f64,
    scroll_y: f32,
    /// The usual height of a track.
    track_h: f32,
    /// Where each track begins, from the top of the first, with where the last one ends at the end.
    /// A track's automation lanes are part of it, under its clips.
    tops: Vec<f32>,
    /// The height of each track's open automation lanes.
    automation: Vec<f32>,
    /// The height of each track's take lanes, between its clips and its automation.
    takes: Vec<f32>,
}

/// Where each track of `app`'s project begins on the timeline, and where the last one ends, and
/// how tall each one's automation lanes are.
fn track_tops(app: &App) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let h = app.view.track_height;
    let p = &app.session.project;
    let mut tops = vec![0.0];
    let mut automation = Vec::new();
    let mut takes = Vec::new();
    for t in &p.tracks {
        // A track folded away in its folder takes no room.
        let (height, lanes, comp) = if p.hidden(t) {
            (0.0, 0.0, 0.0)
        } else {
            (
                h * t.height,
                automation::shown(t).count() as f32 * automation::LANE_H,
                takes::height(t),
            )
        };
        tops.push(tops[tops.len() - 1] + height + lanes + comp);
        automation.push(lanes);
        takes.push(comp);
    }
    (tops, automation, takes)
}

impl Geometry {
    pub(crate) fn x(&self, beat: f64) -> f32 {
        self.lanes.left() + ((beat - self.scroll_beats) * self.ppb as f64) as f32
    }

    pub(crate) fn beat(&self, x: f32) -> f64 {
        self.scroll_beats + (x - self.lanes.left()) as f64 / self.ppb as f64
    }

    /// Where the last track ends on screen, which is where the buses' and the master's lanes
    /// begin.
    pub(crate) fn end_of_tracks(&self) -> f32 {
        self.lanes.top() - self.scroll_y + self.tops.last().copied().unwrap_or(0.0)
    }

    /// Where track `i`'s take lanes are: just under its clips.
    pub(crate) fn takes_area(&self, i: usize) -> Rect {
        let lane = self.lane(i);
        let h = self.takes.get(i).copied().unwrap_or(0.0);
        Rect::from_min_max(lane.left_bottom(), pos2(lane.right(), lane.bottom() + h))
    }

    /// Where track `i`'s automation lanes are: under its take lanes, to the bottom of the track.
    pub(crate) fn automation_area(&self, i: usize) -> Rect {
        let top = self.takes_area(i).bottom();
        let h = self.automation.get(i).copied().unwrap_or(0.0);
        let lane = self.lane(i);
        Rect::from_min_max(pos2(lane.left(), top), pos2(lane.right(), top + h))
    }

    /// The lane of track `i`'s clips. Tracks added since the heights were measured get the usual
    /// height.
    pub(crate) fn lane(&self, i: usize) -> Rect {
        let known = self.tops.len() - 1;
        let (top, bottom) = if i < known {
            (
                self.tops[i],
                self.tops[i + 1]
                    - self.automation.get(i).copied().unwrap_or(0.0)
                    - self.takes.get(i).copied().unwrap_or(0.0),
            )
        } else {
            let top = self.tops[known] + (i - known) as f32 * self.track_h;
            (top, top + self.track_h)
        };
        let y = self.lanes.top() - self.scroll_y;
        Rect::from_min_max(
            pos2(self.lanes.left(), y + top),
            pos2(self.lanes.right(), y + bottom),
        )
    }

    fn track_at(&self, y: f32, count: usize) -> Option<usize> {
        let at = y - self.lanes.top() + self.scroll_y;
        if at < 0.0 {
            return None;
        }
        let i = self.tops.partition_point(|&top| top <= at).checked_sub(1)?;
        (i < count.min(self.tops.len() - 1)).then_some(i)
    }
}

/// How far in from its folder a track in one has its header.
const FOLDER_INSET: f32 = 10.0;

/// A folder's lane: where the clips of its tracks are, in their colors, as thin bars.
fn folder_overview(
    painter: &egui::Painter,
    geo: &Geometry,
    p: &Project,
    folder: &audio3ditor_types::Track,
    lane: Rect,
) {
    let tempo = p.tempo();
    let tracks: Vec<&audio3ditor_types::Track> = p.folder_tracks(folder.id).collect();
    let rows = tracks.len().max(1) as f32;
    let inner = lane.shrink2(vec2(0.0, 6.0));
    let h = (inner.height() / rows).clamp(2.0, 8.0);
    for (k, t) in tracks.iter().enumerate() {
        let color = theme::track_color(t.color).gamma_multiply(if p.audible(t) { 0.8 } else { 0.3 });
        let y = inner.top() + k as f32 * (inner.height() / rows);
        for c in &t.clips {
            let r = Rect::from_min_max(
                pos2(geo.x(c.start), y),
                pos2(geo.x(c.end(&tempo)).max(geo.x(c.start) + 2.0), y + h),
            );
            if r.intersects(geo.lanes) {
                painter.rect_filled(r, CornerRadius::same(theme::ROUND_MARK), color);
            }
        }
    }
}

fn clip_rect(geo: &Geometry, lane: Rect, start: f64, end: f64) -> Rect {
    Rect::from_min_max(
        pos2(geo.x(start), lane.top() + 2.0),
        pos2(geo.x(end).max(geo.x(start) + 3.0), lane.bottom() - 2.0),
    )
}

fn hit(app: &App, geo: &Geometry, pos: Pos2) -> Option<(Id, Zone)> {
    let p = &app.session.project;
    let i = geo.track_at(pos.y, p.tracks.len())?;
    if p.tracks[i].frozen.is_some() {
        return None;
    }
    let lane = geo.lane(i);
    p.tracks[i].clips.iter().rev().find_map(|c| {
        let r = clip_rect(geo, lane, c.start, c.end(&p.tempo()));
        if !r.contains(pos) {
            return None;
        }
        let edges = r.width() > EDGE * 3.0;
        let zone = if edges && pos.x < r.left() + EDGE {
            Zone::Left
        } else if edges && pos.x > r.right() - EDGE && pos.y < r.top() + CLIP_HEADER {
            Zone::Loop
        } else if edges && pos.x > r.right() - EDGE {
            Zone::Right
        } else {
            Zone::Body
        };
        Some((c.id, zone))
    })
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let full = ui.available_rect_before_wrap();
    ui.allocate_rect(full, Sense::hover());
    let geo = Geometry {
        ruler: Rect::from_min_max(
            pos2(full.left() + HEADER_W, full.top()),
            pos2(full.right(), full.top() + RULER_H),
        ),
        headers: Rect::from_min_max(
            pos2(full.left(), full.top() + RULER_H),
            pos2(full.left() + HEADER_W, full.bottom()),
        ),
        lanes: Rect::from_min_max(pos2(full.left() + HEADER_W, full.top() + RULER_H), full.max),
        ppb: app.view.px_per_beat,
        scroll_beats: app.view.scroll_beats,
        scroll_y: app.view.scroll_y,
        track_h: app.view.track_height,
        tops: Vec::new(),
        automation: Vec::new(),
        takes: Vec::new(),
    };
    let (tops, automation, take_lanes) = track_tops(app);
    let geo = Geometry {
        tops,
        automation,
        takes: take_lanes,
        ..geo
    };

    scroll_and_zoom(app, ui, &geo, full);
    lane_input(app, ui, &geo);
    automation::input(app, ui, &geo);
    takes::input(app, ui, &geo);
    ruler_input(app, ui, &geo);

    let (tops, automation, take_lanes) = track_tops(app);
    let geo = Geometry {
        ppb: app.view.px_per_beat,
        scroll_beats: app.view.scroll_beats,
        scroll_y: app.view.scroll_y,
        tops,
        automation,
        takes: take_lanes,
        ..geo
    };
    draw_lanes(app, ui, &geo);
    takes::draw(app, ui, &geo);
    automation::draw(app, ui, &geo);
    draw_marker_lines(app, ui, &geo);
    draw_ruler(app, ui, &geo);
    headers(app, ui, &geo);
    takes::headers(app, ui, &geo);
    automation::headers(app, ui, &geo);
    corner(
        app,
        ui,
        Rect::from_min_max(full.min, pos2(full.left() + HEADER_W, full.top() + RULER_H)),
    );
    draw_marquee(app, ui, &geo);
    draw_snap_guide(app, ui, &geo);
    draw_playhead(app, ui, &geo);
    follow(app, &geo);
}

fn scroll_and_zoom(app: &mut App, ui: &Ui, geo: &Geometry, full: Rect) {
    let (scroll, zoom, pointer) =
        ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
    let Some(pointer) = pointer else { return };
    if !full.contains(pointer) || ui.ctx().is_being_dragged(egui::Id::new("lanes")) {
        return;
    }
    if zoom != 1.0 {
        let anchor = geo.beat(pointer.x.max(geo.lanes.left()));
        app.view.px_per_beat = (app.view.px_per_beat * zoom).clamp(4.0, 240.0);
        app.view.scroll_beats = (anchor
            - (pointer.x.max(geo.lanes.left()) - geo.lanes.left()) as f64 / app.view.px_per_beat as f64)
            .max(0.0);
    }
    if scroll.x != 0.0 {
        app.view.scroll_beats =
            (app.view.scroll_beats - scroll.x as f64 / app.view.px_per_beat as f64).max(0.0);
    }
    if scroll.y != 0.0 {
        let content =
            geo.tops.last().copied().unwrap_or(0.0) + automation::others_height(&app.session.project) + 120.0;
        let max = (content - geo.lanes.height()).max(0.0);
        app.view.scroll_y = (app.view.scroll_y - scroll.y).clamp(0.0, max);
    }
}

fn lane_input(app: &mut App, ui: &mut Ui, geo: &Geometry) {
    let response = ui.interact(geo.lanes, egui::Id::new("lanes"), Sense::click_and_drag());
    let modifiers = ui.input(|i| i.modifiers);
    if response.is_pointer_button_down_on() {
        // The keyboard and the Edit menu work on clips again.
        app.piano.focused = false;
    }

    if let Some(pos) = response.hover_pos() {
        let cursor = match (app.drag, hit(app, geo, pos)) {
            (
                Some(Drag::Clip {
                    mode: ClipDrag::Move { .. },
                    ..
                }),
                _,
            ) => CursorIcon::Grabbing,
            (
                Some(Drag::Clip {
                    mode: ClipDrag::Loop, ..
                }),
                _,
            )
            | (None, Some((_, Zone::Loop))) => CursorIcon::ResizeColumn,
            (Some(Drag::Clip { .. }), _) | (None, Some((_, Zone::Left | Zone::Right))) => {
                CursorIcon::ResizeHorizontal
            }
            (None, Some((_, Zone::Body))) => CursorIcon::Grab,
            _ => CursorIcon::Default,
        };
        ui.ctx().set_cursor_icon(cursor);
    }

    // Shift or ⌘ adds to the selection instead of replacing it.
    let adding = modifiers.shift || modifiers.command;
    if response.drag_started() {
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .unwrap_or(geo.lanes.center());
        app.drag = Some(match hit(app, geo, origin) {
            Some((id, zone)) => {
                // Dragging a selected clip moves the whole selection with it.
                if adding || app.selection.contains(id) {
                    app.selection.add(id);
                } else {
                    app.selection.set(Some(id));
                }
                if let Some((t, _)) = app.session.project.find_clip(id) {
                    app.selected_track = Some(app.session.project.tracks[t].id);
                }
                let start = app.session.project.clip(id).map_or(0.0, |c| c.start);
                app.move_origins = edit::clip_origins(&app.session.project, app.selection.ids());
                let mode = match zone {
                    Zone::Body => ClipDrag::Move {
                        grab: geo.beat(origin.x) - start,
                    },
                    Zone::Left => ClipDrag::TrimStart,
                    Zone::Loop => ClipDrag::Loop,
                    Zone::Right => {
                        let audio = app
                            .session
                            .project
                            .clip(id)
                            .is_some_and(|c| matches!(c.kind, ClipKind::Audio(_)));
                        if audio && ui.input(|i| i.modifiers.alt) {
                            ClipDrag::Stretch
                        } else {
                            ClipDrag::TrimEnd
                        }
                    }
                };
                Drag::Clip { id, mode }
            }
            None => {
                let before = if adding {
                    app.selection.ids().to_vec()
                } else {
                    Vec::new()
                };
                app.marquee = Some((before, Rect::from_two_pos(origin, origin)));
                Drag::Marquee
            }
        });
    }
    if response.dragged() {
        if let (Some(drag), Some(pos)) = (app.drag, response.interact_pointer_pos()) {
            let beat = geo.beat(pos.x);
            match drag {
                Drag::Clip {
                    id,
                    mode: ClipDrag::Move { grab },
                } => {
                    // Every frame places the clips from where the drag began, so a clip held
                    // back by a track of the wrong kind doesn't drift from the rest.
                    if let Some(grabbed) = app.move_origins.iter().find(|o| o.id == id).copied() {
                        // Where each moving clip's edges would be, to snap any of them.
                        let raw = beat - grab - grabbed.start;
                        let tempo = app.session.project.tempo();
                        let mut edges = vec![grabbed.start + raw];
                        let mut moving = Vec::new();
                        for o in &app.move_origins {
                            moving.push(o.id);
                            if let Some(c) = app.session.project.clip(o.id) {
                                let len = c.length_beats(&tempo);
                                edges.extend([o.start + raw, o.start + raw + len]);
                            }
                        }
                        let start =
                            (beat - grab + app.snap_drag(&edges, &moving, modifiers, geo.ppb)).max(0.0);
                        let p = &app.session.project;
                        let to = geo.track_at(pos.y, p.tracks.len()).unwrap_or(grabbed.track);
                        let by = start - grabbed.start;
                        let origins = std::mem::take(&mut app.move_origins);
                        edit::place_clips(
                            &mut app.session.project,
                            &origins,
                            by,
                            to as isize - grabbed.track as isize,
                        );
                        app.move_origins = origins;
                        let p = &app.session.project;
                        app.selected_track = p.find_clip(id).map(|(t, _)| p.tracks[t].id);
                    }
                }
                Drag::Clip {
                    id,
                    mode: ClipDrag::TrimStart,
                } => {
                    let at = beat + app.snap_drag(&[beat], &[id], modifiers, geo.ppb);
                    edit::trim_start(&mut app.session.project, id, at);
                }
                Drag::Clip {
                    id,
                    mode: ClipDrag::TrimEnd,
                } => {
                    let at = beat + app.snap_drag(&[beat], &[id], modifiers, geo.ppb);
                    edit::trim_end(&mut app.session.project, id, at);
                }
                Drag::Clip {
                    id,
                    mode: ClipDrag::Stretch,
                } => {
                    // ⌥ picks the stretch here, so it snaps all the same.
                    let snapping = egui::Modifiers {
                        alt: false,
                        ..modifiers
                    };
                    let at = beat + app.snap_drag(&[beat], &[id], snapping, geo.ppb);
                    edit::stretch_end(&mut app.session.project, id, at);
                }
                Drag::Clip {
                    id,
                    mode: ClipDrag::Loop,
                } => {
                    let at = beat + app.snap_drag(&[beat], &[id], modifiers, geo.ppb);
                    edit::loop_to(&mut app.session.project, id, at);
                }
                Drag::Seek => app.seek_beats(beat.max(0.0)),
                Drag::Marquee => {
                    let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
                    let rect = Rect::from_two_pos(origin, pos);
                    let hits = clips_in(app, geo, rect);
                    if let Some((before, r)) = &mut app.marquee {
                        *r = rect;
                        let before = before.clone();
                        app.selection.set_all(before.into_iter().chain(hits));
                    }
                }
                Drag::Loop { .. } | Drag::Marker { .. } | Drag::Tempo { .. } => {}
            }
        }
    }
    if response.drag_stopped() {
        app.drag = None;
        app.marquee = None;
        app.move_origins.clear();
        app.snap_guide = None;
    }

    if response.clicked() || response.secondary_clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            match hit(app, geo, pos) {
                Some((id, _)) => {
                    if response.secondary_clicked() {
                        // Keep the selection, so the menu acts on all of it.
                        if app.selection.contains(id) {
                            app.selection.add(id);
                        } else {
                            app.selection.set(Some(id));
                        }
                    } else if adding {
                        app.selection.toggle(id);
                    } else {
                        app.selection.set(Some(id));
                    }
                    let p = &app.session.project;
                    app.selected_track = p.find_clip(id).map(|(t, _)| p.tracks[t].id);
                    app.piano.selected.clear();
                }
                None => {
                    if !adding {
                        app.selection.clear();
                    }
                    let p = &app.session.project;
                    if let Some(i) = geo.track_at(pos.y, p.tracks.len()) {
                        app.selected_track = Some(p.tracks[i].id);
                    }
                    if response.clicked() {
                        let beat = app.snap_round(geo.beat(pos.x), modifiers).max(0.0);
                        app.seek_beats(beat);
                    }
                }
            }
        }
    }

    if response.double_clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            match hit(app, geo, pos) {
                Some(_) => {
                    app.show_bottom = true;
                    app.bottom = BottomTab::Editor;
                }
                None => {
                    let p = &app.session.project;
                    if let Some(i) = geo.track_at(pos.y, p.tracks.len()) {
                        if p.tracks[i].kind == TrackKind::Instrument && p.tracks[i].frozen.is_none() {
                            let here = p.bar_at(geo.beat(pos.x));
                            let (start, bar) = (here.start, here.beats as f64);
                            let track = p.tracks[i].id;
                            let clip =
                                edit::add_midi_clip(&mut app.session.project, track, start, bar, Vec::new());
                            app.selection.set(clip);
                            app.show_bottom = true;
                            app.bottom = BottomTab::Editor;
                        }
                    }
                }
            }
        }
    }

    response.context_menu(|ui| clip_menu(app, ui));
}

/// The clips whose visible rectangles touch `rect` on screen. Clips scrolled out of the lanes are
/// never picked, even when the marquee reaches past them over the headers or the ruler.
fn clips_in(app: &App, geo: &Geometry, rect: Rect) -> Vec<Id> {
    let rect = rect.intersect(geo.lanes);
    if rect.is_negative() {
        return Vec::new();
    }
    let p = &app.session.project;
    let mut ids = Vec::new();
    for (i, track) in p
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.frozen.is_none() && !p.hidden(t))
    {
        let lane = geo.lane(i);
        for clip in &track.clips {
            if clip_rect(geo, lane, clip.start, clip.end(&p.tempo())).intersects(rect) {
                ids.push(clip.id);
            }
        }
    }
    ids
}

fn clip_menu(app: &mut App, ui: &mut Ui) {
    let Some(id) = app.selection.primary() else {
        if ui.button(tr("New Audio Track")).clicked() {
            app.add_track(TrackKind::Audio);
            ui.close_menu();
        }
        if ui.button(tr("New Instrument Track")).clicked() {
            app.add_track(TrackKind::Instrument);
            ui.close_menu();
        }
        return;
    };
    let audio: Vec<Id> = app
        .selection
        .ids()
        .iter()
        .copied()
        .filter(|&c| {
            matches!(
                app.session.project.clip(c).map(|c| &c.kind),
                Some(ClipKind::Audio(_))
            )
        })
        .collect();
    let count = app.selection.len();
    if count > 1 {
        ui.label(
            RichText::new(trf!("{count} clips selected", count = count))
                .small()
                .color(theme::TEXT_DIM),
        );
    }
    if ui.button(tr("Edit")).clicked() {
        app.show_bottom = true;
        app.bottom = BottomTab::Editor;
        ui.close_menu();
    }
    if ui.button(tr("Split at Playhead")).clicked() {
        app.split_at_playhead();
        ui.close_menu();
    }
    if ui.button(tr("Duplicate")).clicked() {
        app.duplicate_selection();
        ui.close_menu();
    }
    let looped = app.session.project.clip(id).is_some_and(|c| c.repeat() > 1.0);
    if looped
        && ui
            .button(tr("Unroll Loop"))
            .on_hover_text(tr("Turn each time the clip repeats into a clip of its own"))
            .clicked()
    {
        let mut pieces = Vec::new();
        for c in app.selection.ids().to_vec() {
            pieces.extend(edit::unroll(&mut app.session.project, c));
        }
        app.selection.set_all(pieces);
        ui.close_menu();
    }
    if ui
        .button(tr("Bounce in Place"))
        .on_hover_text(tr(
            "Render the clips with their track's instrument and effects onto a new audio track",
        ))
        .clicked()
    {
        app.bounce_selection();
        ui.close_menu();
    }
    if ui.button(tr("Export Clip…")).clicked() {
        crate::export::open(app, crate::export::What::Clip(id));
        ui.close_menu();
    }
    if !audio.contains(&id) && ui.button(tr("Export Clip as MIDI…")).clicked() {
        ui.close_menu();
        app.export_midi_dialog(MidiScope::Clip(id));
    }
    if !audio.is_empty() {
        ui.separator();
        if ui.button(tr("Normalize")).clicked() {
            for &c in &audio {
                edit::normalize_clip(&mut app.session.project, c);
            }
            ui.close_menu();
        }
        if ui.button(tr("Reverse")).clicked() {
            for &c in &audio {
                edit::reverse_clip(&mut app.session.project, c);
            }
            ui.close_menu();
        }
    }
    ui.separator();
    if ui.button(tr("Delete")).clicked() {
        app.delete_selection();
        ui.close_menu();
    }
}

fn ruler_input(app: &mut App, ui: &mut Ui, geo: &Geometry) {
    let response = ui.interact(geo.ruler, egui::Id::new("ruler"), Sense::click_and_drag());
    let modifiers = ui.input(|i| i.modifiers);
    let markers = marker_rects(ui, geo, &app.session.project);
    let marker_at = |p: Pos2| markers.iter().find(|(_, r)| r.contains(p)).map(|(id, _)| *id);
    let tempos = tempo_rects(ui, geo, &app.session.project);
    let tempo_at = |p: Pos2| tempos.iter().rev().find(|t| t.2.contains(p)).map(|t| (t.0, t.1));
    if let Some(pos) = response.hover_pos() {
        ui.ctx().set_cursor_icon(
            if matches!(app.drag, Some(Drag::Marker { .. } | Drag::Tempo { .. })) {
                CursorIcon::Grabbing
            } else if modifiers.shift {
                CursorIcon::ResizeHorizontal
            } else if marker_at(pos).is_some() || tempo_at(pos).is_some_and(|t| t.0.is_some()) {
                CursorIcon::Grab
            } else {
                CursorIcon::PointingHand
            },
        );
    }
    if response.secondary_clicked() {
        let pos = response.interact_pointer_pos().unwrap_or_default();
        let beat = app.snap_round(geo.beat(pos.x).max(0.0), modifiers);
        app.ruler_menu = Some((beat, marker_at(pos), tempo_at(pos).map(|t| t.1)));
    }
    response.context_menu(|ui| ruler_menu(app, ui));
    let Some(pos) = response.interact_pointer_pos() else {
        return;
    };
    let beat = geo.beat(pos.x).max(0.0);
    if response.drag_started() || response.clicked() {
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
        let marker = marker_at(origin).filter(|_| !modifiers.shift);
        let tempo = tempo_at(origin).filter(|_| !modifiers.shift);
        app.drag = Some(if let Some((Some(index), at)) = tempo {
            Drag::Tempo {
                index,
                grab: geo.beat(origin.x) - at,
            }
        } else if let Some((None, _)) = tempo {
            Drag::Seek
        } else if let Some(id) = marker {
            let at = app.session.project.markers.iter().find(|m| m.id == id);
            Drag::Marker {
                id,
                grab: geo.beat(origin.x) - at.map_or(0.0, |m| m.beat),
            }
        } else if modifiers.shift {
            Drag::Loop {
                anchor: app.snap_round(geo.beat(origin.x).max(0.0), modifiers),
            }
        } else {
            Drag::Seek
        });
    }
    match app.drag {
        Some(Drag::Marker { id, .. }) if response.clicked() => {
            if let Some(m) = app.session.project.markers.iter().find(|m| m.id == id) {
                app.seek_beats(m.beat);
            }
        }
        Some(Drag::Tempo { index, .. }) if response.clicked() => {
            if let Some(c) = app.session.project.tempo_changes.get(index) {
                app.seek_beats(c.beat);
            }
        }
        Some(Drag::Tempo { index, grab }) if response.dragged() => {
            let b = app.snap_round(beat - grab, modifiers);
            edit::move_tempo_change(&mut app.session.project, index, b);
        }
        Some(Drag::Marker { id, grab }) if response.dragged() => {
            let b = app.snap_round(beat - grab, modifiers);
            edit::move_marker(&mut app.session.project, id, b);
        }
        Some(Drag::Seek) if response.is_pointer_button_down_on() || response.clicked() => {
            app.seek_beats(beat)
        }
        Some(Drag::Loop { anchor }) if response.dragged() => {
            let b = app.snap_round(beat, modifiers);
            let l = &mut app.session.project.looping;
            if (b - anchor).abs() > 1e-6 {
                l.start = anchor.min(b);
                l.end = anchor.max(b);
                l.enabled = true;
            }
        }
        _ => {}
    }
    if response.drag_stopped() || response.clicked() {
        app.drag = None;
    }
}

/// The gain of a fade drawn over `width` pixels from `left`, rising when `rising`, falling otherwise.
pub(crate) fn fade_line(content: Rect, left: f32, width: f32, curve: FadeCurve, rising: bool) -> Vec<Pos2> {
    let steps = (width / 3.0).clamp(1.0, 48.0) as usize;
    (0..=steps)
        .map(|k| {
            let t = k as f64 / steps as f64;
            let gain = curve.gain(if rising { t } else { 1.0 - t }) as f32;
            pos2(
                left + width * t as f32,
                content.bottom() - content.height() * gain,
            )
        })
        .collect()
}

fn ruler_menu(app: &mut App, ui: &mut Ui) {
    let Some((beat, marker, tempo)) = app.ruler_menu else {
        return;
    };
    let p = &mut app.session.project;
    if let Some(at) = tempo {
        ui.horizontal(|ui| {
            ui.label(if at <= 0.0 {
                tr("Starting tempo")
            } else {
                tr("Tempo")
            });
            let mut bpm = p.bpm_at(at);
            if ui
                .add(
                    egui::DragValue::new(&mut bpm)
                        .range(MIN_BPM..=MAX_BPM)
                        .speed(0.2)
                        .fixed_decimals(1)
                        .suffix(" BPM"),
                )
                .changed()
            {
                p.set_tempo(at, bpm);
            }
        });
        if at > 0.0 && ui.button(tr("Delete Tempo Change")).clicked() {
            edit::delete_tempo_change(p, at);
            ui.close_menu();
        }
        ui.separator();
    }
    if let Some(m) = marker.and_then(|id| p.markers.iter_mut().find(|m| m.id == id)) {
        let id = m.id;
        ui.add(egui::TextEdit::singleline(&mut m.name).desired_width(150.0));
        if ui.button(tr("Loop to Next Marker")).clicked() {
            edit::loop_marker(p, id);
            ui.close_menu();
        }
        if ui.button(tr("Delete Marker")).clicked() {
            edit::delete_marker(p, id);
            ui.close_menu();
        }
        ui.separator();
    }
    if ui.button(tr("Add Marker Here")).clicked() {
        edit::add_marker(p, beat);
        ui.close_menu();
    }
    // The time signature from the bar the menu was opened in.
    let bar = p.bar_at(beat);
    let changed_here = p.meter_changes.iter().any(|c| c.bar == bar.index);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(trf!("Bar {bar}: beats a bar", bar = bar.index + 1));
        let mut n = bar.beats;
        if ui
            .add(
                egui::DragValue::new(&mut n)
                    .range(1..=MAX_BEATS_PER_BAR)
                    .suffix("/4"),
            )
            .on_hover_text(tr("Changes the time signature from this bar on"))
            .changed()
        {
            p.set_meter(bar.index, n);
        }
    });
    if changed_here && ui.button(tr("Delete Time Signature Change")).clicked() {
        p.delete_meter(bar.index);
        ui.close_menu();
    }
    if tempo.is_none() && beat > 0.0 && ui.button(tr("Add Tempo Change Here")).clicked() {
        let bpm = p.bpm_at(beat);
        p.set_tempo(beat, bpm);
        ui.close_menu();
    }
}

/// The tempo's flags in the ruler: the starting tempo's (`None`) at beat 0, then each change's
/// by its index, with their beats.
fn tempo_rects(ui: &Ui, geo: &Geometry, project: &Project) -> Vec<(Option<usize>, f64, Rect)> {
    let top = geo.ruler.top() + TEMPO_TOP;
    std::iter::once((None, 0.0, project.bpm))
        .chain(
            project
                .tempo_changes
                .iter()
                .enumerate()
                .map(|(i, c)| (Some(i), c.beat, c.bpm)),
        )
        .map(|(index, beat, bpm)| {
            let w = ui.fonts(|f| {
                f.layout_no_wrap(tempo_label(bpm), theme::font(theme::SIZE_SMALL), Color32::WHITE)
                    .size()
                    .x
            });
            let r = Rect::from_min_size(pos2(geo.x(beat), top), vec2(w + 6.0, TEMPO_H));
            (index, beat, r)
        })
        .collect()
}

fn tempo_label(bpm: f64) -> String {
    if (bpm - bpm.round()).abs() < 0.05 {
        format!("♩{bpm:.0}")
    } else {
        format!("♩{bpm:.1}")
    }
}

/// Each marker's flag in the ruler: a label starting at its position.
fn marker_rects(ui: &Ui, geo: &Geometry, project: &Project) -> Vec<(Id, Rect)> {
    let top = geo.ruler.top() + MARKER_TOP;
    project
        .markers
        .iter()
        .map(|m| {
            let x = geo.x(m.beat);
            let w = ui.fonts(|f| {
                f.layout_no_wrap(m.name.clone(), theme::font(theme::SIZE_LABEL), theme::BG)
                    .size()
                    .x
            });
            (m.id, Rect::from_min_size(pos2(x, top), vec2(w + 8.0, MARKER_H)))
        })
        .collect()
}

fn draw_marker_lines(app: &App, ui: &Ui, geo: &Geometry) {
    let painter = ui.painter_at(geo.lanes);
    for m in &app.session.project.markers {
        let x = geo.x(m.beat);
        painter.line_segment(
            [pos2(x, geo.lanes.top()), pos2(x, geo.lanes.bottom())],
            Stroke::new(1.0_f32, theme::MARKER.gamma_multiply(0.35)),
        );
    }
}

/// The spacing of labelled bars, so labels never crowd.
fn bar_step(ppb: f32, bpb: f64) -> f64 {
    let bar_px = ppb as f64 * bpb;
    let mut step = 1.0;
    while bar_px * step < 56.0 {
        step *= 2.0;
    }
    step
}

fn draw_grid(painter: &egui::Painter, geo: &Geometry, rect: Rect, project: &Project) {
    let first = geo.beat(rect.left()).floor().max(0.0);
    let last = geo.beat(rect.right()).ceil();
    let bpb = project.beats_per_bar_at(first) as f64;
    let sub = if geo.ppb > 90.0 {
        0.25
    } else if geo.ppb > 14.0 {
        1.0
    } else {
        bpb
    };
    let step = bar_step(geo.ppb, bpb);
    let mut b = first;
    while b <= last {
        let x = geo.x(b);
        let bar = project.bar_at(b);
        let is_bar = (bar.start - b).abs() < 1e-9;
        let is_major = is_bar && (bar.index as f64 / step).fract().abs() < 1e-9;
        let color = if is_major {
            theme::GRID_BAR
        } else if is_bar || (b.fract().abs() < 1e-9) {
            theme::GRID_BEAT
        } else {
            theme::GRID_SUB
        };
        if is_bar || sub < bpb {
            painter.line_segment(
                [pos2(x, rect.top()), pos2(x, rect.bottom())],
                Stroke::new(1.0_f32, color),
            );
        }
        // Zoomed out, a line a bar: from bar line to bar line, however long the bars are.
        b = if sub >= bpb { bar.end() } else { b + sub };
    }
}

fn draw_lanes(app: &mut App, ui: &Ui, geo: &Geometry) {
    let painter = ui.painter_at(geo.lanes);
    let p = &app.session.project;
    let tempo = p.tempo();
    for (i, track) in p.tracks.iter().enumerate() {
        let lane = geo.lane(i);
        if lane.height() <= 0.0 {
            continue;
        }
        let fill = if Some(track.id) == app.selected_track {
            theme::LANE_SELECTED
        } else if i % 2 == 0 {
            theme::LANE
        } else {
            theme::LANE_ALT
        };
        painter.rect_filled(lane, CornerRadius::ZERO, fill);
    }
    draw_grid(&painter, geo, geo.lanes, p);
    for i in 0..=p.tracks.len() {
        let y = geo.lane(i).top();
        painter.line_segment(
            [pos2(geo.lanes.left(), y), pos2(geo.lanes.right(), y)],
            Stroke::new(1.0_f32, theme::BG),
        );
    }
    if p.looping.enabled {
        let r = Rect::from_min_max(
            pos2(geo.x(p.looping.start), geo.lanes.top()),
            pos2(geo.x(p.looping.end), geo.lanes.bottom()),
        );
        painter.rect_filled(r, CornerRadius::ZERO, theme::LOOP.gamma_multiply(0.05));
    }

    for (i, track) in p.tracks.iter().enumerate() {
        let lane = geo.lane(i);
        if lane.height() <= 0.0 || !lane.intersects(geo.lanes) {
            continue;
        }
        let color = theme::track_color(track.color);
        if track.kind == TrackKind::Folder {
            folder_overview(&painter, geo, p, track, lane);
            continue;
        }
        let dim = !p.audible(track) || track.frozen.is_some();
        if let Some(f) = &track.frozen {
            let end = audio3ditor_core::bounce::frozen_end(p, f);
            let r = Rect::from_min_max(
                pos2(geo.x(f.start), lane.top() + 1.0),
                pos2(geo.x(end), lane.bottom() - 1.0),
            );
            painter.rect_filled(
                r,
                CornerRadius::same(theme::ROUND),
                theme::ACCENT.gamma_multiply(0.12),
            );
            painter.text(
                pos2(r.left().max(geo.lanes.left()) + 5.0, r.bottom() - 9.0),
                Align2::LEFT_CENTER,
                tr("❄ Frozen"),
                theme::font(theme::SIZE_SMALL),
                theme::ACCENT,
            );
        }
        for (index, clip) in track.clips.iter().enumerate() {
            let r = clip_rect(geo, lane, clip.start, clip.end(&tempo));
            if !r.intersects(geo.lanes) {
                continue;
            }
            let selected = app.selection.contains(clip.id);
            let mut body = theme::clip_fill(track.color, selected);
            if dim {
                body = body.gamma_multiply(0.5);
            }
            painter.rect_filled(r, CornerRadius::same(theme::ROUND), body);
            let head = Rect::from_min_max(r.min, pos2(r.right(), (r.top() + CLIP_HEADER).min(r.bottom())));
            painter.rect_filled(
                head,
                CornerRadius {
                    nw: 3,
                    ne: 3,
                    sw: 0,
                    se: 0,
                },
                color.gamma_multiply(if dim { 0.4 } else { 0.85 }),
            );
            // The name, shortened to end before the loop handle, or left out where there's no room.
            let room = r.width() - 5.0 - EDGE;
            if let Some(label) = fit_label(ui, &clip_label(p, clip), theme::SIZE_LABEL, room) {
                painter.with_clip_rect(head.intersect(geo.lanes)).text(
                    pos2(r.left() + 5.0, head.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    theme::font(theme::SIZE_LABEL),
                    Color32::from_black_alpha(220),
                );
            }
            let content = Rect::from_min_max(pos2(r.left(), head.bottom()), r.max).shrink2(vec2(0.0, 2.0));
            let content_painter = painter.with_clip_rect(content.intersect(geo.lanes));
            let ink = if dim { color.gamma_multiply(0.5) } else { color };
            // Each time the clip plays its content: the beats it starts and ends on.
            let times: Vec<(f64, f64)> = {
                let repeat = clip.repeat();
                let mut times = Vec::new();
                let mut time = 0.0;
                while time < repeat {
                    let from = clip.end_after(&tempo, time);
                    let to = clip.end_after(&tempo, (time + 1.0).min(repeat));
                    if geo.x(from) > geo.lanes.right() {
                        break;
                    }
                    if geo.x(to) >= geo.lanes.left() {
                        times.push((from, to));
                    }
                    time += 1.0;
                }
                times
            };
            let full_px = (geo.x(clip.content_end(&tempo)) - geo.x(clip.start)).max(1.0);
            match &clip.kind {
                ClipKind::Audio(a) => {
                    // Seconds across the content's width; a tempo change inside it evens out.
                    let secs_per_px = a.length / full_px as f64;
                    // Fades are in seconds on the timeline, which a stretch makes longer or shorter.
                    let fade_per_px = a.duration(p.bpm_at(clip.start)) / full_px as f64;
                    let (cross_in, cross_out) = audio3ditor_dsp::crossfades(p, track, index);
                    let fade = Stroke::new(1.0_f32, theme::TEXT.gamma_multiply(0.7));
                    for (n, &(from, to)) in times.iter().enumerate() {
                        let (left, right) = (geo.x(from), geo.x(to));
                        let part =
                            Rect::from_min_max(pos2(left, content.top()), pos2(right, content.bottom()));
                        let part_painter = content_painter.with_clip_rect(part.intersect(geo.lanes));
                        if let Some(source) = p.sources.get(&a.source) {
                            let peaks = app.peaks.get(source.id, &source.data);
                            waveform::draw(
                                &part_painter,
                                peaks,
                                part,
                                geo.lanes,
                                a.offset,
                                secs_per_px,
                                db_to_gain(a.gain_db),
                                ink,
                            );
                        }
                        if !a.envelope.is_empty() {
                            let line = envelope_line(a, part, left, secs_per_px);
                            part_painter.add(egui::Shape::line(
                                line,
                                Stroke::new(1.5_f32, theme::TEXT.gamma_multiply(0.85)),
                            ));
                        }
                        let first = left <= r.left() + 0.5;
                        let last = n + 1 == times.len() && right >= r.right() - 0.5;
                        let fade_in = if first { a.fade_in.max(cross_in) } else { a.fade_in };
                        if fade_in > 0.0 {
                            let w = (fade_in / fade_per_px) as f32;
                            let line = fade_line(content, left, w, a.fade_curve, true);
                            part_painter.add(egui::Shape::line(line, fade));
                        }
                        let fade_out = if last {
                            a.fade_out.max(cross_out)
                        } else {
                            a.fade_out
                        };
                        if fade_out > 0.0 {
                            let w = (fade_out / fade_per_px) as f32;
                            let line = fade_line(content, right - w, w, a.fade_curve, false);
                            part_painter.add(egui::Shape::line(line, fade));
                        }
                    }
                }
                ClipKind::Midi(m) => {
                    let (lo, hi) = m
                        .notes
                        .iter()
                        .fold((127u8, 0u8), |(lo, hi), n| (lo.min(n.pitch), hi.max(n.pitch)));
                    let (lo, hi) = if lo > hi {
                        (60, 72)
                    } else {
                        (lo.saturating_sub(2), hi.saturating_add(2))
                    };
                    let rows = (hi - lo) as f32 + 1.0;
                    let row_h = (content.height() / rows).clamp(1.5, 8.0);
                    for &(from, to) in &times {
                        let cut = (to - from).min(m.length);
                        for n in &m.notes {
                            if n.start >= cut {
                                continue;
                            }
                            let y =
                                content.bottom() - ((n.pitch - lo) as f32 + 1.0) * content.height() / rows;
                            let x0 = geo.x(from + n.start);
                            let x1 = geo.x(from + n.end().min(cut));
                            let nr = Rect::from_min_size(pos2(x0, y), vec2((x1 - x0).max(2.0), row_h));
                            content_painter.rect_filled(nr, CornerRadius::same(theme::ROUND_MARK), ink);
                        }
                    }
                }
            }
            // Where each time through the content starts again, and the loop handle.
            for left in times
                .iter()
                .map(|&(from, _)| geo.x(from))
                .filter(|&x| x > r.left() + 0.5)
            {
                painter.line_segment(
                    [pos2(left, content.top()), pos2(left, content.bottom())],
                    Stroke::new(1.0_f32, Color32::from_black_alpha(140)),
                );
            }
            if r.width() > EDGE * 3.0 {
                let tip = pos2(r.right() - 2.0, head.top() + 2.0);
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        tip,
                        tip + vec2(0.0, CLIP_HEADER - 5.0),
                        tip - vec2(CLIP_HEADER - 7.0, 0.0),
                    ],
                    Color32::from_black_alpha(if clip.repeat() > 1.0 { 200 } else { 90 }),
                    Stroke::NONE,
                ));
            }
            let outline = if selected {
                Stroke::new(1.5_f32, theme::TEXT)
            } else {
                Stroke::new(1.0_f32, color.gamma_multiply(0.6))
            };
            painter.rect_stroke(r, CornerRadius::same(theme::ROUND), outline, StrokeKind::Inside);
        }
    }

    for (track, start, length) in app
        .recording_span()
        .into_iter()
        .flat_map(|(tracks, start, length)| tracks.into_iter().map(move |t| (t, start, length)))
    {
        if let Some(i) = p.tracks.iter().position(|t| t.id == track) {
            let r = clip_rect(geo, geo.lane(i), start, start + length);
            painter.rect_filled(
                r,
                CornerRadius::same(theme::ROUND),
                theme::RECORD.gamma_multiply(0.35),
            );
            painter.rect_stroke(
                r,
                CornerRadius::same(theme::ROUND),
                Stroke::new(1.0_f32, theme::RECORD),
                StrokeKind::Inside,
            );
            painter.text(
                r.left_top() + vec2(5.0, 8.0),
                Align2::LEFT_CENTER,
                tr("● Recording"),
                theme::font(theme::SIZE_LABEL),
                theme::TEXT,
            );
        }
    }

    if p.tracks.is_empty() {
        painter.text(
            geo.lanes.center(),
            Align2::CENTER_CENTER,
            tr("Add a track with ⌘T (audio) or ⇧⌘T (instrument), or drop audio and MIDI files here"),
            theme::font(theme::SIZE_NOTICE),
            theme::TEXT_DIM,
        );
    }
}

fn draw_ruler(app: &App, ui: &Ui, geo: &Geometry) {
    let painter = ui.painter_at(geo.ruler);
    painter.rect_filled(geo.ruler, CornerRadius::ZERO, theme::PANEL);
    let p = &app.session.project;
    let l = p.looping;
    if l.end > l.start {
        let r = Rect::from_min_max(
            pos2(geo.x(l.start), geo.ruler.top() + 2.0),
            pos2(geo.x(l.end), geo.ruler.top() + 10.0),
        );
        painter.rect_filled(
            r,
            CornerRadius::same(theme::ROUND_SMALL),
            if l.enabled {
                theme::LOOP
            } else {
                theme::LOOP.gamma_multiply(0.25)
            },
        );
    }
    let markers = &p.markers;
    for (m, (_, r)) in markers.iter().zip(marker_rects(ui, geo, p)) {
        painter.rect_filled(r, CornerRadius::same(theme::ROUND_SMALL), theme::MARKER);
        painter.text(
            pos2(r.left() + 4.0, r.center().y),
            Align2::LEFT_CENTER,
            &m.name,
            theme::font(theme::SIZE_LABEL),
            theme::BG,
        );
        painter.line_segment(
            [pos2(r.left(), r.bottom()), pos2(r.left(), geo.ruler.bottom())],
            Stroke::new(1.0_f32, theme::MARKER),
        );
    }
    let tempos = std::iter::once(p.bpm).chain(p.tempo_changes.iter().map(|c| c.bpm));
    for (bpm, (index, _, r)) in tempos.zip(tempo_rects(ui, geo, p)) {
        let tint = theme::ACCENT.gamma_multiply(if index.is_some() { 1.0 } else { 0.6 });
        painter.rect_filled(
            r,
            CornerRadius::same(theme::ROUND_SMALL),
            tint.gamma_multiply(0.25),
        );
        painter.line_segment(
            [pos2(r.left(), r.top()), pos2(r.left(), r.bottom())],
            Stroke::new(1.5_f32, tint),
        );
        painter.text(
            pos2(r.left() + 3.0, r.center().y),
            Align2::LEFT_CENTER,
            tempo_label(bpm),
            theme::font(theme::SIZE_SMALL),
            theme::TEXT,
        );
    }
    let left = geo.beat(geo.ruler.left()).max(0.0);
    let step = bar_step(geo.ppb, p.beats_per_bar_at(left) as f64) as u32;
    let first = p.bar_at(left).index / step * step;
    let last = p.bar_at(geo.beat(geo.ruler.right()).max(0.0)).index + 1;
    let mut index = first;
    while index <= last {
        let x = geo.x(p.bar(index).start);
        painter.line_segment(
            [pos2(x, geo.ruler.bottom() - 12.0), pos2(x, geo.ruler.bottom())],
            Stroke::new(1.0_f32, theme::TEXT_DIM),
        );
        painter.text(
            pos2(x + 3.0, geo.ruler.bottom() - 8.0),
            Align2::LEFT_CENTER,
            format!("{}", index as u64 + 1),
            theme::font(theme::SIZE_LABEL),
            theme::TEXT_DIM,
        );
        index += step;
    }
    // The time signature at the start and wherever it changes, on the bar numbers' row just after
    // the number, clear of the tempo above.
    let meters =
        std::iter::once((0, p.beats_per_bar)).chain(p.meter_changes.iter().map(|c| (c.bar, c.beats_per_bar)));
    for (bar, n) in meters {
        let x = geo.x(p.bar(bar).start);
        if x < geo.ruler.left() - 60.0 || x > geo.ruler.right() {
            continue;
        }
        let number = ui.fonts(|f| {
            f.layout_no_wrap(
                format!("{}", bar as u64 + 1),
                theme::font(theme::SIZE_LABEL),
                Color32::WHITE,
            )
            .size()
            .x
        });
        painter.text(
            pos2(x + 3.0 + number + 5.0, geo.ruler.bottom() - 8.0),
            Align2::LEFT_CENTER,
            format!("{n}/4"),
            theme::font(theme::SIZE_SMALL),
            if bar > 0 { theme::ACCENT } else { theme::TEXT_DIM },
        );
    }
    painter.line_segment(
        [geo.ruler.left_bottom(), geo.ruler.right_bottom()],
        Stroke::new(1.0_f32, theme::BG),
    );
}

fn draw_marquee(app: &App, ui: &Ui, geo: &Geometry) {
    if let Some((_, rect)) = &app.marquee {
        let painter = ui.painter_at(geo.lanes);
        painter.rect_filled(*rect, CornerRadius::ZERO, theme::ACCENT.gamma_multiply(0.12));
        painter.rect_stroke(
            *rect,
            CornerRadius::ZERO,
            Stroke::new(1.0_f32, theme::ACCENT.gamma_multiply(0.8)),
            StrokeKind::Inside,
        );
    }
}

/// The line where a dragged clip edge has snapped.
fn draw_snap_guide(app: &App, ui: &Ui, geo: &Geometry) {
    let Some(beat) = app.snap_guide.filter(|_| app.drag.is_some()) else {
        return;
    };
    let x = geo.x(beat);
    if x < geo.lanes.left() || x > geo.lanes.right() {
        return;
    }
    ui.painter().line_segment(
        [pos2(x, geo.lanes.top()), pos2(x, geo.lanes.bottom())],
        Stroke::new(1.0_f32, theme::ACCENT),
    );
}

fn draw_playhead(app: &App, ui: &Ui, geo: &Geometry) {
    let x = geo.x(app.position_beats());
    if x < geo.lanes.left() || x > geo.lanes.right() {
        return;
    }
    let painter = ui.painter();
    let color = if app.is_recording() {
        theme::RECORD
    } else {
        theme::PLAYHEAD
    };
    painter.line_segment(
        [pos2(x, geo.ruler.top()), pos2(x, geo.lanes.bottom())],
        Stroke::new(1.5_f32, color),
    );
    let top = geo.ruler.bottom() - 10.0;
    painter.add(egui::Shape::convex_polygon(
        vec![pos2(x - 6.0, top), pos2(x + 6.0, top), pos2(x, top + 10.0)],
        color,
        Stroke::NONE,
    ));
}

fn follow(app: &mut App, geo: &Geometry) {
    if !(app.view.follow && app.is_playing()) || app.drag.is_some() {
        return;
    }
    let x = geo.x(app.position_beats());
    if x > geo.lanes.right() - 30.0 || x < geo.lanes.left() {
        let visible = geo.lanes.width() as f64 / geo.ppb as f64;
        app.view.scroll_beats = (app.position_beats() - visible * 0.1).max(0.0);
    }
}

fn corner(app: &mut App, ui: &mut Ui, rect: Rect) {
    ui.painter().rect_filled(rect, CornerRadius::ZERO, theme::PANEL);
    let (audio, instrument) = (tr("＋ Audio"), tr("＋ Instrument"));
    let (b1, b2) = add_buttons(ui, rect, [audio, instrument]);
    if ui
        .put(b1, egui::Button::new(audio))
        .on_hover_text(tr("New audio track (⌘T)"))
        .clicked()
    {
        app.add_track(TrackKind::Audio);
    }
    if ui
        .put(b2, egui::Button::new(instrument))
        .on_hover_text(tr("New instrument track (⇧⌘T)"))
        .clicked()
    {
        app.add_track(TrackKind::Instrument);
    }
}

/// Where the two new-track buttons go in the corner `rect`: side by side when their words fit,
/// one above the other when they don't, as in Japanese.
fn add_buttons(ui: &Ui, rect: Rect, labels: [&str; 2]) -> (Rect, Rect) {
    const H: f32 = 20.0;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let pad = ui.spacing().button_padding.x * 2.0;
    let [a, b] = labels.map(|text| {
        ui.fonts(|f| {
            f.layout_no_wrap(text.to_owned(), font.clone(), theme::TEXT)
                .size()
                .x
        }) + pad
    });
    let room = rect.width() - 16.0;
    let (a, b) = (a.max(96.0), b.max(96.0));
    if a + 6.0 + b <= room {
        let left = rect.left_top() + vec2(8.0, 4.0);
        (
            Rect::from_min_size(left, vec2(a, H)),
            Rect::from_min_size(left + vec2(a + 6.0, 0.0), vec2(b, H)),
        )
    } else {
        let top = rect.left_top() + vec2(8.0, 4.0);
        let size = vec2(a.max(b).min(room), H);
        (
            Rect::from_min_size(top, size),
            Rect::from_min_size(top + vec2(0.0, H + 4.0), size),
        )
    }
}

fn headers(app: &mut App, ui: &mut Ui, geo: &Geometry) {
    ui.painter()
        .rect_filled(geo.headers, CornerRadius::ZERO, theme::PANEL);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(geo.headers));
    child.set_clip_rect(geo.headers);
    let ui = &mut child;
    let input_count = app.input_channel_count();
    let mut select = None;
    let mut delete = None;
    let mut move_by = None;
    let mut export = None;
    let mut duplicate = None;
    let mut resize = None;
    let usual = app.view.track_height;
    let mut export_midi = None;
    let mut bounce = None;
    let mut freeze = None;
    let mut show_lane = None;
    let mut into_folder = None;
    let mut out_of_folder = None;
    let mut ungroup = None;
    let position = app.position_beats();
    let count = app.session.project.tracks.len();
    let folders: Vec<(Id, String)> = app
        .session
        .project
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Folder)
        .map(|t| (t.id, t.name.clone()))
        .collect();
    for i in 0..count {
        let lane = geo.lane(i);
        // Tracks in a folder sit a step in from it.
        let inset = if app.session.project.tracks[i].parent.is_some() {
            FOLDER_INSET
        } else {
            0.0
        };
        let rect = Rect::from_min_max(
            pos2(geo.headers.left() + inset, lane.top()),
            pos2(geo.headers.right(), lane.bottom()),
        );
        if lane.height() <= 0.0 || !rect.intersects(geo.headers) {
            continue;
        }
        let silent = !app.session.project.audible(&app.session.project.tracks[i]);
        let selected = app.selected_track == Some(app.session.project.tracks[i].id);
        let meter = app
            .track_meters
            .get(&app.session.project.tracks[i].id)
            .copied()
            .unwrap_or_default();
        let track = &mut app.session.project.tracks[i];
        let bg = ui.interact(rect, egui::Id::new(("track-header", track.id)), Sense::click());
        if bg.clicked() || bg.secondary_clicked() {
            select = Some(track.id);
        }
        // Drag the bottom edge to change the height; with ⌥, every track's.
        let edge = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 4.0), rect.max);
        let handle = ui.interact(edge, egui::Id::new(("track-resize", track.id)), Sense::drag());
        if handle.hovered() || handle.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        }
        if handle.dragged() {
            if let Some(pos) = handle.interact_pointer_pos() {
                let all = ui.input(|i| i.modifiers.alt);
                resize = Some((track.id, (pos.y - rect.top()) / usual, all));
            }
        }
        if handle.double_clicked() {
            resize = Some((track.id, 1.0, false));
        }
        bg.context_menu(|ui| {
            if ui.button(tr("Move Up")).clicked() {
                move_by = Some((track.id, -1));
                ui.close_menu();
            }
            if ui.button(tr("Move Down")).clicked() {
                move_by = Some((track.id, 1));
                ui.close_menu();
            }
            if ui.button(tr("Duplicate Track")).clicked() {
                duplicate = Some(track.id);
                ui.close_menu();
            }
            if ui.button(tr("Export Track…")).clicked() {
                export = Some(track.id);
                ui.close_menu();
            }
            ui.separator();
            if track.kind == TrackKind::Folder {
                if ui
                    .button(tr("Ungroup Folder"))
                    .on_hover_text(tr("Keep the tracks where they are and remove the folder"))
                    .clicked()
                {
                    ungroup = Some(track.id);
                    ui.close_menu();
                }
            } else {
                if ui.button(tr("Move to New Folder")).clicked() {
                    into_folder = Some((track.id, None));
                    ui.close_menu();
                }
                let others: Vec<&(Id, String)> =
                    folders.iter().filter(|(f, _)| track.parent != Some(*f)).collect();
                if !others.is_empty() {
                    ui.menu_button(tr("Move to Folder"), |ui| {
                        for (f, name) in others {
                            if ui.button(name).clicked() {
                                into_folder = Some((track.id, Some(*f)));
                                ui.close_menu();
                            }
                        }
                    });
                }
                if track.parent.is_some() && ui.button(tr("Remove from Folder")).clicked() {
                    out_of_folder = Some(track.id);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(tr("Bounce in Place")).clicked() {
                    bounce = Some(track.id);
                    ui.close_menu();
                }
                if ui
                    .button(if track.frozen.is_some() {
                        tr("Unfreeze")
                    } else {
                        tr("Freeze")
                    })
                    .on_hover_text(tr(
                        "Play a render of the track instead of its instrument and effects",
                    ))
                    .clicked()
                {
                    freeze = Some(track.id);
                    ui.close_menu();
                }
            }
            if let Some(toggle) = automation::menu(ui, &*track) {
                show_lane = Some((track.id, toggle));
            }
            if track.kind == TrackKind::Instrument && ui.button(tr("Export Track as MIDI…")).clicked() {
                export_midi = Some(track.id);
                ui.close_menu();
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(tr("Color"));
                for c in TRACK_COLORS {
                    let swatch = egui::Button::new("")
                        .fill(theme::track_color(c))
                        .min_size(vec2(16.0, 16.0))
                        .selected(track.color == c);
                    if ui.add(swatch).clicked() {
                        track.color = c;
                    }
                }
                ui.color_edit_button_srgb(&mut track.color)
                    .on_hover_text(tr("Any color"));
            });
            if ui.button(tr("Reset Height")).clicked() {
                track.height = 1.0;
                ui.close_menu();
            }
            ui.separator();
            if ui.button(tr("Delete Track")).clicked() {
                delete = Some(track.id);
                ui.close_menu();
            }
        });
        let painter = ui.painter().clone();
        painter.rect_filled(
            rect,
            CornerRadius::ZERO,
            if selected {
                theme::LANE_SELECTED
            } else {
                theme::PANEL
            },
        );
        painter.rect_filled(
            Rect::from_min_size(rect.min, vec2(5.0, rect.height())),
            CornerRadius::ZERO,
            theme::track_color(track.color),
        );
        painter.line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0_f32, theme::BG),
        );
        painter.text(
            rect.right_top() + vec2(-24.0, 12.0),
            Align2::RIGHT_CENTER,
            crate::widgets::kind_tag(track),
            theme::font(theme::SIZE_TAG),
            theme::TEXT_DIM,
        );

        let mut x = rect.left() + 12.0;
        if track.kind == TrackKind::Folder {
            // Fold its tracks away, or open them out.
            let r = Rect::from_min_size(pos2(x - 2.0, rect.top() + 6.0), vec2(16.0, 18.0));
            let arrow = if track.collapsed { "▶" } else { "▼" };
            let tip = if track.collapsed {
                tr("Show the folder's tracks")
            } else {
                tr("Hide the folder's tracks")
            };
            if widgets::toggle(ui, r, false, arrow, theme::ACCENT, tip).clicked() {
                track.collapsed = !track.collapsed;
            }
            x += 18.0;
        }
        let name = egui::TextEdit::singleline(&mut track.name)
            .desired_width(140.0)
            .font(theme::font(theme::SIZE_NAME))
            .margin(vec2(3.0, 1.0));
        if ui
            .put(
                Rect::from_min_size(pos2(x, rect.top() + 5.0), vec2(140.0, 20.0)),
                name,
            )
            .gained_focus()
        {
            select = Some(track.id);
        }
        let row = rect.top() + 30.0;
        let mut bx = x;
        let mut button = |ui: &mut Ui, on: &mut bool, label: &str, color: Color32, tip: &str| {
            let r = Rect::from_min_size(pos2(bx, row), vec2(22.0, 18.0));
            bx += 25.0;
            if widgets::toggle(ui, r, *on, label, color, tip).clicked() {
                *on = !*on;
            }
        };
        button(ui, &mut track.mute, "M", theme::MUTE, tr("Mute"));
        button(ui, &mut track.solo, "S", theme::SOLO, tr("Solo"));
        if track.kind != TrackKind::Folder {
            button(ui, &mut track.armed, "R", theme::RECORD, tr("Arm for recording"));
        }
        if track.kind == TrackKind::Audio {
            button(
                ui,
                &mut track.monitor,
                "I",
                theme::ACCENT,
                tr("Monitor the input: hear it through the track while it is armed"),
            );
            // Which channels of the input it takes.
            let r = Rect::from_min_size(pos2(bx, row), vec2(34.0, 18.0));
            bx += 37.0;
            let label = track.input.label();
            let pick = widgets::toggle(ui, r, false, &label, theme::ACCENT, tr("Input channels"));
            let popup = egui::Id::new(("track-input", track.id));
            if pick.clicked() {
                ui.memory_mut(|m| m.toggle_popup(popup));
            }
            egui::popup_below_widget(
                ui,
                popup,
                &pick,
                egui::PopupCloseBehavior::CloseOnClickOutside,
                |ui| {
                    ui.set_min_width(110.0);
                    if widgets::input_choices(ui, &mut track.input, input_count) {
                        ui.memory_mut(|m| m.close_popup());
                    }
                },
            );
        }
        if silent {
            painter.text(
                pos2(bx + 4.0, row + 9.0),
                Align2::LEFT_CENTER,
                "silent",
                theme::font(theme::SIZE_SMALL),
                theme::TEXT_DIM,
            );
        }
        if rect.height() >= 66.0 {
            // An automated volume follows its lane; the fader shows where it is now.
            let automated = track.is_automated(AutomationParam::Volume);
            let mut now = track.automated(AutomationParam::Volume, position);
            let value = if automated { &mut now } else { &mut track.volume_db };
            let shown = *value;
            let slider = egui::Slider::new(value, -60.0..=6.0).show_value(false);
            ui.add_enabled_ui(!automated, |ui| {
                ui.put(
                    Rect::from_min_size(pos2(x, row + 24.0), vec2(118.0, 16.0)),
                    slider,
                )
                .on_hover_text(trf!("Volume {shown} dB", shown = format!("{:.1}", shown)))
                .on_disabled_hover_text(tr("The volume follows its automation"));
            });
            ui.painter().text(
                pos2(x + 124.0, row + 32.0),
                Align2::LEFT_CENTER,
                format!("{shown:.1} dB"),
                theme::font(theme::SIZE_SMALL),
                theme::TEXT_DIM,
            );
        }
        let m = Rect::from_min_max(
            pos2(rect.right() - 16.0, rect.top() + 22.0),
            pos2(rect.right() - 6.0, rect.bottom() - 6.0),
        );
        widgets::draw_meter(ui.painter(), m, meter);
    }
    if let Some(id) = select {
        app.selected_track = Some(id);
    }
    if let Some((id, by)) = move_by {
        edit::move_track(&mut app.session.project, id, by);
    }
    if let Some(id) = delete {
        app.delete_track(id);
    }
    if let Some(id) = duplicate {
        app.duplicate_track(id);
    }
    if let Some((id, folder)) = into_folder {
        if let Some(folder) = edit::move_to_folder(&mut app.session.project, id, folder) {
            if let Some(f) = app.session.project.track_mut(folder) {
                f.collapsed = false;
            }
        }
    }
    if let Some(id) = out_of_folder {
        edit::remove_from_folder(&mut app.session.project, id);
    }
    if let Some(id) = ungroup {
        edit::ungroup_folder(&mut app.session.project, id);
        if app.selected_track == Some(id) {
            app.selected_track = None;
        }
    }
    if let Some((id, height, all)) = resize {
        let p = &mut app.session.project;
        let ids: Vec<Id> = if all {
            p.tracks.iter().map(|t| t.id).collect()
        } else {
            vec![id]
        };
        for id in ids {
            edit::set_track_height(p, id, height);
        }
    }
    if let Some(id) = export_midi {
        app.export_midi_dialog(MidiScope::Track(id));
    }
    if let Some(id) = bounce {
        app.bounce_track(id);
    }
    if let Some(id) = freeze {
        app.toggle_freeze(id);
    }
    if let Some((id, (param, shown))) = show_lane {
        edit::show_automation(&mut app.session.project, Strip::Track(id), param, shown);
    }
    if let Some(id) = export {
        app.selected_track = Some(id);
        crate::export::open(app, crate::export::What::Track(id));
    }
}

/// The height in `rect` of a gain envelope's level `db`.
pub(crate) fn envelope_y(rect: Rect, db: f32) -> f32 {
    let range = GainPoint::MAX_DB - GainPoint::MIN_DB;
    rect.top() + (GainPoint::MAX_DB - db.clamp(GainPoint::MIN_DB, GainPoint::MAX_DB)) / range * rect.height()
}

/// Audio clip `a`'s gain envelope drawn over `rect`, its content starting at `left` with
/// `secs_per_px` seconds of the source to a pixel: from edge to edge through its points.
pub(crate) fn envelope_line(a: &AudioClip, rect: Rect, left: f32, secs_per_px: f64) -> Vec<Pos2> {
    let x = |at: f64| left + ((at - a.offset) / secs_per_px) as f32;
    let end = a.offset + a.length;
    let mut line = vec![pos2(x(a.offset), envelope_y(rect, a.envelope_db(a.offset)))];
    line.extend(
        a.envelope
            .iter()
            .filter(|p| p.at > a.offset && p.at < end)
            .map(|p| pos2(x(p.at), envelope_y(rect, p.db))),
    );
    line.push(pos2(x(end), envelope_y(rect, a.envelope_db(end))));
    line
}

/// `text` as it fits in `width` points at `size`: whole, or cut short with "…", or none when not
/// even its first character and the "…" fit.
pub(crate) fn fit_label(ui: &Ui, text: &str, size: f32, width: f32) -> Option<String> {
    let measure = |t: &str| {
        ui.fonts(|f| {
            f.layout_no_wrap(t.to_owned(), theme::font(size), Color32::WHITE)
                .size()
                .x
        })
    };
    fit_text(text, width, measure)
}

/// [`fit_label`] with the measuring given, for testing.
fn fit_text(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> Option<String> {
    if measure(text) <= width {
        return Some(text.to_owned());
    }
    let chars: Vec<char> = text.chars().collect();
    // The most characters that fit before the "…".
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cut: String = chars[..mid].iter().collect::<String>() + "…";
        if measure(&cut) <= width {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    (lo > 0).then(|| chars[..lo].iter().collect::<String>().trim_end().to_owned() + "…")
}

/// A clip's name, with how many times it repeats and how an audio clip is stretched or shifted
/// in pitch.
fn clip_label(p: &audio3ditor_types::Project, clip: &audio3ditor_types::Clip) -> String {
    let mut label = clip.name.clone();
    let repeat = clip.repeat();
    if repeat > 1.0 {
        let times = format!("{repeat:.2}");
        label.push_str(&format!(
            " · ⟲{}",
            times.trim_end_matches('0').trim_end_matches('.')
        ));
    }
    let ClipKind::Audio(a) = &clip.kind else {
        return label;
    };
    let stretch = a.stretch_at(p.bpm_at(clip.start));
    if let Some(source) = a.source_bpm {
        label.push_str(&format!(" · ♩{source:.0}"));
    } else if (stretch - 1.0).abs() > 1e-9 {
        label.push_str(&format!(" · ×{stretch:.2}"));
    }
    if a.pitch != 0.0 {
        label.push_str(&format!(" · {:+.2} st", a.pitch));
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_track_buttons_stack_when_their_words_dont_fit() {
        let ctx = egui::Context::default();
        let corner = Rect::from_min_size(pos2(0.0, 0.0), vec2(HEADER_W, RULER_H));
        let mut placed = Vec::new();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                placed.push(add_buttons(ui, corner, ["＋ Audio", "＋ Instrument"]));
                placed.push(add_buttons(
                    ui,
                    corner,
                    ["+ Audio", "+ A very long instrument name"],
                ));
            });
        });
        let (a, b) = placed[0];
        assert_eq!(a.top(), b.top(), "short words go side by side");
        assert!(a.right() < b.left() && b.right() <= corner.right());
        let (a, b) = placed[1];
        assert!(a.bottom() < b.top(), "long words go one above the other");
        assert!(b.bottom() <= corner.bottom());
        assert!(a.right() <= corner.right() && b.right() <= corner.right());
    }

    #[test]
    fn clip_names_fit_their_clips() {
        // Each character 6 wide, as is the "…".
        let measure = |t: &str| t.chars().count() as f32 * 6.0;
        assert_eq!(fit_text("Take 1", 36.0, measure).as_deref(), Some("Take 1"));
        assert_eq!(fit_text("Take 1", 35.0, measure).as_deref(), Some("Take…"));
        assert_eq!(fit_text("Take 1", 18.0, measure).as_deref(), Some("Ta…"));
        assert_eq!(fit_text("Take 1", 12.0, measure).as_deref(), Some("T…"));
        assert_eq!(
            fit_text("Take 1", 11.0, measure),
            None,
            "no room for even a letter"
        );
        assert_eq!(fit_text("ボーカル", 18.0, measure).as_deref(), Some("ボー…"));
    }

    #[test]
    fn lanes_follow_each_tracks_height() {
        let lanes = Rect::from_min_max(pos2(0.0, 100.0), pos2(500.0, 600.0));
        let geo = Geometry {
            ruler: Rect::NOTHING,
            headers: Rect::NOTHING,
            lanes,
            ppb: 10.0,
            scroll_beats: 0.0,
            scroll_y: 20.0,
            track_h: 50.0,
            // Heights 50, 100 and 25.
            tops: vec![0.0, 50.0, 150.0, 175.0],
            automation: Vec::new(),
            takes: Vec::new(),
        };
        assert_eq!((geo.lane(1).top(), geo.lane(1).height()), (130.0, 100.0));
        // A track added since: the usual height after the last.
        assert_eq!((geo.lane(4).top(), geo.lane(4).height()), (305.0, 50.0));
        assert_eq!(geo.track_at(100.0, 3), Some(0));
        assert_eq!(geo.track_at(129.0, 3), Some(0));
        assert_eq!(geo.track_at(130.0, 3), Some(1));
        assert_eq!(geo.track_at(254.0, 3), Some(2));
        assert_eq!(geo.track_at(255.0, 3), None, "below the last track");
        assert_eq!(geo.track_at(70.0, 3), None, "above the first");
        assert_eq!(geo.track_at(240.0, 2), None, "a track no longer there");

        // The second track's 100 includes 30 of automation under its clips.
        let geo = Geometry {
            automation: vec![0.0, 30.0, 0.0],
            ..geo
        };
        assert_eq!((geo.lane(1).top(), geo.lane(1).height()), (130.0, 70.0));
        let area = geo.automation_area(1);
        assert_eq!((area.top(), area.height()), (200.0, 30.0));
        assert_eq!(geo.track_at(220.0, 3), Some(1), "its automation is part of it");
        assert_eq!(geo.automation_area(0).height(), 0.0);

        // A track folded away in its folder takes no room, and is never the one under the pointer.
        let geo = Geometry {
            tops: vec![0.0, 50.0, 50.0, 75.0],
            automation: Vec::new(),
            ..geo
        };
        assert_eq!(geo.lane(1).height(), 0.0);
        assert_eq!(geo.track_at(130.0, 3), Some(2));
        assert_eq!(geo.track_at(129.0, 3), Some(0));
    }
}
