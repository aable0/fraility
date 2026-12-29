//! Telling the host that the project changed after an edit that is not a
//! param: patterns, the A/B slots and the window scale.
//!
//! nih-plug (pinned) has no call for this, but its VST3 and CLAP wrappers
//! pass every gesture on, so one is sent that writes a switch's own value
//! back. The switch is Dirt 2 Stereo Offset: two values, so the write is
//! exact in both wrappers, and a switch that is set and left alone, so an
//! automation point recorded by the write is unlikely to matter.
//!
//! An action that also writes params (A/B, Mutate, Undo, presets) has told
//! the host already and gets no nudge. That is not just thrift: the CLAP
//! wrapper, and the VST3 one while processing, apply a write later, so
//! writing the switch's current value back could revert the action's own
//! write to it.

use nih_plug::prelude::{BoolParam, Param, ParamSetter};
use std::sync::atomic::{AtomicBool, Ordering};

/// GUI-only bookkeeping for one edit, from the first change to the pointer
/// release that completes it. Atomics only because the editor state must be
/// `Sync`.
#[derive(Debug, Default)]
pub struct Nudge {
    pending: AtomicBool,
    /// Set by [`super::GuiParamStore`] when it writes a param.
    pub(super) told: AtomicBool,
}

impl Nudge {
    /// Something saved with the project that is not a param changed.
    pub(super) fn mark(&self) {
        self.pending.store(true, Ordering::Relaxed);
    }

    /// Call at the end of every frame. Once no pointer button is held, sends
    /// the gesture for a marked edit that wrote no params.
    pub(super) fn flush(&self, pointer_down: bool, setter: &ParamSetter, switch: &BoolParam) {
        if pointer_down {
            return;
        }
        let pending = self.pending.swap(false, Ordering::Relaxed);
        if pending && !self.told.load(Ordering::Relaxed) {
            setter.begin_set_parameter(switch);
            setter.set_parameter(switch, switch.unmodulated_plain_value());
            setter.end_set_parameter(switch);
        }
        self.told.store(false, Ordering::Relaxed);
    }
}
