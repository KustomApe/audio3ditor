//! Channel strips: volume, pan, mute/solo, meters, insert effects and sends; effect-return buses;
//! and the master bus with its loudness meter and mastering presets.

use crate::i18n::{tr, translate};
use audio3ditor_core::edit;
use audio3ditor_core::mixing::{self, BusPreset, DEFAULT_SEND_DB, MasteringPreset};
use audio3ditor_dsp::LoudnessReading;
use audio3ditor_types::{
    AmpModel, Automatable, AutomationParam, Cabinet, Effect, EffectKind, FilterMode, Id, LfoShape,
    ModulationMode, Strip, TrackKind, TrackSend,
};
use egui::{Color32, CornerRadius, Rect, RichText, Ui, vec2};

use crate::{App, automation, theme, widgets};

const STRIP_W: f32 = 176.0;

/// A change that needs the whole project, made after the strips are drawn.
enum Action {
    Select(Id),
    AddSend { track: Id, bus: Id },
    AddBus(BusPreset),
    RemoveBus(Id),
    Master(MasteringPreset),
    ShowLane(Strip, AutomationParam, bool),
}

/// The fader's and pan's values now, where automation moves them.
fn mix_automated(strip: &dyn Automatable, position: f64) -> [Option<f32>; 2] {
    AutomationParam::MIX.map(|param| {
        (strip.control(param).is_some() && strip.is_automated(param))
            .then(|| strip.automated(param, position))
    })
}

/// Which of `strip`'s effects have settings that follow automation.
fn automated_effects(strip: &dyn Automatable) -> Vec<bool> {
    (0..strip.chain().len())
        .map(|slot| strip.automates_effect(slot))
        .collect()
}

/// Removes or moves an effect of `strip`, taking its lanes with it.
fn apply_chain(edit: Option<ChainEdit>, strip: &mut dyn Automatable) {
    match edit {
        Some(ChainEdit::Remove(i)) => strip.remove_effect(i),
        Some(ChainEdit::Swap(a, b)) => strip.swap_effects(a, b),
        None => {}
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let mut action = None;
    let position = app.position_beats();
    egui::ScrollArea::horizontal()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                let buses: Vec<(Id, String)> = app
                    .session
                    .project
                    .buses
                    .iter()
                    .map(|b| (b.id, b.name.clone()))
                    .collect();
                let count = app.session.project.tracks.len();
                let input_count = app.input_channel_count();
                // The tracks a compressor can listen to: on a track, those that don't loop back.
                let all_tracks: Vec<(Id, String)> = app
                    .session
                    .project
                    .tracks
                    .iter()
                    .map(|t| (t.id, t.name.clone()))
                    .collect();
                // Where each folder's strips and its tracks' are, to mark them as one group.
                let mut groups: Vec<(Id, Color32, Rect)> = Vec::new();
                for i in 0..count {
                    let id = app.session.project.tracks[i].id;
                    // The tracks of a folded folder are folded away here too.
                    let (hidden, group) = {
                        let p = &app.session.project;
                        let t = &p.tracks[i];
                        let folder = if t.kind == TrackKind::Folder {
                            Some(t)
                        } else {
                            p.folder_of(t)
                        };
                        (p.hidden(t), folder.map(|f| (f.id, theme::track_color(f.color))))
                    };
                    if hidden {
                        continue;
                    }
                    let keys: Vec<(Id, String)> = {
                        let p = &app.session.project;
                        all_tracks
                            .iter()
                            .filter(|(t, _)| !p.sidechain_loops(id, *t))
                            .cloned()
                            .collect()
                    };
                    let meter = app.track_meters.get(&id).copied().unwrap_or_default();
                    let selected = app.selected_track == Some(id);
                    let track = &mut app.session.project.tracks[i];
                    let color = theme::track_color(track.color);
                    let r = strip(ui, selected, |ui| {
                        ui.horizontal(|ui| {
                            if track.kind == TrackKind::Folder {
                                let (arrow, tip) = if track.collapsed {
                                    ("▶", tr("Show the folder's tracks"))
                                } else {
                                    ("▼", tr("Hide the folder's tracks"))
                                };
                                if ui.small_button(arrow).on_hover_text(tip).clicked() {
                                    track.collapsed = !track.collapsed;
                                }
                            }
                            dot(ui, color);
                            ui.label(RichText::new(&track.name).strong());
                            ui.label(
                                RichText::new(match (&track.kind, &track.plugin) {
                                    (TrackKind::Audio, _) => "audio",
                                    (TrackKind::Folder, _) => "folder",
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
                        let automated = mix_automated(&*track, position);
                        fader(ui, &mut track.volume_db, &mut track.pan, meter, automated);
                        ui.horizontal(|ui| {
                            let on = track.mute;
                            ui.toggle_value(
                                &mut track.mute,
                                RichText::new("M").color(if on { theme::MUTE } else { theme::TEXT }),
                            )
                            .on_hover_text(tr("Mute"));
                            let on = track.solo;
                            ui.toggle_value(
                                &mut track.solo,
                                RichText::new("S").color(if on { theme::SOLO } else { theme::TEXT }),
                            )
                            .on_hover_text(tr("Solo"));
                            // A folder records nothing of its own.
                            if track.kind != TrackKind::Folder {
                                let on = track.armed;
                                ui.toggle_value(
                                    &mut track.armed,
                                    RichText::new("R").color(if on { theme::RECORD } else { theme::TEXT }),
                                )
                                .on_hover_text(tr("Arm for recording"));
                            }
                            if track.kind == TrackKind::Audio {
                                let on = track.monitor;
                                ui.toggle_value(
                                    &mut track.monitor,
                                    RichText::new("I").color(if on { theme::ACCENT } else { theme::TEXT }),
                                )
                                .on_hover_text(tr(
                                    "Monitor the input: hear it through the track while it is armed",
                                ));
                                ui.menu_button(RichText::new(track.input.label()).small(), |ui| {
                                    widgets::input_choices(ui, &mut track.input, input_count);
                                })
                                .response
                                .on_hover_text(tr("Input channels"));
                            }
                        });
                        ui.separator();
                        if track.frozen.is_some() {
                            ui.label(RichText::new(tr("❄ Frozen")).small().color(theme::ACCENT))
                                .on_hover_text(tr("Unfreeze the track to change its effects"));
                        } else {
                            let automated = automated_effects(&*track);
                            let edit = effects(ui, &mut track.effects, ("track", id), &keys, &automated);
                            apply_chain(edit, track);
                        }
                        if !buses.is_empty() {
                            ui.separator();
                            if let Some(bus) = sends(ui, &mut track.sends, &buses) {
                                action = Some(Action::AddSend { track: id, bus });
                            }
                        }
                    });
                    if r.clicked() {
                        action = Some(Action::Select(id));
                    }
                    if let Some((folder, color)) = group {
                        match groups.last_mut() {
                            Some((f, _, rect)) if *f == folder => *rect = rect.union(r.rect),
                            _ => groups.push((folder, color, r.rect)),
                        }
                    }
                }
                // A bar in the folder's color across the top of its strips.
                for (_, color, rect) in groups {
                    let bar = Rect::from_min_max(rect.left_top(), egui::pos2(rect.right(), rect.top() + 3.0));
                    ui.painter().rect_filled(bar, CornerRadius::same(1), color);
                }
                for bus in &mut app.session.project.buses {
                    let meter = app.track_meters.get(&bus.id).copied().unwrap_or_default();
                    let id = bus.id;
                    strip(ui, false, |ui| {
                        ui.horizontal(|ui| {
                            dot(ui, theme::track_color(bus.color));
                            ui.add(egui::TextEdit::singleline(&mut bus.name).desired_width(96.0))
                                .on_hover_text(tr("Bus name"));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .small_button("×")
                                    .on_hover_text(tr("Delete the bus and the sends to it"))
                                    .clicked()
                                {
                                    action = Some(Action::RemoveBus(id));
                                }
                            });
                        });
                        let automated = mix_automated(&*bus, position);
                        fader(ui, &mut bus.volume_db, &mut bus.pan, meter, automated);
                        ui.horizontal(|ui| {
                            let on = bus.mute;
                            ui.toggle_value(
                                &mut bus.mute,
                                RichText::new("M").color(if on { theme::MUTE } else { theme::TEXT }),
                            )
                            .on_hover_text(tr("Mute"));
                            if let Some((param, on)) = automation::menu(ui, &*bus) {
                                action = Some(Action::ShowLane(Strip::Bus(id), param, on));
                            }
                        });
                        ui.separator();
                        let automated = automated_effects(&*bus);
                        let edit = effects(ui, &mut bus.effects, ("bus", id), &all_tracks, &automated);
                        apply_chain(edit, bus);
                    });
                }
                ui.vertical(|ui| {
                    ui.menu_button(tr("＋ Bus"), |ui| {
                        for preset in BusPreset::ALL {
                            if ui.button(preset.label()).clicked() {
                                action = Some(Action::AddBus(preset));
                                ui.close_menu();
                            }
                        }
                    })
                    .response
                    .on_hover_text(tr("Add an effect return that tracks can send to"));
                });
                let master = app.master_meter;
                let loudness = app.loudness;
                let m = &mut app.session.project.master;
                strip(ui, false, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr("Master")).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.menu_button(tr("Mastering"), |ui| {
                                for preset in MasteringPreset::ALL {
                                    if ui
                                        .button(preset.label())
                                        .on_hover_text(preset.description())
                                        .clicked()
                                    {
                                        action = Some(Action::Master(preset));
                                        ui.close_menu();
                                    }
                                }
                            })
                            .response
                            .on_hover_text(tr("Replace the master effects with a mastering chain"));
                        });
                    });
                    let mut pan = 0.0;
                    let automated = mix_automated(&*m, position);
                    fader(ui, &mut m.volume_db, &mut pan, master, automated);
                    if let Some((param, on)) = automation::menu(ui, &*m) {
                        action = Some(Action::ShowLane(Strip::Master, param, on));
                    }
                    loudness_panel(ui, loudness);
                    ui.separator();
                    let automated = automated_effects(&*m);
                    let edit = effects(ui, &mut m.effects, ("master", 0), &all_tracks, &automated);
                    apply_chain(edit, m);
                });
            });
        });
    let project = &mut app.session.project;
    match action {
        Some(Action::Select(id)) => app.selected_track = Some(id),
        Some(Action::AddSend { track, bus }) => {
            mixing::add_send(project, track, bus);
        }
        Some(Action::AddBus(preset)) => {
            let id = mixing::add_bus(project, preset);
            // Send the selected track to a new bus straight away.
            if let Some(track) = app.selected_track {
                mixing::add_send(project, track, id);
            }
        }
        Some(Action::RemoveBus(id)) => project.remove_bus(id),
        Some(Action::Master(preset)) => mixing::apply_mastering(project, preset),
        Some(Action::ShowLane(strip, param, on)) => edit::show_automation(project, strip, param, on),
        None => {}
    }
}

fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 5.0, color);
}

fn fmt_lufs(v: f32) -> String {
    if v.is_finite() {
        format!("{v:.1}")
    } else {
        "–".into()
    }
}

/// Momentary, short-term and integrated loudness and the peak since playback started.
fn loudness_panel(ui: &mut Ui, r: LoudnessReading) {
    egui::Grid::new("loudness")
        .num_columns(2)
        .spacing([10.0, 1.0])
        .show(ui, |ui| {
            let row = |ui: &mut Ui, label: &str, tip: &str, value: String, color: Color32| {
                ui.label(RichText::new(label).small().color(theme::TEXT_DIM))
                    .on_hover_text(tip);
                ui.label(RichText::new(value).small().monospace().color(color));
                ui.end_row();
            };
            row(
                ui,
                tr("Momentary"),
                tr("Loudness over the last 400 ms"),
                format!("{} LUFS", fmt_lufs(r.momentary)),
                theme::TEXT,
            );
            row(
                ui,
                tr("Short-term"),
                tr("Loudness over the last 3 s"),
                format!("{} LUFS", fmt_lufs(r.short_term)),
                theme::TEXT,
            );
            row(
                ui,
                tr("Integrated"),
                tr("Gated loudness since playback started (EBU R128)"),
                format!("{} LUFS", fmt_lufs(r.integrated)),
                theme::ACCENT,
            );
            row(
                ui,
                "Peak",
                tr("Highest sample since playback started; keep it under −1 dB for streaming"),
                format!("{} dB", fmt_lufs(r.peak_db)),
                if r.peak_db > -1.0 {
                    theme::METER_HIGH
                } else {
                    theme::TEXT
                },
            );
        });
}

/// The track's sends, one knob per bus. Returns a bus picked from the add menu.
fn sends(ui: &mut Ui, list: &mut Vec<TrackSend>, buses: &[(Id, String)]) -> Option<Id> {
    ui.label(RichText::new(tr("Sends")).small().color(theme::TEXT_DIM));
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        for (i, send) in list.iter_mut().enumerate() {
            let Some((_, name)) = buses.iter().find(|(id, _)| *id == send.bus) else {
                continue;
            };
            ui.vertical(|ui| {
                widgets::knob(ui, &mut send.level_db, -60.0..=6.0, DEFAULT_SEND_DB, name, |v| {
                    format!("{v:+.1} dB")
                });
                ui.horizontal(|ui| {
                    ui.toggle_value(&mut send.pre_fader, RichText::new(tr("Pre")).small())
                        .on_hover_text(tr("Pre-fader: the track's volume and pan don't change the send"));
                    if ui
                        .small_button("×")
                        .on_hover_text(tr("Remove the send"))
                        .clicked()
                    {
                        remove = Some(i);
                    }
                });
            });
        }
    });
    if let Some(i) = remove {
        list.remove(i);
    }
    let mut add = None;
    let free: Vec<_> = buses
        .iter()
        .filter(|(id, _)| !list.iter().any(|s| s.bus == *id))
        .collect();
    if !free.is_empty() {
        ui.menu_button(tr("＋ Send"), |ui| {
            for (id, name) in free {
                if ui.button(name).clicked() {
                    add = Some(*id);
                    ui.close_menu();
                }
            }
        });
    }
    add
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
    // The strip's own click (which selects the track) is registered below the widgets inside it,
    // so its buttons and menus still get their clicks.
    ui.scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
        frame.show(ui, |ui| {
            ui.set_width(STRIP_W);
            ui.vertical(|ui| {
                egui::ScrollArea::vertical()
                    .id_salt(ui.next_auto_id())
                    .max_height(ui.available_height())
                    .show(ui, add);
            });
        });
    })
    .response
}

/// A volume fader, meter and pan knob. `automated` holds the volume and pan where their
/// automation has them now, for a track whose lanes have points: those controls then show it and
/// can't be moved.
fn fader(ui: &mut Ui, volume_db: &mut f32, pan: &mut f32, meter: [f32; 2], automated: [Option<f32>; 2]) {
    let [mut auto_volume, mut auto_pan] = automated;
    ui.horizontal(|ui| {
        let volume_db = auto_volume.as_mut().unwrap_or(volume_db);
        ui.add_enabled_ui(automated[0].is_none(), |ui| {
            let slider = egui::Slider::new(&mut *volume_db, -60.0..=6.0)
                .vertical()
                .show_value(false);
            ui.spacing_mut().slider_width = 110.0;
            ui.add(slider)
                .on_hover_text(tr("Volume · double-click the knob for 0 dB"))
                .on_disabled_hover_text(tr("The volume follows its automation"));
        });
        widgets::meter(ui, vec2(14.0, 110.0), meter);
        ui.vertical(|ui| {
            let auto = if automated[0].is_some() { "A " } else { "" };
            ui.label(RichText::new(format!("{auto}{volume_db:.1} dB")).small());
            if ui
                .add_enabled(automated[0].is_none(), egui::Button::new(tr("Reset")).small())
                .clicked()
            {
                *volume_db = 0.0;
            }
            let pan = auto_pan.as_mut().unwrap_or(pan);
            ui.add_enabled_ui(automated[1].is_none(), |ui| {
                widgets::knob(ui, pan, -1.0..=1.0, 0.0, "Pan", |v| {
                    if v.abs() < 0.01 {
                        "C".into()
                    } else if v < 0.0 {
                        format!("L{:.0}", -v * 100.0)
                    } else {
                        format!("R{:.0}", v * 100.0)
                    }
                });
            })
            .response
            .on_disabled_hover_text(tr("The pan follows its automation"));
        });
    });
}

/// The effects of a track, bus or the master; compressors can listen to one of `keys`.
/// A change to the order of an effect chain, which the caller makes so automation can follow it.
enum ChainEdit {
    Remove(usize),
    Swap(usize, usize),
}

/// The effect chain `list`. `automated` says which effects have settings that follow automation.
/// Removing or moving an effect is returned rather than made.
fn effects(
    ui: &mut Ui,
    list: &mut Vec<Effect>,
    salt: (&str, u64),
    keys: &[(Id, String)],
    automated: &[bool],
) -> Option<ChainEdit> {
    let mut remove = None;
    let mut swap = None;
    let count = list.len();
    for (i, fx) in list.iter_mut().enumerate() {
        let id = ui.make_persistent_id((salt, i, fx.kind.name()));
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
            .show_header(ui, |ui| {
                ui.checkbox(&mut fx.enabled, "").on_hover_text(tr("Bypass"));
                let text = RichText::new(fx.kind.name()).color(if fx.enabled {
                    theme::TEXT
                } else {
                    theme::TEXT_DIM
                });
                // The buttons go first so the name gets the space left and is cut, not covered.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").on_hover_text(tr("Remove")).clicked() {
                        remove = Some(i);
                    }
                    if i + 1 < count && ui.small_button("↓").clicked() {
                        swap = Some((i, i + 1));
                    }
                    if i > 0 && ui.small_button("↑").clicked() {
                        swap = Some((i, i - 1));
                    }
                    if automated.get(i).copied().unwrap_or(false) {
                        ui.label(RichText::new("A").small().color(theme::ACCENT))
                            .on_hover_text(
                                "Automation moves some of its settings: their knobs do nothing while \
                             their lanes have points",
                            );
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(text).truncate())
                            .on_hover_text(fx.kind.name());
                    });
                });
            })
            .body(|ui| params(ui, &mut fx.kind, keys));
    }
    ui.menu_button(tr("＋ Effect"), |ui| {
        for kind in EffectKind::defaults() {
            if ui.button(kind.name()).clicked() {
                list.push(Effect { enabled: true, kind });
                ui.close_menu();
            }
        }
    });
    remove
        .map(ChainEdit::Remove)
        .or(swap.map(|(a, b)| ChainEdit::Swap(a, b)))
}

/// A knob for a frequency, turned on a log scale.
fn log_knob(ui: &mut Ui, hz: &mut f32, range: std::ops::RangeInclusive<f32>, default: f32, label: &str) {
    let mut f = hz.log10();
    let range = range.start().log10()..=range.end().log10();
    if widgets::knob(ui, &mut f, range, default.log10(), label, |v| {
        format!("{:.0} Hz", 10f32.powf(v))
    })
    .changed()
    {
        *hz = 10f32.powf(f);
    }
}

/// Note lengths a tempo-synced LFO can take a cycle over, in beats.
const SYNC_BEATS: [(f32, &str); 8] = [
    (0.25, "1/16"),
    (1.0 / 3.0, "1/8T"),
    (0.5, "1/8"),
    (2.0 / 3.0, "1/4T"),
    (1.0, "1/4"),
    (2.0, "1/2"),
    (4.0, "1 bar"),
    (8.0, "2 bars"),
];

/// A drop-down of `options`, each with its label.
fn choice<T: Copy + PartialEq>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) {
    let selected = options.iter().find(|(v, _)| v == value).map_or("", |(_, l)| *l);
    egui::ComboBox::from_id_salt(ui.next_auto_id())
        .selected_text(selected)
        .show_ui(ui, |ui| {
            for &(v, label) in options {
                ui.selectable_value(value, v, label);
            }
        });
}

/// Which track a compressor listens to: its own input, or one of `keys`.
fn sidechain_choice(ui: &mut Ui, sidechain: &mut Option<Id>, keys: &[(Id, String)]) {
    let mut options: Vec<(Option<Id>, &str)> = vec![(None, tr("Own input"))];
    options.extend(keys.iter().map(|(id, name)| (Some(*id), name.as_str())));
    ui.vertical(|ui| {
        ui.label(RichText::new(tr("Sidechain")).small().color(theme::TEXT_DIM))
            .on_hover_text(
                tr("The track whose sound drives the compressor, to duck under a kick. A muted track still works."),
            );
        choice(ui, sidechain, &options);
    });
}

fn params(ui: &mut Ui, kind: &mut EffectKind, keys: &[(Id, String)]) {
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
            sidechain,
        } => {
            widgets::knob(ui, threshold_db, -60.0..=0.0, -18.0, "Thresh", db);
            widgets::knob(ui, ratio, 1.0..=20.0, 4.0, "Ratio", |v| format!("{v:.1}:1"));
            widgets::knob(ui, attack_ms, 0.1..=100.0, 10.0, "Attack", ms);
            widgets::knob(ui, release_ms, 10.0..=1000.0, 120.0, "Release", ms);
            widgets::knob(ui, makeup_db, 0.0..=24.0, 0.0, "Makeup", db);
            sidechain_choice(ui, sidechain, keys);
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
        EffectKind::Multiband {
            low_hz,
            high_hz,
            threshold_db,
            ratio,
            attack_ms,
            release_ms,
            makeup_db,
            sidechain,
        } => {
            log_knob(ui, low_hz, 40.0..=1000.0, 200.0, "Low/Mid");
            log_knob(ui, high_hz, 500.0..=16000.0, 3000.0, "Mid/High");
            for (band, label) in ["Low thr", "Mid thr", "High thr"].into_iter().enumerate() {
                widgets::knob(ui, &mut threshold_db[band], -60.0..=0.0, -18.0, label, db);
            }
            widgets::knob(ui, ratio, 1.0..=10.0, 2.5, "Ratio", |v| format!("{v:.1}:1"));
            widgets::knob(ui, attack_ms, 0.1..=100.0, 20.0, "Attack", ms);
            widgets::knob(ui, release_ms, 10.0..=1000.0, 200.0, "Release", ms);
            widgets::knob(ui, makeup_db, 0.0..=12.0, 0.0, "Makeup", db);
            sidechain_choice(ui, sidechain, keys);
        }
        EffectKind::StereoWidth { width } => {
            widgets::knob(ui, width, 0.0..=2.0, 1.0, "Width", pct);
        }
        EffectKind::Limiter {
            gain_db,
            ceiling_db,
            release_ms,
        } => {
            widgets::knob(ui, gain_db, 0.0..=24.0, 0.0, "Gain", db);
            widgets::knob(ui, ceiling_db, -12.0..=0.0, -1.0, "Ceiling", db);
            widgets::knob(ui, release_ms, 1.0..=1000.0, 80.0, "Release", ms);
        }
        EffectKind::Amp {
            model,
            gain,
            bass_db,
            mid_db,
            treble_db,
            presence_db,
            cabinet,
            mic,
            gate_db,
            level_db,
        } => {
            ui.vertical(|ui| {
                egui::ComboBox::from_id_salt(ui.next_auto_id())
                    .selected_text(model.label())
                    .show_ui(ui, |ui| {
                        for m in AmpModel::ALL {
                            ui.selectable_value(model, m, m.label());
                        }
                    });
                egui::ComboBox::from_id_salt(ui.next_auto_id())
                    .selected_text(cabinet.label())
                    .show_ui(ui, |ui| {
                        for c in Cabinet::ALL {
                            ui.selectable_value(cabinet, c, c.label());
                        }
                    });
            });
            widgets::knob(ui, gain, 0.0..=1.0, 0.5, "Gain", pct);
            widgets::knob(ui, bass_db, -12.0..=12.0, 0.0, "Bass", db);
            widgets::knob(ui, mid_db, -12.0..=12.0, 0.0, "Mid", db);
            widgets::knob(ui, treble_db, -12.0..=12.0, 0.0, "Treble", db);
            widgets::knob(ui, presence_db, -12.0..=12.0, 0.0, "Presence", db);
            widgets::knob(ui, mic, 0.0..=1.0, 0.3, "Mic", |v| {
                if v < 0.15 {
                    "Centre".into()
                } else if v > 0.85 {
                    "Edge".into()
                } else {
                    pct(v)
                }
            });
            widgets::knob(ui, gate_db, -96.0..=-30.0, -96.0, "Gate", |v| {
                if v <= -95.0 { "Off".into() } else { db(v) }
            });
            widgets::knob(ui, level_db, -24.0..=12.0, 0.0, "Level", db);
        }
        EffectKind::Gate {
            threshold_db,
            attack_ms,
            hold_ms,
            release_ms,
            range_db,
        } => {
            widgets::knob(ui, threshold_db, -80.0..=0.0, -40.0, "Thresh", db);
            widgets::knob(ui, attack_ms, 0.1..=50.0, 1.0, "Attack", |v| format!("{v:.1} ms"));
            widgets::knob(ui, hold_ms, 0.0..=500.0, 50.0, "Hold", ms);
            widgets::knob(ui, release_ms, 5.0..=1000.0, 150.0, "Release", ms);
            widgets::knob(ui, range_db, 0.0..=90.0, 60.0, "Range", |v| format!("{v:.0} dB"));
        }
        EffectKind::Modulation {
            mode,
            rate_hz,
            depth,
            feedback,
            mix,
        } => {
            let modes = ModulationMode::ALL.map(|m| (m, m.label()));
            choice(ui, mode, &modes);
            widgets::knob(ui, rate_hz, 0.05..=10.0, 0.8, "Rate", |v| format!("{v:.2} Hz"));
            widgets::knob(ui, depth, 0.0..=1.0, 0.5, "Depth", pct);
            widgets::knob(ui, feedback, -0.95..=0.95, 0.0, "Feedback", pct);
            widgets::knob(ui, mix, 0.0..=1.0, 0.5, "Mix", pct);
        }
        EffectKind::Filter {
            mode,
            cutoff_hz,
            resonance,
        } => {
            let modes = FilterMode::ALL.map(|m| (m, m.label()));
            choice(ui, mode, &modes);
            log_knob(ui, cutoff_hz, 20.0..=20000.0, 2000.0, "Cutoff");
            widgets::knob(ui, resonance, 0.5..=12.0, 0.707, "Reso", |v| format!("Q {v:.2}"));
        }
        EffectKind::ParametricEq { bands } => crate::eq::editor(ui, bands),
        EffectKind::Tremolo {
            shape,
            sync,
            rate_hz,
            beats,
            depth,
            pan,
        } => {
            ui.vertical(|ui| {
                let shapes = LfoShape::ALL.map(|s| (s, s.label()));
                choice(ui, shape, &shapes);
                choice(ui, pan, &[(false, "Tremolo"), (true, "Auto-pan")]);
                ui.checkbox(sync, tr("Sync to tempo"));
            });
            if *sync {
                ui.vertical(|ui| {
                    ui.label(tr("Cycle"));
                    choice(ui, beats, &SYNC_BEATS.map(|(b, l)| (b, translate(l))));
                });
            } else {
                widgets::knob(ui, rate_hz, 0.1..=20.0, 4.0, "Rate", |v| format!("{v:.2} Hz"));
            }
            widgets::knob(ui, depth, 0.0..=1.0, 0.5, "Depth", pct);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clicks at `at` over a few frames and reports whether the button inside the strip and the
    /// strip itself saw the click.
    fn click_in_strip(at: impl Fn(egui::Rect) -> egui::Pos2) -> (bool, bool) {
        let ctx = egui::Context::default();
        let mut button_rect = egui::Rect::NOTHING;
        let (mut button, mut strip_clicked) = (false, false);
        let mut events: Vec<egui::Event> = Vec::new();
        for frame in 0..6 {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
                ..Default::default()
            };
            if frame == 2 {
                let pos = at(button_rect);
                events = vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ];
            } else if frame == 3 {
                let pos = at(button_rect);
                events = vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }];
            }
            input.events = std::mem::take(&mut events);
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = strip(ui, false, |ui| {
                        let b = ui.button("Inside");
                        button_rect = b.rect;
                        button |= b.clicked();
                        ui.add_space(80.0);
                    });
                    strip_clicked |= r.clicked();
                });
            });
        }
        (button, strip_clicked)
    }

    #[test]
    fn buttons_inside_a_strip_get_their_clicks() {
        let (button, strip) = click_in_strip(|r| r.center());
        assert!(button, "the button inside the strip is clicked");
        assert!(!strip, "the strip doesn't take the button's click");
    }

    #[test]
    fn clicking_a_strip_outside_its_widgets_selects_it() {
        let (button, strip) = click_in_strip(|r| r.left_bottom() + vec2(10.0, 50.0));
        assert!(!button);
        assert!(strip, "empty space in the strip still selects it");
    }
}
