//! Headless editor harness for tests: a recording [`GuiContext`] and a
//! frame driver over a bare `egui::Context`, with synthetic pointer input.
//! No window or GPU is involved.

use nih_plug::prelude::{GuiContext, ParamPtr, PluginApi, PluginState};
use nih_plug_egui::egui::{
    pos2, vec2, Context, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect,
};
use std::collections::BTreeMap;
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
    size: (u32, u32),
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
            time: 0.0,
            events: Vec::new(),
            modifiers: Modifiers::NONE,
        }
    }

    pub fn screen(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(self.size.0 as f32, self.size.1 as f32))
    }

    /// Runs one frame with the queued input.
    pub fn frame(&mut self, mut ui: impl FnMut(&Context)) -> FullOutput {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(self.screen()),
            time: Some(self.time),
            modifiers: self.modifiers,
            events: std::mem::take(&mut self.events),
            ..RawInput::default()
        };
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

    /// A primary click (press and release on consecutive frames).
    pub fn click(&mut self, pos: Pos2, mut ui: impl FnMut(&Context)) {
        self.move_to(pos);
        self.frame(&mut ui);
        self.button(pos, PointerButton::Primary, true);
        self.frame(&mut ui);
        self.button(pos, PointerButton::Primary, false);
        self.frame(&mut ui);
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
}

/// A vertical drag path of `steps` points from `start`, `dy` px apart.
pub fn vertical_path(start: Pos2, dy: f32, steps: usize) -> Vec<Pos2> {
    (0..=steps)
        .map(|i| pos2(start.x, start.y + dy * i as f32))
        .collect()
}
