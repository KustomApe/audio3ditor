//! Channel strips: volume, pan, mute/solo, meters and insert effects, plus the master bus.

use audio3ditor_types::{Effect, EffectKind, TrackKind};
use egui::{CornerRadius, RichText, Ui, vec2};

use crate::{App, theme, widgets};

const STRIP_W: f32 = 176.0;

pub fn show(app: &mut App, ui: &mut Ui) {
    egui::ScrollArea::horizontal()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                let mut select = None;
                let count = app.session.project.tracks.len();
                for i in 0..count {
                    let id = app.session.project.tracks[i].id;
                    let meter = app.track_meters.get(&id).copied().unwrap_or_default();
                    let selected = app.selected_track == Some(id);
                    let track = &mut app.session.project.tracks[i];
                    let color = theme::track_color(track.color);
                    let r = strip(ui, selected, |ui| {
                        ui.horizontal(|ui| {
                            let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot.center(), 5.0, color);
                            ui.label(RichText::new(&track.name).strong());
                            ui.label(
                                RichText::new(match (&track.kind, &track.plugin) {
                                    (TrackKind::Audio, _) => "audio",
                                    (_, None) => "synth",
                                    (_, Some(p)) => match p.engine {
                                        audio3ditor_types::PluginEngine::Drums(_) => "drums",
                                        audio3ditor_types::PluginEngine::Guitar(_) => "guitar",
                                    },
                                })
                                .small()
                                .color(theme::TEXT_DIM),
                            );
                        });
                        fader(ui, &mut track.volume_db, &mut track.pan, meter);
                        ui.horizontal(|ui| {
                            let on = track.mute;
                            ui.toggle_value(
                                &mut track.mute,
                                RichText::new("M").color(if on { theme::MUTE } else { theme::TEXT }),
                            )
                            .on_hover_text("Mute");
                            let on = track.solo;
                            ui.toggle_value(
                                &mut track.solo,
                                RichText::new("S").color(if on { theme::SOLO } else { theme::TEXT }),
                            )
                            .on_hover_text("Solo");
                            if track.kind == TrackKind::Audio {
                                let on = track.armed;
                                ui.toggle_value(
                                    &mut track.armed,
                                    RichText::new("R").color(if on { theme::RECORD } else { theme::TEXT }),
                                )
                                .on_hover_text("Arm for recording");
                            }
                        });
                        ui.separator();
                        effects(ui, &mut track.effects, ("track", id));
                    });
                    if r.clicked() {
                        select = Some(id);
                    }
                }
                let master = app.master_meter;
                let m = &mut app.session.project.master;
                strip(ui, false, |ui| {
                    ui.label(RichText::new("Master").strong());
                    let mut pan = 0.0;
                    fader(ui, &mut m.volume_db, &mut pan, master);
                    ui.add_space(22.0);
                    ui.separator();
                    effects(ui, &mut m.effects, ("master", 0));
                });
                if let Some(id) = select {
                    app.selected_track = Some(id);
                }
            });
        });
}

fn strip(ui: &mut Ui, selected: bool, add: impl FnOnce(&mut Ui)) -> egui::Response {
    let frame = egui::Frame::new()
        .fill(if selected {
            theme::LANE_SELECTED
        } else {
            theme::LANE
        })
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::same(6));
    let inner = frame.show(ui, |ui| {
        ui.set_width(STRIP_W);
        ui.vertical(|ui| {
            egui::ScrollArea::vertical()
                .id_salt(ui.next_auto_id())
                .max_height(ui.available_height())
                .show(ui, add);
        });
    });
    ui.interact(
        inner.response.rect,
        inner.response.id.with("strip"),
        egui::Sense::click(),
    )
}

fn fader(ui: &mut Ui, volume_db: &mut f32, pan: &mut f32, meter: [f32; 2]) {
    ui.horizontal(|ui| {
        let slider = egui::Slider::new(volume_db, -60.0..=6.0)
            .vertical()
            .show_value(false);
        ui.spacing_mut().slider_width = 110.0;
        ui.add(slider)
            .on_hover_text("Volume · double-click the knob for 0 dB");
        widgets::meter(ui, vec2(14.0, 110.0), meter);
        ui.vertical(|ui| {
            ui.label(RichText::new(format!("{volume_db:.1} dB")).small());
            if ui.small_button("Reset").clicked() {
                *volume_db = 0.0;
            }
            widgets::knob(ui, pan, -1.0..=1.0, 0.0, "Pan", |v| {
                if v.abs() < 0.01 {
                    "C".into()
                } else if v < 0.0 {
                    format!("L{:.0}", -v * 100.0)
                } else {
                    format!("R{:.0}", v * 100.0)
                }
            });
        });
    });
}

fn effects(ui: &mut Ui, list: &mut Vec<Effect>, salt: (&str, u64)) {
    let mut remove = None;
    let mut swap = None;
    let count = list.len();
    for (i, fx) in list.iter_mut().enumerate() {
        let id = ui.make_persistent_id((salt, i, fx.kind.name()));
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
            .show_header(ui, |ui| {
                ui.checkbox(&mut fx.enabled, "").on_hover_text("Bypass");
                ui.label(RichText::new(fx.kind.name()).color(if fx.enabled {
                    theme::TEXT
                } else {
                    theme::TEXT_DIM
                }));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").on_hover_text("Remove").clicked() {
                        remove = Some(i);
                    }
                    if i + 1 < count && ui.small_button("↓").clicked() {
                        swap = Some((i, i + 1));
                    }
                    if i > 0 && ui.small_button("↑").clicked() {
                        swap = Some((i, i - 1));
                    }
                });
            })
            .body(|ui| params(ui, &mut fx.kind));
    }
    if let Some(i) = remove {
        list.remove(i);
    }
    if let Some((a, b)) = swap {
        list.swap(a, b);
    }
    ui.menu_button("＋ Effect", |ui| {
        for kind in EffectKind::defaults() {
            if ui.button(kind.name()).clicked() {
                list.push(Effect { enabled: true, kind });
                ui.close_menu();
            }
        }
    });
}

fn params(ui: &mut Ui, kind: &mut EffectKind) {
    let db = |v: f32| format!("{v:+.1} dB");
    let pct = |v: f32| format!("{:.0}%", v * 100.0);
    let ms = |v: f32| format!("{v:.0} ms");
    ui.horizontal_wrapped(|ui| match kind {
        EffectKind::Eq {
            low_db,
            mid_hz,
            mid_db,
            mid_q,
            high_db,
        } => {
            widgets::knob(ui, low_db, -18.0..=18.0, 0.0, "Low", db);
            let mut f = mid_hz.log10();
            if widgets::knob(ui, &mut f, 2.0..=4.0, 3.0, "Mid Hz", |v| {
                format!("{:.0} Hz", 10f32.powf(v))
            })
            .changed()
            {
                *mid_hz = 10f32.powf(f);
            }
            widgets::knob(ui, mid_db, -18.0..=18.0, 0.0, "Mid", db);
            widgets::knob(ui, mid_q, 0.2..=6.0, 0.7, "Q", |v| format!("{v:.2}"));
            widgets::knob(ui, high_db, -18.0..=18.0, 0.0, "High", db);
        }
        EffectKind::Compressor {
            threshold_db,
            ratio,
            attack_ms,
            release_ms,
            makeup_db,
        } => {
            widgets::knob(ui, threshold_db, -60.0..=0.0, -18.0, "Thresh", db);
            widgets::knob(ui, ratio, 1.0..=20.0, 4.0, "Ratio", |v| format!("{v:.1}:1"));
            widgets::knob(ui, attack_ms, 0.1..=100.0, 10.0, "Attack", ms);
            widgets::knob(ui, release_ms, 10.0..=1000.0, 120.0, "Release", ms);
            widgets::knob(ui, makeup_db, 0.0..=24.0, 0.0, "Makeup", db);
        }
        EffectKind::Delay {
            time_ms,
            feedback,
            mix,
        } => {
            widgets::knob(ui, time_ms, 10.0..=2000.0, 375.0, "Time", ms);
            widgets::knob(ui, feedback, 0.0..=0.95, 0.35, "Feedback", pct);
            widgets::knob(ui, mix, 0.0..=1.0, 0.25, "Mix", pct);
        }
        EffectKind::Reverb { room, damping, mix } => {
            widgets::knob(ui, room, 0.0..=1.0, 0.7, "Room", pct);
            widgets::knob(ui, damping, 0.0..=1.0, 0.4, "Damping", pct);
            widgets::knob(ui, mix, 0.0..=1.0, 0.25, "Mix", pct);
        }
        EffectKind::Distortion { drive, mix } => {
            widgets::knob(ui, drive, 1.0..=30.0, 4.0, "Drive", |v| format!("{v:.1}×"));
            widgets::knob(ui, mix, 0.0..=1.0, 0.5, "Mix", pct);
        }
    });
}
