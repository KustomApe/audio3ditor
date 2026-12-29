//! Editing, undo history and file I/O for Audio3ditor projects. Nothing here touches the GUI or the
//! audio hardware.

pub mod autosave;
pub mod bounce;
pub mod catalog;
pub mod demo;
pub mod edit;
pub mod export;
pub mod history;
pub mod io;
mod m4a;
pub mod mixing;
pub mod plugins;
pub mod presets;
pub mod tap;
pub mod update;

use std::path::PathBuf;

use audio3ditor_types::Project;

pub use history::Change;

pub const APP_NAME: &str = "Audio3ditor";
const HISTORY: usize = 200;

/// The open project with its undo history and where it is saved.
///
/// Edits change `project` directly. `commit` turns whatever changed since the last commit into one
/// undo step, so the UI commits when a gesture ends (the pointer is released and no text field is
/// being edited) and a whole drag or slider movement undoes at once.
pub struct Session {
    pub project: Project,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    base: Project,
    /// Each project before an undo step, with what the step changed.
    undo: Vec<(Project, Change)>,
    /// Each project after an undone step, with what the step changed.
    redo: Vec<(Project, Change)>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new(Project::default(), None)
    }
}

/// Whether two projects are the same; audio data is compared by identity, as sources never change.
pub fn same_project(a: &Project, b: &Project) -> bool {
    a.tracks == b.tracks
        && a.buses == b.buses
        && a.master == b.master
        && a.bpm == b.bpm
        && a.tempo_changes == b.tempo_changes
        && a.beats_per_bar == b.beats_per_bar
        && a.meter_changes == b.meter_changes
        && a.looping == b.looping
        && a.metronome == b.metronome
        && a.click == b.click
        && a.markers == b.markers
        && a.name == b.name
        && a.sources.len() == b.sources.len()
        && a.sources.iter().zip(&b.sources).all(|((ia, sa), (ib, sb))| {
            ia == ib && sa.name == sb.name && std::sync::Arc::ptr_eq(&sa.data, &sb.data)
        })
}

impl Session {
    pub fn new(project: Project, path: Option<PathBuf>) -> Self {
        Self {
            base: project.clone(),
            project,
            path,
            dirty: false,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// Records the changes since the last commit as one undo step. Returns whether there were any.
    pub fn commit(&mut self) -> bool {
        if same_project(&self.project, &self.base) {
            return false;
        }
        let change = history::describe(&self.base, &self.project);
        let before = std::mem::replace(&mut self.base, self.project.clone());
        self.undo.push((before, change));
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.dirty = true;
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty() || !same_project(&self.project, &self.base)
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        self.commit();
        let Some((previous, change)) = self.undo.pop() else {
            return false;
        };
        let after = std::mem::replace(&mut self.project, previous.clone());
        self.redo.push((after, change));
        self.base = previous;
        self.dirty = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        self.commit();
        let Some((next, change)) = self.redo.pop() else {
            return false;
        };
        let before = std::mem::replace(&mut self.base, next.clone());
        self.undo.push((before, change));
        self.project = next;
        self.dirty = true;
        true
    }

    /// The steps of the undo history, oldest first, and how many of them are done: the rest are
    /// undone and can be redone. Changes not yet committed count as a step done.
    pub fn history(&self) -> (Vec<Change>, usize) {
        let mut steps: Vec<Change> = self.undo.iter().map(|(_, c)| *c).collect();
        if !same_project(&self.project, &self.base) {
            steps.push(history::describe(&self.base, &self.project));
        }
        let done = steps.len();
        steps.extend(self.redo.iter().rev().map(|(_, c)| *c));
        (steps, done)
    }

    /// Undoes or redoes steps until `done` of the history's steps are done. Returns whether
    /// anything changed.
    pub fn go_to(&mut self, done: usize) -> bool {
        self.commit();
        let mut moved = false;
        while self.undo.len() > done && self.undo() {
            moved = true;
        }
        while self.undo.len() < done && self.redo() {
            moved = true;
        }
        moved
    }

    pub fn mark_saved(&mut self, path: PathBuf) {
        self.commit();
        self.path = Some(path);
        self.dirty = false;
    }

    pub fn title(&self) -> String {
        let name = self
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.project.name.clone());
        format!("{}{name} — {APP_NAME}", if self.dirty { "• " } else { "" })
    }
}

#[cfg(test)]
mod tests {
    use audio3ditor_types::TrackKind;

    use super::*;

    #[test]
    fn marker_edits_are_changes() {
        let mut s = Session::default();
        edit::add_marker(&mut s.project, 4.0);
        assert!(s.commit(), "adding a marker is an undo step");
        assert!(s.dirty);
        s.project.click.volume_db -= 3.0;
        assert!(s.commit(), "so is changing the click");
    }

    #[test]
    fn undo_and_redo() {
        let mut s = Session::default();
        assert!(!s.commit(), "nothing changed");
        s.project.add_track(TrackKind::Audio);
        assert!(s.commit());
        s.project.add_track(TrackKind::Instrument);
        assert!(s.dirty);
        assert!(s.undo(), "undo commits pending changes first");
        assert_eq!(s.project.tracks.len(), 1);
        assert!(s.undo());
        assert!(s.project.tracks.is_empty());
        assert!(!s.undo());
        assert!(s.redo());
        assert_eq!(s.project.tracks.len(), 1);
        s.project.bpm = 90.0;
        s.commit();
        assert!(!s.can_redo(), "a new change clears redo");
        assert!(s.undo());
        assert_eq!(s.project.bpm, 120.0);
    }

    #[test]
    fn names_the_steps_and_jumps_through_them() {
        let mut s = Session::default();
        let track = s.project.add_track(TrackKind::Instrument);
        s.commit();
        let clip = crate::edit::add_midi_clip(&mut s.project, track, 0.0, 4.0, Vec::new()).unwrap();
        s.commit();
        s.project.clip_mut(clip).unwrap().start = 4.0;
        s.commit();
        s.project.bpm = 90.0;
        let (steps, done) = s.history();
        assert_eq!(
            steps,
            [
                Change::AddTrack,
                Change::AddClips,
                Change::MoveClips,
                Change::Tempo
            ]
        );
        assert_eq!(done, 4, "the tempo isn't committed yet, but counts");

        assert!(s.go_to(1));
        assert_eq!((s.project.tracks.len(), s.project.tracks[0].clips.len()), (1, 0));
        assert_eq!(s.history(), (steps.clone(), 1));
        assert!(s.go_to(3));
        assert_eq!(s.project.clip(clip).unwrap().start, 4.0);
        assert_eq!(s.project.bpm, 120.0);
        assert!(!s.go_to(3));
        assert!(s.go_to(0));
        assert!(s.project.tracks.is_empty());
        assert!(s.go_to(99), "as far as there is to go");
        assert_eq!(s.project.bpm, 90.0);
    }

    #[test]
    fn each_nudge_is_its_own_undo_step() {
        let mut s = Session::default();
        let t = s.project.add_track(TrackKind::Instrument);
        let clip = edit::add_midi_clip(&mut s.project, t, 4.0, 4.0, Vec::new()).unwrap();
        s.commit();
        // The UI commits at the end of every frame in which a key moved the clips.
        for _ in 0..2 {
            edit::move_clips(&mut s.project, &[clip], 1.0, 0);
            s.commit();
        }
        assert_eq!(s.project.clip(clip).unwrap().start, 6.0);
        assert!(s.undo());
        assert_eq!(s.project.clip(clip).unwrap().start, 5.0);
        assert!(s.undo());
        assert_eq!(s.project.clip(clip).unwrap().start, 4.0);
    }
}
