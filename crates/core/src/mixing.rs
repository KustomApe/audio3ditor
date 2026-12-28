//! Mixing and mastering helpers: effect-return buses, sends, and ready-made mastering chains for
//! the master bus.

use audio3ditor_types::{Effect, EffectKind, Id, Project, TrackSend};

/// What a new bus starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusPreset {
    Reverb,
    Delay,
    Empty,
}

impl BusPreset {
    pub const ALL: [BusPreset; 3] = [BusPreset::Reverb, BusPreset::Delay, BusPreset::Empty];

    pub fn label(self) -> &'static str {
        match self {
            BusPreset::Reverb => "Reverb bus",
            BusPreset::Delay => "Delay bus",
            BusPreset::Empty => "Empty bus",
        }
    }

    fn effects(self) -> Vec<Effect> {
        let on = |kind| Effect { enabled: true, kind };
        match self {
            // A return carries only the wet signal; the dry sound stays on the track.
            BusPreset::Reverb => vec![on(EffectKind::Reverb {
                room: 0.75,
                damping: 0.45,
                mix: 1.0,
            })],
            BusPreset::Delay => vec![on(EffectKind::Delay {
                time_ms: 375.0,
                feedback: 0.35,
                mix: 1.0,
            })],
            BusPreset::Empty => Vec::new(),
        }
    }
}

/// Adds a bus set up as `preset`, named after it and numbered when the name is taken.
pub fn add_bus(project: &mut Project, preset: BusPreset) -> Id {
    let base = match preset {
        BusPreset::Reverb => "Reverb",
        BusPreset::Delay => "Delay",
        BusPreset::Empty => "Bus",
    };
    let mut name = base.to_string();
    let mut n = 1;
    while project.buses.iter().any(|b| b.name == name) {
        n += 1;
        name = format!("{base} {n}");
    }
    project.add_bus(name, preset.effects())
}

/// The level of a new send.
pub const DEFAULT_SEND_DB: f32 = -12.0;

/// Sends `track` to `bus` post-fader; false if either is missing or the send already exists.
pub fn add_send(project: &mut Project, track: Id, bus: Id) -> bool {
    if project.bus(bus).is_none() {
        return false;
    }
    let Some(t) = project.track_mut(track) else {
        return false;
    };
    if t.sends.iter().any(|s| s.bus == bus) {
        return false;
    }
    t.sends.push(TrackSend {
        bus,
        level_db: DEFAULT_SEND_DB,
        pre_fader: false,
    });
    true
}

/// Common loudness targets for a finished master, in LUFS.
pub const LOUDNESS_TARGETS: [(&str, f32); 4] = [
    ("Streaming (−14 LUFS)", -14.0),
    ("Apple Music (−16 LUFS)", -16.0),
    ("Broadcast, EBU R128 (−23 LUFS)", -23.0),
    ("Club (−9 LUFS)", -9.0),
];

/// A starting point for the master bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasteringPreset {
    /// Balanced for streaming services, around -14 LUFS.
    Streaming,
    /// Dense and loud, for club and electronic music.
    Loud,
    /// Light glue that keeps the dynamics, for acoustic music and speech.
    Gentle,
}

impl MasteringPreset {
    pub const ALL: [MasteringPreset; 3] = [
        MasteringPreset::Streaming,
        MasteringPreset::Loud,
        MasteringPreset::Gentle,
    ];

    pub fn label(self) -> &'static str {
        match self {
            MasteringPreset::Streaming => "Streaming",
            MasteringPreset::Loud => "Loud",
            MasteringPreset::Gentle => "Gentle",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            MasteringPreset::Streaming => "EQ, multiband, width and limiter for about −14 LUFS",
            MasteringPreset::Loud => "Heavier multiband and limiting for club tracks",
            MasteringPreset::Gentle => "Light compression and a safety limiter",
        }
    }

    pub fn chain(self) -> Vec<Effect> {
        let on = |kind| Effect { enabled: true, kind };
        let eq = |low_db, high_db| {
            on(EffectKind::Eq {
                low_db,
                mid_hz: 400.0,
                mid_db: -0.5,
                mid_q: 0.8,
                high_db,
            })
        };
        let limiter = |gain_db, ceiling_db| {
            on(EffectKind::Limiter {
                gain_db,
                ceiling_db,
                release_ms: 80.0,
            })
        };
        match self {
            MasteringPreset::Streaming => vec![
                eq(1.0, 1.5),
                on(EffectKind::Multiband {
                    low_hz: 150.0,
                    high_hz: 4000.0,
                    threshold_db: [-22.0, -20.0, -22.0],
                    ratio: 2.0,
                    attack_ms: 20.0,
                    release_ms: 200.0,
                    makeup_db: 1.0,
                    sidechain: None,
                }),
                on(EffectKind::StereoWidth { width: 1.1 }),
                limiter(4.0, -1.0),
            ],
            MasteringPreset::Loud => vec![
                eq(1.5, 2.0),
                on(EffectKind::Multiband {
                    low_hz: 120.0,
                    high_hz: 5000.0,
                    threshold_db: [-26.0, -24.0, -26.0],
                    ratio: 3.0,
                    attack_ms: 10.0,
                    release_ms: 150.0,
                    makeup_db: 2.0,
                    sidechain: None,
                }),
                on(EffectKind::StereoWidth { width: 1.15 }),
                limiter(8.0, -0.3),
            ],
            MasteringPreset::Gentle => vec![
                eq(0.0, 1.0),
                on(EffectKind::Compressor {
                    threshold_db: -20.0,
                    ratio: 1.5,
                    attack_ms: 30.0,
                    release_ms: 250.0,
                    makeup_db: 1.0,
                    sidechain: None,
                }),
                limiter(2.0, -1.0),
            ],
        }
    }
}

/// Replaces the master bus's effects with `preset`'s chain.
pub fn apply_mastering(project: &mut Project, preset: MasteringPreset) {
    project.master.effects = preset.chain();
    // The old effects' automation would land on the new ones.
    project
        .master
        .automation
        .retain(|l| l.param.effect_slot().is_none());
}

#[cfg(test)]
mod tests {
    use audio3ditor_types::TrackKind;

    use super::*;

    #[test]
    fn adds_buses_and_sends_once() {
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Audio);
        let a = add_bus(&mut p, BusPreset::Reverb);
        let b = add_bus(&mut p, BusPreset::Reverb);
        assert_eq!(p.bus(b).unwrap().name, "Reverb 2");
        assert!(add_send(&mut p, t, a));
        assert!(!add_send(&mut p, t, a), "one send per bus");
        assert!(!add_send(&mut p, t, 999));
        assert_eq!(p.tracks[0].sends[0].level_db, DEFAULT_SEND_DB);
        p.remove_bus(a);
        assert!(p.tracks[0].sends.is_empty());
    }

    #[test]
    fn mastering_presets_end_in_a_limiter() {
        for preset in MasteringPreset::ALL {
            let chain = preset.chain();
            assert!(
                matches!(chain.last().unwrap().kind, EffectKind::Limiter { .. }),
                "{}",
                preset.label()
            );
        }
        let mut p = Project::default();
        apply_mastering(&mut p, MasteringPreset::Loud);
        assert_eq!(p.master.effects, MasteringPreset::Loud.chain());
    }
}
