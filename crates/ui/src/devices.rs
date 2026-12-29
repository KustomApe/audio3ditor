//! The Audio Settings window: which output and input devices to use, the sample rate and the
//! buffer size. The choices are saved between launches, and the output is opened again when they
//! change or when its device goes away.

use audio3ditor_audio::{DeviceInfo, DeviceSettings, device_info, device_names, midi_port_names};
use egui::{Context, RichText};

use crate::{App, theme};

const OUTPUT_KEY: &str = "audio_output";
const INPUT_KEY: &str = "audio_input";
const RATE_KEY: &str = "audio_sample_rate";
const BUFFER_KEY: &str = "audio_buffer_frames";
const OFFSET_KEY: &str = "record_offset_ms";
const MIDI_KEY: &str = "midi_input";
/// The recording offsets offered, in milliseconds.
const OFFSETS: std::ops::RangeInclusive<f64> = -100.0..=500.0;

/// How long to wait between attempts to reopen a failed output, in seconds.
const RETRY_AFTER: f64 = 1.0;

pub fn load(storage: Option<&dyn eframe::Storage>) -> DeviceSettings {
    let get = |key| storage.and_then(|s| s.get_string(key)).filter(|v| !v.is_empty());
    DeviceSettings {
        output: get(OUTPUT_KEY),
        input: get(INPUT_KEY),
        sample_rate: get(RATE_KEY).and_then(|v| v.parse().ok()),
        buffer_frames: get(BUFFER_KEY).and_then(|v| v.parse().ok()),
    }
}

pub fn save(settings: &DeviceSettings, storage: &mut dyn eframe::Storage) {
    let text = |v: Option<String>| v.unwrap_or_default();
    storage.set_string(OUTPUT_KEY, text(settings.output.clone()));
    storage.set_string(INPUT_KEY, text(settings.input.clone()));
    storage.set_string(RATE_KEY, text(settings.sample_rate.map(|r| r.to_string())));
    storage.set_string(BUFFER_KEY, text(settings.buffer_frames.map(|b| b.to_string())));
}

pub fn load_offset(storage: Option<&dyn eframe::Storage>) -> f64 {
    storage
        .and_then(|s| s.get_string(OFFSET_KEY))
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map_or(0.0, |v| v.clamp(*OFFSETS.start(), *OFFSETS.end()))
}

pub fn save_offset(ms: f64, storage: &mut dyn eframe::Storage) {
    storage.set_string(OFFSET_KEY, ms.to_string());
}

/// The MIDI input chosen, or none for all of them.
pub fn load_midi(storage: Option<&dyn eframe::Storage>) -> Option<String> {
    storage
        .and_then(|s| s.get_string(MIDI_KEY))
        .filter(|v| !v.is_empty())
}

pub fn save_midi(port: Option<&str>, storage: &mut dyn eframe::Storage) {
    storage.set_string(MIDI_KEY, port.unwrap_or_default().to_string());
}

/// The window's state: open or not, and the devices found when it opened.
#[derive(Default)]
pub struct Window {
    pub open: bool,
    outputs: Vec<String>,
    inputs: Vec<String>,
    midi_ports: Vec<String>,
    info: DeviceInfo,
    /// When the output last failed and was reopened, in seconds of UI time.
    last_retry: f64,
}

impl Window {
    /// Opens the window, listing the devices connected now.
    pub fn show(&mut self, settings: &DeviceSettings) {
        self.open = true;
        self.refresh(settings);
    }

    fn refresh(&mut self, settings: &DeviceSettings) {
        self.outputs = device_names(false);
        self.inputs = device_names(true);
        self.midi_ports = midi_port_names();
        self.info = device_info(false, settings.output.as_deref()).unwrap_or_default();
    }
}

/// Reopens the output after its device failed, for example when it was unplugged. A device that is
/// gone gives way to the default one.
pub fn recover(app: &mut App, ctx: &Context) {
    if !app.output.as_ref().is_some_and(|o| o.failed()) {
        return;
    }
    let now = ctx.input(|i| i.time);
    if now - app.device_window.last_retry < RETRY_AFTER {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(RETRY_AFTER));
        return;
    }
    app.device_window.last_retry = now;
    app.restart_output();
}

pub fn window(app: &mut App, ctx: &Context) {
    if !app.device_window.open {
        return;
    }
    let before = app.devices.clone();
    let midi_before = app.midi_port.clone();
    let mut refreshed = false;
    let mut open = true;
    egui::Window::new("Audio Settings")
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let w = &mut app.device_window;
            let d = &mut app.devices;
            egui::Grid::new("devices")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Output");
                    device_combo(ui, "output", &mut d.output, &w.outputs);
                    ui.end_row();
                    ui.label("Input");
                    device_combo(ui, "input", &mut d.input, &w.inputs);
                    ui.end_row();
                    ui.label("Sample rate");
                    egui::ComboBox::from_id_salt("rate")
                        .selected_text(d.sample_rate.map_or("Device default".into(), |r| format!("{r} Hz")))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut d.sample_rate, None, "Device default");
                            for &r in &w.info.sample_rates {
                                ui.selectable_value(&mut d.sample_rate, Some(r), format!("{r} Hz"));
                            }
                        });
                    ui.end_row();
                    ui.label("Buffer size");
                    ui.add_enabled_ui(!w.info.buffer_sizes.is_empty(), |ui| {
                        egui::ComboBox::from_id_salt("buffer")
                            .selected_text(d.buffer_frames.map_or("Device default".into(), |b| format!("{b} samples")))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut d.buffer_frames, None, "Device default");
                                for &b in &w.info.buffer_sizes {
                                    ui.selectable_value(&mut d.buffer_frames, Some(b), format!("{b} samples"));
                                }
                            });
                    })
                    .response
                    .on_hover_text("Smaller buffers respond sooner but need more of the CPU; raise it if playback crackles");
                    ui.end_row();
                    ui.label("MIDI input");
                    egui::ComboBox::from_id_salt("midi")
                        .width(240.0)
                        .selected_text(app.midi_port.clone().unwrap_or_else(|| "All inputs".into()))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut app.midi_port, None, "All inputs");
                            for name in &w.midi_ports {
                                ui.selectable_value(&mut app.midi_port, Some(name.clone()), name);
                            }
                        })
                        .response
                        .on_hover_text("The keyboard plays the armed instrument track, or the selected one");
                    ui.end_row();
                    ui.label("Recording offset");
                    ui.add(
                        egui::DragValue::new(&mut app.record_offset_ms)
                            .range(OFFSETS)
                            .speed(0.5)
                            .fixed_decimals(1)
                            .suffix(" ms"),
                    )
                    .on_hover_text(
                        "Puts recordings this much earlier, for latency the device doesn't report: raise it if what you \
                         record sounds late against the click",
                    );
                    ui.end_row();
                });
            ui.separator();
            if let Some(o) = &app.output {
                let latency = o
                    .buffer_frames
                    .map(|b| format!(" · {b} samples ({:.1} ms)", b as f64 * 1000.0 / o.sample_rate as f64))
                    .unwrap_or_default();
                ui.label(
                    RichText::new(format!("Playing through {} at {} Hz{latency}", o.device_name, o.sample_rate))
                        .small()
                        .color(theme::TEXT_DIM),
                );
            }
            let listening = app.midi.as_ref().map(|m| m.ports.join(", ")).unwrap_or_default();
            ui.label(
                RichText::new(if listening.is_empty() {
                    "No MIDI input connected".to_string()
                } else {
                    format!("MIDI from {listening}")
                })
                .small()
                .color(theme::TEXT_DIM),
            );
            if ui.button("Refresh Devices").clicked() {
                w.refresh(d);
                refreshed = true;
            }
        });
    app.device_window.open = open;
    if refreshed || app.midi_port != midi_before {
        // A keyboard plugged in since is listened to from now on.
        app.open_midi();
    }
    if app.devices != before {
        if app.devices.input != before.input {
            app.close_input();
        }
        if app.devices.output != before.output {
            // Another device supports other rates and buffers.
            app.device_window.refresh(&app.devices);
        }
        if app.devices.output != before.output
            || app.devices.sample_rate != before.sample_rate
            || app.devices.buffer_frames != before.buffer_frames
        {
            app.restart_output();
        }
    }
}

fn device_combo(ui: &mut egui::Ui, id: &str, choice: &mut Option<String>, names: &[String]) {
    egui::ComboBox::from_id_salt(id)
        .width(240.0)
        .selected_text(choice.clone().unwrap_or_else(|| "System default".into()))
        .show_ui(ui, |ui| {
            ui.selectable_value(choice, None, "System default");
            for name in names {
                ui.selectable_value(choice, Some(name.clone()), name);
            }
        });
}
