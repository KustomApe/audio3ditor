//! The bottom editor: a piano roll and synth panel for MIDI clips, and gain, fades and processing for
//! audio clips.

use crate::i18n::tr;
use audio3ditor_core::edit;
use audio3ditor_types::{
    AudioClip, ClipKind, Controller, FadeCurve, GainPoint, Id, LfoTarget, MAX_BPM, MIN_BPM, MidiClip, Note,
    Project, Scale, ScaleMode, StretchMode, Synth, TrackKind, Waveform, db_to_gain, guess_bpm, note_name,
};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};

use crate::{App, plugins, steps, theme, timeline, waveform, widgets};

const KEY_W: f32 = 46.0;
const KEY_H: f32 = 12.0;
const EDGE: f32 = 6.0;
/// The height of the velocity lane under the notes.
const VELOCITY_H: f32 = 56.0;
/// How near, in pixels, the pointer must be to a velocity bar to grab it.
const BAR_GRAB: f32 = 6.0;

/// A drag in the piano roll. Edits start again from the clip as it was when the drag began, so
/// a drag back to where it started changes nothing.
#[derive(Debug, Clone)]
pub enum NoteDrag {
    /// Moving the selected notes with the grabbed one, `grab` beats from its start.
    Move {
        anchor: usize,
        grab: f64,
        before: MidiClip,
    },
    /// Lengthening the selected notes by the grabbed one's end.
    Resize { anchor: usize, before: MidiClip },
    /// Selecting the notes in a rectangle from `from`, keeping `kept` selected.
    Marquee { from: egui::Pos2, kept: Vec<usize> },
    /// Changing a velocity in the velocity lane: the selected notes' together when the grabbed
    /// note is one of them.
    Velocity { anchor: usize, before: MidiClip },
}

/// Puts a MIDI clip's notes and length back as they were.
fn restore(app: &mut App, clip: Id, before: &MidiClip) {
    if let Some(audio3ditor_types::Clip {
        kind: ClipKind::Midi(m),
        ..
    }) = app.session.project.clip_mut(clip)
    {
        m.clone_from(before);
    }
}

/// Sets the grabbed note's velocity to `velocity`, and when it is one of several selected notes,
/// changes theirs by as much.
fn set_velocity(app: &mut App, clip: Id, anchor: usize, before: &MidiClip, velocity: u8) {
    let Some(was) = before.notes.get(anchor).map(|n| n.velocity) else {
        return;
    };
    restore(app, clip, before);
    let p = &mut app.session.project;
    if app.piano.selected.len() > 1 && app.piano.selected.contains(&anchor) {
        let change = edit::VelocityChange::Add(velocity as i32 - was as i32);
        edit::change_velocities(p, clip, &app.piano.selected, change);
    } else {
        edit::change_velocities(p, clip, &[anchor], edit::VelocityChange::Set(velocity));
    }
}

/// Adds note `i` to the selection, or takes it out.
fn toggle_note(selected: &mut Vec<usize>, i: usize) {
    match selected.binary_search(&i) {
        Ok(at) => {
            selected.remove(at);
        }
        Err(at) => selected.insert(at, i),
    }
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
            if app.steps.on && steps::available(app, id) {
                steps::show(app, &mut roll_ui, id);
            } else {
                piano_roll(app, &mut roll_ui, id);
            }
            if let Some(t) = track {
                let mut side_ui = ui.new_child(egui::UiBuilder::new().max_rect(side));
                let name = &app.session.project.tracks[t].name;
                side_ui.label(RichText::new(trf!("{name} · Instrument", name = name)).strong());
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
                ui.label(RichText::new(trf!("{name} · Instrument", name = name)).strong());
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(300.0);
                        plugins::instrument_panel(app, ui, t);
                    });
                    ui.label(RichText::new(tr("Double-click the track's lane to create a MIDI clip, then select it to edit its notes.")).color(theme::TEXT_DIM));
                });
            } else {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new(tr("Select a clip to edit it. Double-click an instrument lane to create a MIDI clip."))
                            .color(theme::TEXT_DIM),
                    );
                });
            }
        }
    }
}

/// The built-in synth's settings. Messages about preset files go to `status`.
pub fn synth_panel(ui: &mut Ui, synth: &mut Synth, status: &mut String) {
    let d = Synth::default();
    let secs = |v: f32| {
        if v < 1.0 {
            format!("{:.0} ms", v * 1000.0)
        } else {
            format!("{v:.2} s")
        }
    };
    let percent = |v: f32| format!("{:.0}%", v * 100.0);
    ui.horizontal(|ui| {
        ui.menu_button(tr("Presets"), |ui| presets_menu(ui, synth, status));
        widgets::knob(ui, &mut synth.gain_db, -36.0..=0.0, d.gain_db, "Level", |v| {
            format!("{v:.1} dB")
        });
    });
    egui::ScrollArea::vertical().id_salt("synth").show(ui, |ui| {
        section(ui, "Oscillator 1");
        ui.horizontal(|ui| {
            for w in Waveform::ALL {
                ui.selectable_value(&mut synth.waveform, w, w.label());
            }
        });
        ui.horizontal_wrapped(|ui| {
            widgets::knob(
                ui,
                &mut synth.detune_cents,
                0.0..=50.0,
                d.detune_cents,
                "Detune",
                |v| format!("{v:.0} ct"),
            )
            .on_hover_text(tr("Adds a copy this many cents sharp; 0 turns it off"));
            widgets::knob(ui, &mut synth.noise, 0.0..=1.0, d.noise, "Noise", percent);
        });

        section(ui, "Oscillator 2");
        ui.horizontal(|ui| {
            for w in Waveform::ALL {
                ui.selectable_value(&mut synth.osc2_waveform, w, w.label());
            }
        });
        ui.horizontal_wrapped(|ui| {
            widgets::knob(ui, &mut synth.osc2_mix, 0.0..=1.0, d.osc2_mix, "Mix", percent)
                .on_hover_text(tr("0% plays only oscillator 1, 100% only oscillator 2"));
            ui.vertical(|ui| {
                ui.label(RichText::new(tr("Octave")).small().color(theme::TEXT_DIM));
                ui.add(
                    egui::DragValue::new(&mut synth.osc2_octave)
                        .range(-2..=2)
                        .custom_formatter(|v, _| format!("{v:+}")),
                );
            });
        });

        section(ui, "Amp envelope");
        ui.horizontal_wrapped(|ui| {
            widgets::knob(ui, &mut synth.attack, 0.001..=2.0, d.attack, "Attack", secs);
            widgets::knob(ui, &mut synth.decay, 0.01..=2.0, d.decay, "Decay", secs);
            widgets::knob(ui, &mut synth.sustain, 0.0..=1.0, d.sustain, "Sustain", percent);
            widgets::knob(ui, &mut synth.release, 0.01..=4.0, d.release, "Release", secs);
        });

        section(ui, "Filter");
        ui.horizontal(|ui| {
            for f in audio3ditor_types::SynthFilter::ALL {
                ui.selectable_value(&mut synth.filter, f, f.label());
            }
        });
        ui.horizontal_wrapped(|ui| {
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
            widgets::knob(ui, &mut synth.filter_env, -6.0..=6.0, d.filter_env, "Env", |v| {
                trf!("{v} oct", v = format!("{:+.1}", v))
            })
            .on_hover_text(tr(
                "How far the filter envelope moves the cutoff, in octaves; 0 turns it off",
            ));
        });
        ui.horizontal_wrapped(|ui| {
            widgets::knob(
                ui,
                &mut synth.filter_attack,
                0.001..=2.0,
                d.filter_attack,
                "Attack",
                secs,
            );
            widgets::knob(
                ui,
                &mut synth.filter_decay,
                0.01..=2.0,
                d.filter_decay,
                "Decay",
                secs,
            );
            widgets::knob(
                ui,
                &mut synth.filter_sustain,
                0.0..=1.0,
                d.filter_sustain,
                "Sustain",
                percent,
            );
            widgets::knob(
                ui,
                &mut synth.filter_release,
                0.01..=4.0,
                d.filter_release,
                "Release",
                secs,
            );
        });

        section(ui, "LFO");
        ui.horizontal(|ui| {
            for w in Waveform::ALL {
                ui.selectable_value(&mut synth.lfo_waveform, w, w.label());
            }
        });
        ui.horizontal(|ui| {
            ui.label(tr("To"));
            for target in LfoTarget::ALL {
                if ui
                    .selectable_value(&mut synth.lfo_target, target, target.label())
                    .changed()
                {
                    synth.lfo_depth = synth.lfo_depth.min(target.max_depth());
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            widgets::knob(
                ui,
                &mut synth.lfo_rate_hz,
                0.05..=20.0,
                d.lfo_rate_hz,
                "Rate",
                |v| format!("{v:.2} Hz"),
            );
            let target = synth.lfo_target;
            widgets::knob(
                ui,
                &mut synth.lfo_depth,
                0.0..=target.max_depth(),
                0.0,
                "Depth",
                |v| match target {
                    LfoTarget::Pitch => format!("{v:.2} st"),
                    LfoTarget::Cutoff => trf!("{v} oct", v = format!("{:.2}", v)),
                    LfoTarget::Volume => format!("{:.0}%", v * 100.0),
                },
            )
            .on_hover_text(tr("0 turns the LFO off. Each note starts it from the beginning."));
        });
    });
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong().small());
}

/// The factory presets, and saving and loading preset files.
fn presets_menu(ui: &mut Ui, synth: &mut Synth, status: &mut String) {
    use audio3ditor_core::presets;
    for (name, preset) in presets::factory() {
        if ui.button(name).clicked() {
            *synth = preset;
            *status = trf!("Loaded the {name} preset", name = name);
            ui.close_menu();
        }
    }
    ui.separator();
    if ui.button(tr("Load Preset…")).clicked() {
        ui.close_menu();
        if let Some(path) = crate::dialog::modal(|| {
            rfd::FileDialog::new()
                .set_title(tr("Load synth preset"))
                .add_filter(tr("Synth preset"), &[presets::PRESET_EXTENSION])
                .pick_file()
        }) {
            match presets::load_preset(&path) {
                Ok((name, preset)) => {
                    *synth = preset;
                    *status = trf!("Loaded the {name} preset", name = name);
                }
                Err(e) => *status = trf!("Couldn't load the preset: {e}", e = format!("{:#}", e)),
            }
        }
    }
    if ui.button(tr("Save Preset…")).clicked() {
        ui.close_menu();
        if let Some(path) = crate::dialog::modal(|| {
            rfd::FileDialog::new()
                .set_title(tr("Save synth preset"))
                .set_file_name(format!("Preset.{}", presets::PRESET_EXTENSION))
                .add_filter(tr("Synth preset"), &[presets::PRESET_EXTENSION])
                .save_file()
        }) {
            let path = path.with_extension(presets::PRESET_EXTENSION);
            let name = path
                .file_stem()
                .map_or_else(|| "Preset".into(), |s| s.to_string_lossy().into_owned());
            *status = match presets::save_preset(&path, &name, synth) {
                Ok(()) => trf!("Saved the {name} preset", name = name),
                Err(e) => trf!("Couldn't save the preset: {e}", e = format!("{:#}", e)),
            };
        }
    }
}

fn hz(v: f32) -> String {
    if v >= 1000.0 {
        format!("{:.1} kHz", v / 1000.0)
    } else {
        format!("{v:.0} Hz")
    }
}

fn audio_editor(app: &mut App, ui: &mut Ui, id: Id) {
    let tempo = app.session.project.tempo();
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
        let bpm = tempo.bpm_at(start);
        let duration = a.duration(bpm);
        ui.horizontal(|ui| {
            ui.label(tr("Name"));
            ui.add(egui::TextEdit::singleline(&mut clip.name).desired_width(180.0));
            ui.separator();
            ui.label(tr("Gain"));
            ui.add(
                egui::Slider::new(&mut a.gain_db, -24.0..=24.0)
                    .suffix(" dB")
                    .fixed_decimals(1),
            );
            ui.separator();
            let half = duration / 2.0;
            ui.label(tr("Fade in"));
            ui.add(
                egui::Slider::new(&mut a.fade_in, 0.0..=half)
                    .suffix(" s")
                    .fixed_decimals(2),
            );
            ui.label(tr("Fade out"));
            ui.add(
                egui::Slider::new(&mut a.fade_out, 0.0..=half)
                    .suffix(" s")
                    .fixed_decimals(2),
            );
            ui.label(tr("Curve"));
            egui::ComboBox::from_id_salt(("fade-curve", id))
                .selected_text(a.fade_curve.label())
                .show_ui(ui, |ui| {
                    for curve in FadeCurve::ALL {
                        ui.selectable_value(&mut a.fade_curve, curve, curve.label());
                    }
                })
                .response
                .on_hover_text(tr(
                    "The shape of the fades, and of the crossfades where the clip overlaps another",
                ));
        });
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(trf!(
                    "Starts at beat {start} · {duration} s long · {offset} s into the source",
                    start = format!("{:.2}", start),
                    duration = format!("{:.2}", duration),
                    offset = format!("{:.2}", a.offset)
                ))
                .color(theme::TEXT_DIM),
            );
            ui.separator();
            if ui.button(tr("Normalize")).clicked() {
                action = Some(0);
            }
            if ui.button(tr("Reverse")).clicked() {
                action = Some(1);
            }
            let can_split =
                playhead > start && tempo.beats_to_secs(playhead) < tempo.beats_to_secs(start) + duration;
            if ui
                .add_enabled(can_split, egui::Button::new(tr("Split at Playhead")))
                .clicked()
            {
                action = Some(2);
            }
            if ui.button(tr("Delete")).clicked() {
                action = Some(3);
            }
        });
        ui.horizontal(|ui| {
            let following = a.source_bpm.is_some();
            ui.label(tr("Stretch"));
            let mut stretch = a.stretch_at(bpm);
            ui.add_enabled(
                !following,
                egui::DragValue::new(&mut stretch)
                    .range(AudioClip::MIN_STRETCH..=AudioClip::MAX_STRETCH)
                    .speed(0.005)
                    .fixed_decimals(3)
                    .prefix("× "),
            )
            .on_hover_text(tr("How much longer the clip plays, at the same pitch · or ⌥-drag its right edge in the timeline"))
            .changed()
            .then(|| a.stretch = stretch);
            egui::ComboBox::from_id_salt(("stretch mode", id))
                .selected_text(stretch_mode_label(a.stretch_mode))
                .show_ui(ui, |ui| {
                    for mode in StretchMode::ALL {
                        ui.selectable_value(&mut a.stretch_mode, mode, stretch_mode_label(mode));
                    }
                })
                .response
                .on_hover_text(tr("How the clip is stretched and shifted in pitch"));
            let mut follow = following;
            if ui
                .checkbox(&mut follow, tr("Follow tempo"))
                .on_hover_text(tr("Stretch the clip to the song's tempo, from the tempo its source was played at"))
                .changed()
            {
                action = Some(if follow { 4 } else { 5 });
            }
            if ui
                .button(tr("Detect Tempo"))
                .on_hover_text(tr("Find the tempo the clip was played at from its beats, follow the song's tempo from it and put its first beat on the nearest bar line"))
                .clicked()
            {
                action = Some(6);
            }
            if ui
                .button(tr("Set Song Tempo"))
                .on_hover_text(tr("Give the song the tempo found in the clip, and put its first beat on the nearest bar line"))
                .clicked()
            {
                action = Some(7);
            }
            if let Some(source) = &mut a.source_bpm {
                ui.add(
                    egui::DragValue::new(source)
                        .range(MIN_BPM..=MAX_BPM)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" BPM"),
                )
                .on_hover_text(tr("The tempo the source was played at"));
            }
            ui.separator();
            ui.label(tr("Pitch"));
            let mut semitones = a.pitch.round();
            let mut cents = ((a.pitch - semitones) * 100.0).round();
            let changed = ui
                .add(
                    egui::DragValue::new(&mut semitones)
                        .range(-AudioClip::MAX_PITCH..=AudioClip::MAX_PITCH)
                        .speed(0.1)
                        .suffix(" st"),
                )
                .on_hover_text(tr("Semitones, without changing the speed"))
                .changed()
                | ui.add(egui::DragValue::new(&mut cents).range(-50.0..=50.0).speed(0.5).suffix(" ct"))
                    .on_hover_text(tr("Cents"))
                    .changed();
            if changed {
                a.pitch = (semitones + cents / 100.0).clamp(-AudioClip::MAX_PITCH, AudioClip::MAX_PITCH);
            }
            if a.is_altered(bpm) && ui.button(tr("Reset")).clicked() {
                (a.stretch, a.pitch, a.source_bpm) = (1.0, 0.0, None);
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
        Some(4) => {
            let p = &app.session.project;
            // The tempo found in its beats, else the one that makes it whole bars, else as it plays.
            let detected = edit::detect_tempo(p, id).map(|t| t.bpm);
            let source = p.clip(id).and_then(|c| match &c.kind {
                ClipKind::Audio(a) => Some(
                    detected
                        .or(guess_bpm(a.length, p.beats_per_bar_at(c.start)))
                        .unwrap_or(p.bpm_at(c.start) * a.stretch_at(p.bpm_at(c.start))),
                ),
                ClipKind::Midi(_) => None,
            });
            edit::follow_tempo(&mut app.session.project, id, source);
        }
        Some(5) => edit::follow_tempo(&mut app.session.project, id, None),
        Some(n @ (6 | 7)) => {
            let project = &mut app.session.project;
            let found = if n == 6 {
                edit::follow_detected_tempo(project, id)
            } else {
                edit::match_song_tempo(project, id)
            };
            app.status = match found {
                Some(bpm) => trf!("Found {bpm} BPM", bpm = format!("{bpm:.1}")),
                None => tr("No steady beat found in the clip").into(),
            };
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
    let response = ui.allocate_rect(rect, Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(theme::ROUND), theme::BG);
    painter.line_segment(
        [
            pos2(rect.left(), rect.center().y),
            pos2(rect.right(), rect.center().y),
        ],
        Stroke::new(1.0_f32, theme::GRID_BEAT),
    );
    // The waveform shows the source; fades and the playhead are in seconds on the timeline.
    let secs_per_px = a.length / rect.width() as f64;
    let timeline_per_px = a.duration(p.bpm_at(clip.start)) / rect.width() as f64;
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
        let w = (a.fade_in / timeline_per_px) as f32;
        let line = timeline::fade_line(rect, rect.left(), w, a.fade_curve, true);
        painter.add(egui::Shape::line(line, fade));
    }
    if a.fade_out > 0.0 {
        let w = (a.fade_out / timeline_per_px) as f32;
        let line = timeline::fade_line(rect, rect.right() - w, w, a.fade_curve, false);
        painter.add(egui::Shape::line(line, fade));
    }
    let local = p.beats_to_secs(app.position_beats()) - p.beats_to_secs(clip.start);
    if local >= 0.0 && local <= a.duration(p.bpm_at(clip.start)) {
        let x = rect.left() + (local / timeline_per_px) as f32;
        painter.line_segment(
            [pos2(x, rect.top()), pos2(x, rect.bottom())],
            Stroke::new(1.5_f32, theme::PLAYHEAD),
        );
    }

    // The gain envelope: click to add a point, drag one to move it, double- or right-click it to
    // remove it.
    let x_of = |at: f64| rect.left() + ((at - a.offset) / secs_per_px) as f32;
    let (from, to) = (a.offset, a.offset + a.length);
    let at_of = |x: f32| (from + (x - rect.left()) as f64 * secs_per_px).clamp(from, to);
    let db_of = |y: f32| {
        let range = GainPoint::MAX_DB - GainPoint::MIN_DB;
        let db = GainPoint::MAX_DB - (y - rect.top()) / rect.height() * range;
        // A pull towards 0 dB, so a point can go back to it.
        if db.abs() < 0.4 { 0.0 } else { db }
    };
    let points: Vec<Pos2> = a
        .envelope
        .iter()
        .map(|g| pos2(x_of(g.at), timeline::envelope_y(rect, g.db)))
        .collect();
    let envelope = Stroke::new(1.5_f32, theme::TEXT);
    if points.is_empty() {
        let y = timeline::envelope_y(rect, 0.0);
        painter.line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(1.0_f32, theme::TEXT.gamma_multiply(0.35)),
        );
        painter.text(
            pos2(rect.left() + 6.0, y - 3.0),
            Align2::LEFT_BOTTOM,
            tr("Gain envelope · click to add a point"),
            theme::font(theme::SIZE_SMALL),
            theme::TEXT_DIM,
        );
    } else {
        painter.add(egui::Shape::line(
            timeline::envelope_line(a, rect, rect.left(), secs_per_px),
            envelope,
        ));
    }
    let hit = |pos: Pos2| {
        points
            .iter()
            .enumerate()
            .map(|(i, p)| (i, p.distance(pos)))
            .filter(|&(_, d)| d <= POINT_GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    let hovered = response.hover_pos().and_then(hit);
    for (i, p) in points.iter().enumerate() {
        let active = hovered == Some(i) || app.envelope_drag == Some(i);
        painter.circle(*p, if active { 4.5 } else { 3.5 }, color, envelope);
        if active {
            let db = a.envelope[i].db;
            painter.text(
                *p + vec2(6.0, -6.0),
                Align2::LEFT_BOTTOM,
                format!("{db:+.1} dB"),
                theme::font(theme::SIZE_SMALL),
                theme::TEXT,
            );
        }
    }
    if hovered.is_some() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    } else if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }
    let pointer = response.interact_pointer_pos();
    let project = &mut app.session.project;
    if response.drag_started() {
        let origin = ui.input(|i| i.pointer.press_origin());
        app.envelope_drag = origin.and_then(hit);
    }
    if let (Some(i), Some(pos), true) = (app.envelope_drag, pointer, response.dragged()) {
        edit::move_gain_point(project, id, i, at_of(pos.x), db_of(pos.y));
    }
    if response.drag_stopped() {
        app.envelope_drag = None;
    }
    if let Some(pos) = pointer {
        if response.secondary_clicked() || response.double_clicked() {
            if let Some(i) = hit(pos) {
                edit::remove_gain_point(project, id, i);
            }
        } else if response.clicked() && hit(pos).is_none() {
            edit::add_gain_point(project, id, at_of(pos.x), db_of(pos.y));
        }
    }
}

/// How near, in pixels, the pointer must be to take hold of a gain envelope point.
const POINT_GRAB: f32 = 7.0;

fn piano_roll(app: &mut App, ui: &mut Ui, clip_id: Id) {
    // Bars from the clip's start, as long as the bar it starts in.
    let bpb = {
        let p = &app.session.project;
        p.clip(clip_id).map_or(4, |c| p.beats_per_bar_at(c.start)) as f64
    };
    // Toolbar.
    let mut quantize = false;
    let mut transpose: i32 = 0;
    let mut tool = None;
    let mut velocity = None;
    let drum_track = steps::available(app, clip_id);
    let mut show_steps = false;
    {
        let Some(clip) = app.session.project.clip_mut(clip_id) else {
            return;
        };
        let ClipKind::Midi(m) = &mut clip.kind else { return };
        let count = m.notes.len();
        app.piano.selected.retain(|&i| i < count);
        ui.horizontal_wrapped(|ui| {
            if drum_track
                && ui
                    .button(tr("Steps"))
                    .on_hover_text(tr("Show this drum clip as a grid of pads by steps"))
                    .clicked()
            {
                show_steps = true;
            }
            ui.add(egui::TextEdit::singleline(&mut clip.name).desired_width(140.0));
            ui.label(tr("Length"));
            ui.add(
                egui::DragValue::new(&mut m.length)
                    .range(0.25..=4096.0)
                    .speed(0.25)
                    .suffix(tr(" beats")),
            );
            ui.separator();
            ui.label(tr("New notes"));
            egui::ComboBox::from_id_salt("note-length")
                .width(58.0)
                .selected_text(length_label(app.piano.note_length))
                .show_ui(ui, |ui| {
                    for l in [0.125, 0.25, 0.5, 1.0, 2.0, 4.0] {
                        ui.selectable_value(&mut app.piano.note_length, l, length_label(l));
                    }
                });
            ui.label(tr("Velocity"));
            match app.piano.selected.first().and_then(|&i| m.notes.get(i)) {
                Some(n) => {
                    let mut v = n.velocity;
                    if ui
                        .add(egui::DragValue::new(&mut v).range(1..=127))
                        .on_hover_text(tr("The selected notes' velocity"))
                        .changed()
                    {
                        velocity = Some(v);
                    }
                }
                None => {
                    ui.add(egui::DragValue::new(&mut app.piano.velocity).range(1..=127))
                        .on_hover_text(tr("New notes' velocity"));
                }
            }
            ui.separator();
            if ui
                .button(tr("Quantize"))
                .on_hover_text(tr(
                    "Snap the selected notes (or every note) to the grid, with the swing set next to it",
                ))
                .clicked()
            {
                quantize = true;
            }
            ui.add(
                egui::DragValue::new(&mut app.piano.tools.swing)
                    .range(50.0..=75.0)
                    .speed(0.25)
                    .fixed_decimals(0)
                    .prefix(tr("Swing "))
                    .suffix("%"),
            )
            .on_hover_text(tr(
                "How Quantize splits each pair of grid steps: 50% is straight, 67% a triplet feel",
            ));
            for (label, by) in [("−12", -12), ("−1", -1), ("+1", 1), ("+12", 12)] {
                if ui.small_button(label).on_hover_text(tr("Transpose")).clicked() {
                    transpose = by;
                }
            }
            ui.menu_button(tr("Tools"), |ui| tool = tools_menu(ui, &mut app.piano.tools));
            ui.separator();
            scale_picker(ui, &mut m.scale, &mut app.piano.scale_snap);
            ui.separator();
            ui.label(tr("Lane"));
            egui::ComboBox::from_id_salt("piano-lane")
                .width(110.0)
                .selected_text(lane_label(app.piano.lane))
                .show_ui(ui, |ui| {
                    for c in std::iter::once(None).chain(Controller::ALL.map(Some)) {
                        ui.selectable_value(&mut app.piano.lane, c, lane_label(c));
                    }
                })
                .response
                .on_hover_text(tr("What the lane under the notes shows"));
        });
    }
    if show_steps {
        app.steps.on = true;
    }
    // The tools work on the selected notes, or on every note when none is selected.
    let only = app.piano.selected.clone();
    if let Some(v) = velocity {
        edit::change_velocities(
            &mut app.session.project,
            clip_id,
            &only,
            edit::VelocityChange::Set(v),
        );
    }
    if quantize {
        let grid = app.snap_beats().max(0.125);
        let swing = app.piano.tools.swing as f64 / 100.0;
        edit::swing_quantize_notes(&mut app.session.project, clip_id, &only, grid, swing);
    }
    if let Some(tool) = tool {
        let p = &mut app.session.project;
        match tool {
            Tool::Humanize => {
                let t = &app.piano.tools;
                // Milliseconds to beats at the clip's tempo.
                let at = p.clip(clip_id).map_or(0.0, |c| c.start);
                let timing = t.humanize_ms as f64 / 1000.0 * p.bpm_at(at) / 60.0;
                let seed = ui.input(|i| i.time.to_bits());
                edit::humanize_notes(p, clip_id, &only, timing, t.humanize_velocity, seed);
            }
            Tool::Velocity(change) => edit::change_velocities(p, clip_id, &only, change),
            Tool::Legato => edit::legato_notes(p, clip_id, &only),
            Tool::Length => edit::set_note_lengths(p, clip_id, &only, app.piano.note_length),
        }
    }
    if transpose != 0 {
        let p = &mut app.session.project;
        match snap_scale(&app.piano, p, clip_id) {
            // A semitone up or down is a step of the scale.
            Some(scale) if transpose.abs() == 1 => {
                edit::move_notes_in_scale(p, clip_id, &only, 0.0, transpose, &scale)
            }
            _ => edit::transpose_notes(p, clip_id, &only, transpose),
        }
    }
    let scale = snap_scale(&app.piano, &app.session.project, clip_id);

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
    let notes_bottom = area.bottom() - VELOCITY_H - 4.0;
    let keys = Rect::from_min_max(area.min, pos2(area.left() + key_w, notes_bottom));
    let grid = Rect::from_min_max(
        pos2(area.left() + key_w, area.top()),
        pos2(area.right(), notes_bottom),
    );
    let lane = Rect::from_min_max(pos2(grid.left(), area.bottom() - VELOCITY_H), area.max);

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
    let lane_response = ui.interact(
        lane,
        egui::Id::new(("velocity", clip_id)),
        Sense::click_and_drag(),
    );
    if response.is_pointer_button_down_on() || lane_response.is_pointer_button_down_on() {
        // The keyboard and the Edit menu work on notes now.
        app.piano.focused = true;
    }
    let modifiers = ui.input(|i| i.modifiers);
    let g = if modifiers.alt { 0.0 } else { app.snap_beats() };
    let snap = move |b: f64| if g <= 0.0 { b } else { (b / g).round() * g };
    let floor_snap = move |b: f64| if g <= 0.0 { b } else { (b / g).floor() * g };
    let before = m.clone();
    let notes_now = m.notes.clone();
    app.piano.hover_beat = response
        .hover_pos()
        .map(|pos| floor_snap(beat_of(pos.x)).max(0.0));
    if let Some(pos) = response.hover_pos() {
        ui.ctx()
            .set_cursor_icon(match (&app.note_drag, hit(&notes_now, pos)) {
                (Some(NoteDrag::Resize { .. }), _) | (None, Some((_, true))) => CursorIcon::ResizeHorizontal,
                (Some(NoteDrag::Move { .. }), _) => CursorIcon::Grabbing,
                (None, Some((_, false))) => CursorIcon::Grab,
                _ => CursorIcon::Crosshair,
            });
    }
    let new_note = |pos: egui::Pos2, app: &mut App| -> Option<usize> {
        let start = floor_snap(beat_of(pos.x)).max(0.0);
        let pitch = pitch_of(pos.y);
        let note = Note {
            pitch: scale.map_or(pitch, |s| s.nearest(pitch)),
            velocity: app.piano.velocity,
            start,
            length: app.piano.note_length,
        };
        edit::paste_notes(&mut app.session.project, clip_id, &[note], 0.0)
            .first()
            .copied()
    };
    if response.drag_started() {
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(grid.center());
        let selected = &mut app.piano.selected;
        app.note_drag = Some(match hit(&notes_now, origin) {
            Some((anchor, edge)) => {
                // Shift adds the grabbed note; a note not yet selected is selected alone.
                if !selected.contains(&anchor) {
                    if modifiers.shift {
                        toggle_note(selected, anchor);
                    } else {
                        *selected = vec![anchor];
                    }
                }
                let before = before.clone();
                if edge {
                    NoteDrag::Resize { anchor, before }
                } else {
                    let grab = beat_of(origin.x) - notes_now[anchor].start;
                    NoteDrag::Move { anchor, grab, before }
                }
            }
            None => NoteDrag::Marquee {
                from: origin,
                kept: if modifiers.shift {
                    selected.clone()
                } else {
                    Vec::new()
                },
            },
        });
    }
    if response.dragged() {
        if let (Some(drag), Some(pos)) = (app.note_drag.clone(), response.interact_pointer_pos()) {
            let only = app.piano.selected.clone();
            match drag {
                NoteDrag::Move { anchor, grab, before } => {
                    if let Some(a) = before.notes.get(anchor).copied() {
                        let beats = snap(beat_of(pos.x) - grab).max(0.0) - a.start;
                        restore(app, clip_id, &before);
                        let p = &mut app.session.project;
                        match &scale {
                            Some(s) => {
                                let degrees = s.degrees_between(a.pitch, pitch_of(pos.y));
                                edit::move_notes_in_scale(p, clip_id, &only, beats, degrees, s);
                            }
                            None => {
                                let semitones = pitch_of(pos.y) as i32 - a.pitch as i32;
                                edit::move_notes(p, clip_id, &only, beats, semitones);
                            }
                        }
                    }
                }
                NoteDrag::Resize { anchor, before } => {
                    if let Some(a) = before.notes.get(anchor).copied() {
                        let grid_len = app.snap_beats();
                        let min = if grid_len > 0.0 { grid_len } else { 1.0 / 32.0 };
                        let length = (snap(beat_of(pos.x)) - a.start).max(min);
                        restore(app, clip_id, &before);
                        edit::resize_notes(&mut app.session.project, clip_id, &only, length - a.length);
                    }
                }
                NoteDrag::Marquee { from, kept } => {
                    let r = Rect::from_two_pos(from, pos);
                    let mut found = edit::notes_in(
                        &app.session.project,
                        clip_id,
                        (beat_of(r.left()), beat_of(r.right())),
                        (pitch_of(r.bottom()), pitch_of(r.top())),
                    );
                    found.extend(kept);
                    found.sort_unstable();
                    found.dedup();
                    app.piano.selected = found;
                    app.piano.marquee = Some(r);
                }
                NoteDrag::Velocity { .. } => {}
            }
        }
    }
    if response.drag_stopped() {
        if let Some(NoteDrag::Resize { anchor, .. }) = app.note_drag {
            if let Some(n) = notes_now.get(anchor) {
                app.piano.note_length = n.length;
            }
        }
        app.note_drag = None;
        app.piano.marquee = None;
    }
    if response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            match hit(&notes_now, pos) {
                Some((i, _)) if modifiers.shift => toggle_note(&mut app.piano.selected, i),
                Some((i, _)) => app.piano.selected = vec![i],
                None if modifiers.shift => {}
                None => app.piano.selected = new_note(pos, app).into_iter().collect(),
            }
        }
    }
    if response.secondary_clicked() || response.double_clicked() {
        if let Some((i, _)) = response
            .interact_pointer_pos()
            .and_then(|pos| hit(&notes_now, pos))
        {
            edit::delete_notes(&mut app.session.project, clip_id, &[i]);
            app.piano.selected.clear();
        }
    }

    // The lane under the notes: a controller's, or the velocities.
    // Its name beside it, as much as fits; the toolbar chooses it.
    let beside = Rect::from_min_max(pos2(area.left(), lane.top()), lane.left_bottom()).shrink(4.0);
    let name = lane_label(app.piano.lane);
    if let Some(short) = crate::timeline::fit_label(ui, name, theme::SIZE_TAG, beside.width()) {
        ui.painter().text(
            beside.left_top(),
            Align2::LEFT_TOP,
            short,
            theme::font(theme::SIZE_TAG),
            theme::TEXT_DIM,
        );
    }
    ui.interact(beside, ui.id().with("lane-name"), Sense::hover())
        .on_hover_text(name);
    if let Some(c) = app.piano.lane {
        let snap_to = |b: f64| snap(b);
        controller_lane(
            app,
            ui,
            clip_id,
            c,
            lane,
            &lane_response,
            &x_of,
            &beat_of,
            &snap_to,
        );
    }

    // The velocity lane: a bar per note, dragged up or down.
    let velocities = app.piano.lane.is_none();
    let velocity_of = |y: f32| {
        ((lane.bottom() - 2.0 - y) / (lane.height() - 4.0) * 127.0)
            .round()
            .clamp(1.0, 127.0) as u8
    };
    let bar_y = |v: u8| lane.bottom() - 2.0 - v as f32 / 127.0 * (lane.height() - 4.0);
    let selected_now = app.piano.selected.clone();
    // The bar nearest the pointer; of bars at one time, a selected one, then the nearest in height.
    let bar_at = |pos: egui::Pos2| {
        notes_now
            .iter()
            .enumerate()
            .map(|(i, n)| (i, (x_of(n.start) - pos.x).abs(), n.velocity))
            .filter(|&(_, dx, _)| dx <= BAR_GRAB)
            .min_by(|a, b| {
                let key = |&(i, dx, v): &(usize, f32, u8)| {
                    (
                        !selected_now.contains(&i),
                        dx.round() as i32,
                        (bar_y(v) - pos.y).abs().round() as i32,
                    )
                };
                key(a).cmp(&key(b))
            })
            .map(|(i, _, _)| i)
    };
    if let Some(pos) = lane_response.hover_pos().filter(|_| velocities) {
        if app.note_drag.is_some() || bar_at(pos).is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        }
    }
    if velocities && lane_response.drag_started() {
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(lane.center());
        app.note_drag = bar_at(origin).map(|anchor| NoteDrag::Velocity {
            anchor,
            before: before.clone(),
        });
    }
    if lane_response.dragged() {
        if let (Some(NoteDrag::Velocity { anchor, before }), Some(pos)) =
            (app.note_drag.clone(), lane_response.interact_pointer_pos())
        {
            set_velocity(app, clip_id, anchor, &before, velocity_of(pos.y));
        }
    }
    if lane_response.drag_stopped() {
        app.note_drag = None;
    }
    if velocities && lane_response.clicked() {
        if let Some(pos) = lane_response.interact_pointer_pos() {
            if let Some(anchor) = bar_at(pos) {
                set_velocity(app, clip_id, anchor, &before, velocity_of(pos.y));
            }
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
        // With a scale, the rows of notes outside it are dark instead of the black keys', and
        // the root's are tinted.
        let dark = m.scale.map_or(black, |s| !s.contains(pitch));
        if dark {
            painter.rect_filled(row, CornerRadius::ZERO, theme::BG);
        }
        if m.scale.is_some_and(|s| pitch % 12 == s.root) {
            painter.rect_filled(row, CornerRadius::ZERO, color.gamma_multiply(0.12));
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
                theme::font(theme::SIZE_SMALL),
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
        painter.rect_filled(
            r,
            CornerRadius::same(theme::ROUND_SMALL),
            color.gamma_multiply(alpha),
        );
        let selected = app.piano.selected.contains(&i);
        let stroke = if selected {
            Stroke::new(1.5_f32, theme::TEXT)
        } else {
            Stroke::new(1.0_f32, Color32::from_black_alpha(120))
        };
        painter.rect_stroke(
            r,
            CornerRadius::same(theme::ROUND_SMALL),
            stroke,
            StrokeKind::Inside,
        );
        if r.width() > 34.0 {
            painter.text(
                r.left_center() + vec2(3.0, 0.0),
                Align2::LEFT_CENTER,
                pads[n.pitch as usize]
                    .clone()
                    .unwrap_or_else(|| note_name(n.pitch)),
                theme::font(theme::SIZE_TAG),
                Color32::from_black_alpha(200),
            );
        }
    }
    if let Some(r) = app.piano.marquee {
        painter.rect_filled(r, CornerRadius::ZERO, theme::ACCENT.gamma_multiply(0.12));
        painter.rect_stroke(
            r,
            CornerRadius::ZERO,
            Stroke::new(1.0_f32, theme::ACCENT),
            StrokeKind::Inside,
        );
    }
    let lp = ui.painter_at(lane);
    if velocities {
        lp.rect_filled(lane, CornerRadius::ZERO, theme::LANE);
    }
    for (i, n) in m.notes.iter().enumerate().filter(|_| velocities) {
        let x = x_of(n.start);
        if x < lane.left() - 2.0 || x > lane.right() {
            continue;
        }
        let selected = app.piano.selected.contains(&i);
        let top = bar_y(n.velocity);
        let c = if selected { theme::TEXT } else { color };
        lp.line_segment(
            [pos2(x, lane.bottom() - 2.0), pos2(x, top)],
            Stroke::new(2.0_f32, c),
        );
        lp.circle_filled(pos2(x, top), 2.5, c);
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
    let scale_shown = m.scale;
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
            CornerRadius::same(theme::ROUND_MARK),
            if black { theme::KEY_BLACK } else { theme::KEY_WHITE },
        );
        if scale_shown.is_some_and(|s| s.contains(pitch)) {
            let mark = Rect::from_min_max(
                pos2(keys.right() - 3.0, y + 1.0),
                pos2(keys.right(), y + KEY_H - 1.0),
            );
            kp.rect_filled(mark, CornerRadius::ZERO, color);
        }
        if let Some(name) = &pads[pitch as usize] {
            kp.text(
                pos2(keys.left() + 4.0, y + KEY_H / 2.0),
                Align2::LEFT_CENTER,
                name,
                theme::font(theme::SIZE_TAG),
                if black { theme::TEXT } else { theme::KEY_BLACK },
            );
        } else if pitch % 12 == 0 {
            kp.text(
                pos2(keys.right() - 3.0, y + KEY_H / 2.0),
                Align2::RIGHT_CENTER,
                note_name(pitch),
                theme::font(theme::SIZE_TAG),
                theme::KEY_LABEL,
            );
        }
    }
}

/// The scale notes keep to in clip `clip`: its scale, while snapping to it is on.
pub(crate) fn snap_scale(piano: &crate::PianoView, p: &Project, clip: Id) -> Option<Scale> {
    let ClipKind::Midi(m) = &p.clip(clip)?.kind else {
        return None;
    };
    m.scale.filter(|_| piano.scale_snap)
}

fn mode_label(mode: ScaleMode) -> &'static str {
    match mode {
        ScaleMode::Major => tr("Major"),
        ScaleMode::NaturalMinor => tr("Natural minor"),
        ScaleMode::HarmonicMinor => tr("Harmonic minor"),
        ScaleMode::MelodicMinor => tr("Melodic minor"),
        ScaleMode::Dorian => tr("Dorian"),
        ScaleMode::Phrygian => tr("Phrygian"),
        ScaleMode::Lydian => tr("Lydian"),
        ScaleMode::Mixolydian => tr("Mixolydian"),
        ScaleMode::MajorPentatonic => tr("Major pentatonic"),
        ScaleMode::MinorPentatonic => tr("Minor pentatonic"),
        ScaleMode::Blues => tr("Blues"),
    }
}

/// The clip's key: its root and kind of scale, or none, and whether notes keep to it.
fn scale_picker(ui: &mut Ui, scale: &mut Option<Scale>, snap: &mut bool) {
    let mode_name = |s: &Option<Scale>| s.map_or(tr("No scale"), |s| mode_label(s.mode));
    if let Some(s) = scale {
        egui::ComboBox::from_id_salt("scale-root")
            .width(42.0)
            .selected_text(Scale::NOTE_NAMES[s.root as usize % 12])
            .show_ui(ui, |ui| {
                for (root, name) in Scale::NOTE_NAMES.iter().enumerate() {
                    ui.selectable_value(&mut s.root, root as u8, *name);
                }
            })
            .response
            .on_hover_text(tr("The key's root"));
    }
    egui::ComboBox::from_id_salt("scale-mode")
        .width(118.0)
        .selected_text(mode_name(scale))
        .show_ui(ui, |ui| {
            ui.selectable_value(scale, None, tr("No scale"));
            for mode in ScaleMode::ALL {
                let root = scale.map_or(0, |s| s.root);
                ui.selectable_value(scale, Some(Scale { root, mode }), mode_label(mode));
            }
        })
        .response
        .on_hover_text(tr("The clip's scale: notes outside it are shaded"));
    if scale.is_some() {
        ui.checkbox(snap, tr("Snap to scale")).on_hover_text(tr(
            "Notes entered, moved or transposed land on notes of the scale; ↑↓ and ±1 move by a step of it",
        ));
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
        RichText::new(tr(
            "Applies to the selected notes, or to every note when none is selected",
        ))
        .small()
        .color(theme::TEXT_DIM),
    );
    ui.horizontal(|ui| {
        pick(
            ui,
            tr("Humanize"),
            tr("Moves notes and changes their velocity a little, at random"),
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
                .prefix(tr("vel ±")),
        );
    });
    ui.separator();
    ui.horizontal(|ui| {
        pick(
            ui,
            tr("Set Velocity"),
            tr("Every note at this velocity"),
            Tool::Velocity(VelocityChange::Set(t.velocity)),
        );
        ui.add(egui::DragValue::new(&mut t.velocity).range(1..=127));
    });
    ui.horizontal(|ui| {
        pick(
            ui,
            tr("Scale Velocity"),
            tr("Multiplies every velocity"),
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
            tr("Velocity Ramp"),
            tr("From the first velocity at the earliest note to the second at the latest"),
            Tool::Velocity(VelocityChange::Ramp(from, to)),
        );
        ui.add(egui::DragValue::new(&mut t.ramp.0).range(1..=127));
        ui.label("→");
        ui.add(egui::DragValue::new(&mut t.ramp.1).range(1..=127));
    });
    ui.separator();
    pick(
        ui,
        tr("Legato"),
        tr("Each note lasts until the next one starts"),
        Tool::Legato,
    );
    pick(
        ui,
        tr("Fixed Length"),
        tr("Every note as long as the New notes length"),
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
        _ => tr("1 bar"),
    }
}

/// The name of what the lane under the notes shows: `c`'s values, or the velocities.
fn lane_label(c: Option<Controller>) -> &'static str {
    match c {
        None => tr("Velocity"),
        Some(Controller::PitchBend) => tr("Pitch Bend"),
        Some(Controller::Modulation) => tr("Modulation"),
        Some(Controller::Sustain) => tr("Sustain Pedal"),
    }
}

/// The lane of MIDI clip `clip_id`'s controller `c` under its notes: a line holding each value to
/// the next point. Click to add a point (on the grid), drag one to move it, double- or
/// right-click it to remove it.
#[allow(clippy::too_many_arguments)]
fn controller_lane(
    app: &mut App,
    ui: &mut Ui,
    clip_id: Id,
    c: Controller,
    lane: Rect,
    response: &egui::Response,
    x_of: &dyn Fn(f64) -> f32,
    beat_of: &dyn Fn(f32) -> f64,
    snap: &dyn Fn(f64) -> f64,
) {
    let Some(ClipKind::Midi(m)) = app.session.project.clip(clip_id).map(|c| &c.kind) else {
        return;
    };
    let (length, points) = (m.length, m.controls.lane(c).to_vec());
    let low = c.min();
    let span = lane.height() - 4.0;
    let y_of = |v: f32| lane.bottom() - 2.0 - (v - low) / (1.0 - low) * span;
    let value_of = |y: f32| {
        let v = (low + (lane.bottom() - 2.0 - y) / span * (1.0 - low)).clamp(low, 1.0);
        match c {
            // The pedal is up or down; the bend pulls to its middle.
            Controller::Sustain => {
                if v >= 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            Controller::PitchBend if v.abs() < 0.04 => 0.0,
            _ => v,
        }
    };
    let at_of = |x: f32| snap(beat_of(x)).clamp(0.0, length);
    let dots: Vec<Pos2> = points.iter().map(|p| pos2(x_of(p.at), y_of(p.value))).collect();
    let hit = |pos: Pos2| {
        dots.iter()
            .enumerate()
            .map(|(i, d)| (i, d.distance(pos)))
            .filter(|&(_, d)| d <= 7.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };

    let pointer = response.interact_pointer_pos();
    let project = &mut app.session.project;
    if response.drag_started() {
        let origin = ui.input(|i| i.pointer.press_origin());
        app.piano.control_drag = origin.and_then(hit);
    }
    if let (Some(i), Some(pos), true) = (app.piano.control_drag, pointer, response.dragged()) {
        edit::move_control_point(project, clip_id, c, i, at_of(pos.x), value_of(pos.y));
    }
    if response.drag_stopped() {
        app.piano.control_drag = None;
    }
    if let Some(pos) = pointer {
        if response.secondary_clicked() || response.double_clicked() {
            if let Some(i) = hit(pos) {
                edit::remove_control_point(project, clip_id, c, i);
            }
        } else if response.clicked() && hit(pos).is_none() {
            edit::add_control_point(project, clip_id, c, at_of(pos.x), value_of(pos.y));
        }
    }
    let hovered = response.hover_pos().and_then(hit);
    if hovered.is_some() || app.piano.control_drag.is_some() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    } else if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }

    // Drawing, as the points are now.
    let Some(ClipKind::Midi(m)) = app.session.project.clip(clip_id).map(|c| &c.kind) else {
        return;
    };
    let points = m.controls.lane(c);
    let color = theme::ACCENT;
    let painter = ui.painter_at(lane);
    painter.rect_filled(lane, CornerRadius::ZERO, theme::LANE);
    let rest = y_of(0.0);
    painter.line_segment(
        [pos2(lane.left(), rest), pos2(lane.right(), rest)],
        Stroke::new(1.0_f32, theme::GRID_BEAT),
    );
    let end = x_of(length);
    painter.rect_filled(
        Rect::from_min_max(pos2(end, lane.top()), lane.max),
        CornerRadius::ZERO,
        theme::BG.gamma_multiply(0.6),
    );
    let mut line = vec![pos2(x_of(0.0), rest)];
    let mut value = 0.0;
    for p in points.iter().filter(|p| p.at <= length) {
        let x = x_of(p.at);
        line.push(pos2(x, y_of(value)));
        line.push(pos2(x, y_of(p.value)));
        value = p.value;
    }
    line.push(pos2(end, y_of(value)));
    painter.add(egui::Shape::line(line, Stroke::new(1.5_f32, color)));
    for (i, p) in points.iter().enumerate() {
        let at = pos2(x_of(p.at), y_of(p.value));
        let active = hovered == Some(i) || app.piano.control_drag == Some(i);
        painter.circle(
            at,
            if active { 4.0 } else { 3.0 },
            theme::LANE,
            Stroke::new(1.5_f32, color),
        );
        if active {
            let text = match c {
                Controller::PitchBend => {
                    format!("{:+.2} st", p.value as f64 * audio3ditor_types::BEND_SEMITONES)
                }
                Controller::Sustain if p.value >= 0.5 => "▼".into(),
                Controller::Sustain => "▲".into(),
                Controller::Modulation => format!("{:.0}%", p.value * 100.0),
            };
            painter.text(
                at + vec2(6.0, -4.0),
                Align2::LEFT_BOTTOM,
                text,
                theme::font(theme::SIZE_SMALL),
                theme::TEXT,
            );
        }
    }
}

/// The name of a way of stretching, with what it suits.
fn stretch_mode_label(mode: StretchMode) -> &'static str {
    match mode {
        StretchMode::Rhythmic => tr("Rhythmic (drums, voice)"),
        StretchMode::Tonal => tr("Tonal (chords, pads)"),
    }
}
