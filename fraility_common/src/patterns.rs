//! The four Chop Sequencer patterns (A–D) as lock-free persistent state.
//!
//! Each 16-step pattern is packed into one `AtomicU32` (2 bits per step, see
//! [`fraility_dsp::pack_pattern`]). The audio thread does four `Relaxed`
//! loads per block. The GUI is the only writer, and nih-plug's state restore
//! replaces all four words.

use fraility_dsp::{
    pack_pattern, unpack_pattern, Pattern, PatternSlot, StepMode, DEFAULT_PATTERNS, PATTERN_SLOTS,
    STEPS,
};
use nih_plug::params::persist::PersistentField;
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Debug)]
pub struct PatternBank([AtomicU32; PATTERN_SLOTS]);

impl Default for PatternBank {
    fn default() -> Self {
        Self::from_patterns(&DEFAULT_PATTERNS)
    }
}

impl PatternBank {
    pub fn from_patterns(patterns: &[Pattern; PATTERN_SLOTS]) -> Self {
        Self(std::array::from_fn(|i| {
            AtomicU32::new(patterns.get(i).map(pack_pattern).unwrap_or(0))
        }))
    }

    /// All four patterns, decoded. Real-time safe.
    #[inline]
    pub fn load(&self) -> [Pattern; PATTERN_SLOTS] {
        std::array::from_fn(|i| {
            unpack_pattern(self.0.get(i).map_or(0, |a| a.load(Ordering::Relaxed)))
        })
    }

    pub fn bits(&self) -> [u32; PATTERN_SLOTS] {
        std::array::from_fn(|i| self.0.get(i).map_or(0, |a| a.load(Ordering::Relaxed)))
    }

    pub fn set_bits(&self, bits: [u32; PATTERN_SLOTS]) {
        for (a, b) in self.0.iter().zip(bits) {
            a.store(b, Ordering::Relaxed);
        }
    }

    pub fn pattern(&self, slot: PatternSlot) -> Pattern {
        unpack_pattern(self.word(slot).load(Ordering::Relaxed))
    }

    pub fn set_pattern(&self, slot: PatternSlot, pattern: &Pattern) {
        self.word(slot)
            .store(pack_pattern(pattern), Ordering::Relaxed);
    }

    pub fn step(&self, slot: PatternSlot, step: usize) -> StepMode {
        self.pattern(slot)
            .get(step % STEPS)
            .copied()
            .unwrap_or_default()
    }

    pub fn set_step(&self, slot: PatternSlot, step: usize, mode: StepMode) {
        let shift = 2 * (step % STEPS) as u32;
        let _ = self
            .word(slot)
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |bits| {
                Some((bits & !(0b11 << shift)) | (mode.code() << shift))
            });
    }

    /// Advances a step to the next mode (UI click). Returns the new mode.
    pub fn cycle_step(&self, slot: PatternSlot, step: usize) -> StepMode {
        let next = self.step(slot, step).next();
        self.set_step(slot, step, next);
        next
    }

    fn word(&self, slot: PatternSlot) -> &AtomicU32 {
        let [a, b, c, d] = &self.0;
        match slot {
            PatternSlot::A => a,
            PatternSlot::B => b,
            PatternSlot::C => c,
            PatternSlot::D => d,
        }
    }
}

impl<'a> PersistentField<'a, [u32; PATTERN_SLOTS]> for PatternBank {
    fn set(&self, new_value: [u32; PATTERN_SLOTS]) {
        self.set_bits(new_value);
    }

    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&[u32; PATTERN_SLOTS]) -> R,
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
        bank.set_step(PatternSlot::C, 5, StepMode::Drop);
        let after = bank.load();
        for (s, (b, a)) in before.iter().zip(after.iter()).enumerate() {
            for (k, (x, y)) in b.iter().zip(a.iter()).enumerate() {
                if s == 2 && k == 5 {
                    assert_eq!(*y, StepMode::Drop);
                } else {
                    assert_eq!(x, y);
                }
            }
        }
        assert_eq!(bank.cycle_step(PatternSlot::C, 5), StepMode::FullWall);
        assert_eq!(bank.cycle_step(PatternSlot::C, 5), StepMode::DeadSilence);
        assert_eq!(bank.step(PatternSlot::C, 21), StepMode::DeadSilence); // 21 % 16
    }

    #[test]
    fn persists_through_nih_plug_serialization() {
        let bank = PatternBank::default();
        bank.set_step(PatternSlot::D, 15, StepMode::Stutter);
        bank.set_step(PatternSlot::A, 0, StepMode::DeadSilence);
        let json = PersistentField::map(&bank, serialize_field).unwrap();

        let restored = PatternBank::from_patterns(&[[StepMode::FullWall; STEPS]; 4]);
        PersistentField::set(&restored, deserialize_field::<[u32; 4]>(&json).unwrap());
        assert_eq!(restored.load(), bank.load());
    }
}
