//! A [`ParamStore`] over nih-plug's `GuiContext`, used by A/B and Mutate.

use crate::ab::ParamStore;
use crate::patterns::PatternBank;
use nih_plug::prelude::{GuiContext, ParamPtr, Params};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

/// Writes parameters as host-visible gestures (begin/set/end), so A/B and
/// Mutate show up in the host's automation and undo like a knob move.
pub struct GuiParamStore<'a> {
    context: &'a dyn GuiContext,
    map: Vec<(String, ParamPtr)>,
    patterns: &'a PatternBank,
    wrote: &'a AtomicBool,
}

impl<'a> GuiParamStore<'a> {
    /// `params` is the plugin's top-level params, so A/B covers everything.
    /// `wrote` is set once a param is written. Allocates (GUI thread only).
    pub fn new(
        context: &'a dyn GuiContext,
        params: &dyn Params,
        patterns: &'a PatternBank,
        wrote: &'a AtomicBool,
    ) -> Self {
        Self {
            context,
            map: params
                .param_map()
                .into_iter()
                .map(|(id, ptr, _)| (id, ptr))
                .collect(),
            patterns,
            wrote,
        }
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
            if ptr.unmodulated_normalized_value() == normalized {
                return;
            }
            self.context.raw_begin_set_parameter(ptr);
            self.context.raw_set_parameter_normalized(ptr, normalized);
            self.context.raw_end_set_parameter(ptr);
            self.wrote.store(true, Ordering::Relaxed);
        }
    }

    fn patterns(&self) -> &PatternBank {
        self.patterns
    }
}
