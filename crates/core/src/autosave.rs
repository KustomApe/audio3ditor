//! Autosave: a copy of the open project written every few minutes while it has unsaved changes,
//! so work survives a crash or a forced quit. The copy is a project bundle like any other, with a
//! note of where the project lives and when it was written.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use audio3ditor_types::Project;
use serde::{Deserialize, Serialize};

use crate::{edit, io};

const PROJECT: &str = "recovery.a3d";
const INFO: &str = "recovery.json";

/// Where autosaves are kept: `AUDIO3DITOR_AUTOSAVE` if set, else
/// `~/Library/Application Support/Audio3ditor/Autosave`.
pub fn default_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("AUDIO3DITOR_AUTOSAVE") {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library/Application Support")
            .join(crate::APP_NAME)
            .join("Autosave"),
    )
}

/// What an autosave left behind holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recovery {
    /// The project's name.
    pub name: String,
    /// Where the project was saved, if it ever was.
    pub origin: Option<PathBuf>,
    /// When the autosave was written, in seconds since 1970.
    pub saved_at: u64,
}

impl Recovery {
    /// How long ago the autosave was written, in seconds.
    pub fn age_secs(&self) -> u64 {
        now().saturating_sub(self.saved_at)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The autosave folder.
#[derive(Debug, Clone)]
pub struct Autosave {
    dir: PathBuf,
}

impl Autosave {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Writes `project` over the last autosave. Audio already written is kept, so after the first
    /// time only the project file and new recordings or imports are written.
    pub fn write(&self, project: &Project, origin: Option<&Path>) -> Result<()> {
        let mut project = project.clone();
        edit::prune_sources(&mut project);
        let path = self.dir.join(PROJECT);
        io::save_project(&project, &path)?;
        // Drop the audio of sources the project no longer uses, so the folder doesn't grow.
        let keep: BTreeSet<String> = project.sources.keys().map(|id| format!("{id}.wav")).collect();
        if let Ok(entries) = fs::read_dir(path.join("audio")) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !keep.contains(&name) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        // The note goes last: without it, a half-written autosave is never offered.
        let info = Recovery {
            name: project.name.clone(),
            origin: origin.map(Path::to_path_buf),
            saved_at: now(),
        };
        let tmp = self.dir.join(format!("{INFO}.tmp"));
        fs::write(&tmp, serde_json::to_string_pretty(&info)?)?;
        fs::rename(&tmp, self.dir.join(INFO))
            .with_context(|| format!("couldn't write {}", self.dir.display()))?;
        Ok(())
    }

    /// The autosave left by a session that ended without saving or discarding its changes.
    pub fn pending(&self) -> Option<Recovery> {
        let json = fs::read_to_string(self.dir.join(INFO)).ok()?;
        let info: Recovery = serde_json::from_str(&json).ok()?;
        self.dir
            .join(PROJECT)
            .join("project.json")
            .exists()
            .then_some(info)
    }

    pub fn load(&self) -> Result<Project> {
        io::load_project(&self.dir.join(PROJECT))
    }

    /// Removes the autosave, once its changes are saved or thrown away.
    pub fn discard(&self) -> Result<()> {
        // The note first, so a half-removed autosave is never offered.
        for path in [self.dir.join(INFO), self.dir.join(PROJECT)] {
            let removed = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            match removed {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(e).with_context(|| format!("couldn't remove {}", path.display()));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use audio3ditor_types::{AudioData, TrackKind};

    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("audio3ditor-autosave-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn tone() -> AudioData {
        AudioData {
            sample_rate: 8000,
            channels: vec![(0..800).map(|i| (i as f32 * 0.1).sin() * 0.5).collect()],
        }
    }

    fn wavs(dir: &Path) -> usize {
        fs::read_dir(dir.join(PROJECT).join("audio")).map_or(0, |d| d.count())
    }

    #[test]
    fn recovers_what_was_autosaved() {
        let auto = Autosave::new(temp_dir("recover"));
        assert_eq!(auto.pending(), None, "nothing to recover at first");

        let mut p = Project {
            name: "Song".into(),
            ..Default::default()
        };
        let t = p.add_track(TrackKind::Audio);
        let s = edit::add_source(&mut p, "tone", tone());
        edit::add_audio_clip(&mut p, t, s, 2.0).unwrap();
        edit::add_marker(&mut p, 8.0);
        let origin = PathBuf::from("/songs/Song.a3d");
        auto.write(&p, Some(&origin)).unwrap();

        // As if the app were killed here and started again.
        let again = Autosave::new(auto.dir.clone());
        let info = again.pending().expect("an autosave to recover");
        assert_eq!(info.name, "Song");
        assert_eq!(info.origin, Some(origin));
        assert!(info.age_secs() < 60);
        let loaded = again.load().unwrap();
        assert_eq!(loaded.tracks, p.tracks);
        assert_eq!(loaded.markers, p.markers);
        assert_eq!(loaded.sources[&s].data.channels, p.sources[&s].data.channels);

        again.discard().unwrap();
        assert_eq!(again.pending(), None);
        again.discard().unwrap();
    }

    #[test]
    fn keeps_only_the_audio_in_use() {
        let auto = Autosave::new(temp_dir("prune"));
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Audio);
        let a = edit::add_source(&mut p, "a", tone());
        let clip = edit::add_audio_clip(&mut p, t, a, 0.0).unwrap();
        auto.write(&p, None).unwrap();
        assert_eq!(wavs(&auto.dir), 1);

        let b = edit::add_source(&mut p, "b", tone());
        edit::add_audio_clip(&mut p, t, b, 4.0).unwrap();
        auto.write(&p, None).unwrap();
        assert_eq!(wavs(&auto.dir), 2);

        edit::delete_clip(&mut p, clip);
        auto.write(&p, None).unwrap();
        assert_eq!(wavs(&auto.dir), 1, "the deleted clip's audio goes");
        assert!(auto.load().unwrap().sources.contains_key(&b));
        auto.discard().unwrap();
    }

    #[test]
    fn a_half_written_autosave_is_not_offered() {
        let auto = Autosave::new(temp_dir("half"));
        auto.write(&Project::default(), None).unwrap();
        fs::remove_file(auto.dir.join(INFO)).unwrap();
        assert_eq!(auto.pending(), None);
        auto.discard().unwrap();
    }
}
