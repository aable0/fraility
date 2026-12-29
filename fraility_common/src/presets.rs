//! Factory presets: 18 voicings in three groups (Drones, Walls, Glitches).
//!
//! A preset is plain data: the wall state ([`EngineParams`], all four
//! patterns included), the synth source ([`SynthParams`]) and the synth's
//! Drop Source. Loading writes every wall param and the pattern bank; the
//! synth also writes its own params, the FX keeps its Input Gain, Dry/Wet
//! and Sidechain. Follow and Melt are playing controls ([`PLAYING_PARAMS`]):
//! both plugins keep them too. A load is recorded in the editor's undo
//! history like Mutate. The user's own presets ([`crate::user_presets`]) do
//! set Follow and Melt.
//!
//! Freeze presets load with Freeze on over an empty tank: Freeze is armed,
//! so the first chord fills the tank and then locks. A tank that is already
//! frozen catches the next chord (a re-catch).

use crate::ab::ParamStore;
use crate::wall::{ids, WallParams};
use fraility_dsp::follow::{ChordCues, CueSource};
use fraility_dsp::presets::{
    BREATHING, BROKEN_TAPE, DROP_SWAP, FULL_WALL, GATE, GLITCH_FILL, PULSE, SMEAR_DRIFT,
    STUTTER_FILL, TIDE,
};
use fraility_dsp::synth::{DropSource, NoiseMode, OscParams, SynthParams, SynthSource, Waveform};
use fraility_dsp::{
    AnalogMode, BlockInputs, ChopRate, ChopTail, DigitalMode, EngineParams, HeldNotes, NoiseBed,
    Pattern, PatternSlot, Step, StepMode, Transport, WallEngine,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetGroup {
    Drones,
    Walls,
    Glitches,
}

impl PresetGroup {
    pub const ALL: [Self; 3] = [Self::Drones, Self::Walls, Self::Glitches];

    pub fn name(self) -> &'static str {
        match self {
            Self::Drones => "DRONES",
            Self::Walls => "WALLS",
            Self::Glitches => "GLITCHES",
        }
    }
}

/// Everything a preset sets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Voicing {
    pub engine: EngineParams,
    pub synth: SynthParams,
    pub drop: DropSource,
}

#[derive(Debug, Clone, Copy)]
pub struct FactoryPreset {
    pub name: &'static str,
    pub group: PresetGroup,
    /// One line on what it does to the sound (menu tooltip).
    pub note: &'static str,
    pub voicing: fn() -> Voicing,
}

/// Wall params that say how the user is playing, not what the preset sounds
/// like: loading a factory preset leaves them, and so does undoing that
/// load.
pub const PLAYING_PARAMS: [&str; 2] = [ids::RV_FOLLOW, ids::RV_MELT];

/// Writes the preset's wall params (all but [`PLAYING_PARAMS`]) and patterns,
/// plus `extra` (the plugin's own params, already normalized) through `store`.
/// A preset with Freeze on also asks for a re-catch; one without drops a
/// request not yet taken. Returns whether a step changed.
pub fn load_preset(
    preset: &FactoryPreset,
    wall: &WallParams,
    store: &impl ParamStore,
    extra: &[(&'static str, f32)],
) -> bool {
    let v = (preset.voicing)();
    for (id, value) in wall
        .targets(&v.engine)
        .into_iter()
        .filter(|(id, _)| !PLAYING_PARAMS.contains(id))
        .chain(extra.iter().copied())
    {
        store.write_param(id, value);
    }
    let mut moved = false;
    for (slot, pattern) in PatternSlot::ALL.iter().zip(v.engine.chop.patterns) {
        moved |= store.patterns().set_pattern(*slot, &pattern);
    }
    set_recatch(wall, v.engine.reverb.freeze);
    moved
}

/// Call after a preset's params are written: with Freeze on, a tank that is
/// already frozen catches the next chord.
pub(crate) fn set_recatch(wall: &WallParams, freeze: bool) {
    // The host may apply the writes after the audio thread has taken the
    // request (CLAP queues them); the engine keeps it pending until then.
    if freeze {
        wall.request_recatch();
    } else {
        wall.cancel_recatch();
    }
}

// ---------------------------------------------------------------------------
// Building blocks

/// The default wall with a longer, wider room.
fn wall() -> EngineParams {
    let mut e = EngineParams::default();
    e.reverb.size = 0.7;
    e.reverb.mix = 0.55;
    e.reverb.sway = 0.4;
    e
}

/// Freeze on (armed on load: the first chord fills the tank, then locks).
fn frozen() -> EngineParams {
    let mut e = wall();
    e.reverb.freeze = true;
    e.reverb.mix = 0.8;
    e
}

/// Slot A plays `main`; B–D hold a plain wall, Breathing and Glitch Fill to
/// switch to.
fn bank(e: &mut EngineParams, main: Pattern) {
    e.chop.patterns = [main, FULL_WALL.steps, BREATHING.steps, GLITCH_FILL.steps];
    e.chop.slot = PatternSlot::A;
}

/// Slow motion: a glide, and the gate ringing through the reverb.
fn motion(e: &mut EngineParams, main: Pattern, rate: ChopRate, glide: f32) {
    bank(e, main);
    e.chop.rate = rate;
    e.chop.glide = glide;
    e.chop.tail = ChopTail::Ring;
}

/// Hard chopping: no glide, gate at the output.
fn chop(e: &mut EngineParams, main: Pattern, rate: ChopRate, smooth: f32) {
    bank(e, main);
    e.chop.rate = rate;
    e.chop.glide = 0.0;
    e.chop.smooth = smooth;
    e.chop.tail = ChopTail::Cut;
}

/// A soft pad: slow attack, long release.
fn pad(level: f32) -> SynthParams {
    SynthParams {
        attack_ms: 250.0,
        release_ms: 3_000.0,
        sustain: 0.9,
        osc_level: level,
        ..SynthParams::default()
    }
}

fn synth(level: f32) -> SynthParams {
    SynthParams {
        osc_level: level,
        ..SynthParams::default()
    }
}

fn v(engine: EngineParams, synth: SynthParams) -> Voicing {
    Voicing {
        engine,
        synth,
        drop: DropSource::DrySynth,
    }
}

const fn osc(waveform: Waveform, octave: i32) -> OscParams {
    OscParams { waveform, octave }
}

const fn st(mode: StepMode, level: u8, division: u8, ratchet: u8, chance: u8) -> Step {
    Step {
        mode,
        level,
        division,
        ratchet,
        chance,
    }
}

// ---------------------------------------------------------------------------
// Drones: a frozen or long chord moved slowly (after demo 09)

fn porch_light() -> Voicing {
    let mut e = frozen();
    motion(&mut e, BREATHING.steps, ChopRate::Quarter, 0.6);
    e.texture.grain = 0.4;
    e.texture.drift = 0.5;
    v(e, pad(0.66))
}

fn low_tide() -> Voicing {
    let mut e = frozen();
    motion(&mut e, TIDE.steps, ChopRate::Half, 0.8);
    e.texture.blur = 0.35;
    e.texture.noise = 0.45;
    e.texture.noise_bed = NoiseBed::Air;
    e.texture.drift = 0.3;
    let mut s = pad(0.63);
    s.osc2 = osc(Waveform::Triangle, -1);
    v(e, s)
}

/// Demo 03's glitter as a spice under the sustained chord.
fn glitter() -> Voicing {
    let mut e = frozen();
    motion(&mut e, BREATHING.steps, ChopRate::Half, 0.7);
    e.texture.grain = 0.45;
    e.texture.grain_size = 0.12;
    e.texture.grain_density = 0.15;
    e.texture.grain_pitch = 0.5;
    e.texture.grain_spread = 1.0;
    e.texture.grain_reverse = 0.1;
    e.reverb.shimmer = 0.25;
    e.texture.drift = 0.4;
    let mut s = pad(0.46);
    s.osc1 = osc(Waveform::Triangle, 0);
    s.osc2 = osc(Waveform::Saw, 1);
    s.osc_mix = 0.25;
    v(e, s)
}

fn tape_memory() -> Voicing {
    let mut e = frozen();
    let mut breath = BREATHING.steps;
    breath[15] = Step::at(StepMode::TapeStop, 100);
    motion(&mut e, breath, ChopRate::Half, 0.7);
    e.texture.wow = 0.35;
    e.texture.age = 0.55;
    e.texture.noise = 0.35;
    e.texture.noise_bed = NoiseBed::Vinyl;
    e.texture.grain = 0.25;
    e.reverb.tone = 0.35;
    v(e, pad(0.44))
}

fn fog_choir() -> Voicing {
    let mut e = frozen();
    motion(&mut e, TIDE.steps, ChopRate::Bar, 0.9);
    e.chop.depth = 0.7;
    e.texture.grain = 0.55;
    e.texture.grain_size = 0.9;
    e.texture.grain_density = 1.0;
    e.texture.grain_reverse = 0.85;
    e.texture.grain_pitch = 0.2;
    e.texture.blur = 0.4;
    e.texture.drift = 0.6;
    let mut s = pad(1.0);
    s.osc1 = osc(Waveform::Triangle, 0);
    s.osc2 = osc(Waveform::Sine, 1);
    s.osc_mix = 0.4;
    s.unison_detune_cents = 10.0;
    v(e, s)
}

fn shimmer_rise() -> Voicing {
    let mut e = frozen();
    motion(&mut e, SMEAR_DRIFT.steps, ChopRate::Quarter, 0.6);
    e.reverb.shimmer = 0.6;
    e.reverb.tone = 0.6;
    e.texture.drift = 0.5;
    e.texture.drift_speed = 0.3;
    e.dirt2.drive = 0.1;
    let mut s = pad(0.37);
    s.osc2 = osc(Waveform::Sine, 0);
    v(e, s)
}

// ---------------------------------------------------------------------------
// Walls: played, distorted, gently moving

fn shoegaze_wall() -> Voicing {
    let mut e = wall();
    motion(&mut e, PULSE.steps, ChopRate::Eighth, 0.4);
    e.chop.depth = 0.35;
    e.dirt1.drive = 0.4;
    e.dirt2.drive = 0.3;
    e.dirt1.stereo_offset = true;
    let mut s = synth(0.71);
    s.unison_voices = 7;
    s.unison_detune_cents = 24.0;
    v(e, s)
}

fn octave_sky() -> Voicing {
    let mut e = wall();
    motion(&mut e, BREATHING.steps, ChopRate::Quarter, 0.5);
    e.chop.depth = 0.5;
    e.dirt1.analog_mode = AnalogMode::OctaveFuzz;
    e.dirt1.drive = 0.5;
    e.reverb.size = 0.85;
    e.reverb.shimmer = 0.25;
    e.sculpt.mid_gain_db = 4.0;
    e.sculpt.mid_freq_hz = 1_800.0;
    v(e, synth(0.66))
}

fn wavefold_static() -> Voicing {
    let mut e = wall();
    bank(&mut e, FULL_WALL.steps);
    e.dirt1.analog_mode = AnalogMode::Wavefold;
    e.dirt1.drive = 0.6;
    e.dirt2.analog_mode = AnalogMode::Overdrive;
    e.dirt2.digital_mode = DigitalMode::Bitcrush;
    e.dirt2.crush = 0.35;
    e.texture.noise = 0.45;
    e.texture.noise_bed = NoiseBed::Radio;
    e.texture.age = 0.3;
    e.reverb.size = 0.55;
    e.reverb.mix = 0.45;
    let mut s = synth(0.8);
    s.osc1 = osc(Waveform::Square, 0);
    s.cross_mod = 0.25;
    v(e, s)
}

fn sag_bloom() -> Voicing {
    let mut e = wall();
    motion(&mut e, PULSE.steps, ChopRate::Quarter, 0.5);
    e.chop.depth = 0.6;
    e.dirt1.analog_mode = AnalogMode::AmpSag;
    e.dirt1.drive = 0.7;
    e.dirt1.stereo_offset = true;
    e.sculpt.mid_freq_hz = 700.0;
    e.sculpt.mid_gain_db = 6.0;
    e.reverb.size = 0.9;
    e.reverb.mix = 0.6;
    e.texture.blur = 0.3;
    v(e, synth(0.8))
}

fn sun_bleached() -> Voicing {
    let mut e = wall();
    motion(&mut e, BREATHING.steps, ChopRate::Bar, 0.6);
    e.chop.depth = 0.5;
    e.dirt1.drive = 0.4;
    e.reverb.tone = 0.3;
    e.texture.age = 0.6;
    e.texture.wow = 0.2;
    e.texture.noise = 0.4;
    e.texture.noise_bed = NoiseBed::Vinyl;
    e.sculpt.high_cut_hz = 6_000.0;
    let mut s = synth(0.81);
    s.osc2 = osc(Waveform::Triangle, -1);
    v(e, s)
}

fn rain_wall() -> Voicing {
    let mut e = wall();
    motion(&mut e, TIDE.steps, ChopRate::Quarter, 0.6);
    e.chop.depth = 0.35;
    e.dirt1.analog_mode = AnalogMode::ShoegazeFuzz;
    e.dirt1.drive = 0.5;
    e.texture.noise = 0.8;
    e.texture.noise_bed = NoiseBed::Rain;
    e.texture.blur = 0.6;
    e.reverb.size = 0.65;
    e.reverb.tone = 0.25;
    e.sculpt.mid_freq_hz = 500.0;
    e.sculpt.mid_gain_db = 6.0;
    // A low, dark wall under bright rain.
    let mut s = synth(1.0);
    s.osc1 = osc(Waveform::Saw, -1);
    s.osc2 = osc(Waveform::Triangle, -1);
    v(e, s)
}

// ---------------------------------------------------------------------------
// Glitches: the sequencer cuts, repeats and drops

fn broken_tape() -> Voicing {
    let mut e = wall();
    bank(&mut e, BROKEN_TAPE.steps);
    e.chop.rate = ChopRate::Eighth;
    e.chop.glide = 0.2;
    e.texture.wow = 0.4;
    e.texture.age = 0.5;
    e.texture.noise = 0.5;
    v(e, synth(0.68))
}

fn glitch_fill() -> Voicing {
    let mut e = wall();
    chop(&mut e, GLITCH_FILL.steps, ChopRate::Sixteenth, 0.3);
    e.dirt2.digital_mode = DigitalMode::SampleRateReduction;
    e.dirt2.crush = 0.3;
    e.dirt1.drive = 0.45;
    v(e, synth(0.76))
}

fn stutter_gate() -> Voicing {
    let mut e = wall();
    let mut p = GATE.steps;
    p[12..16].copy_from_slice(&STUTTER_FILL.steps[12..16]);
    chop(&mut e, p, ChopRate::Sixteenth, 0.2);
    e.reverb.mix = 0.4;
    e.dirt1.drive = 0.5;
    let mut s = synth(0.77);
    s.attack_ms = 5.0;
    s.osc1 = osc(Waveform::Square, 0);
    s.osc2 = osc(Waveform::Saw, 0);
    v(e, s)
}

fn drop_swap() -> Voicing {
    let mut e = wall();
    chop(&mut e, DROP_SWAP.steps, ChopRate::Eighth, 0.4);
    e.dirt1.drive = 0.6;
    e.dirt2.drive = 0.4;
    e.drop_trim_db = -4.0;
    let mut s = synth(0.8);
    s.noise_level = 0.2;
    s.noise_mode = NoiseMode::StaticCrackle;
    v(e, s)
}

fn smear_drift() -> Voicing {
    let mut e = wall();
    motion(&mut e, SMEAR_DRIFT.steps, ChopRate::Eighth, 0.3);
    e.texture.grain = 0.3;
    e.texture.drift = 0.4;
    v(e, synth(0.69))
}

fn ratchet_room() -> Voicing {
    use StepMode::{FullWall as W, Reverse as R, Stutter as T};
    let mut e = wall();
    let w = Step::of(W);
    let p = [
        w,
        w,
        st(T, 100, 4, 3, 60),
        w,
        w,
        st(R, 100, 0, 1, 70),
        w,
        st(T, 80, 1, 2, 100),
        w,
        w,
        st(T, 100, 5, 4, 50),
        w,
        st(R, 100, 0, 1, 100),
        w,
        st(T, 100, 0, 3, 80),
        st(StepMode::TapeStop, 100, 0, 1, 60),
    ];
    chop(&mut e, p, ChopRate::Eighth, 0.4);
    // A small, dry room: the repeats stay sharp.
    e.reverb.size = 0.3;
    e.reverb.mix = 0.45;
    e.dirt2.digital_mode = DigitalMode::Bitcrush;
    e.dirt2.crush = 0.25;
    v(e, synth(0.67))
}

pub const FACTORY: [FactoryPreset; 18] = [
    FactoryPreset {
        name: "Porch Light",
        group: PresetGroup::Drones,
        note: "Frozen chord breathing at 1/4, a light grain cloud, slow drift",
        voicing: porch_light,
    },
    FactoryPreset {
        name: "Low Tide",
        group: PresetGroup::Drones,
        note: "Frozen chord in two long waves, blurred, over a bed of air",
        voicing: low_tide,
    },
    FactoryPreset {
        name: "Glitter Under Glass",
        group: PresetGroup::Drones,
        note: "Frozen chord with sparse octave-up grain glitter and shimmer",
        voicing: glitter,
    },
    FactoryPreset {
        name: "Tape Memory",
        group: PresetGroup::Drones,
        note: "Frozen chord on worn tape: wow, dull top, crackle, a tape stop",
        voicing: tape_memory,
    },
    FactoryPreset {
        name: "Fog Choir",
        group: PresetGroup::Drones,
        note: "Soft frozen chord turned to reversed, blurred fog",
        voicing: fog_choir,
    },
    FactoryPreset {
        name: "Shimmer Rise",
        group: PresetGroup::Drones,
        note: "Frozen chord blooming an octave up, smeared in slow steps",
        voicing: shimmer_rise,
    },
    FactoryPreset {
        name: "Shoegaze Wall",
        group: PresetGroup::Walls,
        note: "Wide fuzzed wall with a gentle pulse; play it",
        voicing: shoegaze_wall,
    },
    FactoryPreset {
        name: "Octave Sky",
        group: PresetGroup::Walls,
        note: "Octave Fuzz into a big bright room, breathing slowly",
        voicing: octave_sky,
    },
    FactoryPreset {
        name: "Wavefold Static",
        group: PresetGroup::Walls,
        note: "Folded square, bitcrushed, with radio static under it",
        voicing: wavefold_static,
    },
    FactoryPreset {
        name: "Sag Bloom",
        group: PresetGroup::Walls,
        note: "Amp Sag pumping into a long hall, softly pulsing",
        voicing: sag_bloom,
    },
    FactoryPreset {
        name: "Sun Bleached",
        group: PresetGroup::Walls,
        note: "Dark, aged and warbling, like a faded cassette",
        voicing: sun_bleached,
    },
    FactoryPreset {
        name: "Rain Wall",
        group: PresetGroup::Walls,
        note: "Fuzz wall washed in blur and rain, rising and ebbing",
        voicing: rain_wall,
    },
    FactoryPreset {
        name: "Broken Tape",
        group: PresetGroup::Glitches,
        note: "Tape stops and reverses break up the bar on worn tape",
        voicing: broken_tape,
    },
    FactoryPreset {
        name: "Glitch Fill",
        group: PresetGroup::Glitches,
        note: "A plain bar that falls apart into crushed stutters",
        voicing: glitch_fill,
    },
    FactoryPreset {
        name: "Stutter Gate",
        group: PresetGroup::Glitches,
        note: "Hard off-beat gate at 1/16 with a stutter fill",
        voicing: stutter_gate,
    },
    FactoryPreset {
        name: "Drop Swap",
        group: PresetGroup::Glitches,
        note: "The wall swaps with the clean, crackling synth every other beat",
        voicing: drop_swap,
    },
    FactoryPreset {
        name: "Smear Drift",
        group: PresetGroup::Glitches,
        note: "Grabs of the wall held as grains, drifting at 1/8",
        voicing: smear_drift,
    },
    FactoryPreset {
        name: "Ratchet Room",
        group: PresetGroup::Glitches,
        note: "Ratcheted stutters and reverses by chance, in a small room",
        voicing: ratchet_room,
    },
];

// ---------------------------------------------------------------------------
// Offline rendering (tests and the preset example; allocates)

/// Tempo of the offline renders.
pub const RENDER_BPM: f64 = 100.0;
/// A minor add9, as in the demos.
pub const RENDER_CHORD: [u8; 5] = [45, 57, 60, 64, 71];

/// Renders a fresh synth instance with `v`: the chord held from 0 to
/// `chord_s` seconds, `seconds` in total, transport playing from bar 1.
pub fn render(v: &Voicing, seconds: f32, chord_s: f32, sample_rate: f32) -> (Vec<f32>, Vec<f32>) {
    const BLOCK: usize = 256;
    let mut synth = SynthSource::new();
    synth.initialize(sample_rate, BLOCK);
    synth.set_params(&v.synth);
    let mut engine = WallEngine::new();
    engine.initialize(sample_rate, BLOCK);
    let n = (seconds * sample_rate) as usize;
    let off = (chord_s * sample_rate) as usize;
    let (mut out_l, mut out_r) = (vec![0.0; n], vec![0.0; n]);
    RENDER_CHORD.iter().for_each(|k| synth.note_on(*k, 0.8));
    let mut pos = 0;
    while pos < n {
        let mut len = BLOCK.min(n - pos);
        if pos < off {
            len = len.min(off - pos);
        } else if pos == off {
            RENDER_CHORD.iter().for_each(|k| synth.note_off(*k));
        }
        synth.render(0, len);
        let (l, r) = (&mut out_l[pos..pos + len], &mut out_r[pos..pos + len]);
        synth.mix_into(l, r);
        let inputs = BlockInputs {
            drop_tap: Some(synth.drop_tap(v.drop, len)),
            notes: HeldNotes::from_notes(synth.sounding_notes(), v.synth.osc1.octave),
            sub: Some(synth.sub_bus(len)),
            sidechain: None,
            cues: CueSource::Notes(ChordCues::NONE),
            recatch: false,
        };
        let beats = pos as f64 * RENDER_BPM / 60.0 / f64::from(sample_rate);
        engine.process_block_with(
            l,
            r,
            &inputs,
            &v.engine,
            &Transport::playing_at(RENDER_BPM, beats),
        );
        pos += len;
    }
    (out_l, out_r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ab::tests::FakeStore;

    fn preset(name: &str) -> &'static FactoryPreset {
        FACTORY.iter().find(|p| p.name == name).expect("preset")
    }

    #[test]
    fn loading_a_freeze_preset_requests_a_recatch() {
        let wall = WallParams::default();
        let store = FakeStore::default();
        load_preset(preset("Stutter Gate"), &wall, &store, &[]);
        assert!(!wall.take_recatch(), "Freeze is off in this preset");
        load_preset(preset("Porch Light"), &wall, &store, &[]);
        assert!(wall.take_recatch());
        // A request nobody took does not survive a preset without Freeze.
        load_preset(preset("Porch Light"), &wall, &store, &[]);
        load_preset(preset("Stutter Gate"), &wall, &store, &[]);
        assert!(!wall.take_recatch());
    }

    /// Follow is a playing mode: a preset leaves it, and Melt, alone.
    #[test]
    fn loading_a_preset_leaves_follow_and_melt() {
        let wall = WallParams::default();
        for p in &FACTORY {
            let store = FakeStore::default();
            load_preset(p, &wall, &store, &[]);
            let writes = store.writes.borrow();
            assert!(writes.iter().any(|id| id == "rv_freeze"));
            assert!(
                !writes.iter().any(|id| id == "rv_follow" || id == "rv_melt"),
                "{}",
                p.name
            );
        }
    }
}
