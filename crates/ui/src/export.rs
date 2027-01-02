//! The Export window and the background thread that renders the files.

use crate::i18n::tr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;

use audio3ditor_core::export::{
    self, ExportOptions, FileType, MP3_BITRATES, Normalize, SampleFormat, Target,
};
use audio3ditor_core::mixing::LOUDNESS_TARGETS;
use audio3ditor_types::{Id, Project};
use egui::Context;

use crate::{App, theme};

/// What the next export writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Mix,
    Stems,
    Track(Id),
    Clip(Id),
}

impl What {
    fn label(self, p: &Project) -> String {
        match self {
            What::Mix => tr("Mixdown").into(),
            What::Stems => tr("Stems (one file per track)").into(),
            What::Track(id) => trf!("Track: {name}", name = p.track(id).map_or("?", |t| &t.name)),
            What::Clip(id) => trf!("Clip: {name}", name = p.clip(id).map_or("?", |c| &c.name)),
        }
    }

    fn exists(self, p: &Project) -> bool {
        match self {
            What::Mix | What::Stems => true,
            What::Track(id) => p.track(id).is_some(),
            What::Clip(id) => p.clip(id).is_some(),
        }
    }
}

/// The window's settings, kept between exports, and the export in progress.
pub struct Exporter {
    pub open: bool,
    what: What,
    sample_rate: u32,
    file_type: FileType,
    format: SampleFormat,
    loop_only: bool,
    tail: f64,
    normalize: bool,
    /// Normalise to `lufs` rather than to the peak `normalize_db`.
    by_loudness: bool,
    normalize_db: f32,
    lufs: f32,
    ceiling_db: f32,
    dither: bool,
    mp3_kbps: u32,
    job: Option<Job>,
}

struct Job {
    progress: Arc<AtomicU32>,
    done: mpsc::Receiver<Result<String, String>>,
}

pub const RATES: [u32; 3] = [44100, 48000, 96000];

impl Exporter {
    pub fn new(device_rate: Option<u32>) -> Self {
        Self {
            open: false,
            what: What::Mix,
            sample_rate: device_rate.filter(|r| RATES.contains(r)).unwrap_or(48000),
            file_type: FileType::Wav,
            format: SampleFormat::Int24,
            loop_only: false,
            tail: 2.0,
            normalize: false,
            by_loudness: true,
            normalize_db: -1.0,
            lufs: -14.0,
            ceiling_db: -1.0,
            dither: true,
            mp3_kbps: 192,
            job: None,
        }
    }

    /// Whether the export will be normalised to a loudness: never for stems.
    fn loudness(&self) -> bool {
        self.by_loudness && self.what != What::Stems
    }

    fn options(&self, p: &Project) -> ExportOptions {
        let (start, end) = if self.loop_only {
            (p.looping.start, p.looping.end)
        } else {
            (0.0, p.end_beats())
        };
        ExportOptions {
            sample_rate: self.sample_rate,
            file_type: self.file_type,
            format: self.format,
            start,
            end,
            tail: self.tail,
            normalize: self.normalize.then(|| {
                if self.loudness() {
                    Normalize::Loudness {
                        lufs: self.lufs,
                        ceiling_db: self.ceiling_db,
                    }
                } else {
                    Normalize::Peak(self.normalize_db)
                }
            }),
            dither: self.dither && !self.format.is_float(),
            mp3_kbps: self.mp3_kbps,
        }
    }
}

/// Opens the Export window set to `what`.
pub fn open(app: &mut App, what: What) {
    if app.export.job.is_some() {
        app.status = tr("An export is already running").into();
        return;
    }
    app.export.what = what;
    app.export.open = true;
}

/// Asks where to write, then renders on a background thread.
fn start(app: &mut App) {
    let p = &app.session.project;
    let options = app.export.options(p);
    let ext = options.file_type.extension();
    let save = |name: String| {
        crate::dialog::modal(|| {
            rfd::FileDialog::new()
                .set_title(tr("Export"))
                .add_filter(options.file_type.label(), &[ext])
                .set_file_name(format!("{}.{ext}", export::safe_name(&name)))
                .save_file()
        })
    };
    let clip_span = match app.export.what {
        What::Clip(id) => p.clip(id).map(|c| (c.start, c.end(&p.tempo()))),
        _ => None,
    };
    let (start_beats, end_beats) = clip_span.unwrap_or((options.start, options.end));
    if end_beats <= start_beats {
        app.status = tr("There is nothing to export").into();
        return;
    }
    let (target, path) = match app.export.what {
        What::Stems => {
            if export::stem_tracks(p).is_empty() {
                app.status = tr("No audible track has clips").into();
                return;
            }
            (
                None,
                crate::dialog::modal(|| {
                    rfd::FileDialog::new()
                        .set_title(tr("Export Stems To"))
                        .pick_folder()
                }),
            )
        }
        What::Mix => (Some(Target::Mix), save(p.name.clone())),
        What::Track(id) => {
            let name = p.track(id).map_or("Track", |t| &t.name);
            (Some(Target::Track(id)), save(format!("{} - {name}", p.name)))
        }
        What::Clip(id) => {
            let name = p.clip(id).map_or("Clip", |c| &c.name);
            (Some(Target::Clip(id)), save(format!("{} - {name}", p.name)))
        }
    };
    let Some(path) = path else { return };

    let project = p.clone();
    let progress = Arc::new(AtomicU32::new(0));
    let (tx, rx) = mpsc::channel();
    let report = progress.clone();
    std::thread::spawn(move || {
        let report = |f: f32| report.store(f.to_bits(), Ordering::Relaxed);
        let result = match target {
            Some(target) => export::export(&project, target, &path, &options, report).map(|r| {
                let mut msg = trf!(
                    "Exported {display} · {integrated} LUFS · peak {peak_db} dB",
                    display = path.display(),
                    integrated = format!("{:.1}", r.loudness.integrated),
                    peak_db = format!("{:.1}", r.loudness.peak_db)
                );
                if r.gain_db.abs() >= 0.05 {
                    msg += &trf!(" · gain {gain_db} dB", gain_db = format!("{:+.1}", r.gain_db));
                }
                if r.limited_by_ceiling {
                    msg += tr(" · held back by the peak ceiling; add a Limiter to the master to go louder");
                }
                msg
            }),
            None => export::export_stems(&project, &path, &options, report).map(|files| {
                trf!(
                    "Exported {len} stems to {display}",
                    len = files.len(),
                    display = path.display()
                )
            }),
        };
        let _ = tx.send(result.map_err(|e| trf!("Export failed: {e}", e = format!("{:#}", e))));
    });
    app.export.open = false;
    app.export.job = Some(Job { progress, done: rx });
}

/// Draws the Export window and the progress of a running export.
pub fn window(app: &mut App, ctx: &Context) {
    if app.export.open {
        let p = &app.session.project;
        if !app.export.what.exists(p) {
            app.export.what = What::Mix;
        }
        let has_loop = p.looping.end > p.looping.start;
        let choices: Vec<What> = [What::Mix, What::Stems]
            .into_iter()
            .chain(app.selected_track.map(What::Track))
            .chain(app.selection.primary().map(What::Clip))
            .chain(Some(app.export.what))
            .fold(Vec::new(), |mut v, w| {
                if !v.contains(&w) && w.exists(p) {
                    v.push(w);
                }
                v
            });
        let stems = export::stem_tracks(p).len();
        let mut open = true;
        let mut go = false;
        egui::Window::new(tr("Export"))
        // The same window whatever the language.
        .id(egui::Id::new("Export window"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let e = &mut app.export;
                egui::Grid::new("export")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(tr("Export"));
                        egui::ComboBox::from_id_salt("what")
                            .width(240.0)
                            .selected_text(e.what.label(p))
                            .show_ui(ui, |ui| {
                                for w in &choices {
                                    ui.selectable_value(&mut e.what, *w, w.label(p));
                                }
                            });
                        ui.end_row();
                        ui.label(tr("File type"));
                        ui.horizontal(|ui| {
                            for t in FileType::ALL {
                                ui.radio_value(&mut e.file_type, t, t.label());
                            }
                        });
                        // FLAC has no float samples: 24-bit keeps the most.
                        if !e.file_type.supports(e.format) {
                            e.format = SampleFormat::Int24;
                        }
                        // MP3 goes up to 48 kHz.
                        if !e.file_type.supports_rate(e.sample_rate) {
                            e.sample_rate = 48000;
                        }
                        ui.end_row();
                        ui.label(tr("Sample rate"));
                        egui::ComboBox::from_id_salt("rate")
                            .selected_text(format!("{} Hz", e.sample_rate))
                            .show_ui(ui, |ui| {
                                for r in RATES {
                                    ui.add_enabled_ui(e.file_type.supports_rate(r), |ui| {
                                        ui.selectable_value(&mut e.sample_rate, r, format!("{r} Hz"))
                                    });
                                }
                            });
                        ui.end_row();
                        if !e.file_type.has_sample_format() {
                            ui.label(tr("Bitrate"));
                            egui::ComboBox::from_id_salt("bitrate")
                                .selected_text(format!("{} kbps", e.mp3_kbps))
                                .show_ui(ui, |ui| {
                                    for k in MP3_BITRATES {
                                        ui.selectable_value(&mut e.mp3_kbps, k, format!("{k} kbps"));
                                    }
                                })
                                .response
                                .on_hover_text(tr("Higher bitrates sound closer to the mix and make larger files; 320 kbps is the most MP3 allows"));
                        } else {
                        ui.label(tr("Format"));
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("format")
                                .selected_text(e.format.label())
                                .show_ui(ui, |ui| {
                                    for f in SampleFormat::ALL {
                                        ui.add_enabled_ui(e.file_type.supports(f), |ui| {
                                            ui.selectable_value(&mut e.format, f, f.label())
                                        });
                                    }
                                });
                            ui.add_enabled(!e.format.is_float(), egui::Checkbox::new(&mut e.dither, tr("Dither")))
                                .on_hover_text(tr("Adds faint noise before rounding to 16 or 24 bits, so quiet fades don't turn into distortion"));
                        });
                        }
                        ui.end_row();
                        ui.label(tr("Normalize"));
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut e.normalize, "");
                            ui.add_enabled_ui(e.normalize, |ui| {
                                // Show the mode that applies: stems always use peak, but the
                                // loudness choice is kept for when the export kind changes back.
                                let loudness = e.loudness();
                                if ui.radio(!loudness, tr("Peak")).clicked() {
                                    e.by_loudness = false;
                                }
                                ui.add_enabled_ui(e.what != What::Stems, |ui| {
                                    if ui
                                        .radio(loudness, tr("Loudness"))
                                        .on_disabled_hover_text(tr("Stems are normalised by peak, so their balance stays the same"))
                                        .clicked()
                                    {
                                        e.by_loudness = true;
                                    }
                                });
                            });
                        })
                        .response
                        .on_hover_text(tr("Peak scales the export so its loudest sample hits a level. Loudness measures it (EBU R128) and brings it to a LUFS target. Stems share one gain, so their balance stays the same."));
                        ui.end_row();
                        if e.normalize && e.loudness() {
                            ui.label(tr("Target"));
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::DragValue::new(&mut e.lufs)
                                        .range(-30.0..=-5.0)
                                        .speed(0.1)
                                        .fixed_decimals(1)
                                        .suffix(" LUFS"),
                                );
                                egui::ComboBox::from_id_salt("lufs")
                                    .selected_text(tr("Presets"))
                                    .show_ui(ui, |ui| {
                                        for (label, lufs) in LOUDNESS_TARGETS {
                                            ui.selectable_value(&mut e.lufs, lufs, label);
                                        }
                                    });
                            });
                            ui.end_row();
                            ui.label(tr("Peak ceiling"));
                            ui.add(
                                egui::DragValue::new(&mut e.ceiling_db)
                                    .range(-6.0..=0.0)
                                    .speed(0.1)
                                    .fixed_decimals(1)
                                    .suffix(" dBFS"),
                            )
                            .on_hover_text(tr("Loudness normalisation never lifts the peak above this"));
                            ui.end_row();
                        } else if e.normalize {
                            ui.label(tr("Peak"));
                            ui.add(
                                egui::DragValue::new(&mut e.normalize_db)
                                    .range(-24.0..=0.0)
                                    .speed(0.1)
                                    .fixed_decimals(1)
                                    .suffix(" dBFS"),
                            );
                            ui.end_row();
                        }
                        ui.label(tr("Range"));
                        if matches!(e.what, What::Clip(_)) {
                            ui.label(tr("The clip"));
                        } else {
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut e.loop_only, false, tr("Whole song"));
                                ui.add_enabled_ui(has_loop, |ui| {
                                    ui.radio_value(&mut e.loop_only, true, tr("Loop region"))
                                });
                            });
                        }
                        ui.end_row();
                        ui.label(tr("Tail"));
                        ui.add(egui::Slider::new(&mut e.tail, 0.0..=10.0).suffix(" s"));
                        ui.end_row();
                    });
                let note = match e.what {
                    What::Mix => tr("Everything you hear, through the master bus.").to_string(),
                    What::Stems => match stems {
                        1 => tr("1 file into a folder, one per audible track, all starting at zero. Master effects and volume are left out.").into(),
                        _ => trf!("{stems} files into a folder, one per audible track, all starting at zero. Master effects and volume are left out.", stems = stems),
                    },
                    What::Track(_) => tr("The track as it sounds soloed, through the master bus.").into(),
                    What::Clip(_) => tr("Only this clip, through its track and the master bus.").into(),
                };
                ui.add_space(4.0);
                ui.label(egui::RichText::new(note).small().color(theme::TEXT_DIM));
                ui.add_space(8.0);
                let label = if e.what == What::Stems { tr("Choose Folder…") } else { tr("Export…") };
                if ui.button(label).clicked() {
                    go = true;
                }
            });
        if go {
            start(app);
        } else if !open {
            app.export.open = false;
        }
    }

    if let Some(job) = &app.export.job {
        match job.done.try_recv() {
            Ok(result) => {
                app.status = result.unwrap_or_else(|e| e);
                app.export.job = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                app.status = tr("Export failed").into();
                app.export.job = None;
            }
            Err(mpsc::TryRecvError::Empty) => {
                let progress = f32::from_bits(job.progress.load(Ordering::Relaxed));
                egui::Window::new(tr("Exporting"))
                    // The same window whatever the language.
                    .id(egui::Id::new("Exporting window"))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.add(
                            egui::ProgressBar::new(progress)
                                .show_percentage()
                                .desired_width(260.0),
                        );
                    });
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
    }
}
