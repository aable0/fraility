//! Headless tests of the shared editor: layout fits, and knob, step-paint,
//! A/B and Mutate interactions produce the expected host gestures and
//! pattern changes.

use fraility_common::ab::AbSlot;
use fraility_common::gui::testing::{vertical_path, Gesture, Harness, RecordingContext};
use fraility_common::gui::{self, EditorLayout, EditorSpec, EditorState};
use fraility_common::{FeedWriter, UiFeed, WallParams};
use fraility_dsp::{EngineReport, PatternSlot, StepMode, STEPS};
use nih_plug::prelude::*;
use nih_plug_egui::egui::{pos2, Context, PointerButton, Pos2};
use std::sync::Arc;

#[derive(Params)]
struct TestParams {
    #[nested(group = "Wall")]
    wall: WallParams,
}

struct Rig {
    params: TestParams,
    feed: Arc<UiFeed>,
    recorder: RecordingContext,
    state: EditorState,
    source_w: f32,
    /// Makes the source panel deliberately too tall (overflow self-check).
    oversized_source: bool,
}

impl Rig {
    fn new(source_w: f32) -> Self {
        Self {
            params: TestParams {
                wall: WallParams::default(),
            },
            feed: UiFeed::new(),
            recorder: RecordingContext::default(),
            state: EditorState::default(),
            source_w,
            oversized_source: false,
        }
    }

    fn layout(&self) -> EditorLayout {
        EditorLayout::new(self.source_w)
    }

    fn harness(&mut self) -> Harness {
        let state = &mut self.state;
        Harness::new(gui::window_size(self.source_w), |ctx| {
            gui::build(ctx, state)
        })
    }

    /// The per-frame editor closure.
    fn ui(&mut self) -> impl FnMut(&Context) + '_ {
        let Self {
            params,
            feed,
            recorder,
            state,
            source_w,
            oversized_source,
        } = self;
        move |ctx| {
            let setter = ParamSetter::new(&*recorder);
            let spec = EditorSpec {
                title: "FRAILITY TEST",
                source_title: "SOURCE",
                source_width: *source_w,
                params: &*params,
                wall: &params.wall,
                feed,
            };
            gui::draw(
                ctx,
                &setter,
                state,
                &spec,
                |ui| {
                    ui.label("SRC");
                    if *oversized_source {
                        ui.add_space(gui::editor::STAGE_H * 2.0);
                    }
                },
                |ui| {
                    ui.label("DROP");
                },
            );
        }
    }
}

/// Fills the feed with every kind of column the scope fractures on.
fn feed_everything(feed: &Arc<UiFeed>) {
    let mut w = FeedWriter::new(feed.clone());
    w.initialize(48_000.0);
    let sig: Vec<f32> = (0..512).map(|i| (i as f32 * 0.05).sin() * 1.2).collect();
    for (k, mode) in StepMode::ALL.iter().cycle().take(12).enumerate() {
        let report = EngineReport {
            step: (k % STEPS) as u8,
            step_mode: *mode,
            gain_reduction_db: (k % 3) as f32 * 4.0,
            peak: [1.0, 0.7],
            ..Default::default()
        };
        w.push(&sig, &sig, &report);
    }
}

fn knob_center(cell_left: f32, row_top: f32) -> Pos2 {
    pos2(cell_left + 28.0, row_top + 32.0)
}

#[test]
fn renders_both_layouts_without_overflow() {
    for source_w in [gui::SYNTH_SOURCE_W, gui::FX_SOURCE_W] {
        let mut rig = Rig::new(source_w);
        feed_everything(&rig.feed);
        let mut h = rig.harness();
        let screen = h.screen();
        let mut ui = rig.ui();
        for _ in 0..4 {
            h.frame(&mut ui);
        }
        drop(ui);
        assert!(
            rig.state.overflowing().is_empty(),
            "overflowing panels at {source_w}: {:?}",
            rig.state.overflowing()
        );
        assert!(screen.expand(0.5).contains_rect(h.ctx.used_rect()));
        assert!(
            rig.recorder.take().is_empty(),
            "drawing alone sent gestures"
        );
    }
}

#[test]
fn overflow_detection_catches_a_spilling_panel() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    rig.oversized_source = true;
    let mut h = rig.harness();
    let mut ui = rig.ui();
    h.frame(&mut ui);
    drop(ui);
    assert_eq!(rig.state.overflowing(), ["SOURCE".to_string()]);
}

#[test]
fn knob_drag_is_one_gesture_and_double_click_resets() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let inner = EditorLayout::inner(rig.layout().stages[1]); // Dirt 1
    let row_top = inner.top() + 11.0 + 2.0 + 18.0 + 2.0;
    let drive = knob_center(inner.left(), row_top);
    let mix = knob_center(inner.left() + 58.0, row_top);
    let mut h = rig.harness();
    let mut ui = rig.ui();

    h.drag(
        PointerButton::Primary,
        &vertical_path(drive, -8.0, 10),
        &mut ui,
    );
    drop(ui);
    let log = rig.recorder.take();
    assert_eq!(log.first(), Some(&Gesture::Begin("Dirt 1 Drive".into())));
    assert_eq!(log.last(), Some(&Gesture::End("Dirt 1 Drive".into())));
    let sets: Vec<f32> = log
        .iter()
        .filter_map(|g| match g {
            Gesture::Set(name, v) if name == "Dirt 1 Drive" => Some(*v),
            _ => None,
        })
        .collect();
    assert!(sets.len() >= 5, "{log:?}");
    assert!(
        sets.windows(2).all(|w| w[1] > w[0]),
        "drag up must raise: {sets:?}"
    );
    let begins = log
        .iter()
        .filter(|g| matches!(g, Gesture::Begin(_)))
        .count();
    assert_eq!(begins, 1, "{log:?}");

    let mut ui = rig.ui();
    h.double_click(mix, &mut ui);
    drop(ui);
    let default = rig.params.wall.dirt1.mix.default_normalized_value();
    assert_eq!(
        rig.recorder.take(),
        vec![
            Gesture::Begin("Dirt 1 Mix".into()),
            Gesture::Set("Dirt 1 Mix".into(), default),
            Gesture::End("Dirt 1 Mix".into()),
        ]
    );
}

#[test]
fn step_painting_latches_the_pressed_mode() {
    let mut rig = Rig::new(gui::SYNTH_SOURCE_W);
    let steps = rig.layout().steps();
    let w = steps.width() / STEPS as f32;
    let at = |i: usize| pos2(steps.left() + w * (i as f32 + 0.5), steps.center().y);
    let bank = |rig: &Rig| {
        rig.params
            .wall
            .patterns
            .pattern(PatternSlot::A)
            .map(|s| s.mode)
    };
    let before = bank(&rig);
    assert!(before.iter().all(|m| *m == StepMode::FullWall));

    let mut h = rig.harness();
    let mut ui = rig.ui();
    // Press on step 3 (Full Wall -> Dead Silence), drag through to 7,
    // jumping over 5 in one frame.
    h.drag(
        PointerButton::Primary,
        &[at(3), at(4), at(6), at(7)],
        &mut ui,
    );
    drop(ui);
    let after = bank(&rig);
    for (i, m) in after.iter().enumerate() {
        let want = if (3..=7).contains(&i) {
            StepMode::DeadSilence
        } else {
            StepMode::FullWall
        };
        assert_eq!(*m, want, "step {i}");
    }

    // Right-drag erases back to Full Wall.
    let mut ui = rig.ui();
    h.drag(PointerButton::Secondary, &[at(5), at(6)], &mut ui);
    drop(ui);
    let erased = bank(&rig);
    assert_eq!(erased[4], StepMode::DeadSilence);
    assert_eq!(erased[5], StepMode::FullWall);
    assert_eq!(erased[6], StepMode::FullWall);
    assert_eq!(erased[7], StepMode::DeadSilence);
    assert!(rig.recorder.take().is_empty(), "steps are not params");
}

#[test]
fn ab_toggle_and_mutate_buttons() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let controls = rig.layout().controls();
    let cells_y = controls.top() + 11.0 + 2.0 + 9.0;
    let b_cell = pos2(controls.left() + 42.0, cells_y);
    let mutate = pos2(controls.left() + 168.0, cells_y);
    assert_eq!(rig.params.wall.ab.active(), AbSlot::A);

    let mut h = rig.harness();
    let mut ui = rig.ui();
    h.click(b_cell, &mut ui);
    drop(ui);
    assert_eq!(rig.params.wall.ab.active(), AbSlot::B);
    rig.recorder.take();

    let before = rig.params.wall.patterns.bits();
    let mut ui = rig.ui();
    h.click(mutate, &mut ui);
    drop(ui);
    let gestures = rig.recorder.take();
    let changed_steps = rig.params.wall.patterns.bits() != before;
    assert!(changed_steps, "Mutate flips 2–4 steps");
    assert!(
        gestures.iter().all(|g| match g {
            Gesture::Begin(n) | Gesture::End(n) | Gesture::Set(n, _) => !n.is_empty(),
        }),
        "{gestures:?}"
    );
    assert!(!gestures.is_empty(), "Mutate moves drives as host gestures");
}
