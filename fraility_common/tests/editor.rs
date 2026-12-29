//! Headless tests of the shared editor: every scale and forced window size
//! fits, every param is reachable with a tooltip, and knobs, the
//! sequencer, A/B, Mutate, Undo and the preset menus do what they say.

use fraility_common::ab::AbSlot;
use fraility_common::gui::scale::{fit, SCALES};
use fraility_common::gui::testing::{vertical_path, Gesture, Harness, RecordingContext};
use fraility_common::gui::widgets::{reached, record_reach, Reach};
use fraility_common::gui::{self, EditorLayout, EditorSpec, EditorState, EngineStatus, UiScale};
use fraility_common::presets::Voicing;
use fraility_common::{FeedWriter, UiFeed, WallParams};
use fraility_dsp::{EngineReport, PatternSlot, StepMode, STEPS};
use nih_plug::params::persist::PersistentField;
use nih_plug::prelude::*;
use nih_plug_egui::egui::{pos2, vec2, Context, Key, PointerButton, Pos2, Rect};
use std::sync::Arc;

#[derive(Params)]
struct TestParams {
    #[nested(group = "Wall")]
    wall: WallParams,
}

struct Rig {
    params: TestParams,
    feed: Arc<UiFeed>,
    status: EngineStatus,
    scale: UiScale,
    recorder: RecordingContext,
    state: EditorState,
    source_w: f32,
    /// Makes the source panel deliberately too tall (overflow self-check).
    oversized_source: bool,
    /// The host loads state while each frame is being drawn.
    host_loads: bool,
}

impl Rig {
    fn new(source_w: f32) -> Self {
        Self {
            params: TestParams {
                wall: WallParams::default(),
            },
            feed: UiFeed::new(),
            status: EngineStatus::default(),
            scale: UiScale::default(),
            recorder: RecordingContext::default(),
            state: EditorState::default(),
            source_w,
            oversized_source: false,
            host_loads: false,
        }
    }

    fn design(&self) -> (u32, u32) {
        gui::window_size(self.source_w)
    }

    fn harness(&mut self) -> Harness {
        let state = &mut self.state;
        let h = Harness::new(gui::window_size(self.source_w), |ctx| {
            gui::build(ctx, state)
        });
        record_reach(&h.ctx);
        h
    }

    /// The per-frame editor closure.
    fn ui(&mut self) -> impl FnMut(&Context) + '_ {
        let Self {
            params,
            feed,
            status,
            scale,
            recorder,
            state,
            source_w,
            oversized_source,
            host_loads,
        } = self;
        move |ctx| {
            let setter = ParamSetter::new(&*recorder);
            let extra = |_: &Voicing| Vec::new();
            let spec = EditorSpec {
                title: "FRAILITY TEST",
                source_title: "SOURCE",
                source_width: *source_w,
                params: &*params,
                wall: &params.wall,
                feed,
                status,
                scale,
                sidechain: None,
                preset_extra: &extra,
            };
            gui::draw(
                ctx,
                &setter,
                state,
                &spec,
                |ui| {
                    ui.label("SRC");
                    if *host_loads {
                        // After the frame began, before the sequencer draws.
                        params.wall.patterns.cycle_step(PatternSlot::A, 15);
                    }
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

    /// Draws one frame and returns where everything is.
    fn reach(&mut self, h: &mut Harness) -> Reach {
        let mut ui = self.ui();
        h.frame(&mut ui);
        reached(&h.ctx)
    }

    fn pattern(&self) -> [fraility_dsp::Step; STEPS] {
        self.params.wall.patterns.pattern(PatternSlot::A)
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

fn sets_of(log: &[Gesture], name: &str) -> Vec<f32> {
    log.iter()
        .filter_map(|g| match g {
            Gesture::Set(n, v) if n == name => Some(*v),
            _ => None,
        })
        .collect()
}

#[test]
fn every_scale_and_forced_size_fits() {
    for source_w in [gui::SYNTH_SOURCE_W, gui::FX_SOURCE_W] {
        let mut rig = Rig::new(source_w);
        feed_everything(&rig.feed);
        let design = rig.design();
        // The window the scaled editor opens: base x scale physical pixels
        // at scale pixels per point, so egui still sees the design in points.
        let mut cases: Vec<((u32, u32), f32)> = SCALES
            .iter()
            .map(|s| (gui::scale::scaled_size(design, *s), *s as f32 / 100.0))
            .collect();
        // Sizes a tiling window manager or host might force.
        cases.extend([
            ((900, 500), 1.0),
            ((1920, 1080), 1.0),
            ((design.0, 400), 1.0),
        ]);
        for (size, ppp) in cases {
            let state = &mut rig.state;
            let mut h = Harness::scaled(size, ppp, |ctx| gui::build(ctx, state));
            let screen = h.screen();
            let mut ui = rig.ui();
            for _ in 0..3 {
                h.frame(&mut ui);
            }
            drop(ui);
            assert!(
                rig.state.overflowing().is_empty(),
                "{size:?} @ {ppp}: overflowing {:?}",
                rig.state.overflowing()
            );
            // The content (design rect, through the fit transform) is
            // inside the window, and filled at least one way.
            let t = fit(screen, vec2(design.0 as f32, design.1 as f32));
            let full = Rect::from_min_size(Pos2::ZERO, vec2(design.0 as f32, design.1 as f32));
            let shown = t.mul_rect(full);
            assert!(
                screen.expand(0.5).contains_rect(shown),
                "{size:?}: {shown:?}"
            );
            // A smaller window shrinks the content to fit one side; a
            // larger one centres it at full size.
            let fills = (shown.width() - screen.width()).abs() < 1.0
                || (shown.height() - screen.height()).abs() < 1.0;
            let centred = (shown.center() - screen.center()).length() < 1.0
                && (shown.width() - full.width()).abs() < 1.0;
            assert!(fills || centred, "{size:?}: {shown:?} in {screen:?}");
            assert!(
                rig.recorder.take().is_empty(),
                "drawing alone sent gestures"
            );
        }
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
fn every_wall_param_is_reachable_with_a_tooltip() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let screen = h.screen();
    for (_, ptr, _) in rig.params.param_map() {
        let name = unsafe { ptr.name() };
        let found = reach.seen.iter().find(|(n, ..)| n == name);
        let Some((_, help, rect)) = found else {
            panic!("{name} is not on screen");
        };
        assert!(help.len() > 12, "{name}: tooltip {help:?}");
        assert!(screen.contains_rect(*rect), "{name} at {rect:?}");
    }
}

#[test]
fn knob_drag_wheel_reset_and_typed_entry() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let drive = reach.param("Dirt 1 Drive").expect("drive").center();
    let mix = reach.param("Dirt 1 Mix").expect("mix").center();
    let voices = reach.param("Reverb Size").expect("size").center();

    // Drag: one gesture, rising.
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
    let sets = sets_of(&log, "Dirt 1 Drive");
    assert!(sets.len() >= 5, "{log:?}");
    assert!(
        sets.windows(2).all(|w| w[1] > w[0]),
        "drag up must raise: {sets:?}"
    );
    assert_eq!(
        log.iter()
            .filter(|g| matches!(g, Gesture::Begin(_)))
            .count(),
        1
    );

    // Double-click resets.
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

    // Wheel: one notch up raises by a coarse step, Shift by a fine one.
    let now = rig.params.wall.reverb_size.unmodulated_normalized_value();
    let mut ui = rig.ui();
    h.wheel(voices, 1.0, &mut ui);
    drop(ui);
    let coarse = sets_of(&rig.recorder.take(), "Reverb Size");
    assert_eq!(coarse.len(), 1);
    assert!(coarse[0] > now);
    h.modifiers.shift = true;
    let mut ui = rig.ui();
    h.wheel(voices, 1.0, &mut ui);
    drop(ui);
    h.modifiers.shift = false;
    let fine = sets_of(&rig.recorder.take(), "Reverb Size");
    assert_eq!(fine.len(), 1);
    assert!(
        fine[0] - now < coarse[0] - now,
        "fine {fine:?} coarse {coarse:?}"
    );

    // Right-click, type, Enter.
    let mut ui = rig.ui();
    h.right_click(mix, &mut ui);
    h.type_text("40", &mut ui);
    h.key(Key::Enter, &mut ui);
    drop(ui);
    let want = rig
        .params
        .wall
        .dirt1
        .mix
        .string_to_normalized_value("40")
        .expect("parses");
    assert_eq!(sets_of(&rig.recorder.take(), "Dirt 1 Mix"), vec![want]);

    // Escape cancels.
    let mut ui = rig.ui();
    h.right_click(mix, &mut ui);
    h.type_text("90", &mut ui);
    h.key(Key::Escape, &mut ui);
    drop(ui);
    assert!(rig.recorder.take().is_empty());
}

#[test]
fn brush_painting_level_drawing_and_the_step_editor() {
    let mut rig = Rig::new(gui::SYNTH_SOURCE_W);
    let seq = EditorLayout::new(rig.source_w).seq();
    let mut h = rig.harness();
    assert!(rig.pattern().iter().all(|s| s.mode == StepMode::FullWall));

    // The default brush (Stutter) paints 3..=7 in one drag.
    let mut ui = rig.ui();
    let path: Vec<Pos2> = [3, 4, 6, 7]
        .iter()
        .map(|i| seq.cell_center(seq.modes, *i))
        .collect();
    h.drag(PointerButton::Primary, &path, &mut ui);
    drop(ui);
    for (i, s) in rig.pattern().iter().enumerate() {
        let want = if (3..=7).contains(&i) {
            StepMode::Stutter
        } else {
            StepMode::FullWall
        };
        assert_eq!(s.mode, want, "step {i}");
    }

    assert_nudges(&rig, 1, "drag paint");
    // Pick the Swell brush and click step 10; click again to clear it.
    let reach = rig.reach(&mut h);
    let swell = reach.button("BRUSH SWELL").expect("brush").center();
    let mut ui = rig.ui();
    h.click(swell, &mut ui);
    h.click(seq.cell_center(seq.modes, 10), &mut ui);
    drop(ui);
    assert_eq!(rig.pattern()[10].mode, StepMode::Swell);
    let mut ui = rig.ui();
    h.click(seq.cell_center(seq.modes, 10), &mut ui);
    drop(ui);
    assert_eq!(rig.pattern()[10].mode, StepMode::FullWall);
    assert_nudges(&rig, 2, "two clicks; picking a brush edits nothing");

    // Right-drag erases.
    let mut ui = rig.ui();
    h.drag(
        PointerButton::Secondary,
        &[seq.cell_center(seq.modes, 5), seq.cell_center(seq.modes, 6)],
        &mut ui,
    );
    drop(ui);
    let p = rig.pattern();
    assert_eq!(
        (p[4].mode, p[5].mode, p[6].mode),
        (StepMode::Stutter, StepMode::FullWall, StepMode::FullWall)
    );
    assert_nudges(&rig, 1, "right drag");

    // Drag a level bar down, then draw across steps 0..=2 near the top.
    let top = seq.levels.top() + 1.0;
    let low = seq.levels.top() + seq.levels.height() * 0.75;
    let mut ui = rig.ui();
    h.drag(
        PointerButton::Primary,
        &[
            pos2(seq.cell_center(seq.levels, 12).x, top),
            pos2(seq.cell_center(seq.levels, 12).x, low),
        ],
        &mut ui,
    );
    drop(ui);
    let l12 = rig.pattern()[12].level;
    assert!((20..=30).contains(&l12), "level {l12}");
    let mut ui = rig.ui();
    let y = seq.levels.top() + seq.levels.height() * 0.5;
    h.drag(
        PointerButton::Primary,
        &[
            pos2(seq.cell_center(seq.levels, 0).x, y),
            pos2(seq.cell_center(seq.levels, 2).x, y),
        ],
        &mut ui,
    );
    drop(ui);
    let p = rig.pattern();
    assert!(
        p[..3].iter().all(|s| (45..=55).contains(&s.level)),
        "{:?}",
        p[..3].iter().map(|s| s.level).collect::<Vec<_>>()
    );
    assert_eq!(p[3].level, 100);
    assert_nudges(&rig, 2, "two level drags");

    // Select step 4 (Stutter): ratchet 3, slices 1/8 (the 6th cell), chance down by wheel.
    let mut ui = rig.ui();
    h.click(seq.cell_center(seq.numbers, 4), &mut ui);
    drop(ui);
    let reach = rig.reach(&mut h);
    let ratchet = reach.button("RATCHET").expect("ratchet");
    let slices = reach.button("SLICES").expect("slices");
    let chance = reach.button("CHANCE").expect("chance").center();
    let cell = |r: Rect, i: usize, n: usize| {
        pos2(
            r.left() + r.width() * (i as f32 + 0.5) / n as f32,
            r.center().y,
        )
    };
    let mut ui = rig.ui();
    h.click(cell(ratchet, 2, 4), &mut ui);
    h.click(cell(slices, 5, 8), &mut ui);
    h.wheel(chance, -3.0, &mut ui);
    drop(ui);
    let s = rig.pattern()[4];
    assert_eq!(s.ratchet, 3);
    assert_eq!(gui::chop::SLICES[5].1, s.division);
    assert!(s.chance < 100 && s.chance >= 80, "chance {}", s.chance);
    assert_nudges(&rig, 3, "ratchet, slices, chance");
}

#[test]
fn ab_mutate_undo_and_presets() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let ab = reach.button("A|B").expect("A|B");
    let b_cell = pos2(ab.left() + ab.width() * 0.75, ab.center().y);
    let mutate = reach.button("MUTATE").expect("mutate").center();
    let undo = reach.button("UNDO").expect("undo").center();
    let presets = reach
        .button("FACTORY PRESETS ▾")
        .expect("preset menu")
        .center();
    assert_eq!(rig.params.wall.ab.active(), AbSlot::A);

    let mut ui = rig.ui();
    h.click(b_cell, &mut ui);
    drop(ui);
    assert_eq!(rig.params.wall.ab.active(), AbSlot::B);
    rig.recorder.take();

    // Mutate moves params as host gestures; Undo puts the pattern back.
    let before = rig.params.wall.patterns.bits();
    let mut ui = rig.ui();
    h.click(mutate, &mut ui);
    drop(ui);
    let gestures = rig.recorder.take();
    assert_ne!(
        rig.params.wall.patterns.bits(),
        before,
        "Mutate flips steps"
    );
    assert!(!gestures.is_empty(), "Mutate moves params as host gestures");
    assert_eq!(rig.state.history.len(), 1);
    let reach = rig.reach(&mut h);
    let undo_n = reach
        .button("UNDO 1")
        .expect("undo shows its depth")
        .center();
    assert_eq!(undo_n, undo);
    let mut ui = rig.ui();
    h.click(undo, &mut ui);
    drop(ui);
    assert_eq!(
        rig.params.wall.patterns.bits(),
        before,
        "Undo restores the patterns"
    );
    assert!(rig.state.history.is_empty());

    // A locked Chop section keeps the pattern.
    let reach = rig.reach(&mut h);
    let lock = reach.button("CH").expect("chop lock").center();
    let mut ui = rig.ui();
    h.click(lock, &mut ui);
    for _ in 0..3 {
        h.click(mutate, &mut ui);
    }
    drop(ui);
    assert_eq!(rig.params.wall.patterns.bits(), before, "locked Chop");
    assert_eq!(rig.state.history.len(), 3);

    // The preset menu loads a preset (undoably) and closes.
    rig.recorder.take();
    let mut ui = rig.ui();
    h.click(presets, &mut ui);
    drop(ui);
    let reach = rig.reach(&mut h);
    let item = reach.button("Stutter Gate").expect("menu item").center();
    let mut ui = rig.ui();
    h.click(item, &mut ui);
    drop(ui);
    assert!(!rig.recorder.take().is_empty(), "the preset writes params");
    assert_eq!(rig.state.preset, Some("Stutter Gate"));
    assert_eq!(rig.state.menu, None);
    assert_eq!(rig.state.history.len(), 4);

    // Pattern presets go into the active pattern.
    let reach = rig.reach(&mut h);
    let menu = reach.button("PRESETS ▾").expect("pattern menu").center();
    let mut ui = rig.ui();
    h.click(menu, &mut ui);
    drop(ui);
    let reach = rig.reach(&mut h);
    let gate = reach.button("PATTERN Gate").expect("gate item").center();
    let mut ui = rig.ui();
    h.click(gate, &mut ui);
    drop(ui);
    let slot = rig.params.wall.active_slot();
    let want = fraility_dsp::PATTERN_PRESETS
        .iter()
        .find(|p| p.name == "Gate")
        .expect("gate")
        .steps;
    assert_eq!(rig.params.wall.patterns.pattern(slot), want);
}

#[test]
fn window_size_buttons_wait_for_a_reopen() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let cells = reach.button("75|100|125|150|200").expect("size cells");
    let at_150 = pos2(cells.left() + cells.width() * 0.7, cells.center().y);
    let mut ui = rig.ui();
    h.click(at_150, &mut ui);
    drop(ui);
    assert_eq!(rig.scale.percent(), 150);
    assert!(rig.scale.pending(), "applies on reopen");
}

#[test]
fn a_forced_smaller_window_still_takes_input_where_it_is_drawn() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let design = rig.design();
    let state = &mut rig.state;
    let mut h = Harness::new((900, 500), |ctx| gui::build(ctx, state));
    record_reach(&h.ctx);
    let t = fit(h.screen(), vec2(design.0 as f32, design.1 as f32));
    assert!(t.scaling < 0.75, "shrunk: {}", t.scaling);
    let seq = EditorLayout::new(rig.source_w).seq();
    let at = |p: Pos2| t * p;

    // Paint steps 2..=4 and draw a level, through the transform.
    let mut ui = rig.ui();
    h.frame(&mut ui);
    let path: Vec<Pos2> = [2, 3, 4]
        .iter()
        .map(|i| at(seq.cell_center(seq.modes, *i)))
        .collect();
    h.drag(PointerButton::Primary, &path, &mut ui);
    let x = seq.cell_center(seq.levels, 9).x;
    let y = seq.levels.top() + seq.levels.height() * 0.5;
    h.drag(
        PointerButton::Primary,
        &[at(pos2(x, seq.levels.top() + 1.0)), at(pos2(x, y))],
        &mut ui,
    );
    drop(ui);
    let p = rig.pattern();
    let modes: Vec<StepMode> = p[1..6].iter().map(|s| s.mode).collect();
    assert_eq!(
        modes,
        [
            StepMode::FullWall,
            StepMode::Stutter,
            StepMode::Stutter,
            StepMode::Stutter,
            StepMode::FullWall
        ]
    );
    assert!((45..=55).contains(&p[9].level), "level {}", p[9].level);

    // A knob drag, Mutate and a preset from the menu.
    let reach = reached(&h.ctx);
    let drive = at(reach.param("Dirt 1 Drive").expect("drive").center());
    let mutate = at(reach.button("MUTATE").expect("mutate").center());
    let menu = at(reach.button("FACTORY PRESETS ▾").expect("menu").center());
    let mut ui = rig.ui();
    h.drag(
        PointerButton::Primary,
        &vertical_path(drive, -6.0, 5),
        &mut ui,
    );
    drop(ui);
    assert!(!sets_of(&rig.recorder.take(), "Dirt 1 Drive").is_empty());
    let mut ui = rig.ui();
    h.click(mutate, &mut ui);
    h.click(menu, &mut ui);
    drop(ui);
    assert_eq!(rig.state.history.len(), 1);
    let reach = rig.reach(&mut h);
    let item = at(reach.button("Porch Light").expect("item").center());
    let mut ui = rig.ui();
    h.click(item, &mut ui);
    drop(ui);
    assert_eq!(rig.state.preset, Some("Porch Light"));
    assert_eq!(rig.state.menu, None);
}

/// Fault: Undo kept one stack for both A/B slots, so after switching to B
/// it wrote A's state from before A's Mutate over B. Now each slot undoes
/// only its own actions, and the preset name leaves with a switch or Undo.
#[test]
fn undo_stays_in_its_ab_slot() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let ab = reach.button("A|B").expect("A|B");
    let a_cell = pos2(ab.left() + ab.width() * 0.25, ab.center().y);
    let b_cell = pos2(ab.left() + ab.width() * 0.75, ab.center().y);
    let mutate = reach.button("MUTATE").expect("mutate").center();
    let undo = reach.button("UNDO").expect("undo").center();
    let before = rig.params.wall.patterns.bits();

    let mut ui = rig.ui();
    h.click(mutate, &mut ui);
    drop(ui);
    let mutated = rig.params.wall.patterns.bits();
    assert_ne!(mutated, before);
    rig.state.preset = Some("Porch Light");

    let mut ui = rig.ui();
    h.click(b_cell, &mut ui);
    drop(ui);
    assert_eq!(rig.params.wall.ab.active(), AbSlot::B);
    assert_eq!(rig.state.preset, None, "B is not the preset");
    rig.recorder.take();
    let mut ui = rig.ui();
    h.click(undo, &mut ui);
    drop(ui);
    assert_eq!(
        rig.params.wall.patterns.bits(),
        mutated,
        "B keeps its state"
    );
    assert!(rig.recorder.take().is_empty(), "nothing to undo in B");
    assert_eq!(rig.state.history.len(), 1);

    let mut ui = rig.ui();
    h.click(a_cell, &mut ui);
    h.click(undo, &mut ui);
    drop(ui);
    assert_eq!(
        rig.params.wall.patterns.bits(),
        before,
        "A undoes its Mutate"
    );
    assert!(rig.state.history.is_empty());
}

/// Fault: a knob ends its host gesture only when egui sees the drag stop,
/// so an editor closed mid-drag left the parameter "touched" in the host
/// for good. The closing editor now ends it, exactly once.
#[test]
fn closing_mid_drag_ends_the_gesture_once() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let drive = reach.param("Dirt 1 Drive").expect("drive").center();
    rig.recorder.take();
    let mut ui = rig.ui();
    h.move_to(drive);
    h.frame(&mut ui);
    h.button(drive, PointerButton::Primary, true);
    h.frame(&mut ui);
    for k in 1..4 {
        h.move_to(drive - vec2(0.0, 6.0 * k as f32));
        h.frame(&mut ui);
    }
    drop(ui);
    let log = rig.recorder.take();
    let ends = |log: &[Gesture]| log.iter().filter(|g| matches!(g, Gesture::End(_))).count();
    assert!(matches!(log.first(), Some(Gesture::Begin(n)) if n == "Dirt 1 Drive"));
    assert_eq!(ends(&log), 0, "still dragging");

    // What the editor's window handle does when the host closes it.
    rig.scale.end_open_gestures(&rig.recorder);
    let log = rig.recorder.take();
    assert!(matches!(log.as_slice(), [Gesture::End(n)] if n == "Dirt 1 Drive"));

    // A late release (a frame that was already under way) does not end it
    // twice.
    let mut ui = rig.ui();
    h.button(drive - vec2(0.0, 18.0), PointerButton::Primary, false);
    h.frame(&mut ui);
    h.frame(&mut ui);
    drop(ui);
    assert_eq!(ends(&rig.recorder.take()), 0);

    // An ordinary drag still begins and ends once.
    let mut ui = rig.ui();
    h.drag(
        PointerButton::Primary,
        &vertical_path(drive, -6.0, 3),
        &mut ui,
    );
    drop(ui);
    let log = rig.recorder.take();
    assert_eq!(ends(&log), 1);
    assert!(rig.scale.take_open_gestures().is_empty());
}

#[test]
fn follow_is_a_switch_and_melt_a_knob() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let follow = reach.param("Reverb Follow").expect("follow").center();
    assert!(reach.param("Reverb Melt").is_some());
    let mut ui = rig.ui();
    h.click(follow, &mut ui);
    drop(ui);
    assert_eq!(sets_of(&rig.recorder.take(), "Reverb Follow"), [1.0]);
}

/// Follow is a playing mode: undoing a preset load must not move it or Melt,
/// whatever the user did with them since.
#[test]
fn undoing_a_preset_load_leaves_follow_and_melt() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let presets = reach
        .button("FACTORY PRESETS ▾")
        .expect("preset menu")
        .center();
    let undo = reach.button("UNDO").expect("undo").center();
    let mut ui = rig.ui();
    h.click(presets, &mut ui);
    drop(ui);
    let item = rig
        .reach(&mut h)
        .button("Porch Light")
        .expect("menu item")
        .center();
    let mut ui = rig.ui();
    h.click(item, &mut ui);
    drop(ui);
    let loaded = rig.recorder.take();
    assert!(sets_of(&loaded, "Reverb Follow").is_empty());
    assert!(sets_of(&loaded, "Reverb Melt").is_empty());
    assert!(rig.params.wall.take_recatch());

    // The user turns Follow on and Melt up, then undoes the load.
    rig.params.wall.reverb_follow = BoolParam::new("Reverb Follow", true);
    rig.params.wall.reverb_melt = FloatParam::new(
        "Reverb Melt",
        0.9,
        FloatRange::Linear { min: 0.0, max: 1.0 },
    );
    let mut ui = rig.ui();
    h.click(undo, &mut ui);
    drop(ui);
    assert!(rig.state.history.is_empty());
    let undone = rig.recorder.take();
    assert!(sets_of(&undone, "Reverb Follow").is_empty());
    assert!(sets_of(&undone, "Reverb Melt").is_empty());
}

/// The switch whose value is written back to tell the host that the project
/// changed.
const NUDGE: &str = "Dirt 2 Stereo Offset";

/// One begin/set/end gesture on the nudge switch.
fn nudge_gesture(value: f32) -> [Gesture; 3] {
    [
        Gesture::Begin(NUDGE.into()),
        Gesture::Set(NUDGE.into(), value),
        Gesture::End(NUDGE.into()),
    ]
}

/// Panics unless the log is exactly `n` gestures that each write the nudge
/// param's current value back.
#[track_caller]
fn assert_nudges(rig: &Rig, n: usize, what: &str) {
    let param = &rig.params.wall.dirt2.stereo_offset;
    // Two values only, so the CLAP wrapper's step rounding is exact.
    assert_eq!(param.step_count(), Some(1));
    let one = nudge_gesture(param.unmodulated_normalized_value());
    let want: Vec<Gesture> = (0..n).flat_map(|_| one.clone()).collect();
    assert_eq!(rig.recorder.take(), want, "{what}");
}

#[track_caller]
fn assert_one_nudge(rig: &Rig, what: &str) {
    assert_nudges(rig, 1, what);
}

/// Draws a few frames without input and expects no gestures.
#[track_caller]
fn assert_idle_is_silent(rig: &mut Rig, h: &mut Harness) {
    let mut ui = rig.ui();
    for _ in 0..3 {
        h.frame(&mut ui);
    }
    drop(ui);
    assert_eq!(rig.recorder.take(), [], "idle frames");
}

/// Clicks `pos` and expects one nudge, then silence.
#[track_caller]
fn click_nudges_once(rig: &mut Rig, h: &mut Harness, pos: Pos2, what: &str) {
    let mut ui = rig.ui();
    h.click(pos, &mut ui);
    drop(ui);
    assert_one_nudge(rig, what);
    assert_idle_is_silent(rig, h);
}

/// Fault: patterns are saved but are not host params, so editing them did
/// not mark the project changed and a DAW closed it without asking.
#[test]
fn pattern_edits_tell_the_host_once_each() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let seq = EditorLayout::new(rig.source_w).seq();
    let mut h = rig.harness();
    assert_idle_is_silent(&mut rig, &mut h);

    click_nudges_once(&mut rig, &mut h, seq.cell_center(seq.modes, 2), "paint");

    // A drag over several cells: nothing until the button is released.
    let [a, b, c] = [5, 6, 8].map(|i| seq.cell_center(seq.modes, i));
    let mut ui = rig.ui();
    h.move_to(a);
    h.frame(&mut ui);
    h.button(a, PointerButton::Primary, true);
    h.frame(&mut ui);
    for p in [b, c] {
        h.move_to(p);
        h.frame(&mut ui);
    }
    drop(ui);
    assert_eq!(rig.pattern()[8].mode, StepMode::Stutter);
    assert_eq!(rig.recorder.take(), [], "still dragging");
    let mut ui = rig.ui();
    h.button(c, PointerButton::Primary, false);
    h.frame(&mut ui);
    drop(ui);
    assert_one_nudge(&rig, "drag release");
    assert_idle_is_silent(&mut rig, &mut h);

    // Right-click erases.
    let mut ui = rig.ui();
    h.right_click(a, &mut ui);
    drop(ui);
    assert_one_nudge(&rig, "erase");

    // Level bars.
    let x = seq.cell_center(seq.levels, 12).x;
    let mut ui = rig.ui();
    h.drag(
        PointerButton::Primary,
        &[
            pos2(x, seq.levels.top() + 1.0),
            pos2(x, seq.levels.center().y),
        ],
        &mut ui,
    );
    drop(ui);
    assert_one_nudge(&rig, "level draw");

    // The step editor: cells and a wheel notch.
    let mut ui = rig.ui();
    h.click(seq.cell_center(seq.numbers, 2), &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), [], "selecting a step edits nothing");
    let reach = rig.reach(&mut h);
    let ratchet = reach.button("RATCHET").expect("ratchet");
    let chance = reach.button("CHANCE").expect("chance").center();
    let third = pos2(ratchet.left() + ratchet.width() * 0.625, ratchet.center().y);
    click_nudges_once(&mut rig, &mut h, third, "ratchet");
    assert_eq!(rig.pattern()[2].ratchet, 3);
    let mut ui = rig.ui();
    h.wheel(chance, -1.0, &mut ui);
    drop(ui);
    assert!(rig.pattern()[2].chance < 100);
    assert_one_nudge(&rig, "chance wheel");

    // A pattern preset, and an Undo that only moves the pattern back.
    let reach = rig.reach(&mut h);
    let menu = reach.button("PRESETS ▾").expect("pattern menu").center();
    let undo = reach.button("UNDO").expect("undo").center();
    let mut ui = rig.ui();
    h.click(menu, &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), [], "opening a menu edits nothing");
    let reach = rig.reach(&mut h);
    let gate = reach.button("PATTERN Gate").expect("gate item").center();
    click_nudges_once(&mut rig, &mut h, gate, "pattern preset");
    click_nudges_once(&mut rig, &mut h, undo, "undo");
}

#[test]
fn ab_switch_copy_and_window_scale_tell_the_host_once_each() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let ab = reach.button("A|B").expect("A|B");
    let b_cell = pos2(ab.left() + ab.width() * 0.75, ab.center().y);
    let copy = reach.button("A → B").expect("copy").center();
    let cells = reach.button("75|100|125|150|200").expect("size cells");
    let at = |k: f32| pos2(cells.left() + cells.width() * k, cells.center().y);

    // Copy while A is live: only the stored slot B changes.
    click_nudges_once(&mut rig, &mut h, copy, "copy");
    // B holds the same state as A: only the active slot changes.
    click_nudges_once(&mut rig, &mut h, b_cell, "switch");
    let mut ui = rig.ui();
    h.click(b_cell, &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), [], "B is already active");

    click_nudges_once(&mut rig, &mut h, at(0.7), "window scale");
    assert_eq!(rig.scale.percent(), 150);
    let mut ui = rig.ui();
    h.click(at(0.7), &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), [], "150 % is already chosen");
}

/// An action that writes params already tells the host. The CLAP wrapper
/// (and VST3 while processing) applies those writes later, so writing the
/// nudge param back in the same action would send its old value after the
/// new one and revert it.
#[test]
fn an_ab_switch_that_moves_the_nudge_param_is_not_written_over() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let id = "d2_offset";
    let mut slots = rig.params.wall.ab.slots();
    let mut other = slots.stored[1].take().unwrap_or_default();
    other.params.insert(id.to_owned(), 1.0);
    other.steps = rig.params.wall.patterns.bits();
    other.steps[0][0] ^= 1;
    slots.stored[1] = Some(other);
    PersistentField::set(&rig.params.wall.ab, slots);

    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let ab = reach.button("A|B").expect("A|B");
    let b_cell = pos2(ab.left() + ab.width() * 0.75, ab.center().y);
    let mut ui = rig.ui();
    h.click(b_cell, &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), nudge_gesture(1.0));
    assert_idle_is_silent(&mut rig, &mut h);

    // The param still reads 0: a later nudge must send the switch's write.
    let seq = EditorLayout::new(rig.source_w).seq();
    let mut ui = rig.ui();
    h.click(seq.cell_center(seq.modes, 2), &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), nudge_gesture(1.0));
}

/// Fault: a paint while the host had not applied the editor's write to the
/// nudge param (VST3 while processing, or bypassed) sent the old value and
/// undid the user's click.
#[test]
fn a_nudge_never_sends_a_value_older_than_the_users_click() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let seq = EditorLayout::new(rig.source_w).seq();
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let offset = reach.param(NUDGE).expect("offset").center();
    let mut ui = rig.ui();
    h.click(offset, &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), nudge_gesture(1.0), "the click itself");

    let mut ui = rig.ui();
    h.click(seq.cell_center(seq.modes, 2), &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), nudge_gesture(1.0), "bypassed");

    // Audio runs on but the param never catches up.
    for _ in 0..3 {
        feed_everything(&rig.feed);
    }
    let mut ui = rig.ui();
    h.click(seq.cell_center(seq.modes, 3), &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), nudge_gesture(1.0), "heartbeat moved");
}

/// Fault: the editor compared the pattern bank at the start and end of a
/// frame, so a state load from the host's thread looked like a user edit.
#[test]
fn a_pattern_loaded_by_the_host_is_not_a_user_edit() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let seq = EditorLayout::new(rig.source_w).seq();
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let menu = reach.button("PRESETS ▾").expect("pattern menu").center();
    rig.host_loads = true;
    assert_idle_is_silent(&mut rig, &mut h);
    let mut ui = rig.ui();
    for i in 0..4 {
        h.move_to(seq.cell_center(seq.modes, i));
        h.frame(&mut ui);
    }
    h.click(menu, &mut ui);
    h.frame(&mut ui);
    drop(ui);
    assert_eq!(rig.state.menu, Some(gui::editor::Menu::Patterns));
    assert_eq!(rig.recorder.take(), [], "during frames");

    rig.host_loads = false;
    rig.params.wall.patterns.cycle_step(PatternSlot::A, 0);
    assert_idle_is_silent(&mut rig, &mut h);
}

#[test]
fn an_edit_that_changes_nothing_is_not_reported() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let seq = EditorLayout::new(rig.source_w).seq();
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let menu = reach.button("PRESETS ▾").expect("pattern menu").center();
    let copy = reach.button("A → B").expect("copy").center();
    let ratchet = reach.button("RATCHET").expect("ratchet");
    let first = pos2(ratchet.left() + ratchet.width() * 0.125, ratchet.center().y);
    let mut ui = rig.ui();
    // Erase a Full Wall step, draw the level it has, pick the ratchet it has.
    h.right_click(seq.cell_center(seq.modes, 2), &mut ui);
    h.click(
        pos2(seq.cell_center(seq.levels, 2).x, seq.levels.top()),
        &mut ui,
    );
    h.click(first, &mut ui);
    h.click(menu, &mut ui);
    drop(ui);
    let reach = rig.reach(&mut h);
    let same = reach.button("PATTERN Full Wall").expect("item").center();
    let mut ui = rig.ui();
    h.click(same, &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), []);
    // The first copy fills slot B; the second changes nothing.
    click_nudges_once(&mut rig, &mut h, copy, "copy");
    let mut ui = rig.ui();
    h.click(copy, &mut ui);
    drop(ui);
    assert_eq!(rig.recorder.take(), [], "equal slots");
}

#[test]
fn a_mutate_that_only_moves_steps_tells_the_host() {
    let mut rig = Rig::new(gui::FX_SOURCE_W);
    let mut h = rig.harness();
    let reach = rig.reach(&mut h);
    let mutate = reach.button("MUTATE").expect("mutate").center();
    let mut ui = rig.ui();
    for lock in ["D1", "RV", "TX", "EQ", "D2"] {
        let pos = reached(&h.ctx).button(lock).expect("lock").center();
        h.click(pos, &mut ui);
    }
    drop(ui);
    let before = rig.params.wall.patterns.bits();
    click_nudges_once(&mut rig, &mut h, mutate, "mutate");
    assert_ne!(rig.params.wall.patterns.bits(), before);
}
