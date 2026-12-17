//! Custom controls: rotary knob, N-way segmented switch, toggle, flat
//! button and the limiter gain-reduction meter.
//!
//! All parameter widgets are generic over nih-plug's [`Param`], so plugin
//! crates use them for their own params (waveforms, Drop Source, ...).
//! Every change is a host gesture: begin/set/end.

use super::theme::{self, mono, RAILING, RAILING_DIM, WELL};
use nih_plug::prelude::{BoolParam, Param, ParamSetter};
use nih_plug_egui::egui::{
    pos2, vec2, Align2, Color32, Id, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui,
    Vec2,
};
use std::f32::consts::PI;

/// Size of one knob cell (caption, disc, value readout).
pub const KNOB_CELL: Vec2 = vec2(56.0, 64.0);
const KNOB_DIAMETER: f32 = 34.0;
/// Pixels of vertical drag for the full range (normal / Shift-fine).
pub const DRAG_PX_FULL_RANGE: f32 = 200.0;
pub const FINE_FACTOR: f32 = 10.0;
/// Height of segmented switches and small buttons.
pub const SWITCH_H: f32 = 18.0;
/// Caption line height above a control.
pub const CAPTION_H: f32 = 11.0;
/// The arc runs 270°, from bottom-left clockwise to bottom-right.
const ARC_START: f32 = 0.75 * PI;
const ARC_SWEEP: f32 = 1.5 * PI;

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)

/// New normalized drag target after a vertical drag of `dy` pixels (screen
/// coordinates, so dragging up is negative `dy` and raises the value).
pub fn drag_step(target: f32, dy: f32, fine: bool) -> f32 {
    let px = if fine {
        DRAG_PX_FULL_RANGE * FINE_FACTOR
    } else {
        DRAG_PX_FULL_RANGE
    };
    (target - dy / px).clamp(0.0, 1.0)
}

/// Index of the segment showing a normalized value, for `n` segments.
pub fn segment_index(normalized: f32, n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    let max = (n - 1) as f32;
    (normalized.clamp(0.0, 1.0) * max).round() as usize
}

/// Normalized value of segment `i` out of `n` (enum and int params map
/// their `n` steps evenly over 0..=1).
pub fn segment_normalized(i: usize, n: usize) -> f32 {
    if n <= 1 {
        return 0.0;
    }
    (i.min(n - 1) as f32) / (n - 1) as f32
}

/// The cell under `x` in a row of `n` equal cells starting at `left`.
pub fn cell_at(x: f32, left: f32, width: f32, n: usize) -> Option<usize> {
    if n == 0 || width <= 0.0 || x < left || x >= left + width {
        return None;
    }
    Some((((x - left) / width * n as f32) as usize).min(n - 1))
}

/// Screen angle (radians, y down) of a knob position.
pub fn knob_angle(normalized: f32) -> f32 {
    ARC_START + ARC_SWEEP * normalized.clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Param writes

/// Sets a normalized value inside an open gesture, snapped to the param's
/// steps, and only if it changes.
fn set_snapped<P: Param>(setter: &ParamSetter, param: &P, normalized: f32) {
    let snapped = param.preview_normalized(param.preview_plain(normalized));
    if snapped != param.unmodulated_normalized_value() {
        setter.set_parameter_normalized(param, snapped);
    }
}

/// One complete host gesture to a normalized value. The set is always sent
/// (a reset to an unchanged default is a harmless no-op for the host).
pub fn gesture<P: Param>(setter: &ParamSetter, param: &P, normalized: f32) {
    setter.begin_set_parameter(param);
    let snapped = param.preview_normalized(param.preview_plain(normalized));
    setter.set_parameter_normalized(param, snapped);
    setter.end_set_parameter(param);
}

// ---------------------------------------------------------------------------
// Captions and cells

/// A small caption line in railing white (as wide as its text).
pub fn caption(ui: &mut Ui, text: &str) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), mono(theme::TEXT_CAPTION), RAILING);
    let (rect, _) = ui.allocate_exact_size(vec2(galley.size().x, CAPTION_H), Sense::hover());
    let y = rect.center().y - galley.size().y / 2.0;
    ui.painter().galley(pos2(rect.left(), y), galley, RAILING);
}

/// A read-only value box (e.g. the FX's fixed Drop Source).
pub fn readout(ui: &mut Ui, size: Vec2, text: &str, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, WELL);
        painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0_f32, RAILING_DIM),
            StrokeKind::Inside,
        );
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            text,
            mono(theme::TEXT_CAPTION),
            color,
        );
    }
    response
}

/// Paints a row of equal cells; the `selected` one is filled with `accent`.
fn paint_cells(ui: &Ui, rect: Rect, labels: &[&str], selected: Option<usize>, accent: Color32) {
    let painter = ui.painter();
    let n = labels.len().max(1);
    let w = rect.width() / n as f32;
    painter.rect_filled(rect, 0.0, WELL);
    for (i, label) in labels.iter().enumerate() {
        let cell = Rect::from_min_size(
            pos2(rect.left() + w * i as f32, rect.top()),
            vec2(w, rect.height()),
        );
        let on = selected == Some(i);
        if on {
            painter.rect_filled(cell.shrink(1.0), 0.0, accent);
        }
        if i > 0 {
            painter.line_segment(
                [cell.left_top(), cell.left_bottom()],
                Stroke::new(1.0_f32, RAILING_DIM),
            );
        }
        painter.text(
            cell.center(),
            Align2::CENTER_CENTER,
            *label,
            mono(theme::TEXT_CAPTION),
            if on { WELL } else { RAILING },
        );
    }
    painter.rect_stroke(rect, 0.0, theme::rail(), StrokeKind::Inside);
}

/// A non-param N-way selector (A|B). Returns the clicked index.
pub fn choice_cells(
    ui: &mut Ui,
    size: Vec2,
    labels: &[&str],
    selected: usize,
    accent: Color32,
) -> (Response, Option<usize>) {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let clicked = if response.clicked() {
        response
            .interact_pointer_pos()
            .and_then(|p| cell_at(p.x, rect.left(), rect.width(), labels.len()))
    } else {
        None
    };
    if ui.is_rect_visible(rect) {
        paint_cells(ui, rect, labels, Some(selected), accent);
        if response.hovered() {
            ui.painter()
                .rect_stroke(rect, 0.0, Stroke::new(1.0_f32, accent), StrokeKind::Inside);
        }
    }
    (response, clicked)
}

/// A flat momentary button. `lit` fills it with the accent.
pub fn flat_button(ui: &mut Ui, size: Vec2, label: &str, accent: Color32, lit: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let pressed = response.is_pointer_button_down_on();
        let fill = if lit || pressed { accent } else { WELL };
        painter.rect_filled(rect, 0.0, fill);
        let stroke = if response.hovered() { accent } else { RAILING };
        painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, stroke), StrokeKind::Inside);
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            mono(theme::TEXT_BODY),
            if lit || pressed { WELL } else { RAILING },
        );
    }
    response
}

// ---------------------------------------------------------------------------
// Param widgets

/// An N-way switch for any stepped param (enum or int); `labels` names the
/// steps in order. A click is one host gesture.
pub fn segmented<P: Param>(
    ui: &mut Ui,
    setter: &ParamSetter,
    param: &P,
    labels: &[&str],
    width: f32,
    accent: Color32,
) -> Response {
    let n = labels.len();
    let current = segment_index(param.unmodulated_normalized_value(), n);
    let (response, clicked) = choice_cells(ui, vec2(width, SWITCH_H), labels, current, accent);
    if let Some(i) = clicked {
        if i != current {
            gesture(setter, param, segment_normalized(i, n));
        }
    }
    response.on_hover_text(param.name())
}

/// Like [`segmented`], but cell `i` selects enum variant `variants[i]`, so
/// the cells can be ordered differently from the variants (appended enum
/// variants keep their index). `variants` must list every variant once.
pub fn segmented_mapped<P: Param>(
    ui: &mut Ui,
    setter: &ParamSetter,
    param: &P,
    labels: &[&str],
    variants: &[usize],
    width: f32,
    accent: Color32,
) -> Response {
    let n = variants.len();
    let index = segment_index(param.unmodulated_normalized_value(), n);
    let current = variants.iter().position(|v| *v == index).unwrap_or(0);
    let (response, clicked) = choice_cells(ui, vec2(width, SWITCH_H), labels, current, accent);
    if let Some(i) = clicked {
        if let Some(&v) = variants.get(i) {
            if v != index {
                gesture(setter, param, segment_normalized(v, n));
            }
        }
    }
    response.on_hover_text(param.name())
}

/// A latching toggle for a bool param. Shows `on_label` when on.
pub fn toggle(
    ui: &mut Ui,
    setter: &ParamSetter,
    param: &BoolParam,
    size: Vec2,
    on_label: &str,
    off_label: &str,
    accent: Color32,
) -> Response {
    let on = param.value();
    let response = flat_button(ui, size, if on { on_label } else { off_label }, accent, on);
    if response.clicked() {
        gesture(setter, param, if on { 0.0 } else { 1.0 });
    }
    response.on_hover_text(param.name())
}

fn drag_memory_id(id: Id) -> Id {
    id.with("fraility-knob-target")
}

/// A rotary knob: vertical drag (Shift = fine), double-click or Ctrl-click
/// resets to the default. Shows `label` above and the value below.
pub fn knob<P: Param>(
    ui: &mut Ui,
    setter: &ParamSetter,
    param: &P,
    label: &str,
    accent: Color32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(KNOB_CELL, Sense::click_and_drag());
    let mem = drag_memory_id(response.id);
    let (shift, command) = ui.input(|i| (i.modifiers.shift, i.modifiers.command));

    if response.double_clicked() || (response.clicked() && command) {
        gesture(setter, param, param.default_normalized_value());
    }
    if response.drag_started() {
        setter.begin_set_parameter(param);
        let start = param.unmodulated_normalized_value();
        ui.data_mut(|d| d.insert_temp(mem, start));
    }
    if response.dragged() {
        let dy = response.drag_delta().y;
        if dy != 0.0 {
            let target = ui.data(|d| d.get_temp::<f32>(mem));
            let target = target.unwrap_or_else(|| param.unmodulated_normalized_value());
            let next = drag_step(target, dy, shift);
            ui.data_mut(|d| d.insert_temp(mem, next));
            set_snapped(setter, param, next);
        }
    }
    if response.drag_stopped() {
        setter.end_set_parameter(param);
        ui.data_mut(|d| d.remove::<f32>(mem));
    }

    if ui.is_rect_visible(rect) {
        paint_knob(ui, rect, param, label, accent, &response);
    }
    response.on_hover_text(param.name())
}

fn arc_points(center: Pos2, radius: f32, from: f32, to: f32) -> Vec<Pos2> {
    let steps = (((to - from).abs() / (PI / 24.0)).ceil() as usize).max(1);
    (0..=steps)
        .map(|k| {
            let a = from + (to - from) * k as f32 / steps as f32;
            center + radius * vec2(a.cos(), a.sin())
        })
        .collect()
}

fn paint_knob<P: Param>(
    ui: &Ui,
    rect: Rect,
    param: &P,
    label: &str,
    accent: Color32,
    response: &Response,
) {
    let painter = ui.painter();
    let active = response.dragged() || response.hovered();
    painter.text(
        pos2(rect.center().x, rect.top() + CAPTION_H / 2.0),
        Align2::CENTER_CENTER,
        label,
        mono(theme::TEXT_CAPTION),
        RAILING,
    );
    let r = KNOB_DIAMETER / 2.0;
    let center = pos2(rect.center().x, rect.top() + CAPTION_H + 2.0 + r);
    painter.circle_filled(center, r, WELL);
    painter.circle_stroke(
        center,
        r,
        Stroke::new(1.0_f32, if active { accent } else { RAILING }),
    );

    let norm = param.modulated_normalized_value();
    let track = r - 4.0;
    painter.add(Shape::line(
        arc_points(center, track, ARC_START, ARC_START + ARC_SWEEP),
        Stroke::new(2.0_f32, Color32::from_gray(0x44)),
    ));
    if norm > 0.0 {
        painter.add(Shape::line(
            arc_points(center, track, ARC_START, knob_angle(norm)),
            Stroke::new(2.0_f32, accent),
        ));
    }
    let a = knob_angle(norm);
    let dir = vec2(a.cos(), a.sin());
    painter.line_segment(
        [center + dir * (r * 0.25), center + dir * (r - 7.0)],
        Stroke::new(2.0_f32, RAILING),
    );

    let value = param.to_string();
    painter.text(
        pos2(rect.center().x, rect.bottom() - 6.0),
        Align2::CENTER_CENTER,
        value,
        mono(theme::TEXT_CAPTION),
        if response.dragged() { accent } else { RAILING },
    );
}

/// Horizontal gain-reduction meter, `0..=max_db`, with 3 dB ticks.
pub fn gr_meter(ui: &mut Ui, size: Vec2, db: f32, max_db: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, WELL);
        let t = (db / max_db).clamp(0.0, 1.0);
        if t > 0.0 {
            let fill = Rect::from_min_max(
                rect.left_top() + vec2(1.0, 1.0),
                pos2(
                    rect.left() + 1.0 + (rect.width() - 2.0) * t,
                    rect.bottom() - 1.0,
                ),
            );
            let color = if db > max_db * 0.5 {
                theme::MAGENTA
            } else {
                theme::AMBER
            };
            painter.rect_filled(fill, 0.0, color);
        }
        let mut tick = 3.0;
        while tick < max_db {
            let x = rect.left() + rect.width() * tick / max_db;
            painter.line_segment(
                [pos2(x, rect.bottom() - 3.0), pos2(x, rect.bottom())],
                Stroke::new(1.0_f32, RAILING_DIM),
            );
            tick += 3.0;
        }
        painter.rect_stroke(rect, 0.0, theme::rail(), StrokeKind::Inside);
    }
    response
}

/// Lays out `add` in a horizontal row with the knob-row spacing.
pub fn row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
        add(ui)
    })
    .inner
}

/// Draws `add` in a vertical group whose first line is a caption.
pub fn labeled<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.vertical(|ui| {
        caption(ui, label);
        add(ui)
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_covers_the_range_in_200px_and_fine_is_10x_slower() {
        assert!((drag_step(0.0, -200.0, false) - 1.0).abs() < 1e-6);
        assert!((drag_step(0.5, 20.0, false) - 0.4).abs() < 1e-6);
        assert!((drag_step(0.5, 20.0, true) - 0.49).abs() < 1e-6);
        assert_eq!(drag_step(0.9, -500.0, false), 1.0);
        assert_eq!(drag_step(0.1, 500.0, false), 0.0);
    }

    #[test]
    fn segments_map_evenly() {
        for n in 2..6 {
            for i in 0..n {
                assert_eq!(segment_index(segment_normalized(i, n), n), i);
            }
        }
        assert_eq!(segment_index(0.49, 3), 1);
        assert_eq!(segment_index(2.0, 3), 2);
        assert_eq!(segment_normalized(9, 3), 1.0);
        assert_eq!(segment_index(0.7, 1), 0);
    }

    #[test]
    fn cells_hit_test() {
        assert_eq!(cell_at(10.0, 10.0, 100.0, 4), Some(0));
        assert_eq!(cell_at(34.9, 10.0, 100.0, 4), Some(0));
        assert_eq!(cell_at(35.0, 10.0, 100.0, 4), Some(1));
        assert_eq!(cell_at(109.9, 10.0, 100.0, 4), Some(3));
        assert_eq!(cell_at(110.0, 10.0, 100.0, 4), None);
        assert_eq!(cell_at(9.0, 10.0, 100.0, 4), None);
        assert_eq!(cell_at(50.0, 10.0, 100.0, 0), None);
    }

    #[test]
    fn knob_sweeps_270_degrees() {
        assert!((knob_angle(0.0) - 0.75 * PI).abs() < 1e-6);
        assert!((knob_angle(1.0) - 2.25 * PI).abs() < 1e-6);
        // Mid-point points straight up (y negative on screen).
        let mid = knob_angle(0.5);
        assert!(mid.sin() < -0.99);
    }
}
