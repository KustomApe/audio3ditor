//! The Browse tab of the Plugins window: the download site's catalogue, and plugins downloading in
//! the background.

use crate::i18n::tr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;

use audio3ditor_core::catalog::{self, Catalog, Entry, Status};
use audio3ditor_core::plugins::Installed;
use egui::{Context, RichText, Ui};

use crate::{App, theme};

/// Where the catalogue URL is saved between launches.
pub const URL_KEY: &str = "plugin_catalog_url";

enum Listing {
    Idle,
    Loading(mpsc::Receiver<Result<Catalog, String>>),
    Loaded(Catalog),
    Failed(String),
}

struct Download {
    id: String,
    progress: Arc<AtomicU32>,
    done: mpsc::Receiver<Result<Installed, String>>,
}

pub struct Browser {
    /// The catalogue's address, as typed.
    pub url: String,
    listing: Listing,
    downloads: Vec<Download>,
}

impl Browser {
    /// Starts from `AUDIO3DITOR_PLUGIN_INDEX`, else the URL saved last time, else the build's default.
    pub fn new(saved: Option<String>) -> Self {
        let url = std::env::var(catalog::CATALOG_ENV)
            .ok()
            .filter(|u| !u.trim().is_empty())
            .or(saved)
            .unwrap_or_else(|| catalog::DEFAULT_CATALOG_URL.to_string());
        Self {
            url,
            listing: Listing::Idle,
            downloads: Vec::new(),
        }
    }

    fn refresh(&mut self) {
        let url = self.url.trim().to_string();
        if url.is_empty() {
            self.listing = Listing::Idle;
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(catalog::fetch(&url).map_err(|e| format!("{e:#}")));
        });
        self.listing = Listing::Loading(rx);
    }

    fn downloading(&self, id: &str) -> Option<f32> {
        self.downloads
            .iter()
            .find(|d| d.id == id)
            .map(|d| f32::from_bits(d.progress.load(Ordering::Relaxed)))
    }

    fn busy(&self) -> bool {
        matches!(self.listing, Listing::Loading(_)) || !self.downloads.is_empty()
    }
}

/// Starts downloading `entry` into the plugins folder.
fn start_download(app: &mut App, entry: &Entry) {
    let Some(dir) = app.plugins.dir.clone() else {
        app.status = tr("Couldn't find the plugins folder").into();
        return;
    };
    if app.plugins.browser.downloading(&entry.id).is_some() {
        return;
    }
    let progress = Arc::new(AtomicU32::new(0));
    let report = progress.clone();
    let (tx, rx) = mpsc::channel();
    let entry = entry.clone();
    app.plugins.browser.downloads.push(Download {
        id: entry.id.clone(),
        progress,
        done: rx,
    });
    std::thread::spawn(move || {
        let result = catalog::download(&entry, &dir, |f| report.store(f.to_bits(), Ordering::Relaxed));
        let _ = tx.send(result.map_err(|e| format!("{e:#}")));
    });
}

/// Picks up a finished catalogue fetch and finished downloads. Runs every frame, so downloads
/// finish while the window is closed too.
pub fn poll(app: &mut App, ctx: &Context) {
    let b = &mut app.plugins.browser;
    if let Listing::Loading(rx) = &b.listing {
        match rx.try_recv() {
            Ok(Ok(c)) => b.listing = Listing::Loaded(c),
            Ok(Err(e)) => b.listing = Listing::Failed(e),
            Err(mpsc::TryRecvError::Disconnected) => {
                b.listing = Listing::Failed(tr("the download stopped").into())
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
    let mut finished = Vec::new();
    b.downloads.retain(|d| match d.done.try_recv() {
        Ok(result) => {
            finished.push(result);
            false
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            finished.push(Err(tr("the download stopped").into()));
            false
        }
        Err(mpsc::TryRecvError::Empty) => true,
    });
    if b.busy() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    if !finished.is_empty() {
        app.plugins.refresh();
        for result in finished {
            app.status = match result {
                Ok(p) => trf!(
                    "Installed {name} {version}",
                    name = p.manifest.name,
                    version = p.manifest.version
                ),
                Err(e) => e,
            };
        }
    }
}

/// The Browse tab.
pub fn browse(app: &mut App, ui: &mut Ui) {
    let mut install = None;
    let mut refresh =
        matches!(app.plugins.browser.listing, Listing::Idle) && !app.plugins.browser.url.trim().is_empty();
    ui.horizontal(|ui| {
        ui.label(tr("Catalogue"));
        let edit = ui.add(
            egui::TextEdit::singleline(&mut app.plugins.browser.url)
                .hint_text("https://example.com/plugins/index.json")
                .desired_width(ui.available_width() - 80.0),
        );
        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            refresh = true;
        }
        if ui.button(tr("Refresh")).clicked() {
            refresh = true;
        }
    });
    if refresh {
        app.plugins.browser.refresh();
    }
    ui.separator();

    let b = &app.plugins.browser;
    let catalog = match &b.listing {
        Listing::Idle => {
            ui.label(
                RichText::new(tr(
                    "Enter the address of your download site's index.json to see the plugins it offers.",
                ))
                .color(theme::TEXT_DIM),
            );
            return;
        }
        Listing::Loading(_) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr("Loading the catalogue…"));
            });
            return;
        }
        Listing::Failed(e) => {
            ui.label(RichText::new(trf!("Couldn't load the catalogue: {e}", e = e)).color(theme::RECORD));
            return;
        }
        Listing::Loaded(c) => c,
    };
    if catalog.plugins.is_empty() {
        ui.label(RichText::new(tr("The catalogue lists no plugins.")).color(theme::TEXT_DIM));
        return;
    }
    let statuses: Vec<Status> = catalog
        .plugins
        .iter()
        .map(|e| catalog::status(e, &app.plugins.installed))
        .collect();
    let updates: Vec<&Entry> = catalog
        .plugins
        .iter()
        .zip(&statuses)
        .filter(|(e, s)| **s == Status::UpdateAvailable && b.downloading(&e.id).is_none())
        .map(|(e, _)| e)
        .collect();
    if updates.len() > 1
        && ui
            .button(trf!("Update All ({len})", len = updates.len()))
            .clicked()
    {
        install = Some(updates.into_iter().cloned().collect::<Vec<_>>());
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        for (e, status) in catalog.plugins.iter().zip(&statuses) {
            ui.group(|ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&e.name).strong());
                    ui.label(
                        RichText::new(format!("{} · {} · {}", e.engine_label(), e.version, size(e.size)))
                            .color(theme::TEXT_DIM),
                    );
                    if !e.author.is_empty() {
                        ui.label(
                            RichText::new(trf!("by {author}", author = e.author)).color(theme::TEXT_DIM),
                        );
                    }
                });
                if !e.description.is_empty() {
                    ui.label(&e.description);
                }
                ui.horizontal(|ui| {
                    if let Some(p) = b.downloading(&e.id) {
                        ui.add(egui::ProgressBar::new(p).show_percentage().desired_width(200.0));
                        return;
                    }
                    match status {
                        Status::NotInstalled => {
                            if ui.button(tr("Install")).clicked() {
                                install = Some(vec![e.clone()]);
                            }
                        }
                        Status::UpdateAvailable => {
                            let installed = app
                                .plugins
                                .installed
                                .iter()
                                .find(|p| p.manifest.id == e.id)
                                .map_or("", |p| p.manifest.version.as_str());
                            if ui
                                .button(trf!("Update to {version}", version = e.version))
                                .clicked()
                            {
                                install = Some(vec![e.clone()]);
                            }
                            ui.label(
                                RichText::new(trf!("{installed} installed", installed = installed))
                                    .color(theme::TEXT_DIM),
                            );
                        }
                        Status::Installed => {
                            ui.label(RichText::new(tr("✓ Installed")).color(theme::TEXT_DIM));
                        }
                    }
                });
            });
        }
    });
    for e in install.into_iter().flatten() {
        start_download(app, &e);
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1 << 20) as f64),
        b => format!("{} KB", b.div_ceil(1024).max(1)),
    }
}
