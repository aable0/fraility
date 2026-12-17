//! The shared single-screen *Frailty* editor.
//!
//! Layout (fixed, left to right):
//! - **Top bar:** title, A|B, Copy, Mutate, RGB-dither scope, peak LEDs
//! - **Stage row:** `01` source (plugin-specific) · `02` Dirt 1 · `03` Lush
//!   Reverb · `04` Sculpt EQ · `05` Dirt 2 · `07` Mix Pocket
//! - **Chop strip** (`06`, full width): pattern, rate, Drop Source,
//!   Click/Smooth and the 16 steps
//!
//! Each plugin passes its Stage 1 body and its Drop Source control as
//! closures; everything else is drawn here from [`WallParams`].

use super::chop::{step_color, step_glyph, step_short_name, step_strip};
use super::scope::{merge_columns, paint_peak, paint_scope, PX, SCOPE_READ};
use super::store::GuiParamStore;
use super::texture::{bake, paint_grain};
use super::theme::{
    self, mono, ACID, AMBER, CANVAS, CYAN, MAGENTA, RAILING, RAILING_DIM, SAGE, WELL,
};
use super::widgets::{
    caption, choice_cells, flat_button, gr_meter, knob, labeled, row, segmented, segmented_mapped,
    toggle, KNOB_CELL, SWITCH_H,
};
use crate::ab::AbSlot;
use crate::mutate::apply_mutation;
use crate::wall::{DirtGroup, WallParams};
use fraility_dsp::feed::{Column, UiFeed};
use fraility_dsp::StepMode;
use nih_plug::prelude::{ParamSetter, Params};
use nih_plug_egui::egui::{
    self, pos2, vec2, Align, Align2, Context, Frame, Layout, Painter, Pos2, Rect, Shape, Stroke,
    StrokeKind, TextureHandle, Ui, UiBuilder,
};

// ---------------------------------------------------------------------------
// Pixel budget

pub const MARGIN: f32 = 8.0;
pub const GAP: f32 = 6.0;
pub const TOP_H: f32 = 56.0;
pub const STAGE_H: f32 = 236.0;
pub const CHOP_H: f32 = 132.0;
pub const HEADER_H: f32 = 20.0;
pub const PAD: f32 = 6.0;
pub const DIRT_W: f32 = 150.0;
pub const REVERB_W: f32 = 150.0;
pub const SCULPT_W: f32 = 132.0;
pub const POCKET_W: f32 = 150.0;
pub const SCOPE_W: f32 = 360.0;
/// Room reserved for the title before the top-bar controls.
pub const TITLE_W: f32 = 196.0;
/// Width of the Chop strip's control column (pattern, rate, drop source).
pub const CHOP_COL_W: f32 = 132.0;
/// Stage 1 widths for the two plugins.
pub const SYNTH_SOURCE_W: f32 = 380.0;
pub const FX_SOURCE_W: f32 = 124.0;

/// The fixed window size for a Stage 1 panel of `source_w` pixels.
pub fn window_size(source_w: f32) -> (u32, u32) {
    let w = 2.0 * MARGIN + source_w + 2.0 * DIRT_W + REVERB_W + SCULPT_W + POCKET_W + 5.0 * GAP;
    let h = 2.0 * MARGIN + TOP_H + STAGE_H + CHOP_H + 2.0 * GAP;
    (w.ceil() as u32, h.ceil() as u32)
}

/// Every region of the editor, computed from the Stage 1 width.
#[derive(Debug, Clone, Copy)]
pub struct EditorLayout {
    pub top: Rect,
    /// Source, Dirt 1, Reverb, Sculpt, Dirt 2, Pocket.
    pub stages: [Rect; 6],
    pub chop: Rect,
}

impl EditorLayout {
    pub fn new(source_w: f32) -> Self {
        let (w, _) = window_size(source_w);
        let inner_w = w as f32 - 2.0 * MARGIN;
        let top = Rect::from_min_size(pos2(MARGIN, MARGIN), vec2(inner_w, TOP_H));
        let y = top.bottom() + GAP;
        let widths = [source_w, DIRT_W, REVERB_W, SCULPT_W, DIRT_W, POCKET_W];
        let mut x = MARGIN;
        let stages = widths.map(|w| {
            let r = Rect::from_min_size(pos2(x, y), vec2(w, STAGE_H));
            x += w + GAP;
            r
        });
        let chop = Rect::from_min_size(pos2(MARGIN, y + STAGE_H + GAP), vec2(inner_w, CHOP_H));
        Self { top, stages, chop }
    }

    /// The top-bar control row (STATE, COPY, MUTATE).
    pub fn controls(&self) -> Rect {
        Rect::from_min_max(
            pos2(self.top.left() + TITLE_W, self.top.top() + 8.0),
            pos2(self.top.right() - SCOPE_W - 40.0, self.top.bottom() - 8.0),
        )
    }

    /// The scope inside the top bar.
    pub fn scope(&self) -> Rect {
        Rect::from_min_size(
            pos2(self.top.right() - SCOPE_W - 26.0, self.top.top() + 5.0),
            vec2(SCOPE_W, self.top.height() - 10.0),
        )
    }

    /// Inner (padded) area of a panel.
    pub fn inner(panel: Rect) -> Rect {
        Rect::from_min_max(
            pos2(panel.left() + PAD, panel.top() + HEADER_H + PAD),
            pos2(panel.right() - PAD, panel.bottom() - PAD),
        )
    }

    /// The Chop strip's control column.
    pub fn chop_controls(&self) -> Rect {
        let inner = Self::inner(self.chop);
        Rect::from_min_size(inner.min, vec2(CHOP_COL_W, inner.height()))
    }

    /// The Click/Smooth knob cell.
    pub fn chop_smooth(&self) -> Rect {
        let c = self.chop_controls();
        Rect::from_min_size(pos2(c.right() + 8.0, c.top() + 10.0), KNOB_CELL)
    }

    /// The Glide knob cell, right of Click/Smooth.
    pub fn chop_glide(&self) -> Rect {
        let s = self.chop_smooth();
        Rect::from_min_size(pos2(s.right() + 4.0, s.top()), KNOB_CELL)
    }

    /// The 16 step blocks.
    pub fn steps(&self) -> Rect {
        let inner = Self::inner(self.chop);
        Rect::from_min_max(
            pos2(self.chop_glide().right() + 14.0, inner.top() + 8.0),
            pos2(inner.right(), inner.bottom() - 16.0),
        )
    }
}

// ---------------------------------------------------------------------------
// State

/// GUI-only state kept across editor reopenings (egui user state).
#[derive(Default)]
pub struct EditorState {
    /// Grain textures; re-baked in [`build`] because the egui context is
    /// recreated each time the editor opens.
    grain: Vec<TextureHandle>,
    ring: Vec<Column>,
    display: Vec<Column>,
    peaks: [f32; 2],
    gain_reduction: f32,
    last_heartbeat: u32,
    last_beat_at: f64,
    frame: u64,
    overflow: Vec<String>,
}

impl EditorState {
    /// Panels whose contents spilled outside their frame in the last frame
    /// (layout regression check for tests).
    pub fn overflowing(&self) -> &[String] {
        &self.overflow
    }
}

/// What a plugin passes to [`draw`].
pub struct EditorSpec<'a> {
    /// `FRAILITY SYNTH` / `FRAILITY FX`.
    pub title: &'static str,
    /// The Stage 1 panel title.
    pub source_title: &'static str,
    pub source_width: f32,
    /// The plugin's top-level params (A/B covers all of them).
    pub params: &'a dyn Params,
    pub wall: &'a WallParams,
    pub feed: &'a UiFeed,
}

/// The editor's `build` callback: theme and textures.
pub fn build(ctx: &Context, state: &mut EditorState) {
    theme::install(ctx);
    state.grain = bake(ctx);
    // The new window's clock starts at 0; forget the old beat time.
    state.last_beat_at = f64::NEG_INFINITY;
}

/// Per-frame paint context shared by the panels.
struct Look<'a> {
    grain: &'a [TextureHandle],
    drive: f32,
    time: f64,
}

/// Draws the whole editor. `source` fills the Stage 1 panel; `drop_source`
/// fills the Drop Source slot of the Chop strip.
pub fn draw(
    ctx: &Context,
    setter: &ParamSetter,
    state: &mut EditorState,
    spec: &EditorSpec,
    source: impl FnOnce(&mut Ui),
    drop_source: impl FnOnce(&mut Ui),
) {
    state.frame = state.frame.wrapping_add(1);
    let time = ctx.input(|i| i.time);
    let wall = spec.wall;
    let drive = 0.5 * (wall.dirt1.drive.value() + wall.dirt2.drive.value());
    update_meters(state, spec.feed, time);
    let layout = EditorLayout::new(spec.source_width);
    let mut overflow = Vec::new();

    egui::CentralPanel::default()
        .frame(Frame::default().fill(CANVAS))
        .show(ctx, |ui| {
            let look = Look {
                grain: &state.grain,
                drive,
                time,
            };
            // Faint grain on the canvas itself.
            paint_grain(
                ui.painter(),
                look.grain,
                ui.max_rect(),
                drive * 0.4,
                time,
                0xCA,
            );

            overflow.extend(top_bar(ui, setter, state, spec, &layout));

            let look = Look {
                grain: &state.grain,
                drive,
                time,
            };
            let [src, d1, rv, eq, d2, mp] = layout.stages;
            let gr = state.gain_reduction;
            overflow.extend(
                [
                    panel(ui, &look, src, "01", spec.source_title, 1, source),
                    panel(ui, &look, d1, "02", "DIRT 1", 2, |ui| {
                        dirt_body(ui, setter, &wall.dirt1)
                    }),
                    panel(ui, &look, rv, "03", "LUSH REVERB", 3, |ui| {
                        reverb_body(ui, setter, wall)
                    }),
                    panel(ui, &look, eq, "04", "SCULPT EQ", 4, |ui| {
                        sculpt_body(ui, setter, wall)
                    }),
                    panel(ui, &look, d2, "05", "DIRT 2", 5, |ui| {
                        dirt_body(ui, setter, &wall.dirt2)
                    }),
                    panel(ui, &look, mp, "07", "MIX POCKET", 7, |ui| {
                        pocket_body(ui, setter, wall, gr)
                    }),
                ]
                .into_iter()
                .flatten(),
            );
            flow_arrows(ui.painter(), &layout);

            let playhead = playhead(state, spec.feed, time);
            let look = Look {
                grain: &state.grain,
                drive,
                time,
            };
            overflow.extend(chop_panel(
                ui,
                &look,
                setter,
                wall,
                &layout,
                playhead,
                drop_source,
            ));
        });
    state.overflow = overflow;
}

fn update_meters(state: &mut EditorState, feed: &UiFeed, time: f64) {
    let peaks = feed.take_peaks();
    for (held, p) in state.peaks.iter_mut().zip(peaks) {
        *held = p.max(*held * 0.9);
    }
    state.gain_reduction = feed.gain_reduction_db().max(state.gain_reduction - 0.4);
    let beat = feed.heartbeat();
    if beat != state.last_heartbeat {
        state.last_heartbeat = beat;
        state.last_beat_at = time;
    }
}

/// The step to highlight, if audio published a block in the last 250 ms.
fn playhead(state: &EditorState, feed: &UiFeed, time: f64) -> Option<usize> {
    playhead_alive(state.last_heartbeat, state.last_beat_at, time).then(|| feed.step().0)
}

/// Whether audio published a block in the last 250 ms. egui's clock
/// restarts with every editor window, so a beat time from a previous
/// opening (in the "future") does not count.
fn playhead_alive(last_heartbeat: u32, last_beat_at: f64, time: f64) -> bool {
    last_heartbeat != 0 && (0.0..0.25).contains(&(time - last_beat_at))
}

/// Runs `add` in a child UI confined to `rect`. Returns whether the
/// contents overflowed `rect`.
fn child(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui)) -> bool {
    let used = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                add(ui);
                ui.min_rect()
            },
        )
        .inner;
    !rect.expand(0.5).contains_rect(used)
}

/// A stage panel: sage fill, chroma grain, 1 px railing frame and a
/// monospace header with the stage number.
fn panel(
    ui: &mut Ui,
    look: &Look,
    rect: Rect,
    index: &str,
    title: &str,
    salt: u32,
    add: impl FnOnce(&mut Ui),
) -> Option<String> {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, SAGE);
    paint_grain(&painter, look.grain, rect, look.drive, look.time, salt);
    header(&painter, rect, index, title);
    painter.rect_stroke(rect, 0.0, theme::rail(), StrokeKind::Inside);
    child(ui, EditorLayout::inner(rect), add).then(|| title.to_owned())
}

fn header(painter: &Painter, rect: Rect, index: &str, title: &str) {
    let band = Rect::from_min_size(rect.min, vec2(rect.width(), HEADER_H));
    painter.rect_filled(band, 0.0, WELL);
    let idx = painter.text(
        pos2(band.left() + PAD, band.center().y),
        Align2::LEFT_CENTER,
        index,
        mono(theme::TEXT_HEADER),
        AMBER,
    );
    painter.text(
        pos2(idx.right() + 6.0, band.center().y),
        Align2::LEFT_CENTER,
        title,
        mono(theme::TEXT_HEADER),
        RAILING,
    );
    painter.line_segment([band.left_bottom(), band.right_bottom()], theme::rail());
}

/// Small railing chevrons in the gaps between stage panels.
fn flow_arrows(painter: &Painter, layout: &EditorLayout) {
    for pair in layout.stages.windows(2) {
        let [a, _] = pair else { continue };
        let x = a.right() + GAP / 2.0;
        let y = a.top() + HEADER_H / 2.0;
        painter.add(Shape::convex_polygon(
            vec![
                pos2(x - 2.0, y - 4.0),
                pos2(x + 2.5, y),
                pos2(x - 2.0, y + 4.0),
            ],
            RAILING,
            Stroke::NONE,
        ));
    }
}

fn seed_from_clock() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() ^ d.as_secs() as u32)
        .unwrap_or(0x1234_5678)
}

// ---------------------------------------------------------------------------
// Top bar

fn top_bar(
    ui: &mut Ui,
    setter: &ParamSetter,
    state: &mut EditorState,
    spec: &EditorSpec,
    layout: &EditorLayout,
) -> Option<String> {
    let rect = layout.top;
    let wall = spec.wall;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, WELL);
    painter.rect_stroke(rect, 0.0, theme::rail(), StrokeKind::Inside);

    // Title, chromatically split while the limiter works hard.
    let split = (state.gain_reduction / 2.0).clamp(0.0, 3.0).round();
    let title_pos = pos2(rect.left() + 10.0, rect.top() + 18.0);
    if split > 0.0 {
        for (dx, c) in [(-split, MAGENTA), (split, CYAN)] {
            painter.text(
                title_pos + vec2(dx, 0.0),
                Align2::LEFT_CENTER,
                spec.title,
                mono(theme::TEXT_TITLE),
                c.gamma_multiply(0.8),
            );
        }
    }
    let title_rect = painter.text(
        title_pos,
        Align2::LEFT_CENTER,
        spec.title,
        mono(theme::TEXT_TITLE),
        RAILING,
    );
    painter.text(
        pos2(rect.left() + 10.0, rect.top() + 40.0),
        Align2::LEFT_CENTER,
        "WALL ENGINE · 7 STAGES",
        mono(theme::TEXT_CAPTION),
        RAILING_DIM,
    );

    let store = || GuiParamStore::new(setter.raw_context, spec.params, &wall.patterns);
    let mut spilled = title_rect.right() + 2.0 * split > layout.controls().left();
    spilled |= child(ui, layout.controls(), |ui| {
        row(ui, |ui| {
            labeled(ui, "STATE", |ui| {
                let active = wall.ab.active();
                let idx = usize::from(active == AbSlot::B);
                let (_, clicked) = choice_cells(ui, vec2(56.0, SWITCH_H), &["A", "B"], idx, CYAN);
                if let Some(i) = clicked {
                    let target = if i == 0 { AbSlot::A } else { AbSlot::B };
                    if target != active {
                        wall.ab.switch_to(target, &store());
                    }
                }
            });
            ui.add_space(6.0);
            labeled(ui, "COPY", |ui| {
                let from = wall.ab.active();
                let name = |s: AbSlot| if s == AbSlot::A { "A" } else { "B" };
                let label = format!("{} → {}", name(from), name(from.other()));
                let r = flat_button(ui, vec2(64.0, SWITCH_H), &label, CYAN, false)
                    .on_hover_text("Copy the active state into the other slot");
                if r.clicked() {
                    wall.ab.copy(from, from.other(), &store());
                }
            });
            ui.add_space(6.0);
            labeled(ui, "MUTATE", |ui| {
                let r = flat_button(ui, vec2(64.0, SWITCH_H), "MUTATE", MAGENTA, false)
                    .on_hover_text("Nudge Dirt modes and drives, the mid boost and 2–4 steps");
                if r.clicked() {
                    apply_mutation(wall, &store(), &Default::default(), seed_from_clock());
                }
            });
        });
    });

    // Scope and peak LEDs, right-aligned.
    let scope = layout.scope();
    state.ring.resize(SCOPE_READ, Column::default());
    spec.feed.columns_into(&mut state.ring);
    let display = (scope.width() / PX) as usize;
    let mut merged = std::mem::take(&mut state.display);
    merge_columns(&state.ring, display, &mut merged);
    paint_scope(&painter, scope, &merged, state.frame);
    state.display = merged;
    for (c, peak) in state.peaks.iter().enumerate() {
        let led = Rect::from_min_size(
            pos2(scope.right() + 6.0 + c as f32 * 8.0, scope.top()),
            vec2(6.0, scope.height()),
        );
        paint_peak(&painter, led, *peak);
    }
    spilled.then(|| "TOP BAR".to_owned())
}

// ---------------------------------------------------------------------------
// Stage bodies

fn dirt_body(ui: &mut Ui, setter: &ParamSetter, d: &DirtGroup) {
    let w = ui.available_width();
    labeled(ui, "ANALOG DRIVE", |ui| {
        segmented(
            ui,
            setter,
            &d.analog,
            &["OD", "FUZZ", "SAG", "FOLD", "OCT"],
            w,
            AMBER,
        );
    });
    row(ui, |ui| {
        knob(ui, setter, &d.drive, "DRIVE", AMBER);
        knob(ui, setter, &d.mix, "MIX", RAILING);
    });
    ui.add_space(4.0);
    labeled(ui, "DIGITAL CRUSH", |ui| {
        segmented(ui, setter, &d.digital, &["CLIP", "BITS", "SRR"], w, MAGENTA);
    });
    row(ui, |ui| {
        knob(ui, setter, &d.crush, "CRUSH", MAGENTA);
        ui.vertical(|ui| {
            ui.add_space(14.0);
            caption(ui, "STEREO");
            toggle(
                ui,
                setter,
                &d.stereo_offset,
                vec2(w - KNOB_CELL.x - 2.0, SWITCH_H),
                "OFFSET",
                "OFFSET",
                ACID,
            );
        });
    });
}

fn reverb_body(ui: &mut Ui, setter: &ParamSetter, wall: &WallParams) {
    let w = ui.available_width();
    row(ui, |ui| {
        knob(ui, setter, &wall.reverb_size, "SIZE", CYAN);
        knob(ui, setter, &wall.reverb_mix, "MIX", CYAN);
    });
    row(ui, |ui| {
        knob(ui, setter, &wall.reverb_tone, "TONE", CYAN);
        knob(ui, setter, &wall.reverb_sway, "SWAY", MAGENTA);
    });
    ui.add_space(8.0);
    toggle(
        ui,
        setter,
        &wall.reverb_freeze,
        vec2(w, 28.0),
        "FROZEN",
        "FREEZE",
        CYAN,
    );
}

fn sculpt_body(ui: &mut Ui, setter: &ParamSetter, wall: &WallParams) {
    row(ui, |ui| {
        knob(ui, setter, &wall.low_cut, "LO CUT", RAILING);
        knob(ui, setter, &wall.high_cut, "HI CUT", RAILING);
    });
    row(ui, |ui| {
        knob(ui, setter, &wall.mid_freq, "MID", AMBER);
        knob(ui, setter, &wall.mid_gain, "BOOST", AMBER);
    });
}

fn pocket_body(ui: &mut Ui, setter: &ParamSetter, wall: &WallParams, gain_reduction: f32) {
    let w = ui.available_width();
    toggle(
        ui,
        setter,
        &wall.pocket_active,
        vec2(w, 22.0),
        "ACTIVE",
        "BYPASS",
        ACID,
    );
    ui.add_space(4.0);
    row(ui, |ui| {
        knob(ui, setter, &wall.pocket_scoop, "SCOOP", ACID);
        knob(ui, setter, &wall.pocket_width, "WIDTH", ACID);
    });
    ui.add_space(8.0);
    caption(ui, "LIMIT -0.3 dBFS");
    gr_meter(ui, vec2(w, 10.0), gain_reduction, 12.0);
    caption(ui, &format!("GR {gain_reduction:4.1} dB"));
}

// ---------------------------------------------------------------------------
// Chop strip

fn chop_panel(
    ui: &mut Ui,
    look: &Look,
    setter: &ParamSetter,
    wall: &WallParams,
    layout: &EditorLayout,
    playhead: Option<usize>,
    drop_source: impl FnOnce(&mut Ui),
) -> Option<String> {
    let rect = layout.chop;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, SAGE);
    paint_grain(&painter, look.grain, rect, look.drive, look.time, 6);
    header(&painter, rect, "06", "CHOP SEQUENCER");
    legend(&painter, rect);
    painter.rect_stroke(rect, 0.0, theme::rail(), StrokeKind::Inside);

    const COL_W: f32 = CHOP_COL_W;
    let mut spilled = child(ui, layout.chop_controls(), |ui| {
        labeled(ui, "PATTERN", |ui| {
            segmented(
                ui,
                setter,
                &wall.chop_slot,
                &["A", "B", "C", "D"],
                COL_W,
                AMBER,
            );
        });
        labeled(ui, "RATE (BARS · 1/N)", |ui| {
            // Slowest to fastest; the slow rates were appended to the enum.
            segmented_mapped(
                ui,
                setter,
                &wall.chop_rate,
                &["2B", "1B", "2", "4", "8", "16", "32"],
                &[6, 5, 4, 3, 0, 1, 2],
                COL_W,
                AMBER,
            )
            .on_hover_text("Chop Rate: 2 bars, 1 bar, 1/2, 1/4, 1/8, 1/16, 1/32");
        });
        labeled(ui, "DROP SOURCE", drop_source);
    });
    spilled |= child(ui, layout.chop_smooth(), |ui| {
        knob(ui, setter, &wall.chop_smooth, "SMOOTH", RAILING)
            .on_hover_text("Click / Smooth: 0% hard clicks, 100% micro-fades");
    });
    spilled |= child(ui, layout.chop_glide(), |ui| {
        knob(ui, setter, &wall.chop_glide, "GLIDE", RAILING)
            .on_hover_text("Glide: 0% only Click / Smooth acts; up to 4-step crossfades");
    });

    step_strip(
        ui,
        layout.steps(),
        &wall.patterns,
        wall.active_slot(),
        playhead,
    );
    spilled.then(|| "CHOP SEQUENCER".to_owned())
}

fn legend(painter: &Painter, rect: Rect) {
    let mut x = rect.right() - PAD;
    let y = rect.top() + HEADER_H / 2.0;
    for mode in StepMode::ALL.iter().rev() {
        let r = painter.text(
            pos2(x, y),
            Align2::RIGHT_CENTER,
            format!("{} {}", step_glyph(*mode), step_short_name(*mode)),
            mono(theme::TEXT_CAPTION),
            RAILING,
        );
        let swatch = Rect::from_center_size(Pos2::new(r.left() - 8.0, y), vec2(8.0, 8.0));
        painter.rect_filled(swatch, 0.0, step_color(*mode));
        painter.rect_stroke(
            swatch,
            0.0,
            Stroke::new(1.0_f32, RAILING_DIM),
            StrokeKind::Inside,
        );
        x = swatch.left() - 10.0;
    }
    // The hint only where it clears the "06 CHOP SEQUENCER" header.
    let hint = "CLICK/DRAG PAINTS · RIGHT ERASES";
    let hint_w = hint.chars().count() as f32 * theme::TEXT_CAPTION * 0.62;
    if x - hint_w > rect.left() + 190.0 {
        painter.text(
            pos2(x, y),
            Align2::RIGHT_CENTER,
            hint,
            mono(theme::TEXT_CAPTION),
            RAILING_DIM,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playhead_needs_a_recent_beat_from_this_window() {
        assert!(playhead_alive(7, 10.0, 10.1));
        assert!(!playhead_alive(7, 10.0, 10.3));
        assert!(!playhead_alive(0, 10.0, 10.1), "no audio yet");
        // Reopened editor: clock restarted below the stored beat time.
        assert!(!playhead_alive(7, 120.0, 0.02));
        assert!(!playhead_alive(7, f64::NEG_INFINITY, 0.02));
    }

    #[test]
    fn layout_fits_the_window() {
        for source in [SYNTH_SOURCE_W, FX_SOURCE_W] {
            let (w, h) = window_size(source);
            let l = EditorLayout::new(source);
            let window = Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32));
            assert!(window.contains_rect(l.top));
            assert!(window.contains_rect(l.chop));
            for s in l.stages {
                assert!(window.contains_rect(s));
                assert!(s.top() >= l.top.bottom() && s.bottom() <= l.chop.top());
            }
            assert!((l.stages[5].right() - (w as f32 - MARGIN)).abs() < 1.0);
            for pair in l.stages.windows(2) {
                assert!(pair[0].right() < pair[1].left());
            }
        }
        assert_eq!(window_size(SYNTH_SOURCE_W), (1158, 452));
        assert_eq!(window_size(FX_SOURCE_W), (902, 452));
    }
}
