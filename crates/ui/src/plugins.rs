//! Instrument plugins in the window: the Plugins menu, the plugin manager, the instrument picker and
//! the drum kit and guitar panels.

use crate::i18n::tr;
use std::path::{Path, PathBuf};

use audio3ditor_core::plugins::{self, Installed, PACKAGE_EXTENSION};
use audio3ditor_core::{edit, io};
use audio3ditor_types::{DrumKit, DrumSound, Guitar, Id, PluginEngine, Track, TrackKind};
use egui::{Context, RichText, Ui};

use crate::catalog::Browser;
use crate::{App, catalog, theme, widgets};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Installed,
    Browse,
}

/// The installed plugins and where they live, and the download site's catalogue.
pub struct Library {
    pub dir: Option<PathBuf>,
    pub installed: Vec<Installed>,
    pub window: bool,
    pub tab: Tab,
    pub browser: Browser,
}

impl Library {
    /// `catalog_url` is the catalogue address saved last time.
    pub fn new(catalog_url: Option<String>) -> Self {
        let mut lib = Self {
            dir: plugins::default_dir(),
            installed: Vec::new(),
            window: false,
            tab: Tab::Installed,
            browser: Browser::new(catalog_url),
        };
        lib.refresh();
        lib
    }

    pub fn refresh(&mut self) {
        self.installed = self.dir.as_deref().map(plugins::scan).unwrap_or_default();
    }

    fn find(&self, id: &str) -> Option<&Installed> {
        self.installed.iter().find(|p| p.manifest.id == id)
    }
}

pub fn is_package(path: &Path) -> bool {
    io::has_extension(path, &[PACKAGE_EXTENSION])
}

impl App {
    pub(crate) fn install_plugin_dialog(&mut self) {
        if let Some(files) = crate::dialog::modal(|| {
            rfd::FileDialog::new()
                .set_title(tr("Install plugin"))
                .add_filter(tr("Audio3ditor plugin"), &[PACKAGE_EXTENSION])
                .pick_files()
        }) {
            self.install_plugins(&files);
        }
    }

    /// Installs downloaded plugin packages.
    pub(crate) fn install_plugins(&mut self, files: &[PathBuf]) {
        let Some(dir) = self.plugins.dir.clone() else {
            self.status = tr("Couldn't find the plugins folder").into();
            return;
        };
        let mut names = Vec::new();
        for file in files {
            match plugins::install(file, &dir) {
                Ok(p) => names.push(format!("{} {}", p.manifest.name, p.manifest.version)),
                Err(e) => {
                    self.status = trf!(
                        "Couldn't install {display}: {e}",
                        display = file.display(),
                        e = format!("{:#}", e)
                    );
                    self.plugins.refresh();
                    return;
                }
            }
        }
        self.plugins.refresh();
        self.plugins.window = true;
        self.status = trf!("Installed {join}", join = names.join(", "));
    }

    /// Puts installed plugin `id` on `track`, or the built-in synth when `id` is `None`.
    pub(crate) fn set_track_plugin(&mut self, track: Id, id: Option<&str>) {
        let plugin = match id {
            None => None,
            Some(id) => {
                let Some(installed) = self.plugins.find(id) else {
                    return;
                };
                match plugins::instantiate(installed) {
                    Ok(p) => Some(p),
                    Err(e) => {
                        self.status = trf!(
                            "Couldn't load {name}: {e}",
                            name = installed.manifest.name,
                            e = format!("{:#}", e)
                        );
                        return;
                    }
                }
            }
        };
        edit::set_plugin(&mut self.session.project, track, plugin);
    }

    pub(crate) fn new_plugin_track(&mut self, id: &str) {
        let Some(installed) = self.plugins.find(id) else {
            return;
        };
        match plugins::instantiate(installed) {
            Ok(p) => {
                let track = edit::add_plugin_track(&mut self.session.project, p);
                self.selected_track = Some(track);
                self.selection.clear();
            }
            Err(e) => {
                self.status = trf!(
                    "Couldn't load {name}: {e}",
                    name = installed.manifest.name,
                    e = format!("{:#}", e)
                )
            }
        }
    }

    fn selected_instrument(&self) -> Option<Id> {
        self.selected_track.filter(|id| {
            self.session
                .project
                .track(*id)
                .is_some_and(|t| t.kind == TrackKind::Instrument)
        })
    }
}

pub fn menu(app: &mut App, ui: &mut Ui) {
    ui.menu_button(tr("Plugins"), |ui| {
        if ui.button(tr("Install Plugin…")).clicked() {
            ui.close_menu();
            app.install_plugin_dialog();
        }
        if ui.button(tr("Browse Plugins…")).clicked() {
            app.plugins.refresh();
            app.plugins.window = true;
            app.plugins.tab = Tab::Browse;
            ui.close_menu();
        }
        if ui.button(tr("Plugin Manager")).clicked() {
            app.plugins.refresh();
            app.plugins.window = true;
            app.plugins.tab = Tab::Installed;
            ui.close_menu();
        }
        ui.separator();
        if app.plugins.installed.is_empty() {
            ui.label(RichText::new(tr("No plugins installed")).color(theme::TEXT_DIM));
        }
        let mut chosen = None;
        for p in &app.plugins.installed {
            let label = trf!(
                "New {label} Track: {name}",
                label = p.manifest.engine.label(),
                name = p.manifest.name
            );
            if ui.button(label).clicked() {
                chosen = Some(p.manifest.id.clone());
                ui.close_menu();
            }
        }
        if let Some(id) = chosen {
            app.new_plugin_track(&id);
        }
    });
}

enum Action {
    NewTrack(String),
    UseOnTrack(Id, String),
    Remove(String),
    Install,
    Reveal,
}

pub fn manager(app: &mut App, ctx: &Context) {
    catalog::poll(app, ctx);
    if !app.plugins.window {
        return;
    }
    let mut open = true;
    let mut action = None;
    let target = app.selected_instrument();
    let target_name = target
        .and_then(|id| app.session.project.track(id))
        .map(|t| t.name.clone());
    egui::Window::new(tr("Plugins"))
        // The same window whatever the language.
        .id(egui::Id::new("Plugins window"))
        .open(&mut open)
        .default_width(460.0)
        .default_height(380.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut app.plugins.tab, Tab::Installed, tr("Installed"));
                ui.selectable_value(&mut app.plugins.tab, Tab::Browse, tr("Browse"));
            });
            ui.separator();
            if app.plugins.tab == Tab::Browse {
                catalog::browse(app, ui);
                return;
            }
            ui.label(
                "Install drum kits and guitar tones from Browse, or open a downloaded .a3dplugin \
                 file here or drop it on the window.",
            );
            ui.horizontal(|ui| {
                if ui.button(tr("Install Plugin…")).clicked() {
                    action = Some(Action::Install);
                }
                if ui.button(tr("Show Plugins Folder")).clicked() {
                    action = Some(Action::Reveal);
                }
            });
            ui.separator();
            if app.plugins.installed.is_empty() {
                ui.label(RichText::new(tr("No plugins installed yet.")).color(theme::TEXT_DIM));
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                for p in &app.plugins.installed {
                    let m = &p.manifest;
                    ui.group(|ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&m.name).strong());
                            ui.label(
                                RichText::new(format!("{} · {}", m.engine.label(), m.version))
                                    .color(theme::TEXT_DIM),
                            );
                            if !m.author.is_empty() {
                                ui.label(
                                    RichText::new(trf!("by {author}", author = m.author))
                                        .color(theme::TEXT_DIM),
                                );
                            }
                        });
                        if !m.description.is_empty() {
                            ui.label(&m.description);
                        }
                        ui.horizontal(|ui| {
                            if ui.button(tr("New Track")).clicked() {
                                action = Some(Action::NewTrack(m.id.clone()));
                            }
                            if let (Some(track), Some(name)) = (target, &target_name) {
                                if ui.button(trf!("Use on {name}", name = name)).clicked() {
                                    action = Some(Action::UseOnTrack(track, m.id.clone()));
                                }
                            }
                            if ui.button(tr("Remove")).clicked() {
                                action = Some(Action::Remove(m.id.clone()));
                            }
                        });
                    });
                }
            });
        });
    app.plugins.window = open;
    match action {
        Some(Action::NewTrack(id)) => app.new_plugin_track(&id),
        Some(Action::UseOnTrack(track, id)) => app.set_track_plugin(track, Some(&id)),
        Some(Action::Remove(id)) => {
            if let Some(dir) = &app.plugins.dir {
                app.status = match plugins::uninstall(dir, &id) {
                    // Tracks keep their copy of the settings, so they go on playing.
                    Ok(()) => tr("Removed the plugin; tracks using it keep their settings").into(),
                    Err(e) => trf!("Couldn't remove the plugin: {e}", e = format!("{:#}", e)),
                };
            }
            app.plugins.refresh();
        }
        Some(Action::Install) => app.install_plugin_dialog(),
        Some(Action::Reveal) => {
            if let Some(dir) = &app.plugins.dir {
                let _ = std::fs::create_dir_all(dir);
                let _ = std::process::Command::new("open").arg(dir).spawn();
            }
        }
        None => {}
    }
}

/// The instrument picker and the panel of whatever plays `track`.
pub fn instrument_panel(app: &mut App, ui: &mut Ui, track_index: usize) {
    let track = &app.session.project.tracks[track_index];
    if track.frozen.is_some() {
        ui.label(tr(
            "❄ The track is frozen. Unfreeze it (Track ▸ Unfreeze) to change its instrument.",
        ));
        return;
    }
    let track_id = track.id;
    let current = track.plugin.as_ref().map(|p| (p.id.clone(), p.name.clone()));
    let mut choice: Option<Option<String>> = None;
    ui.horizontal(|ui| {
        ui.label(tr("Instrument"));
        let text = current
            .as_ref()
            .map_or(tr("Built-in Synth"), |(_, name)| name.as_str());
        egui::ComboBox::from_id_salt(("instrument", track_id))
            .selected_text(text)
            .width(170.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(current.is_none(), tr("Built-in Synth"))
                    .clicked()
                {
                    choice = Some(None);
                }
                for p in &app.plugins.installed {
                    let selected = current.as_ref().is_some_and(|(id, _)| *id == p.manifest.id);
                    let label = format!("{} ({})", p.manifest.name, p.manifest.engine.label());
                    if ui.selectable_label(selected, label).clicked() {
                        choice = Some(Some(p.manifest.id.clone()));
                    }
                }
                ui.separator();
                if ui.button(tr("Manage Plugins…")).clicked() {
                    app.plugins.window = true;
                }
            });
        if let Some((id, _)) = &current {
            if let Some(installed) = app.plugins.find(id) {
                if ui
                    .small_button(tr("Reset"))
                    .on_hover_text(tr("Go back to the plugin's own settings"))
                    .clicked()
                {
                    choice = Some(Some(installed.manifest.id.clone()));
                }
            }
        }
    });
    if let Some(choice) = choice {
        app.set_track_plugin(track_id, choice.as_deref());
    }
    ui.add_space(4.0);
    let track: &mut Track = &mut app.session.project.tracks[track_index];
    match track.plugin.as_mut().map(|p| &mut p.engine) {
        None => crate::editor::synth_panel(ui, &mut track.synth, &mut app.status),
        Some(PluginEngine::Guitar(g)) => guitar_panel(ui, g),
        Some(PluginEngine::Drums(kit)) => drum_panel(ui, kit),
    }
}

fn db(v: f32) -> String {
    format!("{v:.1} dB")
}

fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

fn guitar_panel(ui: &mut Ui, g: &mut Guitar) {
    let d = Guitar::default();
    ui.label(RichText::new(tr("String")).color(theme::TEXT_DIM).small());
    ui.horizontal_wrapped(|ui| {
        widgets::knob(
            ui,
            &mut g.pick_position,
            0.05..=0.5,
            d.pick_position,
            "Pick",
            |v| {
                if v < 0.15 {
                    "Bridge".into()
                } else if v > 0.35 {
                    "Neck".into()
                } else {
                    "Middle".into()
                }
            },
        );
        widgets::knob(ui, &mut g.sustain, 0.2..=8.0, d.sustain, "Sustain", |v| {
            format!("{v:.1} s")
        });
        widgets::knob(ui, &mut g.damping, 0.0..=1.0, d.damping, "Damping", percent);
        widgets::knob(ui, &mut g.mute, 0.0..=1.0, d.mute, "Mute", percent);
        widgets::knob(ui, &mut g.release, 0.01..=1.0, d.release, "Release", |v| {
            format!("{:.0} ms", v * 1000.0)
        });
    });
    ui.label(RichText::new(tr("Amp")).color(theme::TEXT_DIM).small());
    ui.horizontal_wrapped(|ui| {
        widgets::knob(ui, &mut g.drive, 1.0..=60.0, d.drive, "Drive", |v| {
            if v <= 1.0 {
                "Clean".into()
            } else {
                format!("{v:.1}×")
            }
        });
        widgets::knob(ui, &mut g.mid_db, -12.0..=12.0, d.mid_db, "Mid", db);
        let mut cab = g.cabinet_hz.log10();
        if widgets::knob(ui, &mut cab, 3.0..=4.2, d.cabinet_hz.log10(), "Cabinet", |v| {
            format!("{:.1} kHz", 10f32.powf(v) / 1000.0)
        })
        .changed()
        {
            g.cabinet_hz = 10f32.powf(cab);
        }
        widgets::knob(ui, &mut g.gain_db, -36.0..=6.0, d.gain_db, "Level", db);
    });
}

fn drum_panel(ui: &mut Ui, kit: &mut DrumKit) {
    ui.horizontal(|ui| {
        ui.label(tr("Kit level"));
        ui.add(
            egui::Slider::new(&mut kit.gain_db, -24.0..=12.0)
                .suffix(" dB")
                .fixed_decimals(1),
        );
    });
    egui::ScrollArea::vertical().id_salt("pads").show(ui, |ui| {
        egui::Grid::new("pads")
            .num_columns(5)
            .striped(true)
            .spacing([8.0, 2.0])
            .show(ui, |ui| {
                for pad in &mut kit.pads {
                    ui.label(RichText::new(audio3ditor_types::note_name(pad.note)).color(theme::TEXT_DIM));
                    ui.label(&pad.name).on_hover_text(pad.sound.label());
                    ui.add(
                        egui::DragValue::new(&mut pad.gain_db)
                            .range(-36.0..=12.0)
                            .speed(0.1)
                            .suffix(" dB"),
                    );
                    ui.add(
                        egui::DragValue::new(&mut pad.pan)
                            .range(-1.0..=1.0)
                            .speed(0.01)
                            .custom_formatter(|v, _| match v {
                                v if v.abs() < 0.005 => "C".into(),
                                v if v < 0.0 => format!("L{:.0}", -v * 100.0),
                                v => format!("R{:.0}", v * 100.0),
                            }),
                    );
                    if let DrumSound::Sample(s) = &pad.sound {
                        if s.data.frames() == 0 {
                            ui.label(RichText::new(tr("sample missing")).color(theme::MUTE).small());
                        }
                    }
                    ui.end_row();
                }
            });
    });
}

/// A drum track's pads, as (note, name) in the kit's order; none for other tracks.
pub fn pads(track: &Track) -> Vec<(u8, String)> {
    match track.plugin.as_ref().map(|p| &p.engine) {
        Some(PluginEngine::Drums(kit)) => kit.pads.iter().map(|p| (p.note, p.name.clone())).collect(),
        _ => Vec::new(),
    }
}

/// The pad names of a drum track, for the piano roll's keys.
pub fn pad_name(track: &Track, pitch: u8) -> Option<&str> {
    match track.plugin.as_ref().map(|p| &p.engine) {
        Some(PluginEngine::Drums(kit)) => kit.pad(pitch).map(|p| p.name.as_str()),
        _ => None,
    }
}
