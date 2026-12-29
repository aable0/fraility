//! Window scale (75–200 %), persisted, and fitting the content to whatever
//! size the window really has.
//!
//! How nih_plug_egui / egui-baseview handle size (pinned de42101):
//! - The window opens at `EguiState::size()` logical pixels, and egui draws
//!   at a fixed `pixels_per_point` taken from the editor's scale factor
//!   (`set_scale_factor`, host-set, 1.0 on Linux and Windows by default).
//!   The factor cannot change while the window is open, and egui's zoom
//!   factor is not honoured by egui-baseview's renderer.
//! - Hosts size their frame from `Editor::size()` times their own factor.
//!
//! So [`ScaledEditor`] wraps the nih_plug_egui editor: the layout always
//! has the same base size in points, `size()` reports base × scale, and
//! the egui window opens with scale factor host × scale, so text and lines
//! are rasterized crisply at every scale. A new scale applies the next
//! time the editor opens (the editor says so). Every open also resets the
//! stored `editor-state` to the base size, so a project saved with an
//! older, smaller editor cannot reopen clipped.
//!
//! If the host or window manager still gives the window another size,
//! [`fit`] scales the content down to fit (or centres it in a larger
//! window) through an egui layer transform, which also maps the input.

use super::nudge::Nudge;
use nih_plug::params::persist::PersistentField;
use nih_plug::prelude::{Editor, GuiContext, ParamPtr, ParentWindowHandle};
use nih_plug_egui::egui::emath::TSTransform;
use nih_plug_egui::egui::{vec2, Rect, Vec2};
use nih_plug_egui::EguiState;
use std::any::Any;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// The window scales on offer, percent.
pub const SCALES: [u32; 5] = [75, 100, 125, 150, 200];
pub const DEFAULT_SCALE: u32 = 100;

/// Snaps any stored value to the nearest offered scale.
pub fn snap_scale(percent: u32) -> u32 {
    SCALES
        .iter()
        .copied()
        .min_by_key(|s| s.abs_diff(percent))
        .unwrap_or(DEFAULT_SCALE)
}

/// `base` logical pixels at `percent`.
pub fn scaled_size(base: (u32, u32), percent: u32) -> (u32, u32) {
    let k = percent as f32 / 100.0;
    (
        (base.0 as f32 * k).round() as u32,
        (base.1 as f32 * k).round() as u32,
    )
}

#[derive(Debug)]
struct ScaleInner {
    /// Chosen scale, percent (persisted).
    percent: AtomicU32,
    /// The scale the open window was created with.
    applied: AtomicU32,
    /// Knob drags with an open host gesture (GUI threads only, never the
    /// audio thread). Kept here because this is the one object both the
    /// drawing code and [`ScaledEditor`] share: when the window closes
    /// mid-drag, the editor ends them, so no host is left with a parameter
    /// held "touched".
    gestures: Mutex<Vec<ParamPtr>>,
    /// Edits not yet reported to the host; here for the same reason.
    nudge: Nudge,
}

/// The persisted window scale (`#[persist = "ui-scale"]`); clones share
/// it. Projects without it open at 100 %.
#[derive(Debug, Clone)]
pub struct UiScale(Arc<ScaleInner>);

impl Default for UiScale {
    fn default() -> Self {
        Self(Arc::new(ScaleInner {
            percent: AtomicU32::new(DEFAULT_SCALE),
            applied: AtomicU32::new(DEFAULT_SCALE),
            gestures: Mutex::new(Vec::new()),
            nudge: Nudge::default(),
        }))
    }
}

impl UiScale {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn percent(&self) -> u32 {
        self.0.percent.load(Ordering::Relaxed)
    }

    pub fn set_percent(&self, percent: u32) {
        self.0.percent.store(snap_scale(percent), Ordering::Relaxed);
    }

    /// The scale the open window shows.
    pub fn applied(&self) -> u32 {
        self.0.applied.load(Ordering::Relaxed)
    }

    fn set_applied(&self, percent: u32) {
        self.0.applied.store(percent, Ordering::Relaxed);
    }

    /// Whether a chosen scale waits for the editor to reopen.
    pub fn pending(&self) -> bool {
        self.percent() != self.applied()
    }

    pub(super) fn nudge(&self) -> &Nudge {
        &self.0.nudge
    }

    fn gestures(&self) -> std::sync::MutexGuard<'_, Vec<ParamPtr>> {
        self.0.gestures.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A drag opened a host gesture on `param`.
    pub fn gesture_opened(&self, param: ParamPtr) {
        let mut g = self.gestures();
        if !g.contains(&param) {
            g.push(param);
        }
    }

    /// The drag on `param` ended; `true` if the caller should send the end
    /// (`false` if the closing editor already did).
    pub fn gesture_closed(&self, param: ParamPtr) -> bool {
        let mut g = self.gestures();
        let open = g.iter().position(|p| *p == param);
        open.map(|i| g.swap_remove(i)).is_some()
    }

    /// Takes every gesture still open.
    pub fn take_open_gestures(&self) -> Vec<ParamPtr> {
        std::mem::take(&mut *self.gestures())
    }

    /// Ends every gesture still open through `context` (the editor closed
    /// mid-drag).
    pub fn end_open_gestures(&self, context: &dyn GuiContext) {
        for param in self.take_open_gestures() {
            // SAFETY: the pointer came from the plugin's live params, which
            // outlive the editor; `context` is the editor's own.
            unsafe { context.raw_end_set_parameter(param) };
        }
    }
}

/// The window handle [`ScaledEditor::spawn`] returns: closing it closes the
/// window, then ends any host gesture a drag left open.
struct ScaledWindow {
    inner: Option<Box<dyn Any + Send>>,
    scale: UiScale,
    context: Arc<dyn GuiContext>,
}

impl Drop for ScaledWindow {
    fn drop(&mut self) {
        drop(self.inner.take());
        self.scale.end_open_gestures(&*self.context);
        // Closed in the middle of a paint: its release will never come.
        self.scale.nudge().send(&*self.context);
    }
}

impl<'a> PersistentField<'a, u32> for UiScale {
    /// Only a state load comes here (the size buttons use `set_percent`),
    /// with the editor open or not.
    fn set(&self, new_value: u32) {
        self.set_percent(new_value);
        self.nudge().forget();
    }

    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&u32) -> R,
    {
        f(&self.percent())
    }
}

/// Puts `base` back into the stored editor size.
pub fn reset_editor_state(state: &Arc<EguiState>, base: (u32, u32)) {
    if state.size() != base {
        if let Ok(fresh) = Arc::try_unwrap(EguiState::from_size(base.0, base.1)) {
            PersistentField::set(state, fresh);
        }
    }
}

/// The nih_plug_egui editor with a user scale on top (see the module docs).
pub struct ScaledEditor {
    inner: Box<dyn Editor>,
    egui_state: Arc<EguiState>,
    scale: UiScale,
    base: (u32, u32),
    /// The host's own scale factor (f32 bits).
    host: AtomicU32,
}

impl ScaledEditor {
    pub fn new(
        inner: Box<dyn Editor>,
        egui_state: Arc<EguiState>,
        scale: UiScale,
        base: (u32, u32),
    ) -> Self {
        Self {
            inner,
            egui_state,
            scale,
            base,
            host: AtomicU32::new(1.0_f32.to_bits()),
        }
    }

    fn host(&self) -> f32 {
        f32::from_bits(self.host.load(Ordering::Relaxed))
    }
}

impl Editor for ScaledEditor {
    fn spawn(
        &self,
        parent: ParentWindowHandle,
        context: Arc<dyn GuiContext>,
    ) -> Box<dyn Any + Send> {
        reset_editor_state(&self.egui_state, self.base);
        let percent = self.scale.percent();
        self.scale.set_applied(percent);
        // macOS keeps the system scale (nih_plug_egui's own handling).
        #[cfg(not(target_os = "macos"))]
        self.inner
            .set_scale_factor(self.host() * percent as f32 / 100.0);
        // Nothing can be open from an earlier window (it ended its own).
        self.scale.take_open_gestures();
        Box::new(ScaledWindow {
            inner: Some(self.inner.spawn(parent, context.clone())),
            scale: self.scale.clone(),
            context,
        })
    }

    fn size(&self) -> (u32, u32) {
        if cfg!(target_os = "macos") {
            return self.base;
        }
        let percent = if self.egui_state.is_open() {
            self.scale.applied()
        } else {
            self.scale.percent()
        };
        scaled_size(self.base, percent)
    }

    fn set_scale_factor(&self, factor: f32) -> bool {
        if self.egui_state.is_open() || !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        self.host.store(factor.to_bits(), Ordering::Relaxed);
        true
    }

    fn param_value_changed(&self, id: &str, normalized_value: f32) {
        self.inner.param_value_changed(id, normalized_value);
    }

    fn param_modulation_changed(&self, id: &str, modulation_offset: f32) {
        self.inner.param_modulation_changed(id, modulation_offset);
    }

    fn param_values_changed(&self) {
        // The host loaded a state (or undid one).
        self.scale.nudge().forget();
        self.inner.param_values_changed();
    }
}

/// The transform that shows a `design`-sized layout in `screen`: identity
/// when they match, scaled down to fit when the window is smaller, centred
/// when it is larger.
pub fn fit(screen: Rect, design: Vec2) -> TSTransform {
    let size = screen.size();
    if (size - design).abs().max_elem() < 0.5 {
        return TSTransform::new(screen.min.to_vec2(), 1.0);
    }
    let k = (size.x / design.x).min(size.y / design.y).clamp(0.05, 1.0);
    let offset = screen.min.to_vec2() + (size - design * k) * 0.5;
    TSTransform::new(
        vec2(offset.x.max(screen.min.x), offset.y.max(screen.min.y)),
        k,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use nih_plug_egui::egui::pos2;

    #[test]
    fn scales_snap_and_size_the_window() {
        assert_eq!(snap_scale(0), 75);
        assert_eq!(snap_scale(110), 100);
        assert_eq!(snap_scale(140), 150);
        assert_eq!(snap_scale(999), 200);
        assert_eq!(scaled_size((1428, 646), 75), (1071, 485));
        assert_eq!(scaled_size((1428, 646), 200), (2856, 1292));
    }

    #[test]
    fn scale_persists_and_pends_until_reopen() {
        let s = UiScale::new();
        assert_eq!(s.percent(), 100);
        // What `#[persist]` does: serialize the mapped value, set it back.
        let json = serde_json::to_string(&s.map(|v| *v)).unwrap();
        PersistentField::set(&s, 150);
        assert!(s.pending());
        PersistentField::set(&s, serde_json::from_str::<u32>(&json).unwrap());
        assert_eq!(s.percent(), 100);
        // Junk from a hand-edited project still lands on a real scale.
        PersistentField::set(&s, 333);
        assert_eq!(s.percent(), 200);
        s.set_percent(126);
        assert_eq!(s.percent(), 125);
    }

    #[test]
    fn an_old_smaller_editor_state_is_reset_to_the_base_size() {
        // A 0.1-era project stored 1158 x 452.
        let state: Arc<EguiState> = EguiState::from_size(100, 100);
        let old: EguiState = serde_json::from_str(r#"{"size":[1158,452]}"#).unwrap();
        PersistentField::set(&state, old);
        assert_eq!(state.size(), (1158, 452));
        reset_editor_state(&state, (1428, 646));
        assert_eq!(state.size(), (1428, 646));
    }

    /// The window handle a host drops when it closes the editor ends a
    /// drag's open gesture, once.
    #[test]
    fn dropping_the_window_ends_an_open_drag_gesture() {
        use crate::gui::testing::{Gesture, RecordingContext};
        use nih_plug::prelude::{FloatParam, FloatRange, Param};
        let drive = FloatParam::new("Drive", 0.5, FloatRange::Linear { min: 0.0, max: 1.0 });
        let scale = UiScale::new();
        let recorder = Arc::new(RecordingContext::default());
        scale.gesture_opened(drive.as_ptr());
        scale.gesture_opened(drive.as_ptr());
        drop(ScaledWindow {
            inner: None,
            scale: scale.clone(),
            context: recorder.clone(),
        });
        let log = recorder.take();
        assert!(
            matches!(log.as_slice(), [Gesture::End(n)] if n == "Drive"),
            "{log:?}"
        );
        assert!(!scale.gesture_closed(drive.as_ptr()), "already ended");
    }

    #[test]
    fn dropping_the_window_mid_paint_still_tells_the_host() {
        use crate::gui::testing::{Gesture, RecordingContext};
        use nih_plug::prelude::{BoolParam, Param};
        let switch = BoolParam::new("Switch", false);
        let scale = UiScale::new();
        let recorder = Arc::new(RecordingContext::default());
        // A frame with the button held: the edit is marked, not yet sent.
        scale.nudge().frame(0, switch.as_ptr());
        scale.nudge().mark();
        scale.nudge().flush(true, &*recorder);
        assert_eq!(recorder.take(), []);
        let window = || ScaledWindow {
            inner: None,
            scale: scale.clone(),
            context: recorder.clone(),
        };
        drop(window());
        assert_eq!(
            recorder.take(),
            [
                Gesture::Begin("Switch".into()),
                Gesture::Set("Switch".into(), 0.0),
                Gesture::End("Switch".into()),
            ]
        );
        drop(window());
        assert_eq!(recorder.take(), [], "sent once");
    }

    /// Fault: a state loaded while the editor was closed left the editor's
    /// remembered write in place, so the next nudge sent it over the loaded
    /// value.
    #[test]
    fn a_state_load_drops_the_remembered_write_without_an_editor() {
        use crate::gui::testing::{Gesture, RecordingContext};
        use nih_plug::prelude::{BoolParam, Param};
        let switch = BoolParam::new("Switch", false);
        let scale = UiScale::new();
        let recorder = RecordingContext::default();
        let nudged = || {
            scale.nudge().mark();
            scale.nudge().flush(false, &recorder);
            recorder.take().into_iter().find_map(|g| match g {
                Gesture::Set(_, v) => Some(v),
                _ => None,
            })
        };
        // A write the param (still 0) has not taken.
        scale.nudge().frame(0, switch.as_ptr());
        scale.nudge().wrote(switch.as_ptr(), 1.0);
        scale.nudge().flush(false, &recorder);

        // The user's own window-scale change is not a state load.
        scale.set_percent(150);
        assert_eq!(nudged(), Some(1.0));

        PersistentField::set(&scale, 150);
        assert_eq!(nudged(), Some(0.0));
    }

    #[test]
    fn fit_scales_down_or_centres() {
        let design = vec2(1000.0, 500.0);
        let same = fit(Rect::from_min_size(pos2(0.0, 0.0), design), design);
        assert_eq!((same.scaling, same.translation), (1.0, vec2(0.0, 0.0)));
        let small = fit(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 500.0)),
            design,
        );
        assert!((small.scaling - 0.8).abs() < 1e-6);
        assert!((small.translation.y - 50.0).abs() < 1e-4);
        let big = fit(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 700.0)),
            design,
        );
        assert_eq!(big.scaling, 1.0);
        assert_eq!(big.translation, vec2(100.0, 100.0));
    }
}
