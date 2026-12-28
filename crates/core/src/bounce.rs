//! Bounce in place and freeze: a track's sound rendered to audio by the export engine, either onto
//! a new audio track or played in place of the track until it is unfrozen.

use anyhow::{Context, Result};
use audio3ditor_types::{AutomationParam, Frozen, Id, Project, TrackKind};

use crate::{edit, export};

/// Renders `track` (only `clips` of it, or all its clips) onto a new audio track below it, with
/// the same volume, pan and sends, so it sounds as before. Bouncing a whole track mutes it;
/// bouncing clips removes them from it. Returns the new track, or `None` with nothing to render.
pub fn bounce_in_place(
    project: &mut Project,
    track: Id,
    clips: Option<&[Id]>,
    sample_rate: u32,
) -> Result<Option<Id>> {
    let Some((start, data)) = export::render_track(project, track, clips, sample_rate)? else {
        return Ok(None);
    };
    let index = project
        .tracks
        .iter()
        .position(|t| t.id == track)
        .context("the track no longer exists")?;
    let original = project.tracks[index].clone();
    let source = edit::add_source(project, format!("{} (bounce)", original.name), data);
    let id = project.add_track(TrackKind::Audio);
    let mut new = project.tracks.pop().context("the new track is missing")?;
    new.name = format!("{} (bounce)", original.name);
    new.color = original.color;
    new.volume_db = original.volume_db;
    new.pan = original.pan;
    // The effects are in the audio, so only the fader's and pan's automation still applies.
    new.automation = original
        .automation
        .iter()
        .filter(|l| AutomationParam::MIX.contains(&l.param))
        .cloned()
        .collect();
    new.sends = original.sends.clone();
    new.height = original.height;
    project.tracks.insert(index + 1, new);
    edit::add_audio_clip(project, id, source, start);
    match clips {
        None => project.tracks[index].mute = true,
        Some(clips) => {
            for &clip in clips {
                if project.tracks[index].clips.iter().any(|c| c.id == clip) {
                    edit::delete_clip(project, clip);
                }
            }
        }
    }
    Ok(Some(id))
}

/// Renders `track` and plays the render in its place, so its instrument and effects cost nothing
/// until it is unfrozen. Returns whether it was frozen: a track with no clips isn't.
pub fn freeze(project: &mut Project, track: Id, sample_rate: u32) -> Result<bool> {
    let Some((start, data)) = export::render_track(project, track, None, sample_rate)? else {
        return Ok(false);
    };
    let name = project.track(track).map(|t| t.name.clone()).unwrap_or_default();
    let source = edit::add_source(project, format!("{name} (frozen)"), data);
    let t = project.track_mut(track).context("the track no longer exists")?;
    t.frozen = Some(Frozen { source, start });
    Ok(true)
}

/// Plays the track's clips, instrument and effects again. The render is dropped when the project
/// is saved.
pub fn unfreeze(project: &mut Project, track: Id) {
    if let Some(t) = project.track_mut(track) {
        t.frozen = None;
    }
}

/// Where a frozen track's render ends, in beats.
pub fn frozen_end(project: &Project, frozen: &Frozen) -> f64 {
    let secs = project
        .sources
        .get(&frozen.source)
        .map_or(0.0, |s| s.data.duration());
    frozen.start + project.secs_to_beats(secs)
}

#[cfg(test)]
mod tests {
    use audio3ditor_dsp::Engine;
    use audio3ditor_types::{Effect, EffectKind, Note};

    use super::*;

    const RATE: u32 = 48000;

    /// A synth track playing a few notes through a delay, panned and turned down, with a send.
    fn song() -> (Project, Id) {
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Instrument);
        let notes = (0..4)
            .map(|i| Note {
                pitch: 60 + i * 3,
                start: i as f64,
                length: 0.5,
                velocity: 100,
            })
            .collect();
        edit::add_midi_clip(&mut p, t, 1.0, 4.0, notes).unwrap();
        let tr = p.track_mut(t).unwrap();
        tr.volume_db = -4.0;
        tr.pan = 0.3;
        tr.effects.push(Effect {
            enabled: true,
            kind: EffectKind::Delay {
                time_ms: 250.0,
                feedback: 0.4,
                mix: 0.4,
            },
        });
        (p, t)
    }

    /// The whole mix, from the start, for `seconds`.
    fn mix(project: &Project, seconds: f64) -> (Vec<f32>, Vec<f32>) {
        let frames = (seconds * RATE as f64) as usize;
        let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
        let mut engine = Engine::new(RATE);
        for (i, (a, b)) in l.chunks_mut(1024).zip(r.chunks_mut(1024)).enumerate() {
            engine.render(project, (i * 1024) as f64 / RATE as f64, a, b, None);
        }
        (l, r)
    }

    fn assert_same(a: &(Vec<f32>, Vec<f32>), b: &(Vec<f32>, Vec<f32>)) {
        let peak = a.0.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.05, "the song makes sound");
        for (x, y) in [(&a.0, &b.0), (&a.1, &b.1)] {
            let worst = x.iter().zip(y).map(|(p, q)| (p - q).abs()).fold(0.0f32, f32::max);
            assert!(worst < 1e-4, "differs by {worst}");
        }
    }

    #[test]
    fn a_bounced_track_sounds_like_the_original() {
        let (mut p, t) = song();
        let before = mix(&p, 6.0);
        let bounced = bounce_in_place(&mut p, t, None, RATE).unwrap().unwrap();
        assert!(p.track(t).unwrap().mute, "the original is muted");
        let b = p.track(bounced).unwrap();
        assert_eq!(b.kind, TrackKind::Audio);
        assert_eq!((b.volume_db, b.pan), (-4.0, 0.3));
        assert_eq!(p.tracks[1].id, bounced, "the bounce goes right below");
        assert_eq!(b.clips[0].start, 1.0);
        assert_same(&before, &mix(&p, 6.0));
    }

    #[test]
    fn a_bounce_keeps_the_effects_automation_in_its_sound() {
        use audio3ditor_types::{AutomationLane, AutomationPoint};
        let (mut p, t) = song();
        let lane = |param, points: &[(f64, f32)]| AutomationLane {
            points: points
                .iter()
                .map(|&(beat, value)| AutomationPoint { beat, value })
                .collect(),
            ..AutomationLane::new(param)
        };
        // The delay's mix fades in while the fader comes down.
        p.track_mut(t).unwrap().automation = vec![
            lane(
                AutomationParam::Effect { slot: 0, param: 2 },
                &[(1.0, 0.0), (5.0, 1.0)],
            ),
            lane(AutomationParam::Volume, &[(2.0, 0.0), (6.0, -12.0)]),
        ];
        let before = mix(&p, 6.0);
        let bounced = bounce_in_place(&mut p, t, None, RATE).unwrap().unwrap();
        let b = p.track(bounced).unwrap();
        assert_eq!(
            b.automation.iter().map(|l| l.param).collect::<Vec<_>>(),
            vec![AutomationParam::Volume],
            "the effects are in the audio"
        );
        assert_same(&before, &mix(&p, 6.0));
    }

    #[test]
    fn bouncing_clips_takes_them_off_the_track() {
        let (mut p, t) = song();
        let other = edit::add_midi_clip(&mut p, t, 8.0, 1.0, Vec::new()).unwrap();
        let first = p.track(t).unwrap().clips[0].id;
        let before = mix(&p, 6.0);
        let bounced = bounce_in_place(&mut p, t, Some(&[first]), RATE).unwrap().unwrap();
        let tr = p.track(t).unwrap();
        assert!(!tr.mute);
        assert_eq!(tr.clips.iter().map(|c| c.id).collect::<Vec<_>>(), vec![other]);
        assert_eq!(p.track(bounced).unwrap().clips.len(), 1);
        assert_same(&before, &mix(&p, 6.0));
    }

    #[test]
    fn a_frozen_track_sounds_the_same_until_unfrozen() {
        let (mut p, t) = song();
        let before = mix(&p, 6.0);
        assert!(freeze(&mut p, t, RATE).unwrap());
        // The instrument and effects no longer play: changing them changes nothing.
        p.track_mut(t).unwrap().effects.clear();
        assert_same(&before, &mix(&p, 6.0));
        unfreeze(&mut p, t);
        assert!(p.track(t).unwrap().frozen.is_none());
        let dry = mix(&p, 6.0);
        assert!(dry.0.iter().zip(&before.0).any(|(a, b)| (a - b).abs() > 0.01));
    }

    #[test]
    fn each_bounce_or_freeze_is_one_undo_step() {
        let (p, t) = song();
        let mut s = crate::Session::new(p.clone(), None);
        bounce_in_place(&mut s.project, t, None, RATE).unwrap();
        s.commit();
        freeze(&mut s.project, t, RATE).unwrap();
        s.commit();
        assert!(s.undo());
        assert!(s.project.track(t).unwrap().frozen.is_none());
        assert_eq!(s.project.tracks.len(), 2);
        assert!(s.undo());
        assert_eq!(s.project.tracks, p.tracks);
    }

    #[test]
    fn clips_stay_off_frozen_tracks() {
        let (mut p, t) = song();
        let other = p.add_track(TrackKind::Instrument);
        let clip = edit::add_midi_clip(&mut p, other, 0.0, 1.0, Vec::new()).unwrap();
        assert!(freeze(&mut p, t, RATE).unwrap());
        // `t` is the track above.
        edit::move_clips(&mut p, &[clip], 0.0, -1);
        assert_eq!(p.find_clip(clip).map(|(i, _)| p.tracks[i].id), Some(other));
        let copied = p.clip(clip).unwrap().clone();
        let pasted = edit::paste_clips(&mut p, &[(copied, other)], 2.0, Some(t));
        assert_eq!(p.find_clip(pasted[0]).map(|(i, _)| p.tracks[i].id), Some(other));
    }

    #[test]
    fn empty_tracks_have_nothing_to_render() {
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Audio);
        assert_eq!(bounce_in_place(&mut p, t, None, RATE).unwrap(), None);
        assert!(!freeze(&mut p, t, RATE).unwrap());
        assert_eq!(p.tracks.len(), 1);
    }
}
