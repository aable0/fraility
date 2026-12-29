//! The 16-step Chop Sequencer: brush picker, mode row, level bars, step
//! numbers and the per-step editor, with the live playhead.
//!
//! - **Mode row:** a press paints the selected brush (pressing a step that
//!   already has it turns it back to Full Wall) and dragging paints every
//!   step crossed. A right press/drag erases to Full Wall.
//! - **Level bars:** press and drag up/down to set a level; drag sideways to
//!   draw levels across steps.
//! - **Numbers:** a click selects the step for the step editor (level,
//!   chance, ratchet, stutter slices).
//!
//! Full Wall steps are quiet, dithered sage, so the events stand out.

use super::texture::hash;
use super::theme::{
    self, lit_fill, mono, ACID, AMBER, CYAN, MAGENTA, RAILING, RAILING_DIM, SAGE, SAGE_DEEP, WELL,
};
use super::widgets::{
    cell_at, drag_number, mark, paint_cells, paint_plate, to_layer, CAPTION_H, SWITCH_H,
};
use crate::patterns::PatternBank;
use fraility_dsp::{PatternSlot, Step, StepMode, MAX_RATCHET, STEPS};
use nih_plug_egui::egui::{
    pos2, vec2, Align2, Color32, Id, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
};

/// Fill colour of a step mode (Full Wall is the quiet one).
pub fn step_color(mode: StepMode) -> Color32 {
    match mode {
        StepMode::FullWall => SAGE_DEEP,
        StepMode::DeadSilence => WELL,
        StepMode::Stutter => theme::MAGENTA_LIT,
        StepMode::Drop => CYAN,
        StepMode::Swell => ACID,
        StepMode::Reverse => AMBER,
        StepMode::TapeStop => AMBER.lerp_to_gamma(RAILING, 0.55),
        StepMode::Smear => MAGENTA
            .lerp_to_gamma(CYAN, 0.5)
            .lerp_to_gamma(RAILING, 0.35),
    }
}

/// Level bar fill of a step mode; Dead Silence has no bar. Full Wall is a
/// muted grey-sage, lighter than the sage panel so a full bar never reads
/// as an empty cell, and without the chroma of the event colours.
pub fn level_fill(mode: StepMode) -> Option<Color32> {
    match mode {
        StepMode::DeadSilence => None,
        StepMode::FullWall => Some(theme::SAGE_PALE),
        m => Some(step_color(m)),
    }
}

/// One-letter glyph of a step mode.
pub fn step_glyph(mode: StepMode) -> &'static str {
    match mode {
        StepMode::FullWall => "W",
        StepMode::DeadSilence => "S",
        StepMode::Stutter => "T",
        StepMode::Drop => "D",
        StepMode::Swell => "U",
        StepMode::Reverse => "R",
        StepMode::TapeStop => "P",
        StepMode::Smear => "M",
    }
}

pub fn step_name(mode: StepMode) -> &'static str {
    match mode {
        StepMode::FullWall => "FULL WALL",
        StepMode::DeadSilence => "DEAD SILENCE",
        StepMode::Stutter => "STUTTER",
        StepMode::Drop => "DROP",
        StepMode::Swell => "SWELL",
        StepMode::Reverse => "REVERSE",
        StepMode::TapeStop => "TAPE STOP",
        StepMode::Smear => "SMEAR",
    }
}

/// A short name for the brush cells.
pub fn step_short_name(mode: StepMode) -> &'static str {
    match mode {
        StepMode::FullWall => "WALL",
        StepMode::DeadSilence => "SILENCE",
        StepMode::TapeStop => "TAPE",
        other => step_name(other),
    }
}

/// What a step mode does, for the brush tooltips.
pub fn step_help(mode: StepMode) -> &'static str {
    match mode {
        StepMode::FullWall => "Full Wall: the wall plays at the step's level",
        StepMode::DeadSilence => {
            "Dead Silence: the wall cuts out (with Ring, the reverb tail rings on)"
        }
        StepMode::Stutter => "Stutter: the start of the step repeats in slices (set SLICES)",
        StepMode::Drop => "Drop: the wall drops away to the raw Drop Source",
        StepMode::Swell => "Swell: the wall fades in across the step",
        StepMode::Reverse => "Reverse: the wall plays backwards",
        StepMode::TapeStop => "Tape Stop: the wall slows down to a halt",
        StepMode::Smear => "Smear: a grab of the wall held as soft grains",
    }
}

/// Stutter slice cells, slowest first: (label, index into
/// [`STUTTER_DIVISORS`]).
pub const SLICES: [(&str, u8); 8] = [
    ("1", 7),
    ("2", 1),
    ("3", 2),
    ("4", 0),
    ("6", 3),
    ("8", 4),
    ("12", 5),
    ("16", 6),
];

/// GUI-only sequencer state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeqState {
    pub brush: StepMode,
    pub selected: usize,
}

impl Default for SeqState {
    fn default() -> Self {
        Self {
            brush: StepMode::Stutter,
            selected: 0,
        }
    }
}

/// The paint state latched by a press on the mode row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaintLatch {
    pub mode: StepMode,
    pub last: usize,
}

impl PaintLatch {
    /// Starts painting at `step`, whose current mode is `current`. A
    /// primary press paints `brush`, or Full Wall if the step already has
    /// it; a secondary press erases to Full Wall.
    pub fn begin(step: usize, current: StepMode, brush: StepMode, primary: bool) -> Self {
        let mode = if primary && current != brush {
            brush
        } else {
            StepMode::FullWall
        };
        Self { mode, last: step }
    }

    /// Moves the latch to `step`; returns the range of steps to paint (the
    /// steps between the last and the new position, inclusive), if it moved.
    pub fn drag_to(&mut self, step: usize) -> Option<std::ops::RangeInclusive<usize>> {
        if step == self.last {
            return None;
        }
        let range = if step > self.last {
            self.last + 1..=step
        } else {
            step..=self.last - 1
        };
        self.last = step;
        Some(range)
    }
}

/// Level (0..=100) for a pointer at `y` over a bar area `top..bottom`.
pub fn level_at(y: f32, top: f32, bottom: f32) -> u8 {
    let h = (bottom - top).max(1.0);
    ((1.0 - (y - top) / h).clamp(0.0, 1.0) * 100.0).round() as u8
}

/// The bar for `level` (0..=100) in a step's level cell: level 100 fills
/// it to the top, the inverse of [`level_at`]; a sliver stays at 0.
pub fn level_bar(cell: Rect, level: u8) -> Rect {
    let h = cell.height() * (f32::from(level.min(100)) / 100.0).max(0.03);
    Rect::from_min_max(pos2(cell.left(), cell.bottom() - h), cell.max)
}

/// Sub-areas of the sequencer.
#[derive(Debug, Clone, Copy)]
pub struct SeqLayout {
    pub brushes: Rect,
    pub modes: Rect,
    pub levels: Rect,
    pub numbers: Rect,
    pub editor: Rect,
}

impl SeqLayout {
    pub const BRUSH_LABEL_W: f32 = 50.0;
    /// Space between the mode row and the level bars.
    pub const LEVEL_GAP: f32 = 6.0;

    pub fn new(area: Rect) -> Self {
        let row =
            |y: f32, h: f32| Rect::from_min_max(pos2(area.left(), y), pos2(area.right(), y + h));
        let brushes = row(area.top(), SWITCH_H);
        let modes = row(brushes.bottom() + 6.0, 20.0);
        // A clear gap of panel colour, so the mode block never reads as the
        // unfilled top of a full level bar.
        let editor = row(area.bottom() - SWITCH_H, SWITCH_H);
        let numbers = row(editor.top() - 6.0 - 14.0, 14.0);
        let levels = Rect::from_min_max(
            pos2(area.left(), modes.bottom() + Self::LEVEL_GAP),
            pos2(
                area.right(),
                (numbers.top() - 2.0).max(modes.bottom() + 32.0),
            ),
        );
        Self {
            brushes,
            modes,
            levels,
            numbers,
            editor,
        }
    }

    pub fn step_w(&self) -> f32 {
        self.modes.width() / STEPS as f32
    }

    /// Centre of step `i`'s cell in `row`.
    pub fn cell_center(&self, row: Rect, i: usize) -> Pos2 {
        pos2(
            row.left() + self.step_w() * (i as f32 + 0.5),
            row.center().y,
        )
    }
}

/// Handles input on and draws the whole sequencer in `area`. Returns
/// whether the input changed a step.
pub fn sequencer(
    ui: &mut Ui,
    area: Rect,
    bank: &PatternBank,
    slot: PatternSlot,
    playhead: Option<usize>,
    seq: &mut SeqState,
) -> bool {
    let l = SeqLayout::new(area);
    brush_picker(ui, l.brushes, seq);
    let mut changed = mode_row(ui, &l, bank, slot, seq.brush);
    changed |= level_bars(ui, &l, bank, slot);
    numbers(ui, &l, seq);
    changed |= step_editor(ui, l.editor, bank, slot, seq);
    paint_steps(ui, &l, bank, slot, playhead, seq);
    changed
}

fn brush_picker(ui: &mut Ui, rect: Rect, seq: &mut SeqState) {
    paint_plate(
        ui,
        pos2(rect.left(), rect.top() + (rect.height() - CAPTION_H) / 2.0),
        "BRUSH",
        AMBER,
    );
    let cells = Rect::from_min_max(
        pos2(rect.left() + SeqLayout::BRUSH_LABEL_W, rect.top()),
        rect.max,
    );
    let n = StepMode::ALL.len();
    let w = cells.width() / n as f32;
    for (i, mode) in StepMode::ALL.iter().enumerate() {
        let cell = Rect::from_min_size(
            pos2(cells.left() + w * i as f32, cells.top()),
            vec2(w, cells.height()),
        );
        mark(ui, &format!("BRUSH {}", step_name(*mode)), cell);
        let r = ui
            .interact(cell, Id::new(("fraility-brush", i)), Sense::click())
            .on_hover_text(step_help(*mode));
        if r.clicked() {
            seq.brush = *mode;
        }
        let painter = ui.painter();
        let on = seq.brush == *mode;
        painter.rect_filled(cell, 0.0, if on { RAILING } else { WELL });
        let sw = Rect::from_min_size(cell.left_top() + vec2(3.0, 4.0), vec2(10.0, 10.0));
        painter.rect_filled(sw, 0.0, step_color(*mode));
        painter.rect_stroke(
            sw,
            0.0,
            Stroke::new(1.0_f32, RAILING_DIM),
            StrokeKind::Inside,
        );
        painter.text(
            pos2(sw.right() + 4.0, cell.center().y),
            Align2::LEFT_CENTER,
            step_short_name(*mode),
            mono(theme::TEXT_CAPTION),
            if on { WELL } else { RAILING },
        );
        let stroke = if r.hovered() { AMBER } else { RAILING_DIM };
        painter.rect_stroke(cell, 0.0, Stroke::new(1.0_f32, stroke), StrokeKind::Inside);
    }
}

fn step_under(rect: Rect, pos: Option<Pos2>) -> Option<usize> {
    pos.filter(|p| p.y >= rect.top() && p.y < rect.bottom())
        .and_then(|p| cell_at(p.x, rect.left(), rect.width(), STEPS))
}

fn step_clamped(rect: Rect, pos: Option<Pos2>) -> Option<usize> {
    pos.and_then(|p| {
        cell_at(
            p.x.clamp(rect.left(), rect.right() - 0.01),
            rect.left(),
            rect.width(),
            STEPS,
        )
    })
}

fn mode_row(
    ui: &mut Ui,
    l: &SeqLayout,
    bank: &PatternBank,
    slot: PatternSlot,
    brush: StepMode,
) -> bool {
    let mut changed = false;
    let rect = l.modes;
    let response = ui
        .interact(rect, Id::new("fraility-chop-modes"), Sense::click_and_drag())
        .on_hover_text(
            "Click paints the brush (again: back to Full Wall), drag paints across, right-click erases",
        );
    let latch_id = response.id.with("latch");
    let (p_pressed, s_pressed, any_down, pos) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.secondary_pressed(),
            i.pointer.primary_down() || i.pointer.secondary_down(),
            i.pointer.interact_pos(),
        )
    });
    let pos = to_layer(ui, pos);
    if p_pressed || s_pressed {
        if let Some(step) = step_under(rect, pos) {
            let latch = PaintLatch::begin(step, bank.step(slot, step).mode, brush, p_pressed);
            changed |= bank.set_mode(slot, step, latch.mode);
            ui.data_mut(|d| d.insert_temp(latch_id, latch));
        }
    } else if any_down {
        if let (Some(mut latch), Some(step)) = (
            ui.data(|d| d.get_temp::<PaintLatch>(latch_id)),
            step_clamped(rect, pos),
        ) {
            if let Some(range) = latch.drag_to(step) {
                for s in range {
                    changed |= bank.set_mode(slot, s, latch.mode);
                }
                ui.data_mut(|d| d.insert_temp(latch_id, latch));
            }
        }
    } else {
        ui.data_mut(|d| d.remove::<PaintLatch>(latch_id));
    }
    changed
}

/// The level-draw latch: the last step written.
#[derive(Debug, Clone, Copy)]
struct LevelLatch(usize);

fn level_bars(ui: &mut Ui, l: &SeqLayout, bank: &PatternBank, slot: PatternSlot) -> bool {
    let mut changed = false;
    let rect = l.levels;
    let response = ui
        .interact(
            rect,
            Id::new("fraility-chop-levels"),
            Sense::click_and_drag(),
        )
        .on_hover_text("Step levels: drag up or down to set, drag sideways to draw across steps");
    let latch_id = response.id.with("latch");
    let (pressed, down, pos) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.interact_pos(),
        )
    });
    let pos = to_layer(ui, pos);
    let mut set = |s: usize, y: f32| {
        let mut st = bank.step(slot, s);
        st.level = level_at(y, rect.top(), rect.bottom());
        changed |= bank.set_step(slot, s, st);
    };
    if pressed {
        if let (Some(step), Some(p)) = (step_under(rect, pos), pos) {
            set(step, p.y);
            ui.data_mut(|d| d.insert_temp(latch_id, LevelLatch(step)));
        }
    } else if down {
        if let (Some(LevelLatch(last)), Some(step), Some(p)) = (
            ui.data(|d| d.get_temp::<LevelLatch>(latch_id)),
            step_clamped(rect, pos),
            pos,
        ) {
            let (a, b) = (last.min(step), last.max(step));
            for s in a..=b {
                set(s, p.y);
            }
            ui.data_mut(|d| d.insert_temp(latch_id, LevelLatch(step)));
        }
    } else {
        ui.data_mut(|d| d.remove::<LevelLatch>(latch_id));
    }
    changed
}

fn numbers(ui: &mut Ui, l: &SeqLayout, seq: &mut SeqState) {
    let rect = l.numbers;
    let response = ui
        .interact(rect, Id::new("fraility-chop-numbers"), Sense::click())
        .on_hover_text("Click a step number to edit its chance, ratchet and slices below");
    if response.clicked() {
        if let Some(step) = step_under(rect, response.interact_pointer_pos()) {
            seq.selected = step;
        }
    }
}

fn step_editor(
    ui: &mut Ui,
    rect: Rect,
    bank: &PatternBank,
    slot: PatternSlot,
    seq: &SeqState,
) -> bool {
    let mut changed = false;
    let i = seq.selected % STEPS;
    let step = bank.step(slot, i);
    let painter_y = rect.top() + (rect.height() - CAPTION_H) / 2.0;
    let title = format!("STEP {:>2} · {}", i + 1, step_name(step.mode));
    let t = paint_plate(ui, pos2(rect.left(), painter_y), &title, AMBER);
    let mut x = t.right().max(rect.left() + 150.0) + 10.0;
    let mut write = |s: Step| changed |= bank.set_step(slot, i, s);

    // Level and chance fields.
    for (label, value, default, help, dim, kind) in [
        (
            "LEVEL",
            step.level,
            100,
            "How loud this step plays the wall",
            step.mode == StepMode::DeadSilence,
            0,
        ),
        (
            "CHANCE",
            step.chance,
            100,
            "How often the step's event plays; otherwise it is Full Wall",
            step.mode == StepMode::FullWall,
            1,
        ),
    ] {
        let cap = paint_plate(
            ui,
            pos2(x, painter_y),
            label,
            if dim { RAILING_DIM } else { RAILING },
        );
        let field = Rect::from_min_size(
            pos2(cap.right() + 2.0, rect.top()),
            vec2(54.0, rect.height()),
        );
        mark(ui, label, field);
        let mut child = ui.new_child(nih_plug_egui::egui::UiBuilder::new().max_rect(field));
        let (r, v) = drag_number(
            &mut child,
            Id::new(("fraility-step-field", kind)),
            field.size(),
            value,
            (0, 100),
            default,
            &format!("{value}%"),
        );
        r.on_hover_text(help);
        if let Some(v) = v {
            let mut s = step;
            if kind == 0 {
                s.level = v;
            } else {
                s.chance = v;
            }
            write(s);
        }
        x = field.right() + 10.0;
    }

    // Ratchet and slices cells.
    let ratchets: Vec<String> = (1..=MAX_RATCHET).map(|r| r.to_string()).collect();
    let ratchet_labels: Vec<&str> = ratchets.iter().map(String::as_str).collect();
    let slice_labels: Vec<&str> = SLICES.iter().map(|(l, _)| *l).collect();
    let slices_dim = step.mode != StepMode::Stutter;
    for (label, labels, selected, w, help, dim, kind) in [
        (
            "RATCHET",
            ratchet_labels.as_slice(),
            usize::from(step.ratchet.clamp(1, MAX_RATCHET) - 1),
            96.0,
            "Hits per step: the step's event re-triggers (Full Wall and Drop pulse)",
            false,
            0,
        ),
        (
            "SLICES",
            slice_labels.as_slice(),
            SLICES
                .iter()
                .position(|(_, d)| *d == step.division)
                .unwrap_or(3),
            176.0,
            "Stutter slices per step: how short the repeated grab is",
            slices_dim,
            1,
        ),
    ] {
        if x + 60.0 + w > rect.right() {
            break;
        }
        let cap = paint_plate(
            ui,
            pos2(x, painter_y),
            label,
            if dim { RAILING_DIM } else { RAILING },
        );
        let cells =
            Rect::from_min_size(pos2(cap.right() + 2.0, rect.top()), vec2(w, rect.height()));
        mark(ui, label, cells);
        let r = ui
            .interact(
                cells,
                Id::new(("fraility-step-cells", kind)),
                Sense::click(),
            )
            .on_hover_text(help);
        paint_cells(ui, cells, labels, Some(selected), AMBER, dim);
        if r.clicked() {
            if let Some(c) = r
                .interact_pointer_pos()
                .and_then(|p| cell_at(p.x, cells.left(), cells.width(), labels.len()))
            {
                let mut s = step;
                if kind == 0 {
                    s.ratchet = c as u8 + 1;
                } else if let Some((_, d)) = SLICES.get(c) {
                    s.division = *d;
                }
                write(s);
            }
        }
        x = cells.right() + 10.0;
    }
    changed
}

/// Sparse dither dots over a Full Wall block (quiet texture).
fn dither(painter: &Painter, rect: Rect, seed: u32, color: Color32) {
    let mut shapes = Vec::new();
    let cols = (rect.width() / 3.0) as u32;
    let rows = (rect.height() / 3.0) as u32;
    for y in 0..rows {
        for x in 0..cols {
            if hash(seed ^ (y * 977 + x * 131)).is_multiple_of(7) {
                let p = rect.left_top() + vec2(x as f32 * 3.0 + 1.0, y as f32 * 3.0 + 1.0);
                shapes.push(Shape::rect_filled(
                    Rect::from_min_size(p, vec2(1.0, 1.0)),
                    0.0,
                    color,
                ));
            }
        }
    }
    painter.extend(shapes);
}

/// The dark well behind every level bar, and its 25 % guide lines.
const LEVEL_TRACK: Color32 = Color32::from_rgb(0x26, 0x28, 0x2B);
const LEVEL_GUIDE: Color32 = Color32::from_rgb(0x3A, 0x3D, 0x40);

fn paint_steps(
    ui: &Ui,
    l: &SeqLayout,
    bank: &PatternBank,
    slot: PatternSlot,
    playhead: Option<usize>,
    seq: &SeqState,
) {
    let painter = ui.painter();
    let w = l.step_w();
    let pattern = bank.pattern(slot);
    let hover = to_layer(ui, ui.input(|i| i.pointer.hover_pos()));
    let hovered_mode = step_under(l.modes, hover);
    let hovered_level = step_under(l.levels, hover);
    // Level area background; each step's own track and the 25 % guides
    // are painted per step so a bar always reads against its full height.
    painter.rect_filled(l.levels, 0.0, WELL);
    for (i, step) in pattern.iter().enumerate() {
        let x = l.modes.left() + w * i as f32;
        let cell = |row: Rect| {
            Rect::from_min_max(pos2(x + 1.5, row.top()), pos2(x + w - 1.5, row.bottom()))
        };
        let mode_cell = cell(l.modes);
        let level_cell = cell(l.levels);
        let lit = playhead == Some(i);
        let event = step.mode != StepMode::FullWall;

        // Mode block.
        painter.rect_filled(mode_cell, 0.0, step_color(step.mode));
        if !event {
            dither(painter, mode_cell, i as u32 * 31 + 7, SAGE);
        }
        if step.mode == StepMode::DeadSilence {
            painter.rect_stroke(
                mode_cell,
                0.0,
                Stroke::new(1.0_f32, RAILING_DIM),
                StrokeKind::Inside,
            );
        }
        // Events carry their letter; Full Wall stays a quiet texture.
        if event {
            let glyph_color = if step.mode == StepMode::DeadSilence {
                RAILING
            } else {
                WELL
            };
            painter.text(
                mode_cell.center(),
                Align2::CENTER_CENTER,
                step_glyph(step.mode),
                mono(theme::TEXT_HEADER),
                glyph_color,
            );
        }
        // Ratchet ticks in the top-right corner.
        for k in 0..step.ratchet.saturating_sub(1) {
            let p = pos2(
                mode_cell.right() - 4.0 - f32::from(k) * 4.0,
                mode_cell.top() + 2.0,
            );
            painter.rect_filled(
                Rect::from_min_size(p, vec2(2.0, 3.0)),
                0.0,
                if event { WELL } else { RAILING },
            );
        }

        // Level track (the well behind the bar), its guides, then the bar.
        painter.rect_filled(level_cell, 0.0, LEVEL_TRACK);
        for q in [0.25, 0.5, 0.75] {
            let y = level_cell.bottom() - level_cell.height() * q;
            painter.line_segment(
                [pos2(level_cell.left(), y), pos2(level_cell.right(), y)],
                Stroke::new(1.0_f32, LEVEL_GUIDE),
            );
        }
        if let Some(fill) = level_fill(step.mode) {
            // Inset so the well frames the bar even at 100 %.
            let bar = level_bar(level_cell.shrink2(vec2(2.0, 0.0)), step.level);
            painter.rect_filled(bar, 0.0, fill);
            if !event {
                dither(painter, bar, i as u32 * 17 + 3, SAGE_DEEP);
            }
            painter.line_segment(
                [bar.left_top(), bar.right_top()],
                Stroke::new(2.0_f32, if event { RAILING } else { RAILING_DIM }),
            );
        } else {
            painter.text(
                level_cell.center(),
                Align2::CENTER_CENTER,
                "—",
                mono(theme::TEXT_CAPTION),
                RAILING_DIM,
            );
        }
        if step.mode == StepMode::Stutter {
            let label = SLICES
                .iter()
                .find(|(_, d)| *d == step.division)
                .map_or("", |(l, _)| *l);
            let tag = Rect::from_min_size(
                pos2(level_cell.left() + 2.0, level_cell.top() + 2.0),
                vec2(20.0, CAPTION_H),
            );
            painter.rect_filled(tag, 0.0, WELL);
            painter.text(
                tag.center(),
                Align2::CENTER_CENTER,
                format!("/{label}"),
                mono(theme::TEXT_CAPTION),
                theme::MAGENTA_LIT,
            );
        }

        // Hover, then the playhead on top.
        if hovered_mode == Some(i) {
            painter.rect_stroke(
                mode_cell,
                0.0,
                Stroke::new(1.0_f32, RAILING),
                StrokeKind::Inside,
            );
        }
        if hovered_level == Some(i) {
            painter.rect_stroke(
                level_cell,
                0.0,
                Stroke::new(1.0_f32, AMBER),
                StrokeKind::Inside,
            );
        }
        if lit {
            let column = Rect::from_min_max(mode_cell.left_top(), level_cell.right_bottom());
            painter.rect_stroke(
                column.expand(1.5),
                0.0,
                Stroke::new(2.0_f32, RAILING),
                StrokeKind::Outside,
            );
            let top = mode_cell.top() - 3.0;
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(column.center().x - 5.0, top - 5.0),
                    pos2(column.center().x + 5.0, top - 5.0),
                    pos2(column.center().x, top),
                ],
                RAILING,
                Stroke::NONE,
            ));
        }

        // Number plate: the selected step is lit; chance under 100 % shows.
        let num = cell(l.numbers);
        let selected = seq.selected == i;
        let beat = i % 4 == 0;
        painter.rect_filled(num, 0.0, if selected { lit_fill(AMBER) } else { WELL });
        let text = if step.chance < 100 && event {
            format!("{} {}%", i + 1, step.chance)
        } else {
            format!("{}", i + 1)
        };
        let color = match (selected, beat) {
            (true, _) => WELL,
            (false, true) => RAILING,
            (false, false) => RAILING_DIM,
        };
        painter.text(
            num.center(),
            Align2::CENTER_CENTER,
            text,
            mono(theme::TEXT_CAPTION),
            color,
        );
        if beat {
            painter.line_segment(
                [pos2(x, l.modes.top() - 4.0), pos2(x, l.numbers.bottom())],
                Stroke::new(1.0_f32, RAILING_DIM.gamma_multiply(0.5)),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fraility_dsp::STUTTER_DIVISORS;

    #[test]
    fn press_paints_the_brush_toggles_back_and_secondary_erases() {
        let l = PaintLatch::begin(3, StepMode::FullWall, StepMode::Stutter, true);
        assert_eq!(l.mode, StepMode::Stutter);
        let l = PaintLatch::begin(3, StepMode::Stutter, StepMode::Stutter, true);
        assert_eq!(l.mode, StepMode::FullWall);
        let l = PaintLatch::begin(3, StepMode::Drop, StepMode::Stutter, true);
        assert_eq!(l.mode, StepMode::Stutter);
        let l = PaintLatch::begin(3, StepMode::Stutter, StepMode::Drop, false);
        assert_eq!(l.mode, StepMode::FullWall);
    }

    #[test]
    fn drag_paints_every_crossed_step_once() {
        let mut l = PaintLatch::begin(3, StepMode::FullWall, StepMode::Drop, true);
        assert_eq!(l.drag_to(3), None);
        assert_eq!(l.drag_to(4), Some(4..=4));
        assert_eq!(l.drag_to(8), Some(5..=8));
        assert_eq!(l.drag_to(8), None);
        assert_eq!(l.drag_to(6), Some(6..=7));
        assert_eq!(l.drag_to(0), Some(0..=5));
        assert_eq!(l.last, 0);
    }

    #[test]
    fn level_follows_the_pointer_height() {
        assert_eq!(level_at(0.0, 0.0, 100.0), 100);
        assert_eq!(level_at(100.0, 0.0, 100.0), 0);
        assert_eq!(level_at(40.0, 0.0, 100.0), 60);
        assert_eq!(level_at(-30.0, 0.0, 100.0), 100);
    }

    /// Fault: the Full Wall mode block sat 2 px above the level bars, so a
    /// step at 100 % looked like a bar with an unfilled band on top. A full
    /// bar reaches the top of its cell, the inverse of `level_at`, and the
    /// mode row stands clear of it.
    #[test]
    fn a_full_level_bar_fills_its_cell_below_a_clear_gap() {
        let l = SeqLayout::new(Rect::from_min_size(pos2(10.0, 20.0), vec2(900.0, 160.0)));
        assert!(
            l.levels.top() - l.modes.bottom() >= 6.0,
            "mode row clear of the bars"
        );
        assert!(l.levels.height() >= 32.0);
        let cell = l.levels;
        for level in [0, 1, 37, 50, 99, 100] {
            let bar = level_bar(cell, level);
            assert_eq!(bar.bottom(), cell.bottom());
            if level >= 3 {
                assert_eq!(level_at(bar.top(), cell.top(), cell.bottom()), level);
            }
        }
        assert_eq!(level_bar(cell, 100).top(), cell.top());
        assert_eq!(level_bar(cell, 200), level_bar(cell, 100));
    }

    #[test]
    fn modes_have_distinct_colors_and_glyphs_and_slices_cover_every_division() {
        for a in StepMode::ALL {
            for b in StepMode::ALL {
                if a != b {
                    assert_ne!(step_color(a), step_color(b));
                    assert_ne!(step_glyph(a), step_glyph(b));
                }
            }
        }
        let mut seen: Vec<u8> = SLICES.iter().map(|(_, d)| *d).collect();
        seen.sort_unstable();
        assert_eq!(seen, (0..STUTTER_DIVISORS.len() as u8).collect::<Vec<_>>());
        for (label, d) in SLICES {
            assert_eq!(label, STUTTER_DIVISORS[usize::from(d)].to_string());
        }
    }

    /// Fault: a Full Wall bar was filled with the panel's sage, so a step at
    /// 100 % looked like an empty cell. Every bar must stand clear of the
    /// well behind it (and Full Wall also of the sage panel), while Full Wall
    /// stays the least chromatic.
    #[test]
    fn level_bars_stand_clear_of_their_well() {
        let chroma = |c: Color32| c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b());
        let wall = level_fill(StepMode::FullWall).unwrap();
        for m in StepMode::ALL {
            let Some(fill) = level_fill(m) else {
                assert_eq!(m, StepMode::DeadSilence);
                continue;
            };
            let c = theme::contrast(fill, LEVEL_TRACK);
            assert!(c >= 4.0, "{m:?} bar on its well: {c:.2}");
            assert!(theme::contrast(fill, WELL) >= 4.5, "{m:?}");
            if m != StepMode::FullWall {
                assert!(chroma(fill) > chroma(wall), "{m:?} louder than Full Wall");
            }
        }
        assert!(
            theme::luminance(wall) > theme::luminance(SAGE) * 1.2,
            "wall bar vs panel"
        );
        assert!(
            theme::contrast(LEVEL_GUIDE, LEVEL_TRACK) < 1.5,
            "guides stay faint"
        );
    }

    #[test]
    fn event_glyphs_are_legible() {
        for m in StepMode::ALL {
            let bg = step_color(m);
            if !matches!(m, StepMode::FullWall | StepMode::DeadSilence) {
                assert!(theme::contrast(WELL, bg) >= 4.5, "{m:?}");
            }
        }
        assert!(theme::contrast(RAILING, WELL) >= 4.5);
    }
}
