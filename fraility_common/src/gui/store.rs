//! A [`ParamStore`] over nih-plug's `GuiContext`, used by A/B and Mutate.

use super::nudge::Nudge;
use crate::ab::ParamStore;
use crate::patterns::PatternBank;
use nih_plug::prelude::{GuiContext, ParamPtr, Params};
use std::cell::RefCell;
use std::collections::BTreeMap;

/// Writes parameters as host-visible gestures (begin/set/end), so A/B and
/// Mutate show up in the host's automation and undo like a knob move.
pub struct GuiParamStore<'a> {
    context: &'a dyn GuiContext,
    map: Vec<(String, ParamPtr)>,
    patterns: &'a PatternBank,
    nudge: &'a Nudge,
    changes: RefCell<Vec<(ParamPtr, f32)>>,
}

impl<'a> GuiParamStore<'a> {
    /// `params` is the plugin's top-level params, so A/B covers everything.
    /// `nudge` hears of every param written. Allocates (GUI thread only).
    pub fn new(
        context: &'a dyn GuiContext,
        params: &dyn Params,
        patterns: &'a PatternBank,
        nudge: &'a Nudge,
    ) -> Self {
        Self {
            context,
            map: params
                .param_map()
                .into_iter()
                .map(|(id, ptr, _)| (id, ptr))
                .collect(),
            patterns,
            nudge,
            changes: RefCell::default(),
        }
    }

    /// The params written that should now change, each with the value it had:
    /// the host may apply a write later, or never.
    pub(super) fn take_changes(&self) -> Vec<(ParamPtr, f32)> {
        self.changes.take()
    }
}

impl ParamStore for GuiParamStore<'_> {
    fn read_params(&self) -> BTreeMap<String, f32> {
        self.map
            .iter()
            // SAFETY: the pointers come from the plugin's live `Params`
            // object, which outlives the editor.
            .map(|(id, ptr)| (id.clone(), unsafe { ptr.unmodulated_normalized_value() }))
            .collect()
    }

    fn write_param(&self, id: &str, normalized: f32) {
        let Some((_, ptr)) = self.map.iter().find(|(i, _)| i == id) else {
            return;
        };
        let ptr = *ptr;
        // SAFETY: as above; the GuiContext methods are made for this use.
        unsafe {
            let before = ptr.unmodulated_normalized_value();
            if before == normalized {
                return;
            }
            // A value that snaps to the present one changes nothing.
            let snapped = match ptr {
                // `ParamPtr`'s previews leave a switch's value as it is.
                ParamPtr::BoolParam(_) => f32::from(normalized > 0.5),
                _ => ptr.preview_normalized(ptr.preview_plain(normalized)),
            };
            if snapped != before {
                self.changes.borrow_mut().push((ptr, before));
            }
            self.context.raw_begin_set_parameter(ptr);
            self.context.raw_set_parameter_normalized(ptr, normalized);
            self.context.raw_end_set_parameter(ptr);
            self.nudge.wrote(ptr, normalized);
        }
    }

    fn patterns(&self) -> &PatternBank {
        self.patterns
    }
}
