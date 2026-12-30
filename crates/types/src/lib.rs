//! Data shared by every layer: the project, its tracks, clips, notes and effect settings.
//!
//! Timeline positions (`Clip::start`, MIDI note positions and lengths) are in beats so they stay on
//! the grid when the tempo changes. Audio content (`AudioClip::offset`, `AudioClip::length`, fades)
//! is in seconds, because recorded sound does not stretch with the tempo.

mod instrument;

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use instrument::*;

pub type Id = u64;

pub const DEFAULT_BPM: f64 = 120.0;
pub const MIN_BPM: f64 = 20.0;
pub const MAX_BPM: f64 = 300.0;

/// Decoded audio, one `Vec` per channel (mono or stereo), at `sample_rate`.
#[derive(Debug, Default)]
pub struct AudioData {
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
}

impl AudioData {
    pub fn frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }

    pub fn duration(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f64 / self.sample_rate as f64
        }
    }

    /// The sample of `channel` (clamped to the channels present) at fractional frame `pos`, linearly
    /// interpolated. Outside the data it is silence.
    #[inline]
    pub fn sample_at(&self, channel: usize, pos: f64) -> f32 {
        let Some(data) = self
            .channels
            .get(channel.min(self.channels.len().saturating_sub(1)))
        else {
            return 0.0;
        };
        if pos < 0.0 {
            return 0.0;
        }
        let i = pos as usize;
        if i + 1 >= data.len() {
            return if i < data.len() { data[i] } else { 0.0 };
        }
        let frac = (pos - i as f64) as f32;
        data[i] + (data[i + 1] - data[i]) * frac
    }
}

/// An audio file in the project's pool. The samples are not serialized: they are saved next to the
/// project file as `audio/<id>.wav`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub id: Id,
    pub name: String,
    #[serde(skip)]
    pub data: Arc<AudioData>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    Audio,
    Instrument,
    /// A group of the tracks below it whose `parent` it is: no clips of its own, it mixes theirs
    /// through its effects, volume and pan, as a bus would, and folds them away on the timeline.
    Folder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Waveform {
    Sine,
    Triangle,
    Saw,
    Square,
}

impl Waveform {
    pub const ALL: [Waveform; 4] = [
        Waveform::Sine,
        Waveform::Triangle,
        Waveform::Saw,
        Waveform::Square,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Waveform::Sine => "Sine",
            Waveform::Triangle => "Triangle",
            Waveform::Saw => "Saw",
            Waveform::Square => "Square",
        }
    }
}

/// The shape of an audio clip's fades, and of the crossfades where it overlaps another clip.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FadeCurve {
    /// Gain rises in a straight line. Two overlapping copies of the same sound sum to a steady
    /// level, so it suits a clip split and overlapped with itself.
    #[default]
    Linear,
    /// Constant power: unrelated sounds keep a steady loudness through the crossfade.
    EqualPower,
    /// Starts and ends gently, changing fastest in the middle.
    SCurve,
}

impl FadeCurve {
    pub const ALL: [FadeCurve; 3] = [FadeCurve::Linear, FadeCurve::EqualPower, FadeCurve::SCurve];

    pub fn label(self) -> &'static str {
        match self {
            FadeCurve::Linear => "Linear",
            FadeCurve::EqualPower => "Equal power",
            FadeCurve::SCurve => "S-curve",
        }
    }

    /// The gain of a fade-in `x` of the way through (0 to 1). A fade-out `x` of the way through
    /// has the gain of a fade-in at `1 - x`, so a fade-out and a fade-in over the same span
    /// cross at the same point.
    pub fn gain(self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        match self {
            FadeCurve::Linear => x,
            FadeCurve::EqualPower => (x * std::f64::consts::FRAC_PI_2).sin(),
            FadeCurve::SCurve => 0.5 - 0.5 * (x * std::f64::consts::PI).cos(),
        }
    }
}

/// The kind of filter after the synth's oscillators.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SynthFilter {
    #[default]
    LowPass,
    HighPass,
    BandPass,
}

impl SynthFilter {
    pub const ALL: [SynthFilter; 3] = [SynthFilter::LowPass, SynthFilter::HighPass, SynthFilter::BandPass];

    pub fn label(self) -> &'static str {
        match self {
            SynthFilter::LowPass => "Low-pass",
            SynthFilter::HighPass => "High-pass",
            SynthFilter::BandPass => "Band-pass",
        }
    }
}

/// What the synth's LFO moves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LfoTarget {
    /// Vibrato; the depth is in semitones.
    #[default]
    Pitch,
    /// The filter's cutoff; the depth is in octaves.
    Cutoff,
    /// Tremolo; the depth is how far the level dips, 0 to 1.
    Volume,
}

impl LfoTarget {
    pub const ALL: [LfoTarget; 3] = [LfoTarget::Pitch, LfoTarget::Cutoff, LfoTarget::Volume];

    pub fn label(self) -> &'static str {
        match self {
            LfoTarget::Pitch => "Pitch",
            LfoTarget::Cutoff => "Cutoff",
            LfoTarget::Volume => "Volume",
        }
    }

    /// The deepest the LFO goes on this target.
    pub fn max_depth(self) -> f32 {
        match self {
            LfoTarget::Pitch => 12.0,
            LfoTarget::Cutoff => 4.0,
            LfoTarget::Volume => 1.0,
        }
    }
}

/// The built-in polyphonic synthesizer of an instrument track. Every setting added after the
/// first version is off by default, so older projects sound as they did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Synth {
    pub waveform: Waveform,
    /// A detuned copy of the first oscillator, in cents; 0 turns it off.
    pub detune_cents: f32,
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    pub cutoff_hz: f32,
    pub resonance: f32,
    pub gain_db: f32,
    /// The second oscillator's wave.
    pub osc2_waveform: Waveform,
    /// The second oscillator's pitch in octaves from the first, -2 to 2.
    pub osc2_octave: i8,
    /// How much of the second oscillator is heard, 0 (only the first) to 1 (only the second).
    pub osc2_mix: f32,
    /// The level of white noise mixed in, 0 to 1.
    pub noise: f32,
    pub filter: SynthFilter,
    /// How far the filter envelope opens the cutoff at its peak, in octaves; negative closes it.
    pub filter_env: f32,
    pub filter_attack: f32,
    pub filter_decay: f32,
    pub filter_sustain: f32,
    pub filter_release: f32,
    pub lfo_waveform: Waveform,
    pub lfo_rate_hz: f32,
    pub lfo_target: LfoTarget,
    /// In the target's units (see [`LfoTarget`]); 0 turns the LFO off.
    pub lfo_depth: f32,
}

impl Default for Synth {
    fn default() -> Self {
        Self {
            waveform: Waveform::Saw,
            detune_cents: 7.0,
            attack: 0.005,
            decay: 0.25,
            sustain: 0.6,
            release: 0.3,
            cutoff_hz: 4000.0,
            resonance: 0.8,
            gain_db: -12.0,
            osc2_waveform: Waveform::Square,
            osc2_octave: -1,
            osc2_mix: 0.0,
            noise: 0.0,
            filter: SynthFilter::LowPass,
            filter_env: 0.0,
            filter_attack: 0.005,
            filter_decay: 0.3,
            filter_sustain: 0.0,
            filter_release: 0.3,
            lfo_waveform: Waveform::Sine,
            lfo_rate_hz: 5.0,
            lfo_target: LfoTarget::Pitch,
            lfo_depth: 0.0,
        }
    }
}

impl Synth {
    /// Whether the cutoff moves while a note plays, so each voice needs its own filter.
    pub fn moving_cutoff(&self) -> bool {
        self.filter_env.abs() > 1e-3 || (self.lfo_target == LfoTarget::Cutoff && self.lfo_depth > 1e-3)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EffectKind {
    Eq {
        low_db: f32,
        mid_hz: f32,
        mid_db: f32,
        mid_q: f32,
        high_db: f32,
    },
    Compressor {
        threshold_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
        /// The track whose sound drives the compressor instead of its own input, to duck under a
        /// kick. The key is that track after its effects and before its fader, so it works while
        /// the track is muted.
        #[serde(default)]
        sidechain: Option<Id>,
    },
    Delay {
        time_ms: f32,
        feedback: f32,
        mix: f32,
    },
    Reverb {
        room: f32,
        damping: f32,
        mix: f32,
    },
    Distortion {
        drive: f32,
        mix: f32,
    },
    /// Splits the signal into three bands at `low_hz` and `high_hz` and compresses each on its own.
    Multiband {
        low_hz: f32,
        high_hz: f32,
        /// Thresholds of the low, mid and high bands.
        threshold_db: [f32; 3],
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
        /// The track whose sound drives each band, split into the same bands, as for
        /// [`EffectKind::Compressor`].
        #[serde(default)]
        sidechain: Option<Id>,
    },
    /// Mid/side width: 0 is mono, 1 leaves the image alone, 2 doubles the side signal.
    StereoWidth {
        width: f32,
    },
    /// A look-ahead brickwall limiter: `gain_db` drives the input into a ceiling it never exceeds.
    Limiter {
        gain_db: f32,
        ceiling_db: f32,
        release_ms: f32,
    },
    /// A guitar amp and speaker cabinet: valve preamp stages, a tone stack, a power amp that sags
    /// and a miked cabinet.
    Amp {
        model: AmpModel,
        /// Preamp gain, 0–1, over the model's range.
        gain: f32,
        bass_db: f32,
        mid_db: f32,
        treble_db: f32,
        presence_db: f32,
        cabinet: Cabinet,
        /// The microphone, from the cone's centre (0, bright) to its edge (1, dark).
        mic: f32,
        /// Noise gate threshold; -96 dB and below is off.
        gate_db: f32,
        level_db: f32,
    },
    /// A noise gate: below `threshold_db` the signal is turned down by `range_db`.
    Gate {
        threshold_db: f32,
        attack_ms: f32,
        /// How long the gate stays open after the signal drops below the threshold.
        hold_ms: f32,
        release_ms: f32,
        /// How far the closed gate turns the signal down, as a positive number of dB.
        range_db: f32,
    },
    /// A delay swept by an LFO: a chorus thickens, a flanger sweeps a comb filter.
    Modulation {
        mode: ModulationMode,
        rate_hz: f32,
        /// How far the delay sweeps, 0–1 of the mode's range.
        depth: f32,
        feedback: f32,
        mix: f32,
    },
    /// A resonant low-pass, high-pass or band-pass filter.
    Filter {
        mode: FilterMode,
        cutoff_hz: f32,
        /// The filter's Q, from 0.5 (gentle) to 12 (sharp peak).
        resonance: f32,
    },
    /// An EQ of up to [`EqBand::MAX`] bands of any shape.
    ParametricEq {
        bands: Vec<EqBand>,
    },
    /// Turns the level (tremolo) or the position (auto-pan) up and down with an LFO.
    Tremolo {
        shape: LfoShape,
        /// Whether the LFO follows the tempo: one cycle every `beats`, rather than `rate_hz`.
        sync: bool,
        rate_hz: f32,
        beats: f32,
        depth: f32,
        /// Pans from side to side rather than turning the level up and down.
        pan: bool,
    },
}

/// One band of an `EffectKind::ParametricEq`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub enabled: bool,
    pub shape: BandShape,
    pub hz: f32,
    /// The boost or cut of a bell or shelf; pass filters ignore it.
    pub gain_db: f32,
    pub q: f32,
}

impl EqBand {
    /// The most bands a parametric EQ has.
    pub const MAX: usize = 8;
    pub const MIN_HZ: f32 = 20.0;
    pub const MAX_HZ: f32 = 20000.0;
    pub const MAX_DB: f32 = 24.0;

    pub fn new(shape: BandShape, hz: f32) -> Self {
        Self {
            enabled: true,
            shape,
            hz,
            gain_db: 0.0,
            q: 0.707,
        }
    }

    /// Whether the band's gain does anything.
    pub fn has_gain(&self) -> bool {
        !matches!(self.shape, BandShape::HighPass | BandShape::LowPass)
    }
}

/// The response of an `EqBand`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BandShape {
    Bell,
    LowShelf,
    HighShelf,
    HighPass,
    LowPass,
}

impl BandShape {
    pub const ALL: [BandShape; 5] = [
        BandShape::Bell,
        BandShape::LowShelf,
        BandShape::HighShelf,
        BandShape::HighPass,
        BandShape::LowPass,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BandShape::Bell => "Bell",
            BandShape::LowShelf => "Low shelf",
            BandShape::HighShelf => "High shelf",
            BandShape::HighPass => "High-pass",
            BandShape::LowPass => "Low-pass",
        }
    }
}

/// The sound of an `EffectKind::Modulation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModulationMode {
    Chorus,
    Flanger,
}

impl ModulationMode {
    pub const ALL: [ModulationMode; 2] = [ModulationMode::Chorus, ModulationMode::Flanger];

    pub fn label(self) -> &'static str {
        match self {
            ModulationMode::Chorus => "Chorus",
            ModulationMode::Flanger => "Flanger",
        }
    }
}

/// The response of an `EffectKind::Filter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterMode {
    LowPass,
    HighPass,
    BandPass,
}

impl FilterMode {
    pub const ALL: [FilterMode; 3] = [FilterMode::LowPass, FilterMode::HighPass, FilterMode::BandPass];

    pub fn label(self) -> &'static str {
        match self {
            FilterMode::LowPass => "Low-pass",
            FilterMode::HighPass => "High-pass",
            FilterMode::BandPass => "Band-pass",
        }
    }
}

/// The waveform of an LFO.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LfoShape {
    Sine,
    Triangle,
    Square,
}

impl LfoShape {
    pub const ALL: [LfoShape; 3] = [LfoShape::Sine, LfoShape::Triangle, LfoShape::Square];

    pub fn label(self) -> &'static str {
        match self {
            LfoShape::Sine => "Sine",
            LfoShape::Triangle => "Triangle",
            LfoShape::Square => "Square",
        }
    }

    /// The LFO's value, from -1 to 1, at `phase` cycles: 0 starts at the top.
    pub fn at(self, phase: f64) -> f32 {
        let p = phase.rem_euclid(1.0) as f32;
        match self {
            LfoShape::Sine => (std::f32::consts::TAU * p).cos(),
            LfoShape::Triangle => 4.0 * (p - 0.5).abs() - 1.0,
            LfoShape::Square => {
                if p < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
        }
    }
}

/// The voicing of an `EffectKind::Amp`, from one valve stage to four.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AmpModel {
    Clean,
    Crunch,
    Lead,
    HighGain,
}

impl AmpModel {
    pub const ALL: [AmpModel; 4] = [
        AmpModel::Clean,
        AmpModel::Crunch,
        AmpModel::Lead,
        AmpModel::HighGain,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AmpModel::Clean => "Clean",
            AmpModel::Crunch => "Crunch",
            AmpModel::Lead => "Lead",
            AmpModel::HighGain => "High Gain",
        }
    }
}

/// The speaker cabinet after an `EffectKind::Amp`, or none for a direct signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cabinet {
    Direct,
    Open1x12,
    Closed2x12,
    Closed4x12,
}

impl Cabinet {
    pub const ALL: [Cabinet; 4] = [
        Cabinet::Direct,
        Cabinet::Open1x12,
        Cabinet::Closed2x12,
        Cabinet::Closed4x12,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Cabinet::Direct => "No cabinet",
            Cabinet::Open1x12 => "1×12 open back",
            Cabinet::Closed2x12 => "2×12 closed back",
            Cabinet::Closed4x12 => "4×12 closed back",
        }
    }
}

impl EffectKind {
    /// The settings automation can move, in the order of [`EffectKind::param`].
    pub fn params(&self) -> &'static [EffectParam] {
        use Unit::*;
        match self {
            EffectKind::Eq { .. } => {
                const {
                    &[
                        param("Low", -18.0, 18.0, Db),
                        param("Mid Hz", 100.0, 10000.0, Hz),
                        param("Mid", -18.0, 18.0, Db),
                        param("Q", 0.2, 6.0, Plain),
                        param("High", -18.0, 18.0, Db),
                    ]
                }
            }
            EffectKind::Compressor { .. } => {
                const {
                    &[
                        param("Threshold", -60.0, 0.0, Db),
                        param("Ratio", 1.0, 20.0, Ratio),
                        param("Attack", 0.1, 100.0, Ms),
                        param("Release", 10.0, 1000.0, Ms),
                        param("Makeup", 0.0, 24.0, Db),
                    ]
                }
            }
            EffectKind::Delay { .. } => {
                const {
                    &[
                        param("Time", 10.0, 2000.0, Ms),
                        param("Feedback", 0.0, 0.95, Percent),
                        param("Mix", 0.0, 1.0, Percent),
                    ]
                }
            }
            EffectKind::Reverb { .. } => {
                const {
                    &[
                        param("Room", 0.0, 1.0, Percent),
                        param("Damping", 0.0, 1.0, Percent),
                        param("Mix", 0.0, 1.0, Percent),
                    ]
                }
            }
            EffectKind::Distortion { .. } => {
                const { &[param("Drive", 1.0, 30.0, Times), param("Mix", 0.0, 1.0, Percent)] }
            }
            EffectKind::Multiband { .. } => {
                const {
                    &[
                        param("Low/Mid", 40.0, 1000.0, Hz),
                        param("Mid/High", 500.0, 16000.0, Hz),
                        param("Low threshold", -60.0, 0.0, Db),
                        param("Mid threshold", -60.0, 0.0, Db),
                        param("High threshold", -60.0, 0.0, Db),
                        param("Makeup", 0.0, 12.0, Db),
                    ]
                }
            }
            EffectKind::StereoWidth { .. } => const { &[param("Width", 0.0, 2.0, Percent)] },
            EffectKind::Limiter { .. } => {
                const { &[param("Gain", 0.0, 24.0, Db), param("Ceiling", -12.0, 0.0, Db)] }
            }
            EffectKind::Amp { .. } => {
                const {
                    &[
                        param("Gain", 0.0, 1.0, Percent),
                        param("Bass", -12.0, 12.0, Db),
                        param("Mid", -12.0, 12.0, Db),
                        param("Treble", -12.0, 12.0, Db),
                        param("Presence", -12.0, 12.0, Db),
                        param("Level", -24.0, 12.0, Db),
                    ]
                }
            }
            EffectKind::Gate { .. } => {
                const { &[param("Threshold", -80.0, 0.0, Db), param("Range", 0.0, 90.0, Db)] }
            }
            EffectKind::Modulation { .. } => {
                const {
                    &[
                        param("Rate", 0.05, 10.0, Hz),
                        param("Depth", 0.0, 1.0, Percent),
                        param("Feedback", -0.95, 0.95, Percent),
                        param("Mix", 0.0, 1.0, Percent),
                    ]
                }
            }
            EffectKind::Filter { .. } => {
                const {
                    &[
                        param("Cutoff", 20.0, 20000.0, Hz),
                        param("Resonance", 0.5, 12.0, Plain),
                    ]
                }
            }
            EffectKind::ParametricEq { .. } => &[],
            EffectKind::Tremolo { .. } => {
                const { &[param("Rate", 0.1, 20.0, Hz), param("Depth", 0.0, 1.0, Percent)] }
            }
        }
    }

    fn param_ref(&mut self, i: usize) -> Option<&mut f32> {
        Some(match (self, i) {
            (EffectKind::Eq { low_db, .. }, 0) => low_db,
            (EffectKind::Eq { mid_hz, .. }, 1) => mid_hz,
            (EffectKind::Eq { mid_db, .. }, 2) => mid_db,
            (EffectKind::Eq { mid_q, .. }, 3) => mid_q,
            (EffectKind::Eq { high_db, .. }, 4) => high_db,
            (EffectKind::Compressor { threshold_db, .. }, 0) => threshold_db,
            (EffectKind::Compressor { ratio, .. }, 1) => ratio,
            (EffectKind::Compressor { attack_ms, .. }, 2) => attack_ms,
            (EffectKind::Compressor { release_ms, .. }, 3) => release_ms,
            (EffectKind::Compressor { makeup_db, .. }, 4) => makeup_db,
            (EffectKind::Delay { time_ms, .. }, 0) => time_ms,
            (EffectKind::Delay { feedback, .. }, 1) => feedback,
            (EffectKind::Delay { mix, .. }, 2) => mix,
            (EffectKind::Reverb { room, .. }, 0) => room,
            (EffectKind::Reverb { damping, .. }, 1) => damping,
            (EffectKind::Reverb { mix, .. }, 2) => mix,
            (EffectKind::Distortion { drive, .. }, 0) => drive,
            (EffectKind::Distortion { mix, .. }, 1) => mix,
            (EffectKind::Multiband { low_hz, .. }, 0) => low_hz,
            (EffectKind::Multiband { high_hz, .. }, 1) => high_hz,
            (EffectKind::Multiband { threshold_db, .. }, i @ 2..=4) => &mut threshold_db[i - 2],
            (EffectKind::Multiband { makeup_db, .. }, 5) => makeup_db,
            (EffectKind::StereoWidth { width }, 0) => width,
            (EffectKind::Limiter { gain_db, .. }, 0) => gain_db,
            (EffectKind::Limiter { ceiling_db, .. }, 1) => ceiling_db,
            (EffectKind::Amp { gain, .. }, 0) => gain,
            (EffectKind::Amp { bass_db, .. }, 1) => bass_db,
            (EffectKind::Amp { mid_db, .. }, 2) => mid_db,
            (EffectKind::Amp { treble_db, .. }, 3) => treble_db,
            (EffectKind::Amp { presence_db, .. }, 4) => presence_db,
            (EffectKind::Amp { level_db, .. }, 5) => level_db,
            (EffectKind::Gate { threshold_db, .. }, 0) => threshold_db,
            (EffectKind::Gate { range_db, .. }, 1) => range_db,
            (EffectKind::Modulation { rate_hz, .. }, 0) => rate_hz,
            (EffectKind::Modulation { depth, .. }, 1) => depth,
            (EffectKind::Modulation { feedback, .. }, 2) => feedback,
            (EffectKind::Modulation { mix, .. }, 3) => mix,
            (EffectKind::Filter { cutoff_hz, .. }, 0) => cutoff_hz,
            (EffectKind::Filter { resonance, .. }, 1) => resonance,
            (EffectKind::Tremolo { rate_hz, .. }, 0) => rate_hz,
            (EffectKind::Tremolo { depth, .. }, 1) => depth,
            _ => return None,
        })
    }

    /// The value of setting `i` of [`EffectKind::params`].
    pub fn param(&self, i: usize) -> Option<f32> {
        if i >= self.params().len() {
            return None;
        }
        // Only effects without a list of settings would allocate, and they have no settings.
        let mut copy = self.clone();
        copy.param_ref(i).map(|v| *v)
    }

    /// Sets setting `i` of [`EffectKind::params`], kept in its range.
    pub fn set_param(&mut self, i: usize, value: f32) {
        let Some(def) = self.params().get(i).copied() else {
            return;
        };
        if let Some(v) = self.param_ref(i) {
            *v = value.clamp(def.min, def.max);
        }
    }

    /// The track a compressor listens to instead of its own input.
    pub fn sidechain(&self) -> Option<Id> {
        match self {
            EffectKind::Compressor { sidechain, .. } | EffectKind::Multiband { sidechain, .. } => *sidechain,
            _ => None,
        }
    }

    pub fn defaults() -> [EffectKind; 14] {
        [
            EffectKind::Eq {
                low_db: 0.0,
                mid_hz: 1000.0,
                mid_db: 0.0,
                mid_q: 0.7,
                high_db: 0.0,
            },
            EffectKind::Compressor {
                threshold_db: -18.0,
                ratio: 4.0,
                attack_ms: 10.0,
                release_ms: 120.0,
                makeup_db: 0.0,
                sidechain: None,
            },
            EffectKind::Delay {
                time_ms: 375.0,
                feedback: 0.35,
                mix: 0.25,
            },
            EffectKind::Reverb {
                room: 0.7,
                damping: 0.4,
                mix: 0.25,
            },
            EffectKind::Distortion { drive: 4.0, mix: 0.5 },
            EffectKind::Multiband {
                low_hz: 200.0,
                high_hz: 3000.0,
                threshold_db: [-20.0, -18.0, -16.0],
                ratio: 2.5,
                attack_ms: 20.0,
                release_ms: 200.0,
                makeup_db: 0.0,
                sidechain: None,
            },
            EffectKind::StereoWidth { width: 1.0 },
            EffectKind::Limiter {
                gain_db: 0.0,
                ceiling_db: -1.0,
                release_ms: 80.0,
            },
            EffectKind::Amp {
                model: AmpModel::Crunch,
                gain: 0.5,
                bass_db: 0.0,
                mid_db: 0.0,
                treble_db: 0.0,
                presence_db: 0.0,
                cabinet: Cabinet::Closed2x12,
                mic: 0.3,
                gate_db: -96.0,
                level_db: 0.0,
            },
            EffectKind::Gate {
                threshold_db: -40.0,
                attack_ms: 1.0,
                hold_ms: 50.0,
                release_ms: 150.0,
                range_db: 60.0,
            },
            EffectKind::Modulation {
                mode: ModulationMode::Chorus,
                rate_hz: 0.8,
                depth: 0.5,
                feedback: 0.0,
                mix: 0.5,
            },
            EffectKind::Filter {
                mode: FilterMode::LowPass,
                cutoff_hz: 2000.0,
                resonance: 0.707,
            },
            EffectKind::ParametricEq {
                bands: vec![
                    EqBand::new(BandShape::HighPass, 30.0),
                    EqBand::new(BandShape::LowShelf, 120.0),
                    EqBand::new(BandShape::Bell, 1000.0),
                    EqBand::new(BandShape::HighShelf, 8000.0),
                ],
            },
            EffectKind::Tremolo {
                shape: LfoShape::Sine,
                sync: true,
                rate_hz: 4.0,
                beats: 0.5,
                depth: 0.5,
                pan: false,
            },
        ]
    }

    pub fn name(&self) -> &'static str {
        match self {
            EffectKind::Eq { .. } => "EQ",
            EffectKind::Compressor { .. } => "Compressor",
            EffectKind::Delay { .. } => "Delay",
            EffectKind::Reverb { .. } => "Reverb",
            EffectKind::Distortion { .. } => "Distortion",
            EffectKind::Multiband { .. } => "Multiband",
            EffectKind::StereoWidth { .. } => "Stereo Width",
            EffectKind::Limiter { .. } => "Limiter",
            EffectKind::Amp { .. } => "Amp",
            EffectKind::Gate { .. } => "Gate",
            EffectKind::Modulation { .. } => "Chorus / Flanger",
            EffectKind::Filter { .. } => "Filter",
            EffectKind::ParametricEq { .. } => "Parametric EQ",
            EffectKind::Tremolo { .. } => "Tremolo / Auto-pan",
        }
    }

    pub fn same_kind(&self, other: &EffectKind) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    pub enabled: bool,
    pub kind: EffectKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub pitch: u8,
    pub velocity: u8,
    /// Beats from the start of the clip.
    pub start: f64,
    pub length: f64,
}

impl Note {
    pub fn end(&self) -> f64 {
        self.start + self.length
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioClip {
    pub source: Id,
    /// Seconds into the source where the clip begins.
    pub offset: f64,
    /// Seconds of the source the clip plays.
    pub length: f64,
    pub gain_db: f32,
    /// Seconds on the timeline, as are `fade_out` and the clip's place.
    pub fade_in: f64,
    pub fade_out: f64,
    #[serde(default)]
    pub fade_curve: FadeCurve,
    /// Seconds on the timeline for each second of the source: 2 plays it at half speed, keeping
    /// its pitch. Ignored while the clip follows the tempo.
    #[serde(
        default = "AudioClip::unstretched",
        skip_serializing_if = "AudioClip::is_unstretched"
    )]
    pub stretch: f64,
    /// Semitones to shift the pitch by, without changing the speed; cents are the fraction.
    #[serde(default, skip_serializing_if = "AudioClip::is_unshifted")]
    pub pitch: f64,
    /// The tempo the source was played at, when the clip follows the song's: it is stretched to
    /// the tempo where it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_bpm: Option<f64>,
    /// How many times the clip plays its content in a row: 1 or more, the last time cut short
    /// where it has a fraction.
    #[serde(default = "once", skip_serializing_if = "plays_once")]
    pub repeat: f64,
    /// Changes of the clip's level through it, in order; none for a steady level.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub envelope: Vec<GainPoint>,
    /// How the clip is stretched and shifted in pitch, when it is.
    #[serde(default, skip_serializing_if = "StretchMode::is_default")]
    pub stretch_mode: StretchMode,
}

/// How an audio clip is stretched and shifted in pitch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StretchMode {
    /// In the time domain, keeping attacks sharp: for drums and voices.
    #[default]
    Rhythmic,
    /// In the frequency domain (a phase vocoder), keeping notes steady: for chords and pads.
    Tonal,
}

impl StretchMode {
    pub const ALL: [StretchMode; 2] = [StretchMode::Rhythmic, StretchMode::Tonal];

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A point of an audio clip's gain envelope: the level `db` at `at` seconds of its source, so it
/// stays with the sound however the clip is trimmed or split.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GainPoint {
    pub at: f64,
    pub db: f32,
}

impl GainPoint {
    pub const MIN_DB: f32 = -48.0;
    pub const MAX_DB: f32 = 12.0;
}

/// Which channels of the audio input a track takes: `first` (from 0) alone, or with the one after
/// it as a stereo pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackInput {
    pub first: u16,
    pub stereo: bool,
}

impl Default for TrackInput {
    /// Channels 1 and 2, as a stereo pair.
    fn default() -> Self {
        Self {
            first: 0,
            stereo: true,
        }
    }
}

impl TrackInput {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The channels of an input of `available` channels it takes: one, or two for a stereo pair.
    /// Past the input's last channel it takes the last, so it never comes up silent.
    pub fn channels(self, available: usize) -> Vec<usize> {
        let last = available.max(1) - 1;
        let first = (self.first as usize).min(last);
        if self.stereo && first < last {
            vec![first, first + 1]
        } else {
            vec![first]
        }
    }

    /// The choices for an input of `available` channels: the stereo pairs, then each channel.
    pub fn choices(available: usize) -> Vec<TrackInput> {
        let n = available.max(1) as u16;
        let pairs = (0..n.saturating_sub(1))
            .step_by(2)
            .map(|first| TrackInput { first, stereo: true });
        let monos = (0..n).map(|first| TrackInput { first, stereo: false });
        pairs.chain(monos).collect()
    }

    /// Such as "1+2" for a stereo pair or "3" for one channel, counting from 1.
    pub fn label(self) -> String {
        if self.stereo {
            format!("{}+{}", self.first + 1, self.first + 2)
        } else {
            format!("{}", self.first + 1)
        }
    }
}

/// The repeat of a clip that plays once.
fn once() -> f64 {
    1.0
}

fn plays_once(repeat: &f64) -> bool {
    *repeat == 1.0
}

/// The most times a clip repeats.
pub const MAX_REPEAT: f64 = 1024.0;

impl AudioClip {
    pub const MIN_STRETCH: f64 = 0.25;
    pub const MAX_STRETCH: f64 = 4.0;
    pub const MAX_PITCH: f64 = 24.0;

    /// The whole of a source `length` seconds long, as recorded.
    pub fn new(source: Id, length: f64) -> Self {
        Self {
            source,
            offset: 0.0,
            length,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            fade_curve: FadeCurve::default(),
            stretch: 1.0,
            pitch: 0.0,
            source_bpm: None,
            repeat: 1.0,
            envelope: Vec::new(),
            stretch_mode: StretchMode::Rhythmic,
        }
    }

    /// The envelope's level at `at` seconds of the source, in dB: straight lines in dB between
    /// its points, the first point's level before it and the last's after; 0 with no points.
    pub fn envelope_db(&self, at: f64) -> f32 {
        let points = &self.envelope;
        let i = points.partition_point(|p| p.at <= at);
        match (i.checked_sub(1).map(|j| points[j]), points.get(i).copied()) {
            (None, None) => 0.0,
            (Some(p), None) | (None, Some(p)) => p.db,
            (Some(a), Some(b)) => {
                let t = ((at - a.at) / (b.at - a.at).max(1e-12)) as f32;
                a.db + (b.db - a.db) * t
            }
        }
    }

    fn unstretched() -> f64 {
        1.0
    }

    fn is_unstretched(stretch: &f64) -> bool {
        *stretch == 1.0
    }

    fn is_unshifted(pitch: &f64) -> bool {
        *pitch == 0.0
    }

    /// The stretch where the song plays at `bpm`: from the source's tempo when the clip follows
    /// the song's.
    pub fn stretch_at(&self, bpm: f64) -> f64 {
        let stretch = match self.source_bpm {
            Some(source) if source > 0.0 && bpm > 0.0 => source / bpm,
            _ => self.stretch,
        };
        stretch.clamp(Self::MIN_STRETCH, Self::MAX_STRETCH)
    }

    /// How long the clip plays where the song plays at `bpm`, in seconds.
    pub fn duration(&self, bpm: f64) -> f64 {
        self.length * self.stretch_at(bpm)
    }

    /// How much faster the source's waves play: 2 for an octave up.
    pub fn pitch_ratio(&self) -> f64 {
        2f64.powf(self.pitch / 12.0)
    }

    /// Whether the clip plays other than as recorded where the song plays at `bpm`.
    pub fn is_altered(&self, bpm: f64) -> bool {
        (self.stretch_at(bpm) - 1.0).abs() > 1e-9 || self.pitch != 0.0
    }
}

/// The tempo a loop `secs` long was most likely played at: the one, between 70 and 180 BPM, that
/// makes it a whole number of bars of `beats_per_bar` (preferring 1, 2, 4, 8 or 16 bars), if any.
pub fn guess_bpm(secs: f64, beats_per_bar: u32) -> Option<f64> {
    if secs <= 0.0 {
        return None;
    }
    let bar = beats_per_bar.max(1) as f64;
    [1.0, 2.0, 4.0, 8.0, 16.0, 3.0, 6.0, 12.0]
        .into_iter()
        .map(|bars| bars * bar * 60.0 / secs)
        .find(|bpm| (70.0..=180.0).contains(bpm))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiClip {
    /// Length in beats.
    pub length: f64,
    pub notes: Vec<Note>,
    /// The key the clip is in, shown in the piano roll; none for any notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<Scale>,
    /// How many times the clip plays its `length` of notes in a row, as for an audio clip.
    #[serde(default = "once", skip_serializing_if = "plays_once")]
    pub repeat: f64,
    /// Pitch bend, modulation and the sustain pedal through the clip.
    #[serde(default, skip_serializing_if = "Controls::is_empty")]
    pub controls: Controls,
}

impl MidiClip {
    pub fn new(length: f64, notes: Vec<Note>) -> Self {
        Self {
            length,
            notes,
            scale: None,
            repeat: 1.0,
            controls: Controls::default(),
        }
    }
}

/// A MIDI controller a clip can change as it plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Controller {
    /// -1 to 1: down or up by [`BEND_SEMITONES`].
    PitchBend,
    /// The modulation wheel (CC 1), 0 to 1: deepens the synth's LFO.
    Modulation,
    /// The sustain pedal (CC 64), down from 0.5: notes let go of sound on until it comes up.
    Sustain,
}

impl Controller {
    pub const ALL: [Controller; 3] = [Controller::PitchBend, Controller::Modulation, Controller::Sustain];

    /// The lowest value it takes; the highest is 1.
    pub fn min(self) -> f32 {
        match self {
            Controller::PitchBend => -1.0,
            _ => 0.0,
        }
    }
}

/// How far a full pitch bend takes a note, in semitones.
pub const BEND_SEMITONES: f64 = 2.0;

/// A controller's `value` from `at` beats into its clip.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ControlPoint {
    pub at: f64,
    pub value: f32,
}

/// The controllers of a MIDI clip: each a list of points in order, the value of each holding until
/// the next, and 0 before the first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Controls {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_bend: Vec<ControlPoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modulation: Vec<ControlPoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sustain: Vec<ControlPoint>,
}

impl Controls {
    pub fn is_empty(&self) -> bool {
        Controller::ALL.iter().all(|&c| self.lane(c).is_empty())
    }

    pub fn lane(&self, c: Controller) -> &[ControlPoint] {
        match c {
            Controller::PitchBend => &self.pitch_bend,
            Controller::Modulation => &self.modulation,
            Controller::Sustain => &self.sustain,
        }
    }

    pub fn lane_mut(&mut self, c: Controller) -> &mut Vec<ControlPoint> {
        match c {
            Controller::PitchBend => &mut self.pitch_bend,
            Controller::Modulation => &mut self.modulation,
            Controller::Sustain => &mut self.sustain,
        }
    }

    /// Controller `c`'s value at `at` beats: the last point's at or before it.
    pub fn value(&self, c: Controller, at: f64) -> f32 {
        let lane = self.lane(c);
        let i = lane.partition_point(|p| p.at <= at);
        i.checked_sub(1).map_or(0.0, |i| lane[i].value)
    }

    /// Whether the sustain pedal is down at `at` beats.
    pub fn sustained(&self, at: f64) -> bool {
        self.value(Controller::Sustain, at) >= 0.5
    }

    /// When a key let go at `at` beats stops being held: then, or when the sustain pedal next
    /// comes up if it is down; none when it stays down.
    pub fn released(&self, at: f64) -> Option<f64> {
        if !self.sustained(at) {
            return Some(at);
        }
        self.sustain
            .iter()
            .find(|p| p.at > at && p.value < 0.5)
            .map(|p| p.at)
    }

    /// The points of every controller, moved `by` beats, keeping those from 0 to `length` and
    /// starting each again at 0 with the value it had there.
    pub fn shifted(&self, by: f64, length: f64) -> Controls {
        let mut out = Controls::default();
        for c in Controller::ALL {
            let lane = out.lane_mut(c);
            let at_start = self.value(c, -by);
            if at_start != 0.0 {
                lane.push(ControlPoint {
                    at: 0.0,
                    value: at_start,
                });
            }
            lane.extend(
                self.lane(c)
                    .iter()
                    .map(|p| ControlPoint { at: p.at + by, ..*p })
                    .filter(|p| p.at > 0.0 && p.at < length),
            );
        }
        out
    }
}

/// The kinds of scale, by the semitones of their notes above the root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScaleMode {
    Major,
    NaturalMinor,
    HarmonicMinor,
    MelodicMinor,
    Dorian,
    Phrygian,
    Lydian,
    Mixolydian,
    MajorPentatonic,
    MinorPentatonic,
    Blues,
}

impl ScaleMode {
    pub const ALL: [ScaleMode; 11] = [
        ScaleMode::Major,
        ScaleMode::NaturalMinor,
        ScaleMode::HarmonicMinor,
        ScaleMode::MelodicMinor,
        ScaleMode::Dorian,
        ScaleMode::Phrygian,
        ScaleMode::Lydian,
        ScaleMode::Mixolydian,
        ScaleMode::MajorPentatonic,
        ScaleMode::MinorPentatonic,
        ScaleMode::Blues,
    ];

    /// The semitones of its notes above the root, rising from 0.
    pub fn intervals(self) -> &'static [u8] {
        match self {
            ScaleMode::Major => &[0, 2, 4, 5, 7, 9, 11],
            ScaleMode::NaturalMinor => &[0, 2, 3, 5, 7, 8, 10],
            ScaleMode::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            ScaleMode::MelodicMinor => &[0, 2, 3, 5, 7, 9, 11],
            ScaleMode::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            ScaleMode::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
            ScaleMode::Lydian => &[0, 2, 4, 6, 7, 9, 11],
            ScaleMode::Mixolydian => &[0, 2, 4, 5, 7, 9, 10],
            ScaleMode::MajorPentatonic => &[0, 2, 4, 7, 9],
            ScaleMode::MinorPentatonic => &[0, 3, 5, 7, 10],
            ScaleMode::Blues => &[0, 3, 5, 6, 7, 10],
        }
    }
}

/// A key: the root's pitch class (0 = C … 11 = B) and the kind of scale on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scale {
    pub root: u8,
    pub mode: ScaleMode,
}

impl Scale {
    pub const NOTE_NAMES: [&'static str; 12] =
        ["C", "C♯", "D", "E♭", "E", "F", "F♯", "G", "A♭", "A", "B♭", "B"];

    /// Whether `pitch` is one of its notes.
    pub fn contains(&self, pitch: u8) -> bool {
        let class = (pitch as i32 - self.root as i32).rem_euclid(12) as u8;
        self.mode.intervals().contains(&class)
    }

    /// The note of the scale nearest `pitch`; of two as near, the lower.
    pub fn nearest(&self, pitch: u8) -> u8 {
        (0..=6)
            .flat_map(|d| [pitch as i32 - d, pitch as i32 + d])
            .filter(|p| (0..=127).contains(p))
            .find(|&p| self.contains(p as u8))
            .unwrap_or(pitch as i32) as u8
    }

    /// The note `degrees` steps of the scale from `pitch` (from its nearest note, if it isn't
    /// one), or none past the MIDI range.
    pub fn step(&self, pitch: u8, degrees: i32) -> Option<u8> {
        let mut p = self.nearest(pitch) as i32;
        for _ in 0..degrees.unsigned_abs() {
            p += degrees.signum();
            while (0..=127).contains(&p) && !self.contains(p as u8) {
                p += degrees.signum();
            }
            if !(0..=127).contains(&p) {
                return None;
            }
        }
        Some(p as u8)
    }

    /// How many steps of the scale `to` is from `from`, both taken to their nearest notes.
    pub fn degrees_between(&self, from: u8, to: u8) -> i32 {
        let (a, b) = (self.nearest(from), self.nearest(to));
        let (low, high) = (a.min(b), a.max(b));
        let n = (low + 1..=high).filter(|&p| self.contains(p)).count() as i32;
        if b >= a { n } else { -n }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClipKind {
    Audio(AudioClip),
    Midi(MidiClip),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: Id,
    pub name: String,
    /// Timeline position in beats.
    pub start: f64,
    pub kind: ClipKind,
}

impl Clip {
    /// How many beats the clip lasts. An audio clip lasts a number of seconds, so its length in
    /// beats depends on the tempo where it plays.
    pub fn length_beats(&self, tempo: &Tempo) -> f64 {
        self.end(tempo) - self.start
    }

    /// The beat the clip ends on, after all its repeats.
    pub fn end(&self, tempo: &Tempo) -> f64 {
        self.end_after(tempo, self.repeat())
    }

    /// The beat the clip's content ends on the first time it plays.
    pub fn content_end(&self, tempo: &Tempo) -> f64 {
        self.end_after(tempo, 1.0)
    }

    /// The beat the clip would end on, playing its content `times` times.
    pub fn end_after(&self, tempo: &Tempo, times: f64) -> f64 {
        match &self.kind {
            ClipKind::Audio(a) => {
                let duration = a.duration(tempo.bpm_at(self.start)) * times;
                tempo.secs_to_beats(tempo.beats_to_secs(self.start) + duration)
            }
            ClipKind::Midi(m) => self.start + m.length * times,
        }
    }

    /// How many times the clip plays its content.
    pub fn repeat(&self) -> f64 {
        match &self.kind {
            ClipKind::Audio(a) => a.repeat,
            ClipKind::Midi(m) => m.repeat,
        }
    }

    pub fn set_repeat(&mut self, repeat: f64) {
        let repeat = repeat.clamp(1.0, MAX_REPEAT);
        match &mut self.kind {
            ClipKind::Audio(a) => a.repeat = repeat,
            ClipKind::Midi(m) => m.repeat = repeat,
        }
    }
}

/// A change of tempo: from `beat` on, the song plays at `bpm`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TempoChange {
    pub beat: f64,
    pub bpm: f64,
}

/// The tempo over the song: `bpm` from the start, then each change in turn. Every conversion
/// between beats and seconds goes through here.
#[derive(Debug, Clone, PartialEq)]
pub struct Tempo {
    pub bpm: f64,
    /// After beat 0, in order.
    pub changes: Vec<TempoChange>,
}

impl Tempo {
    /// A steady tempo.
    pub fn steady(bpm: f64) -> Self {
        Self {
            bpm,
            changes: Vec::new(),
        }
    }

    pub fn beats_to_secs(&self, beats: f64) -> f64 {
        beats_to_secs(self.bpm, &self.changes, beats)
    }

    pub fn secs_to_beats(&self, secs: f64) -> f64 {
        secs_to_beats(self.bpm, &self.changes, secs)
    }

    pub fn bpm_at(&self, beat: f64) -> f64 {
        bpm_at(self.bpm, &self.changes, beat)
    }
}

fn bpm_at(bpm: f64, changes: &[TempoChange], beat: f64) -> f64 {
    changes
        .iter()
        .take_while(|c| c.beat <= beat)
        .last()
        .map_or(bpm, |c| c.bpm)
}

fn beats_to_secs(bpm: f64, changes: &[TempoChange], beats: f64) -> f64 {
    let (mut secs, mut from, mut bpm) = (0.0, 0.0, bpm);
    for c in changes {
        if c.beat >= beats {
            break;
        }
        secs += (c.beat - from) * 60.0 / bpm;
        from = c.beat;
        bpm = c.bpm;
    }
    secs + (beats - from) * 60.0 / bpm
}

fn secs_to_beats(bpm: f64, changes: &[TempoChange], secs: f64) -> f64 {
    let (mut at, mut from, mut bpm) = (0.0, 0.0, bpm);
    for c in changes {
        let next = at + (c.beat - from) * 60.0 / bpm;
        if next >= secs {
            break;
        }
        at = next;
        from = c.beat;
        bpm = c.bpm;
    }
    from + (secs - at) * bpm / 60.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: Id,
    pub name: String,
    pub kind: TrackKind,
    pub color: [u8; 3],
    pub volume_db: f32,
    /// -1 (left) to 1 (right).
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub armed: bool,
    /// While armed, play the input through the track.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub monitor: bool,
    /// The channels of the audio input an audio track records and monitors.
    #[serde(default, skip_serializing_if = "TrackInput::is_default")]
    pub input: TrackInput,
    pub clips: Vec<Clip>,
    pub effects: Vec<Effect>,
    #[serde(default)]
    pub synth: Synth,
    /// The plugin that plays the track's MIDI instead of `synth`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginInstance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends: Vec<TrackSend>,
    /// The track's height on the timeline, as a multiple of the usual height.
    #[serde(
        default = "Track::default_height",
        skip_serializing_if = "Track::is_default_height"
    )]
    pub height: f32,
    /// The track's sound rendered to audio, played in place of its clips, instrument and effects
    /// while it is frozen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen: Option<Frozen>,
    /// Lanes that move the track's settings over time, at most one per parameter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<AutomationLane>,
    /// The folder the track is in, whose tracks come right after it; none for one on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Id>,
    /// Of a folder, whether its tracks are folded away on the timeline.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
    /// Takes recorded over the same span, each in its lane under the track, from which the
    /// track's clips are put together. They don't play themselves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<Clip>,
}

/// A setting automation can move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutomationParam {
    /// The fader, in dB.
    Volume,
    /// -1 (left) to 1 (right).
    Pan,
    /// Setting `param` (an index into [`EffectKind::params`]) of the effect in `slot` of the
    /// chain.
    Effect { slot: u16, param: u16 },
}

impl AutomationParam {
    /// The fader and the pan knob.
    pub const MIX: [AutomationParam; 2] = [AutomationParam::Volume, AutomationParam::Pan];

    /// The slot of the effect whose setting it is.
    pub fn effect_slot(self) -> Option<usize> {
        match self {
            AutomationParam::Effect { slot, .. } => Some(slot as usize),
            _ => None,
        }
    }

    /// What it is, how far it goes and how it reads, for a chain of `effects`; `None` for an
    /// effect setting the chain doesn't have.
    pub fn spec(self, effects: &[Effect]) -> Option<ParamSpec> {
        match self {
            AutomationParam::Volume => Some(ParamSpec {
                name: "Volume".into(),
                min: -60.0,
                max: 6.0,
                unit: Unit::Db,
            }),
            AutomationParam::Pan => Some(ParamSpec {
                name: "Pan".into(),
                min: -1.0,
                max: 1.0,
                unit: Unit::Pan,
            }),
            AutomationParam::Effect { slot, param } => {
                let kind = &effects.get(slot as usize)?.kind;
                let def = kind.params().get(param as usize)?;
                Some(ParamSpec {
                    name: format!("{} · {}", kind.name(), def.name),
                    min: def.min,
                    max: def.max,
                    unit: def.unit,
                })
            }
        }
    }
}

/// How a setting's value reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Db,
    /// Moves on a log scale, as the ear hears pitch.
    Hz,
    Ms,
    /// 0–1, shown as a percentage.
    Percent,
    /// A compressor's ratio, shown as "4.0:1".
    Ratio,
    /// A multiple, shown as "4.0×".
    Times,
    /// -1 (left) to 1 (right).
    Pan,
    Plain,
}

impl Unit {
    pub fn format(self, v: f32) -> String {
        match self {
            Unit::Db => format!("{v:.1} dB"),
            Unit::Hz if v >= 1000.0 => format!("{:.2} kHz", v / 1000.0),
            Unit::Hz => format!("{v:.0} Hz"),
            Unit::Ms => format!("{v:.0} ms"),
            Unit::Percent => format!("{:.0}%", v * 100.0),
            Unit::Ratio => format!("{v:.1}:1"),
            Unit::Times => format!("{v:.1}×"),
            Unit::Pan if v.abs() < 0.01 => "C".into(),
            Unit::Pan if v < 0.0 => format!("L{:.0}", -v * 100.0),
            Unit::Pan => format!("R{:.0}", v * 100.0),
            Unit::Plain => format!("{v:.2}"),
        }
    }
}

/// A setting automation can move, as a lane shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamSpec {
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub unit: Unit,
}

impl ParamSpec {
    /// Where `v` lies from the bottom (0) to the top (1) of the range: on a log scale for
    /// frequencies.
    pub fn to_unit(&self, v: f32) -> f32 {
        let x = if self.unit == Unit::Hz {
            (v.max(1e-3) / self.min).ln() / (self.max / self.min).ln()
        } else {
            (v - self.min) / (self.max - self.min)
        };
        x.clamp(0.0, 1.0)
    }

    /// The value `x` of the way from the bottom of the range to the top.
    pub fn from_unit(&self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        if self.unit == Unit::Hz {
            self.min * (self.max / self.min).powf(x)
        } else {
            self.min + x * (self.max - self.min)
        }
    }

    pub fn clamp(&self, v: f32) -> f32 {
        v.clamp(self.min, self.max)
    }

    pub fn format(&self, v: f32) -> String {
        self.unit.format(v)
    }
}

/// A setting of an effect that automation can move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectParam {
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub unit: Unit,
}

const fn param(name: &'static str, min: f32, max: f32, unit: Unit) -> EffectParam {
    EffectParam { name, min, max, unit }
}

/// A point of an automation lane: `value` at `beat`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutomationPoint {
    pub beat: f64,
    pub value: f32,
}

/// How a parameter changes over time: in straight lines from point to point, holding the first
/// point's value before it and the last's after it. A lane without points leaves the setting as it
/// is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationLane {
    pub param: AutomationParam,
    /// In time order.
    pub points: Vec<AutomationPoint>,
    /// Whether the lane is open under the track on the timeline.
    #[serde(default)]
    pub shown: bool,
}

impl AutomationLane {
    pub fn new(param: AutomationParam) -> Self {
        Self {
            param,
            points: Vec::new(),
            shown: true,
        }
    }

    /// The value at `beat` moving on a log scale between points, as a frequency sweeps; `None`
    /// when the lane has no points.
    pub fn value_at_log(&self, beat: f64) -> Option<f32> {
        let after = self.points.partition_point(|p| p.beat <= beat);
        let next = self.points.get(after);
        let Some(prev) = after.checked_sub(1).map(|i| self.points[i]) else {
            return next.map(|p| p.value);
        };
        let Some(next) = next else {
            return Some(prev.value);
        };
        let span = next.beat - prev.beat;
        let x = if span > 0.0 {
            ((beat - prev.beat) / span) as f32
        } else {
            1.0
        };
        let (a, b) = (prev.value.max(1e-3), next.value.max(1e-3));
        Some(a * (b / a).powf(x))
    }

    /// The value at `beat`, or `None` when the lane has no points.
    pub fn value_at(&self, beat: f64) -> Option<f32> {
        let after = self.points.partition_point(|p| p.beat <= beat);
        let next = self.points.get(after);
        let Some(prev) = after.checked_sub(1).map(|i| self.points[i]) else {
            return next.map(|p| p.value);
        };
        let Some(next) = next else {
            return Some(prev.value);
        };
        let span = next.beat - prev.beat;
        let x = if span > 0.0 {
            ((beat - prev.beat) / span) as f32
        } else {
            1.0
        };
        Some(prev.value + (next.value - prev.value) * x)
    }
}

/// What a group of automation lanes belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Strip {
    Track(Id),
    Bus(Id),
    Master,
}

/// A mixer strip whose fader, pan and effect settings automation can move: a track, a bus or the
/// master.
pub trait Automatable {
    fn automation(&self) -> &[AutomationLane];
    fn automation_mut(&mut self) -> &mut Vec<AutomationLane>;
    fn chain(&self) -> &[Effect];
    fn chain_mut(&mut self) -> &mut Vec<Effect>;
    /// The fader's or pan knob's value; `None` for one the strip doesn't have, as the master has
    /// no pan.
    fn control(&self, param: AutomationParam) -> Option<f32>;

    /// The lane of `param`, if the strip has one.
    fn lane(&self, param: AutomationParam) -> Option<&AutomationLane> {
        self.automation().iter().find(|l| l.param == param)
    }

    /// What `param` is on this strip; `None` for a setting it doesn't have.
    fn spec(&self, param: AutomationParam) -> Option<ParamSpec> {
        if param.effect_slot().is_none() {
            self.control(param)?;
        }
        param.spec(self.chain())
    }

    /// The value of `param` at `beat`: the automation's when its lane has points, otherwise the
    /// fader's, pan knob's or effect's own.
    fn automated(&self, param: AutomationParam, beat: f64) -> f32 {
        let lane = self.lane(param).filter(|l| !l.points.is_empty());
        if let Some(lane) = lane {
            let log = param.effect_slot().is_some() && self.spec(param).is_some_and(|s| s.unit == Unit::Hz);
            if let Some(v) = if log {
                lane.value_at_log(beat)
            } else {
                lane.value_at(beat)
            } {
                return v;
            }
        }
        match param {
            AutomationParam::Effect { slot, param } => self
                .chain()
                .get(slot as usize)
                .and_then(|e| e.kind.param(param as usize))
                .unwrap_or(0.0),
            _ => self.control(param).unwrap_or(0.0),
        }
    }

    /// Writes the effects' settings at `beat` into `out`, a copy of the chain, where automation
    /// moves them.
    fn automate_effects(&self, beat: f64, out: &mut [Effect]) {
        for lane in self.automation().iter().filter(|l| !l.points.is_empty()) {
            if let AutomationParam::Effect { slot, param } = lane.param {
                let v = self.automated(lane.param, beat);
                if let Some(e) = out.get_mut(slot as usize) {
                    e.kind.set_param(param as usize, v);
                }
            }
        }
    }

    /// Removes effect `slot`, with the automation of its settings; later effects' lanes move up.
    fn remove_effect(&mut self, slot: usize) {
        if slot >= self.chain().len() {
            return;
        }
        self.chain_mut().remove(slot);
        let slot = slot as u16;
        let lanes = self.automation_mut();
        lanes.retain(|l| !matches!(l.param, AutomationParam::Effect { slot: s, .. } if s == slot));
        for lane in lanes {
            if let AutomationParam::Effect { slot: s, .. } = &mut lane.param {
                if *s > slot {
                    *s -= 1;
                }
            }
        }
    }

    /// Swaps effects `a` and `b`, and their settings' automation with them.
    fn swap_effects(&mut self, a: usize, b: usize) {
        if a >= self.chain().len() || b >= self.chain().len() {
            return;
        }
        self.chain_mut().swap(a, b);
        let (a, b) = (a as u16, b as u16);
        for lane in self.automation_mut() {
            if let AutomationParam::Effect { slot, .. } = &mut lane.param {
                if *slot == a {
                    *slot = b;
                } else if *slot == b {
                    *slot = a;
                }
            }
        }
    }

    /// Whether any effect setting follows automation.
    fn automates_effects(&self) -> bool {
        self.automation()
            .iter()
            .any(|l| l.param.effect_slot().is_some() && !l.points.is_empty())
    }

    /// Whether `param` follows automation rather than its control.
    fn is_automated(&self, param: AutomationParam) -> bool {
        self.lane(param).is_some_and(|l| !l.points.is_empty())
    }

    /// Whether effect `slot` has a setting that follows automation.
    fn automates_effect(&self, slot: usize) -> bool {
        self.automation()
            .iter()
            .any(|l| !l.points.is_empty() && l.param.effect_slot() == Some(slot))
    }
}

impl Automatable for Track {
    fn automation(&self) -> &[AutomationLane] {
        &self.automation
    }
    fn automation_mut(&mut self) -> &mut Vec<AutomationLane> {
        &mut self.automation
    }
    fn chain(&self) -> &[Effect] {
        &self.effects
    }
    fn chain_mut(&mut self) -> &mut Vec<Effect> {
        &mut self.effects
    }
    fn control(&self, param: AutomationParam) -> Option<f32> {
        match param {
            AutomationParam::Volume => Some(self.volume_db),
            AutomationParam::Pan => Some(self.pan),
            AutomationParam::Effect { .. } => None,
        }
    }
}

impl Automatable for Bus {
    fn automation(&self) -> &[AutomationLane] {
        &self.automation
    }
    fn automation_mut(&mut self) -> &mut Vec<AutomationLane> {
        &mut self.automation
    }
    fn chain(&self) -> &[Effect] {
        &self.effects
    }
    fn chain_mut(&mut self) -> &mut Vec<Effect> {
        &mut self.effects
    }
    fn control(&self, param: AutomationParam) -> Option<f32> {
        match param {
            AutomationParam::Volume => Some(self.volume_db),
            AutomationParam::Pan => Some(self.pan),
            AutomationParam::Effect { .. } => None,
        }
    }
}

impl Automatable for Master {
    fn automation(&self) -> &[AutomationLane] {
        &self.automation
    }
    fn automation_mut(&mut self) -> &mut Vec<AutomationLane> {
        &mut self.automation
    }
    fn chain(&self) -> &[Effect] {
        &self.effects
    }
    fn chain_mut(&mut self) -> &mut Vec<Effect> {
        &mut self.effects
    }
    fn control(&self, param: AutomationParam) -> Option<f32> {
        match param {
            AutomationParam::Volume => Some(self.volume_db),
            _ => None,
        }
    }
}

/// A frozen track's render: `source` plays from `start` beats, before the track's volume and pan.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Frozen {
    pub source: Id,
    pub start: f64,
}

impl Track {
    pub const MIN_HEIGHT: f32 = 0.5;
    pub const MAX_HEIGHT: f32 = 4.0;

    fn default_height() -> f32 {
        1.0
    }

    fn is_default_height(h: &f32) -> bool {
        *h == 1.0
    }

    /// Whether it records from the audio input: an armed audio track that isn't frozen.
    pub fn records_audio(&self) -> bool {
        self.armed && self.kind == TrackKind::Audio && self.frozen.is_none()
    }
}

/// A copy of a track's signal sent to a bus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackSend {
    pub bus: Id,
    pub level_db: f32,
    /// Taken before the track's volume and pan, so the fader doesn't change it.
    #[serde(default)]
    pub pre_fader: bool,
}

/// An effect return: tracks send to it, it runs its effects and feeds the master.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bus {
    pub id: Id,
    pub name: String,
    pub color: [u8; 3],
    pub volume_db: f32,
    /// -1 (left) to 1 (right).
    pub pan: f32,
    pub mute: bool,
    pub effects: Vec<Effect>,
    /// Lanes that move the bus's volume, pan or effect settings over time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<AutomationLane>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Master {
    pub volume_db: f32,
    pub effects: Vec<Effect>,
    /// Lanes that move the master's volume or effect settings over time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<AutomationLane>,
}

impl Default for Master {
    fn default() -> Self {
        Self {
            volume_db: 0.0,
            effects: Vec::new(),
            automation: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LoopRegion {
    pub enabled: bool,
    /// Beats.
    pub start: f64,
    pub end: f64,
}

/// The sound of the metronome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClickSound {
    #[default]
    Click,
    Woodblock,
    Beep,
}

impl ClickSound {
    pub const ALL: [ClickSound; 3] = [ClickSound::Click, ClickSound::Woodblock, ClickSound::Beep];

    pub fn label(self) -> &'static str {
        match self {
            ClickSound::Click => "Click",
            ClickSound::Woodblock => "Woodblock",
            ClickSound::Beep => "Beep",
        }
    }
}

/// How the metronome sounds. Whether it plays at all is `Project::metronome`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Metronome {
    pub volume_db: f32,
    pub sound: ClickSound,
    /// Play the first beat of each bar higher.
    pub accent: bool,
    /// Click only while recording.
    pub only_recording: bool,
    /// Bars of clicks before recording starts, or 0 for none.
    pub count_in: u32,
}

impl Default for Metronome {
    fn default() -> Self {
        Self {
            volume_db: 0.0,
            sound: ClickSound::Click,
            accent: true,
            only_recording: false,
            count_in: 0,
        }
    }
}

/// A named position on the timeline, such as the start of a verse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub id: Id,
    pub name: String,
    /// Beats.
    pub beat: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub bpm: f64,
    pub beats_per_bar: u32,
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub buses: Vec<Bus>,
    pub master: Master,
    pub sources: BTreeMap<Id, Source>,
    pub looping: LoopRegion,
    pub metronome: bool,
    #[serde(default)]
    pub click: Metronome,
    pub next_id: Id,
    /// Sorted by position.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    /// Where the tempo changes from `bpm`, after beat 0 and in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tempo_changes: Vec<TempoChange>,
    /// Where the time signature changes from `beats_per_bar`, after the first bar and in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub meter_changes: Vec<MeterChange>,
}

/// The most beats a bar can have.
pub const MAX_BEATS_PER_BAR: u32 = 16;

/// A change of time signature: from bar `bar` (counted from 0) on, each bar has `beats_per_bar`
/// beats. Changes fall on bar lines, so they're counted in bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeterChange {
    pub bar: u32,
    pub beats_per_bar: u32,
}

/// One bar of the song.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    /// Counted from 0.
    pub index: u32,
    /// The beat it starts on.
    pub start: f64,
    pub beats: u32,
}

impl Bar {
    pub fn end(&self) -> f64 {
        self.start + self.beats as f64
    }
}

impl Default for Project {
    fn default() -> Self {
        Self {
            name: "Untitled".into(),
            bpm: DEFAULT_BPM,
            beats_per_bar: 4,
            meter_changes: Vec::new(),
            tracks: Vec::new(),
            buses: Vec::new(),
            master: Master::default(),
            sources: BTreeMap::new(),
            looping: LoopRegion {
                enabled: false,
                start: 0.0,
                end: 16.0,
            },
            metronome: false,
            click: Metronome::default(),
            next_id: 1,
            markers: Vec::new(),
            tempo_changes: Vec::new(),
        }
    }
}

pub const TRACK_COLORS: [[u8; 3]; 8] = [
    [0x4f, 0x9d, 0xf7],
    [0xf7, 0x8f, 0x4f],
    [0x6c, 0xd1, 0x7a],
    [0xd9, 0x6c, 0xd1],
    [0xf2, 0xc9, 0x4c],
    [0x4c, 0xd4, 0xd0],
    [0xef, 0x5b, 0x6c],
    [0x9c, 0x8c, 0xf2],
];

impl Project {
    pub fn alloc_id(&mut self) -> Id {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// The tempo over the song.
    pub fn tempo(&self) -> Tempo {
        Tempo {
            bpm: self.bpm,
            changes: self.tempo_changes.clone(),
        }
    }

    /// The tempo at `beat`.
    pub fn bpm_at(&self, beat: f64) -> f64 {
        bpm_at(self.bpm, &self.tempo_changes, beat)
    }

    pub fn beats_to_secs(&self, beats: f64) -> f64 {
        beats_to_secs(self.bpm, &self.tempo_changes, beats)
    }

    pub fn secs_to_beats(&self, secs: f64) -> f64 {
        secs_to_beats(self.bpm, &self.tempo_changes, secs)
    }

    /// The beat clip `clip` ends on.
    pub fn clip_end(&self, clip: &Clip) -> f64 {
        match &clip.kind {
            ClipKind::Audio(a) => {
                let duration = a.duration(self.bpm_at(clip.start)) * a.repeat;
                self.secs_to_beats(self.beats_to_secs(clip.start) + duration)
            }
            ClipKind::Midi(m) => clip.start + m.length * m.repeat,
        }
    }

    /// Changes the tempo from `beat` on to `bpm`: the tempo at the start when `beat` is 0 or less,
    /// replacing a change already on that beat.
    /// Each stretch of bars in one time signature, in order: its first bar, the beat that bar
    /// starts on and its beats per bar.
    fn meter_segments(&self) -> impl Iterator<Item = (u32, f64, u32)> + '_ {
        let first = (0, 0.0, self.beats_per_bar.max(1));
        std::iter::once(first).chain(self.meter_changes.iter().scan(first, |prev, c| {
            let start = prev.1 + c.bar.saturating_sub(prev.0) as f64 * prev.2 as f64;
            *prev = (c.bar, start, c.beats_per_bar.max(1));
            Some(*prev)
        }))
    }

    /// The bar `beat` is in.
    pub fn bar_at(&self, beat: f64) -> Bar {
        let beat = beat.max(0.0);
        let mut seg = (0, 0.0, self.beats_per_bar.max(1));
        for s in self.meter_segments() {
            if s.1 > beat + 1e-9 {
                break;
            }
            seg = s;
        }
        let n = ((beat - seg.1) / seg.2 as f64 + 1e-9).floor().max(0.0) as u32;
        Bar {
            index: seg.0 + n,
            start: seg.1 + n as f64 * seg.2 as f64,
            beats: seg.2,
        }
    }

    /// Bar `index`.
    pub fn bar(&self, index: u32) -> Bar {
        let mut seg = (0, 0.0, self.beats_per_bar.max(1));
        for s in self.meter_segments() {
            if s.0 > index {
                break;
            }
            seg = s;
        }
        Bar {
            index,
            start: seg.1 + (index - seg.0) as f64 * seg.2 as f64,
            beats: seg.2,
        }
    }

    /// How many beats the bar at `beat` has.
    pub fn beats_per_bar_at(&self, beat: f64) -> u32 {
        self.bar_at(beat).beats
    }

    /// The bar line nearest `beat`.
    pub fn nearest_bar_line(&self, beat: f64) -> f64 {
        let bar = self.bar_at(beat);
        if beat - bar.start <= bar.end() - beat {
            bar.start
        } else {
            bar.end()
        }
    }

    /// Sets the time signature from bar `bar` on: the first bar's is `beats_per_bar`; a later one
    /// is added, or replaces the change on that bar.
    pub fn set_meter(&mut self, bar: u32, beats_per_bar: u32) {
        let beats_per_bar = beats_per_bar.clamp(1, MAX_BEATS_PER_BAR);
        if bar == 0 {
            self.beats_per_bar = beats_per_bar;
            return;
        }
        let i = self.meter_changes.partition_point(|c| c.bar < bar);
        match self.meter_changes.get_mut(i) {
            Some(c) if c.bar == bar => c.beats_per_bar = beats_per_bar,
            _ => self.meter_changes.insert(i, MeterChange { bar, beats_per_bar }),
        }
    }

    /// The bar the time signature in force at `beat` starts on: 0, or a change's.
    pub fn meter_start(&self, beat: f64) -> u32 {
        let bar = self.bar_at(beat).index;
        self.meter_changes
            .iter()
            .rev()
            .find(|c| c.bar <= bar)
            .map_or(0, |c| c.bar)
    }

    /// Deletes the change of time signature on bar `bar`.
    pub fn delete_meter(&mut self, bar: u32) {
        self.meter_changes.retain(|c| c.bar != bar);
    }

    /// The changes of time signature by the beats they start on.
    pub fn meter_beats(&self) -> Vec<(f64, u32)> {
        self.meter_segments()
            .skip(1)
            .map(|(_, beat, n)| (beat, n))
            .collect()
    }

    /// Sets the changes of time signature from the beats they start on, in order. Each goes to
    /// the bar line nearest its beat in the time signature before it; of several on one bar the
    /// last counts, and one on the first bar sets `beats_per_bar`.
    pub fn set_meter_beats(&mut self, changes: &[(f64, u32)]) {
        self.meter_changes.clear();
        let mut prev = (0u32, 0.0f64, self.beats_per_bar.max(1));
        for &(beat, n) in changes {
            let n = n.clamp(1, MAX_BEATS_PER_BAR);
            let bars = ((beat - prev.1) / prev.2 as f64).round().max(0.0) as u32;
            let bar = prev.0 + bars;
            if bar == prev.0 {
                // On the same bar as the last: this one counts instead.
                match self.meter_changes.last_mut() {
                    Some(c) if c.bar == bar => c.beats_per_bar = n,
                    _ => self.beats_per_bar = n,
                }
                prev.2 = n;
                continue;
            }
            let start = prev.1 + bars as f64 * prev.2 as f64;
            self.meter_changes.push(MeterChange {
                bar,
                beats_per_bar: n,
            });
            prev = (bar, start, n);
        }
    }

    pub fn set_tempo(&mut self, beat: f64, bpm: f64) {
        let bpm = bpm.clamp(MIN_BPM, MAX_BPM);
        if beat <= 1e-9 {
            self.bpm = bpm;
            return;
        }
        match self
            .tempo_changes
            .iter_mut()
            .find(|c| (c.beat - beat).abs() < 1e-9)
        {
            Some(c) => c.bpm = bpm,
            None => {
                let i = self.tempo_changes.partition_point(|c| c.beat < beat);
                self.tempo_changes.insert(i, TempoChange { beat, bpm });
            }
        }
    }

    pub fn track(&self, id: Id) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_mut(&mut self, id: Id) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }

    /// The track holding clip `id`, and the clip's index in it.
    pub fn find_clip(&self, id: Id) -> Option<(usize, usize)> {
        self.tracks
            .iter()
            .enumerate()
            .find_map(|(t, track)| track.clips.iter().position(|c| c.id == id).map(|c| (t, c)))
    }

    pub fn clip(&self, id: Id) -> Option<&Clip> {
        self.find_clip(id).map(|(t, c)| &self.tracks[t].clips[c])
    }

    pub fn clip_mut(&mut self, id: Id) -> Option<&mut Clip> {
        self.find_clip(id).map(|(t, c)| &mut self.tracks[t].clips[c])
    }

    /// The beat where the last clip ends.
    pub fn end_beats(&self) -> f64 {
        self.tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .map(|c| self.clip_end(c))
            .fold(0.0, f64::max)
    }

    pub fn any_solo(&self) -> bool {
        self.tracks.iter().any(|t| t.solo)
    }

    /// The folder track `track` is in, if it is in one.
    pub fn folder_of(&self, track: &Track) -> Option<&Track> {
        let parent = track.parent?;
        self.track(parent).filter(|f| f.kind == TrackKind::Folder)
    }

    /// The tracks in folder `folder`, in order.
    pub fn folder_tracks(&self, folder: Id) -> impl Iterator<Item = &Track> {
        self.tracks.iter().filter(move |t| t.parent == Some(folder))
    }

    /// Whether `track` is heard in the mix: not muted, nor its folder, and with any track soloed,
    /// soloed itself or by its folder, or, for a folder, one of its tracks soloed.
    pub fn audible(&self, track: &Track) -> bool {
        let folder = self.folder_of(track);
        if track.mute || folder.is_some_and(|f| f.mute) {
            return false;
        }
        if !self.any_solo() || track.solo || folder.is_some_and(|f| f.solo) {
            return true;
        }
        track.kind == TrackKind::Folder && self.folder_tracks(track.id).any(|t| t.solo)
    }

    /// Whether `track` is folded away on the timeline, in a collapsed folder.
    pub fn hidden(&self, track: &Track) -> bool {
        self.folder_of(track).is_some_and(|f| f.collapsed)
    }

    /// The tracks that track `track`'s compressors listen to. A frozen track plays its render and
    /// listens to none.
    pub fn sidechain_sources(&self, track: Id) -> Vec<Id> {
        let Some(t) = self.track(track).filter(|t| t.frozen.is_none()) else {
            return Vec::new();
        };
        let mut sources: Vec<Id> = t
            .effects
            .iter()
            .filter_map(|e| e.kind.sidechain())
            .filter(|&s| self.track(s).is_some())
            .collect();
        sources.sort_unstable();
        sources.dedup();
        sources
    }

    /// Every track that a compressor anywhere listens to: on a track, a bus or the master.
    pub fn sidechain_keys(&self) -> Vec<Id> {
        let effects = self
            .tracks
            .iter()
            .filter(|t| t.frozen.is_none())
            .flat_map(|t| &t.effects)
            .chain(self.buses.iter().flat_map(|b| &b.effects))
            .chain(&self.master.effects);
        let mut keys: Vec<Id> = effects
            .filter_map(|e| e.kind.sidechain())
            .filter(|&s| self.track(s).is_some())
            .collect();
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    /// Whether track `track` listening to track `source` would make a loop: a track can't listen
    /// to itself, nor to a track that listens to it, however indirectly.
    pub fn sidechain_loops(&self, track: Id, source: Id) -> bool {
        let mut seen = Vec::new();
        let mut stack = vec![source];
        while let Some(t) = stack.pop() {
            if t == track {
                return true;
            }
            if !seen.contains(&t) {
                seen.push(t);
                stack.extend(self.sidechain_sources(t));
            }
        }
        false
    }

    /// The tracks in the order they are mixed: each after the tracks its compressors listen to,
    /// otherwise in their own order. Tracks caught in a loop come last, in their own order.
    pub fn mix_order(&self) -> Vec<usize> {
        let mut order = Vec::with_capacity(self.tracks.len());
        let mut done = vec![false; self.tracks.len()];
        loop {
            let before = order.len();
            for (i, t) in self.tracks.iter().enumerate() {
                if done[i] {
                    continue;
                }
                let ready = self
                    .sidechain_sources(t.id)
                    .iter()
                    .all(|&s| self.tracks.iter().position(|x| x.id == s).is_none_or(|j| done[j]));
                if ready {
                    done[i] = true;
                    order.push(i);
                }
            }
            if order.len() == before {
                break;
            }
        }
        order.extend((0..self.tracks.len()).filter(|&i| !done[i]));
        order
    }

    pub fn add_track(&mut self, kind: TrackKind) -> Id {
        let id = self.alloc_id();
        let n = self.tracks.len();
        let name = match kind {
            TrackKind::Audio => format!("Audio {}", n + 1),
            TrackKind::Instrument => format!("Synth {}", n + 1),
            // Folders are counted among themselves.
            TrackKind::Folder => format!(
                "Folder {}",
                self.tracks.iter().filter(|t| t.kind == TrackKind::Folder).count() + 1
            ),
        };
        self.tracks.push(Track {
            id,
            name,
            kind,
            color: TRACK_COLORS[n % TRACK_COLORS.len()],
            volume_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            armed: false,
            monitor: false,
            input: TrackInput::default(),
            clips: Vec::new(),
            effects: Vec::new(),
            synth: Synth::default(),
            plugin: None,
            sends: Vec::new(),
            height: 1.0,
            frozen: None,
            automation: Vec::new(),
            parent: None,
            collapsed: false,
            takes: Vec::new(),
        });
        id
    }

    /// The tracks that play the input, each its own channels of it: the armed audio tracks that
    /// monitor it and aren't frozen.
    pub fn monitored_tracks(&self) -> impl Iterator<Item = &Track> {
        self.tracks.iter().filter(|t| t.monitor && t.records_audio())
    }

    pub fn bus(&self, id: Id) -> Option<&Bus> {
        self.buses.iter().find(|b| b.id == id)
    }

    /// Adds an empty bus named `name` and returns its id.
    pub fn add_bus(&mut self, name: impl Into<String>, effects: Vec<Effect>) -> Id {
        let id = self.alloc_id();
        let n = self.buses.len();
        self.buses.push(Bus {
            id,
            name: name.into(),
            color: TRACK_COLORS[(n + 5) % TRACK_COLORS.len()],
            volume_db: 0.0,
            pan: 0.0,
            mute: false,
            effects,
            automation: Vec::new(),
        });
        id
    }

    /// The strip `strip`, if it still exists.
    pub fn strip(&self, strip: Strip) -> Option<&dyn Automatable> {
        match strip {
            Strip::Track(id) => self.track(id).map(|t| t as &dyn Automatable),
            Strip::Bus(id) => self
                .buses
                .iter()
                .find(|b| b.id == id)
                .map(|b| b as &dyn Automatable),
            Strip::Master => Some(&self.master),
        }
    }

    pub fn strip_mut(&mut self, strip: Strip) -> Option<&mut dyn Automatable> {
        match strip {
            Strip::Track(id) => self.track_mut(id).map(|t| t as &mut dyn Automatable),
            Strip::Bus(id) => self
                .buses
                .iter_mut()
                .find(|b| b.id == id)
                .map(|b| b as &mut dyn Automatable),
            Strip::Master => Some(&mut self.master),
        }
    }

    /// Every automation lane of every track, bus and the master.
    pub fn lanes_mut(&mut self) -> impl Iterator<Item = &mut AutomationLane> {
        self.tracks
            .iter_mut()
            .flat_map(|t| &mut t.automation)
            .chain(self.buses.iter_mut().flat_map(|b| &mut b.automation))
            .chain(&mut self.master.automation)
    }

    /// Removes bus `id` and every send to it.
    pub fn remove_bus(&mut self, id: Id) {
        self.buses.retain(|b| b.id != id);
        for track in &mut self.tracks {
            track.sends.retain(|s| s.bus != id);
        }
    }
}

pub fn db_to_gain(db: f32) -> f32 {
    if db <= -96.0 { 0.0 } else { 10f32.powf(db / 20.0) }
}

pub fn gain_to_db(gain: f32) -> f32 {
    if gain <= 1e-6 { -120.0 } else { 20.0 * gain.log10() }
}

pub fn midi_to_hz(pitch: f64) -> f64 {
    440.0 * 2f64.powf((pitch - 69.0) / 12.0)
}

pub fn note_name(pitch: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", NAMES[pitch as usize % 12], pitch as i32 / 12 - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automation_ramps_between_points_and_holds_outside() {
        let mut lane = AutomationLane::new(AutomationParam::Volume);
        assert_eq!(lane.value_at(3.0), None);
        lane.points = vec![
            AutomationPoint {
                beat: 4.0,
                value: -12.0,
            },
            AutomationPoint {
                beat: 8.0,
                value: 0.0,
            },
            AutomationPoint {
                beat: 8.0,
                value: -60.0,
            },
        ];
        assert_eq!(lane.value_at(0.0), Some(-12.0));
        assert_eq!(lane.value_at(6.0), Some(-6.0));
        // Two points on one beat jump from the first to the second.
        assert!((lane.value_at(7.999).unwrap() + 0.003).abs() < 1e-4);
        assert_eq!(lane.value_at(8.0), Some(-60.0));
        assert_eq!(lane.value_at(100.0), Some(-60.0));

        let mut p = Project::default();
        let t = p.add_track(TrackKind::Audio);
        let track = p.track_mut(t).unwrap();
        track.volume_db = -3.0;
        assert_eq!(track.automated(AutomationParam::Volume, 6.0), -3.0);
        track.automation.push(lane);
        assert!(track.is_automated(AutomationParam::Volume));
        assert_eq!(track.automated(AutomationParam::Volume, 6.0), -6.0);
        assert_eq!(track.automated(AutomationParam::Pan, 6.0), 0.0);
    }

    #[test]
    fn an_older_synth_loads_with_the_new_settings_off() {
        let old = r#"{"waveform":"Square","detune_cents":0.0,"attack":0.01,"decay":0.2,"sustain":0.5,"release":0.4,"cutoff_hz":900.0,"resonance":1.5,"gain_db":-9.0}"#;
        let s: Synth = serde_json::from_str(old).unwrap();
        assert_eq!(s.waveform, Waveform::Square);
        assert_eq!(s.cutoff_hz, 900.0);
        assert_eq!(
            (s.osc2_mix, s.noise, s.filter_env, s.lfo_depth),
            (0.0, 0.0, 0.0, 0.0)
        );
        assert_eq!(s.filter, SynthFilter::LowPass);
        assert!(!s.moving_cutoff());
    }

    #[test]
    fn sidechains_order_the_mix_and_refuse_loops() {
        let mut p = Project::default();
        let [a, b, c] = [(); 3].map(|_| p.add_track(TrackKind::Audio));
        let listen = |p: &mut Project, track: Id, to: Id| {
            let mut kind = EffectKind::defaults()[1].clone();
            if let EffectKind::Compressor { sidechain, .. } = &mut kind {
                *sidechain = Some(to);
            }
            p.track_mut(track)
                .unwrap()
                .effects
                .push(Effect { enabled: true, kind });
        };
        assert_eq!(p.mix_order(), vec![0, 1, 2]);
        // a listens to b, b to c: c, then b, then a.
        listen(&mut p, a, b);
        listen(&mut p, b, c);
        assert_eq!(p.mix_order(), vec![2, 1, 0]);
        assert_eq!(p.sidechain_keys(), vec![b, c]);
        assert!(p.sidechain_loops(c, a), "c listening to a would loop through b");
        assert!(p.sidechain_loops(a, a), "nor to itself");
        assert!(!p.sidechain_loops(c, c + 100), "a missing track can't loop");
        assert!(!p.sidechain_loops(a, c));
        // A loop anyway: every track is still mixed.
        listen(&mut p, c, a);
        let mut order = p.mix_order();
        order.sort_unstable();
        assert_eq!(order, vec![0, 1, 2]);
    }

    #[test]
    fn lfo_shapes_start_at_the_top() {
        for shape in LfoShape::ALL {
            assert!((shape.at(0.0) - 1.0).abs() < 1e-6, "{shape:?}");
            assert!((shape.at(0.5) + 1.0).abs() < 1e-6, "{shape:?}");
            assert!(
                (shape.at(1.25) - shape.at(0.25)).abs() < 1e-6,
                "{shape:?} repeats"
            );
        }
        assert!(LfoShape::Triangle.at(0.25).abs() < 1e-6);
        assert!(LfoShape::Sine.at(0.25).abs() < 1e-6);
        assert_eq!(LfoShape::Square.at(0.49), 1.0);
    }

    #[test]
    fn every_effect_has_a_default() {
        let defaults = EffectKind::defaults();
        for (i, a) in defaults.iter().enumerate() {
            assert!(
                defaults[i + 1..].iter().all(|b| !a.same_kind(b)),
                "{} twice",
                a.name()
            );
        }
    }

    #[test]
    fn interpolates_between_samples() {
        let data = AudioData {
            sample_rate: 10,
            channels: vec![vec![0.0, 1.0, 0.0]],
        };
        assert_eq!(data.sample_at(0, 0.5), 0.5);
        assert_eq!(
            data.sample_at(1, 1.0),
            1.0,
            "a missing channel falls back to the last one"
        );
        assert_eq!(data.sample_at(0, 5.0), 0.0);
        assert_eq!(data.duration(), 0.3);
    }

    #[test]
    fn repeating_clips_last_as_many_times_as_they_play() {
        let tempo = Tempo::steady(120.0);
        let mut audio = Clip {
            id: 1,
            name: "loop".into(),
            start: 2.0,
            kind: ClipKind::Audio(AudioClip::new(1, 1.0)),
        };
        audio.set_repeat(3.0);
        assert_eq!((audio.content_end(&tempo), audio.end(&tempo)), (4.0, 8.0));
        audio.set_repeat(0.2);
        assert_eq!(audio.repeat(), 1.0, "once at least");
        let json = serde_json::to_string(&audio.kind).unwrap();
        assert!(!json.contains("repeat"), "left out when it plays once");
        let midi: MidiClip = serde_json::from_str(r#"{"length":4.0,"notes":[]}"#).unwrap();
        assert_eq!(midi.repeat, 1.0);
    }

    #[test]
    fn gain_envelopes_run_straight_in_db_between_points() {
        let mut a = AudioClip::new(1, 4.0);
        assert_eq!(a.envelope_db(1.0), 0.0);
        a.envelope = vec![GainPoint { at: 1.0, db: -12.0 }, GainPoint { at: 3.0, db: 0.0 }];
        assert_eq!(
            (a.envelope_db(0.0), a.envelope_db(2.0), a.envelope_db(9.0)),
            (-12.0, -6.0, 0.0)
        );
        assert_eq!(a.envelope_db(1.0), -12.0);
    }

    #[test]
    fn tracks_take_a_channel_or_a_pair_of_the_input() {
        let pair = TrackInput::default();
        assert_eq!(
            (pair.channels(8), pair.channels(1), pair.label()),
            (vec![0, 1], vec![0], "1+2".into())
        );
        let third = TrackInput {
            first: 2,
            stereo: false,
        };
        assert_eq!(
            (third.channels(8), third.channels(2), third.label()),
            (vec![2], vec![1], "3".into())
        );
        let labels: Vec<String> = TrackInput::choices(3)
            .into_iter()
            .map(TrackInput::label)
            .collect();
        assert_eq!(labels, ["1+2", "1", "2", "3"]);
        // Left out of a saved track when it is the usual pair.
        let mut p = Project::default();
        let t = p.add_track(TrackKind::Audio);
        assert!(
            !serde_json::to_string(p.track(t).unwrap())
                .unwrap()
                .contains("input")
        );
        p.track_mut(t).unwrap().input = third;
        let json = serde_json::to_string(p.track(t).unwrap()).unwrap();
        assert_eq!(serde_json::from_str::<Track>(&json).unwrap().input, third);
    }

    #[test]
    fn controllers_hold_each_value_to_the_next() {
        let point = |at, value| ControlPoint { at, value };
        let c = Controls {
            sustain: vec![point(1.0, 1.0), point(3.0, 0.0), point(5.0, 1.0)],
            pitch_bend: vec![point(2.0, -0.5)],
            ..Controls::default()
        };
        assert_eq!(c.value(Controller::PitchBend, 1.0), 0.0);
        assert_eq!(c.value(Controller::PitchBend, 2.0), -0.5);
        assert_eq!(
            (c.released(0.5), c.released(2.0), c.released(6.0)),
            (Some(0.5), Some(3.0), None)
        );
        // From beat 2 for 3 beats: the pedal starts down, and comes up at 1.
        let s = c.shifted(-2.0, 3.0);
        assert_eq!(s.sustain, [point(0.0, 1.0), point(1.0, 0.0)]);
        assert_eq!(s.pitch_bend, [point(0.0, -0.5)]);
        assert!(Controls::default().is_empty() && !s.is_empty());
        let json = serde_json::to_string(&MidiClip::new(1.0, Vec::new())).unwrap();
        assert!(!json.contains("controls"));
    }

    #[test]
    fn scales_know_their_notes_and_steps() {
        let c = Scale {
            root: 0,
            mode: ScaleMode::Major,
        };
        assert!(c.contains(60) && c.contains(64) && !c.contains(61));
        assert_eq!((c.nearest(61), c.nearest(66)), (60, 65), "a tie goes down");
        // Steps of C major from E: F, G; down: D, C, B.
        assert_eq!((c.step(64, 1), c.step(64, 2)), (Some(65), Some(67)));
        assert_eq!(c.step(64, -3), Some(59));
        assert_eq!(c.step(63, 0), Some(62), "from its nearest note");
        assert_eq!(c.step(127, 1), None);
        assert_eq!(c.degrees_between(60, 72), 7);
        assert_eq!(c.degrees_between(67, 61), -4);
        let a_blues = Scale {
            root: 9,
            mode: ScaleMode::Blues,
        };
        assert!(a_blues.contains(57) && a_blues.contains(63) && !a_blues.contains(59));
        for mode in ScaleMode::ALL {
            let i = mode.intervals();
            assert!(i[0] == 0 && i.windows(2).all(|w| w[0] < w[1]) && i[i.len() - 1] < 12);
        }
    }

    #[test]
    fn stretched_clips_last_longer_or_follow_the_tempo() {
        let mut clip = Clip {
            id: 1,
            name: "loop".into(),
            start: 0.0,
            kind: ClipKind::Audio(AudioClip::new(1, 2.0)),
        };
        let tempo = Tempo::steady(120.0);
        let ClipKind::Audio(a) = &mut clip.kind else {
            unreachable!()
        };
        a.stretch = 1.5;
        assert!(a.is_altered(120.0));
        assert_eq!(clip.end(&tempo), 6.0);
        // A loop played at 100 BPM, in a song at 120: a sixth shorter, and as many beats at any
        // tempo.
        let ClipKind::Audio(a) = &mut clip.kind else {
            unreachable!()
        };
        a.source_bpm = Some(100.0);
        assert!((clip.end(&tempo) - 10.0 / 3.0).abs() < 1e-9);
        assert!((clip.end(&Tempo::steady(90.0)) - 10.0 / 3.0).abs() < 1e-9);
        let ClipKind::Audio(a) = &mut clip.kind else {
            unreachable!()
        };
        a.source_bpm = Some(1.0);
        assert_eq!(a.stretch_at(120.0), AudioClip::MIN_STRETCH);
        a.source_bpm = None;
        a.stretch = 1.0;
        a.pitch = -0.5;
        assert!(a.is_altered(120.0));
        assert!((a.pitch_ratio() - 2f64.powf(-0.5 / 12.0)).abs() < 1e-12);

        // Two seconds is a bar of 4/4 at 120 BPM; eight is four bars; a second is 2 bars at 240,
        // too fast, so 1 bar of 3/4 at 180.
        assert_eq!(guess_bpm(2.0, 4), Some(120.0));
        assert_eq!(guess_bpm(8.0, 4), Some(120.0));
        assert_eq!(guess_bpm(1.0, 3), Some(180.0));
        assert_eq!(guess_bpm(0.0, 4), None);
    }

    #[test]
    fn clip_lengths_follow_the_tempo() {
        let clip = Clip {
            id: 1,
            name: "a".into(),
            start: 4.0,
            kind: ClipKind::Audio(AudioClip {
                fade_curve: FadeCurve::Linear,
                ..AudioClip::new(1, 2.0)
            }),
        };
        assert_eq!(clip.length_beats(&Tempo::steady(120.0)), 4.0);
        assert_eq!(clip.end(&Tempo::steady(60.0)), 6.0);
        // Two seconds from beat 4: one second (two beats) at 120, then one at 60.
        let tempo = Tempo {
            bpm: 120.0,
            changes: vec![TempoChange { beat: 6.0, bpm: 60.0 }],
        };
        assert_eq!(clip.end(&tempo), 7.0);
    }

    #[test]
    fn every_effect_setting_reads_and_writes_within_its_range() {
        for kind in EffectKind::defaults() {
            let params = kind.params();
            assert!(kind.param(params.len()).is_none(), "{}", kind.name());
            for (i, def) in params.iter().enumerate() {
                let v = kind
                    .param(i)
                    .unwrap_or_else(|| panic!("{} {}", kind.name(), def.name));
                assert!(
                    (def.min..=def.max).contains(&v),
                    "{} {}: {v} is outside its range",
                    kind.name(),
                    def.name
                );
                // Each setting is a field of its own, and writing it is kept in range.
                let mut k = kind.clone();
                k.set_param(i, def.max + 100.0);
                assert_eq!(k.param(i), Some(def.max), "{} {}", kind.name(), def.name);
                for (j, _) in params.iter().enumerate().filter(|(j, _)| *j != i) {
                    assert_eq!(k.param(j), kind.param(j), "{} {}", kind.name(), def.name);
                }
            }
        }
    }

    #[test]
    fn effect_automation_follows_its_effect_and_sweeps_frequencies_by_octaves() {
        let mut p = Project::default();
        let id = p.add_track(TrackKind::Audio);
        let mut t = p.track(id).unwrap().clone();
        let reverb = EffectKind::defaults()
            .into_iter()
            .find(|k| k.name() == "Reverb")
            .unwrap();
        let filter = EffectKind::defaults()
            .into_iter()
            .find(|k| k.name() == "Filter")
            .unwrap();
        t.effects = vec![
            Effect {
                enabled: true,
                kind: reverb,
            },
            Effect {
                enabled: true,
                kind: filter,
            },
        ];
        let cutoff = AutomationParam::Effect { slot: 1, param: 0 };
        let mix = AutomationParam::Effect { slot: 0, param: 2 };
        assert_eq!(t.spec(cutoff).unwrap().name, "Filter · Cutoff");
        assert!(t.spec(AutomationParam::Effect { slot: 2, param: 0 }).is_none());
        let mut lane = AutomationLane::new(cutoff);
        lane.points = vec![
            AutomationPoint {
                beat: 0.0,
                value: 100.0,
            },
            AutomationPoint {
                beat: 4.0,
                value: 1600.0,
            },
        ];
        t.automation = vec![lane, AutomationLane::new(mix)];
        // Halfway is two octaves up, not halfway in hertz.
        assert!((t.automated(cutoff, 2.0) - 400.0).abs() < 0.01);
        let spec = t.spec(cutoff).unwrap();
        assert!((spec.from_unit(spec.to_unit(400.0)) - 400.0).abs() < 0.01);
        // A lane without points leaves the knob as it is.
        assert_eq!(t.automated(mix, 2.0), t.effects[0].kind.param(2).unwrap());
        let mut out = t.effects.clone();
        t.automate_effects(4.0, &mut out);
        assert_eq!(out[1].kind.param(0), Some(1600.0));
        assert_eq!(out[0], t.effects[0]);

        // Moving and removing effects take their lanes with them.
        t.swap_effects(0, 1);
        assert_eq!(
            t.automation[0].param,
            AutomationParam::Effect { slot: 0, param: 0 }
        );
        assert_eq!(
            t.automation[1].param,
            AutomationParam::Effect { slot: 1, param: 2 }
        );
        t.remove_effect(0);
        assert_eq!(t.automation.len(), 1);
        assert_eq!(
            t.automation[0].param,
            AutomationParam::Effect { slot: 0, param: 2 }
        );
        assert!(!t.automates_effects());
    }

    #[test]
    fn bars_follow_time_signature_changes() {
        let mut p = Project::default();
        assert_eq!(p.bar_at(5.5).index, 1);
        // 4/4, then 3/4 from bar 3, then 2/4 from bar 5.
        p.set_meter(2, 3);
        p.set_meter(4, 2);
        let starts: Vec<f64> = (0..7).map(|i| p.bar(i).start).collect();
        assert_eq!(starts, vec![0.0, 4.0, 8.0, 11.0, 14.0, 16.0, 18.0]);
        let b = p.bar_at(12.5);
        assert_eq!((b.index, b.start, b.beats), (3, 11.0, 3));
        assert_eq!(p.bar_at(14.0).index, 4, "a bar line belongs to the bar it starts");
        assert_eq!(p.nearest_bar_line(9.4), 8.0);
        assert_eq!(p.nearest_bar_line(9.6), 11.0);
        assert_eq!(p.meter_start(12.0), 2);
        assert_eq!(p.meter_start(3.0), 0);
        // Set from beats, each goes to the nearest bar line, and the first bar's sets the start.
        p.set_meter_beats(&[(0.0, 6), (12.9, 5), (13.0, 7)]);
        assert_eq!(p.beats_per_bar, 6);
        assert_eq!(
            p.meter_changes,
            vec![MeterChange {
                bar: 2,
                beats_per_bar: 7
            }]
        );
        p.delete_meter(2);
        assert!(p.meter_changes.is_empty());
        // Older projects have no changes and still load.
        let json = serde_json::to_string(&Project::default()).unwrap();
        assert!(!json.contains("meter_changes"));
    }

    #[test]
    fn a_tempo_map_converts_beats_and_seconds_both_ways() {
        let mut p = Project {
            bpm: 120.0,
            ..Default::default()
        };
        p.set_tempo(8.0, 60.0);
        p.set_tempo(12.0, 240.0);
        p.set_tempo(8.0, 90.0);
        assert_eq!(p.tempo_changes.len(), 2, "the same beat changes in place");
        p.set_tempo(8.0, 60.0);
        for (beats, secs) in [
            (0.0, 0.0),
            (4.0, 2.0),
            (8.0, 4.0),
            (10.0, 6.0),
            (12.0, 8.0),
            (16.0, 9.0),
            (-2.0, -1.0),
        ] {
            assert_eq!(p.beats_to_secs(beats), secs, "{beats} beats");
            assert_eq!(p.secs_to_beats(secs), beats, "{secs} s");
        }
        assert_eq!(
            (p.bpm_at(7.9), p.bpm_at(8.0), p.bpm_at(20.0)),
            (120.0, 60.0, 240.0)
        );
        p.set_tempo(0.0, 1000.0);
        assert_eq!(p.bpm, MAX_BPM);
        // A project saved before tempo changes loads with none.
        let mut json = serde_json::to_value(Project::default()).unwrap();
        json.as_object_mut().unwrap().remove("tempo_changes");
        let old: Project = serde_json::from_value(json).unwrap();
        assert!(old.tempo_changes.is_empty());
    }

    #[test]
    fn fade_curves() {
        for curve in FadeCurve::ALL {
            assert_eq!(curve.gain(0.0), 0.0, "{curve:?}");
            assert!((curve.gain(1.0) - 1.0).abs() < 1e-12, "{curve:?}");
            assert!(curve.gain(0.25) < curve.gain(0.75), "{curve:?}");
        }
        let x = 0.3;
        let (fade_in, fade_out) = (FadeCurve::Linear.gain(x), FadeCurve::Linear.gain(1.0 - x));
        assert!((fade_in + fade_out - 1.0).abs() < 1e-12, "linear sums to one");
        let (fade_in, fade_out) = (FadeCurve::EqualPower.gain(x), FadeCurve::EqualPower.gain(1.0 - x));
        assert!(
            (fade_in.powi(2) + fade_out.powi(2) - 1.0).abs() < 1e-12,
            "equal power"
        );
        // Projects saved before curves existed load with linear fades, as they sounded.
        let a: AudioClip = serde_json::from_str(
            r#"{"source":1,"offset":0,"length":1,"gain_db":0,"fade_in":0.1,"fade_out":0}"#,
        )
        .unwrap();
        assert_eq!(a.fade_curve, FadeCurve::Linear);
    }

    #[test]
    fn names_notes() {
        assert_eq!(note_name(60), "C4");
        assert_eq!(note_name(69), "A4");
        assert!((midi_to_hz(69.0) - 440.0).abs() < 1e-9);
    }
}
