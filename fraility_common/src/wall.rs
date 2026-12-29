//! Host parameters for the shared Wall Engine (Stages 2–8), plus the
//! persisted pattern bank and A/B slots. Both plugins nest [`WallParams`].
//!
//! Parameter IDs are permanent: renaming one breaks saved projects and
//! automation. Every stage smooths internally, so these params use no
//! nih-plug smoothing and are read once per block with `.value()`.

use crate::ab::AbStore;
use crate::formatters as fmt;
use crate::patterns::PatternBank;
use fraility_dsp::{
    AnalogMode, ChopParams, ChopRate, ChopTail, DigitalMode, DirtParams, EngineParams, NoiseBed,
    PatternSlot, PocketParams, ReverbParams, SculptParams, TextureParams,
};
use nih_plug::prelude::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalogChoice {
    #[id = "overdrive"]
    #[name = "Overdrive"]
    Overdrive,
    #[id = "fuzz"]
    #[name = "Shoegaze Fuzz"]
    ShoegazeFuzz,
    #[id = "sag"]
    #[name = "Amp Sag"]
    AmpSag,
    // Appended in 0.2.0: never reorder, A/B snapshots store the index.
    #[id = "fold"]
    #[name = "Wavefold"]
    Wavefold,
    #[id = "octave"]
    #[name = "Octave Fuzz"]
    OctaveFuzz,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigitalChoice {
    #[id = "clip"]
    #[name = "Hard Clip"]
    HardClip,
    #[id = "bitcrush"]
    #[name = "Bitcrush"]
    Bitcrush,
    #[id = "srr"]
    #[name = "Sample-Rate Reduction"]
    SampleRateReduction,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateChoice {
    #[id = "8th"]
    #[name = "1/8"]
    Eighth,
    #[id = "16th"]
    #[name = "1/16"]
    Sixteenth,
    #[id = "32nd"]
    #[name = "1/32"]
    ThirtySecond,
    // Appended in 0.2.0: never reorder, A/B snapshots store the index.
    #[id = "4th"]
    #[name = "1/4"]
    Quarter,
    #[id = "half"]
    #[name = "1/2"]
    Half,
    #[id = "bar"]
    #[name = "1 Bar"]
    Bar,
    #[id = "2bars"]
    #[name = "2 Bars"]
    TwoBars,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailChoice {
    #[id = "cut"]
    #[name = "Cut"]
    Cut,
    #[id = "ring"]
    #[name = "Ring"]
    Ring,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum BedChoice {
    #[id = "vinyl"]
    Vinyl,
    #[id = "rain"]
    Rain,
    #[id = "radio"]
    Radio,
    #[id = "air"]
    Air,
    #[id = "tuned"]
    Tuned,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotChoice {
    #[id = "a"]
    A,
    #[id = "b"]
    B,
    #[id = "c"]
    C,
    #[id = "d"]
    D,
}

macro_rules! mirror {
    ($ours:ident <=> $dsp:ident { $($v:ident),+ $(,)? }) => {
        impl From<$ours> for $dsp {
            fn from(x: $ours) -> Self {
                match x { $($ours::$v => $dsp::$v),+ }
            }
        }
        impl From<$dsp> for $ours {
            fn from(x: $dsp) -> Self {
                match x { $($dsp::$v => $ours::$v),+ }
            }
        }
    };
}

mirror!(AnalogChoice <=> AnalogMode { Overdrive, ShoegazeFuzz, AmpSag, Wavefold, OctaveFuzz });
mirror!(DigitalChoice <=> DigitalMode { HardClip, Bitcrush, SampleRateReduction });
mirror!(RateChoice <=> ChopRate { Eighth, Sixteenth, ThirtySecond, Quarter, Half, Bar, TwoBars });
mirror!(TailChoice <=> ChopTail { Cut, Ring });
mirror!(SlotChoice <=> PatternSlot { A, B, C, D });
mirror!(BedChoice <=> NoiseBed { Vinyl, Rain, Radio, Air, Tuned });

/// Grain Size range in ms; the engine takes it as `0..1` on a log scale.
pub const GRAIN_SIZE_MS: (f32, f32) = (20.0, 800.0);

fn grain_size_ms(x: f32) -> f32 {
    let (lo, hi) = GRAIN_SIZE_MS;
    lo * (hi / lo).powf(x)
}

fn grain_size_01(ms: f32) -> f32 {
    let (lo, hi) = GRAIN_SIZE_MS;
    ((ms / lo).ln() / (hi / lo).ln()).clamp(0.0, 1.0)
}

/// Parameter IDs that code outside the `Params` derive needs (Mutate).
pub mod ids {
    pub const D1_ANALOG: &str = "d1_analog";
    pub const RV_FREEZE: &str = "rv_freeze";
    pub const RV_SHIMMER: &str = "rv_shimmer";
    pub const DROP_TRIM: &str = "drop_trim";
    pub const SC_AMOUNT: &str = "sc_amount";
    pub const RV_PLAY_OVER: &str = "rv_play_over";
    pub const RV_FOLLOW: &str = "rv_follow";
    pub const RV_MELT: &str = "rv_melt";
    pub const D1_DRIVE: &str = "d1_drive";
    pub const D1_DIGITAL: &str = "d1_digital";
    pub const D2_ANALOG: &str = "d2_analog";
    pub const D2_DRIVE: &str = "d2_drive";
    pub const D2_DIGITAL: &str = "d2_digital";
    pub const EQ_MID: &str = "eq_mid";
    pub const CH_SLOT: &str = "ch_slot";
    pub const CH_RATE: &str = "ch_rate";
    pub const CH_GLIDE: &str = "ch_glide";
    pub const CH_DEPTH: &str = "ch_depth";
    pub const CH_SWING: &str = "ch_swing";
    pub const CH_TAIL: &str = "ch_tail";
    pub const TX_GRAIN: &str = "tx_grain";
    pub const TX_GSIZE: &str = "tx_gsize";
    pub const TX_GDENS: &str = "tx_gdens";
    pub const TX_GPITCH: &str = "tx_gpitch";
    pub const TX_GREV: &str = "tx_grev";
    pub const TX_GSPREAD: &str = "tx_gspread";
    pub const TX_WOW: &str = "tx_wow";
    pub const TX_AGE: &str = "tx_age";
    pub const TX_BLUR: &str = "tx_blur";
    pub const TX_NOISE: &str = "tx_noise";
    pub const TX_BED: &str = "tx_bed";
    pub const DRIFT_AMT: &str = "drift_amt";
    pub const DRIFT_RATE: &str = "drift_rate";
}

pub fn percent(name: impl Into<String>, default: f32) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min: 0.0, max: 1.0 })
        .with_unit("%")
        .with_value_to_string(formatters::v2s_f32_percentage(0))
        .with_string_to_value(fmt::s2v_percentage())
}

fn hz(name: &str, default: f32, (min, max): (f32, f32)) -> FloatParam {
    FloatParam::new(
        name,
        default,
        FloatRange::Skewed {
            min,
            max,
            factor: FloatRange::skew_factor(-2.0),
        },
    )
    .with_value_to_string(formatters::v2s_f32_hz_then_khz(0))
    .with_string_to_value(fmt::s2v_hz())
}

/// One Dirt slot (Dirt 1 and Dirt 2 share this control set).
#[derive(Params)]
pub struct DirtGroup {
    #[id = "analog"]
    pub analog: EnumParam<AnalogChoice>,
    #[id = "drive"]
    pub drive: FloatParam,
    #[id = "digital"]
    pub digital: EnumParam<DigitalChoice>,
    #[id = "crush"]
    pub crush: FloatParam,
    #[id = "mix"]
    pub mix: FloatParam,
    #[id = "offset"]
    pub stereo_offset: BoolParam,
}

impl DirtGroup {
    pub fn new(label: &str, d: DirtParams) -> Self {
        Self {
            analog: EnumParam::new(format!("{label} Circuit"), d.analog_mode.into()),
            drive: percent(format!("{label} Drive"), d.drive),
            digital: EnumParam::new(format!("{label} Crush Mode"), d.digital_mode.into()),
            crush: percent(format!("{label} Crush"), d.crush),
            mix: percent(format!("{label} Mix"), d.mix),
            stereo_offset: BoolParam::new(format!("{label} Stereo Offset"), d.stereo_offset),
        }
    }

    pub fn to_dsp(&self) -> DirtParams {
        DirtParams {
            analog_mode: self.analog.value().into(),
            drive: self.drive.value(),
            digital_mode: self.digital.value().into(),
            crush: self.crush.value(),
            mix: self.mix.value(),
            stereo_offset: self.stereo_offset.value(),
        }
    }
}

#[derive(Params)]
pub struct WallParams {
    #[nested(id_prefix = "d1", group = "Dirt 1")]
    pub dirt1: DirtGroup,

    #[id = "rv_size"]
    pub reverb_size: FloatParam,
    #[id = "rv_mix"]
    pub reverb_mix: FloatParam,
    #[id = "rv_tone"]
    pub reverb_tone: FloatParam,
    #[id = "rv_sway"]
    pub reverb_sway: FloatParam,
    #[id = "rv_freeze"]
    pub reverb_freeze: BoolParam,
    #[id = "rv_shimmer"]
    pub reverb_shimmer: FloatParam,
    #[id = "rv_play_over"]
    pub reverb_play_over: BoolParam,
    #[id = "rv_follow"]
    pub reverb_follow: BoolParam,
    #[id = "rv_melt"]
    pub reverb_melt: FloatParam,

    #[id = "tx_grain"]
    pub grain: FloatParam,
    #[id = "tx_gsize"]
    pub grain_size: FloatParam,
    #[id = "tx_gdens"]
    pub grain_density: FloatParam,
    #[id = "tx_gpitch"]
    pub grain_pitch: FloatParam,
    #[id = "tx_grev"]
    pub grain_reverse: FloatParam,
    #[id = "tx_gspread"]
    pub grain_spread: FloatParam,
    #[id = "tx_wow"]
    pub wow: FloatParam,
    #[id = "tx_age"]
    pub age: FloatParam,
    #[id = "tx_blur"]
    pub blur: FloatParam,
    #[id = "tx_noise"]
    pub noise: FloatParam,
    #[id = "tx_bed"]
    pub noise_bed: EnumParam<BedChoice>,
    #[id = "drift_amt"]
    pub drift: FloatParam,
    #[id = "drift_rate"]
    pub drift_speed: FloatParam,

    #[id = "eq_lo"]
    pub low_cut: FloatParam,
    #[id = "eq_mid"]
    pub mid_freq: FloatParam,
    #[id = "eq_gain"]
    pub mid_gain: FloatParam,
    #[id = "eq_hi"]
    pub high_cut: FloatParam,

    #[nested(id_prefix = "d2", group = "Dirt 2")]
    pub dirt2: DirtGroup,

    #[id = "ch_rate"]
    pub chop_rate: EnumParam<RateChoice>,
    #[id = "ch_slot"]
    pub chop_slot: EnumParam<SlotChoice>,
    #[id = "ch_smooth"]
    pub chop_smooth: FloatParam,
    #[id = "ch_glide"]
    pub chop_glide: FloatParam,
    #[id = "ch_depth"]
    pub chop_depth: FloatParam,
    #[id = "ch_swing"]
    pub chop_swing: FloatParam,
    #[id = "ch_tail"]
    pub chop_tail: EnumParam<TailChoice>,

    #[id = "mp_active"]
    pub pocket_active: BoolParam,
    #[id = "mp_scoop"]
    pub pocket_scoop: FloatParam,
    #[id = "mp_width"]
    pub pocket_width: FloatParam,

    /// Level of the Drop tap (Drop steps), dB.
    #[id = "drop_trim"]
    pub drop_trim: FloatParam,

    /// The four Chop Sequencer patterns (A–D), one packed word per step.
    /// The 0.1.0 key was `patterns` (see [`crate::migrate`]).

    #[persist = "steps"]
    pub patterns: PatternBank,
    /// A/B State Compare slots.
    #[persist = "ab"]
    pub ab: AbStore,

    /// One-shot request to the audio thread; not saved.
    recatch: AtomicBool,
}

impl Default for WallParams {
    fn default() -> Self {
        let d = EngineParams::default();
        let ReverbParams {
            size,
            mix,
            tone,
            sway,
            freeze,
            shimmer,
            play_over,
            follow,
            melt,
        } = d.reverb;
        let tx = d.texture;
        Self {
            dirt1: DirtGroup::new("Dirt 1", d.dirt1),
            reverb_size: FloatParam::new(
                "Reverb Size",
                size,
                FloatRange::Linear { min: 0.0, max: 1.0 },
            )
            .with_value_to_string(fmt::v2s_reverb_size())
            .with_string_to_value(fmt::s2v_reverb_size()),
            reverb_mix: percent("Reverb Mix", mix),
            reverb_tone: percent("Reverb Tone", tone),
            reverb_sway: percent("Reverb Sway", sway),
            reverb_freeze: BoolParam::new("Reverb Freeze", freeze),
            reverb_shimmer: percent("Reverb Shimmer", shimmer),
            reverb_play_over: BoolParam::new("Reverb Play Over", play_over),
            reverb_follow: BoolParam::new("Reverb Follow", follow),
            reverb_melt: FloatParam::new(
                "Reverb Melt",
                melt,
                FloatRange::Linear { min: 0.0, max: 1.0 },
            )
            .with_value_to_string(fmt::v2s_melt())
            .with_string_to_value(fmt::s2v_melt()),

            grain: percent("Grain", tx.grain),
            grain_size: FloatParam::new(
                "Grain Size",
                grain_size_ms(tx.grain_size),
                FloatRange::Skewed {
                    min: GRAIN_SIZE_MS.0,
                    max: GRAIN_SIZE_MS.1,
                    factor: FloatRange::skew_factor(-1.5),
                },
            )
            .with_value_to_string(fmt::v2s_ms_then_s())
            .with_string_to_value(fmt::s2v_ms_then_s()),
            grain_density: percent("Grain Density", tx.grain_density),
            grain_pitch: percent("Grain Pitch Scatter", tx.grain_pitch),
            grain_reverse: percent("Grain Reverse", tx.grain_reverse),
            grain_spread: percent("Grain Spread", tx.grain_spread),
            wow: percent("Wow / Flutter", tx.wow),
            age: percent("Tape Age", tx.age),
            blur: percent("Blur", tx.blur),
            noise: percent("Noise Bed", tx.noise),
            noise_bed: EnumParam::new("Noise Bed Type", tx.noise_bed.into()),
            drift: percent("Drift", tx.drift),
            drift_speed: percent("Drift Speed", tx.drift_speed),

            low_cut: hz("Low Cut", d.sculpt.low_cut_hz, SculptParams::LOW_CUT_RANGE),
            mid_freq: hz(
                "Mid Freq",
                d.sculpt.mid_freq_hz,
                SculptParams::MID_FREQ_RANGE,
            ),
            mid_gain: {
                let (min, max) = SculptParams::MID_GAIN_RANGE;
                FloatParam::new(
                    "Mid Boost",
                    d.sculpt.mid_gain_db,
                    FloatRange::Linear { min, max },
                )
                .with_unit(" dB")
                .with_value_to_string(formatters::v2s_f32_rounded(1))
                .with_string_to_value(fmt::s2v_number(" dB"))
            },
            high_cut: hz(
                "High Cut",
                d.sculpt.high_cut_hz,
                SculptParams::HIGH_CUT_RANGE,
            ),

            dirt2: DirtGroup::new("Dirt 2", d.dirt2),

            chop_rate: EnumParam::new("Chop Rate", d.chop.rate.into()),
            chop_slot: EnumParam::new("Chop Pattern", d.chop.slot.into()),
            chop_smooth: percent("Click / Smooth", d.chop.smooth),
            chop_glide: percent("Chop Glide", d.chop.glide),
            chop_depth: percent("Chop Depth", d.chop.depth),
            chop_swing: FloatParam::new(
                "Chop Swing",
                d.chop.swing,
                FloatRange::Linear {
                    min: 0.0,
                    max: 0.75,
                },
            )
            .with_unit("%")
            .with_value_to_string(formatters::v2s_f32_percentage(0))
            .with_string_to_value(fmt::s2v_percentage()),
            chop_tail: EnumParam::new("Chop Tail", d.chop.tail.into()),

            pocket_active: BoolParam::new("Mix Pocket", d.pocket.active)
                .with_value_to_string(fmt::v2s_active_bypass())
                .with_string_to_value(fmt::s2v_active_bypass()),
            pocket_scoop: percent("Center Scoop", d.pocket.scoop),
            pocket_width: FloatParam::new(
                "Stereo Width",
                d.pocket.width,
                FloatRange::Linear { min: 0.0, max: 2.0 },
            )
            .with_unit("%")
            .with_value_to_string(formatters::v2s_f32_percentage(0))
            .with_string_to_value(fmt::s2v_percentage()),

            drop_trim: {
                let (min, max) = fraility_dsp::DROP_TRIM_RANGE_DB;
                FloatParam::new("Drop Trim", d.drop_trim_db, FloatRange::Linear { min, max })
                    .with_unit(" dB")
                    .with_step_size(0.1)
                    .with_value_to_string(formatters::v2s_f32_rounded(1))
                    .with_string_to_value(fmt::s2v_number(" dB"))
            },

            patterns: PatternBank::from_patterns(&d.chop.patterns),
            ab: AbStore::default(),
            recatch: AtomicBool::new(false),
        }
    }
}

impl WallParams {
    /// Current values as engine params (stack-only, real-time safe).
    /// `master_mix` is 1 and `input_gain_db` 0; the FX overrides both.
    pub fn engine_params(&self) -> EngineParams {
        EngineParams {
            dirt1: self.dirt1.to_dsp(),
            reverb: ReverbParams {
                size: self.reverb_size.value(),
                mix: self.reverb_mix.value(),
                tone: self.reverb_tone.value(),
                sway: self.reverb_sway.value(),
                freeze: self.reverb_freeze.value(),
                shimmer: self.reverb_shimmer.value(),
                play_over: self.reverb_play_over.value(),
                follow: self.reverb_follow.value(),
                melt: self.reverb_melt.value(),
            },
            texture: TextureParams {
                grain: self.grain.value(),
                grain_size: grain_size_01(self.grain_size.value()),
                grain_density: self.grain_density.value(),
                grain_pitch: self.grain_pitch.value(),
                grain_reverse: self.grain_reverse.value(),
                grain_spread: self.grain_spread.value(),
                wow: self.wow.value(),
                age: self.age.value(),
                blur: self.blur.value(),
                noise: self.noise.value(),
                noise_bed: self.noise_bed.value().into(),
                drift: self.drift.value(),
                drift_speed: self.drift_speed.value(),
            },
            sculpt: SculptParams {
                low_cut_hz: self.low_cut.value(),
                mid_freq_hz: self.mid_freq.value(),
                mid_gain_db: self.mid_gain.value(),
                high_cut_hz: self.high_cut.value(),
            },
            dirt2: self.dirt2.to_dsp(),
            chop: ChopParams {
                rate: self.chop_rate.value().into(),
                patterns: self.patterns.load(),
                slot: self.chop_slot.value().into(),
                smooth: self.chop_smooth.value(),
                glide: self.chop_glide.value(),
                depth: self.chop_depth.value(),
                swing: self.chop_swing.value(),
                tail: self.chop_tail.value().into(),
            },
            pocket: PocketParams {
                active: self.pocket_active.value(),
                scoop: self.pocket_scoop.value(),
                width: self.pocket_width.value(),
                // The FX sets its own `sc_amount`; the synth has no sidechain.
                sidechain: 0.0,
            },
            master_mix: 1.0,
            input_gain_db: 0.0,
            drop_trim_db: self.drop_trim.value(),
        }
    }

    /// Drops a request the audio thread has not taken.
    pub fn cancel_recatch(&self) {
        self.recatch.store(false, Ordering::Release);
    }

    /// Asks the engine to follow the next chord once, even with Follow off
    /// (a Freeze preset was loaded).
    pub fn request_recatch(&self) {
        self.recatch.store(true, Ordering::Release);
    }

    /// The audio thread takes a pending re-catch request.
    pub fn take_recatch(&self) -> bool {
        self.recatch.swap(false, Ordering::Acquire)
    }

    /// The pattern slot currently selected by the `ch_slot` parameter.
    pub fn active_slot(&self) -> PatternSlot {
        self.chop_slot.value().into()
    }
    /// The normalized host value of every wall param for the engine state
    /// `e` (IDs as in `param_map`). Presets and Mutate are written through
    /// this. Not mapped: `master_mix`, `input_gain_db` and
    /// `pocket.sidechain` (plugin params) and the patterns (the bank).
    pub fn targets(&self, e: &EngineParams) -> Vec<(&'static str, f32)> {
        fn dirt(g: &DirtGroup, d: &DirtParams, ids: [&'static str; 6]) -> [(&'static str, f32); 6] {
            let [analog, drive, digital, crush, mix, offset] = ids;
            [
                (analog, g.analog.preview_normalized(d.analog_mode.into())),
                (drive, g.drive.preview_normalized(d.drive)),
                (digital, g.digital.preview_normalized(d.digital_mode.into())),
                (crush, g.crush.preview_normalized(d.crush)),
                (mix, g.mix.preview_normalized(d.mix)),
                (offset, g.stereo_offset.preview_normalized(d.stereo_offset)),
            ]
        }
        let (rv, tx, eq, ch, mp) = (&e.reverb, &e.texture, &e.sculpt, &e.chop, &e.pocket);
        let mut out = Vec::with_capacity(64);
        out.extend(dirt(
            &self.dirt1,
            &e.dirt1,
            [
                "d1_analog",
                "d1_drive",
                "d1_digital",
                "d1_crush",
                "d1_mix",
                "d1_offset",
            ],
        ));
        out.extend(dirt(
            &self.dirt2,
            &e.dirt2,
            [
                "d2_analog",
                "d2_drive",
                "d2_digital",
                "d2_crush",
                "d2_mix",
                "d2_offset",
            ],
        ));
        out.extend([
            ("rv_size", self.reverb_size.preview_normalized(rv.size)),
            ("rv_mix", self.reverb_mix.preview_normalized(rv.mix)),
            ("rv_tone", self.reverb_tone.preview_normalized(rv.tone)),
            ("rv_sway", self.reverb_sway.preview_normalized(rv.sway)),
            (
                "rv_freeze",
                self.reverb_freeze.preview_normalized(rv.freeze),
            ),
            (
                "rv_shimmer",
                self.reverb_shimmer.preview_normalized(rv.shimmer),
            ),
            (
                "rv_play_over",
                self.reverb_play_over.preview_normalized(rv.play_over),
            ),
            (
                "rv_follow",
                self.reverb_follow.preview_normalized(rv.follow),
            ),
            ("rv_melt", self.reverb_melt.preview_normalized(rv.melt)),
            ("tx_grain", self.grain.preview_normalized(tx.grain)),
            (
                "tx_gsize",
                self.grain_size
                    .preview_normalized(grain_size_ms(tx.grain_size)),
            ),
            (
                "tx_gdens",
                self.grain_density.preview_normalized(tx.grain_density),
            ),
            (
                "tx_gpitch",
                self.grain_pitch.preview_normalized(tx.grain_pitch),
            ),
            (
                "tx_grev",
                self.grain_reverse.preview_normalized(tx.grain_reverse),
            ),
            (
                "tx_gspread",
                self.grain_spread.preview_normalized(tx.grain_spread),
            ),
            ("tx_wow", self.wow.preview_normalized(tx.wow)),
            ("tx_age", self.age.preview_normalized(tx.age)),
            ("tx_blur", self.blur.preview_normalized(tx.blur)),
            ("tx_noise", self.noise.preview_normalized(tx.noise)),
            (
                "tx_bed",
                self.noise_bed.preview_normalized(tx.noise_bed.into()),
            ),
            ("drift_amt", self.drift.preview_normalized(tx.drift)),
            (
                "drift_rate",
                self.drift_speed.preview_normalized(tx.drift_speed),
            ),
            ("eq_lo", self.low_cut.preview_normalized(eq.low_cut_hz)),
            ("eq_mid", self.mid_freq.preview_normalized(eq.mid_freq_hz)),
            ("eq_gain", self.mid_gain.preview_normalized(eq.mid_gain_db)),
            ("eq_hi", self.high_cut.preview_normalized(eq.high_cut_hz)),
            ("ch_rate", self.chop_rate.preview_normalized(ch.rate.into())),
            ("ch_slot", self.chop_slot.preview_normalized(ch.slot.into())),
            ("ch_smooth", self.chop_smooth.preview_normalized(ch.smooth)),
            ("ch_glide", self.chop_glide.preview_normalized(ch.glide)),
            ("ch_depth", self.chop_depth.preview_normalized(ch.depth)),
            ("ch_swing", self.chop_swing.preview_normalized(ch.swing)),
            ("ch_tail", self.chop_tail.preview_normalized(ch.tail.into())),
            (
                "mp_active",
                self.pocket_active.preview_normalized(mp.active),
            ),
            ("mp_scoop", self.pocket_scoop.preview_normalized(mp.scoop)),
            ("mp_width", self.pocket_width.preview_normalized(mp.width)),
            (
                "drop_trim",
                self.drop_trim.preview_normalized(e.drop_trim_db),
            ),
        ]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn defaults_map_to_the_engine_defaults() {
        let mut d = EngineParams::default();
        d.pocket.sidechain = 0.0;
        assert_eq!(WallParams::default().engine_params(), d);
    }

    #[test]
    fn param_ids_are_stable() {
        let p = WallParams::default();
        let ids: BTreeSet<String> = p.param_map().into_iter().map(|(id, _, _)| id).collect();
        let expected: BTreeSet<String> = [
            "d1_analog",
            "d1_drive",
            "d1_digital",
            "d1_crush",
            "d1_mix",
            "d1_offset",
            "rv_size",
            "rv_mix",
            "rv_tone",
            "rv_sway",
            "rv_freeze",
            "rv_shimmer",
            "rv_play_over",
            "rv_follow",
            "rv_melt",
            "tx_grain",
            "tx_gsize",
            "tx_gdens",
            "tx_gpitch",
            "tx_grev",
            "tx_gspread",
            "tx_wow",
            "tx_age",
            "tx_blur",
            "tx_noise",
            "tx_bed",
            "drift_amt",
            "drift_rate",
            "eq_lo",
            "eq_mid",
            "eq_gain",
            "eq_hi",
            "d2_analog",
            "d2_drive",
            "d2_digital",
            "d2_crush",
            "d2_mix",
            "d2_offset",
            "ch_rate",
            "ch_slot",
            "ch_smooth",
            "ch_glide",
            "ch_depth",
            "ch_swing",
            "ch_tail",
            "mp_active",
            "mp_scoop",
            "mp_width",
            "drop_trim",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(ids, expected);
        for id in [
            ids::D1_ANALOG,
            ids::D1_DRIVE,
            ids::D1_DIGITAL,
            ids::D2_ANALOG,
            ids::D2_DRIVE,
            ids::D2_DIGITAL,
            ids::EQ_MID,
            ids::CH_SLOT,
            ids::CH_RATE,
            ids::CH_GLIDE,
            ids::CH_DEPTH,
            ids::CH_SWING,
            ids::CH_TAIL,
            ids::RV_FOLLOW,
            ids::RV_MELT,
        ] {
            assert!(ids.contains(id), "{id}");
        }
    }

    /// Every wall param has a target, and the targets of the default engine
    /// state are the params' defaults (so each row maps the right field).
    #[test]
    fn targets_cover_every_param_and_match_the_defaults() {
        let p = WallParams::default();
        let targets = p.targets(&p.engine_params());
        let map: std::collections::BTreeMap<String, ParamPtr> = p
            .param_map()
            .into_iter()
            .map(|(id, ptr, _)| (id, ptr))
            .collect();
        let ids: BTreeSet<&str> = targets.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids.len(), targets.len(), "duplicate target ids");
        assert_eq!(ids, map.keys().map(String::as_str).collect::<BTreeSet<_>>());
        for (id, v) in targets {
            let default = unsafe { map[id].default_normalized_value() };
            assert!((v - default).abs() < 1e-5, "{id}: {v} vs {default}");
        }
    }

    #[test]
    fn a_recatch_request_is_taken_once_and_not_saved() {
        let p = WallParams::default();
        assert!(!p.take_recatch());
        p.request_recatch();
        let keys: BTreeSet<String> = p.serialize_fields().into_keys().collect();
        assert_eq!(keys, ["ab", "steps"].map(String::from).into());
        assert!(p.take_recatch());
        assert!(!p.take_recatch());
    }

    #[test]
    fn follow_reaches_the_engine_and_melt_reads_as_a_time() {
        let p = WallParams {
            reverb_follow: BoolParam::new("Reverb Follow", true),
            reverb_melt: percent("Reverb Melt", 0.25),
            ..Default::default()
        };
        let rv = p.engine_params().reverb;
        assert!(rv.follow);
        assert_eq!(rv.melt, 0.25);

        let p = WallParams::default();
        let text = |n| p.reverb_melt.normalized_value_to_string(n, true);
        assert_eq!(text(0.0), "50 ms");
        assert_eq!(text(0.6), "1.20 s");
        assert_eq!(text(1.0), "10.00 s");
        for typed in ["500 ms", "0.5 s"] {
            let n = p.reverb_melt.string_to_normalized_value(typed).unwrap();
            assert_eq!(text(n), "500 ms", "{typed}");
        }
    }

    #[test]
    fn persisted_fields_round_trip() {
        let p = WallParams::default();
        p.patterns
            .set_mode(PatternSlot::B, 7, fraility_dsp::StepMode::Stutter);
        let fields = p.serialize_fields();
        assert!(fields.contains_key("steps") && fields.contains_key("ab"));
        assert!(!fields.contains_key("patterns"));
        let q = WallParams::default();
        q.deserialize_fields(&fields);
        assert_eq!(q.patterns.load(), p.patterns.load());
    }

    #[test]
    fn display_strings() {
        let p = WallParams::default();
        assert_eq!(
            p.reverb_size.normalized_value_to_string(0.0, true),
            "0.25 s"
        );
        assert_eq!(
            p.reverb_size.normalized_value_to_string(1.0, true),
            "60.0 s"
        );
        let n = p.reverb_size.string_to_normalized_value("60 s").unwrap();
        assert!((n - 1.0).abs() < 1e-4);
        assert_eq!(
            p.pocket_active.normalized_value_to_string(1.0, true),
            "Active"
        );
        assert_eq!(
            p.pocket_active.normalized_value_to_string(0.0, true),
            "Bypass"
        );
        assert_eq!(p.pocket_width.normalized_value_to_string(1.0, true), "200%");
        assert_eq!(
            p.chop_rate.normalized_value_to_string(1.0 / 6.0, true),
            "1/16"
        );
        assert_eq!(p.chop_rate.normalized_value_to_string(1.0, true), "2 Bars");
    }
}
