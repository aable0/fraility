//! The four Chop Sequencer patterns (A–D) as lock-free persistent state.
//!
//! Every step is packed into one `AtomicU32` (see [`fraility_dsp::Step::pack`]),
//! 4 slots x 16 steps. The audio thread does 64 `Relaxed` loads per block.
//! The GUI is the only writer, and nih-plug's state restore replaces all
//! words. Persisted under the `steps` key; the 0.1.0 `patterns` key (2 bits
//! per step) is converted by [`crate::migrate`].

use fraility_dsp::{
    pack_pattern, unpack_pattern, Pattern, PatternBits, PatternSlot, Step, StepMode,
    DEFAULT_PATTERNS, PATTERN_SLOTS, STEPS,
};
use nih_plug::params::persist::PersistentField;
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Debug)]
pub struct PatternBank([[AtomicU32; STEPS]; PATTERN_SLOTS]);

impl Default for PatternBank {
    fn default() -> Self {
        Self::from_patterns(&DEFAULT_PATTERNS)
    }
}

impl PatternBank {
    pub fn from_patterns(patterns: &[Pattern; PATTERN_SLOTS]) -> Self {
        Self(std::array::from_fn(|s| {
            std::array::from_fn(|i| {
                AtomicU32::new(
                    patterns
                        .get(s)
                        .and_then(|p| p.get(i))
                        .map_or(0, |st| st.pack()),
                )
            })
        }))
    }

    /// All four patterns, decoded. Real-time safe.
    #[inline]
    pub fn load(&self) -> [Pattern; PATTERN_SLOTS] {
        std::array::from_fn(|s| {
            std::array::from_fn(|i| {
                Step::unpack(
                    self.0
                        .get(s)
                        .and_then(|p| p.get(i))
                        .map_or(0, |a| a.load(Ordering::Relaxed)),
                )
            })
        })
    }

    pub fn bits(&self) -> PatternBits {
        std::array::from_fn(|s| {
            std::array::from_fn(|i| {
                self.0
                    .get(s)
                    .and_then(|p| p.get(i))
                    .map_or(0, |a| a.load(Ordering::Relaxed))
            })
        })
    }

    /// Like the other writers, returns whether any step changed.
    pub fn set_bits(&self, bits: PatternBits) -> bool {
        let mut changed = false;
        for (slot, words) in self.0.iter().zip(bits) {
            for (a, b) in slot.iter().zip(words) {
                changed |= a.swap(b, Ordering::Relaxed) != b;
            }
        }
        changed
    }

    pub fn pattern(&self, slot: PatternSlot) -> Pattern {
        let words = self.slot(slot);
        unpack_pattern(&std::array::from_fn(|i| {
            words.get(i).map_or(0, |a| a.load(Ordering::Relaxed))
        }))
    }

    pub fn set_pattern(&self, slot: PatternSlot, pattern: &Pattern) -> bool {
        let mut changed = false;
        for (a, b) in self.slot(slot).iter().zip(pack_pattern(pattern)) {
            changed |= a.swap(b, Ordering::Relaxed) != b;
        }
        changed
    }

    pub fn step(&self, slot: PatternSlot, step: usize) -> Step {
        self.slot(slot)
            .get(step % STEPS)
            .map_or(Step::FULL, |a| Step::unpack(a.load(Ordering::Relaxed)))
    }

    pub fn set_step(&self, slot: PatternSlot, step: usize, value: Step) -> bool {
        let word = value.pack();
        self.slot(slot)
            .get(step % STEPS)
            .is_some_and(|a| a.swap(word, Ordering::Relaxed) != word)
    }

    /// Changes only the mode of a step (level, division, ratchet and chance
    /// stay).
    pub fn set_mode(&self, slot: PatternSlot, step: usize, mode: StepMode) -> bool {
        let mut s = self.step(slot, step);
        s.mode = mode;
        self.set_step(slot, step, s)
    }

    /// Advances a step to the next mode (UI click). Returns the new mode.
    pub fn cycle_step(&self, slot: PatternSlot, step: usize) -> StepMode {
        let next = self.step(slot, step).mode.next();
        self.set_mode(slot, step, next);
        next
    }

    fn slot(&self, slot: PatternSlot) -> &[AtomicU32; STEPS] {
        let [a, b, c, d] = &self.0;
        match slot {
            PatternSlot::A => a,
            PatternSlot::B => b,
            PatternSlot::C => c,
            PatternSlot::D => d,
        }
    }
}

impl<'a> PersistentField<'a, PatternBits> for PatternBank {
    fn set(&self, new_value: PatternBits) {
        self.set_bits(new_value);
    }

    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&PatternBits) -> R,
    {
        f(&self.bits())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nih_plug::params::persist::{deserialize_field, serialize_field};

    #[test]
    fn defaults_are_the_factory_patterns() {
        assert_eq!(PatternBank::default().load(), DEFAULT_PATTERNS);
    }

    #[test]
    fn step_edits_touch_only_their_step() {
        let bank = PatternBank::default();
        let before = bank.load();
        let drop = Step {
            level: 40,
            ratchet: 3,
            ..Step::of(StepMode::Drop)
        };
        bank.set_step(PatternSlot::C, 5, drop);
        let after = bank.load();
        for (s, (b, a)) in before.iter().zip(after.iter()).enumerate() {
            for (k, (x, y)) in b.iter().zip(a.iter()).enumerate() {
                if s == 2 && k == 5 {
                    assert_eq!(*y, drop);
                } else {
                    assert_eq!(x, y);
                }
            }
        }
        // Cycling changes the mode only.
        assert_eq!(bank.cycle_step(PatternSlot::C, 5), StepMode::Swell);
        assert_eq!(
            bank.step(PatternSlot::C, 21), // 21 % 16
            Step {
                mode: StepMode::Swell,
                ..drop
            }
        );
    }

    #[test]
    fn persists_through_nih_plug_serialization() {
        let bank = PatternBank::default();
        bank.set_step(PatternSlot::D, 15, Step::at(StepMode::Smear, 20));
        bank.set_mode(PatternSlot::A, 0, StepMode::DeadSilence);
        let json = PersistentField::map(&bank, serialize_field).unwrap();

        let restored = PatternBank::from_patterns(&[[Step::FULL; STEPS]; 4]);
        PersistentField::set(&restored, deserialize_field::<PatternBits>(&json).unwrap());
        assert_eq!(restored.load(), bank.load());
    }
}
