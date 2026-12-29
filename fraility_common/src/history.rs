//! Undo for the editor's big moves (Mutate, preset loads): a bounded stack
//! of whole-state snapshots (every param plus all four patterns). GUI
//! thread only; it lives in the editor state, so it lasts while the plugin
//! instance does but is not saved with the project.
//!
//! Each entry belongs to the A/B slot it was recorded in, and Undo only
//! reverts the active slot's own actions: undoing in B never pours A's old
//! state into B. Undo restores only the params the action could change
//! (`restores`), so knobs no preset or Mutate touches (the FX's Input Gain,
//! Dry/Wet and Sidechain) keep what the user set since. An entry can also
//! leave out params its action never writes ([`History::record_keeping`]):
//! Follow, except for the user's own presets, and Melt for factory ones.

use crate::ab::{AbSlot, ParamStore, Snapshot};

/// How many steps back Undo can go (both slots together).
pub const UNDO_LEVELS: usize = 16;

#[derive(Debug, Default)]
pub struct History {
    entries: Vec<(AbSlot, String, Snapshot)>,
}

impl History {
    /// Records the state of `slot` (the active one) before an action
    /// called `label`.
    pub fn record(&mut self, label: &str, slot: AbSlot, store: &impl ParamStore) {
        self.record_keeping(label, slot, store, &[]);
    }

    /// [`Self::record`] for an action that never writes the params in `kept`:
    /// Undo leaves them as they are by then.
    pub fn record_keeping(
        &mut self,
        label: &str,
        slot: AbSlot,
        store: &impl ParamStore,
        kept: &[&str],
    ) {
        if self.entries.len() >= UNDO_LEVELS {
            self.entries.remove(0);
        }
        let mut snapshot = Snapshot::capture(store);
        snapshot.params.retain(|id, _| !kept.contains(&id.as_str()));
        self.entries.push((slot, label.to_owned(), snapshot));
    }

    /// Restores the state before `slot`'s newest action and returns its
    /// label and whether a step changed. Only params for which `restores(id)`
    /// holds are written; the patterns are always restored.
    pub fn undo(
        &mut self,
        slot: AbSlot,
        store: &impl ParamStore,
        restores: impl Fn(&str) -> bool,
    ) -> Option<(String, bool)> {
        let i = self.entries.iter().rposition(|(s, ..)| *s == slot)?;
        let (_, label, mut snapshot) = self.entries.remove(i);
        snapshot.params.retain(|id, _| restores(id));
        let moved = snapshot.apply(store);
        Some((label, moved))
    }

    /// Entries of both slots.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many steps `slot` can undo.
    pub fn depth(&self, slot: AbSlot) -> usize {
        self.entries.iter().filter(|(s, ..)| *s == slot).count()
    }

    /// The label of the action Undo would revert in `slot`.
    pub fn last_label(&self, slot: AbSlot) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|(s, ..)| *s == slot)
            .map(|(_, l, _)| l.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ab::tests::FakeStore;
    use fraility_dsp::{PatternSlot, StepMode};

    #[test]
    fn undo_restores_params_and_patterns_in_order_and_is_bounded() {
        let store = FakeStore::with(&[("d1_drive", 0.3)]);
        let mut h = History::default();
        let all = |_: &str| true;
        h.record("first", AbSlot::A, &store);
        store.set("d1_drive", 0.6);
        store
            .patterns()
            .set_mode(PatternSlot::B, 2, StepMode::Stutter);
        h.record("second", AbSlot::A, &store);
        store.set("d1_drive", 0.9);
        store.patterns().set_mode(PatternSlot::B, 2, StepMode::Drop);

        assert_eq!(
            h.undo(AbSlot::A, &store, all).map(|u| u.0).as_deref(),
            Some("second")
        );
        assert_eq!(store.get("d1_drive"), 0.6);
        assert_eq!(
            store.patterns().step(PatternSlot::B, 2).mode,
            StepMode::Stutter
        );
        assert_eq!(
            h.undo(AbSlot::A, &store, all).map(|u| u.0).as_deref(),
            Some("first")
        );
        assert_eq!(store.get("d1_drive"), 0.3);
        assert_eq!(
            store.patterns().step(PatternSlot::B, 2).mode,
            StepMode::FullWall
        );
        assert_eq!(h.undo(AbSlot::A, &store, all), None);

        for i in 0..UNDO_LEVELS + 5 {
            h.record(&format!("{i}"), AbSlot::A, &store);
        }
        assert_eq!(h.len(), UNDO_LEVELS);
        assert_eq!(h.last_label(AbSlot::A), Some("20"));
    }

    #[test]
    fn an_entry_can_leave_some_params_out() {
        let store = FakeStore::with(&[("d1_drive", 0.3), ("rv_melt", 0.6)]);
        let mut h = History::default();
        h.record_keeping("PRESET", AbSlot::A, &store, &["rv_melt"]);
        store.set("d1_drive", 0.9);
        store.set("rv_melt", 0.2);
        h.undo(AbSlot::A, &store, |_| true);
        assert_eq!(store.get("d1_drive"), 0.3);
        assert_eq!(store.get("rv_melt"), 0.2);
    }

    /// Fault: one stack for both A/B slots, so Undo after switching to B
    /// wrote A's old state over B; and Undo restored every param, so the
    /// FX's Input Gain jumped back to its value before the preset.
    #[test]
    fn undo_stays_in_its_slot_and_keeps_untouched_params() {
        let store = FakeStore::with(&[("d1_drive", 0.3), ("in_gain", 0.5)]);
        let mut h = History::default();
        h.record("PRESET A", AbSlot::A, &store);
        store.set("d1_drive", 0.6);
        // Switch to B (its own state), Mutate there.
        store.set("d1_drive", 0.1);
        h.record("MUTATE B", AbSlot::B, &store);
        store.set("d1_drive", 0.2);
        store.set("in_gain", 0.9);
        assert_eq!((h.depth(AbSlot::A), h.depth(AbSlot::B)), (1, 1));
        assert_eq!(h.last_label(AbSlot::B), Some("MUTATE B"));

        let wall_only = |id: &str| id != "in_gain";
        assert_eq!(
            h.undo(AbSlot::B, &store, wall_only).map(|u| u.0).as_deref(),
            Some("MUTATE B")
        );
        assert_eq!(store.get("d1_drive"), 0.1);
        assert_eq!(store.get("in_gain"), 0.9, "the user's gain stays");
        assert_eq!(
            h.undo(AbSlot::B, &store, wall_only),
            None,
            "A's entry is not B's"
        );
        assert_eq!(store.get("d1_drive"), 0.1);
        assert_eq!(
            h.undo(AbSlot::A, &store, wall_only).map(|u| u.0).as_deref(),
            Some("PRESET A")
        );
        assert_eq!(store.get("d1_drive"), 0.3);
        assert_eq!(store.get("in_gain"), 0.9);
        assert!(h.is_empty());
    }
}
