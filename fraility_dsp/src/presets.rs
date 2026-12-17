//! Chop Sequencer pattern presets: plain data, usable by the UI.
//!
//! The motion presets (Breathing, Tide, Pulse, Smear Drift) are meant for a
//! slow rate with some Glide over a held or frozen chord; the chopping ones
//! (Broken Tape, Glitch Fill, Gate, ...) also work at 1/16 with Glide at 0.

use crate::params::{Pattern, Step, StepMode, PATTERN_SLOTS, STEPS};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PatternPreset {
    pub name: &'static str,
    pub steps: Pattern,
}

const fn levels(mode: StepMode, l: [u8; STEPS]) -> Pattern {
    let mut p = [Step::FULL; STEPS];
    let mut i = 0;
    while i < STEPS {
        p[i] = Step::at(mode, l[i]);
        i += 1;
    }
    p
}

const fn with(mut s: Step, division: u8, ratchet: u8, chance: u8) -> Step {
    s.division = division;
    s.ratchet = ratchet;
    s.chance = chance;
    s
}

const W: Step = Step::FULL;
const S: Step = Step::of(StepMode::DeadSilence);
const T: Step = Step::of(StepMode::Stutter);
const D: Step = Step::of(StepMode::Drop);
const U: Step = Step::of(StepMode::Swell);
const R: Step = Step::of(StepMode::Reverse);
const P: Step = Step::of(StepMode::TapeStop);
const M: Step = Step::of(StepMode::Smear);

pub const FULL_WALL: PatternPreset = PatternPreset {
    name: "Full Wall",
    steps: [W; STEPS],
};

/// One slow breath per bar: the level falls to 40 % and rises again.
pub const BREATHING: PatternPreset = PatternPreset {
    name: "Breathing",
    steps: levels(
        StepMode::FullWall,
        [
            100, 96, 85, 70, 55, 45, 40, 45, 55, 70, 85, 96, 100, 100, 100, 100,
        ],
    ),
};

/// Two long waves: a swell, then the wall ebbing away.
pub const TIDE: PatternPreset = PatternPreset {
    name: "Tide",
    steps: {
        let mut p = levels(
            StepMode::FullWall,
            [
                100, 100, 90, 75, 60, 45, 35, 30, 100, 100, 90, 75, 60, 45, 35, 30,
            ],
        );
        p[0] = U;
        p[8] = U;
        p
    },
};

/// A soft pulse: loud on the beat, low in between.
pub const PULSE: PatternPreset = PatternPreset {
    name: "Pulse",
    steps: levels(
        StepMode::FullWall,
        [
            100, 30, 65, 30, 100, 30, 65, 30, 100, 30, 65, 30, 100, 30, 65, 30,
        ],
    ),
};

/// Held grains drifting against the wall.
pub const SMEAR_DRIFT: PatternPreset = PatternPreset {
    name: "Smear Drift",
    steps: [
        W,
        W,
        Step::at(StepMode::Smear, 90),
        M,
        W,
        Step::at(StepMode::FullWall, 70),
        M,
        M,
        W,
        W,
        Step::at(StepMode::Smear, 90),
        M,
        Step::at(StepMode::FullWall, 70),
        M,
        M,
        Step::at(StepMode::Swell, 100),
    ],
};

/// Tape stops and reverses breaking up a bar.
pub const BROKEN_TAPE: PatternPreset = PatternPreset {
    name: "Broken Tape",
    steps: [
        W,
        W,
        W,
        P,
        W,
        W,
        R,
        R,
        W,
        W,
        W,
        P,
        W,
        R,
        with(T, 1, 1, 60),
        P,
    ],
};

/// A plain bar that falls apart on the last beat (some steps by chance).
pub const GLITCH_FILL: PatternPreset = PatternPreset {
    name: "Glitch Fill",
    steps: [
        W,
        W,
        W,
        W,
        W,
        W,
        W,
        with(T, 4, 1, 50),
        W,
        W,
        with(T, 1, 2, 100),
        S,
        with(T, 4, 3, 100),
        with(R, 0, 1, 75),
        D,
        with(T, 6, 4, 100),
    ],
};

/// The 0.1.0 factory B: an off-beat gate.
pub const GATE: PatternPreset = PatternPreset {
    name: "Gate",
    steps: [W, W, S, W, W, W, S, W, W, W, S, W, W, W, S, S],
};

/// The 0.1.0 factory C: a stutter fill on the last beat.
pub const STUTTER_FILL: PatternPreset = PatternPreset {
    name: "Stutter Fill",
    steps: [W, W, W, W, W, W, W, W, W, W, W, W, T, T, T, T],
};

/// The 0.1.0 factory D: drop / wall alternation.
pub const DROP_SWAP: PatternPreset = PatternPreset {
    name: "Drop Swap",
    steps: [W, W, D, D, W, W, D, D, W, W, D, D, W, S, D, D],
};

pub const PATTERN_PRESETS: [PatternPreset; 10] = [
    FULL_WALL,
    BREATHING,
    TIDE,
    PULSE,
    SMEAR_DRIFT,
    BROKEN_TAPE,
    GLITCH_FILL,
    GATE,
    STUTTER_FILL,
    DROP_SWAP,
];

/// The new-instance bank: A Full Wall, B Breathing, C Pulse, D Glitch Fill.
pub const DEFAULT_PATTERNS: [Pattern; PATTERN_SLOTS] = [
    FULL_WALL.steps,
    BREATHING.steps,
    PULSE.steps,
    GLITCH_FILL.steps,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::LEGACY_PATTERNS;

    #[test]
    fn presets_are_named_distinct_and_cover_the_old_factory_bank() {
        for (i, a) in PATTERN_PRESETS.iter().enumerate() {
            for b in &PATTERN_PRESETS[i + 1..] {
                assert_ne!(a.name, b.name);
                assert_ne!(a.steps, b.steps, "{} = {}", a.name, b.name);
            }
        }
        for old in LEGACY_PATTERNS {
            assert!(PATTERN_PRESETS.iter().any(|p| p.steps == old));
        }
    }
}
