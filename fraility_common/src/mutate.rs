//! Mutate: constrained, musical randomization.
//!
//! [`mutate`] is a pure function of the wall state, the options and a seed.
//! `amount` scales every probability and nudge (0 = nothing moves, 0.5 = the
//! classic Mutate, 1 = twice as far). Locked sections are left alone, and so
//! is anything that cannot be heard right now (see [`crate::audible`]):
//! - **Dirt 1 / 2:** drive nudges; the circuit flips only while it drives,
//!   the crush mode only while Crush is up (Crush itself nudges then)
//! - **Reverb:** sway, and size and tone unless frozen without Follow; Shimmer if in use;
//!   Melt while Freeze and Follow are on (Follow itself, like Freeze, never
//!   moves)
//! - **Texture:** the textures in use nudge (grain details only while Grain
//!   is up, the bed type only while the bed plays); sometimes one more
//!   texture fades in at a low amount
//! - **Sculpt:** the cuts nudge, the mid moves up to an octave while it boosts
//! - **Chop:** a few steps of the active pattern change mode. A changed step
//!   is either a Full Wall step turning into an event or an event turning
//!   back into Full Wall, weighted so the pattern settles around
//!   [`EVENT_EQUILIBRIUM`] events: repeated presses never erode it
//!   (level, division, ratchet and chance stay)
//!
//! [`apply_mutation`] writes the result through a [`ParamStore`] (GUI
//! thread only): only the params that changed, and the active pattern.

use crate::ab::ParamStore;
use crate::wall::WallParams;
use fraility_dsp::{
    AnalogMode, DigitalMode, EngineParams, NoiseBed, Pattern, SculptParams, StepMode, STEPS,
};

/// Probability that a driving Dirt slot changes its circuit (at amount 0.5).
pub const ANALOG_FLIP_P: f32 = 0.35;
/// Probability that a crushing Dirt slot changes its crush mode.
pub const DIGITAL_FLIP_P: f32 = 0.25;
/// Drive nudge size range (sign is random), at amount 0.5.
pub const DRIVE_NUDGE: (f32, f32) = (0.05, 0.2);
/// Drive never mutates outside this range.
pub const DRIVE_BOUNDS: (f32, f32) = (0.0, 0.9);
/// Mid frequency moves at most this many octaves either way (amount 0.5).
pub const MID_MAX_OCTAVES: f32 = 1.0;
/// Number of steps changed per mutation, at amount 0.5.
pub const STEP_FLIPS: (usize, usize) = (2, 4);
/// Mutate never adds Dead Silence beyond this many steps per pattern.
pub const MAX_SILENT_STEPS: usize = 8;
/// The event count (non-Full-Wall steps) repeated presses settle around.
pub const EVENT_EQUILIBRIUM: usize = 4;
/// The default Amount.
pub const DEFAULT_AMOUNT: f32 = 0.5;

/// A part of the wall that can be locked against Mutate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Dirt1,
    Reverb,
    Texture,
    Sculpt,
    Dirt2,
    Chop,
}

impl Section {
    pub const ALL: [Self; 6] = [
        Self::Dirt1,
        Self::Reverb,
        Self::Texture,
        Self::Sculpt,
        Self::Dirt2,
        Self::Chop,
    ];

    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// The set of locked sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Locks(u8);

impl Locks {
    pub fn is_locked(self, s: Section) -> bool {
        self.0 & s.bit() != 0
    }

    pub fn set(&mut self, s: Section, locked: bool) {
        if locked {
            self.0 |= s.bit();
        } else {
            self.0 &= !s.bit();
        }
    }

    pub fn with(mut self, s: Section) -> Self {
        self.set(s, true);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MutateOptions {
    /// `0..=1`; 0.5 is the classic Mutate.
    pub amount: f32,
    pub locks: Locks,
}

impl Default for MutateOptions {
    fn default() -> Self {
        Self {
            amount: DEFAULT_AMOUNT,
            locks: Locks::default(),
        }
    }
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

    /// A random step of `±(lo..hi) * k`.
    fn nudge(&mut self, (lo, hi): (f32, f32), k: f32) -> f32 {
        self.sign() * (lo + (hi - lo) * self.unit()) * k
    }

    fn chance(&mut self, p: f32) -> bool {
        self.unit() < p
    }
}

pub const ANALOG: [AnalogMode; 5] = [
    AnalogMode::Overdrive,
    AnalogMode::ShoegazeFuzz,
    AnalogMode::AmpSag,
    AnalogMode::Wavefold,
    AnalogMode::OctaveFuzz,
];
pub const DIGITAL: [DigitalMode; 3] = [
    DigitalMode::HardClip,
    DigitalMode::Bitcrush,
    DigitalMode::SampleRateReduction,
];
pub const BEDS: [NoiseBed; 5] = [
    NoiseBed::Vinyl,
    NoiseBed::Rain,
    NoiseBed::Radio,
    NoiseBed::Air,
    NoiseBed::Tuned,
];
/// Modes a Full Wall step can turn into.
const EVENTS: [StepMode; 7] = [
    StepMode::Stutter,
    StepMode::Drop,
    StepMode::DeadSilence,
    StepMode::Swell,
    StepMode::Reverse,
    StepMode::TapeStop,
    StepMode::Smear,
];

/// Picks one of `all` other than `current`.
fn other<T: Copy + PartialEq>(all: &[T], current: T, rng: &mut Rng) -> T {
    let n = all.iter().filter(|x| **x != current).count();
    let pick = rng.below(n);
    all.iter()
        .filter(|x| **x != current)
        .nth(pick)
        .copied()
        .unwrap_or(current)
}

fn finite(x: f32, fallback: f32) -> f32 {
    if x.is_finite() {
        x
    } else {
        fallback
    }
}

/// Nudges a `0..=1` amount that is in use, keeping it audible.
fn nudge_on(x: &mut f32, rng: &mut Rng, k: f32) {
    if *x > 0.0 {
        *x = (finite(*x, 0.5) + rng.nudge((0.04, 0.15), k)).clamp(0.05, 1.0);
    }
}

fn nudge01(x: &mut f32, rng: &mut Rng, k: f32) {
    *x = (finite(*x, 0.5) + rng.nudge((0.04, 0.15), k)).clamp(0.0, 1.0);
}

/// Mutates the wall state `e` (its active pattern included).
pub fn mutate(e: &EngineParams, opts: &MutateOptions, seed: u32) -> EngineParams {
    let mut rng = Rng::new(seed);
    let mut out = *e;
    // k = 1 at the default amount.
    let k = (finite(opts.amount, DEFAULT_AMOUNT) * 2.0).clamp(0.0, 2.0);
    if k == 0.0 {
        return out;
    }
    let locked = |s| opts.locks.is_locked(s);

    for (section, d) in [
        (Section::Dirt1, &mut out.dirt1),
        (Section::Dirt2, &mut out.dirt2),
    ] {
        if locked(section) || d.mix <= 0.0 {
            continue;
        }
        let (min, max) = DRIVE_BOUNDS;
        let drive = finite(d.drive, 0.3);
        d.drive = (drive + rng.nudge(DRIVE_NUDGE, k)).clamp(min, max);
        if d.drive > 0.0 && rng.chance(ANALOG_FLIP_P * k) {
            d.analog_mode = other(&ANALOG, d.analog_mode, &mut rng);
        }
        if d.crush > 0.0 {
            if rng.chance(DIGITAL_FLIP_P * k) {
                d.digital_mode = other(&DIGITAL, d.digital_mode, &mut rng);
            }
            nudge_on(&mut d.crush, &mut rng, k);
        }
    }

    let rv = &mut out.reverb;
    if !locked(Section::Reverb) && rv.mix > 0.0 {
        if !rv.freeze || rv.follow {
            nudge01(&mut rv.size, &mut rng, k * 0.8);
            nudge01(&mut rv.tone, &mut rng, k);
        }
        nudge01(&mut rv.sway, &mut rng, k);
        nudge_on(&mut rv.shimmer, &mut rng, k);
        if rv.follow && rv.freeze {
            nudge01(&mut rv.melt, &mut rng, k);
        }
    }

    let tx = &mut out.texture;
    if !locked(Section::Texture) {
        if tx.grain > 0.0 {
            nudge_on(&mut tx.grain, &mut rng, k);
            for x in [
                &mut tx.grain_size,
                &mut tx.grain_density,
                &mut tx.grain_pitch,
                &mut tx.grain_reverse,
                &mut tx.grain_spread,
            ] {
                nudge01(x, &mut rng, k);
            }
        }
        for x in [&mut tx.wow, &mut tx.age, &mut tx.blur, &mut tx.noise] {
            nudge_on(x, &mut rng, k);
        }
        if tx.noise > 0.0 && rng.chance(0.3 * k) {
            tx.noise_bed = other(&BEDS, tx.noise_bed, &mut rng);
        }
        if tx.drift > 0.0 {
            nudge_on(&mut tx.drift, &mut rng, k);
            nudge01(&mut tx.drift_speed, &mut rng, k);
        }
        // Sometimes one more texture fades in, low.
        if rng.chance(0.2 * k) {
            let off: [&mut f32; 6] = [
                &mut tx.grain,
                &mut tx.wow,
                &mut tx.age,
                &mut tx.blur,
                &mut tx.noise,
                &mut tx.drift,
            ];
            let mut off: Vec<&mut f32> = off.into_iter().filter(|x| **x <= 0.0).collect();
            let n = off.len();
            if let Some(x) = off.get_mut(rng.below(n)) {
                **x = 0.15 + 0.2 * rng.unit();
            }
        }
    }

    let eq = &mut out.sculpt;
    if !locked(Section::Sculpt) {
        let octaves = |rng: &mut Rng, max: f32| (rng.unit() * 2.0 - 1.0) * max * k;
        let (lo_min, lo_max) = SculptParams::LOW_CUT_RANGE;
        eq.low_cut_hz =
            (finite(eq.low_cut_hz, 80.0) * octaves(&mut rng, 0.5).exp2()).clamp(lo_min, lo_max);
        let (hi_min, hi_max) = SculptParams::HIGH_CUT_RANGE;
        eq.high_cut_hz = (finite(eq.high_cut_hz, 20_000.0) * octaves(&mut rng, 0.5).exp2())
            .clamp(hi_min, hi_max);
        if eq.mid_gain_db > 0.0 {
            let (min, max) = SculptParams::MID_FREQ_RANGE;
            let mid = finite(eq.mid_freq_hz, 1_000.0).clamp(min, max);
            eq.mid_freq_hz = (mid * octaves(&mut rng, MID_MAX_OCTAVES).exp2()).clamp(min, max);
        }
    }

    if !locked(Section::Chop) && out.chop.depth > 0.0 {
        let slot = out.chop.slot.index();
        if let Some(pattern) = out.chop.patterns.get_mut(slot) {
            let (fmin, fmax) = STEP_FLIPS;
            let flips = ((fmin + rng.below(fmax - fmin + 1)) as f32 * k)
                .round()
                .max(1.0) as usize;
            flip_steps(pattern, flips, &mut rng);
        }
    }
    out
}

/// Changes `flips` distinct steps: an event back to Full Wall with
/// probability `events / (events + EVENT_EQUILIBRIUM)`, else a Full Wall step
/// into a random event.
fn flip_steps(pattern: &mut Pattern, flips: usize, rng: &mut Rng) {
    let mut touched = [false; STEPS];
    for _ in 0..flips.min(STEPS) {
        let is_event = |s: &fraility_dsp::Step| s.mode != StepMode::FullWall;
        let events = pattern.iter().filter(|s| is_event(s)).count();
        let restore = rng.chance(events as f32 / (events + EVENT_EQUILIBRIUM) as f32);
        let mut candidates = [0usize; STEPS];
        let mut n = 0;
        for (i, s) in pattern.iter().enumerate() {
            if !touched[i] && is_event(s) == restore {
                if let Some(c) = candidates.get_mut(n) {
                    *c = i;
                    n += 1;
                }
            }
        }
        if n == 0 {
            continue;
        }
        let Some(&i) = candidates.get(rng.below(n)) else {
            continue;
        };
        touched[i] = true;
        let silent = pattern
            .iter()
            .filter(|s| s.mode == StepMode::DeadSilence)
            .count();
        let Some(step) = pattern.get_mut(i) else {
            continue;
        };
        step.mode = if restore {
            StepMode::FullWall
        } else {
            let pick = EVENTS
                .iter()
                .copied()
                .filter(|m| *m != StepMode::DeadSilence || silent < MAX_SILENT_STEPS)
                .collect::<Vec<_>>();
            pick.get(rng.below(pick.len()))
                .copied()
                .unwrap_or(StepMode::Stutter)
        };
    }
}

/// Reads the live state, mutates it and writes the result back: changed
/// params through `store`, the active pattern straight into the bank.
/// Returns whether a step changed.
pub fn apply_mutation(
    wall: &WallParams,
    store: &impl ParamStore,
    opts: &MutateOptions,
    seed: u32,
) -> bool {
    let mut before = wall.engine_params();
    before.chop.patterns = store.patterns().load();
    let after = mutate(&before, opts, seed);
    write_changes(wall, store, &before, &after);
    let slot = after.chop.slot;
    after
        .chop
        .patterns
        .get(slot.index())
        .is_some_and(|p| store.patterns().set_pattern(slot, p))
}

/// Writes the params whose targets differ between `before` and `after`.
pub fn write_changes(
    wall: &WallParams,
    store: &impl ParamStore,
    before: &EngineParams,
    after: &EngineParams,
) {
    let old = wall.targets(before);
    for ((id, a), (_, b)) in old.iter().zip(wall.targets(after)) {
        if (a - b).abs() > 1e-6 {
            store.write_param(id, b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ab::tests::FakeStore;
    use crate::audible::audible;
    use fraility_dsp::{PatternSlot, LEGACY_PATTERNS};
    use nih_plug::prelude::{Param, Params};

    fn events(p: &Pattern) -> usize {
        p.iter().filter(|s| s.mode != StepMode::FullWall).count()
    }

    fn states() -> Vec<EngineParams> {
        let d = EngineParams::default();
        let mut busy = d;
        busy.chop.patterns[0] = LEGACY_PATTERNS[3];
        for s in busy.chop.patterns[0].iter_mut().take(9) {
            s.mode = StepMode::DeadSilence;
        }
        busy.dirt1.drive = 1.0;
        busy.dirt1.crush = 0.7;
        busy.dirt2.drive = 0.0;
        busy.sculpt.mid_gain_db = 9.0;
        busy.sculpt.mid_freq_hz = 250.0;
        busy.texture.grain = 0.5;
        busy.texture.noise = 0.4;
        busy.reverb.freeze = true;
        let mut slot_b = d;
        slot_b.chop.slot = PatternSlot::B;
        slot_b.sculpt.mid_gain_db = 6.0;
        slot_b.sculpt.mid_freq_hz = 5_000.0;
        // Sections switched off by their Mix: nothing in them may move.
        let mut muted = d;
        muted.dirt1.mix = 0.0;
        muted.reverb.mix = 0.0;
        let mut following = busy;
        following.reverb.follow = true;
        vec![d, busy, slot_b, muted, following]
    }

    #[test]
    fn mutate_stays_within_its_guardrails() {
        let opts = MutateOptions::default();
        let mut flip_counts = [0usize; STEPS + 1];
        let mut analog_changes = 0;
        let mut driving = 0;
        for state in states() {
            let slot = state.chop.slot.index();
            for seed in 0..5_000u32 {
                let out = mutate(&state, &opts, seed);
                let (a, b) = (&state.chop.patterns, &out.chop.patterns);
                for s in 0..4 {
                    if s != slot {
                        assert_eq!(a[s], b[s], "only the active pattern moves");
                    }
                }
                let changed: Vec<usize> =
                    (0..STEPS).filter(|&i| a[slot][i] != b[slot][i]).collect();
                assert!((1..=4).contains(&changed.len()), "seed {seed}: {changed:?}");
                flip_counts[changed.len()] += 1;
                for &i in &changed {
                    let (x, y) = (a[slot][i], b[slot][i]);
                    // An event appears on a wall step, or a step goes back to wall.
                    assert!(
                        (x.mode == StepMode::FullWall) != (y.mode == StepMode::FullWall),
                        "{x:?} -> {y:?}"
                    );
                    assert_eq!(
                        (x.level, x.division, x.ratchet, x.chance),
                        (y.level, y.division, y.ratchet, y.chance)
                    );
                }
                let silent =
                    |p: &Pattern| p.iter().filter(|m| m.mode == StepMode::DeadSilence).count();
                assert!(silent(&b[slot]) <= silent(&a[slot]).max(MAX_SILENT_STEPS));

                for (x, y) in [(state.dirt1, out.dirt1), (state.dirt2, out.dirt2)] {
                    assert!((DRIVE_BOUNDS.0..=DRIVE_BOUNDS.1).contains(&y.drive));
                    assert!((y.drive - x.drive).abs() <= DRIVE_NUDGE.1 + 1e-6);
                    assert_eq!((x.mix, x.stereo_offset), (y.mix, y.stereo_offset));
                    if x.crush == 0.0 {
                        assert_eq!((x.digital_mode, y.crush), (y.digital_mode, 0.0));
                    }
                    if x.mix <= 0.0 {
                        assert_eq!(x, y, "a slot at Mix 0 does not move");
                    } else if y.drive == 0.0 {
                        assert_eq!(x.analog_mode, y.analog_mode);
                    } else {
                        driving += 1;
                        analog_changes += usize::from(x.analog_mode != y.analog_mode);
                    }
                }

                let (min, max) = SculptParams::MID_FREQ_RANGE;
                assert!((min..=max).contains(&out.sculpt.mid_freq_hz));
                let moved = (out.sculpt.mid_freq_hz / state.sculpt.mid_freq_hz)
                    .log2()
                    .abs();
                assert!(moved <= MID_MAX_OCTAVES + 1e-4, "{moved}");
                // Untouched: mix levels, freeze, pocket, chop settings.
                assert_eq!(state.reverb.mix, out.reverb.mix);
                assert_eq!(state.reverb.freeze, out.reverb.freeze);
                assert_eq!(state.reverb.follow, out.reverb.follow);
                assert_eq!(state.pocket, out.pocket);
                assert_eq!(
                    (state.chop.rate, state.chop.slot, state.chop.depth),
                    (out.chop.rate, out.chop.slot, out.chop.depth)
                );
            }
        }
        assert!(
            flip_counts[2..=4].iter().all(|c| *c > 500),
            "{flip_counts:?}"
        );
        let rate = analog_changes as f32 / driving as f32;
        assert!((rate - ANALOG_FLIP_P).abs() < 0.03, "{rate}");
    }

    /// Every change Mutate makes can be heard in the result: params that do
    /// nothing (crush mode at Crush 0, grain details at Grain 0, size while
    /// frozen, mid at 0 dB, bed while silent) never move.
    #[test]
    fn mutate_skips_inaudible_changes() {
        let wall = WallParams::default();
        for state in states() {
            for seed in 0..500u32 {
                let out = mutate(&state, &MutateOptions::default(), seed);
                for ((id, a), (_, b)) in wall.targets(&state).iter().zip(wall.targets(&out)) {
                    if (a - b).abs() > 1e-6 {
                        assert!(audible(id, &out), "{id} moved unheard, seed {seed}");
                    }
                }
            }
        }
    }

    #[test]
    fn mutate_moves_melt_only_while_a_frozen_wall_follows() {
        let mut e = EngineParams::default();
        let melts = |e: &EngineParams| {
            (0..200)
                .filter(|seed| {
                    mutate(e, &MutateOptions::default(), *seed).reverb.melt != e.reverb.melt
                })
                .count()
        };
        assert_eq!(melts(&e), 0);
        e.reverb.follow = true;
        assert_eq!(melts(&e), 0, "Follow does nothing without Freeze");
        e.reverb.freeze = true;
        assert!(melts(&e) > 150);
    }

    #[test]
    fn amount_scales_and_locks_hold() {
        let s = states()[1];
        let zero = MutateOptions {
            amount: 0.0,
            ..Default::default()
        };
        assert_eq!(mutate(&s, &zero, 9), s);

        let spread = |amount: f32| {
            let o = MutateOptions {
                amount,
                ..Default::default()
            };
            (0..2000u32)
                .map(|seed| (mutate(&s, &o, seed).dirt1.drive - s.dirt1.drive).abs())
                .sum::<f32>()
        };
        assert!(spread(0.25) < spread(0.5) && spread(0.5) < spread(1.0));

        let all = Section::ALL
            .iter()
            .fold(Locks::default(), |l, s| l.with(*s));
        let o = MutateOptions {
            locks: all,
            ..Default::default()
        };
        assert_eq!(mutate(&s, &o, 3), s);
        let o = MutateOptions {
            locks: Locks::default().with(Section::Chop).with(Section::Dirt1),
            ..Default::default()
        };
        for seed in 0..200 {
            let out = mutate(&s, &o, seed);
            assert_eq!(out.chop.patterns, s.chop.patterns);
            assert_eq!(out.dirt1, s.dirt1);
        }
    }

    /// Repeated presses keep a pattern alive: it neither fills up with
    /// events nor fades back to a bare wall.
    #[test]
    fn repeated_presses_do_not_erode_the_pattern() {
        for start in [EngineParams::default(), states()[1]] {
            let mut e = start;
            let mut counts = Vec::new();
            for seed in 0..300u32 {
                e = mutate(&e, &MutateOptions::default(), seed * 7 + 1);
                counts.push(events(&e.chop.patterns[e.chop.slot.index()]));
            }
            let tail = &counts[100..];
            let mean = tail.iter().sum::<usize>() as f32 / tail.len() as f32;
            assert!((2.5..=7.0).contains(&mean), "mean {mean}");
            assert!(tail.iter().all(|c| *c <= 10), "{counts:?}");
            assert!(e.dirt1.drive <= DRIVE_BOUNDS.1);
        }
    }

    #[test]
    fn mutate_is_deterministic_per_seed() {
        let s = states()[0];
        let o = MutateOptions::default();
        assert_eq!(mutate(&s, &o, 42), mutate(&s, &o, 42));
        assert!((0..20).any(|seed| mutate(&s, &o, seed) != mutate(&s, &o, 42)));
    }

    #[test]
    fn apply_writes_only_changed_params_and_the_active_pattern() {
        let wall = WallParams::default();
        let store = FakeStore::default();
        for (id, ptr, _) in wall.param_map() {
            store.set(&id, unsafe { ptr.unmodulated_normalized_value() });
        }
        let before = store.bank.load();
        apply_mutation(&wall, &store, &MutateOptions::default(), 7);

        let writes = store.writes.borrow().clone();
        assert!(!writes.is_empty());
        let mut e = wall.engine_params();
        e.chop.patterns = before;
        for id in &writes {
            assert!(
                audible(id, &e) || id.starts_with("tx_") || id == "drift_amt",
                "{id}"
            );
        }
        let drive = wall.dirt1.drive.preview_plain(store.get("d1_drive"));
        assert!((drive - 0.3).abs() <= 0.2 + 1e-4 && drive <= 0.9);
        assert!(
            !writes.contains(&"eq_mid".to_string()),
            "mid at 0 dB is inaudible"
        );
        assert!(!writes.contains(&"ch_rate".to_string()));

        // Slot A (the default active slot) changed; B–D did not.
        let after = store.bank.load();
        assert_ne!(after[0], before[0]);
        assert_eq!(&after[1..], &before[1..]);
    }
}
