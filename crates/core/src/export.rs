//! Offline rendering to audio files: the mixdown, one track or clip on its own, and stems.
//!
//! Every export renders through the same [`Engine`] as playback, with the metronome off. The
//! engine's output limiter is turned off, so normalisation can measure the true peak or the
//! loudness (one extra rendering pass) and every overload is handled once, when samples are
//! quantised.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use audio3ditor_dsp::{Engine, Loudness, LoudnessReading, drums};
use audio3ditor_types::{
    AudioData, AutomationParam, Clip, ClipKind, Id, MidiClip, Note, PluginEngine, PluginInstance, Project,
    TrackKind, db_to_gain, gain_to_db,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    Wav,
    Aiff,
    /// Lossless and compressed; 16 or 24-bit only.
    Flac,
    /// Lossy, at [`ExportOptions::mp3_kbps`]; the sample format doesn't apply. 48 kHz at most.
    Mp3,
}

/// The constant bitrates offered for MP3, in kbit/s.
pub const MP3_BITRATES: [u32; 4] = [128, 192, 256, 320];

/// The sample rates MP3 can hold (MPEG-1, 2 and 2.5 Layer III).
const MP3_RATES: [u32; 9] = [
    8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
];

impl FileType {
    pub const ALL: [FileType; 4] = [FileType::Wav, FileType::Aiff, FileType::Flac, FileType::Mp3];

    pub fn label(self) -> &'static str {
        match self {
            FileType::Wav => "WAV",
            FileType::Aiff => "AIFF",
            FileType::Flac => "FLAC",
            FileType::Mp3 => "MP3",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            FileType::Wav => "wav",
            FileType::Aiff => "aiff",
            FileType::Flac => "flac",
            FileType::Mp3 => "mp3",
        }
    }

    /// Whether files of this type can hold samples in `format`.
    pub fn supports(self, format: SampleFormat) -> bool {
        !(self == FileType::Flac && format.is_float())
    }

    /// Whether files of this type can be at `rate` Hz.
    pub fn supports_rate(self, rate: u32) -> bool {
        self != FileType::Mp3 || MP3_RATES.contains(&rate)
    }

    /// Whether the sample format (and so dither) applies: MP3 is encoded from the mix as it is.
    pub fn has_sample_format(self) -> bool {
        self != FileType::Mp3
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    Int16,
    Int24,
    Float32,
}

impl SampleFormat {
    pub const ALL: [SampleFormat; 3] = [SampleFormat::Int16, SampleFormat::Int24, SampleFormat::Float32];

    pub fn label(self) -> &'static str {
        match self {
            SampleFormat::Int16 => "16-bit",
            SampleFormat::Int24 => "24-bit",
            SampleFormat::Float32 => "32-bit float",
        }
    }

    pub fn bits(self) -> u16 {
        match self {
            SampleFormat::Int16 => 16,
            SampleFormat::Int24 => 24,
            SampleFormat::Float32 => 32,
        }
    }

    pub fn is_float(self) -> bool {
        self == SampleFormat::Float32
    }
}

/// What one exported file contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Everything that is audible, through the master bus.
    Mix,
    /// One track as it sounds when soloed.
    Track(Id),
    /// One clip on its track, as it sounds when soloed, over the clip's own span.
    Clip(Id),
}

/// How an export is brought to a level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Normalize {
    /// Scale so the loudest sample peaks at this level in dBFS.
    Peak(f32),
    /// Scale so the integrated loudness (EBU R128) is `lufs`, without lifting the peak above
    /// `ceiling_db` dBFS. Only for single files: stems have no loudness of their own to aim for.
    Loudness { lufs: f32, ceiling_db: f32 },
}

/// What a single-file export wrote.
#[derive(Debug, Clone, Copy)]
pub struct ExportReport {
    /// The loudness and peak of the file as written.
    pub loudness: LoudnessReading,
    /// The gain normalisation applied, in dB.
    pub gain_db: f32,
    /// Whether the peak ceiling kept loudness normalisation short of its target.
    pub limited_by_ceiling: bool,
}

/// The gain in dB that brings `measured` to `lufs` without lifting its peak over `ceiling_db`, and
/// whether the ceiling held it back. Silence gets no gain.
pub fn loudness_gain(measured: LoudnessReading, lufs: f32, ceiling_db: f32) -> (f32, bool) {
    if !measured.integrated.is_finite() || !measured.peak_db.is_finite() {
        return (0.0, false);
    }
    let wanted = lufs - measured.integrated;
    let room = ceiling_db - measured.peak_db;
    if wanted > room {
        (room, true)
    } else {
        (wanted, false)
    }
}

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub sample_rate: u32,
    pub file_type: FileType,
    pub format: SampleFormat,
    /// Beats. A clip target uses the clip's own span instead.
    pub start: f64,
    pub end: f64,
    /// Seconds rendered past `end` for reverb and delay tails.
    pub tail: f64,
    /// The level to scale the result to; `None` keeps the level as mixed. Stems share one gain,
    /// so their balance is kept.
    pub normalize: Option<Normalize>,
    /// Adds triangular (TPDF) dither before rounding to 16 or 24 bits.
    pub dither: bool,
    /// The constant bitrate of MP3 files, in kbit/s (one of [`MP3_BITRATES`]).
    pub mp3_kbps: u32,
}

impl ExportOptions {
    fn pass(&self, project: Project, path: PathBuf, start: f64, end: f64) -> Pass {
        let rate = self.sample_rate as f64;
        let start = project.beats_to_secs(start);
        let end = project.beats_to_secs(end).max(start) + self.tail.max(0.0);
        Pass {
            frames: ((end - start) * rate).ceil() as usize,
            start,
            project,
            path,
        }
    }
}

/// Renders `target` to one stereo file, reporting progress from 0 to 1.
pub fn export(
    project: &Project,
    target: Target,
    path: &Path,
    options: &ExportOptions,
    progress: impl FnMut(f32),
) -> Result<ExportReport> {
    let mut p = offline(project);
    let (start, end) = match target {
        Target::Mix => (options.start, options.end),
        Target::Track(id) => {
            if p.track(id).is_none() {
                bail!("the track no longer exists");
            }
            solo(&mut p, id);
            (options.start, options.end)
        }
        Target::Clip(id) => {
            let (t, c) = p.find_clip(id).context("the clip no longer exists")?;
            let clip = p.tracks[t].clips[c].clone();
            let track = &mut p.tracks[t];
            track.clips.retain(|c| c.id == id);
            let track = track.id;
            solo(&mut p, track);
            (clip.start, clip.end(&p.tempo()))
        }
    };
    if end <= start {
        bail!("there is nothing to export");
    }
    let (mut files, gain_db, limited_by_ceiling) = render(
        &[options.pass(p, path.to_path_buf(), start, end)],
        options,
        progress,
    )?;
    Ok(ExportReport {
        loudness: files.remove(0),
        gain_db,
        limited_by_ceiling,
    })
}

/// The tracks that get a stem: those audible in the mix that have clips.
pub fn stem_tracks(project: &Project) -> Vec<Id> {
    let any_solo = project.any_solo();
    project
        .tracks
        .iter()
        .filter(|t| !t.mute && (!any_solo || t.solo) && !t.clips.is_empty())
        .map(|t| t.id)
        .collect()
}

/// Renders each of [`stem_tracks`] to its own file in `dir`, all over the same span so they line up
/// at zero in another DAW. Stems include each track's instrument, effects, volume and pan but not
/// the master bus, so together they add up to the mix before master effects. Returns the files
/// written.
pub fn export_stems(
    project: &Project,
    dir: &Path,
    options: &ExportOptions,
    progress: impl FnMut(f32),
) -> Result<Vec<PathBuf>> {
    let tracks = stem_tracks(project);
    if tracks.is_empty() {
        bail!("no audible track has clips");
    }
    if options.end <= options.start {
        bail!("there is nothing to export");
    }
    if matches!(options.normalize, Some(Normalize::Loudness { .. })) {
        bail!("stems can't be normalised to a loudness; use peak normalisation");
    }
    let ext = options.file_type.extension();
    let passes: Vec<Pass> = tracks
        .iter()
        .enumerate()
        .map(|(i, &id)| {
            let mut p = offline(project);
            p.master.effects.clear();
            p.master.volume_db = 0.0;
            p.master.automation.clear();
            solo(&mut p, id);
            let name = p.track(id).map(|t| t.name.as_str()).unwrap_or_default();
            let path = dir.join(stem_file_name(&project.name, i, name, ext));
            options.pass(p, path, options.start, options.end)
        })
        .collect();
    render(&passes, options, progress)?;
    Ok(passes.into_iter().map(|p| p.path).collect())
}

/// The strengths each drum pad is rendered at by [`export_kit_samples`], as a name and a MIDI
/// velocity, so another sampler can switch layers as a real drum brightens with harder hits.
pub const VELOCITY_LAYERS: [(&str, u8); 3] = [("soft", 48), ("medium", 88), ("hard", 127)];

/// Seconds of a kit's room reverb kept after a hit has died away.
const ROOM_TAIL: f64 = 1.2;

/// Renders every pad of drum kit `plugin` at each of [`VELOCITY_LAYERS`] to its own one-shot
/// file in `dir`, named `<note> <pad> (<layer>).<ext>`, as the kit plays them, room included, for
/// use in other samplers. `options.start`, `end` and `tail` are ignored, and the files keep the
/// level each hit plays at, so soft hits stay quieter. Returns the files written.
pub fn export_kit_samples(
    plugin: &PluginInstance,
    dir: &Path,
    options: &ExportOptions,
    progress: impl FnMut(f32),
) -> Result<Vec<PathBuf>> {
    let PluginEngine::Drums(kit) = &plugin.engine else {
        bail!("{} is not a drum kit", plugin.name);
    };
    if matches!(options.normalize, Some(Normalize::Loudness { .. })) {
        bail!("drum samples can't be normalised to a loudness; use peak normalisation");
    }
    let room = if kit.room > 0.0 { ROOM_TAIL } else { 0.0 };
    let ext = options.file_type.extension();
    let mut passes = Vec::new();
    for pad in &kit.pads {
        for (layer, velocity) in VELOCITY_LAYERS {
            let mut p = Project::default();
            let track = p.add_track(TrackKind::Instrument);
            let clip = p.alloc_id();
            let t = p.track_mut(track).context("the track was just added")?;
            t.plugin = Some(plugin.clone());
            t.clips.push(Clip {
                id: clip,
                name: pad.name.clone(),
                start: 0.0,
                kind: ClipKind::Midi(MidiClip {
                    length: HIT_BEATS,
                    notes: vec![Note {
                        pitch: pad.note,
                        velocity,
                        start: 0.0,
                        length: HIT_BEATS,
                    }],
                }),
            });
            let secs = drums::length(&pad.sound) + room;
            let end = p.secs_to_beats(secs).max(HIT_BEATS);
            let name = format!("{:02} {} ({layer}).{ext}", pad.note, safe_name(&pad.name));
            passes.push(
                ExportOptions {
                    tail: 0.0,
                    ..options.clone()
                }
                .pass(p, dir.join(name), 0.0, end),
            );
        }
    }
    if passes.is_empty() {
        bail!("the kit has no pads");
    }
    render(&passes, options, progress)?;
    Ok(passes.into_iter().map(|p| p.path).collect())
}

/// The length of the note that triggers a one-shot pad.
const HIT_BEATS: f64 = 0.25;

/// `<song> - 01 <track>.<ext>`, with characters that can't appear in file names replaced.
pub fn stem_file_name(song: &str, index: usize, track: &str, ext: &str) -> String {
    format!(
        "{} - {:02} {}.{ext}",
        safe_name(song),
        index + 1,
        safe_name(track)
    )
}

/// `name` with characters that can't appear in a file name replaced.
pub fn safe_name(name: &str) -> String {
    let name: String = name
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '/' | ':' | '\\') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    match name.trim_start_matches('.') {
        "" => "Untitled".into(),
        s => s.into(),
    }
}

/// The longest tail rendered after a track's last clip, in seconds, for reverbs and delays to die
/// away. Silence at the end of it is trimmed.
const RENDER_TAIL: f64 = 10.0;

/// Below this level the end of a rendered track counts as silence.
const SILENCE: f32 = 1e-5;

/// Renders `track` as it plays, with its instrument and effects but before its volume, pan and
/// sends, at `sample_rate`: only `clips` of it, or all its clips. Returns the beat the render
/// starts at and the audio, which runs on past the last clip until the effects fall silent; or
/// `None` when there is nothing to render.
pub fn render_track(
    project: &Project,
    track: Id,
    clips: Option<&[Id]>,
    sample_rate: u32,
) -> Result<Option<(f64, AudioData)>> {
    let mut p = offline(project);
    p.master.effects.clear();
    p.master.volume_db = 0.0;
    p.master.automation.clear();
    for bus in &mut p.buses {
        bus.mute = true;
    }
    let tempo = p.tempo();
    let t = p.track_mut(track).context("the track no longer exists")?;
    t.frozen = None;
    t.volume_db = 0.0;
    t.pan = 0.0;
    // The effects play with their automation; the fader and pan are left out.
    t.automation
        .retain(|l| matches!(l.param, AutomationParam::Effect { .. }));
    t.sends.clear();
    if let Some(keep) = clips {
        t.clips.retain(|c| keep.contains(&c.id));
    }
    let start = t.clips.iter().map(|c| c.start).reduce(f64::min);
    let end = t.clips.iter().map(|c| c.end(&tempo)).reduce(f64::max);
    let (Some(start), Some(end)) = (start, end) else {
        return Ok(None);
    };
    if end <= start {
        return Ok(None);
    }
    solo(&mut p, track);
    let options = ExportOptions {
        sample_rate,
        file_type: FileType::Wav,
        format: SampleFormat::Float32,
        start,
        end,
        tail: RENDER_TAIL,
        normalize: None,
        dither: false,
        mp3_kbps: 192,
    };
    let pass = options.pass(p, PathBuf::new(), start, end);
    let (mut l, mut r) = (Vec::with_capacity(pass.frames), Vec::with_capacity(pass.frames));
    render_pass(&pass, sample_rate, |a, b| {
        l.extend_from_slice(a);
        r.extend_from_slice(b);
        Ok(())
    })?;
    // Keep the clips whole, and the tail until it falls silent.
    let body = (pass.project.beats_to_secs(end - start) * sample_rate as f64).ceil() as usize;
    let last = l
        .iter()
        .zip(&r)
        .rposition(|(a, b)| a.abs().max(b.abs()) > SILENCE)
        .map_or(0, |i| i + 1);
    let len = last.max(body).min(l.len());
    l.truncate(len);
    r.truncate(len);
    Ok(Some((
        start,
        AudioData {
            sample_rate,
            channels: vec![l, r],
        },
    )))
}

/// A copy of the project for rendering offline.
fn offline(project: &Project) -> Project {
    let mut p = project.clone();
    p.metronome = false;
    p
}

/// Makes `id` the only audible track.
fn solo(project: &mut Project, id: Id) {
    for t in &mut project.tracks {
        t.solo = t.id == id;
        if t.id == id {
            t.mute = false;
        }
    }
}

struct Pass {
    project: Project,
    /// Seconds.
    start: f64,
    frames: usize,
    path: PathBuf,
}

/// Renders every pass to its file. Returns the loudness of each file as written, the gain applied
/// in dB, and whether a loudness target was held back by its ceiling.
fn render(
    passes: &[Pass],
    options: &ExportOptions,
    mut progress: impl FnMut(f32),
) -> Result<(Vec<LoudnessReading>, f32, bool)> {
    let rate = options.sample_rate;
    let frames: usize = passes.iter().map(|p| p.frames).sum();
    let work = (frames * if options.normalize.is_some() { 2 } else { 1 }).max(1) as f64;
    let mut done = 0usize;
    let mut report = |n: usize| {
        done += n;
        progress((done as f64 / work).min(1.0) as f32);
    };

    let (gain, limited) = match options.normalize {
        Some(Normalize::Peak(db)) => {
            let mut peak = 0.0f32;
            for pass in passes {
                render_pass(pass, rate, |l, r| {
                    peak = l.iter().chain(r).fold(peak, |m, v| m.max(v.abs()));
                    report(l.len());
                    Ok(())
                })?;
            }
            (if peak > 0.0 { db_to_gain(db) / peak } else { 1.0 }, false)
        }
        Some(Normalize::Loudness { lufs, ceiling_db }) => {
            let mut meter = Loudness::new(rate);
            for pass in passes {
                render_pass(pass, rate, |l, r| {
                    meter.process(l, r);
                    report(l.len());
                    Ok(())
                })?;
            }
            let (db, limited) = loudness_gain(meter.reading(), lufs, ceiling_db);
            (db_to_gain(db), limited)
        }
        None => (1.0, false),
    };

    let mut readings = Vec::with_capacity(passes.len());
    for pass in passes {
        let mut out = Output::create(&pass.path, options, pass.frames)
            .with_context(|| format!("couldn't create {}", pass.path.display()))?;
        let mut q = Quantizer::new(options.format, options.dither);
        let mut meter = Loudness::new(rate);
        let (mut l_out, mut r_out) = (Vec::new(), Vec::new());
        render_pass(pass, rate, |l, r| {
            l_out.clear();
            r_out.clear();
            l_out.extend(l.iter().map(|v| (v * gain).clamp(-1.0, 1.0)));
            r_out.extend(r.iter().map(|v| (v * gain).clamp(-1.0, 1.0)));
            meter.process(&l_out, &r_out);
            for (&a, &b) in l_out.iter().zip(&r_out) {
                for v in [a, b] {
                    if options.format.is_float() || !options.file_type.has_sample_format() {
                        out.float(v)?;
                    } else {
                        out.int(q.int(v))?;
                    }
                }
            }
            report(l.len());
            Ok(())
        })
        .and_then(|()| out.finish())
        .with_context(|| format!("couldn't write {}", pass.path.display()))?;
        readings.push(meter.reading());
    }
    progress(1.0);
    Ok((readings, gain_to_db(gain), limited))
}

fn render_pass(pass: &Pass, rate: u32, mut each: impl FnMut(&[f32], &[f32]) -> Result<()>) -> Result<()> {
    const CHUNK: usize = 4096;
    let mut engine = Engine::new(rate);
    engine.set_limit(false);
    let (mut l, mut r) = (vec![0.0f32; CHUNK], vec![0.0f32; CHUNK]);
    let mut done = 0;
    while done < pass.frames {
        let n = (pass.frames - done).min(CHUNK);
        let t = pass.start + done as f64 / rate as f64;
        engine.render(&pass.project, t, &mut l[..n], &mut r[..n], None);
        each(&l[..n], &r[..n])?;
        done += n;
    }
    Ok(())
}

/// Rounds to integer samples, with optional TPDF dither of ±1 LSB from a fixed-seed generator, so
/// the same export always gives the same file.
struct Quantizer {
    scale: f64,
    dither: bool,
    state: u64,
}

impl Quantizer {
    fn new(format: SampleFormat, dither: bool) -> Self {
        Self {
            scale: (1u64 << (format.bits() - 1)) as f64,
            dither,
            state: 0x9E37_79B9_7F4A_7C15,
        }
    }

    fn int(&mut self, v: f32) -> i32 {
        let mut x = v as f64 * self.scale;
        if self.dither {
            x += self.uniform() + self.uniform() - 1.0;
        }
        x.round().clamp(-self.scale, self.scale - 1.0) as i32
    }

    fn uniform(&mut self) -> f64 {
        // xorshift64*
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        let x = self.state.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
}

const CHANNELS: u16 = 2;

enum Output {
    Wav(hound::WavWriter<BufWriter<File>>, SampleFormat),
    Aiff(BufWriter<File>, SampleFormat, u64),
    /// The interleaved samples, encoded when the file is finished: the encoder needs them all.
    Flac {
        file: File,
        samples: Vec<i32>,
        bits: u16,
        rate: u32,
    },
    /// Samples wait in `pending` until there are enough for the encoder; the file is written when
    /// it is finished, so the tag at its start can be filled in.
    Mp3 {
        file: File,
        encoder: Box<rusty_mp3::Mp3Encoder>,
        pending: Vec<f32>,
        bytes: Vec<u8>,
        /// The length of the first packet, the tag's placeholder; `None` until it is out.
        first: Option<usize>,
        rate: u32,
    },
}

/// Interleaved samples handed to the MP3 encoder at a time.
const MP3_CHUNK: usize = 1152 * 2 * 16;

impl Output {
    fn create(path: &Path, options: &ExportOptions, frames: usize) -> Result<Self> {
        let format = options.format;
        Ok(match options.file_type {
            FileType::Wav => {
                let spec = hound::WavSpec {
                    channels: CHANNELS,
                    sample_rate: options.sample_rate,
                    bits_per_sample: format.bits(),
                    sample_format: if format.is_float() {
                        hound::SampleFormat::Float
                    } else {
                        hound::SampleFormat::Int
                    },
                };
                Output::Wav(hound::WavWriter::create(path, spec)?, format)
            }
            FileType::Aiff => {
                let data = frames as u64 * CHANNELS as u64 * (format.bits() / 8) as u64;
                let mut w = BufWriter::new(File::create(path)?);
                aiff_header(&mut w, options.sample_rate, frames, format, data)?;
                Output::Aiff(w, format, data)
            }
            FileType::Flac => {
                if !FileType::Flac.supports(format) {
                    bail!("FLAC holds 16 or 24-bit samples, not 32-bit float");
                }
                Output::Flac {
                    file: File::create(path)?,
                    samples: Vec::with_capacity(frames * CHANNELS as usize),
                    bits: format.bits(),
                    rate: options.sample_rate,
                }
            }
            FileType::Mp3 => {
                if !FileType::Mp3.supports_rate(options.sample_rate) {
                    bail!(
                        "MP3 can't be at {} Hz: choose 48 kHz or lower",
                        options.sample_rate
                    );
                }
                if !MP3_BITRATES.contains(&options.mp3_kbps) {
                    bail!("MP3 can't be at {} kbit/s", options.mp3_kbps);
                }
                Output::Mp3 {
                    file: File::create(path)?,
                    encoder: Box::new(rusty_mp3::Mp3Encoder::new(rusty_mp3::Mp3EncoderConfig {
                        bitrate_kbps: options.mp3_kbps,
                        vbr_quality: None,
                    })),
                    pending: Vec::with_capacity(MP3_CHUNK),
                    bytes: Vec::with_capacity(
                        frames / 1152 * (options.mp3_kbps as usize * 1000 / 8 * 1152 / 44_100 + 1),
                    ),
                    first: None,
                    rate: options.sample_rate,
                }
            }
        })
    }

    fn int(&mut self, v: i32) -> Result<()> {
        match self {
            Output::Wav(w, SampleFormat::Int16) => w.write_sample(v as i16)?,
            Output::Wav(w, _) => w.write_sample(v)?,
            Output::Aiff(w, SampleFormat::Int16, _) => w.write_all(&(v as i16).to_be_bytes())?,
            Output::Aiff(w, _, _) => w.write_all(&v.to_be_bytes()[1..])?,
            Output::Flac { samples, .. } => samples.push(v),
            Output::Mp3 { .. } => unreachable!("MP3 takes float samples"),
        }
        Ok(())
    }

    fn float(&mut self, v: f32) -> Result<()> {
        match self {
            Output::Wav(w, _) => w.write_sample(v)?,
            Output::Aiff(w, _, _) => w.write_all(&v.to_be_bytes())?,
            Output::Flac { .. } => unreachable!("FLAC is never float"),
            Output::Mp3 {
                encoder,
                pending,
                bytes,
                first,
                rate,
                ..
            } => {
                pending.push(v);
                if pending.len() >= MP3_CHUNK {
                    mp3_push(encoder, pending, *rate, bytes, first)?;
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<()> {
        match self {
            Output::Wav(w, _) => w.finalize()?,
            Output::Aiff(mut w, _, data) => {
                if data % 2 == 1 {
                    w.write_all(&[0])?;
                }
                w.flush()?;
            }
            Output::Flac {
                mut file,
                samples,
                bits,
                rate,
            } => file.write_all(&encode_flac(&samples, bits, rate)?)?,
            Output::Mp3 {
                mut file,
                mut encoder,
                mut pending,
                mut bytes,
                mut first,
                rate,
            } => {
                // An empty export still fixes the format, so the file is a valid stream.
                if !pending.is_empty() || first.is_none() {
                    mp3_push(&mut encoder, &mut pending, rate, &mut bytes, &mut first)?;
                }
                encoder.finish();
                mp3_drain(&mut encoder, &mut bytes, &mut first);
                // The first packet held the place of the tag that gives players the encoder delay
                // and padding, so they can play exactly the samples exported.
                if let (Some(tag), Some(len)) = (encoder.lame_tag_frame(), first) {
                    if tag.len() == len {
                        bytes[..len].copy_from_slice(tag);
                    }
                }
                file.write_all(&bytes)?;
            }
        }
        Ok(())
    }
}

fn mp3_push(
    encoder: &mut rusty_mp3::Mp3Encoder,
    pending: &mut Vec<f32>,
    rate: u32,
    bytes: &mut Vec<u8>,
    first: &mut Option<usize>,
) -> Result<()> {
    encoder
        .push_pcm_f32(pending, CHANNELS, rate)
        .map_err(|e| anyhow::anyhow!("couldn't encode MP3: {e}"))?;
    pending.clear();
    mp3_drain(encoder, bytes, first);
    Ok(())
}

fn mp3_drain(encoder: &mut rusty_mp3::Mp3Encoder, bytes: &mut Vec<u8>, first: &mut Option<usize>) {
    while let Ok(packet) = encoder.next_packet() {
        first.get_or_insert(packet.len());
        bytes.extend_from_slice(&packet);
    }
}

/// Encodes interleaved stereo `samples` of `bits` bits as a FLAC file.
fn encode_flac(samples: &[i32], bits: u16, rate: u32) -> Result<Vec<u8>> {
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, e)| anyhow::anyhow!("FLAC settings: {e:?}"))?;
    let source =
        flacenc::source::MemSource::from_samples(samples, CHANNELS as usize, bits as usize, rate as usize);
    let mut stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|e| anyhow::anyhow!("couldn't encode FLAC: {e:?}"))?;
    // A fixed-blocksize stream gives the same minimum and maximum block size even though its last
    // frame is shorter; the encoder lowers the minimum to that frame, and decoders then read the
    // frame headers as a variable-blocksize stream's.
    stream
        .stream_info_mut()
        .set_block_sizes(config.block_size, config.block_size)
        .map_err(|e| anyhow::anyhow!("couldn't encode FLAC: {e:?}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream
        .write(&mut sink)
        .map_err(|e| anyhow::anyhow!("couldn't encode FLAC: {e:?}"))?;
    Ok(sink.into_inner())
}

/// Writes the AIFF chunks up to the sample data, which is `data` bytes long. 32-bit float needs
/// AIFF-C with the `fl32` compression type.
fn aiff_header(w: &mut impl Write, rate: u32, frames: usize, format: SampleFormat, data: u64) -> Result<()> {
    let float = format.is_float();
    // COMM: channels, frames, bits, rate; AIFF-C adds the type and a padded Pascal string.
    let comm: u32 = if float { 18 + 4 + 10 } else { 18 };
    let ssnd = 8 + data;
    let form = 4 + if float { 12 } else { 0 } + 8 + comm as u64 + 8 + ssnd + data % 2;
    if form > u32::MAX as u64 {
        bail!("the file would be larger than AIFF's 4 GB limit");
    }
    w.write_all(b"FORM")?;
    w.write_all(&(form as u32).to_be_bytes())?;
    w.write_all(if float { b"AIFC" } else { b"AIFF" })?;
    if float {
        w.write_all(b"FVER")?;
        w.write_all(&4u32.to_be_bytes())?;
        w.write_all(&0xA280_5140u32.to_be_bytes())?;
    }
    w.write_all(b"COMM")?;
    w.write_all(&comm.to_be_bytes())?;
    w.write_all(&(CHANNELS as i16).to_be_bytes())?;
    w.write_all(&(frames as u32).to_be_bytes())?;
    w.write_all(&(format.bits() as i16).to_be_bytes())?;
    w.write_all(&extended(rate))?;
    if float {
        w.write_all(b"fl32")?;
        w.write_all(b"\x08Float 32\0")?;
    }
    w.write_all(b"SSND")?;
    w.write_all(&(ssnd as u32).to_be_bytes())?;
    w.write_all(&[0; 8])?; // offset and block size
    Ok(())
}

/// The sample rate as an 80-bit IEEE extended float, as AIFF stores it.
fn extended(rate: u32) -> [u8; 10] {
    let mut out = [0; 10];
    if rate == 0 {
        return out;
    }
    let e = 31 - rate.leading_zeros();
    out[..2].copy_from_slice(&((16383 + e) as u16).to_be_bytes());
    out[2..].copy_from_slice(&((rate as u64) << (63 - e)).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use std::fs;

    use audio3ditor_types::{AudioData, EffectKind, TrackKind};

    use super::*;
    use crate::{edit, io};

    const RATE: u32 = 8000;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("audio3ditor-test-export-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tone(freq: f32, level: f32) -> AudioData {
        let ch: Vec<f32> = (0..RATE)
            .map(|i| (i as f32 * freq * std::f32::consts::TAU / RATE as f32).sin() * level)
            .collect();
        AudioData {
            sample_rate: RATE,
            channels: vec![ch.clone(), ch],
        }
    }

    /// Two audio tracks, each with a one-second tone at beat 0, and a muted third.
    fn song() -> (Project, [Id; 3]) {
        let mut p = Project {
            name: "My: Song".into(),
            ..Default::default()
        };
        let mut ids = [0; 3];
        for (i, (freq, level)) in [(220.0, 0.3), (330.0, 0.2), (440.0, 0.5)].into_iter().enumerate() {
            let t = p.add_track(TrackKind::Audio);
            let s = edit::add_source(&mut p, "tone", tone(freq, level));
            edit::add_audio_clip(&mut p, t, s, 0.0).unwrap();
            ids[i] = t;
        }
        p.track_mut(ids[2]).unwrap().mute = true;
        (p, ids)
    }

    fn options(p: &Project, file_type: FileType, format: SampleFormat) -> ExportOptions {
        ExportOptions {
            sample_rate: RATE,
            file_type,
            format,
            start: 0.0,
            end: p.end_beats(),
            tail: 0.0,
            normalize: None,
            dither: false,
            mp3_kbps: 192,
        }
    }

    fn peak(data: &AudioData) -> f32 {
        data.channels.iter().flatten().fold(0.0, |m, v| m.max(v.abs()))
    }

    #[test]
    fn exports_the_mix() {
        let (p, _) = song();
        let file = temp_dir("mix").join("mix.wav");
        let mut last = 0.0;
        let o = options(&p, FileType::Wav, SampleFormat::Int16);
        export(&p, Target::Mix, &file, &o, |f| last = f).unwrap();
        assert_eq!(last, 1.0);
        let reader = hound::WavReader::open(&file).unwrap();
        assert_eq!(reader.spec().channels, 2);
        assert_eq!(reader.duration(), RATE);
    }

    #[test]
    fn exports_automation_as_it_plays() {
        use audio3ditor_types::{AutomationLane, AutomationParam, AutomationPoint};
        let (mut p, ids) = song();
        let mut volume = AutomationLane::new(AutomationParam::Volume);
        volume.points = vec![
            AutomationPoint {
                beat: 0.0,
                value: -30.0,
            },
            AutomationPoint {
                beat: 2.0,
                value: 3.0,
            },
        ];
        let mut pan = AutomationLane::new(AutomationParam::Pan);
        pan.points = vec![
            AutomationPoint {
                beat: 0.0,
                value: -1.0,
            },
            AutomationPoint {
                beat: 1.5,
                value: 0.6,
            },
        ];
        p.track_mut(ids[0]).unwrap().automation = vec![volume, pan];
        p.track_mut(ids[1]).unwrap().mute = true;
        let file = temp_dir("automation").join("mix.wav");
        let o = options(&p, FileType::Wav, SampleFormat::Float32);
        export(&p, Target::Mix, &file, &o, |_| {}).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file)
            .unwrap()
            .into_samples::<f32>()
            .map(Result::unwrap)
            .collect();

        let mut engine = Engine::new(RATE);
        let frames = RATE as usize;
        let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
        // Played in small blocks, as the audio device asks for it.
        for at in (0..frames).step_by(256) {
            let end = (at + 256).min(frames);
            engine.render(
                &p,
                at as f64 / RATE as f64,
                &mut l[at..end],
                &mut r[at..end],
                None,
            );
        }
        let played: Vec<f32> = l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]).collect();
        assert_eq!(exported.len(), played.len());
        let worst = exported
            .iter()
            .zip(&played)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-6, "{worst}");
        // It moved: quiet and left at the start, louder and to the right later.
        let side = |from: usize, ch: usize| {
            peak_of(
                &played[from..from + 400]
                    .iter()
                    .skip(ch)
                    .step_by(2)
                    .copied()
                    .collect::<Vec<_>>(),
            )
        };
        assert!(side(0, 0) > 10.0 * side(0, 1), "on the left at first");
        assert!(side(12_000, 1) > side(12_000, 0), "on the right later");
        assert!(peak_of(&played[12_000..12_400]) > 10.0 * peak_of(&played[0..400]));
    }

    #[test]
    fn exports_effect_automation_as_it_plays() {
        use audio3ditor_types::{AutomationLane, AutomationPoint, Effect, EffectKind, FilterMode};
        let (mut p, ids) = song();
        p.track_mut(ids[1]).unwrap().mute = true;
        let t = p.track_mut(ids[0]).unwrap();
        t.effects.push(Effect {
            enabled: true,
            kind: EffectKind::Filter {
                mode: FilterMode::LowPass,
                cutoff_hz: 20000.0,
                resonance: 0.707,
            },
        });
        // The cutoff sweeps down below the tone and back up.
        let mut lane = AutomationLane::new(AutomationParam::Effect { slot: 0, param: 0 });
        lane.points = [(0.0, 8000.0), (1.0, 60.0), (2.0, 8000.0)]
            .map(|(beat, value)| AutomationPoint { beat, value })
            .to_vec();
        t.automation = vec![lane];
        let file = temp_dir("effect-automation").join("mix.wav");
        let o = options(&p, FileType::Wav, SampleFormat::Float32);
        export(&p, Target::Mix, &file, &o, |_| {}).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file)
            .unwrap()
            .into_samples::<f32>()
            .map(Result::unwrap)
            .collect();

        // Played in blocks that don't line up with the steps the settings move in.
        let mut engine = Engine::new(RATE);
        let frames = RATE as usize;
        let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
        for at in (0..frames).step_by(300) {
            let end = (at + 300).min(frames);
            engine.render(
                &p,
                at as f64 / RATE as f64,
                &mut l[at..end],
                &mut r[at..end],
                None,
            );
        }
        let played: Vec<f32> = l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]).collect();
        let worst = exported
            .iter()
            .zip(&played)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-6, "{worst}");
        // Muffled around beat 1 (half a second in), open at the start and the end.
        let rms = |sec: f64| {
            let i = (sec * RATE as f64) as usize * 2;
            // Twenty milliseconds.
            let w = &played[i..i + RATE as usize / 25];
            (w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32).sqrt()
        };
        assert!(rms(0.05) > 4.0 * rms(0.47), "{} {}", rms(0.05), rms(0.47));
        assert!(rms(0.9) > 4.0 * rms(0.47));
    }

    fn peak_of(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0, |m, v| m.max(v.abs()))
    }

    #[test]
    fn exports_a_tempo_change_as_it_plays() {
        let (mut p, ids) = song();
        p.track_mut(ids[1]).unwrap().mute = true;
        p.set_tempo(1.0, 60.0);
        // A note after the change, and a tremolo that keeps to the beat.
        let synth = p.add_track(TrackKind::Instrument);
        let note = audio3ditor_types::Note {
            pitch: 64,
            velocity: 100,
            start: 0.5,
            length: 0.5,
        };
        edit::add_midi_clip(&mut p, synth, 1.0, 1.0, vec![note]).unwrap();
        let mut tremolo = EffectKind::defaults()
            .into_iter()
            .find(|k| k.name() == "Tremolo / Auto-pan")
            .unwrap();
        if let EffectKind::Tremolo { beats, .. } = &mut tremolo {
            *beats = 0.25;
        }
        p.track_mut(ids[0])
            .unwrap()
            .effects
            .push(audio3ditor_types::Effect {
                enabled: true,
                kind: tremolo,
            });
        let file = temp_dir("tempo").join("mix.wav");
        let o = options(&p, FileType::Wav, SampleFormat::Float32);
        export(&p, Target::Mix, &file, &o, |_| {}).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file)
            .unwrap()
            .into_samples::<f32>()
            .map(Result::unwrap)
            .collect();
        // Half a second at 120, then the second beat takes a second at 60.
        assert_eq!(exported.len(), 2 * (RATE as usize * 3 / 2));

        let mut engine = Engine::new(RATE);
        let frames = exported.len() / 2;
        let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
        for at in (0..frames).step_by(256) {
            let end = (at + 256).min(frames);
            engine.render(
                &p,
                at as f64 / RATE as f64,
                &mut l[at..end],
                &mut r[at..end],
                None,
            );
        }
        let played: Vec<f32> = l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]).collect();
        let worst = exported
            .iter()
            .zip(&played)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-6, "{worst}");
    }

    #[test]
    fn writes_flac_losslessly() {
        let (p, _) = song();
        let dir = temp_dir("flac");
        for format in [SampleFormat::Int16, SampleFormat::Int24] {
            // The same export as WAV and as FLAC decode to the very same samples.
            let o = |t| ExportOptions {
                dither: true,
                ..options(&p, t, format)
            };
            let wav = dir.join(format!("{}.wav", format.bits()));
            let flac = dir.join(format!("{}.flac", format.bits()));
            export(&p, Target::Mix, &wav, &o(FileType::Wav), |_| {}).unwrap();
            let report = export(&p, Target::Mix, &flac, &o(FileType::Flac), |_| {}).unwrap();
            let (a, b) = (io::decode_audio(&wav).unwrap(), io::decode_audio(&flac).unwrap());
            assert_eq!(b.sample_rate, RATE);
            assert_eq!(a.channels, b.channels, "{format:?}");
            assert!(peak(&b) > 0.1);
            assert!(report.loudness.peak_db.is_finite());
            assert!(fs::metadata(&flac).unwrap().len() < fs::metadata(&wav).unwrap().len());
        }
        let float = options(&p, FileType::Flac, SampleFormat::Float32);
        assert!(!FileType::Flac.supports(SampleFormat::Float32));
        assert!(export(&p, Target::Mix, &dir.join("f.flac"), &float, |_| {}).is_err());
    }

    #[test]
    fn writes_mp3_that_reads_back() {
        let (p, _) = song();
        let dir = temp_dir("mp3");
        let rate = 44_100;
        let o = |kbps| ExportOptions {
            sample_rate: rate,
            mp3_kbps: kbps,
            ..options(&p, FileType::Mp3, SampleFormat::Float32)
        };
        let wav = dir.join("ref.wav");
        let reference = ExportOptions {
            file_type: FileType::Wav,
            ..o(192)
        };
        export(&p, Target::Mix, &wav, &reference, |_| {}).unwrap();
        let reference = io::decode_audio(&wav).unwrap();
        let mut sizes = Vec::new();
        for kbps in [128, 320] {
            let file = dir.join(format!("{kbps}.mp3"));
            export(&p, Target::Mix, &file, &o(kbps), |_| {}).unwrap();
            sizes.push(fs::metadata(&file).unwrap().len());
            let data = io::decode_audio(&file).unwrap();
            assert_eq!(data.sample_rate, rate);
            assert_eq!(data.channels.len(), 2);
            // The decoder drops the encoder's delay and padding that the Info tag names.
            assert_eq!(data.frames(), reference.frames());
            // …and lines up with the mix, sample for sample.
            let (mut signal, mut noise) = (0.0f64, 0.0f64);
            for (x, y) in reference
                .channels
                .iter()
                .flatten()
                .zip(data.channels.iter().flatten())
            {
                signal += (*x as f64).powi(2);
                noise += (*x as f64 - *y as f64).powi(2);
            }
            let snr = 10.0 * (signal / noise).log10();
            assert!(snr > 15.0, "{snr:.1} dB at {kbps} kbit/s");
            // The sound survives: the loudest sample is about where it was.
            let (a, b) = (peak(&reference), peak(&data));
            assert!((a - b).abs() < 0.1 * a, "peak {b} for {a}");
        }
        assert!(sizes[0] < sizes[1], "a higher bitrate makes a larger file");
        // The MP3 header starts the file, with the Info tag in place of the placeholder.
        let bytes = fs::read(dir.join("320.mp3")).unwrap();
        assert_eq!((bytes[0], bytes[1] & 0xE0), (0xFF, 0xE0));
        assert!(bytes[..400].windows(4).any(|w| w == b"Info" || w == b"Xing"));

        assert!(!FileType::Mp3.supports_rate(96_000));
        let high = ExportOptions {
            sample_rate: 96_000,
            ..o(192)
        };
        assert!(export(&p, Target::Mix, &dir.join("96k.mp3"), &high, |_| {}).is_err());
        assert!(export(&p, Target::Mix, &dir.join("bad.mp3"), &o(100), |_| {}).is_err());
    }

    #[test]
    fn writes_aiff_that_reads_back() {
        let (p, _) = song();
        let dir = temp_dir("aiff");
        let wav = dir.join("ref.wav");
        export(
            &p,
            Target::Mix,
            &wav,
            &options(&p, FileType::Wav, SampleFormat::Float32),
            |_| {},
        )
        .unwrap();
        let reference = io::decode_audio(&wav).unwrap();
        for format in SampleFormat::ALL {
            let file = dir.join(format!("{}.aiff", format.bits()));
            export(
                &p,
                Target::Mix,
                &file,
                &options(&p, FileType::Aiff, format),
                |_| {},
            )
            .unwrap();
            let data = io::decode_audio(&file).unwrap();
            assert_eq!(data.sample_rate, RATE, "{format:?}");
            assert_eq!(data.frames(), reference.frames(), "{format:?}");
            let tolerance = if format.is_float() { 1e-7 } else { 1e-3 };
            for (a, b) in data.channels[0].iter().zip(&reference.channels[0]) {
                assert!((a - b).abs() < tolerance, "{format:?}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn encodes_the_aiff_sample_rate() {
        assert_eq!(extended(44100), [0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]);
        assert_eq!(extended(48000), [0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn normalizes_to_the_target_peak() {
        let (mut p, _) = song();
        // Push the mix far over full scale: normalising must undo it, not clip it.
        p.master.volume_db = 24.0;
        let file = temp_dir("normalize").join("loud.wav");
        let mut o = options(&p, FileType::Wav, SampleFormat::Float32);
        o.normalize = Some(Normalize::Peak(-1.0));
        export(&p, Target::Mix, &file, &o, |_| {}).unwrap();
        let data = io::decode_audio(&file).unwrap();
        assert!((peak(&data) - db_to_gain(-1.0)).abs() < 1e-4, "{}", peak(&data));
    }

    #[test]
    fn normalizes_to_a_loudness_target() {
        let (p, _) = song();
        let dir = temp_dir("loudness");
        let mut o = options(&p, FileType::Wav, SampleFormat::Float32);
        o.normalize = Some(Normalize::Loudness {
            lufs: -20.0,
            ceiling_db: -1.0,
        });
        let report = export(&p, Target::Mix, &dir.join("a.wav"), &o, |_| {}).unwrap();
        assert!(!report.limited_by_ceiling);
        assert!((report.loudness.integrated + 20.0).abs() < 0.2, "{report:?}");
        let data = io::decode_audio(&dir.join("a.wav")).unwrap();
        assert!((gain_to_db(peak(&data)) - report.loudness.peak_db).abs() < 0.01);

        // A target the ceiling can't reach stops at the ceiling.
        o.normalize = Some(Normalize::Loudness {
            lufs: 0.0,
            ceiling_db: -1.0,
        });
        let report = export(&p, Target::Mix, &dir.join("b.wav"), &o, |_| {}).unwrap();
        assert!(report.limited_by_ceiling);
        assert!((report.loudness.peak_db + 1.0).abs() < 0.01, "{report:?}");
        assert!(report.loudness.integrated < -1.0);

        assert!(
            export_stems(&p, &dir, &o, |_| {}).is_err(),
            "stems have no loudness target"
        );
    }

    #[test]
    fn dithers_integer_formats_only_when_asked() {
        let mut p = Project::default();
        p.add_track(TrackKind::Audio);
        let silent = |dither| {
            let file = temp_dir(&format!("dither-{dither}")).join("silence.wav");
            let mut o = options(&p, FileType::Wav, SampleFormat::Int16);
            o.end = 4.0;
            o.dither = dither;
            export(&p, Target::Mix, &file, &o, |_| {}).unwrap();
            hound::WavReader::open(&file)
                .unwrap()
                .into_samples::<i16>()
                .map(Result::unwrap)
                .collect::<Vec<_>>()
        };
        assert!(silent(false).iter().all(|&v| v == 0));
        let dithered = silent(true);
        assert!(dithered.iter().all(|v| v.abs() <= 1));
        assert!(dithered.iter().any(|&v| v != 0));
    }

    #[test]
    fn exports_a_track_as_it_sounds_soloed() {
        let (p, [a, b, _]) = song();
        let dir = temp_dir("track");
        let o = options(&p, FileType::Wav, SampleFormat::Float32);
        export(&p, Target::Track(a), &dir.join("a.wav"), &o, |_| {}).unwrap();
        let mut only_a = p.clone();
        only_a.track_mut(b).unwrap().mute = true;
        export(&only_a, Target::Mix, &dir.join("mix.wav"), &o, |_| {}).unwrap();
        let track = io::decode_audio(&dir.join("a.wav")).unwrap();
        let mix = io::decode_audio(&dir.join("mix.wav")).unwrap();
        assert_eq!(track.channels, mix.channels);
        assert!(peak(&track) > 0.1);
    }

    #[test]
    fn exports_a_clip_over_its_own_span() {
        let (mut p, [a, _, _]) = song();
        let s = edit::add_source(&mut p, "late", tone(550.0, 0.4));
        let clip = edit::add_audio_clip(&mut p, a, s, 8.0).unwrap();
        let file = temp_dir("clip").join("clip.wav");
        let o = options(&p, FileType::Wav, SampleFormat::Float32);
        export(&p, Target::Clip(clip), &file, &o, |_| {}).unwrap();
        let data = io::decode_audio(&file).unwrap();
        // One second of audio, starting at the clip rather than at zero.
        assert_eq!(data.frames(), RATE as usize);
        assert!(peak(&data) > 0.3);
        assert!(export(&p, Target::Clip(9999), &file, &o, |_| {}).is_err());
    }

    #[test]
    fn exports_stems_without_the_master_bus() {
        let (mut p, [a, b, _]) = song();
        p.master.volume_db = -12.0;
        p.master.effects.push(audio3ditor_types::Effect {
            enabled: true,
            kind: EffectKind::defaults()[0].clone(),
        });
        let dir = temp_dir("stems");
        let o = options(&p, FileType::Aiff, SampleFormat::Float32);
        let files = export_stems(&p, &dir, &o, |_| {}).unwrap();
        // The muted track gets no stem.
        assert_eq!(stem_tracks(&p), vec![a, b]);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].file_name().unwrap(), "My_ Song - 01 Audio 1.aiff");
        let stems: Vec<AudioData> = files.iter().map(|f| io::decode_audio(f).unwrap()).collect();
        assert_eq!(stems[0].frames(), stems[1].frames());
        assert!((peak(&stems[0]) - 0.3).abs() < 0.01, "{}", peak(&stems[0]));
        assert!((peak(&stems[1]) - 0.2).abs() < 0.01, "{}", peak(&stems[1]));
    }

    #[test]
    fn makes_file_safe_names() {
        assert_eq!(
            stem_file_name("a/b", 0, " .hidden ", "wav"),
            "a_b - 01 hidden.wav"
        );
        assert_eq!(stem_file_name("", 11, "Kick", "aiff"), "Untitled - 12 Kick.aiff");
    }

    #[test]
    fn renders_each_pad_at_each_strength() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/metal-kit");
        let kit = crate::plugins::read_installed(&root).unwrap().manifest.instance();
        let dir = temp_dir("kit-samples");
        let p = Project::default();
        let files = export_kit_samples(
            &kit,
            &dir,
            &options(&p, FileType::Wav, SampleFormat::Int24),
            |_| {},
        )
        .unwrap();
        let PluginEngine::Drums(drums) = &kit.engine else {
            unreachable!()
        };
        assert_eq!(files.len(), drums.pads.len() * VELOCITY_LAYERS.len());
        let snare = |layer: &str| io::decode_audio(&dir.join(format!("38 Snare ({layer}).wav"))).unwrap();
        let (soft, hard) = (snare("soft"), snare("hard"));
        assert!(peak(&hard) > peak(&soft) * 1.5, "hard hits are louder");
        assert!(peak(&hard) < 1.0, "and don't clip");
    }
}
