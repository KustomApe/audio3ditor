//! Instrument plugins: downloadable packages that put a drum kit or a guitar tone on an instrument
//! track instead of the built-in synth.
//!
//! A plugin is data, not code. Its manifest (`plugin.json`) chooses one of the engines compiled
//! into Audio3ditor (`PluginEngine`) and sets its parameters; a drum kit may also bring WAV
//! samples. A track keeps a full copy of the engine settings (`PluginInstance`), so a project
//! still plays its synthesized sounds when the plugin is not installed; only samples have to be
//! loaded from the installed plugin.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::AudioData;

/// The manifest format this build reads.
pub const PLUGIN_FORMAT: u32 = 1;

/// The contents of `plugin.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub format: u32,
    /// Reverse-DNS identifier, such as `com.example.808-kit`: lowercase letters, digits, `.`, `-`
    /// and `_`.
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    pub engine: PluginEngine,
}

impl PluginManifest {
    pub fn instance(&self) -> PluginInstance {
        PluginInstance {
            id: self.id.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            engine: self.engine.clone(),
        }
    }
}

/// A plugin as it is used on a track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginInstance {
    pub id: String,
    pub name: String,
    pub version: String,
    pub engine: PluginEngine,
}

/// The engine modules a plugin can drive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PluginEngine {
    Drums(DrumKit),
    Guitar(Guitar),
}

impl PluginEngine {
    pub fn label(&self) -> &'static str {
        match self {
            PluginEngine::Drums(_) => "Drums",
            PluginEngine::Guitar(_) => "Guitar",
        }
    }

    /// The samples the engine plays, to load from the plugin's folder.
    pub fn samples_mut(&mut self) -> impl Iterator<Item = &mut SampleRef> {
        let pads = match self {
            PluginEngine::Drums(kit) => kit.pads.as_mut_slice(),
            PluginEngine::Guitar(_) => &mut [],
        };
        pads.iter_mut().filter_map(|p| match &mut p.sound {
            DrumSound::Sample(s) => Some(s),
            _ => None,
        })
    }
}

/// A WAV (or other audio file) inside a plugin. The samples are not serialized; they are loaded
/// from the installed plugin.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SampleRef {
    /// Path relative to the plugin folder, with `/` separators.
    pub file: String,
    #[serde(skip)]
    pub data: Arc<AudioData>,
}

impl PartialEq for SampleRef {
    fn eq(&self, other: &Self) -> bool {
        self.file == other.file && Arc::ptr_eq(&self.data, &other.data)
    }
}

/// A drum kit: one sound per MIDI note. Notes without a pad are silent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrumKit {
    #[serde(default)]
    pub gain_db: f32,
    /// How much of a small room's reverb is mixed in, 0–1, as when an acoustic kit is miked in a
    /// room.
    #[serde(default)]
    pub room: f32,
    pub pads: Vec<DrumPad>,
}

impl DrumKit {
    pub fn pad(&self, note: u8) -> Option<&DrumPad> {
        self.pads.iter().find(|p| p.note == note)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrumPad {
    pub note: u8,
    pub name: String,
    #[serde(default)]
    pub gain_db: f32,
    /// -1 (left) to 1 (right).
    #[serde(default)]
    pub pan: f32,
    /// Pads in the same choke group cut each other off, as an open hi-hat stops when the closed
    /// one is hit. 0 is no group.
    #[serde(default)]
    pub choke: u8,
    pub sound: DrumSound,
}

/// How a pad makes its sound. Times are in seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DrumSound {
    /// A sine whose pitch falls from `start_hz` to `end_hz`, with a click on the attack.
    Kick {
        start_hz: f32,
        end_hz: f32,
        sweep: f32,
        decay: f32,
        click: f32,
        drive: f32,
    },
    /// A tuned body under a burst of noise; `snappy` is the noise level.
    Snare {
        tone_hz: f32,
        tone_decay: f32,
        noise_decay: f32,
        snappy: f32,
    },
    /// Six detuned square waves, like an analog hi-hat or cymbal.
    Metal {
        tone_hz: f32,
        decay: f32,
    },
    /// A tom: like the kick with a softer sweep and no click.
    Tom {
        hz: f32,
        decay: f32,
    },
    /// Several noise bursts in quick succession and a tail.
    Clap {
        decay: f32,
    },
    /// An acoustic drum: a struck head ringing at its inharmonic modes, the stick or beater's
    /// attack and, on a snare, the wires. Harder hits are brighter and bend the pitch more.
    Drum {
        /// The head's fundamental.
        hz: f32,
        /// Seconds the fundamental takes to fall 60 dB; the higher modes die sooner.
        decay: f32,
        /// How far above `hz` the pitch starts on a full-strength hit, as a fraction of `hz`.
        #[serde(default)]
        bend: f32,
        /// Level of the higher modes, 0–1: the head's ring.
        #[serde(default)]
        overtones: f32,
        /// Level of the stick or beater's click, 0–1.
        #[serde(default)]
        attack: f32,
        /// Level of the snare wires, 0–1.
        #[serde(default)]
        wires: f32,
        /// Seconds the wires take to fall 60 dB.
        #[serde(default)]
        wire_decay: f32,
        /// Where the stick or beater's click is centred, in Hz; 0 lets the hit's strength decide.
        /// A kick with a hard beater or a click pad, as in metal, clicks at 3–5 kHz.
        #[serde(default)]
        click_hz: f32,
        /// Saturation, as from heavy compression and a hot preamp: 1 or less is clean, 2–4
        /// fattens the hit and brings up its ring.
        #[serde(default)]
        drive: f32,
    },
    /// An acoustic cymbal or hi-hat: many inharmonic partials over a wash of noise.
    Cymbal {
        /// The lowest partial; the rest spread up to about twenty times higher.
        hz: f32,
        decay: f32,
        /// Level of the bell's few strong partials, 0–1: for a ride bell or a cowbell-like clank.
        #[serde(default)]
        bell: f32,
        /// How trashy the cymbal is, 0–1: a china or a stack, whose bent edge makes its partials
        /// clash into a harsh, quickly fading roar.
        #[serde(default)]
        trash: f32,
    },
    Sample(SampleRef),
}

impl DrumSound {
    pub fn label(&self) -> &'static str {
        match self {
            DrumSound::Kick { .. } => "Kick",
            DrumSound::Snare { .. } => "Snare",
            DrumSound::Metal { .. } => "Metal",
            DrumSound::Tom { .. } => "Tom",
            DrumSound::Clap { .. } => "Clap",
            DrumSound::Drum { .. } => "Drum",
            DrumSound::Cymbal { .. } => "Cymbal",
            DrumSound::Sample(_) => "Sample",
        }
    }
}

/// A plucked string through an amp: the guitar tone of a plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Guitar {
    /// Where the string is picked, from the bridge (0.05) to the middle (0.5); near the bridge is
    /// brighter.
    pub pick_position: f32,
    /// Seconds the low strings ring before falling 60 dB.
    pub sustain: f32,
    /// How much faster high harmonics die than the fundamental, 0–1.
    pub damping: f32,
    /// Palm muting, 0–1: shortens the notes and dulls them.
    pub mute: f32,
    pub release: f32,
    /// Amp pre-gain; 1 is clean.
    pub drive: f32,
    /// Cabinet low-pass cutoff in Hz.
    pub cabinet_hz: f32,
    /// Amp mid boost or cut in dB, at 800 Hz.
    pub mid_db: f32,
    pub gain_db: f32,
}

impl Default for Guitar {
    fn default() -> Self {
        Self {
            pick_position: 0.18,
            sustain: 3.0,
            damping: 0.4,
            mute: 0.0,
            release: 0.08,
            drive: 1.0,
            cabinet_hz: 6000.0,
            mid_db: 0.0,
            gain_db: -12.0,
        }
    }
}

/// Whether a plugin id has only the characters it may use (it names a folder).
pub fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_manifest() {
        let json = r#"{
            "format": 1,
            "id": "com.example.kit",
            "name": "Kit",
            "version": "1.0.0",
            "engine": {
                "type": "drums",
                "pads": [
                    {"note": 36, "name": "Kick", "sound": {"type": "kick", "start_hz": 160, "end_hz": 50, "sweep": 0.04, "decay": 0.4, "click": 0.3, "drive": 1.5}},
                    {"note": 38, "name": "Snare", "sound": {"type": "sample", "file": "snare.wav"}}
                ]
            }
        }"#;
        let mut m: PluginManifest = serde_json::from_str(json).unwrap();
        let PluginEngine::Drums(kit) = &m.engine else {
            panic!()
        };
        assert_eq!(kit.pad(38).unwrap().name, "Snare");
        assert!(kit.pad(40).is_none());
        let files: Vec<_> = m.engine.samples_mut().map(|s| s.file.clone()).collect();
        assert_eq!(files, ["snare.wav"]);

        let guitar = r#"{"format":1,"id":"g","name":"G","version":"1","engine":{"type":"guitar","drive":8}}"#;
        let g: PluginManifest = serde_json::from_str(guitar).unwrap();
        assert_eq!(
            g.engine,
            PluginEngine::Guitar(Guitar {
                drive: 8.0,
                ..Guitar::default()
            })
        );
    }

    #[test]
    fn checks_ids() {
        assert!(valid_plugin_id("com.example.808-kit_2"));
        for bad in ["", "..", ".hidden", "a/b", "Caps", "a b", "a\\b"] {
            assert!(!valid_plugin_id(bad), "{bad}");
        }
    }
}
