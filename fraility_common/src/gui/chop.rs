//! The 16-step Chop Sequencer strip: colour-coded steps, click/drag
//! painting and the live playhead.
//!
//! Painting: a primary press on a step advances it to the next mode and
//! latches that mode; dragging paints the latched mode onto every step the
//! pointer crosses. A secondary (right) press/drag paints Full Wall.
//! Painting changes the mode only; a step's level shows as the height of
//! its block.

use super::theme::{self, mono, ACID, AMBER, CYAN, MAGENTA, RAILING, RAILING_DIM, WELL};
use super::widgets::cell_at;
use crate::patterns::PatternBank;
use fraility_dsp::{PatternSlot, StepMode, STEPS};
use nih_plug_egui::egui::{pos2, vec2, Align2, Color32, Id, Rect, Sense, Stroke, StrokeKind, Ui};

/// Fill colour of a step mode.
pub fn step_color(mode: StepMode) -> Color32 {
    match mode {
        StepMode::FullWall => ACID,
        StepMode::DeadSilence => WELL,
        StepMode::Stutter => MAGENTA,
        StepMode::Drop => CYAN,
        StepMode::Swell => ACID.lerp_to_gamma(RAILING, 0.45),
        StepMode::Reverse => AMBER,
        StepMode::TapeStop => AMBER.lerp_to_gamma(WELL, 0.4),
        StepMode::Smear => MAGENTA.lerp_to_gamma(CYAN, 0.5),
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

/// A short name for the legend.
pub fn step_short_name(mode: StepMode) -> &'static str {
    match mode {
        StepMode::FullWall => "WALL",
        StepMode::DeadSilence => "SILENCE",
        StepMode::TapeStop => "TAPE",
        other => step_name(other),
    }
}

/// The paint state latched by a press on the strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaintLatch {
    pub mode: StepMode,
    pub last: usize,
}

impl PaintLatch {
    /// Starts painting at `step`, whose current mode is `current`. Primary
    /// presses advance the step; secondary presses erase to Full Wall.
    pub fn begin(step: usize, current: StepMode, primary: bool) -> Self {
        let mode = if primary {
            current.next()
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

/// Handles painting input over the step `rect` and draws the steps.
/// `playhead` is the step to highlight while audio is running.
pub fn step_strip(
    ui: &mut Ui,
    rect: Rect,
    bank: &PatternBank,
    slot: PatternSlot,
    playhead: Option<usize>,
) {
    let response = ui.interact(
        rect,
        Id::new("fraility-chop-steps"),
        Sense::click_and_drag(),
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
    let step_under = |pos: Option<nih_plug_egui::egui::Pos2>| {
        pos.filter(|p| p.y >= rect.top() && p.y < rect.bottom())
            .and_then(|p| cell_at(p.x, rect.left(), rect.width(), STEPS))
    };
    let drag_step = pos.and_then(|p| {
        cell_at(
            p.x.clamp(rect.left(), rect.right() - 0.01),
            rect.left(),
            rect.width(),
            STEPS,
        )
    });

    if p_pressed || s_pressed {
        if let Some(step) = step_under(pos) {
            let latch = PaintLatch::begin(step, bank.step(slot, step).mode, p_pressed);
            bank.set_mode(slot, step, latch.mode);
            ui.data_mut(|d| d.insert_temp(latch_id, latch));
        }
    } else if any_down {
        if let (Some(mut latch), Some(step)) =
            (ui.data(|d| d.get_temp::<PaintLatch>(latch_id)), drag_step)
        {
            if let Some(range) = latch.drag_to(step) {
                for s in range {
                    bank.set_mode(slot, s, latch.mode);
                }
                ui.data_mut(|d| d.insert_temp(latch_id, latch));
            }
        }
    } else {
        ui.data_mut(|d| d.remove::<PaintLatch>(latch_id));
    }

    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let w = rect.width() / STEPS as f32;
    let pattern = bank.pattern(slot);
    let hovered = response.hover_pos().and_then(|p| step_under(Some(p)));
    for (i, step) in pattern.iter().enumerate() {
        let mode = &step.mode;
        let cell = Rect::from_min_size(
            pos2(rect.left() + w * i as f32, rect.top()),
            vec2(w, rect.height()),
        );
        let block = cell.shrink2(vec2(2.0, 0.0));
        let lit = playhead == Some(i);
        let mut fill = step_color(*mode);
        if lit && *mode != StepMode::DeadSilence {
            fill = fill.lerp_to_gamma(RAILING, 0.45);
        }
        if *mode != StepMode::DeadSilence && step.level < 100 {
            // Level: the block fills from the bottom.
            painter.rect_filled(block, 0.0, WELL);
            let h = block.height() * step.gain().max(0.06);
            let bar = Rect::from_min_max(pos2(block.left(), block.bottom() - h), block.max);
            painter.rect_filled(bar, 0.0, fill);
        } else {
            painter.rect_filled(block, 0.0, fill);
        }
        if *mode == StepMode::DeadSilence {
            painter.rect_stroke(
                block,
                0.0,
                Stroke::new(1.0_f32, RAILING_DIM),
                StrokeKind::Inside,
            );
        }
        if lit {
            painter.rect_stroke(
                block.expand(1.0),
                0.0,
                Stroke::new(2.0_f32, RAILING),
                StrokeKind::Outside,
            );
        } else if hovered == Some(i) {
            painter.rect_stroke(
                block,
                0.0,
                Stroke::new(1.0_f32, RAILING),
                StrokeKind::Inside,
            );
        }
        let text = if *mode == StepMode::DeadSilence || lit {
            RAILING
        } else {
            WELL
        };
        let text = if lit && *mode != StepMode::DeadSilence {
            WELL
        } else {
            text
        };
        painter.text(
            block.center(),
            Align2::CENTER_CENTER,
            step_glyph(*mode),
            mono(theme::TEXT_HEADER),
            text,
        );
        // Step number below, heavier on each beat.
        let beat = i % 4 == 0;
        painter.text(
            pos2(block.center().x, rect.bottom() + 7.0),
            Align2::CENTER_CENTER,
            format!("{}", i + 1),
            mono(theme::TEXT_CAPTION),
            if beat { RAILING } else { RAILING_DIM },
        );
        if beat {
            painter.line_segment(
                [
                    pos2(cell.left(), rect.top() - 4.0),
                    pos2(cell.left(), rect.top() - 1.0),
                ],
                Stroke::new(2.0_f32, RAILING),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_press_advances_and_secondary_erases() {
        let l = PaintLatch::begin(3, StepMode::FullWall, true);
        assert_eq!(l.mode, StepMode::DeadSilence);
        let l = PaintLatch::begin(3, StepMode::Smear, true);
        assert_eq!(l.mode, StepMode::FullWall);
        let l = PaintLatch::begin(3, StepMode::Stutter, false);
        assert_eq!(l.mode, StepMode::FullWall);
    }

    #[test]
    fn drag_paints_every_crossed_step_once() {
        let mut l = PaintLatch::begin(3, StepMode::FullWall, true);
        assert_eq!(l.drag_to(3), None);
        assert_eq!(l.drag_to(4), Some(4..=4));
        assert_eq!(l.drag_to(8), Some(5..=8));
        assert_eq!(l.drag_to(8), None);
        assert_eq!(l.drag_to(6), Some(6..=7));
        assert_eq!(l.drag_to(0), Some(0..=5));
        assert_eq!(l.last, 0);
    }

    #[test]
    fn modes_have_distinct_colors_and_glyphs() {
        for a in StepMode::ALL {
            for b in StepMode::ALL {
                if a != b {
                    assert_ne!(step_color(a), step_color(b));
                    assert_ne!(step_glyph(a), step_glyph(b));
                }
            }
        }
    }
}
