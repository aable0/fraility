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
    /// Locks the tank and mutes new input.
    pub freeze: bool,
}

impl ReverbParams {
    pub const NEUTRAL: Self = Self {
        size: 0.5,
        mix: 0.0,
        tone: 0.5,
        sway: 0.0,
        freeze: false,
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
}

impl ChopRate {
    pub fn steps_per_beat(self) -> f64 {
        match self {
            Self::Eighth => 2.0,
            Self::Sixteenth => 4.0,
            Self::ThirtySecond => 8.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StepMode {
    /// Passes the full processed signal.
    #[default]
    FullWall,
    /// Hard mute.
    DeadSilence,
    /// Loops a micro-slice of the recent wall signal.
    Stutter,
    /// Exposes the raw drop tap, bypassing Dirt 1, Reverb, Sculpt EQ and Dirt 2.
    Drop,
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

pub type Pattern = [StepMode; STEPS];

impl StepMode {
    pub const ALL: [Self; 4] = [Self::FullWall, Self::DeadSilence, Self::Stutter, Self::Drop];

    /// 2-bit code used for packed patterns.
    #[inline]
    pub fn code(self) -> u32 {
        match self {
            Self::FullWall => 0,
            Self::DeadSilence => 1,
            Self::Stutter => 2,
            Self::Drop => 3,
        }
    }

    #[inline]
    pub fn from_code(code: u32) -> Self {
        match code & 0b11 {
            0 => Self::FullWall,
            1 => Self::DeadSilence,
            2 => Self::Stutter,
            _ => Self::Drop,
        }
    }

    /// The next mode in UI cycling order (Full Wall -> Silence -> Stutter -> Drop).
    pub fn next(self) -> Self {
        Self::from_code(self.code() + 1)
    }
}

/// Packs a pattern into 32 bits (2 bits per step, step 0 in the low bits),
/// so it fits in one lock-free atomic.
pub fn pack_pattern(pattern: &Pattern) -> u32 {
    pattern
        .iter()
        .enumerate()
        .fold(0, |acc, (i, m)| acc | (m.code() << (2 * i)))
}

/// Inverse of [`pack_pattern`]. Every `u32` is a valid pattern.
pub fn unpack_pattern(bits: u32) -> Pattern {
    std::array::from_fn(|i| StepMode::from_code(bits >> (2 * i)))
}

/// Factory patterns for slots A–D.
pub const DEFAULT_PATTERNS: [Pattern; PATTERN_SLOTS] = {
    use StepMode::{DeadSilence as S, Drop as D, FullWall as W, Stutter as T};
    [
        // A: the full wall.
        [W; STEPS],
        // B: off-beat gate.
        [W, W, S, W, W, W, S, W, W, W, S, W, W, W, S, S],
        // C: stutter fill on the last beat.
        [W, W, W, W, W, W, W, W, W, W, W, W, T, T, T, T],
        // D: drop / wall alternation.
        [W, W, D, D, W, W, D, D, W, W, D, D, W, S, D, D],
    ]
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChopParams {
    pub rate: ChopRate,
    pub patterns: [Pattern; PATTERN_SLOTS],
    pub slot: PatternSlot,
    /// Click / Smooth edge control, `0` = hard clicks, `1` = micro-fades.
    pub smooth: f32,
}

impl ChopParams {
    pub const NEUTRAL: Self = Self {
        rate: ChopRate::Sixteenth,
        patterns: [[StepMode::FullWall; STEPS]; PATTERN_SLOTS],
        slot: PatternSlot::A,
        smooth: 1.0,
    };

    /// The step mode at `step` in the active pattern.
    #[inline]
    pub fn mode_at(&self, step: usize) -> StepMode {
        self.patterns
            .get(self.slot.index())
            .and_then(|p| p.get(step % STEPS))
            .copied()
            .unwrap_or_default()
    }
}

impl Default for ChopParams {
    fn default() -> Self {
        Self {
            smooth: 0.5,
            patterns: DEFAULT_PATTERNS,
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
}

impl PocketParams {
    pub const NEUTRAL: Self = Self {
        active: false,
        scoop: 0.0,
        width: 1.0,
    };
}

impl Default for PocketParams {
    fn default() -> Self {
        Self {
            active: true,
            scoop: 0.3,
            width: 1.2,
        }
    }
}

/// Everything the Wall Engine needs for one block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineParams {
    pub dirt1: DirtParams,
    pub reverb: ReverbParams,
    pub sculpt: SculptParams,
    pub dirt2: DirtParams,
    pub chop: ChopParams,
    pub pocket: PocketParams,
    /// Master dry/wet (FX Stage 1B), `0..=1`. Applied before the limiter.
    pub master_mix: f32,
    /// Input Gain into Dirt 1 (FX Stage 1B), `-24..=24` dB. The dry signal
    /// (master dry/wet and the FX Drop tap) is taken before this gain.
    pub input_gain_db: f32,
}

impl Default for EngineParams {
    fn default() -> Self {
        Self {
            dirt1: DirtParams::default(),
            reverb: ReverbParams::default(),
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
        }
    }
}

impl EngineParams {
    /// Every stage transparent (the limiter still runs).
    pub const fn neutral() -> Self {
        Self {
            dirt1: DirtParams::NEUTRAL,
            reverb: ReverbParams::NEUTRAL,
            sculpt: SculptParams::NEUTRAL,
            dirt2: DirtParams::NEUTRAL,
            chop: ChopParams::NEUTRAL,
            pocket: PocketParams::NEUTRAL,
            master_mix: 1.0,
            input_gain_db: 0.0,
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
    fn pattern_pack_round_trips() {
        for p in DEFAULT_PATTERNS {
            assert_eq!(unpack_pattern(pack_pattern(&p)), p);
        }
        let mut seed = 0x9E37_79B9_u32;
        for _ in 0..1_000 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            assert_eq!(pack_pattern(&unpack_pattern(seed)), seed);
        }
        assert_eq!(pack_pattern(&[StepMode::FullWall; STEPS]), 0);
        let mut one = [StepMode::FullWall; STEPS];
        one[15] = StepMode::Drop;
        assert_eq!(pack_pattern(&one), 0b11 << 30);
    }

    #[test]
    fn transport_advances_only_when_playing_with_a_position() {
        let t = Transport::playing_at(120.0, 1.0).advanced_by(24_000, 48_000.0);
        assert_eq!(t.pos_beats, Some(2.0));
        let s = Transport::stopped(Some(120.0));
        assert_eq!(s.advanced_by(1_000, 48_000.0), s);
    }

    #[test]
    fn step_mode_cycles_through_all_four() {
        let mut m = StepMode::FullWall;
        for expected in [
            StepMode::DeadSilence,
            StepMode::Stutter,
            StepMode::Drop,
            StepMode::FullWall,
        ] {
            m = m.next();
            assert_eq!(m, expected);
        }
    }
}
