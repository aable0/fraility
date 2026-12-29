//! Headless editor harness for tests: a recording [`GuiContext`] and a
//! frame driver over a bare `egui::Context`, with synthetic pointer input.
//! No window or GPU is involved.

use super::widgets::{reached, record_reach};
use nih_plug::prelude::{GuiContext, ParamPtr, Params, PluginApi, PluginState};
use nih_plug_egui::egui::{
    pos2, vec2, Context, Event, FullOutput, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2,
    RawInput, Rect, Vec2,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// One host-facing parameter call, by param name.
#[derive(Debug, Clone, PartialEq)]
pub enum Gesture {
    Begin(String),
    Set(String, f32),
    End(String),
}

/// A `GuiContext` that records gestures instead of applying them.
#[derive(Default)]
pub struct RecordingContext {
    log: Mutex<Vec<Gesture>>,
}

impl RecordingContext {
    /// Takes the recorded gestures.
    pub fn take(&self) -> Vec<Gesture> {
        self.log
            .lock()
            .map(|mut l| std::mem::take(&mut *l))
            .unwrap_or_default()
    }

    fn push(&self, g: Gesture) {
        if let Ok(mut l) = self.log.lock() {
            l.push(g);
        }
    }
}

impl GuiContext for RecordingContext {
    fn plugin_api(&self) -> PluginApi {
        PluginApi::Clap
    }

    fn request_resize(&self) -> bool {
        false
    }

    unsafe fn raw_begin_set_parameter(&self, param: ParamPtr) {
        self.push(Gesture::Begin(unsafe { param.name() }.to_owned()));
    }

    unsafe fn raw_set_parameter_normalized(&self, param: ParamPtr, normalized: f32) {
        self.push(Gesture::Set(unsafe { param.name() }.to_owned(), normalized));
    }

    unsafe fn raw_end_set_parameter(&self, param: ParamPtr) {
        self.push(Gesture::End(unsafe { param.name() }.to_owned()));
    }

    fn get_state(&self) -> PluginState {
        PluginState {
            version: String::new(),
            params: BTreeMap::new(),
            fields: BTreeMap::new(),
        }
    }

    fn set_state(&self, _state: PluginState) {}
}

/// Drives an `egui::Context` frame by frame at 60 fps.
pub struct Harness {
    pub ctx: Context,
    /// Window size in physical pixels.
    size: (u32, u32),
    /// Physical pixels per point (the window scale).
    pub pixels_per_point: f32,
    time: f64,
    events: Vec<Event>,
    pub modifiers: Modifiers,
}

impl Harness {
    /// `build` runs once, like the editor's build callback.
    pub fn new(size: (u32, u32), build: impl FnOnce(&Context)) -> Self {
        let ctx = Context::default();
        build(&ctx);
        Self {
            ctx,
            size,
            pixels_per_point: 1.0,
            time: 0.0,
            events: Vec::new(),
            modifiers: Modifiers::NONE,
        }
    }

    /// A window of `size` physical pixels at `pixels_per_point`, like the
    /// plugin window at a scale above 100 %.
    pub fn scaled(size: (u32, u32), pixels_per_point: f32, build: impl FnOnce(&Context)) -> Self {
        let mut h = Self::new(size, build);
        h.pixels_per_point = pixels_per_point;
        h
    }

    /// The window in points.
    pub fn screen(&self) -> Rect {
        Rect::from_min_size(
            Pos2::ZERO,
            vec2(self.size.0 as f32, self.size.1 as f32) / self.pixels_per_point,
        )
    }

    /// Resizes the window (a host or window manager forcing a size).
    pub fn resize(&mut self, size: (u32, u32)) {
        self.size = size;
    }

    /// Runs one frame with the queued input.
    pub fn frame(&mut self, mut ui: impl FnMut(&Context)) -> FullOutput {
        self.time += 1.0 / 60.0;
        let mut input = RawInput {
            screen_rect: Some(self.screen()),
            time: Some(self.time),
            modifiers: self.modifiers,
            events: std::mem::take(&mut self.events),
            ..RawInput::default()
        };
        if let Some(v) = input.viewports.get_mut(&input.viewport_id) {
            v.native_pixels_per_point = Some(self.pixels_per_point);
        }
        self.ctx.run(input, |ctx| ui(ctx))
    }

    pub fn move_to(&mut self, pos: Pos2) {
        self.events.push(Event::PointerMoved(pos));
    }

    pub fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) {
        self.events.push(Event::PointerMoved(pos));
        self.events.push(Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: self.modifiers,
        });
    }

    /// Press, drag through `path` (one frame per point), release.
    pub fn drag(&mut self, button: PointerButton, path: &[Pos2], mut ui: impl FnMut(&Context)) {
        let Some((&first, rest)) = path.split_first() else {
            return;
        };
        self.move_to(first);
        self.frame(&mut ui);
        self.button(first, button, true);
        self.frame(&mut ui);
        let mut last = first;
        for &p in rest {
            self.move_to(p);
            self.frame(&mut ui);
            last = p;
        }
        self.button(last, button, false);
        self.frame(&mut ui);
        self.frame(&mut ui);
    }

    /// Scrolls `notches` wheel lines over `pos` (positive = up).
    pub fn wheel(&mut self, pos: Pos2, notches: f32, mut ui: impl FnMut(&Context)) {
        self.move_to(pos);
        self.frame(&mut ui);
        self.events.push(Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: Vec2::new(0.0, notches),
            modifiers: self.modifiers,
        });
        self.frame(&mut ui);
    }

    /// Presses and releases `key`.
    pub fn key(&mut self, key: Key, mut ui: impl FnMut(&Context)) {
        for pressed in [true, false] {
            self.events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: self.modifiers,
            });
            self.frame(&mut ui);
        }
    }

    /// Types `text` into the focused field.
    pub fn type_text(&mut self, text: &str, mut ui: impl FnMut(&Context)) {
        self.events.push(Event::Text(text.to_owned()));
        self.frame(&mut ui);
    }

    /// Pastes `text` into the focused field.
    pub fn paste(&mut self, text: &str, mut ui: impl FnMut(&Context)) {
        self.events.push(Event::Paste(text.to_owned()));
        self.frame(&mut ui);
    }

    /// A primary click (press and release on consecutive frames).
    pub fn click(&mut self, pos: Pos2, mut ui: impl FnMut(&Context)) {
        self.move_to(pos);
        self.frame(&mut ui);
        self.button(pos, PointerButton::Primary, true);
        self.frame(&mut ui);
        self.button(pos, PointerButton::Primary, false);
        self.frame(&mut ui);
    }

    /// Clicks the button drawn with `label` (needs `record_reach` once).
    pub fn press(&mut self, label: &str, mut ui: impl FnMut(&Context)) {
        record_reach(&self.ctx);
        self.frame(&mut ui);
        let at = reached(&self.ctx).button(label);
        let at = at.unwrap_or_else(|| panic!("{label} is not on screen"));
        self.click(at.center(), ui);
    }

    /// Two quick clicks, then an idle frame.
    pub fn double_click(&mut self, pos: Pos2, mut ui: impl FnMut(&Context)) {
        self.move_to(pos);
        self.frame(&mut ui);
        for _ in 0..2 {
            self.button(pos, PointerButton::Primary, true);
            self.frame(&mut ui);
            self.button(pos, PointerButton::Primary, false);
            self.frame(&mut ui);
        }
        self.frame(&mut ui);
    }

    /// A secondary (right) click.
    pub fn right_click(&mut self, pos: Pos2, mut ui: impl FnMut(&Context)) {
        self.move_to(pos);
        self.frame(&mut ui);
        self.button(pos, PointerButton::Secondary, true);
        self.frame(&mut ui);
        self.button(pos, PointerButton::Secondary, false);
        self.frame(&mut ui);
        self.frame(&mut ui);
    }
}

/// A preset folder of a test's own, removed afterwards. Editor tests must
/// never use the user's real one; a default `EditorState` has none at all.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn create() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fraility-editor-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A vertical drag path of `steps` points from `start`, `dy` px apart.
pub fn vertical_path(start: Pos2, dy: f32, steps: usize) -> Vec<Pos2> {
    (0..=steps)
        .map(|i| pos2(start.x, start.y + dy * i as f32))
        .collect()
}

/// Panics unless every param in `params` was drawn (since
/// [`super::widgets::record_reach`]) inside `screen` with a tooltip that
/// says something.
pub fn assert_every_param_reached(ctx: &Context, params: &dyn Params, screen: Rect) {
    let reach = super::widgets::reached(ctx);
    assert!(reach.on, "call record_reach first");
    for (id, ptr, _) in params.param_map() {
        // SAFETY: the params outlive this call.
        let name = unsafe { ptr.name() };
        let Some((_, help, rect)) = reach.seen.iter().find(|(n, ..)| n == name) else {
            panic!("{id} ({name}) is not on screen");
        };
        assert!(help.len() > 12, "{id}: tooltip {help:?}");
        assert!(screen.expand(0.5).contains_rect(*rect), "{id} at {rect:?}");
    }
}
