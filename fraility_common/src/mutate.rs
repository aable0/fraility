//! Mutate: constrained, musical randomization (SPEC §4).
//!
//! [`mutate`] is a pure function of the current state and a seed:
//! - each Dirt slot may change its analog and digital mode, and its drive
//!   moves a little
//! - the Sculpt EQ mid frequency moves up to an octave
//! - 2–4 steps of the active pattern flip into Stutter, Drop or Dead Silence
//!   (only the mode changes: level, division, ratchet and chance stay)
//!
//! Nothing else changes. [`apply_mutation`] writes the result to the live
//! parameters through a [`ParamStore`] (GUI thread only).

use crate::ab::ParamStore;
use crate::wall::{ids, AnalogChoice, DigitalChoice, WallParams};
use fraility_dsp::{AnalogMode, DigitalMode, DirtParams, Pattern, SculptParams, StepMode, STEPS};
use nih_plug::prelude::Param;

/// Probability that a Dirt slot changes its analog circuit.
pub const ANALOG_FLIP_P: f32 = 0.35;
/// Probability that a Dirt slot changes its digital algorithm.
pub const DIGITAL_FLIP_P: f32 = 0.25;
/// Drive nudge size range (sign is random).
pub const DRIVE_NUDGE: (f32, f32) = (0.05, 0.2);
/// Drive never mutates outside this range.
pub const DRIVE_BOUNDS: (f32, f32) = (0.0, 0.9);
/// Mid frequency moves at most this many octaves either way.
pub const MID_MAX_OCTAVES: f32 = 1.0;
/// Number of steps flipped per mutation.
pub const STEP_FLIPS: (usize, usize) = (2, 4);
/// Mutate never adds Dead Silence beyond this many steps per pattern.
pub const MAX_SILENT_STEPS: usize = 8;

/// The part of the state that Mutate is allowed to touch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MutateState {
    pub dirt: [DirtParams; 2],
    pub mid_freq_hz: f32,
    /// The active Chop Sequencer pattern.
    pub pattern: Pattern,
}

struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        // Scramble so neighbouring seeds diverge immediately.
        let mut s = Self(seed.wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995);
        if s.0 == 0 {
            s.0 = 1;
        }
        s.next();
        s
    }

    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform in `0..1`.
    fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 / (1u32 << 24) as f32
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() as usize) % n.max(1)
    }

    fn sign(&mut self) -> f32 {
        if self.next() & 1 == 0 {
            1.0
        } else {
            -1.0
        }
    }
}

const ANALOG: [AnalogMode; 3] = [
    AnalogMode::Overdrive,
    AnalogMode::ShoegazeFuzz,
    AnalogMode::AmpSag,
];
const DIGITAL: [DigitalMode; 3] = [
    DigitalMode::HardClip,
    DigitalMode::Bitcrush,
    DigitalMode::SampleRateReduction,
];

/// Picks one of `all` other than `current`.
fn other<T: Copy + PartialEq>(all: &[T; 3], current: T, rng: &mut Rng) -> T {
    let mut candidates = [current; 2];
    let mut n = 0;
    for &x in all {
        if x != current {
            if let Some(c) = candidates.get_mut(n) {
                *c = x;
                n += 1;
            }
        }
    }
    candidates.get(rng.below(n)).copied().unwrap_or(current)
}

pub fn mutate(state: &MutateState, seed: u32) -> MutateState {
    let mut rng = Rng::new(seed);
    let mut out = *state;

    for d in out.dirt.iter_mut() {
        if rng.unit() < ANALOG_FLIP_P {
            d.analog_mode = other(&ANALOG, d.analog_mode, &mut rng);
        }
        if rng.unit() < DIGITAL_FLIP_P {
            d.digital_mode = other(&DIGITAL, d.digital_mode, &mut rng);
        }
        let (lo, hi) = DRIVE_NUDGE;
        let nudge = rng.sign() * (lo + (hi - lo) * rng.unit());
        let (min, max) = DRIVE_BOUNDS;
        let drive = if d.drive.is_finite() { d.drive } else { 0.3 };
        d.drive = (drive + nudge).clamp(min, max);
    }

    let (min, max) = SculptParams::MID_FREQ_RANGE;
    let mid = if state.mid_freq_hz.is_finite() {
        state.mid_freq_hz.clamp(min, max)
    } else {
        1_000.0
    };
    let octaves = (rng.unit() * 2.0 - 1.0) * MID_MAX_OCTAVES;
    out.mid_freq_hz = (mid * octaves.exp2()).clamp(min, max);

    // Choose 2–4 distinct steps (partial Fisher–Yates).
    let (fmin, fmax) = STEP_FLIPS;
    let flips = fmin + rng.below(fmax - fmin + 1);
    let mut order: [usize; STEPS] = std::array::from_fn(|i| i);
    for i in 0..flips.min(STEPS) {
        let j = i + rng.below(STEPS - i);
        order.swap(i, j);
    }
    for &step in order.iter().take(flips) {
        let Some(current) = out.pattern.get(step).map(|s| s.mode) else {
            continue;
        };
        let silent = out
            .pattern
            .iter()
            .filter(|s| s.mode == StepMode::DeadSilence)
            .count();
        let allow_silence = silent < MAX_SILENT_STEPS;
        let mut choices = [StepMode::FullWall; 3];
        let mut n = 0;
        for m in [StepMode::Stutter, StepMode::Drop, StepMode::DeadSilence] {
            if m != current && (m != StepMode::DeadSilence || allow_silence) {
                if let Some(c) = choices.get_mut(n) {
                    *c = m;
                    n += 1;
                }
            }
        }
        if n == 0 {
            continue;
        }
        if let (Some(slot), Some(&mode)) = (out.pattern.get_mut(step), choices.get(rng.below(n))) {
            slot.mode = mode;
        }
    }
    out
}

/// Reads the live state, mutates it, and writes the result back: params
/// through `store`, the active pattern straight into the pattern bank.
pub fn apply_mutation(wall: &WallParams, store: &impl ParamStore, seed: u32) {
    let slot = wall.active_slot();
    let state = MutateState {
        dirt: [wall.dirt1.to_dsp(), wall.dirt2.to_dsp()],
        mid_freq_hz: wall.mid_freq.value(),
        pattern: store.patterns().pattern(slot),
    };
    let out = mutate(&state, seed);

    let dirt_ids = [
        (ids::D1_ANALOG, ids::D1_DIGITAL, ids::D1_DRIVE, &wall.dirt1),
        (ids::D2_ANALOG, ids::D2_DIGITAL, ids::D2_DRIVE, &wall.dirt2),
    ];
    for ((analog, digital, drive, group), d) in dirt_ids.into_iter().zip(out.dirt) {
        store.write_param(
            analog,
            group
                .analog
                .preview_normalized(AnalogChoice::from(d.analog_mode)),
        );
        store.write_param(
            digital,
            group
                .digital
                .preview_normalized(DigitalChoice::from(d.digital_mode)),
        );
        store.write_param(drive, group.drive.preview_normalized(d.drive));
    }
    store.write_param(
        ids::EQ_MID,
        wall.mid_freq.preview_normalized(out.mid_freq_hz),
    );
    store.patterns().set_pattern(slot, &out.pattern);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ab::tests::FakeStore;
    use fraility_dsp::{EngineParams, LEGACY_PATTERNS as DEFAULT_PATTERNS};
    use nih_plug::prelude::Params;

    fn states() -> Vec<MutateState> {
        let d = EngineParams::default();
        let mut busy = DEFAULT_PATTERNS[3];
        for s in busy.iter_mut().take(9) {
            s.mode = StepMode::DeadSilence;
        }
        let edge = DirtParams {
            drive: 1.0,
            crush: 0.7,
            mix: 0.4,
            stereo_offset: true,
            ..d.dirt1
        };
        vec![
            MutateState {
                dirt: [d.dirt1, d.dirt2],
                mid_freq_hz: d.sculpt.mid_freq_hz,
                pattern: DEFAULT_PATTERNS[0],
            },
            MutateState {
                dirt: [
                    edge,
                    DirtParams {
                        drive: 0.0,
                        ..d.dirt2
                    },
                ],
                mid_freq_hz: 250.0,
                pattern: busy,
            },
            MutateState {
                dirt: [d.dirt2, edge],
                mid_freq_hz: 5_000.0,
                pattern: DEFAULT_PATTERNS[1],
            },
        ]
    }

    #[test]
    fn mutate_stays_within_its_guardrails() {
        let mut flip_counts = [0usize; 5];
        let mut analog_changes = 0;
        for state in states() {
            for seed in 0..10_000u32 {
                let out = mutate(&state, seed);

                // 2–4 steps changed, each into a different non-Full-Wall mode.
                let changed: Vec<usize> = (0..STEPS)
                    .filter(|&i| out.pattern[i] != state.pattern[i])
                    .collect();
                assert!((2..=4).contains(&changed.len()), "seed {seed}: {changed:?}");
                flip_counts[changed.len()] += 1;
                for &i in &changed {
                    assert_ne!(out.pattern[i].mode, StepMode::FullWall);
                    let (a, b) = (state.pattern[i], out.pattern[i]);
                    assert_eq!(
                        (a.level, a.division, a.ratchet, a.chance),
                        (b.level, b.division, b.ratchet, b.chance)
                    );
                }
                let silent =
                    |p: &Pattern| p.iter().filter(|m| m.mode == StepMode::DeadSilence).count();
                assert!(silent(&out.pattern) <= silent(&state.pattern).max(MAX_SILENT_STEPS));

                for (a, b) in state.dirt.iter().zip(out.dirt.iter()) {
                    // Drive: in bounds, nudged by at most 0.2.
                    assert!((DRIVE_BOUNDS.0..=DRIVE_BOUNDS.1).contains(&b.drive));
                    assert!((b.drive - a.drive).abs() <= DRIVE_NUDGE.1 + 1e-6);
                    // Everything except modes and drive is untouched.
                    assert_eq!(
                        (a.crush, a.mix, a.stereo_offset),
                        (b.crush, b.mix, b.stereo_offset)
                    );
                    analog_changes += usize::from(a.analog_mode != b.analog_mode);
                }

                let (min, max) = SculptParams::MID_FREQ_RANGE;
                assert!((min..=max).contains(&out.mid_freq_hz));
                let moved = (out.mid_freq_hz / state.mid_freq_hz).log2().abs();
                assert!(moved <= MID_MAX_OCTAVES + 1e-4, "{moved}");
            }
        }
        // Every flip count happens, and modes change at roughly the set rate.
        assert!(
            flip_counts[2..].iter().all(|c| *c > 1_000),
            "{flip_counts:?}"
        );
        let rate = analog_changes as f32 / 60_000.0;
        assert!((rate - ANALOG_FLIP_P).abs() < 0.03, "{rate}");
    }

    #[test]
    fn mutate_is_deterministic_per_seed() {
        let s = states()[0];
        assert_eq!(mutate(&s, 42), mutate(&s, 42));
        assert!((0..20).any(|seed| mutate(&s, seed) != mutate(&s, 42)));
    }

    #[test]
    fn apply_writes_only_mutate_params_and_the_active_pattern() {
        let wall = WallParams::default();
        let store = FakeStore::default();
        for (id, ptr, _) in wall.param_map() {
            store.set(&id, unsafe { ptr.unmodulated_normalized_value() });
        }
        let before = store.bank.load();
        apply_mutation(&wall, &store, 7);

        let allowed = [
            ids::D1_ANALOG,
            ids::D1_DIGITAL,
            ids::D1_DRIVE,
            ids::D2_ANALOG,
            ids::D2_DIGITAL,
            ids::D2_DRIVE,
            ids::EQ_MID,
        ];
        let writes = store.writes.borrow().clone();
        assert_eq!(writes.len(), allowed.len());
        assert!(writes.iter().all(|w| allowed.contains(&w.as_str())));

        let drive = wall.dirt1.drive.preview_plain(store.get(ids::D1_DRIVE));
        assert!((drive - 0.3).abs() <= 0.2 + 1e-4 && drive <= 0.9);
        let mid = wall.mid_freq.preview_plain(store.get(ids::EQ_MID));
        assert!((500.0..=2_000.0).contains(&mid), "{mid}");

        // Slot A (the default active slot) changed; B–D did not.
        let after = store.bank.load();
        assert_ne!(after[0], before[0]);
        assert_eq!(&after[1..], &before[1..]);
    }
}
