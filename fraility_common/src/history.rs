//! Undo for the editor's big moves (Mutate, preset loads): a bounded stack
//! of whole-state snapshots (every param plus all four patterns). GUI
//! thread only; it lives in the editor state, so it lasts while the plugin
//! instance does but is not saved with the project.

use crate::ab::{ParamStore, Snapshot};

/// How many steps back Undo can go.
pub const UNDO_LEVELS: usize = 16;

#[derive(Debug, Default)]
pub struct History {
    entries: Vec<(String, Snapshot)>,
}

impl History {
    /// Records the state before an action called `label`.
    pub fn record(&mut self, label: &str, store: &impl ParamStore) {
        if self.entries.len() >= UNDO_LEVELS {
            self.entries.remove(0);
        }
        self.entries
            .push((label.to_owned(), Snapshot::capture(store)));
    }

    /// Restores the state before the newest action and returns its label.
    pub fn undo(&mut self, store: &impl ParamStore) -> Option<String> {
        let (label, snapshot) = self.entries.pop()?;
        snapshot.apply(store);
        Some(label)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The label of the action Undo would revert.
    pub fn last_label(&self) -> Option<&str> {
        self.entries.last().map(|(l, _)| l.as_str())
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
        h.record("first", &store);
        store.set("d1_drive", 0.6);
        store
            .patterns()
            .set_mode(PatternSlot::B, 2, StepMode::Stutter);
        h.record("second", &store);
        store.set("d1_drive", 0.9);
        store.patterns().set_mode(PatternSlot::B, 2, StepMode::Drop);

        assert_eq!(h.undo(&store).as_deref(), Some("second"));
        assert_eq!(store.get("d1_drive"), 0.6);
        assert_eq!(
            store.patterns().step(PatternSlot::B, 2).mode,
            StepMode::Stutter
        );
        assert_eq!(h.undo(&store).as_deref(), Some("first"));
        assert_eq!(store.get("d1_drive"), 0.3);
        assert_eq!(
            store.patterns().step(PatternSlot::B, 2).mode,
            StepMode::FullWall
        );
        assert_eq!(h.undo(&store), None);

        for i in 0..UNDO_LEVELS + 5 {
            h.record(&format!("{i}"), &store);
        }
        assert_eq!(h.len(), UNDO_LEVELS);
        assert_eq!(h.last_label(), Some("20"));
    }
}
