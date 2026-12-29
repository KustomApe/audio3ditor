//! Autosave while a project has unsaved changes, the offer to recover it after a crash, and the
//! list of recently opened projects.

use crate::i18n::tr;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use audio3ditor_core::autosave::{self, Autosave, Recovery};
use audio3ditor_core::{Session, same_project};
use audio3ditor_types::Project;
use egui::Context;

use crate::App;

/// How long unsaved changes wait before they are autosaved.
const INTERVAL: Duration = Duration::from_secs(120);
const RECENT_KEY: &str = "recent_projects";
/// How many projects File ▸ Open Recent lists.
pub(crate) const RECENT_LEN: usize = 10;

pub(crate) struct Autosaver {
    store: Option<Autosave>,
    /// When the changes were last written, or the autosave last cleared.
    last: Instant,
    /// What was last written, so an unchanged project isn't written again.
    written: Option<Project>,
    job: Option<JoinHandle<Result<(), String>>>,
    /// An autosave left by a session that didn't end cleanly, until the user decides on it.
    pub(crate) offer: Option<Recovery>,
}

impl Autosaver {
    pub(crate) fn new() -> Self {
        let store = autosave::default_dir().map(Autosave::new);
        let offer = store.as_ref().and_then(Autosave::pending);
        Self {
            store,
            last: Instant::now(),
            written: None,
            job: None,
            offer,
        }
    }

    /// Waits for a write in progress, and returns its error.
    fn finish(&mut self) -> Option<String> {
        self.job
            .take()?
            .join()
            .unwrap_or(Err(tr("the autosave stopped").into()))
            .err()
    }

    /// Removes the autosave, once the changes in it are saved or thrown away. An autosave still
    /// offered for recovery is kept.
    pub(crate) fn discard(&mut self) {
        let _ = self.finish();
        self.written = None;
        self.last = Instant::now();
        if self.offer.is_none() {
            if let Some(store) = &self.store {
                let _ = store.discard();
            }
        }
    }

    /// Starts writing `session`'s project in the background.
    fn start(&mut self, session: &Session) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let project = session.project.clone();
        let origin = session.path.clone();
        self.written = Some(project.clone());
        self.last = Instant::now();
        self.job = Some(std::thread::spawn(move || {
            store
                .write(&project, origin.as_deref())
                .map_err(|e| format!("{e:#}"))
        }));
    }
}

/// Writes the project when it has had unsaved changes for a while.
pub(crate) fn tick(app: &mut App, ctx: &Context) {
    let a = &mut app.autosave;
    if a.job.as_ref().is_some_and(JoinHandle::is_finished) {
        if let Some(e) = a.finish() {
            app.status = trf!("Couldn't autosave: {e}", e = e);
        }
    }
    let a = &mut app.autosave;
    // Until the user decides on the last session's autosave, don't write over it.
    if a.offer.is_some() || a.job.is_some() || !app.session.dirty {
        return;
    }
    let wait = INTERVAL.saturating_sub(a.last.elapsed());
    if !wait.is_zero() {
        ctx.request_repaint_after(wait);
        return;
    }
    let p = &app.session.project;
    let changed = a.written.as_ref().is_none_or(|w| !same_project(w, p));
    if changed {
        a.start(&app.session);
    } else {
        a.last = Instant::now();
    }
}

/// "3 minutes ago" and the like.
fn ago(secs: u64) -> String {
    match secs {
        0..60 => tr("less than a minute ago").into(),
        60..120 => tr("a minute ago").into(),
        120..3600 => trf!("{n} minutes ago", n = secs / 60),
        3600..7200 => tr("an hour ago").into(),
        7200..172_800 => trf!("{n} hours ago", n = secs / 3600),
        _ => trf!("{n} days ago", n = secs / 86_400),
    }
}

/// Offers to recover the autosave of a session that ended without saving.
pub(crate) fn window(app: &mut App, ctx: &Context) {
    let Some(offer) = app.autosave.offer.clone() else {
        return;
    };
    let mut choice = None;
    egui::Modal::new(egui::Id::new("recover")).show(ctx, |ui| {
        ui.set_max_width(360.0);
        ui.heading(tr("Recover unsaved changes?"));
        ui.add_space(6.0);
        ui.label(trf!(
            "{app} quit before the changes to “{name}” were saved. They were autosaved {ago}.",
            app = audio3ditor_core::APP_NAME,
            name = offer.name,
            ago = ago(offer.age_secs())
        ));
        if let Some(origin) = &offer.origin {
            ui.label(egui::RichText::new(origin.display().to_string()).small().weak());
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(tr("Recover")).clicked() {
                choice = Some(true);
            }
            if ui.button(tr("Discard")).clicked() {
                choice = Some(false);
            }
        });
    });
    match choice {
        Some(true) => recover(app, offer),
        Some(false) => {
            app.autosave.offer = None;
            app.autosave.discard();
            app.status = tr("Discarded the autosaved changes").into();
        }
        None => {}
    }
}

fn recover(app: &mut App, offer: Recovery) {
    let Some(store) = app.autosave.store.clone() else {
        return;
    };
    match store.load() {
        Ok(mut project) => {
            let problems = app.load_plugin_samples(&mut project);
            app.autosave.offer = None;
            // The recovered project is all in memory, so the autosave can go: it is written
            // again at once, as the changes are still unsaved.
            app.replace_session(Session::new(project, offer.origin.clone()));
            app.session.dirty = true;
            app.autosave.start(&app.session);
            app.status = trf!(
                "Recovered “{name}” — save it to keep the changes",
                name = offer.name
            );
            if !problems.is_empty() {
                app.status += &trf!(" · missing plugin samples: {join}", join = problems.join("; "));
            }
        }
        Err(e) => {
            app.autosave.offer = None;
            app.status = trf!("Couldn't recover the autosave: {e}", e = format!("{:#}", e));
        }
    }
}

/// The recently opened projects, newest first.
pub(crate) fn load_recent(storage: Option<&dyn eframe::Storage>) -> Vec<PathBuf> {
    storage
        .and_then(|s| s.get_string(RECENT_KEY))
        .map(|s| s.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect())
        .unwrap_or_default()
}

pub(crate) fn save_recent(recent: &[PathBuf], storage: &mut dyn eframe::Storage) {
    let lines: Vec<String> = recent.iter().map(|p| p.display().to_string()).collect();
    storage.set_string(RECENT_KEY, lines.join("\n"));
}

/// Puts `path` at the top of `recent`.
pub(crate) fn remember(recent: &mut Vec<PathBuf>, path: &Path) {
    recent.retain(|p| p != path);
    recent.insert(0, path.to_path_buf());
    recent.truncate(RECENT_LEN);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_projects_keep_the_newest_ten_once_each() {
        let mut recent = Vec::new();
        for i in 0..12 {
            remember(&mut recent, Path::new(&format!("/p/{i}.a3d")));
        }
        assert_eq!(recent.len(), RECENT_LEN);
        assert_eq!(recent[0], Path::new("/p/11.a3d"));
        remember(&mut recent, Path::new("/p/5.a3d"));
        assert_eq!(recent[0], Path::new("/p/5.a3d"));
        assert_eq!(recent.iter().filter(|p| p.ends_with("5.a3d")).count(), 1);
        assert_eq!(recent.len(), RECENT_LEN);
    }

    #[test]
    fn ages_read_naturally() {
        assert_eq!(ago(30), "less than a minute ago");
        assert_eq!(ago(90), "a minute ago");
        assert_eq!(ago(300), "5 minutes ago");
        assert_eq!(ago(10_000), "2 hours ago");
        assert_eq!(ago(200_000), "2 days ago");
    }
}
