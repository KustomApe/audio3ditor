//! Presets of the built-in synth: a few that come with the app, and files of the user's own.

use std::{fs, path::Path};

use anyhow::{Context, Result, bail};
use audio3ditor_types::{LfoTarget, Synth, SynthFilter, Waveform};
use serde::{Deserialize, Serialize};

/// The extension of a synth preset file.
pub const PRESET_EXTENSION: &str = "a3dsynth";
const FORMAT: u32 = 1;

#[derive(Serialize, Deserialize)]
struct PresetFile {
    format: u32,
    name: String,
    synth: Synth,
}

/// The presets that come with the app, by name.
pub fn factory() -> Vec<(&'static str, Synth)> {
    let d = Synth::default();
    vec![
        ("Init", d.clone()),
        (
            "Fat Bass",
            Synth {
                waveform: Waveform::Saw,
                detune_cents: 5.0,
                attack: 0.002,
                decay: 0.3,
                sustain: 0.7,
                release: 0.12,
                cutoff_hz: 220.0,
                resonance: 1.2,
                gain_db: -10.0,
                osc2_waveform: Waveform::Square,
                osc2_octave: -1,
                osc2_mix: 0.45,
                filter_env: 3.0,
                filter_decay: 0.25,
                filter_sustain: 0.1,
                ..d.clone()
            },
        ),
        (
            "Pluck",
            Synth {
                waveform: Waveform::Square,
                detune_cents: 0.0,
                attack: 0.001,
                decay: 0.35,
                sustain: 0.0,
                release: 0.25,
                cutoff_hz: 500.0,
                resonance: 2.0,
                gain_db: -12.0,
                filter_env: 4.0,
                filter_attack: 0.001,
                filter_decay: 0.18,
                filter_sustain: 0.0,
                ..d.clone()
            },
        ),
        (
            "Warm Pad",
            Synth {
                waveform: Waveform::Saw,
                detune_cents: 12.0,
                attack: 0.6,
                decay: 1.0,
                sustain: 0.8,
                release: 1.5,
                cutoff_hz: 900.0,
                resonance: 0.7,
                gain_db: -16.0,
                osc2_waveform: Waveform::Triangle,
                osc2_octave: 1,
                osc2_mix: 0.3,
                lfo_waveform: Waveform::Sine,
                lfo_rate_hz: 0.3,
                lfo_target: LfoTarget::Cutoff,
                lfo_depth: 0.8,
                ..d.clone()
            },
        ),
        (
            "Vibrato Lead",
            Synth {
                waveform: Waveform::Square,
                detune_cents: 4.0,
                attack: 0.01,
                decay: 0.2,
                sustain: 0.8,
                release: 0.2,
                cutoff_hz: 3000.0,
                resonance: 1.0,
                gain_db: -14.0,
                lfo_rate_hz: 5.5,
                lfo_target: LfoTarget::Pitch,
                lfo_depth: 0.3,
                ..d.clone()
            },
        ),
        (
            "Noise Hat",
            Synth {
                waveform: Waveform::Sine,
                detune_cents: 0.0,
                attack: 0.001,
                decay: 0.06,
                sustain: 0.0,
                release: 0.05,
                cutoff_hz: 7000.0,
                resonance: 1.0,
                gain_db: -14.0,
                osc2_mix: 0.0,
                noise: 1.0,
                filter: SynthFilter::HighPass,
                ..d
            },
        ),
    ]
}

/// Writes `synth` to a preset file named `name`.
pub fn save_preset(path: &Path, name: &str, synth: &Synth) -> Result<()> {
    let file = PresetFile {
        format: FORMAT,
        name: name.to_owned(),
        synth: synth.clone(),
    };
    fs::write(path, serde_json::to_string_pretty(&file)?)
        .with_context(|| format!("couldn't write {}", path.display()))
}

/// Reads a preset file: its name and synth.
pub fn load_preset(path: &Path) -> Result<(String, Synth)> {
    let json = fs::read(path).with_context(|| format!("couldn't read {}", path.display()))?;
    let file: PresetFile = serde_json::from_slice(&json).context("not a synth preset")?;
    if file.format > FORMAT {
        bail!("the preset was made by a newer version of the app");
    }
    Ok((file.name, file.synth))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_save_and_load() {
        let dir = std::env::temp_dir().join(format!("audio3ditor-presets-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("bass.{PRESET_EXTENSION}"));
        let (name, synth) = factory().swap_remove(1);
        save_preset(&path, name, &synth).unwrap();
        assert_eq!(load_preset(&path).unwrap(), (name.to_owned(), synth));

        fs::write(&path, "{\"format\":9,\"name\":\"x\",\"synth\":{}}").unwrap();
        assert!(load_preset(&path).is_err(), "too new");
        fs::write(&path, "not json").unwrap();
        assert!(load_preset(&path).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn factory_presets_have_unique_names_and_init_is_the_default() {
        let presets = factory();
        let mut names: Vec<_> = presets.iter().map(|(n, _)| *n).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), presets.len());
        assert_eq!(presets[0].1, Synth::default());
    }
}
