//! Custom controls: rotary knob, N-way segmented switch, toggle, flat
//! button, small number field and the limiter gain-reduction meter.
//!
//! All parameter widgets are generic over nih-plug's [`Param`], so plugin
//! crates use them for their own params (waveforms, Drop Source, ...).
//! Every change is a host gesture: begin/set/end.
//!
//! Text is always printed on a charcoal plate ("label tape") or in charcoal
//! on a lit accent, never straight on the sage or concrete fields.
//!
//! Knobs: vertical drag (Shift = fine), mouse wheel (Shift = fine),
//! double-click or Ctrl-click resets, right-click types a value (Enter
//! sets it, Esc cancels). A dimmed control does nothing in the current
//! state (Crush mode at Crush 0, ...) but stays usable.

use super::theme::{self, lit_fill, mono, text_on_well, RAILING, RAILING_DIM, WELL};
use nih_plug::prelude::{BoolParam, Param, ParamSetter};
use nih_plug_egui::egui::{
    pos2, vec2, Align2, Color32, Event, FontId, Id, Key, MouseWheelUnit, Pos2, Rect, Response,
    Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};
use std::f32::consts::PI;

/// Size of one knob cell (caption plate, disc, value plate).
pub const KNOB_CELL: Vec2 = vec2(58.0, 66.0);
/// Gap between knob cells in a row.
pub const KNOB_GAP: f32 = 2.0;
const KNOB_DIAMETER: f32 = 32.0;
/// Pixels of vertical drag for the full range (normal / Shift-fine).
pub const DRAG_PX_FULL_RANGE: f32 = 200.0;
pub const FINE_FACTOR: f32 = 10.0;
/// One wheel notch moves a continuous param by this much (Shift: / 10).
pub const WHEEL_STEP: f32 = 0.02;
/// Height of segmented switches and small buttons.
pub const SWITCH_H: f32 = 18.0;
/// Caption plate height.
pub const CAPTION_H: f32 = 13.0;
/// The arc runs 270°, from bottom-left clockwise to bottom-right.
const ARC_START: f32 = 0.75 * PI;
const ARC_SWEEP: f32 = 1.5 * PI;

/// Width of `n` knob cells side by side.
pub fn knobs_w(n: usize) -> f32 {
    n as f32 * KNOB_CELL.x + n.saturating_sub(1) as f32 * KNOB_GAP
}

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

/// New normalized value after `notches` wheel notches up (negative: down).
/// Stepped params move one step per notch.
pub fn wheel_step(value: f32, notches: f32, steps: Option<usize>, fine: bool) -> f32 {
    let step = match steps {
        Some(n) if n > 0 => 1.0 / n as f32,
        _ if fine => WHEEL_STEP / FINE_FACTOR,
        _ => WHEEL_STEP,
    };
    (value + notches * step).clamp(0.0, 1.0)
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
// Reachability: tests switch it on and read which params were drawn.

const REACH_ID: &str = "fraility-reach";

/// Which params the last frames drew, and whether each had a tooltip.
#[derive(Debug, Clone, Default)]
pub struct Reach {
    pub on: bool,
    /// (param name, tooltip text, rect in editor coordinates)
    pub seen: Vec<(String, String, Rect)>,
    /// Plain buttons and cell rows by label (`"A|B"` for cells).
    pub buttons: Vec<(String, Rect)>,
}

impl Reach {
    /// Where the control for param `name` was last drawn.
    pub fn param(&self, name: &str) -> Option<Rect> {
        self.seen
            .iter()
            .rev()
            .find(|(n, ..)| n == name)
            .map(|(.., r)| *r)
    }

    /// Where the button labelled `label` was last drawn.
    pub fn button(&self, label: &str) -> Option<Rect> {
        self.buttons
            .iter()
            .rev()
            .find(|(n, _)| n == label)
            .map(|(_, r)| *r)
    }
}

/// Starts recording (tests only).
pub fn record_reach(ctx: &nih_plug_egui::egui::Context) {
    ctx.data_mut(|d| {
        d.insert_temp(
            Id::new(REACH_ID),
            Reach {
                on: true,
                ..Reach::default()
            },
        );
    });
}

/// What was recorded since [`record_reach`].
pub fn reached(ctx: &nih_plug_egui::egui::Context) -> Reach {
    ctx.data(|d| d.get_temp::<Reach>(Id::new(REACH_ID)))
        .unwrap_or_default()
}

fn register<P: Param>(ui: &Ui, param: &P, help: &str, rect: Rect) {
    ui.ctx().data_mut(|d| {
        let r = d.get_temp_mut_or_default::<Reach>(Id::new(REACH_ID));
        if r.on {
            r.seen
                .push((param.name().to_owned(), help.to_owned(), rect));
        }
    });
}

/// A raw pointer position (`i.pointer.*_pos()`, global) mapped into the
/// coordinates of `ui`'s layer, which the editor transforms to fit the window.
pub fn to_layer(ui: &Ui, pos: Option<Pos2>) -> Option<Pos2> {
    let t = ui.ctx().layer_transform_from_global(ui.layer_id());
    pos.map(|p| t.map_or(p, |t| t * p))
}

/// Records a plain button for tests (no-op unless recording).
pub fn mark(ui: &Ui, label: &str, rect: Rect) {
    ui.ctx().data_mut(|d| {
        let r = d.get_temp_mut_or_default::<Reach>(Id::new(REACH_ID));
        if r.on {
            r.buttons.push((label.to_owned(), rect));
        }
    });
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

const GESTURES_ID: &str = "fraility-open-gestures";

/// Makes `scale` the record of open drag gestures for this frame (the
/// editor calls it every frame; see `UiScale::gesture_opened`).
pub fn track_gestures(ctx: &nih_plug_egui::egui::Context, scale: &super::UiScale) {
    ctx.data_mut(|d| d.insert_temp(Id::new(GESTURES_ID), scale.clone()));
}

fn gesture_tracker(ui: &Ui) -> Option<super::UiScale> {
    ui.data(|d| d.get_temp::<super::UiScale>(Id::new(GESTURES_ID)))
}

/// One complete host gesture to a normalized value. The set is always sent
/// (a reset to an unchanged default is a harmless no-op for the host). A
/// value that is not a number is dropped: the host must never get one.
pub fn gesture<P: Param>(setter: &ParamSetter, param: &P, normalized: f32) {
    if !normalized.is_finite() {
        return;
    }
    setter.begin_set_parameter(param);
    let snapped = param.preview_normalized(param.preview_plain(normalized));
    setter.set_parameter_normalized(param, snapped);
    setter.end_set_parameter(param);
}

// ---------------------------------------------------------------------------
// Control styling

/// How a control is labelled, coloured and explained.
#[derive(Debug, Clone, Copy)]
pub struct Ctl<'a> {
    pub label: &'a str,
    pub accent: Color32,
    /// Tooltip: what the control does to the sound.
    pub help: &'a str,
    /// Draw dimmed (does nothing in the current state).
    pub dim: bool,
}

impl<'a> Ctl<'a> {
    pub fn new(label: &'a str, accent: Color32, help: &'a str) -> Self {
        Self {
            label,
            accent,
            help,
            dim: false,
        }
    }

    pub fn dim(mut self, dim: bool) -> Self {
        self.dim = dim;
        self
    }

    fn accent(&self) -> Color32 {
        if self.dim {
            self.accent.gamma_multiply(0.45).to_opaque()
        } else {
            self.accent
        }
    }

    fn text(&self) -> Color32 {
        if self.dim {
            RAILING_DIM
        } else {
            RAILING
        }
    }
}

// ---------------------------------------------------------------------------
// Captions and cells

/// `text`, cut short with an ellipsis if it is wider than `width`.
pub fn elide(ui: &Ui, text: &str, font: FontId, width: f32) -> String {
    let fits = |t: String| {
        let galley = ui
            .painter()
            .layout_no_wrap(t, font.clone(), Color32::PLACEHOLDER);
        galley.size().x <= width
    };
    if fits(text.to_owned()) {
        return text.to_owned();
    }
    let mut cut = text.to_owned();
    while cut.pop().is_some() {
        let short = format!("{cut}\u{2026}");
        if fits(short.clone()) {
            return short;
        }
    }
    String::new()
}

/// A caption plate as wide as its text (or `width`), charcoal with railing
/// text: the "label tape" every caption sits on.
pub fn plate(ui: &mut Ui, text: &str, width: Option<f32>, color: Color32) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), mono(theme::TEXT_CAPTION), color);
    let w = width.unwrap_or(galley.size().x + 6.0);
    let (rect, response) = ui.allocate_exact_size(vec2(w, CAPTION_H), Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, WELL);
        let y = rect.center().y - galley.size().y / 2.0;
        painter.galley(pos2(rect.left() + 3.0, y), galley, color);
    }
    response
}

/// A small caption plate.
pub fn caption(ui: &mut Ui, text: &str) {
    plate(ui, text, None, RAILING);
}

/// Paints a caption plate at `pos` (left-top) without layout.
pub fn paint_plate(ui: &Ui, pos: Pos2, text: &str, color: Color32) -> Rect {
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(text.to_owned(), mono(theme::TEXT_CAPTION), color);
    let rect = Rect::from_min_size(pos, vec2(galley.size().x + 6.0, CAPTION_H));
    painter.rect_filled(rect, 0.0, WELL);
    painter.galley(
        pos2(rect.left() + 3.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    rect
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

/// Paints a row of equal cells; the `selected` one is lit with `accent`.
pub fn paint_cells(
    ui: &Ui,
    rect: Rect,
    labels: &[&str],
    selected: Option<usize>,
    accent: Color32,
    dim: bool,
) {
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
            let fill = lit_fill(accent);
            let fill = if dim { RAILING_DIM } else { fill };
            painter.rect_filled(cell.shrink(1.0), 0.0, fill);
        }
        if i > 0 {
            painter.line_segment(
                [cell.left_top(), cell.left_bottom()],
                Stroke::new(1.0_f32, RAILING_DIM),
            );
        }
        let text = match (on, dim) {
            (true, _) => WELL,
            (false, true) => RAILING_DIM,
            (false, false) => RAILING,
        };
        painter.text(
            cell.center(),
            Align2::CENTER_CENTER,
            *label,
            mono(theme::TEXT_CAPTION),
            text,
        );
    }
    let frame = if dim { RAILING_DIM } else { RAILING };
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, frame), StrokeKind::Inside);
}

/// A non-param N-way selector (A|B, scale, brushes). Returns the clicked
/// index.
pub fn choice_cells(
    ui: &mut Ui,
    size: Vec2,
    labels: &[&str],
    selected: Option<usize>,
    accent: Color32,
) -> (Response, Option<usize>) {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    mark(ui, &labels.join("|"), rect);
    let clicked = if response.clicked() {
        response
            .interact_pointer_pos()
            .and_then(|p| cell_at(p.x, rect.left(), rect.width(), labels.len()))
    } else {
        None
    };
    if ui.is_rect_visible(rect) {
        paint_cells(ui, rect, labels, selected, accent, false);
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
    mark(ui, label, rect);
    paint_button(ui, rect, &response, label, accent, lit, false);
    response
}

fn paint_button(
    ui: &Ui,
    rect: Rect,
    response: &Response,
    label: &str,
    accent: Color32,
    lit: bool,
    dim: bool,
) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let pressed = response.is_pointer_button_down_on();
    let on = lit || pressed;
    let fill = match (on, dim) {
        (true, true) => RAILING_DIM,
        (true, false) => lit_fill(accent),
        _ => WELL,
    };
    painter.rect_filled(rect, 0.0, fill);
    let stroke = match (response.hovered(), dim) {
        (true, _) => accent,
        (false, true) => RAILING_DIM,
        (false, false) => RAILING,
    };
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, stroke), StrokeKind::Inside);
    let text = match (on, dim) {
        (true, _) => WELL,
        (false, true) => RAILING_DIM,
        (false, false) => RAILING,
    };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        mono(theme::TEXT_BODY),
        text,
    );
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
    ctl: Ctl,
) -> Response {
    let variants: Vec<usize> = (0..labels.len()).collect();
    segmented_mapped(ui, setter, param, labels, &variants, width, ctl)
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
    ctl: Ctl,
) -> Response {
    let n = variants.len();
    let index = segment_index(param.unmodulated_normalized_value(), n);
    let current = variants.iter().position(|v| *v == index);
    let (rect, response) = ui.allocate_exact_size(vec2(width, SWITCH_H), Sense::click());
    register(ui, param, ctl.help, rect);
    if response.clicked() {
        let cell = response
            .interact_pointer_pos()
            .and_then(|p| cell_at(p.x, rect.left(), rect.width(), labels.len()));
        if let Some(&v) = cell.and_then(|i| variants.get(i)) {
            if v != index {
                gesture(setter, param, segment_normalized(v, n));
            }
        }
    }
    if ui.is_rect_visible(rect) {
        paint_cells(ui, rect, labels, current, ctl.accent, ctl.dim);
        if response.hovered() {
            ui.painter().rect_stroke(
                rect,
                0.0,
                Stroke::new(1.0_f32, ctl.accent),
                StrokeKind::Inside,
            );
        }
    }
    response.on_hover_text(ctl.help)
}

/// A switch whose cells are stacked vertically (one per step of a stepped
/// param), filling `size`.
pub fn segmented_column<P: Param>(
    ui: &mut Ui,
    setter: &ParamSetter,
    param: &P,
    labels: &[&str],
    size: Vec2,
    ctl: Ctl,
) -> Response {
    let n = labels.len().max(1);
    let index = segment_index(param.unmodulated_normalized_value(), n);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    register(ui, param, ctl.help, rect);
    if response.clicked() {
        if let Some(i) = response
            .interact_pointer_pos()
            .and_then(|p| cell_at(p.y, rect.top(), rect.height(), n))
        {
            if i != index {
                gesture(setter, param, segment_normalized(i, n));
            }
        }
    }
    if ui.is_rect_visible(rect) {
        let h = rect.height() / n as f32;
        for (i, label) in labels.iter().enumerate() {
            let cell = Rect::from_min_size(
                pos2(rect.left(), rect.top() + h * i as f32),
                vec2(rect.width(), h),
            );
            paint_cells(
                ui,
                cell,
                &[label],
                (i == index).then_some(0),
                ctl.accent,
                ctl.dim,
            );
        }
        if response.hovered() {
            ui.painter().rect_stroke(
                rect,
                0.0,
                Stroke::new(1.0_f32, ctl.accent),
                StrokeKind::Inside,
            );
        }
    }
    response.on_hover_text(ctl.help)
}

/// A latching toggle for a bool param. Shows `on_label` when on.
pub fn toggle(
    ui: &mut Ui,
    setter: &ParamSetter,
    param: &BoolParam,
    size: Vec2,
    on_label: &str,
    off_label: &str,
    ctl: Ctl,
) -> Response {
    let on = param.value();
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    register(ui, param, ctl.help, rect);
    paint_button(
        ui,
        rect,
        &response,
        if on { on_label } else { off_label },
        ctl.accent,
        on,
        ctl.dim,
    );
    if response.clicked() {
        let value = if on { 0.0 } else { 1.0 };
        gesture(setter, param, value);
        if let Some(scale) = gesture_tracker(ui) {
            scale.nudge().wrote(param.as_ptr(), value);
        }
    }
    response.on_hover_text(ctl.help)
}

fn drag_memory_id(id: Id) -> Id {
    id.with("fraility-knob-target")
}

fn entry_id(id: Id) -> Id {
    id.with("fraility-knob-entry")
}

/// Wheel notches over the pointer this frame (up positive).
fn wheel_notches(ui: &Ui) -> f32 {
    ui.input(|i| {
        i.events
            .iter()
            .map(|e| match e {
                Event::MouseWheel { unit, delta, .. } => {
                    let d = if delta.y != 0.0 { delta.y } else { delta.x };
                    match unit {
                        MouseWheelUnit::Point => d / 50.0,
                        MouseWheelUnit::Line => d,
                        MouseWheelUnit::Page => d * 4.0,
                    }
                }
                _ => 0.0,
            })
            .sum()
    })
}

/// A rotary knob. Shows the caption above and the value below.
pub fn knob<P: Param>(ui: &mut Ui, setter: &ParamSetter, param: &P, ctl: Ctl) -> Response {
    let (rect, response) = ui.allocate_exact_size(KNOB_CELL, Sense::click_and_drag());
    register(ui, param, ctl.help, rect);
    let mem = drag_memory_id(response.id);
    let (shift, command) = ui.input(|i| (i.modifiers.shift, i.modifiers.command));

    if response.double_clicked() || (response.clicked() && command) {
        gesture(setter, param, param.default_normalized_value());
    }
    if response.drag_started() {
        setter.begin_set_parameter(param);
        if let Some(scale) = gesture_tracker(ui) {
            scale.gesture_opened(param.as_ptr());
        }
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
        // Unless the closing editor already ended it.
        if gesture_tracker(ui).is_none_or(|s| s.gesture_closed(param.as_ptr())) {
            setter.end_set_parameter(param);
        }
        ui.data_mut(|d| d.remove::<f32>(mem));
    }
    if response.hovered() && !response.dragged() {
        let notches = wheel_notches(ui);
        if notches != 0.0 {
            let steps = param.step_count();
            let now = param.unmodulated_normalized_value();
            let next = wheel_step(now, notches, steps, shift);
            let snapped = param.preview_normalized(param.preview_plain(next));
            if snapped != now {
                gesture(setter, param, next);
            }
        }
    }

    let value_rect =
        Rect::from_min_max(pos2(rect.left(), rect.bottom() - 14.0), rect.right_bottom());
    let entry = entry_id(response.id);
    if response.secondary_clicked() {
        // Start empty (the current value shows as the hint) so typing
        // replaces it.
        ui.data_mut(|d| d.insert_temp(entry, String::new()));
        ui.memory_mut(|m| m.request_focus(entry.with("edit")));
    }

    if ui.is_rect_visible(rect) {
        paint_knob(ui, rect, param, &ctl, &response);
    }
    if let Some(mut text) = ui.data(|d| d.get_temp::<String>(entry)) {
        let hint = param.normalized_value_to_string(param.unmodulated_normalized_value(), false);
        let edit = ui.put(
            value_rect,
            TextEdit::singleline(&mut text)
                .id(entry.with("edit"))
                .hint_text(hint)
                .font(mono(theme::TEXT_CAPTION))
                .text_color(theme::AMBER)
                .margin(vec2(2.0, 0.0))
                .horizontal_align(nih_plug_egui::egui::Align::Center),
        );
        let (enter, escape) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if escape || (edit.lost_focus() && !enter) {
            ui.data_mut(|d| d.remove::<String>(entry));
        } else if enter || edit.lost_focus() {
            if let Some(v) = param.string_to_normalized_value(&text) {
                gesture(setter, param, v);
            }
            ui.data_mut(|d| d.remove::<String>(entry));
        } else {
            ui.data_mut(|d| d.insert_temp(entry, text));
        }
    }
    response.on_hover_text(ctl.help)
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

fn paint_knob<P: Param>(ui: &Ui, rect: Rect, param: &P, ctl: &Ctl, response: &Response) {
    let painter = ui.painter();
    let active = response.dragged() || response.hovered();
    let accent = ctl.accent();
    // Caption plate.
    let cap = Rect::from_min_size(rect.min, vec2(rect.width(), CAPTION_H));
    painter.rect_filled(cap, 0.0, WELL);
    painter.text(
        cap.center(),
        Align2::CENTER_CENTER,
        ctl.label,
        mono(theme::TEXT_CAPTION),
        ctl.text(),
    );
    let r = KNOB_DIAMETER / 2.0;
    let center = pos2(rect.center().x, cap.bottom() + 3.0 + r);
    painter.circle_filled(center, r, WELL);
    painter.circle_stroke(
        center,
        r,
        Stroke::new(1.0_f32, if active { accent } else { ctl.text() }),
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
        Stroke::new(2.0_f32, ctl.text()),
    );

    // Value plate.
    let value = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 14.0), rect.max);
    painter.rect_filled(value, 0.0, WELL);
    painter.text(
        value.center(),
        Align2::CENTER_CENTER,
        param.to_string(),
        mono(theme::TEXT_CAPTION),
        if response.dragged() {
            text_on_well(ctl.accent)
        } else {
            ctl.text()
        },
    );
}

/// A small horizontal number field (non-param): drag sideways or use the
/// wheel to change; double-click resets to `default`. Returns the response
/// and a new value, if it changed.
pub fn drag_number(
    ui: &mut Ui,
    id: Id,
    size: Vec2,
    value: u8,
    (min, max): (u8, u8),
    default: u8,
    text: &str,
) -> (Response, Option<u8>) {
    let rect = ui.allocate_exact_size(size, Sense::hover()).0;
    let response = ui.interact(rect, id, Sense::click_and_drag());
    let mem = id.with("acc");
    let span = f32::from(max - min).max(1.0);
    let mut next = None;
    if response.drag_started() {
        ui.data_mut(|d| d.insert_temp(mem, f32::from(value)));
    }
    if response.dragged() {
        let acc = ui
            .data(|d| d.get_temp::<f32>(mem))
            .unwrap_or(f32::from(value));
        let acc =
            (acc + response.drag_delta().x * span / 120.0).clamp(f32::from(min), f32::from(max));
        ui.data_mut(|d| d.insert_temp(mem, acc));
        next = Some(acc.round() as u8);
    }
    if response.hovered() {
        let n = wheel_notches(ui);
        if n != 0.0 {
            let step = if span > 10.0 { 5.0 } else { 1.0 };
            next = Some(
                (f32::from(value) + n.signum() * step).clamp(f32::from(min), f32::from(max)) as u8,
            );
        }
    }
    if response.double_clicked() {
        next = Some(default);
    }
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, WELL);
        let t = f32::from(value.saturating_sub(min)) / span;
        let bar = Rect::from_min_max(
            pos2(rect.left() + 1.0, rect.bottom() - 3.0),
            pos2(
                rect.left() + 1.0 + (rect.width() - 2.0) * t,
                rect.bottom() - 1.0,
            ),
        );
        painter.rect_filled(bar, 0.0, theme::AMBER);
        let stroke = if response.hovered() {
            theme::AMBER
        } else {
            RAILING_DIM
        };
        painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, stroke), StrokeKind::Inside);
        painter.text(
            rect.center() - vec2(0.0, 1.0),
            Align2::CENTER_CENTER,
            text,
            mono(theme::TEXT_CAPTION),
            RAILING,
        );
    }
    (response, next.filter(|v| *v != value))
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
        ui.spacing_mut().item_spacing = vec2(KNOB_GAP, 2.0);
        add(ui)
    })
    .inner
}

/// Draws `add` in a vertical group whose first line is a caption plate.
pub fn labeled<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.vertical(|ui| {
        caption(ui, label);
        add(ui)
    })
    .inner
}

/// A group of `n` knob cells under a caption plate spanning them, in
/// amber (the group names read differently from the knob captions).
pub fn group<R>(ui: &mut Ui, label: &str, n: usize, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(KNOB_GAP, 1.0);
        plate(ui, label, Some(knobs_w(n)), theme::AMBER);
        row(ui, add)
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_non_finite_value_never_reaches_the_host() {
        let context = crate::gui::testing::RecordingContext::default();
        let setter = ParamSetter::new(&context);
        let param = crate::wall::percent("P", 0.5);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            gesture(&setter, &param, bad);
        }
        assert!(context.take().is_empty());
        gesture(&setter, &param, 0.25);
        assert_eq!(context.take().len(), 3);
    }

    #[test]
    fn dimmed_controls_stay_legible() {
        // The dim branches of paint_button, paint_cells and the knob: text
        // in RAILING_DIM on WELL when unlit, WELL on a RAILING_DIM fill when
        // lit. Dimmed controls still work, so they need 4.5:1 as well.
        let ctl = Ctl::new("X", theme::AMBER, "help").dim(true);
        for (text, fill) in [(ctl.text(), WELL), (WELL, RAILING_DIM)] {
            assert!(theme::contrast(text, fill) >= 4.5, "{text:?} on {fill:?}");
            assert!(theme::TEXT_PAIRS.contains(&(text, fill)));
        }
    }

    #[test]
    fn drag_covers_the_range_in_200px_and_fine_is_10x_slower() {
        assert!((drag_step(0.0, -200.0, false) - 1.0).abs() < 1e-6);
        assert!((drag_step(0.5, 20.0, false) - 0.4).abs() < 1e-6);
        assert!((drag_step(0.5, 20.0, true) - 0.49).abs() < 1e-6);
        assert_eq!(drag_step(0.9, -500.0, false), 1.0);
        assert_eq!(drag_step(0.1, 500.0, false), 0.0);
    }

    #[test]
    fn wheel_moves_2_percent_fine_tenth_and_one_step_for_stepped() {
        assert!((wheel_step(0.5, 1.0, None, false) - 0.52).abs() < 1e-6);
        assert!((wheel_step(0.5, -1.0, None, true) - 0.498).abs() < 1e-6);
        assert!((wheel_step(0.5, 1.0, Some(4), false) - 0.75).abs() < 1e-6);
        assert_eq!(wheel_step(0.99, 3.0, None, false), 1.0);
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
