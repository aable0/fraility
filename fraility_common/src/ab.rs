//! A/B State Compare.
//!
//! The live plugin state (every host parameter + the four patterns) always
//! *is* the active slot. Switching captures the live state into the slot
//! being left, then applies the other slot's snapshot. Copying writes one
//! slot's state over the other, and applies it live if the destination is
//! the active slot.
//!
//! Snapshots key parameters by their stable ID and store normalized values,
//! so sessions saved before a parameter existed still load (missing IDs are
//! left untouched, unknown IDs are ignored). Normalized enum values shift
//! when variants are appended, so snapshots carry a version and older ones
//! are converted by [`crate::migrate`] when a project loads.
//!
//! Only the GUI thread and nih-plug's state (de)serialization touch the
//! slots; the audio thread never does. Lock sections only clone or swap
//! data, because the pinned VST3 wrapper may restore state on the audio
//! thread.

use crate::patterns::PatternBank;
use fraility_dsp::PatternBits;
use nih_plug::params::persist::PersistentField;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Where A/B operations read and write the live plugin state.
pub trait ParamStore {
    /// Every parameter's normalized value, keyed by parameter ID.
    fn read_params(&self) -> BTreeMap<String, f32>;
    /// Sets one parameter by ID (normalized). Unknown IDs are ignored.
    fn write_param(&self, id: &str, normalized: f32);
    /// The live pattern bank.
    fn patterns(&self) -> &PatternBank;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AbSlot {
    #[default]
    A,
    B,
}

impl AbSlot {
    pub fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::A => 0,
            Self::B => 1,
        }
    }
}

/// Version written into new snapshots. 0 (missing) is a 0.1.0 snapshot.
pub const SNAPSHOT_VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub version: u32,
    pub params: BTreeMap<String, f32>,
    /// Packed steps (see [`fraility_dsp::Step::pack`]). 0.1.0 snapshots had
    /// `patterns` (2 bits per step) instead.
    #[serde(default)]
    pub steps: PatternBits,
}

impl Snapshot {
    pub fn capture(store: &impl ParamStore) -> Self {
        Self {
            version: SNAPSHOT_VERSION,
            params: store.read_params(),
            steps: store.patterns().bits(),
        }
    }

    /// Returns whether a step changed.
    pub fn apply(&self, store: &impl ParamStore) -> bool {
        for (id, value) in &self.params {
            if value.is_finite() {
                store.write_param(id, value.clamp(0.0, 1.0));
            }
        }
        store.patterns().set_bits(self.steps)
    }
}

/// The persisted A/B data. `stored[active]` is stale while that slot is
/// active (the live state is authoritative) and is refreshed on switch.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AbSlots {
    pub active: AbSlot,
    pub stored: [Option<Snapshot>; 2],
}

impl AbSlots {
    fn slot_mut(&mut self, slot: AbSlot) -> Option<&mut Option<Snapshot>> {
        self.stored.get_mut(slot.index())
    }

    fn slot(&self, slot: AbSlot) -> Option<&Snapshot> {
        self.stored.get(slot.index()).and_then(Option::as_ref)
    }
}

#[derive(Debug, Default)]
pub struct AbStore(RwLock<AbSlots>);

impl AbStore {
    fn read(&self) -> RwLockReadGuard<'_, AbSlots> {
        self.0.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, AbSlots> {
        self.0.write().unwrap_or_else(|e| e.into_inner())
    }

    pub fn active(&self) -> AbSlot {
        self.read().active
    }

    pub fn slots(&self) -> AbSlots {
        self.read().clone()
    }

    /// Makes `target` the live state.
    pub fn switch_to(&self, target: AbSlot, store: &impl ParamStore) {
        let live = Snapshot::capture(store);
        let to_apply = {
            let mut slots = self.write();
            if slots.active == target {
                return;
            }
            let leaving = slots.active;
            slots.active = target;
            let existing = slots.slot(target).cloned();
            if existing.is_none() {
                // First visit: the new slot starts as a copy of the old one.
                if let Some(s) = slots.slot_mut(target) {
                    *s = Some(live.clone());
                }
            }
            if let Some(s) = slots.slot_mut(leaving) {
                *s = Some(live);
            }
            existing
        };
        if let Some(snapshot) = to_apply {
            snapshot.apply(store);
        }
    }

    /// Copies `from` over `to` (the `Copy A -> B` / `B -> A` buttons).
    /// Returns whether `to` differed.
    pub fn copy(&self, from: AbSlot, to: AbSlot, store: &impl ParamStore) -> bool {
        if from == to {
            return false;
        }
        let live = Snapshot::capture(store);
        let (to_apply, changed) = {
            let mut slots = self.write();
            let source = if from == slots.active {
                live.clone()
            } else {
                slots.slot(from).cloned().unwrap_or_else(|| live.clone())
            };
            let apply_live = to == slots.active;
            let changed = if apply_live {
                source != live
            } else {
                slots.slot(to) != Some(&source)
            };
            if let Some(s) = slots.slot_mut(to) {
                *s = Some(source.clone());
            }
            (apply_live.then_some(source), changed)
        };
        if let Some(snapshot) = to_apply {
            snapshot.apply(store);
        }
        changed
    }
}

impl<'a> PersistentField<'a, AbSlots> for AbStore {
    fn set(&self, new_value: AbSlots) {
        *self.write() = new_value;
    }

    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&AbSlots) -> R,
    {
        f(&self.read())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use fraility_dsp::{PatternSlot, StepMode};
    use nih_plug::params::persist::{deserialize_field, serialize_field};
    use std::cell::RefCell;

    /// A plain in-memory parameter store standing in for the host.
    #[derive(Default)]
    pub(crate) struct FakeStore {
        pub params: RefCell<BTreeMap<String, f32>>,
        pub writes: RefCell<Vec<String>>,
        pub bank: PatternBank,
    }

    impl FakeStore {
        pub fn with(params: &[(&str, f32)]) -> Self {
            let s = Self::default();
            for (id, v) in params {
                s.params.borrow_mut().insert(id.to_string(), *v);
            }
            s
        }

        pub fn get(&self, id: &str) -> f32 {
            self.params.borrow()[id]
        }

        pub fn set(&self, id: &str, v: f32) {
            self.params.borrow_mut().insert(id.to_string(), v);
        }
    }

    impl ParamStore for FakeStore {
        fn read_params(&self) -> BTreeMap<String, f32> {
            self.params.borrow().clone()
        }

        fn write_param(&self, id: &str, normalized: f32) {
            self.writes.borrow_mut().push(id.to_string());
            if let Some(v) = self.params.borrow_mut().get_mut(id) {
                *v = normalized;
            }
        }

        fn patterns(&self) -> &PatternBank {
            &self.bank
        }
    }

    #[test]
    fn switching_back_and_forth_restores_each_slot_exactly() {
        let store = FakeStore::with(&[("drive", 0.3), ("mix", 0.4)]);
        let ab = AbStore::default();
        assert_eq!(ab.active(), AbSlot::A);

        // First switch to B seeds it from A: nothing audible changes.
        ab.switch_to(AbSlot::B, &store);
        assert_eq!(ab.active(), AbSlot::B);
        assert_eq!(store.get("drive"), 0.3);

        // Destructive edits on B.
        store.set("drive", 0.95);
        store.bank.set_mode(PatternSlot::A, 3, StepMode::Stutter);
        let b_patterns = store.bank.bits();

        ab.switch_to(AbSlot::A, &store);
        assert_eq!(store.get("drive"), 0.3);
        assert_eq!(store.get("mix"), 0.4);
        assert_eq!(store.bank.step(PatternSlot::A, 3).mode, StepMode::FullWall);

        ab.switch_to(AbSlot::B, &store);
        assert_eq!(store.get("drive"), 0.95);
        assert_eq!(store.bank.bits(), b_patterns);

        // Switching to the active slot is a no-op.
        store.writes.borrow_mut().clear();
        ab.switch_to(AbSlot::B, &store);
        assert!(store.writes.borrow().is_empty());
    }

    #[test]
    fn copy_into_the_active_slot_applies_live() {
        let store = FakeStore::with(&[("drive", 0.2)]);
        let ab = AbStore::default();
        ab.switch_to(AbSlot::B, &store);
        store.set("drive", 0.8); // B = 0.8, A = 0.2

        // B active, copy A -> B: the live state becomes A.
        ab.copy(AbSlot::A, AbSlot::B, &store);
        assert_eq!(store.get("drive"), 0.2);

        // Copy B -> A while B is active: stores, does not touch live state.
        store.set("drive", 0.6);
        store.writes.borrow_mut().clear();
        ab.copy(AbSlot::B, AbSlot::A, &store);
        assert!(store.writes.borrow().is_empty());
        ab.switch_to(AbSlot::A, &store);
        assert_eq!(store.get("drive"), 0.6);
    }

    #[test]
    fn copy_from_the_active_slot_to_an_unvisited_slot() {
        let store = FakeStore::with(&[("drive", 0.1)]);
        let ab = AbStore::default();
        ab.copy(AbSlot::A, AbSlot::B, &store);
        store.set("drive", 0.7);
        ab.switch_to(AbSlot::B, &store);
        assert_eq!(store.get("drive"), 0.1);
        ab.switch_to(AbSlot::A, &store);
        assert_eq!(store.get("drive"), 0.7);
    }

    #[test]
    fn old_snapshots_tolerate_added_and_removed_params() {
        let store = FakeStore::with(&[("drive", 0.5), ("new_param", 0.25)]);
        let mut old = Snapshot::default();
        old.params.insert("drive".into(), 0.9);
        old.params.insert("removed_param".into(), 0.1);
        old.params.insert("garbage".into(), f32::NAN);
        old.apply(&store);
        assert_eq!(store.get("drive"), 0.9);
        assert_eq!(store.get("new_param"), 0.25);
        assert!(!store.params.borrow().contains_key("removed_param"));
    }

    #[test]
    fn slots_survive_state_serialization() {
        let store = FakeStore::with(&[("drive", 0.3), ("d1_mode", 0.5)]);
        let ab = AbStore::default();
        ab.switch_to(AbSlot::B, &store);
        store.set("drive", 0.66);
        store.bank.set_mode(PatternSlot::B, 0, StepMode::Drop);
        ab.switch_to(AbSlot::A, &store);

        let json = PersistentField::map(&ab, serialize_field).unwrap();
        let restored = AbStore::default();
        PersistentField::set(&restored, deserialize_field::<AbSlots>(&json).unwrap());
        assert_eq!(restored.slots(), ab.slots());
        restored.switch_to(AbSlot::B, &store);
        assert_eq!(store.get("drive"), 0.66);
        assert_eq!(store.bank.step(PatternSlot::B, 0).mode, StepMode::Drop);
    }
}
