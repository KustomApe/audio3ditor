use crate::i18n::tr;
use audio3ditor_core::edit;
use audio3ditor_types::{ClickSound, MAX_BEATS_PER_BAR, MAX_BPM, MIN_BPM, Metronome, Project};
use egui::{Button, RichText, Ui, vec2};

use crate::{App, Snap, theme, widgets};

fn bars_beats(project: &Project, beats: f64) -> String {
    let beats = beats.max(0.0);
    let bar = project.bar_at(beats);
    let beat = (beats - bar.start).floor();
    let sixteenth = ((beats - beats.floor()) * 4.0).floor();
    format!(
        "{:>3}.{}.{}",
        bar.index as u64 + 1,
        beat as u64 + 1,
        sixteenth as u64 + 1
    )
}

/// Room kept between the transport's controls and the master controls at the right.
const GAP: f32 = 16.0;

/// A field's name, shown beside it when there is room.
fn caption(ui: &mut Ui, compact: bool, text: &str) {
    if !compact {
        ui.label(RichText::new(text).color(theme::TEXT_DIM));
    }
}

fn clock(secs: f64) -> String {
    let secs = secs.max(0.0);
    let m = (secs / 60.0).floor();
    let s = secs - m * 60.0;
    format!("{:02}:{:06.3}", m as u64, s)
}

pub fn show(app: &mut App, ui: &mut Ui) {
    // The width the whole transport took when last drawn in full. When the window is narrower,
    // it drops the words beside its fields, keeping them as hover text, and narrows the master
    // controls. Measured, so it holds in every language.
    let fit = ui.id().with("transport-full-width");
    let full: Option<f32> = ui.data(|d| d.get_temp(fit));
    let compact = full.is_some_and(|w| w > ui.available_width());
    let left = ui.cursor().left();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let big = |s: &str| RichText::new(s).size(theme::SIZE_BUTTON);
        if ui
            .add(Button::new(big("⏮")).min_size(vec2(34.0, 28.0)))
            .on_hover_text(tr("Go to start (Return)"))
            .clicked()
        {
            app.seek_beats(0.0);
            app.view.scroll_beats = 0.0;
        }
        let playing = app.is_playing();
        let play = Button::new(big(if playing { "⏸" } else { "▶" }))
            .min_size(vec2(40.0, 28.0))
            .selected(playing);
        if ui.add(play).on_hover_text(tr("Play / Stop (Space)")).clicked() {
            app.toggle_play();
        }
        if ui
            .add(Button::new(big("⏹")).min_size(vec2(34.0, 28.0)))
            .on_hover_text(tr("Stop"))
            .clicked()
        {
            app.stop();
        }
        let recording = app.is_recording();
        let rec_text = RichText::new("⏺").size(theme::SIZE_BUTTON).color(if recording {
            theme::RECORD
        } else {
            theme::TEXT
        });
        let rec = Button::new(rec_text)
            .min_size(vec2(34.0, 28.0))
            .selected(recording);
        if ui
            .add(rec)
            .on_hover_text(tr(
                "Record onto the armed audio tracks, each from its input, or the selected track (R)",
            ))
            .clicked()
        {
            app.toggle_record();
        }
        if app.input_open() {
            let level = app.input_level();
            widgets::meter(ui, vec2(10.0, 28.0), level).on_hover_text(tr("Input level"));
        }
        ui.add_space(8.0);

        let counting_in = app.counting_in();
        let p = &app.session.project;
        let secs = app.position_secs();
        let beats = p.secs_to_beats(secs);
        egui::Frame::new()
            .fill(theme::BG)
            .corner_radius(theme::ROUND_FRAME)
            .inner_margin(theme::MARGIN_SLIM)
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(
                        RichText::new(bars_beats(p, beats))
                            .monospace()
                            .size(theme::SIZE_CLOCK)
                            .color(theme::ACCENT),
                    );
                    let (below, color) = if counting_in {
                        (tr("Count-in").to_string(), theme::RECORD)
                    } else {
                        (clock(secs), theme::TEXT_DIM)
                    };
                    ui.label(
                        RichText::new(below)
                            .monospace()
                            .size(theme::SIZE_LABEL)
                            .color(color),
                    );
                });
            });
        ui.add_space(8.0);

        // The tempo in force at the playhead, which a change in the ruler may have set.
        let at = edit::tempo_segment(&app.session.project, beats);
        let p = &mut app.session.project;
        caption(ui, compact, "BPM");
        let mut bpm = p.bpm_at(at);
        let mut field = egui::DragValue::new(&mut bpm)
            .range(MIN_BPM..=MAX_BPM)
            .speed(0.2)
            .fixed_decimals(1);
        if compact {
            field = field.suffix(" BPM");
        }
        if ui
            .add(field)
            .on_hover_text(if at > 0.0 {
                tr("The tempo from the change before the playhead; the ruler shows every change")
            } else {
                tr("The tempo at the start; right-click the ruler to change it later in the song")
            })
            .changed()
        {
            p.set_tempo(at, bpm);
        }
        if ui
            .button(tr("Tap"))
            .on_hover_text(tr("Tap tempo (T): tap in time and the tempo follows"))
            .clicked()
        {
            let now = ui.input(|i| i.time);
            app.tap_tempo(now);
        }
        // The time signature in force at the playhead, which a change in the ruler may have set.
        let beat = app.position_beats();
        let p = &mut app.session.project;
        let from = p.meter_start(beat);
        caption(ui, compact, tr("Beats/bar"));
        let mut n = p.beats_per_bar_at(beat);
        let mut field = egui::DragValue::new(&mut n).range(1..=MAX_BEATS_PER_BAR);
        if compact {
            field = field.suffix("/4");
        }
        if ui
            .add(field)
            .on_hover_text(if from > 0 {
                tr("The time signature from the change before the playhead; the ruler shows every change")
            } else {
                tr("The time signature at the start; right-click the ruler to change it later in the song")
            })
            .changed()
        {
            p.set_meter(from, n);
        }
        ui.add_space(8.0);
        let loop_on = p.looping.enabled;
        let lp =
            Button::new(RichText::new(tr("⟲ Loop")).color(if loop_on { theme::LOOP } else { theme::TEXT }))
                .selected(loop_on);
        if ui
            .add(lp)
            .on_hover_text(tr("Loop (L) · Shift-drag in the ruler to set the region"))
            .clicked()
        {
            p.looping.enabled = !loop_on;
        }
        let punch = Button::new(RichText::new(tr("Punch")).color(if app.punch {
            theme::RECORD
        } else {
            theme::TEXT
        }))
        .selected(app.punch);
        if ui
            .add(punch)
            .on_hover_text(tr(
                "Punch in/out: record only inside the loop range. With Loop on as well, each pass is a take",
            ))
            .clicked()
        {
            app.punch = !app.punch;
        }
        let met = Button::new(tr("♩ Click")).selected(p.metronome);
        let met = ui
            .add(met)
            .on_hover_text(tr("Metronome (K) · right-click for its settings"));
        if met.clicked() {
            p.metronome = !p.metronome;
        }
        met.context_menu(|ui| metronome_menu(ui, &mut p.click));
        ui.add_space(8.0);
        caption(ui, compact, tr("Snap"));
        egui::ComboBox::from_id_salt("snap")
            .width(64.0)
            .selected_text(app.snap.label())
            .show_ui(ui, |ui| {
                for s in Snap::ALL {
                    ui.selectable_value(&mut app.snap, s, s.label());
                }
            })
            .response
            .on_hover_text(tr("Snap"));
        caption(ui, compact, tr("Zoom"));
        ui.scope(|ui| {
            if compact {
                ui.spacing_mut().slider_width = 60.0;
            }
            ui.add(
                egui::Slider::new(&mut app.view.px_per_beat, 4.0..=240.0)
                    .logarithmic(true)
                    .show_value(false),
            )
            .on_hover_text(tr("Zoom"));
        });
        let controls = ui.cursor().left() - left;

        let master = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // When narrow, only the meter: the master fader is in the mixer too.
            let meter = if compact { 80.0 } else { 140.0 };
            widgets::meter(ui, vec2(meter, 14.0), app.master_meter).on_hover_text(tr("Master"));
            if !compact {
                ui.label(RichText::new(tr("Master")).color(theme::TEXT_DIM));
                ui.add(
                    egui::Slider::new(&mut app.session.project.master.volume_db, -60.0..=6.0)
                        .suffix(" dB")
                        .fixed_decimals(1)
                        .show_value(true),
                );
            }
        });
        if !compact {
            let width = controls + GAP + master.response.rect.width();
            ui.data_mut(|d| d.insert_temp(fit, width));
        }
    });
}

fn metronome_menu(ui: &mut Ui, click: &mut Metronome) {
    ui.horizontal(|ui| {
        ui.label(tr("Volume"));
        ui.add(
            egui::Slider::new(&mut click.volume_db, -40.0..=6.0)
                .suffix(" dB")
                .fixed_decimals(1),
        );
    });
    ui.horizontal(|ui| {
        ui.label(tr("Sound"));
        egui::ComboBox::from_id_salt("click-sound")
            .selected_text(click.sound.label())
            .show_ui(ui, |ui| {
                for sound in ClickSound::ALL {
                    ui.selectable_value(&mut click.sound, sound, sound.label());
                }
            });
    });
    ui.checkbox(&mut click.accent, tr("Accent the first beat of each bar"));
    ui.checkbox(&mut click.only_recording, tr("Only while recording"));
    ui.horizontal(|ui| {
        ui.label(tr("Count-in"));
        egui::ComboBox::from_id_salt("count-in")
            .selected_text(count_in_label(click.count_in))
            .show_ui(ui, |ui| {
                for bars in 0..=2 {
                    ui.selectable_value(&mut click.count_in, bars, count_in_label(bars));
                }
            })
            .response
            .on_hover_text(tr(
                "Clicks before recording starts, in the tempo and time signature there",
            ));
    });
}

fn count_in_label(bars: u32) -> String {
    match bars {
        0 => tr("Off").into(),
        1 => tr("1 bar").into(),
        n => trf!("{n} bars", n = n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_positions() {
        let mut p = Project::default();
        assert_eq!(bars_beats(&p, 0.0), "  1.1.1");
        assert_eq!(bars_beats(&p, 5.75), "  2.2.4");
        // Three beats a bar from bar 2: bar 3 starts on beat 7.
        p.set_meter(1, 3);
        assert_eq!(bars_beats(&p, 7.0), "  3.1.1");
        assert_eq!(bars_beats(&p, 6.5), "  2.3.3");
        assert_eq!(clock(83.5), "01:23.500");
    }
}
