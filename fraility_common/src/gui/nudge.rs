//! Telling the host that the project changed after an edit that is not a
//! param: patterns, the A/B slots and the window scale.
//!
//! nih-plug (pinned) has no call for this, but its VST3 and CLAP wrappers
//! pass every gesture on, so one is sent that writes a switch's own value
//! back. The switch is Dirt 2 Stereo Offset: two values, so the write is
//! exact in both wrappers, and a switch that is set and left alone, so an
//! automation point recorded by the write is unlikely to matter.
//!
//! The editor reports its own edits ([`Nudge::mark`]). It never compares
//! saved state, which the host may replace from another thread at any time.
//!
//! An action that also writes params (A/B, Mutate, Undo, presets) has told
//! the host already and gets no nudge.
//!
//! A written value is not readable at once: the CLAP wrapper, and the VST3
//! one while processing, apply it later, and a bypassed plugin in VST3 may
//! not apply it at all. So the editor remembers what it last wrote to the
//! switch and sends that until the audio thread has run and the param has
//! caught up.

use nih_plug::prelude::{GuiContext, ParamPtr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// Blocks the audio thread must publish after a write before the param is
/// believed: the first may have been under way when the write was made.
pub(super) const SETTLE_BEATS: u32 = 2;

/// A write to the switch that the param may not show yet.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Written {
    value: f32,
    /// The audio heartbeat when it was written.
    beat: u32,
}

impl Written {
    /// Whether the param, reading `current` at heartbeat `beat`, has it.
    fn caught_up(self, current: f32, beat: u32) -> bool {
        beat.wrapping_sub(self.beat) >= SETTLE_BEATS && current == self.value
    }
}

#[derive(Debug, Default)]
struct Inner {
    /// An edit waits for the pointer to be released.
    pending: bool,
    /// A param was written since the last release, so the host knows.
    told: bool,
    /// The audio heartbeat at the start of this frame.
    beat: u32,
    written: Option<Written>,
    switch: Option<ParamPtr>,
}

/// The editor's record of edits and of its writes to the switch. It lives in
/// [`super::UiScale`], which the closing editor can reach. Only GUI threads
/// take the lock; [`Nudge::forget`] does not, as a state load may run on the
/// audio thread.
#[derive(Debug, Default)]
pub struct Nudge {
    record: Mutex<Inner>,
    /// The state was replaced: the remembered write no longer counts.
    stale: AtomicBool,
}

impl Nudge {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        let mut record = self.record.lock().unwrap_or_else(|e| e.into_inner());
        if self.stale.swap(false, Ordering::Relaxed) {
            record.written = None;
        }
        record
    }

    /// Call at the start of every frame.
    pub(super) fn frame(&self, heartbeat: u32, switch: ParamPtr) {
        let mut n = self.inner();
        n.beat = heartbeat;
        n.switch = Some(switch);
        // SAFETY: the pointer comes from the plugin's live params, which
        // outlive the editor.
        let current = unsafe { switch.unmodulated_normalized_value() };
        if n.written.is_some_and(|w| w.caught_up(current, heartbeat)) {
            n.written = None;
        }
    }

    /// Something saved with the project that is not a param changed.
    pub(super) fn mark(&self) {
        self.inner().pending = true;
    }

    /// The editor wrote `normalized` to `param`.
    pub(super) fn wrote(&self, param: ParamPtr, normalized: f32) {
        let mut n = self.inner();
        n.told = true;
        if n.switch == Some(param) {
            n.written = Some(Written {
                value: normalized,
                beat: n.beat,
            });
        }
    }

    /// The host replaced the state: what the editor wrote no longer counts.
    /// Real-time safe.
    pub(super) fn forget(&self) {
        self.stale.store(true, Ordering::Relaxed);
    }

    /// Call at the end of every frame. Once no pointer button is held, sends
    /// the gesture for a marked edit that wrote no params.
    pub(super) fn flush(&self, pointer_down: bool, context: &dyn GuiContext) {
        if !pointer_down {
            self.send(context);
        }
    }

    /// Ends the current edit; also for an editor closing in the middle of it.
    pub(super) fn send(&self, context: &dyn GuiContext) {
        let mut n = self.inner();
        let pending = std::mem::take(&mut n.pending);
        let told = std::mem::take(&mut n.told);
        let (Some(switch), true) = (n.switch, pending && !told) else {
            return;
        };
        let written = n.written;
        drop(n);
        // SAFETY: as in `frame`; the GuiContext methods are made for this.
        unsafe {
            let value = written.map_or_else(|| switch.unmodulated_normalized_value(), |w| w.value);
            context.raw_begin_set_parameter(switch);
            context.raw_set_parameter_normalized(switch, value);
            context.raw_end_set_parameter(switch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::testing::{Gesture, RecordingContext};
    use nih_plug::prelude::{BoolParam, Param};

    fn sent(recorder: &RecordingContext) -> Vec<f32> {
        recorder
            .take()
            .into_iter()
            .filter_map(|g| match g {
                Gesture::Set(_, v) => Some(v),
                _ => None,
            })
            .collect()
    }

    /// A state load from the host replaces the editor's earlier write.
    #[test]
    fn a_host_state_load_drops_the_remembered_write() {
        let switch = BoolParam::new("Switch", false);
        let recorder = RecordingContext::default();
        let nudge = Nudge::default();
        nudge.frame(0, switch.as_ptr());
        nudge.wrote(switch.as_ptr(), 1.0);
        nudge.flush(false, &recorder);
        assert_eq!(sent(&recorder), [] as [f32; 0], "the write told the host");

        nudge.mark();
        nudge.flush(false, &recorder);
        assert_eq!(sent(&recorder), [1.0]);

        nudge.forget();
        nudge.mark();
        nudge.flush(false, &recorder);
        assert_eq!(sent(&recorder), [0.0]);
    }

    #[test]
    fn a_write_is_believed_until_the_audio_has_run_and_the_param_agrees() {
        let w = Written {
            value: 1.0,
            beat: u32::MAX,
        };
        assert!(!w.caught_up(1.0, u32::MAX), "no block since the write");
        assert!(!w.caught_up(1.0, 0), "one may have been under way");
        assert!(w.caught_up(1.0, 1));
        assert!(!w.caught_up(0.0, 100), "the param never took it");
    }
}
