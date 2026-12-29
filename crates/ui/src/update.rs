//! Checking for a newer release in the background, on launch at most once a day and from the Help
//! menu.

use crate::i18n::tr;
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

use audio3ditor_core::APP_NAME;
use audio3ditor_core::update::{self, CHECK_EVERY, Release};
use egui::Context;

use crate::App;

/// Whether to check on launch, saved between launches.
const AUTO_KEY: &str = "check_for_updates";
/// When the last check finished, in seconds since 1970.
const LAST_KEY: &str = "last_update_check";

/// The outcome of a check: a newer release, or none.
type Outcome = Result<Option<Release>, String>;

pub struct Updater {
    pub auto: bool,
    last_check: u64,
    /// The check in progress, and whether someone asked for it (so its outcome is always shown).
    pending: Option<(bool, mpsc::Receiver<Outcome>)>,
    /// A newer release found by the last check.
    pub available: Option<Release>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Updater {
    pub fn new(storage: Option<&dyn eframe::Storage>) -> Self {
        let get = |key| storage.and_then(|s| s.get_string(key));
        Self {
            auto: get(AUTO_KEY).is_none_or(|v| v != "false"),
            last_check: get(LAST_KEY).and_then(|v| v.parse().ok()).unwrap_or(0),
            pending: None,
            available: None,
        }
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        storage.set_string(AUTO_KEY, self.auto.to_string());
        storage.set_string(LAST_KEY, self.last_check.to_string());
    }

    pub fn checking(&self) -> bool {
        self.pending.is_some()
    }

    /// Checks now, in the background. `asked` shows the outcome even when there is no update.
    pub fn start(&mut self, asked: bool) {
        if self.pending.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = update::check(&update::update_url(), env!("CARGO_PKG_VERSION"));
            let _ = tx.send(result.map_err(|e| format!("{e:#}")));
        });
        self.pending = Some((asked, rx));
    }

    /// Checks on launch when automatic checks are on and the last was a day or more ago.
    pub fn start_if_due(&mut self) {
        if self.auto && now().saturating_sub(self.last_check) >= CHECK_EVERY {
            self.start(false);
        }
    }
}

/// Takes the result of a finished check and reports it in the status bar.
pub fn poll(app: &mut App, ctx: &Context) {
    let Some((asked, rx)) = &app.updater.pending else {
        return;
    };
    let asked = *asked;
    let result = match rx.try_recv() {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
            return;
        }
        Err(mpsc::TryRecvError::Disconnected) => Err(tr("the check stopped").into()),
    };
    app.updater.pending = None;
    match result {
        Ok(Some(release)) => {
            app.status = trf!(
                "{app} {version} is available: Help ▸ Download {version}",
                app = APP_NAME,
                version = release.version
            );
            app.updater.available = Some(release);
            app.updater.last_check = now();
        }
        Ok(None) => {
            app.updater.available = None;
            app.updater.last_check = now();
            if asked {
                app.status = trf!(
                    "{app} {version} is the latest version",
                    app = APP_NAME,
                    version = env!("CARGO_PKG_VERSION")
                );
            }
        }
        // Offline or the site is down: say so only when asked, and try again next launch.
        Err(e) if asked => app.status = trf!("Couldn't check for updates: {e}", e = e),
        Err(_) => {}
    }
}

/// The update items of the Help menu.
pub fn menu(app: &mut App, ui: &mut egui::Ui) {
    if let Some(release) = &app.updater.available {
        if ui
            .button(trf!(
                "Download {app} {version}…",
                app = APP_NAME,
                version = release.version
            ))
            .on_hover_text(tr(
                "Opens the release page. Installed with Homebrew? Run: brew upgrade --cask audio3ditor",
            ))
            .clicked()
        {
            ui.ctx().open_url(egui::OpenUrl::new_tab(update::RELEASES_URL));
            ui.close_menu();
        }
    }
    let label = if app.updater.checking() {
        tr("Checking for Updates…")
    } else {
        tr("Check for Updates…")
    };
    if ui
        .add_enabled(!app.updater.checking(), egui::Button::new(label))
        .clicked()
    {
        app.updater.start(true);
        ui.close_menu();
    }
    ui.checkbox(&mut app.updater.auto, tr("Check for Updates Automatically"));
}
