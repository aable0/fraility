//! Plain, host-agnostic parameter structs for the Wall Engine.
//!
//! The plugins map their `nih-plug` parameters onto these once per block.
//! Every stage clamps and sanitizes the values it reads, so out-of-range or
//! non-finite values are always safe.

/// Number of steps in a Chop Sequencer pattern.
pub const STEPS: usize = 16;
/// Number of Chop Sequencer pattern slots (A–D).
pub const PATTERN_SLOTS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnalogMode {
    /// Warm, mid-focused tube/tape saturation.
    #[default]
    Overdrive,
    /// Thick, dense, high-gain wall fuzz.
    ShoegazeFuzz,
    /// Starved, spongy, blown-out speaker collapse.
    AmpSag,
    // Appended in 0.2.0: never reorder (A/B snapshots store the index).
    /// Sine wavefolder: the wave folds back over itself, hollow and metallic.
    Wavefold,
    /// Octave-up fuzz: a full-wave rectifier before the fuzz, so the
    /// octave above rings over a ripping, gated tone.
    OctaveFuzz,
}

impl AnalogMode {
    pub const ALL: [Self; 5] = [
        Self::Overdrive,
        Self::ShoegazeFuzz,
        Self::AmpSag,
        Self::Wavefold,
        Self::OctaveFuzz,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DigitalMode {
    /// Razor-sharp digital ceiling clipping.
    #[default]
    HardClip,
    /// Bit-depth reduction from 16-bit down to 2-bit.
    Bitcrush,
    /// Aliased sample-and-hold downsampling.
    SampleRateReduction,
}

/// Controls for one Dirt slot (Dirt 1 and Dirt 2 share this set).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DirtParams {
    pub analog_mode: AnalogMode,
    /// Analog drive, `0..=1`.
    pub drive: f32,
    pub digital_mode: DigitalMode,
    /// Digital crush intensity, `0..=1`.
    pub crush: f32,
    /// Stage dry/wet, `0..=1`.
    pub mix: f32,
    /// Asymmetric L/R drive and micro-timing offset.
    pub stereo_offset: bool,
}

impl DirtParams {
    pub const NEUTRAL: Self = Self {
        analog_mode: AnalogMode::Overdrive,
        drive: 0.0,
        digital_mode: DigitalMode::HardClip,
        crush: 0.0,
        mix: 1.0,
        stereo_offset: false,
    };
}

impl Default for DirtParams {
    fn default() -> Self {
        Self {
            drive: 0.3,
            ..Self::NEUTRAL
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReverbParams {
    /// Size / decay, `0..=1` (0.25 s up to 60 s RT60).
    pub size: f32,
    /// Dry/wet, `0..=1`.
    pub mix: f32,
    /// Tone / damping, `0` = dark and velvety, `1` = bright and metallic.
    pub tone: f32,
    /// Sway / drift tank modulation, `0..=1`.
    pub sway: f32,
    /// Locks the tank and mutes new input (or sends it to the Play Over
    /// layer).
    pub freeze: bool,
    /// Octave-up shimmer in the tank feedback, `0..=1`.
    pub shimmer: f32,
    /// While frozen, new input plays into a second, live reverb layer.
    pub play_over: bool,
    /// While frozen, a new chord (a cue, see `follow.rs`) melts the wall into
    /// it. Play Over has no effect meanwhile.
    pub follow: bool,
    /// How long a chord change takes, `0..=1` (0.05 s up to 10 s).
    pub melt: f32,
}

impl ReverbParams {
    pub const NEUTRAL: Self = Self {
        size: 0.5,
        mix: 0.0,
        tone: 0.5,
        sway: 0.0,
        freeze: false,
        shimmer: 0.0,
        play_over: false,
        follow: false,
        melt: 0.6,
    };
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self {
            size: 0.6,
            mix: 0.4,
            tone: 0.5,
            sway: 0.3,
            freeze: false,
            shimmer: 0.0,
            play_over: true,
            follow: false,
            melt: 0.6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SculptParams {
    /// Low-cut HPF, `20..=500` Hz.
    pub low_cut_hz: f32,
    /// Mid boost centre, `250..=5000` Hz.
    pub mid_freq_hz: f32,
    /// Mid boost gain, `0..=18` dB.
    pub mid_gain_db: f32,
    /// High-cut LPF, `1500..=20000` Hz.
    pub high_cut_hz: f32,
}

impl SculptParams {
    pub const LOW_CUT_RANGE: (f32, f32) = (20.0, 500.0);
    pub const MID_FREQ_RANGE: (f32, f32) = (250.0, 5_000.0);
    pub const MID_GAIN_RANGE: (f32, f32) = (0.0, 18.0);
    pub const HIGH_CUT_RANGE: (f32, f32) = (1_500.0, 20_000.0);

    pub const NEUTRAL: Self = Self {
        low_cut_hz: 20.0,
        mid_freq_hz: 1_000.0,
        mid_gain_db: 0.0,
        high_cut_hz: 20_000.0,
    };
}

impl Default for SculptParams {
    fn default() -> Self {
        Self {
            low_cut_hz: 80.0,
            ..Self::NEUTRAL
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChopRate {
    Eighth,
    #[default]
    Sixteenth,
    ThirtySecond,
    // Appended in 0.2.0 (slow motion rates).
    Quarter,
    Half,
    Bar,
    TwoBars,
}

impl ChopRate {
    pub fn steps_per_beat(self) -> f64 {
        match self {
            Self::Eighth => 2.0,
            Self::Sixteenth => 4.0,
            Self::ThirtySecond => 8.0,
            Self::Quarter => 1.0,
            Self::Half => 0.5,
            Self::Bar => 0.25,
            Self::TwoBars => 0.125,
        }
    }
}

/// Where a gating step acts.
/// Noise bed character (Texture stage).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoiseBed {
    /// Crackle, pops and a little rumble.
    #[default]
    Vinyl,
    /// Dense small droplets over a soft wash.
    Rain,
    /// Band-limited static that fades in and out, with a drifting whistle.
    Radio,
    /// Wide, soft, slowly swelling breath.
    Air,
    /// Noise ringing at the held notes (synth) or shaped like the input's
    /// spectrum (FX).
    Tuned,
}

impl NoiseBed {
    pub const ALL: [Self; 5] = [Self::Vinyl, Self::Rain, Self::Radio, Self::Air, Self::Tuned];
}

/// Texture stage (between Lush Reverb and Sculpt EQ). Every amount at 0 is
/// bit-exact bypass. All values are `0..=1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextureParams {
    /// Grain cloud dry/wet (equal power, level-matched).
    pub grain: f32,
    /// Grain length, 20 ms .. 800 ms (exponential).
    pub grain_size: f32,
    /// Grain overlap: sparse fragments (0) to dense fog (1).
    pub grain_density: f32,
    /// Pitch scatter: octaves and fifths up to 50 %, then free up to ±12 st.
    pub grain_pitch: f32,
    /// Probability that a grain plays backwards.
    pub grain_reverse: f32,
    /// Stereo spread of the grains.
    pub grain_spread: f32,
    /// Tape wow and flutter depth.
    pub wow: f32,
    /// Tape age: bandwidth loss, saturation, dropouts.
    pub age: f32,
    /// Blur: diffusion into a soft, short haze.
    pub blur: f32,
    /// Noise bed level (follows the playing level).
    pub noise: f32,
    pub noise_bed: NoiseBed,
    /// Drift: slow seeded motion of texture and wall colour.
    pub drift: f32,
    /// Drift speed, about 50 s .. 2 s per movement (exponential).
    pub drift_speed: f32,
}

impl TextureParams {
    /// Everything off (also the legacy values for old projects). The
    /// secondary values are the new-instance defaults.
    pub const OFF: Self = Self {
        grain: 0.0,
        grain_size: 0.5,
        grain_density: 0.6,
        grain_pitch: 0.3,
        grain_reverse: 0.25,
        grain_spread: 0.7,
        wow: 0.0,
        age: 0.0,
        blur: 0.0,
        noise: 0.0,
        noise_bed: NoiseBed::Vinyl,
        drift: 0.0,
        drift_speed: 0.5,
    };

    /// Grain added by the mod wheel at full travel (on top of the knob).
    pub const WHEEL_GRAIN: f32 = 0.6;
    /// Blur added by the mod wheel at full travel.
    pub const WHEEL_BLUR: f32 = 0.5;

    /// The synth's mod wheel `0..=1` adds Grain and Blur on top of the
    /// knobs (capped at 100 %). Wheel at 0 changes nothing.
    pub fn with_mod_wheel(mut self, wheel: f32) -> Self {
        let w = crate::util::param01(wheel);
        if w > 0.0 {
            self.grain = (crate::util::param01(self.grain) + Self::WHEEL_GRAIN * w).min(1.0);
            self.blur = (crate::util::param01(self.blur) + Self::WHEEL_BLUR * w).min(1.0);
        }
        self
    }

    /// Whether every amount is zero.
    pub fn is_off(&self) -> bool {
        [
            self.grain, self.wow, self.age, self.blur, self.noise, self.drift,
        ]
        .iter()
        .all(|v| v.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater))
    }
}

impl Default for TextureParams {
    fn default() -> Self {
        Self::OFF
    }
}

/// Most notes [`HeldNotes`] carries.
pub const MAX_HELD_NOTES: usize = 16;

/// Frequencies (Hz) of the notes the synth is sounding, for the Tuned noise
/// bed. Fixed size; `0` = empty slot. The FX passes [`HeldNotes::NONE`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeldNotes {
    pub hz: [f32; MAX_HELD_NOTES],
}

impl HeldNotes {
    pub const NONE: Self = Self {
        hz: [0.0; MAX_HELD_NOTES],
    };

    /// From MIDI note numbers (extra notes are ignored).
    pub fn from_notes(notes: impl IntoIterator<Item = u8>, octave: i32) -> Self {
        let mut h = Self::NONE;
        for (slot, n) in h.hz.iter_mut().zip(notes) {
            *slot = 440.0 * ((f32::from(n) - 69.0) / 12.0 + octave as f32).exp2();
        }
        h
    }

    pub fn is_empty(&self) -> bool {
        self.hz
            .iter()
            .all(|f| f.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater))
    }
}

impl Default for HeldNotes {
    fn default() -> Self {
        Self::NONE
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChopTail {
    /// The gate hits the output (0.1.0 behaviour).
    #[default]
    Cut,
    /// The gate closes the reverb input, so the tail rings through. Falls
    /// back to Cut while the reverb is frozen.
    Ring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StepMode {
    /// Passes the full processed signal.
    #[default]
    FullWall,
    /// Hard mute.
    DeadSilence,
    /// Captures the start of the step and loops it.
    Stutter,
    /// Exposes the raw drop tap, bypassing Dirt 1, Reverb, Sculpt EQ and Dirt 2.
    Drop,
    /// The wall rises across the step.
    Swell,
    /// Plays the wall backwards from the step start.
    Reverse,
    /// The wall slows to a stop.
    TapeStop,
    /// A short grab of the wall held as overlapping grains.
    Smear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PatternSlot {
    #[default]
    A,
    B,
    C,
    D,
}

impl PatternSlot {
    pub const ALL: [Self; PATTERN_SLOTS] = [Self::A, Self::B, Self::C, Self::D];

    pub fn index(self) -> usize {
        match self {
            Self::A => 0,
            Self::B => 1,
            Self::C => 2,
            Self::D => 3,
        }
    }
}

impl StepMode {
    pub const ALL: [Self; 8] = [
        Self::FullWall,
        Self::DeadSilence,
        Self::Stutter,
        Self::Drop,
        Self::Swell,
        Self::Reverse,
        Self::TapeStop,
        Self::Smear,
    ];

    /// 3-bit code; 0–3 are the 0.1.0 2-bit codes.
    #[inline]
    pub fn code(self) -> u32 {
        match self {
            Self::FullWall => 0,
            Self::DeadSilence => 1,
            Self::Stutter => 2,
            Self::Drop => 3,
            Self::Swell => 4,
            Self::Reverse => 5,
            Self::TapeStop => 6,
            Self::Smear => 7,
        }
    }

    #[inline]
    pub fn from_code(code: u32) -> Self {
        match code & 0b111 {
            0 => Self::FullWall,
            1 => Self::DeadSilence,
            2 => Self::Stutter,
            3 => Self::Drop,
            4 => Self::Swell,
            5 => Self::Reverse,
            6 => Self::TapeStop,
            _ => Self::Smear,
        }
    }

    /// The next mode in UI cycling order (code order, wrapping).
    pub fn next(self) -> Self {
        Self::from_code(self.code() + 1)
    }

    /// Modes that play from the capture ring instead of the live wall.
    pub fn uses_ring(self) -> bool {
        matches!(
            self,
            Self::Stutter | Self::Reverse | Self::TapeStop | Self::Smear
        )
    }
}

/// Stutter slice per step division index (the slice is `step / divisor`).
/// Index 0 is the 0.1.0 slice.
pub const STUTTER_DIVISORS: [u8; 8] = [4, 2, 3, 6, 8, 12, 16, 1];
pub const MAX_RATCHET: u8 = 4;

/// One sequencer step. Packed into a `u32` (see [`Step::pack`]) where the
/// all-zero word is a plain Full Wall step, so a 0.1.0 2-bit mode code is
/// already a valid packed step with the same meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub mode: StepMode,
    /// Level, `0..=100` %.
    pub level: u8,
    /// Index into [`STUTTER_DIVISORS`].
    pub division: u8,
    /// Hits per step, `1..=4`.
    pub ratchet: u8,
    /// Chance that the step plays, `0..=100` %; otherwise it is Full Wall.
    pub chance: u8,
}

impl Default for Step {
    fn default() -> Self {
        Self::FULL
    }
}

impl Step {
    pub const FULL: Self = Self::of(StepMode::FullWall);

    pub const fn of(mode: StepMode) -> Self {
        Self {
            mode,
            level: 100,
            division: 0,
            ratchet: 1,
            chance: 100,
        }
    }

    pub const fn at(mode: StepMode, level: u8) -> Self {
        let mut s = Self::of(mode);
        s.level = level;
        s
    }

    /// Bits 0–3 mode, 4–10 `100 - level`, 11–13 division, 14–15
    /// `ratchet - 1`, 16–22 `100 - chance`. Bits 23–31 are zero.
    pub fn pack(self) -> u32 {
        let level = 100 - u32::from(self.level.min(100));
        let chance = 100 - u32::from(self.chance.min(100));
        let ratchet = u32::from(self.ratchet.clamp(1, MAX_RATCHET) - 1);
        self.mode.code()
            | (level << 4)
            | ((u32::from(self.division) & 0b111) << 11)
            | (ratchet << 14)
            | (chance << 16)
    }

    /// Inverse of [`Step::pack`]. Every `u32` decodes to a valid step.
    pub fn unpack(bits: u32) -> Self {
        Self {
            mode: StepMode::from_code(bits & 0xF),
            level: 100 - ((bits >> 4) & 0x7F).min(100) as u8,
            division: ((bits >> 11) & 0b111) as u8,
            ratchet: ((bits >> 14) & 0b11) as u8 + 1,
            chance: 100 - ((bits >> 16) & 0x7F).min(100) as u8,
        }
    }

    /// Level as a gain, `0..=1`.
    #[inline]
    pub fn gain(self) -> f32 {
        f32::from(self.level.min(100)) / 100.0
    }

    pub fn divisor(self) -> u8 {
        STUTTER_DIVISORS
            .get(usize::from(self.division))
            .copied()
            .unwrap_or(4)
    }
}

pub type Pattern = [Step; STEPS];
/// Packed steps of all four slots: the persisted form.
pub type PatternBits = [[u32; STEPS]; PATTERN_SLOTS];

/// Converts a 0.1.0 packed pattern (2 bits per step, step 0 in the low bits).
pub fn pattern_from_v1(bits: u32) -> Pattern {
    std::array::from_fn(|i| Step::of(StepMode::from_code((bits >> (2 * i)) & 0b11)))
}

pub fn pack_pattern(pattern: &Pattern) -> [u32; STEPS] {
    std::array::from_fn(|i| pattern.get(i).copied().unwrap_or_default().pack())
}

pub fn unpack_pattern(bits: &[u32; STEPS]) -> Pattern {
    std::array::from_fn(|i| Step::unpack(bits.get(i).copied().unwrap_or(0)))
}

const fn modes(m: [StepMode; STEPS]) -> Pattern {
    let mut p = [Step::FULL; STEPS];
    let mut i = 0;
    while i < STEPS {
        p[i] = Step::of(m[i]);
        i += 1;
    }
    p
}

/// The 0.1.0 factory patterns (A–D); old projects without saved patterns
/// get these.
pub const LEGACY_PATTERNS: [Pattern; PATTERN_SLOTS] = {
    use StepMode::{DeadSilence as S, Drop as D, FullWall as W, Stutter as T};
    [
        modes([W; STEPS]),
        modes([W, W, S, W, W, W, S, W, W, W, S, W, W, W, S, S]),
        modes([W, W, W, W, W, W, W, W, W, W, W, W, T, T, T, T]),
        modes([W, W, D, D, W, W, D, D, W, W, D, D, W, S, D, D]),
    ]
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChopParams {
    pub rate: ChopRate,
    pub patterns: [Pattern; PATTERN_SLOTS],
    pub slot: PatternSlot,
    /// Click / Smooth edge control, `0` = hard clicks, `1` = micro-fades.
    pub smooth: f32,
    /// Glide, `0..=1`: 0 = only Click / Smooth acts; up = gains and sources
    /// crossfade over a growing part of the step, up to 4 steps.
    pub glide: f32,
    /// Depth, `0..=1`: blend from the untouched wall to the full pattern.
    pub depth: f32,
    /// Swing, `0..=0.75`: every odd step starts this fraction of a step late.
    pub swing: f32,
    pub tail: ChopTail,
}

impl ChopParams {
    /// Transparent, with the 0.1.0 behaviour for the 0.2.0 controls (they are
    /// also the legacy values old projects load with).
    pub const NEUTRAL: Self = Self {
        rate: ChopRate::Sixteenth,
        patterns: [[Step::FULL; STEPS]; PATTERN_SLOTS],
        slot: PatternSlot::A,
        smooth: 1.0,
        glide: 0.0,
        depth: 1.0,
        swing: 0.0,
        tail: ChopTail::Cut,
    };

    /// The step at `step` in the active pattern.
    #[inline]
    pub fn step_at(&self, step: usize) -> Step {
        self.patterns
            .get(self.slot.index())
            .and_then(|p| p.get(step % STEPS))
            .copied()
            .unwrap_or_default()
    }

    /// The step mode at `step` in the active pattern.
    #[inline]
    pub fn mode_at(&self, step: usize) -> StepMode {
        self.step_at(step).mode
    }
}

impl Default for ChopParams {
    fn default() -> Self {
        Self {
            smooth: 0.5,
            patterns: crate::presets::DEFAULT_PATTERNS,
            glide: 0.35,
            tail: ChopTail::Ring,
            ..Self::NEUTRAL
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PocketParams {
    /// Active (true) or Bypass. Bypass skips scoop and width only; the
    /// safety limiter always runs.
    pub active: bool,
    /// Centre scoop depth, `0..=1` (0 to -12 dB mid dip).
    pub scoop: f32,
    /// Stereo width, `0..=2` (0 = mono, 1 = unchanged, 2 = extra wide).
    pub width: f32,
    /// How far the sidechain's envelope opens the centre pocket, `0..=1`
    /// (works with Mix Pocket bypassed too).
    pub sidechain: f32,
}

impl PocketParams {
    pub const NEUTRAL: Self = Self {
        active: false,
        scoop: 0.0,
        width: 1.0,
        sidechain: 0.0,
    };
}

impl Default for PocketParams {
    fn default() -> Self {
        Self {
            active: true,
            scoop: 0.3,
            width: 1.2,
            sidechain: 0.5,
        }
    }
}

/// Everything the Wall Engine needs for one block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineParams {
    pub dirt1: DirtParams,
    pub reverb: ReverbParams,
    pub texture: TextureParams,
    pub sculpt: SculptParams,
    pub dirt2: DirtParams,
    pub chop: ChopParams,
    pub pocket: PocketParams,
    /// Master dry/wet (FX Stage 1B), `0..=1`. Applied before the limiter.
    pub master_mix: f32,
    /// Input Gain into Dirt 1 (FX Stage 1B), `-24..=24` dB. The dry signal
    /// (master dry/wet and the FX Drop tap) is taken before this gain.
    pub input_gain_db: f32,
    /// Level of the Drop tap (Drop steps), dB, see [`DROP_TRIM_RANGE_DB`].
    pub drop_trim_db: f32,
}

/// Drop Trim range, dB.
pub const DROP_TRIM_RANGE_DB: (f32, f32) = (-12.0, 24.0);
/// New-instance Drop Trim: the default patch's Dry Synth (and the FX's dry
/// input) is about 6 dB louder than the default wall, so a Drop jumped out.
/// Old projects load with 0 dB.
pub const DEFAULT_DROP_TRIM_DB: f32 = -6.0;

impl Default for EngineParams {
    fn default() -> Self {
        Self {
            dirt1: DirtParams::default(),
            reverb: ReverbParams::default(),
            texture: TextureParams::OFF,
            sculpt: SculptParams::default(),
            dirt2: DirtParams {
                analog_mode: AnalogMode::ShoegazeFuzz,
                drive: 0.2,
                mix: 0.5,
                ..DirtParams::NEUTRAL
            },
            chop: ChopParams::default(),
            pocket: PocketParams::default(),
            master_mix: 1.0,
            input_gain_db: 0.0,
            drop_trim_db: DEFAULT_DROP_TRIM_DB,
        }
    }
}

impl EngineParams {
    /// Every stage transparent (the limiter still runs).
    pub const fn neutral() -> Self {
        Self {
            dirt1: DirtParams::NEUTRAL,
            reverb: ReverbParams::NEUTRAL,
            texture: TextureParams::OFF,
            sculpt: SculptParams::NEUTRAL,
            dirt2: DirtParams::NEUTRAL,
            chop: ChopParams::NEUTRAL,
            pocket: PocketParams::NEUTRAL,
            master_mix: 1.0,
            input_gain_db: 0.0,
            drop_trim_db: 0.0,
        }
    }
}

/// Host transport snapshot for one block.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Transport {
    pub playing: bool,
    pub tempo_bpm: Option<f64>,
    /// Song position in quarter-note beats at the first sample of the block.
    pub pos_beats: Option<f64>,
}

impl Transport {
    pub fn playing_at(tempo_bpm: f64, pos_beats: f64) -> Self {
        Self {
            playing: true,
            tempo_bpm: Some(tempo_bpm),
            pos_beats: Some(pos_beats),
        }
    }

    pub fn stopped(tempo_bpm: Option<f64>) -> Self {
        Self {
            playing: false,
            tempo_bpm,
            pos_beats: None,
        }
    }

    /// The same transport `samples` later. Use it when one host block is
    /// processed in several `process_block` calls: the Chop clock re-locks
    /// to `pos_beats` on every call.
    pub fn advanced_by(&self, samples: usize, sample_rate: f32) -> Self {
        let mut t = *self;
        if let (true, Some(bpm), Some(pos)) = (self.playing, self.tempo_bpm, self.pos_beats) {
            if bpm.is_finite() && bpm > 0.0 && sample_rate > 0.0 {
                t.pos_beats = Some(pos + samples as f64 * bpm / 60.0 / sample_rate as f64);
            }
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_wheel_adds_grain_and_blur_and_nothing_at_rest() {
        let t = TextureParams {
            grain: 0.5,
            blur: 0.1,
            ..TextureParams::OFF
        };
        assert_eq!(t.with_mod_wheel(0.0), t);
        let full = t.with_mod_wheel(1.0);
        assert_eq!((full.grain, full.blur), (1.0, 0.6));
        let half = TextureParams::OFF.with_mod_wheel(0.5);
        assert_eq!((half.grain, half.blur), (0.3, 0.25));
        assert_eq!(half.wow, 0.0);
    }

    #[test]
    fn step_pack_round_trips_and_zero_is_full_wall() {
        assert_eq!(Step::unpack(0), Step::FULL);
        assert_eq!(Step::FULL.pack(), 0);
        for mode in StepMode::ALL {
            for level in [0, 1, 37, 100] {
                for division in 0..8 {
                    for ratchet in 1..=MAX_RATCHET {
                        for chance in [0, 50, 100] {
                            let s = Step {
                                mode,
                                level,
                                division,
                                ratchet,
                                chance,
                            };
                            assert_eq!(Step::unpack(s.pack()), s);
                        }
                    }
                }
            }
        }
        // Every word decodes to an in-range step.
        let mut seed = 0x9E37_79B9_u32;
        for _ in 0..10_000 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let s = Step::unpack(seed);
            assert!(s.level <= 100 && s.chance <= 100 && (1..=4).contains(&s.ratchet));
            assert_eq!(Step::unpack(s.pack()), s);
        }
    }

    /// 0.1.0 2-bit patterns keep their meaning: each old code is a full-level,
    /// always-playing step of the same mode.
    #[test]
    fn old_two_bit_patterns_keep_their_meaning() {
        let old = [0u32, 0x5555_5555, 0xAA00_0000, 0xF0F0_0F0F, 0x1234_5678];
        for bits in old {
            let p = pattern_from_v1(bits);
            for (i, step) in p.iter().enumerate() {
                let code = (bits >> (2 * i)) & 0b11;
                assert_eq!(*step, Step::of(StepMode::from_code(code)));
                assert_eq!(step.pack(), code);
            }
        }
        assert_eq!(pattern_from_v1(1_343_229_968), LEGACY_PATTERNS[1]);
    }

    #[test]
    fn transport_advances_only_when_playing_with_a_position() {
        let t = Transport::playing_at(120.0, 1.0).advanced_by(24_000, 48_000.0);
        assert_eq!(t.pos_beats, Some(2.0));
        let s = Transport::stopped(Some(120.0));
        assert_eq!(s.advanced_by(1_000, 48_000.0), s);
    }

    #[test]
    fn step_mode_cycles_through_all_eight() {
        let mut m = StepMode::FullWall;
        for expected in StepMode::ALL.iter().cycle().skip(1).take(8) {
            m = m.next();
            assert_eq!(m, *expected);
        }
    }
}
