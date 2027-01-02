//! The Audio3ditor window: transport, arrangement timeline, piano roll, clip editor and mixer.

#[macro_use]
mod i18n;
mod analyzer;
mod automation;
mod catalog;
mod devices;
mod dialog;
mod editor;
mod eq;
mod export;
mod history;
mod licenses;
mod mixer;
mod plugins;
mod recovery;
mod selection;
mod steps;
mod takes;
mod theme;
mod timeline;
mod transport;
mod update;
mod waveform;
mod widgets;

use crate::i18n::tr;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use audio3ditor_audio::{Input, MidiEvent, MidiIn, Output, Punch};
use audio3ditor_core::io::{self, AUDIO_EXTENSIONS, MIDI_EXTENSIONS, MidiScope, PROJECT_EXTENSION};
use audio3ditor_core::{APP_NAME, Session, bounce, demo, edit};
use audio3ditor_dsp::CountIn;
use audio3ditor_types::{AudioData, Clip, ClipKind, Id, MAX_BPM, MIN_BPM, Note, Project, TrackKind};
use egui::{Context, Key, KeyboardShortcut, Modifiers};

pub use audio3ditor_core::APP_NAME as NAME;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snap {
    Off,
    Bar,
    Beat,
    Eighth,
    Sixteenth,
    ThirtySecond,
}

impl Snap {
    pub const ALL: [Snap; 6] = [
        Snap::Off,
        Snap::Bar,
        Snap::Beat,
        Snap::Eighth,
        Snap::Sixteenth,
        Snap::ThirtySecond,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Snap::Off => tr("Off"),
            Snap::Bar => tr("Bar"),
            Snap::Beat => "1/4",
            Snap::Eighth => "1/8",
            Snap::Sixteenth => "1/16",
            Snap::ThirtySecond => "1/32",
        }
    }

    /// The grid in beats; 0 when off.
    pub fn beats(self, beats_per_bar: u32) -> f64 {
        match self {
            Snap::Off => 0.0,
            Snap::Bar => beats_per_bar.max(1) as f64,
            Snap::Beat => 1.0,
            Snap::Eighth => 0.5,
            Snap::Sixteenth => 0.25,
            Snap::ThirtySecond => 0.125,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BottomTab {
    Editor,
    Mixer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Quit,
    New,
    Demo,
    Open,
    OpenPath(PathBuf),
}

struct Recording {
    /// The tracks recorded onto, and for audio the input channels each takes, as positions in
    /// what the input keeps. A MIDI recording has one track.
    tracks: Vec<(Id, Vec<usize>)>,
    /// The keys played, when recording MIDI onto an instrument track.
    notes: Option<edit::RecordedNotes>,
}

struct Loaded {
    path: PathBuf,
    result: Result<AudioData, String>,
    track: Option<Id>,
    at: f64,
}

/// How the arrangement is scrolled and zoomed.
pub struct TimelineView {
    pub px_per_beat: f32,
    pub scroll_beats: f64,
    pub scroll_y: f32,
    pub track_height: f32,
    pub follow: bool,
}

pub struct PianoView {
    pub px_per_beat: f32,
    pub scroll_beats: f64,
    /// Pixels from the top of the keyboard (pitch 127).
    pub scroll_y: f32,
    pub note_length: f64,
    pub velocity: u8,
    /// Indices of the selected notes, in order.
    pub selected: Vec<usize>,
    /// The primary clip when the note selection was last checked: `selected` are notes of it,
    /// forgotten once another clip becomes primary.
    pub note_clip: Option<Id>,
    /// Whether the piano roll was clicked more recently than the arrangement: the keyboard and the
    /// Edit menu then work on notes.
    pub focused: bool,
    /// The beat of the clip under the pointer, snapped, while it is over the piano roll: pasted
    /// notes go there.
    pub hover_beat: Option<f64>,
    /// While a rectangle selects notes: the rectangle.
    pub marquee: Option<egui::Rect>,
    pub centered_on: Option<Id>,
    pub tools: editor::NoteTools,
    /// Whether notes entered, moved or transposed keep to the clip's scale, when it has one.
    pub scale_snap: bool,
    /// The controller the lane under the notes shows; none for the velocities.
    pub lane: Option<audio3ditor_types::Controller>,
    /// The controller point being dragged in that lane.
    pub control_drag: Option<usize>,
}

const SNAP_TO_EDGES_KEY: &str = "snap_to_edges";
/// The language chosen in View ▸ Language, as its code; none to follow the system's.
const LANGUAGE_KEY: &str = "language";
/// How near, in pixels, a dragged edge comes to a target before it snaps there.
const SNAP_PIXELS: f32 = 8.0;

pub struct App {
    pub(crate) session: Session,
    pub(crate) output: Option<Output>,
    idle_position: f64,
    recording: Option<Recording>,
    /// The input device, open while a track is armed or recording.
    input: Option<Input>,
    /// The input couldn't be opened; not tried again until nothing wants it or the device changes.
    input_failed: bool,
    /// The input's level, channel by channel.
    input_meter: Vec<f32>,
    /// How many channels the input device has, read when it is needed and the input isn't open.
    input_channels: Option<usize>,
    /// The MIDI inputs, listened to while the output is open.
    pub(crate) midi: Option<MidiIn>,
    /// The MIDI input to listen to, or all of them.
    pub(crate) midi_port: Option<String>,
    pub(crate) selected_track: Option<Id>,
    pub(crate) selection: selection::Selection,
    /// While a marquee is dragged: the clips selected before it began, and its rectangle.
    pub(crate) marquee: Option<(Vec<Id>, egui::Rect)>,
    /// While clips are dragged: where each of them was when the drag began.
    pub(crate) move_origins: Vec<edit::ClipOrigin>,
    pub(crate) view: TimelineView,
    pub(crate) piano: PianoView,
    pub(crate) steps: steps::StepView,
    pub(crate) snap: Snap,
    /// Whether dragged clip edges snap to other clips' edges, markers, the loop and the playhead.
    pub(crate) snap_to_edges: bool,
    /// The language chosen for the screen; none to follow the system's.
    language: Option<i18n::Lang>,
    /// The beat a drag snapped to this frame, drawn as a guide line.
    pub(crate) snap_guide: Option<f64>,
    pub(crate) drag: Option<timeline::Drag>,
    pub(crate) automation_drag: Option<automation::PointDrag>,
    /// A drag across a take lane, choosing where the take plays.
    pub(crate) take_drag: Option<takes::TakeDrag>,
    tap: audio3ditor_core::tap::TapTempo,
    /// The beat and the marker, if any, under the ruler's open context menu.
    /// While the ruler's menu is open: the beat it was opened on, and the marker and the tempo
    /// flag (by its beat) it was opened on.
    pub(crate) ruler_menu: Option<(f64, Option<Id>, Option<f64>)>,
    /// How many bars Edit ▸ Time ▸ Insert adds.
    insert_bars: u32,
    pub(crate) note_drag: Option<editor::NoteDrag>,
    pub(crate) bottom: BottomTab,
    pub(crate) show_bottom: bool,
    pub(crate) peaks: waveform::PeakCache,
    pub(crate) track_meters: HashMap<Id, [f32; 2]>,
    pub(crate) master_meter: [f32; 2],
    pub(crate) loudness: audio3ditor_dsp::LoudnessReading,
    pub(crate) status: String,
    /// Copied clips, each with the track it was copied from.
    clipboard: Vec<(Clip, Id)>,
    /// Copied notes, the earliest at beat 0.
    note_clipboard: Vec<Note>,
    loads: (mpsc::Sender<Loaded>, mpsc::Receiver<Loaded>),
    loading: usize,
    pub(crate) export: export::Exporter,
    pending: Option<Pending>,
    pub(crate) autosave: recovery::Autosaver,
    pub(crate) analyzer: analyzer::Analyzer,
    /// The gain envelope point being dragged in the audio clip editor.
    pub(crate) envelope_drag: Option<usize>,
    /// Whether the undo history window is open.
    pub(crate) show_history: bool,
    /// Recently opened or saved projects, newest first.
    recent: Vec<PathBuf>,
    allow_close: bool,
    /// The menu bar's id, and how many native dialogs had been shown when it was last drawn.
    menu_bar: Option<egui::Id>,
    dialogs_seen: u64,
    /// Whether a menu was open at the end of the last frame, so Esc closes it.
    menu_open: bool,
    title: String,
    pub(crate) plugins: plugins::Library,
    pub(crate) updater: update::Updater,
    pub(crate) devices: audio3ditor_audio::DeviceSettings,
    /// How much earlier to put recordings, in milliseconds, for latency the devices don't report.
    pub(crate) record_offset_ms: f64,
    /// Record only inside the loop range.
    pub(crate) punch: bool,
    pub(crate) device_window: devices::Window,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, open: Option<PathBuf>) -> Self {
        theme::setup(&cc.egui_ctx);
        let language = cc
            .storage
            .and_then(|s| s.get_string(LANGUAGE_KEY))
            .and_then(|code| i18n::Lang::from_code(&code));
        i18n::set_lang(language.unwrap_or_else(i18n::Lang::system));
        let session = Session::new(demo::demo_project(), None);
        let device_settings = devices::load(cc.storage);
        let (output, status) = match Output::start(session.project.clone(), &device_settings) {
            Ok(o) => {
                let status = trf!(
                    "Output: {device_name} · {sample_rate} Hz",
                    device_name = o.device_name,
                    sample_rate = o.sample_rate
                );
                (Some(o), status)
            }
            Err(e) => (
                None,
                trf!("Audio output unavailable: {e}", e = format!("{:#}", e)),
            ),
        };
        let device_rate = output.as_ref().map(|o| o.sample_rate);
        let mut app = Self {
            session,
            output,
            idle_position: 0.0,
            recording: None,
            input: None,
            input_failed: false,
            input_meter: Vec::new(),
            input_channels: None,
            midi: None,
            midi_port: devices::load_midi(cc.storage),
            selected_track: None,
            selection: Default::default(),
            marquee: None,
            move_origins: Vec::new(),
            ruler_menu: None,
            tap: Default::default(),
            insert_bars: 1,
            view: TimelineView {
                px_per_beat: 28.0,
                scroll_beats: 0.0,
                scroll_y: 0.0,
                track_height: 76.0,
                follow: true,
            },
            piano: PianoView {
                px_per_beat: 60.0,
                scroll_beats: 0.0,
                scroll_y: 0.0,
                note_length: 1.0,
                velocity: 100,
                selected: Vec::new(),
                focused: false,
                hover_beat: None,
                marquee: None,
                note_clip: None,
                centered_on: None,
                scale_snap: true,
                lane: None,
                control_drag: None,
                tools: Default::default(),
            },
            steps: Default::default(),
            snap: Snap::Sixteenth,
            snap_to_edges: cc
                .storage
                .and_then(|s| s.get_string(SNAP_TO_EDGES_KEY))
                .is_none_or(|v| v != "false"),
            language,
            snap_guide: None,
            drag: None,
            automation_drag: None,
            take_drag: None,
            note_drag: None,
            bottom: BottomTab::Mixer,
            show_bottom: true,
            peaks: Default::default(),
            track_meters: HashMap::new(),
            master_meter: [0.0; 2],
            loudness: Default::default(),
            status,
            clipboard: Vec::new(),
            note_clipboard: Vec::new(),
            loads: mpsc::channel(),
            loading: 0,
            export: export::Exporter::new(device_rate),
            pending: None,
            autosave: recovery::Autosaver::new(),
            analyzer: Default::default(),
            show_history: false,
            envelope_drag: None,
            recent: recovery::load_recent(cc.storage),
            allow_close: false,
            menu_bar: None,
            dialogs_seen: 0,
            menu_open: false,
            title: String::new(),
            plugins: plugins::Library::new(cc.storage.and_then(|s| s.get_string(catalog::URL_KEY))),
            updater: update::Updater::new(cc.storage),
            devices: device_settings,
            record_offset_ms: devices::load_offset(cc.storage),
            punch: false,
            device_window: Default::default(),
        };
        app.open_midi();
        app.updater.start_if_due();
        app.selected_track = app.session.project.tracks.first().map(|t| t.id);
        if let Some(path) = open {
            app.open_path(&path);
        }
        app
    }

    // Transport ---------------------------------------------------------------------------------

    pub(crate) fn position_secs(&self) -> f64 {
        self.output
            .as_ref()
            .map_or(self.idle_position, |o| o.transport.position())
    }

    pub(crate) fn position_beats(&self) -> f64 {
        self.session.project.secs_to_beats(self.position_secs())
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.output.as_ref().is_some_and(|o| o.transport.is_playing())
    }

    pub(crate) fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    pub(crate) fn seek_beats(&mut self, beats: f64) {
        let secs = self.session.project.beats_to_secs(beats.max(0.0));
        self.idle_position = secs;
        if let Some(o) = &self.output {
            o.transport.seek(secs);
        }
    }

    /// Opens the output again with the current device settings, keeping the playhead and whether it
    /// was playing. Falls back to the default device when the chosen one is missing.
    pub(crate) fn restart_output(&mut self) {
        let position = self.position_secs();
        let playing = self.is_playing();
        if self.recording.is_some() {
            self.toggle_record();
        }
        // The input records against and is monitored by the output: it opens again with it.
        self.close_input();
        self.midi = None;
        // Close the old stream first, so the device is free to open again.
        self.output = None;
        match Output::start(self.session.project.clone(), &self.devices) {
            Ok(o) => {
                o.transport.seek(position);
                if playing {
                    o.transport.play();
                }
                self.status = trf!(
                    "Output: {device_name} · {sample_rate} Hz",
                    device_name = o.device_name,
                    sample_rate = o.sample_rate
                );
                self.output = Some(o);
                self.open_midi();
            }
            Err(e) => {
                self.idle_position = position;
                self.status = trf!("Audio output unavailable: {e}", e = format!("{:#}", e));
            }
        }
    }

    pub(crate) fn play(&mut self) {
        match &self.output {
            Some(o) => {
                o.transport.play();
            }
            None => self.status = tr("No audio output device").into(),
        }
    }

    pub(crate) fn stop(&mut self) {
        if let Some(o) = &self.output {
            o.transport.stop();
        }
        self.finish_recording();
    }

    pub(crate) fn toggle_play(&mut self) {
        if self.is_playing() {
            self.stop()
        } else {
            self.play()
        }
    }

    pub(crate) fn toggle_record(&mut self) {
        if self.is_recording() {
            self.stop();
            return;
        }
        // Every armed audio track at once, else an armed instrument track, else the selected
        // track.
        let project = &mut self.session.project;
        let armed_audio: Vec<Id> = project
            .tracks
            .iter()
            .filter(|t| t.records_audio())
            .map(|t| t.id)
            .collect();
        let armed_instrument = project
            .tracks
            .iter()
            .find(|t| t.armed && t.kind == TrackKind::Instrument && t.frozen.is_none())
            .map(|t| t.id);
        let selected = self
            .selected_track
            .filter(|id| project.track(*id).is_some_and(|t| t.frozen.is_none()));
        let track = match armed_audio.first().copied().or(armed_instrument).or(selected) {
            Some(t) => t,
            None => {
                let t = project.add_track(TrackKind::Audio);
                project.track_mut(t).unwrap().armed = true;
                t
            }
        };
        let audio_tracks = if armed_audio.is_empty() {
            vec![track]
        } else {
            armed_audio
        };
        // With Loop or Punch on, only the loop range is recorded, playing into it from the playhead
        // when that is before its end; with Loop on, each pass is a take.
        let here = self.position_secs();
        let project = &self.session.project;
        let looping = project.looping;
        let (from, to) = (
            project.beats_to_secs(looping.start),
            project.beats_to_secs(looping.end),
        );
        let (from, to, at) = if (looping.enabled || self.punch) && to > from {
            (from, to, if here < to { here } else { from })
        } else {
            (here, f64::INFINITY, here)
        };
        let count = CountIn::new(project, project.secs_to_beats(at), project.click.count_in);
        let punch = Punch {
            from,
            to,
            offset: self.record_offset_ms / 1000.0,
        };
        let Some(output) = self.output.as_mut() else {
            self.status = tr("No audio output device").into();
            return;
        };
        if let Some(t) = project.track(track).filter(|t| t.kind == TrackKind::Instrument) {
            self.status = trf!("Recording MIDI onto {name}", name = t.name);
            output.played();
            output.transport.seek(at);
            output.transport.play_after(count);
            self.idle_position = at;
            self.recording = Some(Recording {
                tracks: vec![(track, Vec::new())],
                notes: Some(edit::RecordedNotes::new(from, to)),
            });
            self.selected_track = Some(track);
            return;
        }
        if self.input.is_none() {
            self.input_failed = false;
            self.open_input();
        }
        let (Some(input), Some(output)) = (&mut self.input, &mut self.output) else {
            return;
        };
        // The input keeps the channels any of the tracks takes, and each track takes its own.
        let project = &self.session.project;
        let picks: Vec<(Id, Vec<usize>)> = audio_tracks
            .iter()
            .filter_map(|&t| Some((t, project.track(t)?.input.channels(input.channels))))
            .collect();
        let mut keep: Vec<usize> = picks.iter().flat_map(|(_, c)| c.iter().copied()).collect();
        keep.sort_unstable();
        keep.dedup();
        let tracks = picks
            .into_iter()
            .map(|(t, channels)| {
                let at = channels
                    .iter()
                    .map(|c| keep.iter().position(|k| k == c).expect("kept"))
                    .collect();
                (t, at)
            })
            .collect::<Vec<_>>();
        input.record(output, punch, keep);
        output.transport.seek(at);
        output.transport.play_after(count);
        self.idle_position = at;
        self.status = if tracks.len() > 1 {
            trf!(
                "Recording {count} tracks from {device_name} · {sample_rate} Hz",
                count = tracks.len(),
                device_name = input.device_name,
                sample_rate = input.sample_rate
            )
        } else {
            trf!(
                "Recording from {device_name} · {sample_rate} Hz",
                device_name = input.device_name,
                sample_rate = input.sample_rate
            )
        };
        self.recording = Some(Recording { tracks, notes: None });
        self.selected_track = Some(track);
    }

    /// Listens to the MIDI inputs chosen in the settings.
    pub(crate) fn open_midi(&mut self) {
        self.midi = None;
        if let Some(o) = &self.output {
            self.midi = Some(MidiIn::open(o, self.midi_port.as_deref()));
        }
    }

    /// The track the MIDI keyboard plays: the one recording MIDI, else an armed instrument track,
    /// else the selected one.
    fn midi_track(&self) -> Option<Id> {
        if let Some(r) = self.recording.as_ref().filter(|r| r.notes.is_some()) {
            return r.tracks.first().map(|&(t, _)| t);
        }
        let p = &self.session.project;
        let playable = |t: &audio3ditor_types::Track| t.kind == TrackKind::Instrument && t.frozen.is_none();
        p.tracks
            .iter()
            .find(|t| t.armed && playable(t))
            .map(|t| t.id)
            .or(self
                .selected_track
                .filter(|id| p.track(*id).is_some_and(playable)))
    }

    /// Takes the keys played on the MIDI keyboard into the recording, if one is going.
    fn receive_midi(&mut self) {
        if let Some(midi) = &self.midi {
            midi.set_track(self.midi_track());
        }
        let Some(output) = &mut self.output else { return };
        let played = output.played();
        if let Some(notes) = self.recording.as_mut().and_then(|r| r.notes.as_mut()) {
            for p in played {
                record_midi(notes, p);
            }
        }
    }

    /// Whether the input should be open: while recording audio, or while an audio track is armed.
    fn wants_input(&self) -> bool {
        self.recording.as_ref().is_some_and(|r| r.notes.is_none())
            || self.session.project.tracks.iter().any(|t| t.records_audio())
    }

    /// Opens or closes the input as the armed tracks change.
    fn sync_input(&mut self) {
        if !self.wants_input() {
            self.close_input();
        } else if self.input.is_none() && !self.input_failed {
            self.open_input();
        }
    }

    fn open_input(&mut self) {
        let Some(output) = self.output.as_mut() else {
            return;
        };
        self.input_channels = None;
        match Input::open(&self.devices, output) {
            Ok(input) => {
                if !input.monitors && self.session.project.monitored_tracks().next().is_some() {
                    self.status = trf!(
                        "The input runs at {input} Hz and the output at {output} Hz, so it can't be monitored",
                        input = input.sample_rate,
                        output = output.sample_rate
                    );
                }
                self.input = Some(input);
            }
            Err(e) => {
                self.status = trf!("Couldn't open the audio input: {e}", e = format!("{:#}", e));
                self.input_failed = true;
            }
        }
    }

    pub(crate) fn close_input(&mut self) {
        if let Some(input) = self.input.take() {
            input.close(self.output.as_mut());
        }
        self.input_failed = false;
        self.input_meter.clear();
    }

    /// Whether the input is open, so its level can be shown.
    pub(crate) fn input_open(&self) -> bool {
        self.input.is_some()
    }

    /// How many channels the audio input has: the open one's, else the chosen device's.
    pub(crate) fn input_channel_count(&mut self) -> usize {
        if let Some(input) = &self.input {
            return input.channels;
        }
        let devices = &self.devices;
        *self
            .input_channels
            .get_or_insert_with(|| audio3ditor_audio::input_channels(devices).unwrap_or(2))
    }

    /// The input's level in the channels the armed audio tracks take, left and right: the first
    /// channel each takes on the left, the last on the right. All of them with none armed.
    pub(crate) fn input_level(&self) -> [f32; 2] {
        let levels = &self.input_meter;
        let at = |c: usize| levels.get(c).copied().unwrap_or(0.0);
        let mut level = [0.0f32; 2];
        let armed: Vec<_> = self
            .session
            .project
            .tracks
            .iter()
            .filter(|t| t.records_audio())
            .collect();
        if armed.is_empty() {
            let peak = levels.iter().copied().fold(0.0, f32::max);
            return [peak, peak];
        }
        for t in armed {
            let channels = t.input.channels(levels.len());
            level[0] = level[0].max(at(channels[0]));
            level[1] = level[1].max(at(*channels.last().expect("one at least")));
        }
        level
    }

    fn finish_recording(&mut self) {
        let Some(rec) = self.recording.take() else { return };
        if let Some(mut notes) = rec.notes {
            if let Some(output) = &mut self.output {
                for p in output.played() {
                    record_midi(&mut notes, p);
                }
            }
            let count = notes.len();
            let pos = self.position_secs();
            let clip = notes.finish(&mut self.session.project, rec.tracks[0].0, pos);
            self.selection.set(clip);
            self.status = match count {
                0 => tr("Nothing was played").into(),
                1 => tr("Recorded 1 note").into(),
                n => trf!("Recorded {n} notes", n = n),
            };
            return;
        }
        let (Some(input), Some(output)) = (&mut self.input, &mut self.output) else {
            return;
        };
        let takes = input.finish(output);
        if takes.is_empty() {
            self.status = tr("Nothing was recorded").into();
            return;
        }
        let project = &mut self.session.project;
        let count = takes.len();
        // Each track gets its own channels of every take; the tracks' order stays as it was
        // although takes add tracks below them.
        let mut clips = Vec::new();
        for (track, channels) in &rec.tracks {
            let mine = takes
                .iter()
                .map(|k| {
                    let audio = AudioData {
                        sample_rate: k.audio.sample_rate,
                        channels: channels.iter().map(|&c| k.audio.channels[c].clone()).collect(),
                    };
                    (project.secs_to_beats(k.start), audio)
                })
                .collect();
            clips.extend(edit::add_takes(project, *track, mine));
        }
        self.selection.set_all(clips);
        self.status = if rec.tracks.len() > 1 {
            trf!("Recorded onto {count} tracks", count = rec.tracks.len())
        } else if count > 1 {
            trf!(
                "{count} takes recorded: the last plays; drag across a take lane to use another there",
                count = count
            )
        } else {
            tr("Recording added").into()
        };
    }

    /// The take being recorded: the tracks it goes on, its start beat and its length in beats.
    pub(crate) fn recording_span(&self) -> Option<(Vec<Id>, f64, f64)> {
        let r = self.recording.as_ref()?;
        let tracks = r.tracks.iter().map(|&(t, _)| t).collect();
        if let Some(notes) = &r.notes {
            // From the start of the recording to the playhead.
            let p = &self.session.project;
            let (from, to) = notes.range();
            let now = self.position_secs().min(to);
            if self.counting_in() || now <= from {
                return None;
            }
            let beat = p.secs_to_beats(from);
            return Some((tracks, beat, p.secs_to_beats(now) - beat));
        }
        let (start, secs) = self.input.as_ref()?.current()?;
        let p = &self.session.project;
        let beat = p.secs_to_beats(start);
        Some((tracks, beat, p.secs_to_beats(start + secs) - beat))
    }

    /// Whether the count-in before a recording is still clicking.
    pub(crate) fn counting_in(&self) -> bool {
        self.output.as_ref().is_some_and(|o| o.transport.counting_in())
    }

    // Editing -----------------------------------------------------------------------------------

    /// The grid in beats; a bar is the one at the playhead.
    pub(crate) fn snap_beats(&self) -> f64 {
        let p = &self.session.project;
        self.snap.beats(p.beats_per_bar_at(self.position_beats()))
    }

    pub(crate) fn snap_round(&self, beat: f64, modifiers: Modifiers) -> f64 {
        let grid = self.snap_beats();
        if grid <= 0.0 || modifiers.alt {
            beat
        } else if self.snap == Snap::Bar {
            // Bars may differ in length, so to the nearest bar line of the song.
            self.session.project.nearest_bar_line(beat)
        } else {
            (beat / grid).round() * grid
        }
    }

    /// How far to move dragged `edges` (beats) so they snap: to the nearest clip edge, marker,
    /// loop end or the playhead within a few pixels when snapping to edges is on, or else to the
    /// grid by the first edge. ⌥ turns snapping off. `moving` are the clips being dragged.
    pub(crate) fn snap_drag(&mut self, edges: &[f64], moving: &[Id], modifiers: Modifiers, ppb: f32) -> f64 {
        self.snap_guide = None;
        let Some(&first) = edges.first() else {
            return 0.0;
        };
        if modifiers.alt {
            return 0.0;
        }
        if self.snap_to_edges && ppb > 0.0 {
            let mut targets = edit::snap_targets(&self.session.project, moving);
            targets.push(self.position_beats());
            let tolerance = SNAP_PIXELS as f64 / ppb as f64;
            if let Some((by, at)) = edit::snap_to_targets(edges, &targets, tolerance) {
                self.snap_guide = Some(at);
                return by;
            }
        }
        self.snap_round(first, modifiers) - first
    }

    /// Moves the selected clips `beats` later and `tracks` tracks down, as one undo step.
    pub(crate) fn nudge_selection(&mut self, beats: f64, tracks: isize) {
        if self.selection.is_empty() {
            return;
        }
        let ids = self.selection.ids().to_vec();
        edit::move_clips(&mut self.session.project, &ids, beats, tracks);
        let p = &self.session.project;
        if let Some((t, _)) = self.selection.primary().and_then(|id| p.find_clip(id)) {
            self.selected_track = Some(p.tracks[t].id);
        }
    }

    /// Sets the loop region to the span of the selected clips and turns looping on.
    pub(crate) fn loop_selection(&mut self) {
        if let Some((start, end)) = edit::clips_span(&self.session.project, self.selection.ids()) {
            let l = &mut self.session.project.looping;
            l.start = start;
            l.end = end;
            l.enabled = true;
        }
    }

    /// The rate bounces and freezes are rendered at: the output's, so they play back unresampled.
    fn render_rate(&self) -> u32 {
        self.output.as_ref().map_or(48000, |o| o.sample_rate)
    }

    /// Renders track `id` onto a new audio track below it and mutes it.
    pub(crate) fn bounce_track(&mut self, id: Id) {
        let rate = self.render_rate();
        self.status = match bounce::bounce_in_place(&mut self.session.project, id, None, rate) {
            Ok(Some(new)) => {
                self.selected_track = Some(new);
                self.selection.clear();
                tr("Bounced the track in place").into()
            }
            Ok(None) => tr("The track has no clips to bounce").into(),
            Err(e) => trf!("Couldn't bounce: {e}", e = format!("{:#}", e)),
        };
    }

    /// Renders the selected clips, track by track, onto new audio tracks, in place of the clips.
    pub(crate) fn bounce_selection(&mut self) {
        let rate = self.render_rate();
        let p = &self.session.project;
        let mut by_track: Vec<(Id, Vec<Id>)> = Vec::new();
        for &clip in self.selection.ids() {
            let Some((t, _)) = p.find_clip(clip) else {
                continue;
            };
            let track = p.tracks[t].id;
            match by_track.iter_mut().find(|(id, _)| *id == track) {
                Some((_, clips)) => clips.push(clip),
                None => by_track.push((track, vec![clip])),
            }
        }
        let mut made = Vec::new();
        for (track, clips) in by_track {
            match bounce::bounce_in_place(&mut self.session.project, track, Some(&clips), rate) {
                Ok(Some(new)) => made.push(new),
                Ok(None) => {}
                Err(e) => {
                    self.status = trf!("Couldn't bounce: {e}", e = format!("{:#}", e));
                    return;
                }
            }
        }
        self.selection.clear();
        if let Some(&last) = made.last() {
            self.selected_track = Some(last);
        }
        self.status = trf!(
            "Bounced {len} in place",
            len = if made.len() == 1 {
                tr("the clips").into()
            } else {
                trf!("clips on {n} tracks", n = made.len())
            }
        );
    }

    /// Freezes track `id`, or unfreezes it.
    pub(crate) fn toggle_freeze(&mut self, id: Id) {
        let rate = self.render_rate();
        let p = &mut self.session.project;
        if p.track(id).is_some_and(|t| t.frozen.is_some()) {
            bounce::unfreeze(p, id);
            self.status = tr("Unfrozen").into();
            return;
        }
        self.status = match bounce::freeze(p, id, rate) {
            Ok(true) => {
                // Frozen clips can't be edited, so they can't stay selected.
                let p = &self.session.project;
                self.selection
                    .retain(|&c| p.find_clip(c).is_none_or(|(t, _)| p.tracks[t].id != id));
                tr("Frozen: unfreeze the track to edit it").into()
            }
            Ok(false) => tr("The track has no clips to freeze").into(),
            Err(e) => trf!("Couldn't freeze: {e}", e = format!("{:#}", e)),
        };
    }

    pub(crate) fn add_track(&mut self, kind: TrackKind) {
        let id = self.session.project.add_track(kind);
        self.selected_track = Some(id);
    }

    pub(crate) fn duplicate_track(&mut self, id: Id) {
        if let Some(copy) = edit::duplicate_track(&mut self.session.project, id) {
            self.selected_track = Some(copy);
            self.selection.clear();
        }
    }

    pub(crate) fn delete_track(&mut self, id: Id) {
        edit::delete_track(&mut self.session.project, id);
        if self.selected_track == Some(id) {
            self.selected_track = self.session.project.tracks.first().map(|t| t.id);
        }
        let p = &self.session.project;
        self.selection.retain(|&c| p.clip(c).is_some());
    }

    pub(crate) fn split_at_playhead(&mut self) {
        let at = self.position_beats();
        let project = &mut self.session.project;
        let tempo = project.tempo();
        let selected: Vec<Id> = self
            .selection
            .ids()
            .iter()
            .copied()
            .filter(|&id| {
                project
                    .clip(id)
                    .is_some_and(|c| c.start < at && c.end(&tempo) > at)
            })
            .collect();
        let targets: Vec<Id> = match self.selection.is_empty() {
            false => selected,
            true => project
                .tracks
                .iter()
                .filter(|t| Some(t.id) == self.selected_track)
                .flat_map(|t| &t.clips)
                .filter(|c| c.start < at && c.end(&tempo) > at)
                .map(|c| c.id)
                .collect(),
        };
        let mut split = false;
        for id in targets {
            split |= edit::split_clip(project, id, at).is_some();
        }
        if !split {
            self.status = tr("Put the playhead over a clip to split it").into();
        }
    }

    /// Inserting bars at the playhead, or deleting the loop range, on every track.
    fn time_menu(&mut self, ui: &mut egui::Ui) {
        let here = self.session.project.bar_at(self.position_beats());
        let bar = here.beats as f64;
        // The bar line at or before the playhead, so the inserted bars stay on the grid.
        let at = here.start;
        ui.horizontal(|ui| {
            if ui
                .button(tr("Insert"))
                .on_hover_text(tr(
                    "Moves everything from the start of the playhead's bar later, on every track",
                ))
                .clicked()
            {
                let beats = self.insert_bars as f64 * bar;
                edit::insert_time(&mut self.session.project, at, beats);
                self.status = trf!(
                    "Inserted {n} bar(s) at bar {bar}",
                    n = self.insert_bars,
                    bar = (at / bar) as u64 + 1
                );
                ui.close_menu();
            }
            ui.add(egui::DragValue::new(&mut self.insert_bars).range(1..=64));
            ui.label(tr("bar(s) at the playhead"));
        });
        let l = self.session.project.looping;
        if ui
            .add_enabled(l.end > l.start, egui::Button::new(tr("Delete Loop Range")))
            .on_hover_text(tr("Removes the loop range from every track and closes the gap"))
            .clicked()
        {
            edit::delete_time(&mut self.session.project, l.start, l.end);
            let p = &self.session.project;
            self.selection.retain(|&c| p.clip(c).is_some());
            self.status = trf!(
                "Deleted beats {start}–{end}",
                start = format!("{:.2}", l.start),
                end = format!("{:.2}", l.end)
            );
            ui.close_menu();
        }
    }

    /// Counts a tap of the tempo at `now` seconds and sets the tempo once there are two.
    pub(crate) fn tap_tempo(&mut self, now: f64) {
        if let Some(bpm) = self.tap.tap(now) {
            // The tempo in force at the playhead.
            let at = edit::tempo_segment(&self.session.project, self.position_beats());
            self.session.project.set_tempo(at, bpm);
            self.status = trf!(
                "Tempo {bpm} BPM from {count} taps",
                bpm = format!("{:.1}", bpm),
                count = self.tap.count()
            );
        } else {
            self.status = tr("Tap again to set the tempo").into();
        }
    }

    pub(crate) fn add_marker_at_playhead(&mut self) {
        let beat = self.position_beats();
        edit::add_marker(&mut self.session.project, beat);
    }

    /// Moves the playhead to the next marker, or to the previous one when `forward` is false.
    pub(crate) fn jump_to_marker(&mut self, forward: bool) {
        let p = &self.session.project;
        // While playing, the playhead has just left a marker it was sent to: skip back past it.
        let here = self.position_beats() - if forward || !self.is_playing() { 0.0 } else { 0.5 };
        let target = if forward {
            edit::next_marker(p, here)
        } else {
            edit::previous_marker(p, here)
        };
        if let Some(beat) = target {
            self.seek_beats(beat);
        }
    }

    /// Forgets the selected notes once another clip is primary, however the selection changed:
    /// their indices mean nothing in another clip.
    pub(crate) fn forget_stale_note(&mut self) {
        let primary = self.selection.primary();
        if self.piano.note_clip != primary {
            self.piano.selected.clear();
            self.piano.note_clip = primary;
        }
    }

    pub(crate) fn select_all_clips(&mut self) {
        let p = &self.session.project;
        // Frozen tracks' clips can't be edited, so they aren't selected.
        self.selection.set_all(
            p.tracks
                .iter()
                .filter(|t| t.frozen.is_none())
                .flat_map(|t| &t.clips)
                .map(|c| c.id),
        );
    }

    pub(crate) fn delete_selection(&mut self) {
        for &id in self.selection.ids() {
            edit::delete_clip(&mut self.session.project, id);
        }
        self.selection.clear();
    }

    pub(crate) fn duplicate_selection(&mut self) {
        if !self.selection.is_empty() {
            let copies = edit::duplicate_clips(&mut self.session.project, self.selection.ids());
            self.selection.set_all(copies);
        }
    }

    fn copy_selection(&mut self) {
        let p = &self.session.project;
        let copied: Vec<(Clip, Id)> = self
            .selection
            .ids()
            .iter()
            .filter_map(|&id| Some((p.clip(id)?.clone(), p.tracks[p.find_clip(id)?.0].id)))
            .collect();
        match copied.as_slice() {
            [] => return,
            [(clip, _)] => self.status = trf!("Copied {name}", name = clip.name),
            many => self.status = trf!("Copied {len} clips", len = many.len()),
        }
        self.clipboard = copied;
    }

    fn paste(&mut self) {
        if self.clipboard.is_empty() {
            return;
        }
        let at = self.position_beats();
        let pasted = edit::paste_clips(
            &mut self.session.project,
            &self.clipboard,
            at,
            self.selected_track,
        );
        if !pasted.is_empty() {
            self.selection.set_all(pasted);
        }
    }

    /// The MIDI clip whose notes the keyboard and the Edit menu work on: the piano roll's clip,
    /// once the piano roll was clicked more recently than the arrangement.
    pub(crate) fn note_clip(&self) -> Option<Id> {
        if !(self.piano.focused && self.show_bottom && self.bottom == BottomTab::Editor) {
            return None;
        }
        let id = self.selection.primary()?;
        matches!(self.session.project.clip(id)?.kind, ClipKind::Midi(_)).then_some(id)
    }

    fn select_all_notes(&mut self, clip: Id) {
        if let Some(Clip {
            kind: ClipKind::Midi(m),
            ..
        }) = self.session.project.clip(clip)
        {
            self.piano.selected = (0..m.notes.len()).collect();
        }
    }

    fn copy_notes(&mut self, clip: Id) {
        let notes = edit::copy_notes(&self.session.project, clip, &self.piano.selected);
        if !notes.is_empty() {
            self.status = match notes.len() {
                1 => tr("Copied a note").to_owned(),
                n => trf!("Copied {n} notes", n = n),
            };
            self.note_clipboard = notes;
        }
    }

    /// Pastes the copied notes under the pointer, else at the playhead when it is in the clip,
    /// else at the clip's start.
    fn paste_notes(&mut self, clip: Id) {
        let Some(Clip {
            start,
            kind: ClipKind::Midi(m),
            ..
        }) = self.session.project.clip(clip)
        else {
            return;
        };
        let local = self.position_beats() - start;
        let at = self
            .piano
            .hover_beat
            .unwrap_or(if (0.0..m.length).contains(&local) {
                local
            } else {
                0.0
            });
        let notes = std::mem::take(&mut self.note_clipboard);
        self.piano.selected = edit::paste_notes(&mut self.session.project, clip, &notes, at);
        self.note_clipboard = notes;
    }

    /// Copies the selected notes to just after them.
    fn duplicate_notes(&mut self, clip: Id) {
        let Some(Clip {
            kind: ClipKind::Midi(m),
            ..
        }) = self.session.project.clip(clip)
        else {
            return;
        };
        let chosen = || self.piano.selected.iter().filter_map(|&i| m.notes.get(i));
        let (Some(first), Some(last)) = (
            chosen().map(|n| n.start).reduce(f64::min),
            chosen().map(Note::end).reduce(f64::max),
        ) else {
            return;
        };
        let notes = edit::copy_notes(&self.session.project, clip, &self.piano.selected);
        self.piano.selected = edit::paste_notes(&mut self.session.project, clip, &notes, last.max(first));
    }

    fn delete_notes(&mut self, clip: Id) {
        edit::delete_notes(&mut self.session.project, clip, &self.piano.selected);
        self.piano.selected.clear();
    }

    // Edit menu and shortcuts: on notes when the piano roll has the keyboard, else on clips.

    fn edit_copy(&mut self) {
        match self.note_clip() {
            Some(c) if !self.piano.selected.is_empty() => self.copy_notes(c),
            _ => self.copy_selection(),
        }
    }

    fn edit_paste(&mut self) {
        match self.note_clip() {
            Some(c) if !self.note_clipboard.is_empty() => self.paste_notes(c),
            _ => self.paste(),
        }
    }

    fn edit_duplicate(&mut self) {
        match self.note_clip() {
            Some(c) if !self.piano.selected.is_empty() => self.duplicate_notes(c),
            _ => self.duplicate_selection(),
        }
    }

    fn edit_delete(&mut self) {
        self.forget_stale_note();
        match self.note_clip() {
            Some(c) if !self.piano.selected.is_empty() => self.delete_notes(c),
            _ => self.delete_selection(),
        }
    }

    fn edit_select_all(&mut self) {
        match self.note_clip() {
            Some(c) => self.select_all_notes(c),
            None => self.select_all_clips(),
        }
    }

    /// Moves the selected notes by `beats` and `semitones`; true when the piano roll has the
    /// keyboard and notes are selected.
    fn nudge_notes(&mut self, beats: f64, semitones: i32) -> bool {
        match self.note_clip() {
            Some(c) if !self.piano.selected.is_empty() => {
                let p = &mut self.session.project;
                match editor::snap_scale(&self.piano, p, c) {
                    // A semitone up or down is a step of the scale.
                    Some(scale) if semitones.abs() == 1 => {
                        edit::move_notes_in_scale(p, c, &self.piano.selected, beats, semitones, &scale)
                    }
                    _ => edit::move_notes(p, c, &self.piano.selected, beats, semitones),
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn undo(&mut self) {
        if self.session.undo() {
            self.after_history();
        }
    }

    pub(crate) fn redo(&mut self) {
        if self.session.redo() {
            self.after_history();
        }
    }

    /// Undoes or redoes until `done` steps of the history are done.
    pub(crate) fn go_to_step(&mut self, done: usize) {
        if self.session.go_to(done) {
            self.after_history();
        }
    }

    fn after_history(&mut self) {
        let p = &self.session.project;
        self.selection.retain(|&c| p.clip(c).is_some());
        if self.selected_track.is_some_and(|t| p.track(t).is_none()) {
            self.selected_track = p.tracks.first().map(|t| t.id);
        }
        self.piano.selected.clear();
    }

    // Files -------------------------------------------------------------------------------------

    pub(crate) fn replace_session(&mut self, session: Session) {
        // The old session's changes were saved or thrown away by now.
        self.autosave.discard();
        self.stop();
        self.session = session;
        self.selection.clear();
        self.selected_track = self.session.project.tracks.first().map(|t| t.id);
        self.piano.selected.clear();
        self.seek_beats(0.0);
        self.view.scroll_beats = 0.0;
        self.view.scroll_y = 0.0;
    }

    fn run_pending(&mut self, action: Pending, ctx: &Context) {
        match action {
            Pending::Quit => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Pending::New => {
                let mut project = Project::default();
                project.add_track(TrackKind::Audio);
                project.add_track(TrackKind::Instrument);
                self.replace_session(Session::new(project, None));
            }
            Pending::Demo => self.replace_session(Session::new(demo::demo_project(), None)),
            Pending::Open => {
                if let Some(dir) = crate::dialog::modal(|| {
                    rfd::FileDialog::new()
                        .set_title(tr("Open an Audio3ditor project (.a3d folder)"))
                        .pick_folder()
                }) {
                    self.open_path(&dir);
                }
            }
            Pending::OpenPath(path) => self.open_path(&path),
        }
    }

    /// Runs `action` now, or after asking what to do with unsaved changes.
    fn guard(&mut self, action: Pending, ctx: &Context) {
        if self.session.dirty {
            self.pending = Some(action);
        } else {
            self.run_pending(action, ctx);
        }
    }

    pub(crate) fn open_path(&mut self, path: &Path) {
        let dir = if path.file_name().is_some_and(|n| n == "project.json") {
            path.parent().unwrap_or(path)
        } else {
            path
        };
        if plugins::is_package(path) {
            self.install_plugins(&[path.to_path_buf()]);
            return;
        }
        match io::load_project(dir) {
            Ok(mut project) => {
                let problems = self.load_plugin_samples(&mut project);
                self.replace_session(Session::new(project, Some(dir.to_path_buf())));
                recovery::remember(&mut self.recent, dir);
                self.status = if problems.is_empty() {
                    trf!("Opened {display}", display = dir.display())
                } else {
                    trf!(
                        "Opened {display} · missing plugin samples: {join}",
                        display = dir.display(),
                        join = problems.join("; ")
                    )
                };
            }
            Err(e) => self.status = trf!("Couldn't open: {e}", e = format!("{:#}", e)),
        }
    }

    /// Loads the plugin samples `project` uses, and returns what couldn't be found.
    pub(crate) fn load_plugin_samples(&self, project: &mut Project) -> Vec<String> {
        self.plugins
            .dir
            .as_deref()
            .map(|root| audio3ditor_core::plugins::load_project_samples(project, root))
            .unwrap_or_default()
    }

    fn save(&mut self, save_as: bool) -> bool {
        let path = match (&self.session.path, save_as) {
            (Some(p), false) => p.clone(),
            _ => {
                let name = format!("{}.{PROJECT_EXTENSION}", self.session.project.name);
                match crate::dialog::modal(|| {
                    rfd::FileDialog::new()
                        .set_title(tr("Save project"))
                        .set_file_name(name)
                        .save_file()
                }) {
                    Some(p) => io::project_path(&p),
                    None => return false,
                }
            }
        };
        if let Some(stem) = path.file_stem() {
            self.session.project.name = stem.to_string_lossy().into_owned();
        }
        match io::save_project(&self.session.project, &path) {
            Ok(()) => {
                self.status = trf!("Saved {display}", display = path.display());
                recovery::remember(&mut self.recent, &path);
                self.session.mark_saved(path);
                self.autosave.discard();
                true
            }
            Err(e) => {
                self.status = trf!("Couldn't save: {e}", e = format!("{:#}", e));
                false
            }
        }
    }

    fn import_audio_dialog(&mut self) {
        let Some(files) = crate::dialog::modal(|| {
            rfd::FileDialog::new()
                .set_title(tr("Import audio"))
                .add_filter(tr("Audio"), &AUDIO_EXTENSIONS)
                .pick_files()
        }) else {
            return;
        };
        self.import_files(files);
    }

    fn import_midi_dialog(&mut self) {
        if let Some(file) = crate::dialog::modal(|| {
            rfd::FileDialog::new()
                .set_title(tr("Import MIDI"))
                .add_filter(tr("MIDI"), &MIDI_EXTENSIONS)
                .pick_file()
        }) {
            self.import_files(vec![file]);
        }
    }

    /// Asks where to write `scope` as a MIDI file and writes it.
    pub(crate) fn export_midi_dialog(&mut self, scope: MidiScope) {
        let p = &self.session.project;
        let name = match scope {
            MidiScope::All => p.name.clone(),
            MidiScope::Track(id) => p.track(id).map_or(p.name.clone(), |t| t.name.clone()),
            MidiScope::Clip(id) => p.clip(id).map_or(p.name.clone(), |c| c.name.clone()),
        };
        let Some(path) = crate::dialog::modal(|| {
            rfd::FileDialog::new()
                .set_title(tr("Export MIDI"))
                .add_filter(tr("MIDI"), &MIDI_EXTENSIONS)
                .set_file_name(format!("{}.mid", audio3ditor_core::export::safe_name(&name)))
                .save_file()
        }) else {
            return;
        };
        self.status = match io::export_midi(p, scope, &path) {
            Ok(notes) => trf!(
                "Exported {notes} notes to {display}",
                notes = notes,
                display = path.display()
            ),
            Err(e) => trf!("Couldn't export MIDI: {e}", e = format!("{:#}", e)),
        };
    }

    /// Imports audio and MIDI files at the playhead and opens projects.
    pub(crate) fn import_files(&mut self, files: Vec<PathBuf>) {
        let (packages, files): (Vec<PathBuf>, Vec<PathBuf>) =
            files.into_iter().partition(|f| plugins::is_package(f));
        if !packages.is_empty() {
            self.install_plugins(&packages);
        }
        let at = self.position_beats();
        let audio: Vec<PathBuf> = files
            .iter()
            .filter(|f| io::has_extension(f, &AUDIO_EXTENSIONS))
            .cloned()
            .collect();
        let single_target = self.selected_track.filter(|id| {
            audio.len() == 1
                && self
                    .session
                    .project
                    .track(*id)
                    .is_some_and(|t| t.kind == TrackKind::Audio && t.frozen.is_none())
        });
        for file in &files {
            if io::has_extension(file, &[PROJECT_EXTENSION]) || file.join("project.json").exists() {
                self.guard_open(file.clone());
                return;
            }
            if io::has_extension(file, &MIDI_EXTENSIONS) {
                self.import_midi(file, at);
            }
        }
        for path in audio {
            let tx = self.loads.0.clone();
            self.loading += 1;
            std::thread::spawn(move || {
                let result = io::decode_audio(&path).map_err(|e| format!("{e:#}"));
                let _ = tx.send(Loaded {
                    path,
                    result,
                    track: single_target,
                    at,
                });
            });
        }
    }

    fn guard_open(&mut self, path: PathBuf) {
        if self.session.dirty {
            self.status = tr("Save or discard your changes before opening another project").into();
        } else {
            self.open_path(&path);
        }
    }

    fn import_midi(&mut self, path: &Path, at: f64) {
        match io::import_midi(path) {
            Ok(import) => {
                let p = &mut self.session.project;
                if p.end_beats() == 0.0 {
                    if let Some(bpm) = import.bpm {
                        p.bpm = bpm.clamp(MIN_BPM, MAX_BPM);
                        p.tempo_changes.clear();
                        for c in &import.tempo_changes {
                            p.set_tempo(at + c.beat, c.bpm);
                        }
                    }
                    if let Some(n) = import.beats_per_bar {
                        // The file's time signature from where it lands: at the start, its first
                        // is the song's.
                        let mut meters: Vec<(f64, u32)> =
                            p.meter_beats().into_iter().filter(|m| m.0 < at).collect();
                        if at > 0.0 {
                            meters.push((at, n));
                        } else {
                            p.beats_per_bar = n;
                        }
                        meters.extend(import.meter_changes.iter().map(|&(b, n)| (at + b, n)));
                        p.set_meter_beats(&meters);
                    }
                }
                for (name, notes, controls) in import.tracks {
                    let length = notes.iter().map(|n| n.end()).fold(0.0, f64::max);
                    // To the end of the song's bar the last note ends in.
                    let length = p.bar_at(at + length.max(1e-6) - 1e-9).end() - at;
                    let track = p.add_track(TrackKind::Instrument);
                    p.track_mut(track).unwrap().name = name.clone();
                    if let Some(clip) = edit::add_midi_clip(p, track, at, length, notes) {
                        let clip = p.clip_mut(clip).unwrap();
                        clip.name = name;
                        if let ClipKind::Midi(m) = &mut clip.kind {
                            m.controls = controls;
                        }
                    }
                }
                self.status = trf!("Imported {display}", display = path.display());
            }
            Err(e) => self.status = trf!("Couldn't import MIDI: {e}", e = format!("{:#}", e)),
        }
    }

    fn receive_loads(&mut self) {
        while let Ok(loaded) = self.loads.1.try_recv() {
            self.loading = self.loading.saturating_sub(1);
            let name = loaded
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            match loaded.result {
                Ok(data) => {
                    let p = &mut self.session.project;
                    let track = match loaded.track.filter(|t| p.track(*t).is_some()) {
                        Some(t) => t,
                        None => {
                            let t = p.add_track(TrackKind::Audio);
                            p.track_mut(t).unwrap().name = name.clone();
                            t
                        }
                    };
                    let source = edit::add_source(p, name.clone(), data);
                    let clip = edit::add_audio_clip(p, track, source, loaded.at);
                    self.selection.set(clip);
                    self.selected_track = Some(track);
                    self.status = trf!("Imported {name}", name = name);
                }
                Err(e) => self.status = trf!("Couldn't import {name}: {e}", name = name, e = e),
            }
        }
    }

    // Frame -------------------------------------------------------------------------------------

    fn shortcuts(&mut self, ctx: &Context) {
        self.forget_stale_note();
        use egui::Event;
        let cmd = Modifiers::COMMAND;
        let shift_cmd = Modifiers::COMMAND | Modifiers::SHIFT;
        let consume =
            |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(m, k)));
        if consume(shift_cmd, Key::Z) {
            self.redo();
        }
        if consume(cmd, Key::Z) {
            self.undo();
        }
        if consume(shift_cmd, Key::S) {
            self.save(true);
        }
        if consume(cmd, Key::S) {
            self.save(false);
        }
        if consume(cmd, Key::O) {
            self.guard(Pending::Open, ctx);
        }
        if consume(cmd, Key::N) {
            self.guard(Pending::New, ctx);
        }
        if consume(cmd, Key::Comma) {
            self.device_window.show(&self.devices);
        }
        if consume(cmd, Key::I) {
            self.import_audio_dialog();
        }
        if consume(shift_cmd, Key::E) {
            export::open(self, export::What::Stems);
        }
        if consume(cmd, Key::E) {
            export::open(self, export::What::Mix);
        }
        if consume(shift_cmd, Key::T) {
            self.add_track(TrackKind::Instrument);
        }
        if consume(cmd, Key::T) {
            self.add_track(TrackKind::Audio);
        }
        if ctx.wants_keyboard_input() {
            return;
        }
        if consume(cmd, Key::D) {
            self.edit_duplicate();
        }
        if consume(cmd, Key::A) {
            self.edit_select_all();
        }
        if !self.menu_open && consume(Modifiers::NONE, Key::Escape) {
            // Selected notes first, then the clips.
            if self.note_clip().is_none() || self.piano.selected.is_empty() {
                self.selection.clear();
            }
            self.piano.selected.clear();
        }
        let (copy, paste) = ctx.input(|i| {
            (
                i.events.iter().any(|e| matches!(e, Event::Copy)),
                i.events.iter().any(|e| matches!(e, Event::Paste(_))),
            )
        });
        if copy {
            self.edit_copy();
        }
        if paste {
            self.edit_paste();
        }
        let none = Modifiers::NONE;
        if consume(none, Key::Space) {
            self.toggle_play();
        }
        if consume(none, Key::R) {
            self.toggle_record();
        }
        if consume(none, Key::Enter) || consume(none, Key::Home) {
            self.seek_beats(0.0);
            self.view.scroll_beats = 0.0;
        }
        if consume(none, Key::L) {
            let l = &mut self.session.project.looping;
            l.enabled = !l.enabled;
        }
        if consume(none, Key::T) {
            let now = ctx.input(|i| i.time);
            self.tap_tempo(now);
        }
        if consume(none, Key::K) {
            self.session.project.metronome = !self.session.project.metronome;
        }
        if consume(none, Key::S) {
            self.split_at_playhead();
        }
        if consume(none, Key::Delete) || consume(none, Key::Backspace) {
            self.edit_delete();
        }
        if consume(none, Key::Tab) {
            self.show_bottom = true;
            self.bottom = if self.bottom == BottomTab::Mixer {
                BottomTab::Editor
            } else {
                BottomTab::Mixer
            };
        }
        if consume(none, Key::M) {
            self.add_marker_at_playhead();
        }
        if consume(Modifiers::ALT, Key::ArrowLeft) {
            self.jump_to_marker(false);
        }
        if consume(Modifiers::ALT, Key::ArrowRight) {
            self.jump_to_marker(true);
        }
        let step = self.snap_beats().max(0.25);
        let bar = self.session.project.beats_per_bar_at(self.position_beats()) as f64;
        // Selected notes: arrows transpose (by octaves with Shift), ⌘ arrows move them in time.
        for (m, k, beats, semitones) in [
            (Modifiers::SHIFT, Key::ArrowUp, 0.0, 12),
            (Modifiers::SHIFT, Key::ArrowDown, 0.0, -12),
            (none, Key::ArrowUp, 0.0, 1),
            (none, Key::ArrowDown, 0.0, -1),
            (shift_cmd, Key::ArrowLeft, -bar, 0),
            (shift_cmd, Key::ArrowRight, bar, 0),
            (cmd, Key::ArrowLeft, -step, 0),
            (cmd, Key::ArrowRight, step, 0),
        ] {
            let held = ctx.input(|i| i.key_pressed(k) && i.modifiers.matches_exact(m));
            if held && self.nudge_notes(beats, semitones) {
                consume(m, k);
            }
        }
        if consume(shift_cmd, Key::ArrowLeft) {
            self.nudge_selection(-bar, 0);
        }
        if consume(shift_cmd, Key::ArrowRight) {
            self.nudge_selection(bar, 0);
        }
        if consume(cmd, Key::ArrowLeft) {
            self.nudge_selection(-step, 0);
        }
        if consume(cmd, Key::ArrowRight) {
            self.nudge_selection(step, 0);
        }
        if consume(cmd, Key::ArrowUp) {
            self.nudge_selection(0.0, -1);
        }
        if consume(cmd, Key::ArrowDown) {
            self.nudge_selection(0.0, 1);
        }
        if consume(cmd, Key::L) {
            self.loop_selection();
        }
        if consume(none, Key::ArrowLeft) {
            self.seek_beats(self.position_beats() - step);
        }
        if consume(none, Key::ArrowRight) {
            self.seek_beats(self.position_beats() + step);
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::menu::bar(ui, |ui| {
            self.menu_bar = Some(ui.id());
            ui.menu_button(tr("File"), |ui| {
                if ui
                    .add(egui::Button::new(tr("New Project")).shortcut_text("⌘N"))
                    .clicked()
                {
                    self.guard(Pending::New, &ctx);
                    ui.close_menu();
                }
                if ui.button(tr("New Demo Song")).clicked() {
                    self.guard(Pending::Demo, &ctx);
                    ui.close_menu();
                }
                if ui
                    .add(egui::Button::new(tr("Open…")).shortcut_text("⌘O"))
                    .clicked()
                {
                    self.guard(Pending::Open, &ctx);
                    ui.close_menu();
                }
                ui.add_enabled_ui(!self.recent.is_empty(), |ui| {
                    ui.menu_button(tr("Open Recent"), |ui| {
                        let mut open = None;
                        for path in &self.recent {
                            let name = path.file_stem().map_or_else(
                                || path.display().to_string(),
                                |n| n.to_string_lossy().into_owned(),
                            );
                            if ui
                                .add_enabled(path.exists(), egui::Button::new(name))
                                .on_hover_text(path.display().to_string())
                                .on_disabled_hover_text(trf!(
                                    "{display} is missing",
                                    display = path.display()
                                ))
                                .clicked()
                            {
                                open = Some(path.clone());
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        if ui.button(tr("Clear Menu")).clicked() {
                            self.recent.clear();
                            ui.close_menu();
                        }
                        if let Some(path) = open {
                            self.guard(Pending::OpenPath(path), &ctx);
                        }
                    });
                });
                ui.separator();
                if ui
                    .add(egui::Button::new(tr("Save")).shortcut_text("⌘S"))
                    .clicked()
                {
                    self.save(false);
                    ui.close_menu();
                }
                if ui
                    .add(egui::Button::new(tr("Save As…")).shortcut_text("⇧⌘S"))
                    .clicked()
                {
                    self.save(true);
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .add(egui::Button::new(tr("Audio Settings…")).shortcut_text("⌘,"))
                    .clicked()
                {
                    ui.close_menu();
                    self.device_window.show(&self.devices);
                }
                if ui
                    .add(egui::Button::new(tr("Import Audio…")).shortcut_text("⌘I"))
                    .clicked()
                {
                    ui.close_menu();
                    self.import_audio_dialog();
                }
                if ui.button(tr("Import MIDI…")).clicked() {
                    ui.close_menu();
                    self.import_midi_dialog();
                }
                if ui
                    .add(egui::Button::new(tr("Export Mixdown…")).shortcut_text("⌘E"))
                    .clicked()
                {
                    ui.close_menu();
                    export::open(self, export::What::Mix);
                }
                if ui
                    .add(egui::Button::new(tr("Export Stems…")).shortcut_text("⇧⌘E"))
                    .clicked()
                {
                    ui.close_menu();
                    export::open(self, export::What::Stems);
                }
                if ui.button(tr("Export MIDI…")).clicked() {
                    ui.close_menu();
                    self.export_midi_dialog(MidiScope::All);
                }
                let track = self
                    .selected_track
                    .filter(|&id| self.session.project.track(id).is_some());
                if ui
                    .add_enabled(track.is_some(), egui::Button::new(tr("Export Selected Track…")))
                    .clicked()
                {
                    ui.close_menu();
                    if let Some(id) = track {
                        export::open(self, export::What::Track(id));
                    }
                }
                if ui
                    .add_enabled(
                        self.selection.primary().is_some(),
                        egui::Button::new(tr("Export Selected Clip…")),
                    )
                    .clicked()
                {
                    ui.close_menu();
                    if let Some(id) = self.selection.primary() {
                        export::open(self, export::What::Clip(id));
                    }
                }
                ui.separator();
                if ui
                    .add(egui::Button::new(tr("Quit")).shortcut_text("⌘Q"))
                    .clicked()
                {
                    ui.close_menu();
                    self.guard(Pending::Quit, &ctx);
                }
            });
            ui.menu_button(tr("Edit"), |ui| {
                if ui
                    .add_enabled(
                        self.session.can_undo(),
                        egui::Button::new(tr("Undo")).shortcut_text("⌘Z"),
                    )
                    .clicked()
                {
                    self.undo();
                    ui.close_menu();
                }
                if ui
                    .add_enabled(
                        self.session.can_redo(),
                        egui::Button::new(tr("Redo")).shortcut_text("⇧⌘Z"),
                    )
                    .clicked()
                {
                    self.redo();
                    ui.close_menu();
                }
                ui.separator();
                let has_clip = self.selection.primary().is_some();
                let notes = self.note_clip().is_some();
                let has_notes = notes && !self.piano.selected.is_empty();
                if ui
                    .add_enabled(has_clip, egui::Button::new(tr("Copy")).shortcut_text("⌘C"))
                    .clicked()
                {
                    self.edit_copy();
                    ui.close_menu();
                }
                if ui
                    .add_enabled(
                        !self.clipboard.is_empty() || (notes && !self.note_clipboard.is_empty()),
                        egui::Button::new(tr("Paste")).shortcut_text("⌘V"),
                    )
                    .clicked()
                {
                    self.edit_paste();
                    ui.close_menu();
                }
                if ui
                    .add_enabled(has_clip, egui::Button::new(tr("Duplicate")).shortcut_text("⌘D"))
                    .clicked()
                {
                    self.edit_duplicate();
                    ui.close_menu();
                }
                if ui
                    .add(egui::Button::new(tr("Split at Playhead")).shortcut_text("S"))
                    .clicked()
                {
                    self.split_at_playhead();
                    ui.close_menu();
                }
                if ui
                    .add_enabled(
                        has_clip,
                        egui::Button::new(tr("Loop Selection")).shortcut_text("⌘L"),
                    )
                    .clicked()
                {
                    self.loop_selection();
                    ui.close_menu();
                }
                ui.menu_button(tr("Move Clips"), |ui| {
                    let step = self.snap_beats().max(0.25);
                    let bar = self.session.project.beats_per_bar_at(self.position_beats()) as f64;
                    for (label, shortcut, beats, tracks) in [
                        (tr("Earlier by Grid"), "⌘←", -step, 0),
                        (tr("Later by Grid"), "⌘→", step, 0),
                        (tr("Earlier by a Bar"), "⇧⌘←", -bar, 0),
                        (tr("Later by a Bar"), "⇧⌘→", bar, 0),
                        (tr("Up a Track"), "⌘↑", 0.0, -1),
                        (tr("Down a Track"), "⌘↓", 0.0, 1),
                    ] {
                        let button = egui::Button::new(label).shortcut_text(shortcut);
                        if ui.add_enabled(has_clip, button).clicked() {
                            self.nudge_selection(beats, tracks);
                            ui.close_menu();
                        }
                    }
                });
                ui.menu_button(tr("Time"), |ui| self.time_menu(ui));
                ui.separator();
                if ui
                    .add(egui::Button::new(tr("Add Marker")).shortcut_text("M"))
                    .clicked()
                {
                    self.add_marker_at_playhead();
                    ui.close_menu();
                }
                let markers = !self.session.project.markers.is_empty();
                if ui
                    .add_enabled(
                        markers,
                        egui::Button::new(tr("Previous Marker")).shortcut_text("⌥←"),
                    )
                    .clicked()
                {
                    self.jump_to_marker(false);
                    ui.close_menu();
                }
                if ui
                    .add_enabled(markers, egui::Button::new(tr("Next Marker")).shortcut_text("⌥→"))
                    .clicked()
                {
                    self.jump_to_marker(true);
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .add_enabled(has_clip, egui::Button::new(tr("Delete")).shortcut_text("⌫"))
                    .clicked()
                {
                    self.edit_delete();
                    ui.close_menu();
                }
                ui.separator();
                let all = if notes {
                    tr("Select All Notes")
                } else {
                    tr("Select All Clips")
                };
                if ui.add(egui::Button::new(all).shortcut_text("⌘A")).clicked() {
                    self.edit_select_all();
                    ui.close_menu();
                }
                if ui
                    .add_enabled(has_clip, egui::Button::new(tr("Deselect")).shortcut_text("Esc"))
                    .clicked()
                {
                    if has_notes {
                        self.piano.selected.clear();
                    } else {
                        self.selection.clear();
                    }
                    ui.close_menu();
                }
            });
            ui.menu_button(tr("Track"), |ui| {
                if ui
                    .add(egui::Button::new(tr("New Audio Track")).shortcut_text("⌘T"))
                    .clicked()
                {
                    self.add_track(TrackKind::Audio);
                    ui.close_menu();
                }
                if ui
                    .add(egui::Button::new(tr("New Instrument Track")).shortcut_text("⇧⌘T"))
                    .clicked()
                {
                    self.add_track(TrackKind::Instrument);
                    ui.close_menu();
                }
                if ui.button(tr("New Folder")).clicked() {
                    self.add_track(TrackKind::Folder);
                    ui.close_menu();
                }
                if let Some(id) = self.selected_track {
                    let folder = self
                        .session
                        .project
                        .track(id)
                        .is_some_and(|t| t.kind == TrackKind::Folder);
                    if !folder && ui.button(tr("Move to New Folder")).clicked() {
                        edit::move_to_folder(&mut self.session.project, id, None);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button(tr("Move Up")).clicked() {
                        edit::move_track(&mut self.session.project, id, -1);
                        ui.close_menu();
                    }
                    if ui.button(tr("Move Down")).clicked() {
                        edit::move_track(&mut self.session.project, id, 1);
                        ui.close_menu();
                    }
                    if ui.button(tr("Duplicate Track")).clicked() {
                        self.duplicate_track(id);
                        ui.close_menu();
                    }
                    ui.separator();
                    let frozen = self.session.project.track(id).is_some_and(|t| t.frozen.is_some());
                    if !folder && ui.button(tr("Bounce in Place")).clicked() {
                        self.bounce_track(id);
                        ui.close_menu();
                    }
                    if !folder
                        && ui
                            .button(if frozen { tr("Unfreeze") } else { tr("Freeze") })
                            .clicked()
                    {
                        self.toggle_freeze(id);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button(tr("Delete Track")).clicked() {
                        self.delete_track(id);
                        ui.close_menu();
                    }
                }
            });
            plugins::menu(self, ui);
            ui.menu_button(tr("View"), |ui| {
                let mixer = egui::Button::new(tr("Mixer"))
                    .shortcut_text("Tab")
                    .selected(self.show_bottom && self.bottom == BottomTab::Mixer);
                if ui.add(mixer).clicked()
                {
                    self.show_bottom = true;
                    self.bottom = BottomTab::Mixer;
                    ui.close_menu();
                }
                if ui
                    .selectable_label(self.show_bottom && self.bottom == BottomTab::Editor, tr("Editor"))
                    .clicked()
                {
                    self.show_bottom = true;
                    self.bottom = BottomTab::Editor;
                    ui.close_menu();
                }
                if ui.checkbox(&mut self.show_bottom, tr("Show Bottom Panel")).clicked() {
                    ui.close_menu();
                }
                ui.checkbox(&mut self.view.follow, tr("Follow Playhead"));
                ui.checkbox(&mut self.show_history, tr("Undo History"));
                ui.checkbox(&mut self.analyzer.open, tr("Spectrum Analyzer"))
                    .on_hover_text(tr("The master's spectrum, with the selected track's over it"));
                ui.checkbox(&mut self.snap_to_edges, tr("Snap to Clip Edges"))
                    .on_hover_text(tr("Dragged clips and their edges snap to other clips, markers, the loop and the playhead; hold ⌥ to drag freely"));
                ui.separator();
                ui.menu_button(tr("Language"), |ui| {
                    let system = i18n::Lang::system();
                    let mut choice = self.language;
                    ui.radio_value(&mut choice, None, trf!("System ({name})", name = system.name()));
                    for lang in i18n::Lang::ALL {
                        ui.radio_value(&mut choice, Some(lang), lang.name());
                    }
                    if choice != self.language {
                        self.language = choice;
                        i18n::set_lang(choice.unwrap_or(system));
                        ui.close_menu();
                    }
                });
            });
            ui.menu_button(tr("Help"), |ui| {
                ui.label(format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION")));
                update::menu(self, ui);
                licenses::menu(self, ui);
                ui.separator();
                for (k, v) in [
                    ("Space", tr("Play / Stop")),
                    ("R", tr("Record")),
                    ("Return", tr("Go to start")),
                    ("← →", tr("Move playhead")),
                    ("S", tr("Split at playhead")),
                    ("L / K", tr("Loop / Metronome")),
                    ("⌘D, ⌘C, ⌘V", tr("Duplicate, copy, paste")),
                    ("Tab", tr("Mixer / Editor")),
                    ("⌘ + scroll", tr("Zoom")),
                    ("⌥ while dragging", tr("Ignore the grid")),
                    ("Shift-drag ruler", tr("Set loop")),
                    ("Double-click lane", tr("New MIDI clip")),
                ] {
                    ui.horizontal(|ui| {
                        ui.add_sized([120.0, 16.0], egui::Label::new(egui::RichText::new(k).strong()));
                        ui.label(v);
                    });
                }
            });
        });
    }

    fn dialogs(&mut self, ctx: &Context) {
        recovery::window(self, ctx);
        if let Some(action) = self.pending.clone() {
            let mut choice = None;
            egui::Window::new(tr("Unsaved changes"))
                // The same window whatever the language.
                .id(egui::Id::new("Unsaved changes window"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(tr("Do you want to save the changes to this project?"));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr("Save")).clicked() {
                            choice = Some(1);
                        }
                        if ui.button(tr("Don't Save")).clicked() {
                            choice = Some(2);
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            choice = Some(0);
                        }
                    });
                });
            match choice {
                Some(1) => {
                    self.pending = None;
                    if self.save(false) {
                        self.run_pending(action, ctx);
                    }
                }
                Some(2) => {
                    self.pending = None;
                    self.session.dirty = false;
                    self.run_pending(action, ctx);
                }
                Some(_) => self.pending = None,
                None => {}
            }
        }

        export::window(self, ctx);
        devices::window(self, ctx);
        analyzer::window(self, ctx);
        history::window(self, ctx);
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&self.status).color(theme::TEXT_DIM).small());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let p = &self.session.project;
                ui.label(
                    egui::RichText::new(trf!(
                        "{tracks} tracks · {sources} sources",
                        tracks = p.tracks.len(),
                        sources = p.sources.len()
                    ))
                    .color(theme::TEXT_DIM)
                    .small(),
                );
                if self.loading > 0 {
                    ui.spinner();
                    ui.label(egui::RichText::new(tr("Importing…")).small());
                }
            });
        });
    }

    fn update_meters(&mut self) {
        const DECAY: f32 = 0.86;
        for v in self.track_meters.values_mut() {
            v[0] *= DECAY;
            v[1] *= DECAY;
        }
        self.master_meter = self.master_meter.map(|v| v * DECAY);
        if let Some(input) = &self.input {
            let levels = input.levels();
            self.input_meter.resize(levels.len(), 0.0);
            for (v, level) in self.input_meter.iter_mut().zip(levels) {
                *v = (*v * DECAY).max(level);
            }
        }
        if let Some(o) = &self.output {
            let (tracks, master) = o.meters.take();
            for (id, peak) in tracks {
                let slot = self.track_meters.entry(id).or_default();
                slot[0] = slot[0].max(peak[0]);
                slot[1] = slot[1].max(peak[1]);
            }
            self.master_meter = [
                self.master_meter[0].max(master[0]),
                self.master_meter[1].max(master[1]),
            ];
            self.loudness = o.meters.loudness();
        }
    }
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string(catalog::URL_KEY, self.plugins.browser.url.trim().to_string());
        self.updater.save(storage);
        devices::save(&self.devices, storage);
        devices::save_offset(self.record_offset_ms, storage);
        devices::save_midi(self.midi_port.as_deref(), storage);
        storage.set_string(SNAP_TO_EDGES_KEY, self.snap_to_edges.to_string());
        storage.set_string(LANGUAGE_KEY, self.language.map_or("", |l| l.code()).to_string());
        recovery::save_recent(&self.recent, storage);
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.allow_close && self.session.dirty {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.pending = Some(Pending::Quit);
            } else {
                // Quitting with the changes saved or thrown away: nothing to recover.
                self.autosave.discard();
            }
        }
        recovery::tick(self, ctx);
        self.sync_input();
        if let (Some(input), Some(output)) = (&mut self.input, &mut self.output) {
            input.drain(output);
        }
        self.receive_midi();
        self.receive_loads();
        update::poll(self, ctx);
        devices::recover(self, ctx);
        self.update_meters();
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.import_files(dropped);
        }
        if self.pending.is_none() && !self.export.open && self.autosave.offer.is_none() {
            self.shortcuts(ctx);
        }

        if dialog::shown() != self.dialogs_seen {
            self.dialogs_seen = dialog::shown();
            if let Some(bar) = self.menu_bar {
                dialog::close_menus(ctx, bar);
            }
        }
        egui::TopBottomPanel::top("menu").show(ctx, |ui| self.menu_bar(ui));
        self.menu_open = self.menu_bar.is_some_and(|bar| dialog::menu_open(ctx, bar));
        egui::TopBottomPanel::top("transport")
            .frame(
                egui::Frame::new()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin::symmetric(10, 6)),
            )
            .show(ctx, |ui| transport::show(self, ui));
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::symmetric(10, 3)),
            )
            .show(ctx, |ui| self.status_bar(ui));
        if self.show_bottom {
            // Leave the timeline room for a few tracks however small the window is.
            let height = ctx.screen_rect().height();
            egui::TopBottomPanel::bottom("bottom")
                .resizable(true)
                .default_height(300.0_f32.min(height * 0.38))
                .min_height(160.0)
                .max_height((height * 0.45).max(height - 400.0).max(160.0))
                .frame(
                    egui::Frame::new()
                        .fill(theme::PANEL)
                        .inner_margin(egui::Margin::same(6)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.bottom, BottomTab::Mixer, tr("Mixer"));
                        ui.selectable_value(&mut self.bottom, BottomTab::Editor, tr("Editor"));
                    });
                    ui.separator();
                    match self.bottom {
                        BottomTab::Mixer => mixer::show(self, ui),
                        BottomTab::Editor => editor::show(self, ui),
                    }
                });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG))
            .show(ctx, |ui| timeline::show(self, ui));

        self.dialogs(ctx);
        plugins::manager(self, ctx);

        // One undo step per finished gesture.
        let busy = ctx.input(|i| i.pointer.any_down()) || ctx.wants_keyboard_input();
        if !busy {
            self.session.commit();
        }
        if let Some(o) = &mut self.output {
            let mut project = self.session.project.clone();
            if project.click.only_recording && self.recording.is_none() {
                project.metronome = false;
            }
            o.publish(project);
        }
        let title = self.session.title();
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        if self.is_playing() || self.loading > 0 {
            ctx.request_repaint();
        } else if self.input.is_some() {
            // The input's level moves whether or not anything plays.
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        } else if self.master_meter[0] > 0.001 || self.master_meter[1] > 0.001 {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }
    }
}

/// Opens the main window. `open` is a project to open instead of the demo song.
pub fn run(open: Option<PathBuf>) -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../../packaging/icon.png")).ok();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([960.0, 600.0])
        .with_drag_and_drop(true);
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, open)))),
    )
}

/// Puts a key or controller played into a MIDI recording.
fn record_midi(notes: &mut edit::RecordedNotes, played: audio3ditor_audio::Played) {
    match played.event {
        MidiEvent::Note { pitch, velocity } => notes.key(pitch, velocity, played.pos),
        MidiEvent::Control(c, value) => notes.control(c, value, played.pos),
    }
}
