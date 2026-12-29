//! The shared single-screen editor.
//!
//! Layout (base size in points; the window scale multiplies it):
//! - **Top bar:** title, factory presets, A|B, Copy, Undo, window size;
//!   Mutate with its amount and section locks; the RGB-dither scope
//! - **Stage row:** `01` source (plugin-specific) · `02` Dirt 1 · `03` Lush
//!   Reverb · `04` Texture · `05` Sculpt EQ · `06` Dirt 2 · `08` Mix Pocket
//! - **Chop strip** (`07`, full width): pattern, presets, rate, tail, Drop
//!   Source; Smooth, Glide, Depth, Swing, Drop Trim; brush, steps, levels
//!   and the step editor
//!
//! Each plugin passes its Stage 1 body and its Drop Source control as
//! closures; everything else is drawn here from [`WallParams`].

use super::chop::{sequencer, SeqLayout, SeqState};
use super::curves::{decay_db, sculpt_db};
use super::nudge::Nudge;
use super::scale::{fit, UiScale, SCALES};
use super::scope::{merge_columns, paint_peak, paint_scope, PX, SCOPE_READ};
use super::status::{EngineStatus, FreezeState};
use super::store::GuiParamStore;
use super::texture::{bake, hash, paint_grain};
use super::theme::{
    self, mono, ACID, AMBER, BLEACH, CANVAS, CYAN, MAGENTA, RAILING, RAILING_DIM, SAGE, WELL,
};
use super::widgets::{
    choice_cells, drag_number, flat_button, gr_meter, group, knob, knobs_w, labeled, mark, plate,
    row, segmented, segmented_mapped, to_layer, toggle, Ctl, CAPTION_H, KNOB_CELL, SWITCH_H,
};
use crate::ab::{AbSlot, ParamStore};
use crate::audible::audible;
use crate::history::History;
use crate::mutate::{apply_mutation, MutateOptions, Section};
use crate::presets::{load_preset, PresetGroup, Voicing, FACTORY, PLAYING_PARAMS};
use crate::wall::{ids, DirtGroup, WallParams};
use fraility_dsp::feed::{Column, UiFeed};
use fraility_dsp::reverb::rt60_for_size;
use fraility_dsp::{EngineParams, PATTERN_PRESETS};
use nih_plug::prelude::{FloatParam, Param, ParamSetter, Params};
use nih_plug_egui::egui::{
    self, pos2, vec2, Align, Align2, Color32, Context, Frame, Id, Key, LayerId, Layout, Mesh,
    Order, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, TextureHandle, Ui, UiBuilder,
    Vec2,
};

// ---------------------------------------------------------------------------
// Pixel budget (points at 100 %)

pub const MARGIN: f32 = 8.0;
pub const GAP: f32 = 6.0;
pub const TOP_H: f32 = 64.0;
pub const STAGE_H: f32 = 340.0;
pub const CHOP_H: f32 = 214.0;
pub const HEADER_H: f32 = 20.0;
pub const PAD: f32 = 6.0;
pub const DIRT_W: f32 = 162.0;
pub const REVERB_W: f32 = 192.0;
pub const TEXTURE_W: f32 = 264.0;
pub const SCULPT_W: f32 = 150.0;
pub const POCKET_W: f32 = 150.0;
/// Room reserved for the title before the top-bar controls.
pub const TITLE_W: f32 = 190.0;
/// The Chop strip's columns: switches, then knobs, then the steps.
pub const CHOP_COL_W: f32 = 210.0;
/// Stage 1 widths for the two plugins.
pub const SYNTH_SOURCE_W: f32 = 296.0;
pub const FX_SOURCE_W: f32 = 140.0;

/// The base window size for a Stage 1 panel of `source_w` points.
pub fn window_size(source_w: f32) -> (u32, u32) {
    let w = 2.0 * MARGIN
        + source_w
        + 2.0 * DIRT_W
        + REVERB_W
        + TEXTURE_W
        + SCULPT_W
        + POCKET_W
        + 6.0 * GAP;
    let h = 2.0 * MARGIN + TOP_H + STAGE_H + CHOP_H + 2.0 * GAP;
    (w.ceil() as u32, h.ceil() as u32)
}

/// Every region of the editor, computed from the Stage 1 width.
#[derive(Debug, Clone, Copy)]
pub struct EditorLayout {
    pub top: Rect,
    /// Source, Dirt 1, Reverb, Texture, Sculpt, Dirt 2, Pocket.
    pub stages: [Rect; 7],
    pub chop: Rect,
}

impl EditorLayout {
    pub fn new(source_w: f32) -> Self {
        let (w, _) = window_size(source_w);
        let inner_w = w as f32 - 2.0 * MARGIN;
        let top = Rect::from_min_size(pos2(MARGIN, MARGIN), vec2(inner_w, TOP_H));
        let y = top.bottom() + GAP;
        let widths = [
            source_w, DIRT_W, REVERB_W, TEXTURE_W, SCULPT_W, DIRT_W, POCKET_W,
        ];
        let mut x = MARGIN;
        let stages = widths.map(|w| {
            let r = Rect::from_min_size(pos2(x, y), vec2(w, STAGE_H));
            x += w + GAP;
            r
        });
        let chop = Rect::from_min_size(pos2(MARGIN, y + STAGE_H + GAP), vec2(inner_w, CHOP_H));
        Self { top, stages, chop }
    }

    /// The two top-bar control rows.
    pub fn controls(&self) -> [Rect; 2] {
        let left = self.top.left() + TITLE_W;
        let right = self.scope().left() - 12.0;
        [
            Rect::from_min_max(
                pos2(left, self.top.top() + 7.0),
                pos2(right, self.top.top() + 7.0 + SWITCH_H + 4.0),
            ),
            Rect::from_min_max(
                pos2(left, self.top.bottom() - 7.0 - SWITCH_H - 4.0),
                pos2(right, self.top.bottom() - 7.0),
            ),
        ]
    }

    /// The scope inside the top bar.
    pub fn scope(&self) -> Rect {
        let left = self.top.left() + TITLE_W + 640.0;
        Rect::from_min_max(
            pos2(left, self.top.top() + 6.0),
            pos2(self.top.right() - 26.0, self.top.bottom() - 6.0),
        )
    }

    /// Inner (padded) area of a panel.
    pub fn inner(panel: Rect) -> Rect {
        Rect::from_min_max(
            pos2(panel.left() + PAD, panel.top() + HEADER_H + PAD),
            pos2(panel.right() - PAD, panel.bottom() - PAD),
        )
    }

    /// The Chop strip's switch column.
    pub fn chop_controls(&self) -> Rect {
        let inner = Self::inner(self.chop);
        Rect::from_min_size(inner.min, vec2(CHOP_COL_W, inner.height()))
    }

    /// The Chop strip's knob block (3 x 2).
    pub fn chop_knobs(&self) -> Rect {
        let c = self.chop_controls();
        Rect::from_min_size(
            pos2(c.right() + 12.0, c.top()),
            vec2(knobs_w(3), c.height()),
        )
    }

    /// Brushes, steps, levels and the step editor.
    pub fn steps(&self) -> Rect {
        let inner = Self::inner(self.chop);
        Rect::from_min_max(
            pos2(self.chop_knobs().right() + 14.0, inner.top()),
            inner.max,
        )
    }

    pub fn seq(&self) -> SeqLayout {
        SeqLayout::new(self.steps())
    }
}

// ---------------------------------------------------------------------------
// State

/// An open menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Presets,
    Patterns,
}

/// GUI-only state kept across editor reopenings (egui user state).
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
    pub seq: SeqState,
    pub history: History,
    pub mutate: MutateOptions,
    pub menu: Option<Menu>,
    menu_anchor: [Rect; 2],
    /// The last factory preset loaded, and a one-line notice.
    pub preset: Option<&'static str>,
    pub notice: String,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            grain: Vec::new(),
            ring: Vec::new(),
            display: Vec::new(),
            peaks: [0.0; 2],
            gain_reduction: 0.0,
            last_heartbeat: 0,
            last_beat_at: f64::NEG_INFINITY,
            frame: 0,
            overflow: Vec::new(),
            seq: SeqState::default(),
            history: History::default(),
            mutate: MutateOptions::default(),
            menu: None,
            menu_anchor: [Rect::NOTHING; 2],
            preset: None,
            notice: String::new(),
        }
    }
}

impl EditorState {
    /// Panels whose contents spilled outside their frame in the last frame
    /// (layout regression check for tests).
    pub fn overflowing(&self) -> &[String] {
        &self.overflow
    }
}

/// Plugin params a preset sets besides the wall (the synth's own).
pub type PresetExtra<'a> = &'a dyn Fn(&Voicing) -> Vec<(&'static str, f32)>;

/// What a plugin passes to [`draw`].
pub struct EditorSpec<'a> {
    /// `FRAILITY SYNTH` / `FRAILITY FX`.
    pub title: &'static str,
    /// The Stage 1 panel title.
    pub source_title: &'static str,
    pub source_width: f32,
    /// The plugin's top-level params (A/B, undo and presets cover them).
    pub params: &'a dyn Params,
    pub wall: &'a WallParams,
    pub feed: &'a UiFeed,
    pub status: &'a EngineStatus,
    pub scale: &'a UiScale,
    /// The FX's sidechain amount (drawn in Mix Pocket).
    pub sidechain: Option<&'a FloatParam>,
    pub preset_extra: PresetExtra<'a>,
}

/// The editor's `build` callback: theme and textures.
pub fn build(ctx: &Context, state: &mut EditorState) {
    theme::install(ctx);
    state.grain = bake(ctx);
    // The new window's clock starts at 0; forget the old beat time.
    state.last_beat_at = f64::NEG_INFINITY;
    state.menu = None;
}

/// Per-frame paint context shared by the panels.
struct Look<'a> {
    grain: &'a [TextureHandle],
    drive: f32,
    time: f64,
}

/// The layer the editor draws into (transformed to fit the window).
pub fn editor_layer() -> LayerId {
    LayerId::new(Order::Middle, Id::new("fraility-editor"))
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
    super::widgets::track_gestures(ctx, spec.scale);
    let time = ctx.input(|i| i.time);
    let wall = spec.wall;
    let drive = 0.5 * (wall.dirt1.drive.value() + wall.dirt2.drive.value());
    update_meters(state, spec.feed, time);
    let layout = EditorLayout::new(spec.source_width);
    let (w, h) = window_size(spec.source_width);
    let design = vec2(w as f32, h as f32);
    let mut overflow = Vec::new();
    let nudge = spec.scale.nudge();
    nudge.frame(spec.feed.heartbeat(), wall.dirt2.stereo_offset.as_ptr());
    let mut ep = wall.engine_params();
    if let Some(sc) = spec.sidechain {
        ep.pocket.sidechain = sc.value();
    }

    // Letterbox behind, the editor in its own (transformed) layer on top.
    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(WELL))
        .show(ctx, |_| {});
    ctx.set_transform_layer(editor_layer(), fit(ctx.screen_rect(), design));
    egui::Area::new(editor_layer().id)
        .order(Order::Middle)
        .fixed_pos(Pos2::ZERO)
        .default_size(design)
        .constrain(false)
        .movable(false)
        .show(ctx, |ui| {
            let full = Rect::from_min_size(Pos2::ZERO, design);
            ui.set_clip_rect(full);
            ui.expand_to_include_rect(full);
            ui.painter().rect_filled(full, 0.0, CANVAS);
            let look = Look {
                grain: &state.grain,
                drive,
                time,
            };
            paint_grain(ui.painter(), look.grain, full, drive * 0.6, time, 0xCA);
            decay_blocks(ui.painter(), full, 0xCA, CANVAS);

            overflow.extend(top_bar(ui, setter, state, spec, &layout));

            let look = Look {
                grain: &state.grain,
                drive,
                time,
            };
            let [src, d1, rv, tx, eq, d2, mp] = layout.stages;
            let gr = state.gain_reduction;
            let freeze = spec.status.freeze();
            overflow.extend(
                [
                    panel(ui, &look, src, "01", spec.source_title, 1, source),
                    panel(ui, &look, d1, "02", "DIRT 1", 2, |ui| {
                        dirt_body(ui, setter, &wall.dirt1, "d1", &ep)
                    }),
                    panel(ui, &look, rv, "03", "LUSH REVERB", 3, |ui| {
                        reverb_body(ui, setter, wall, &ep, freeze, time)
                    }),
                    panel(ui, &look, tx, "04", "TEXTURE", 4, |ui| {
                        texture_body(ui, setter, wall, &ep)
                    }),
                    panel(ui, &look, eq, "05", "SCULPT EQ", 5, |ui| {
                        sculpt_body(ui, setter, wall, &ep)
                    }),
                    panel(ui, &look, d2, "06", "DIRT 2", 6, |ui| {
                        dirt_body(ui, setter, &wall.dirt2, "d2", &ep)
                    }),
                    panel(ui, &look, mp, "08", "MIX POCKET", 8, |ui| {
                        pocket_body(ui, setter, wall, spec.sidechain, gr)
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
            let (seq, anchor) = (&mut state.seq, &mut state.menu_anchor[1]);
            let mut toggle_menu = false;
            overflow.extend(chop_panel(
                ui,
                &look,
                setter,
                wall,
                &ep,
                &layout,
                playhead,
                seq,
                nudge,
                (anchor, &mut toggle_menu),
                drop_source,
            ));
            if toggle_menu {
                state.menu = match state.menu {
                    Some(Menu::Patterns) => None,
                    _ => Some(Menu::Patterns),
                };
            }
            menus(ui, setter, state, spec, full);
        });
    state.overflow = overflow;
    let pointer_down = ctx.input(|i| i.pointer.any_down());
    nudge.flush(pointer_down, setter.raw_context);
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

/// Static low-res "compression" blocks: a few 8 px squares a shade off the
/// field, seeded per panel, like a re-saved JPEG.
fn decay_blocks(painter: &Painter, rect: Rect, salt: u32, base: Color32) {
    let n = ((rect.width() * rect.height()) / 9_000.0) as u32;
    for k in 0..n {
        let h = hash(salt.wrapping_mul(7919) ^ k.wrapping_mul(104_729));
        let x = rect.left() + (h % 1000) as f32 / 1000.0 * (rect.width() - 16.0);
        let y = rect.top() + ((h >> 10) % 1000) as f32 / 1000.0 * (rect.height() - 16.0);
        let size = if h & 1 == 0 { 8.0 } else { 16.0 };
        let tint = theme::ACCENTS[((h >> 20) % 4) as usize];
        let c = base.lerp_to_gamma(tint, 0.12);
        painter.rect_filled(
            Rect::from_min_size(pos2(x.floor(), y.floor()), vec2(size, 8.0)),
            0.0,
            c,
        );
    }
}

/// A sun-bleached wash fading down from the top of a panel.
fn bleach(painter: &Painter, rect: Rect) {
    let mid = pos2(rect.right(), rect.top() + rect.height() * 0.45);
    let mut mesh = Mesh::default();
    let clear = Color32::TRANSPARENT;
    let washed = BLEACH;
    mesh.colored_vertex(rect.left_top(), washed);
    mesh.colored_vertex(rect.right_top(), washed);
    mesh.colored_vertex(mid, clear);
    mesh.colored_vertex(pos2(rect.left(), mid.y), clear);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// A stage panel: sage fill, bleach, chroma grain, compression blocks, a
/// 1 px railing frame and a monospace header with the stage number.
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
    decay_blocks(&painter, rect, salt, SAGE);
    bleach(&painter, rect);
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

fn chevron(painter: &Painter, tip: Pos2, dir: Vec2) {
    let side = vec2(-dir.y, dir.x);
    painter.add(Shape::convex_polygon(
        vec![
            tip - dir * 4.5 + side * 4.0,
            tip,
            tip - dir * 4.5 - side * 4.0,
        ],
        RAILING,
        Stroke::NONE,
    ));
}

/// Railing chevrons for the signal flow: 01 → … → 06, down into the Chop
/// strip (07) and up into Mix Pocket (08).
fn flow_arrows(painter: &Painter, layout: &EditorLayout) {
    let s = &layout.stages;
    for pair in s[..6].windows(2) {
        let [a, _] = pair else { continue };
        chevron(
            painter,
            pos2(a.right() + GAP / 2.0 + 2.0, a.top() + HEADER_H / 2.0),
            vec2(1.0, 0.0),
        );
    }
    let gap_y = layout.chop.top() - GAP / 2.0;
    chevron(painter, pos2(s[5].center().x, gap_y + 2.5), vec2(0.0, 1.0));
    chevron(painter, pos2(s[6].center().x, gap_y - 2.5), vec2(0.0, -1.0));
}

fn seed_from_clock() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() ^ d.as_secs() as u32)
        .unwrap_or(0x1234_5678)
}

// ---------------------------------------------------------------------------
// Top bar

const LOCKS: [(Section, &str, &str); 6] = [
    (Section::Dirt1, "D1", "Lock Dirt 1 against Mutate"),
    (Section::Reverb, "RV", "Lock Lush Reverb against Mutate"),
    (Section::Texture, "TX", "Lock Texture against Mutate"),
    (Section::Sculpt, "EQ", "Lock Sculpt EQ against Mutate"),
    (Section::Dirt2, "D2", "Lock Dirt 2 against Mutate"),
    (Section::Chop, "CH", "Lock the Chop pattern against Mutate"),
];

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
    let title_pos = pos2(rect.left() + 10.0, rect.top() + 20.0);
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
        pos2(rect.left() + 10.0, rect.top() + 46.0),
        Align2::LEFT_CENTER,
        "WALL ENGINE · 8 STAGES",
        mono(theme::TEXT_CAPTION),
        RAILING_DIM,
    );

    let nudge = spec.scale.nudge();
    let store = || GuiParamStore::new(setter.raw_context, spec.params, &wall.patterns, nudge);
    let [row1, row2] = layout.controls();
    let mut spilled = title_rect.right() + 2.0 * split > row1.left();
    spilled |= child(ui, row1, |ui| {
        row(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
            let name = state.preset.unwrap_or("FACTORY PRESETS");
            let label = format!("{} ▾", name.to_uppercase());
            let r = flat_button(
                ui,
                vec2(196.0, SWITCH_H + 4.0),
                &label,
                AMBER,
                state.menu == Some(Menu::Presets),
            )
            .on_hover_text(
                "Factory presets: Drones, Walls and Glitches. Loading one can be undone",
            );
            state.menu_anchor[0] = r.rect;
            if r.clicked() {
                state.menu = match state.menu {
                    Some(Menu::Presets) => None,
                    _ => Some(Menu::Presets),
                };
            }
            ui.add_space(4.0);
            let active = wall.ab.active();
            let idx = usize::from(active == AbSlot::B);
            let (r, clicked) =
                choice_cells(ui, vec2(56.0, SWITCH_H + 4.0), &["A", "B"], Some(idx), CYAN);
            r.on_hover_text("A/B compare: two complete states; click to switch");
            if let Some(i) = clicked {
                let target = if i == 0 { AbSlot::A } else { AbSlot::B };
                if target != active {
                    wall.ab.switch_to(target, &store());
                    nudge.mark();
                    // The other slot's state is not this preset.
                    state.preset = None;
                }
            }
            let from = wall.ab.active();
            let n = |s: AbSlot| if s == AbSlot::A { "A" } else { "B" };
            let label = format!("{} → {}", n(from), n(from.other()));
            if flat_button(ui, vec2(64.0, SWITCH_H + 4.0), &label, CYAN, false)
                .on_hover_text("Copy the active state into the other slot")
                .clicked()
                && wall.ab.copy(from, from.other(), &store())
            {
                nudge.mark();
            }
            let active = wall.ab.active();
            let undo = match state.history.depth(active) {
                0 => "UNDO".to_owned(),
                n => format!("UNDO {n}"),
            };
            let tip = match state.history.last_label(active) {
                Some(l) => format!(
                    "Undo {} (up to 16 steps: Mutate, presets, pattern loads)",
                    l.to_lowercase()
                ),
                None => "Nothing to undo yet (Mutate, presets and pattern loads can be undone)"
                    .to_owned(),
            };
            if flat_button(ui, vec2(70.0, SWITCH_H + 4.0), &undo, AMBER, false)
                .on_hover_text(tip)
                .clicked()
            {
                let restores = undoable_ids(spec);
                if let Some((label, moved)) = state
                    .history
                    .undo(active, &store(), |id| restores.contains(&id))
                {
                    if moved {
                        nudge.mark();
                    }
                    state.notice = format!("UNDID {label}");
                    state.preset = None;
                }
            }
            ui.add_space(4.0);
            let notice = if spec.scale.pending() {
                format!("REOPEN FOR {} %", spec.scale.percent())
            } else {
                state.notice.clone()
            };
            plate(ui, &notice, Some(200.0), AMBER);
        });
    });
    spilled |= child(ui, row2, |ui| {
        row(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
            if flat_button(ui, vec2(110.0, SWITCH_H), "MUTATE", MAGENTA, false)
                .on_hover_text("Nudge the unlocked sections: circuits, drives, reverb, textures, EQ and a few steps. Only changes you can hear")
                .clicked()
            {
                state
                    .history
                    .record("MUTATE", wall.ab.active(), &store());
                if apply_mutation(wall, &store(), &state.mutate, seed_from_clock()) {
                    nudge.mark();
                }
                state.notice = "MUTATED".to_owned();
                state.preset = None;
            }
            let amount = (state.mutate.amount * 100.0).round() as u8;
            let (r, v) = drag_number(
                ui,
                Id::new("fraility-mutate-amount"),
                vec2(104.0, SWITCH_H),
                amount,
                (0, 100),
                50,
                &format!("AMOUNT {amount}%"),
            );
            mark(ui, "AMOUNT", r.rect);
            r.on_hover_text(
                "How far Mutate moves things: drag sideways or scroll (50 % is the classic amount)",
            );
            if let Some(v) = v {
                state.mutate.amount = f32::from(v) / 100.0;
            }
            plate(ui, "LOCK", None, RAILING);
            for (section, label, help) in LOCKS {
                let locked = state.mutate.locks.is_locked(section);
                if flat_button(ui, vec2(24.0, SWITCH_H), label, AMBER, locked)
                    .on_hover_text(help)
                    .clicked()
                {
                    state.mutate.locks.set(section, !locked);
                }
            }
            plate(ui, "SIZE %", None, RAILING);
            let labels: Vec<String> = SCALES.iter().map(|s| s.to_string()).collect();
            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
            let current = SCALES.iter().position(|s| *s == spec.scale.percent());
            let (r, clicked) = choice_cells(ui, vec2(150.0, SWITCH_H), &labels, current, ACID);
            r.on_hover_text("Window size; a new size applies when the editor is reopened");
            if let Some(i) = clicked {
                if let Some(&s) = SCALES.get(i) {
                    if s != spec.scale.percent() {
                        spec.scale.set_percent(s);
                        nudge.mark();
                    }
                }
            }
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

/// The params Undo puts back: everything a preset or Mutate can write (the
/// wall and the plugin's preset extras). Others, such as the FX's Input
/// Gain and Dry/Wet, keep what the user set since; so does Follow, which
/// neither writes. Allocates (on click).
fn undoable_ids(spec: &EditorSpec) -> Vec<&'static str> {
    let any = FACTORY.first().map(|p| (p.voicing)());
    let mut ids: Vec<&'static str> = spec
        .wall
        .targets(&spec.wall.engine_params())
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| *id != ids::RV_FOLLOW)
        .collect();
    if let Some(v) = any {
        ids.extend((spec.preset_extra)(&v).into_iter().map(|(id, _)| id));
    }
    ids
}

// ---------------------------------------------------------------------------
// Menus (drawn last, in the editor's own layer so they follow its transform)

fn menus(
    ui: &mut Ui,
    setter: &ParamSetter,
    state: &mut EditorState,
    spec: &EditorSpec,
    full: Rect,
) {
    let Some(menu) = state.menu else {
        return;
    };
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        state.menu = None;
        return;
    }
    let wall = spec.wall;
    let nudge = spec.scale.nudge();
    let store = || GuiParamStore::new(setter.raw_context, spec.params, &wall.patterns, nudge);
    const ITEM_H: f32 = 20.0;
    const COL_W: f32 = 176.0;
    let (anchor, cols, rows) = match menu {
        Menu::Presets => (state.menu_anchor[0], 3, 6),
        Menu::Patterns => (state.menu_anchor[1], 1, PATTERN_PRESETS.len()),
    };
    let size = vec2(
        COL_W * cols as f32 + 8.0,
        ITEM_H * (rows as f32 + 1.0) + 8.0,
    );
    let mut min = pos2(anchor.left(), anchor.bottom() + 2.0);
    if min.y + size.y > full.bottom() {
        min.y = anchor.top() - 2.0 - size.y;
    }
    min.x = min.x.min(full.right() - size.x - 4.0);
    let rect = Rect::from_min_size(min, size);
    // Absorb clicks under the menu.
    ui.interact(rect, Id::new("fraility-menu-bg"), Sense::click_and_drag());
    let painter = ui.painter();
    painter.rect_filled(
        rect.translate(vec2(3.0, 3.0)),
        0.0,
        Color32::from_black_alpha(90),
    );
    painter.rect_filled(rect, 0.0, WELL);
    painter.rect_stroke(rect, 0.0, theme::rail(), StrokeKind::Inside);

    let mut chosen: Option<usize> = None;
    let mut item = |ui: &mut Ui, r: Rect, i: usize, text: &str, help: &str, color: Color32| {
        let resp = ui
            .interact(r, Id::new(("fraility-menu-item", i)), Sense::click())
            .on_hover_text(help);
        let painter = ui.painter();
        if resp.hovered() {
            painter.rect_filled(r, 0.0, theme::lit_fill(color));
        }
        painter.text(
            pos2(r.left() + 6.0, r.center().y),
            Align2::LEFT_CENTER,
            text,
            mono(theme::TEXT_BODY),
            if resp.hovered() { WELL } else { RAILING },
        );
        if resp.clicked() {
            chosen = Some(i);
        }
    };
    match menu {
        Menu::Presets => {
            for (c, g) in PresetGroup::ALL.iter().enumerate() {
                let x = rect.left() + 4.0 + c as f32 * COL_W;
                ui.painter().text(
                    pos2(x + 6.0, rect.top() + 4.0 + ITEM_H / 2.0),
                    Align2::LEFT_CENTER,
                    g.name(),
                    mono(theme::TEXT_CAPTION),
                    AMBER,
                );
                for (r, (i, p)) in FACTORY
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.group == *g)
                    .enumerate()
                {
                    let y = rect.top() + 4.0 + ITEM_H * (r as f32 + 1.0);
                    let cell = Rect::from_min_size(pos2(x, y), vec2(COL_W - 4.0, ITEM_H));
                    mark(ui, p.name, cell);
                    let color = [ACID, CYAN, MAGENTA][c % 3];
                    item(ui, cell, i, p.name, p.note, color);
                }
            }
            if let Some(p) = chosen.and_then(|i| FACTORY.get(i)) {
                let s = store();
                state.history.record_keeping(
                    &format!("PRESET {}", p.name.to_uppercase()),
                    wall.ab.active(),
                    &s,
                    &PLAYING_PARAMS,
                );
                let extra = (spec.preset_extra)(&(p.voicing)());
                if load_preset(p, wall, &s, &extra) {
                    nudge.mark();
                }
                state.preset = Some(p.name);
                state.notice = format!("LOADED {}", p.name.to_uppercase());
                state.menu = None;
            }
        }
        Menu::Patterns => {
            ui.painter().text(
                pos2(rect.left() + 10.0, rect.top() + 4.0 + ITEM_H / 2.0),
                Align2::LEFT_CENTER,
                "INTO THE ACTIVE PATTERN",
                mono(theme::TEXT_CAPTION),
                AMBER,
            );
            for (i, p) in PATTERN_PRESETS.iter().enumerate() {
                let y = rect.top() + 4.0 + ITEM_H * (i as f32 + 1.0);
                let cell =
                    Rect::from_min_size(pos2(rect.left() + 4.0, y), vec2(COL_W - 4.0, ITEM_H));
                mark(ui, &format!("PATTERN {}", p.name), cell);
                item(
                    ui,
                    cell,
                    i,
                    p.name,
                    "Load this pattern into the active slot (undoable)",
                    AMBER,
                );
            }
            if let Some(p) = chosen.and_then(|i| PATTERN_PRESETS.get(i)) {
                let s = store();
                state.history.record(
                    &format!("PATTERN {}", p.name.to_uppercase()),
                    wall.ab.active(),
                    &s,
                );
                if s.patterns().set_pattern(wall.active_slot(), &p.steps) {
                    nudge.mark();
                }
                state.notice = format!("PATTERN {}", p.name.to_uppercase());
                state.menu = None;
            }
        }
    }
    // A press outside the menu and its button closes it.
    let (pressed, pos) = ui.input(|i| (i.pointer.any_pressed(), i.pointer.interact_pos()));
    let pos = to_layer(ui, pos);
    let anchor_hit = pos.is_some_and(|p| anchor.contains(p));
    if pressed && !anchor_hit && pos.is_some_and(|p| !rect.contains(p)) {
        state.menu = None;
    }
}

// ---------------------------------------------------------------------------
// Stage bodies

fn digital_name(d: &DirtGroup) -> &'static str {
    match d.digital.value() {
        crate::wall::DigitalChoice::HardClip => "HARD CLIP",
        crate::wall::DigitalChoice::Bitcrush => "BITCRUSH",
        crate::wall::DigitalChoice::SampleRateReduction => "SAMPLE RATE",
    }
}

fn dirt_body(ui: &mut Ui, setter: &ParamSetter, d: &DirtGroup, prefix: &str, ep: &EngineParams) {
    let w = ui.available_width();
    let dim = |field: &str| !audible(&format!("{prefix}_{field}"), ep);
    let circuit = d.analog.to_string().to_uppercase();
    // The caption names the circuit in full; the cells abbreviate it.
    labeled(ui, &circuit, |ui| {
        segmented(
            ui,
            setter,
            &d.analog,
            &["OD", "FUZZ", "SAG", "FOLD", "OCT"],
            w,
            Ctl::new(
                "CIRCUIT",
                AMBER,
                "Analog circuit: Overdrive, Shoegaze Fuzz, Amp Sag, Wavefold, Octave Fuzz",
            )
            .dim(dim("analog")),
        );
    });
    ui.add_space(2.0);
    row(ui, |ui| {
        knob(ui, setter, &d.drive, Ctl::new("DRIVE", AMBER, "How hard the circuit is pushed: more drive, more distortion (the level stays matched)").dim(dim("drive")));
        knob(
            ui,
            setter,
            &d.mix,
            Ctl::new(
                "MIX",
                RAILING,
                "Blend of the distorted and the clean signal",
            ),
        );
    });
    ui.add_space(6.0);
    labeled(ui, &format!("CRUSH  {}", digital_name(d)), |ui| {
        segmented(
            ui,
            setter,
            &d.digital,
            &["CLIP", "BITS", "SRR"],
            w,
            Ctl::new("CRUSH MODE", MAGENTA, "Digital damage: hard clipping, bit reduction or sample-rate reduction (needs Crush above 0)")
                .dim(dim("digital")),
        );
    });
    ui.add_space(2.0);
    row(ui, |ui| {
        knob(
            ui,
            setter,
            &d.crush,
            Ctl::new(
                "CRUSH",
                MAGENTA,
                "How much digital damage after the circuit",
            )
            .dim(dim("crush")),
        );
        // What is left of the row (pixel rounding at 75 % eats a point).
        let rest = (ui.available_width() - 2.0).floor();
        ui.vertical(|ui| {
            ui.add_space(4.0);
            plate(ui, "STEREO", Some(rest), RAILING);
            ui.add_space(2.0);
            toggle(
                ui,
                setter,
                &d.stereo_offset,
                vec2(rest, 30.0),
                "OFFSET",
                "OFFSET",
                Ctl::new("OFFSET", ACID, "Stereo Offset: the right side drives a little differently and later, for width").dim(dim("offset")),
            );
        });
    });
    ui.add_space(8.0);
    let role = if prefix == "d1" {
        "BEFORE THE REVERB"
    } else {
        "AFTER SCULPT EQ"
    };
    plate(ui, role, Some(w), RAILING_DIM);
}

fn reverb_body(
    ui: &mut Ui,
    setter: &ParamSetter,
    wall: &WallParams,
    ep: &EngineParams,
    freeze: FreezeState,
    time: f64,
) {
    let w = ui.available_width();
    let dim = |id: &str| !audible(id, ep);
    row(ui, |ui| {
        knob(
            ui,
            setter,
            &wall.reverb_size,
            Ctl::new(
                "SIZE",
                CYAN,
                "Size and decay time; small sizes are real rooms (ignored while frozen)",
            )
            .dim(dim("rv_size")),
        );
        knob(
            ui,
            setter,
            &wall.reverb_mix,
            Ctl::new("MIX", CYAN, "Dry / wet of the reverb"),
        );
        knob(
            ui,
            setter,
            &wall.reverb_tone,
            Ctl::new(
                "TONE",
                CYAN,
                "Damping: dark and velvety to bright and metallic",
            )
            .dim(dim("rv_tone")),
        );
    });
    row(ui, |ui| {
        knob(
            ui,
            setter,
            &wall.reverb_sway,
            Ctl::new("SWAY", MAGENTA, "Slow pitch wobble inside the tank").dim(dim("rv_sway")),
        );
        knob(
            ui,
            setter,
            &wall.reverb_shimmer,
            Ctl::new("SHIMMER", CYAN, "An octave-up bloom fed back into the tank")
                .dim(dim("rv_shimmer")),
        );
        let frozen = ep.reverb.freeze;
        decay_display(ui, KNOB_CELL, rt60_for_size(ep.reverb.size), frozen);
    });
    ui.add_space(6.0);
    let half = (w - 4.0) / 2.0;
    row(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
        plate(ui, "FREEZE", Some(half), RAILING);
        plate(ui, "PLAY OVER", Some(half), RAILING);
    });
    ui.add_space(2.0);
    row(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
        let on = wall.reverb_freeze.value();
        let blink = ((time * 2.0) as i64) % 2 == 0;
        let (label, lit_label) = match (on, freeze) {
            (true, FreezeState::Armed) => ("ARMED", if blink { "ARMED" } else { "ARMED…" }),
            (true, FreezeState::Frozen) => ("FROZEN", "FROZEN"),
            (true, FreezeState::Off) => ("FREEZE ON", "FREEZE ON"),
            (false, _) => ("FREEZE", "FREEZE"),
        };
        let help = match (on, freeze) {
            (true, FreezeState::Armed) => "Armed: the tank is empty, so the next chord fills it and then locks. Click to unfreeze",
            (true, _) if wall.reverb_follow.value() => {
                "Frozen: the chord holds until you play the next one. Click to let it decay"
            }
            (true, _) => "Frozen: the tank holds forever. Click to let it decay",
            _ => "Freeze: lock the reverb tank into an endless drone (armed over silence)",
        };
        let ctl = Ctl::new("FREEZE", CYAN, help);
        let ctl = if on && freeze == FreezeState::Armed && !blink {
            Ctl {
                accent: AMBER,
                ..ctl
            }
        } else {
            ctl
        };
        toggle(
            ui,
            setter,
            &wall.reverb_freeze,
            vec2(half, 28.0),
            lit_label,
            label,
            ctl,
        );
        toggle(
            ui,
            setter,
            &wall.reverb_play_over,
            vec2(half, 28.0),
            "PLAY OVER",
            "PLAY OVER",
            Ctl::new(
                "PLAY OVER",
                ACID,
                "While frozen, new playing goes to a second live reverb over the frozen chord (not while Follow is on)",
            )
            .dim(dim("rv_play_over")),
        );
    });
    ui.add_space(6.0);
    row(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            plate(ui, "FOLLOW", Some(half), RAILING);
            toggle(
                ui,
                setter,
                &wall.reverb_follow,
                vec2(half, 28.0),
                "FOLLOW",
                "FOLLOW",
                Ctl::new(
                    "FOLLOW",
                    CYAN,
                    "While frozen, a new chord melts into the wall and replaces the old one",
                ),
            );
        });
        ui.add_space((half - KNOB_CELL.x) / 2.0);
        knob(
            ui,
            setter,
            &wall.reverb_melt,
            Ctl::new(
                "MELT",
                CYAN,
                "How long the wall takes to turn into the new chord (used by Follow)",
            )
            .dim(dim("rv_melt")),
        );
    });
}

/// A small decay plot: level against time (0..8 s), RT60 below.
fn decay_display(ui: &mut Ui, size: Vec2, rt60: f32, frozen: bool) {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.on_hover_text("Decay: how long the tail takes to fall 60 dB (set by Size)");
    let painter = ui.painter();
    let cap = Rect::from_min_size(rect.min, vec2(rect.width(), CAPTION_H));
    painter.rect_filled(cap, 0.0, WELL);
    painter.text(
        cap.center(),
        Align2::CENTER_CENTER,
        "DECAY",
        mono(theme::TEXT_CAPTION),
        RAILING,
    );
    let plot = Rect::from_min_max(
        pos2(rect.left(), cap.bottom() + 3.0),
        pos2(rect.right(), rect.bottom() - 16.0),
    );
    painter.rect_filled(plot, 0.0, WELL);
    const SPAN_S: f32 = 8.0;
    let pts: Vec<Pos2> = (0..=28)
        .map(|k| {
            let t = SPAN_S * k as f32 / 28.0;
            let db = if frozen { 0.0 } else { decay_db(rt60, t) };
            pos2(
                plot.left() + plot.width() * t / SPAN_S,
                plot.top() + 2.0 + (plot.height() - 4.0) * (-db / 60.0),
            )
        })
        .collect();
    painter.add(Shape::line(pts, Stroke::new(1.5_f32, CYAN)));
    let value = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 14.0), rect.max);
    painter.rect_filled(value, 0.0, WELL);
    let text = if frozen {
        "∞".to_owned()
    } else if rt60 < 10.0 {
        format!("{rt60:.1} s")
    } else {
        format!("{rt60:.0} s")
    };
    painter.text(
        value.center(),
        Align2::CENTER_CENTER,
        text,
        mono(theme::TEXT_CAPTION),
        RAILING,
    );
}

fn texture_body(ui: &mut Ui, setter: &ParamSetter, wall: &WallParams, ep: &EngineParams) {
    let dim = |id: &str| !audible(id, ep);
    group(ui, "GRAIN CLOUD", 4, |ui| {
        knob(
            ui,
            setter,
            &wall.grain,
            Ctl::new(
                "GRAIN",
                ACID,
                "Grain cloud: the wall broken into short grains that scatter and shimmer",
            ),
        );
        knob(
            ui,
            setter,
            &wall.grain_size,
            Ctl::new("SIZE", ACID, "Grain length, 20 ms glitter to 0.8 s smears")
                .dim(dim("tx_gsize")),
        );
        knob(
            ui,
            setter,
            &wall.grain_density,
            Ctl::new(
                "DENSITY",
                ACID,
                "How many grains overlap: sparse glitter to dense fog",
            )
            .dim(dim("tx_gdens")),
        );
        knob(
            ui,
            setter,
            &wall.grain_pitch,
            Ctl::new(
                "PITCH",
                ACID,
                "Pitch scatter: octaves and fifths first, then free",
            )
            .dim(dim("tx_gpitch")),
        );
    });
    ui.add_space(3.0);
    row(ui, |ui| {
        group(ui, "GRAINS", 2, |ui| {
            knob(
                ui,
                setter,
                &wall.grain_reverse,
                Ctl::new(
                    "REVERSE",
                    ACID,
                    "Share of grains played backwards (swells that stop)",
                )
                .dim(dim("tx_grev")),
            );
            knob(
                ui,
                setter,
                &wall.grain_spread,
                Ctl::new(
                    "SPREAD",
                    ACID,
                    "How far the grains spread across the stereo field",
                )
                .dim(dim("tx_gspread")),
            );
        });
        group(ui, "TAPE", 2, |ui| {
            knob(
                ui,
                setter,
                &wall.wow,
                Ctl::new("WOW", AMBER, "Wow and flutter: seasick tape pitch drift"),
            );
            knob(
                ui,
                setter,
                &wall.age,
                Ctl::new(
                    "AGE",
                    AMBER,
                    "Worn tape: dull top, dropouts and gentle saturation",
                ),
            );
        });
    });
    ui.add_space(3.0);
    row(ui, |ui| {
        group(ui, "HAZE", 1, |ui| {
            knob(
                ui,
                setter,
                &wall.blur,
                Ctl::new(
                    "BLUR",
                    CYAN,
                    "Diffuses the wall into a soft haze (not more reverb)",
                ),
            );
        });
        group(ui, "DRIFT", 2, |ui| {
            knob(
                ui,
                setter,
                &wall.drift,
                Ctl::new(
                    "DRIFT",
                    MAGENTA,
                    "Slow random wandering of the texture and colour",
                ),
            );
            knob(
                ui,
                setter,
                &wall.drift_speed,
                Ctl::new(
                    "SPEED",
                    MAGENTA,
                    "How fast Drift wanders: one move per 50 s down to 2 s",
                )
                .dim(dim("drift_rate")),
            );
        });
        group(ui, "BED", 1, |ui| {
            knob(
                ui,
                setter,
                &wall.noise,
                Ctl::new(
                    "NOISE",
                    RAILING,
                    "A noise bed under the wall; it follows how loud you play",
                ),
            );
        });
    });
    ui.add_space(3.0);
    labeled(ui, "BED TYPE", |ui| {
        segmented(
            ui,
            setter,
            &wall.noise_bed,
            &["VINYL", "RAIN", "RADIO", "AIR", "TUNED"],
            knobs_w(4),
            Ctl::new(
                "BED",
                RAILING,
                "Noise bed: vinyl crackle, rain, radio static, air, or tuned to the notes",
            )
            .dim(dim("tx_bed")),
        );
    });
}

/// The Sculpt EQ response, 20 Hz .. 20 kHz, -24 .. +24 dB.
fn eq_curve(ui: &mut Ui, size: Vec2, ep: &EngineParams) {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.on_hover_text("Sculpt EQ response: low cut, mid boost, high cut");
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, WELL);
    let x_of = |f: f32| rect.left() + rect.width() * (f / 20.0).log10() / 3.0;
    let y_of =
        |db: f32| rect.center().y - db.clamp(-24.0, 24.0) / 24.0 * (rect.height() / 2.0 - 2.0);
    let grid = Stroke::new(1.0_f32, Color32::from_gray(0x38));
    for f in [100.0, 1_000.0, 10_000.0] {
        painter.line_segment(
            [pos2(x_of(f), rect.top()), pos2(x_of(f), rect.bottom())],
            grid,
        );
    }
    painter.line_segment(
        [pos2(rect.left(), y_of(0.0)), pos2(rect.right(), y_of(0.0))],
        grid,
    );
    let pts: Vec<Pos2> = (0..=60)
        .map(|k| {
            let f = 20.0 * 1000f32.powf(k as f32 / 60.0);
            pos2(x_of(f), y_of(sculpt_db(&ep.sculpt, f)))
        })
        .collect();
    painter.add(Shape::line(pts, Stroke::new(1.5_f32, AMBER)));
    for (f, t) in [(100.0, "100"), (1_000.0, "1k"), (10_000.0, "10k")] {
        // Right of the line, except 10k (left of it, inside the plot).
        let (dx, align) = if f > 5_000.0 {
            (-2.0, Align2::RIGHT_BOTTOM)
        } else {
            (2.0, Align2::LEFT_BOTTOM)
        };
        painter.text(
            pos2(x_of(f) + dx, rect.bottom() - 1.0),
            align,
            t,
            mono(theme::TEXT_CAPTION),
            RAILING_DIM,
        );
    }
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0_f32, RAILING_DIM),
        StrokeKind::Inside,
    );
}

fn sculpt_body(ui: &mut Ui, setter: &ParamSetter, wall: &WallParams, ep: &EngineParams) {
    let w = ui.available_width();
    eq_curve(ui, vec2(w, 74.0), ep);
    ui.add_space(4.0);
    row(ui, |ui| {
        knob(
            ui,
            setter,
            &wall.low_cut,
            Ctl::new(
                "LO CUT",
                RAILING,
                "Low cut: removes mud and sub under the wall",
            ),
        );
        knob(
            ui,
            setter,
            &wall.high_cut,
            Ctl::new("HI CUT", RAILING, "High cut: tames fizz and hiss"),
        );
    });
    row(ui, |ui| {
        knob(
            ui,
            setter,
            &wall.mid_freq,
            Ctl::new(
                "MID",
                AMBER,
                "Where the mid boost sits (needs Boost above 0 dB)",
            )
            .dim(!audible("eq_mid", ep)),
        );
        knob(
            ui,
            setter,
            &wall.mid_gain,
            Ctl::new(
                "BOOST",
                AMBER,
                "Mid boost before Dirt 2: pushes that band into the distortion",
            ),
        );
    });
    ui.add_space(8.0);
    plate(ui, "BEFORE DIRT 2", Some(w), RAILING_DIM);
}

fn pocket_body(
    ui: &mut Ui,
    setter: &ParamSetter,
    wall: &WallParams,
    sidechain: Option<&FloatParam>,
    gain_reduction: f32,
) {
    let w = ui.available_width();
    let off = !wall.pocket_active.value();
    toggle(
        ui,
        setter,
        &wall.pocket_active,
        vec2(w, 24.0),
        "ACTIVE",
        "BYPASS",
        Ctl::new("POCKET", ACID, "Mix Pocket: a centre scoop that leaves room for a vocal, and width (the limiter always runs)"),
    );
    ui.add_space(4.0);
    row(ui, |ui| {
        knob(
            ui,
            setter,
            &wall.pocket_scoop,
            Ctl::new(
                "SCOOP",
                ACID,
                "Scoops the 1 kHz centre to leave room for a vocal",
            )
            .dim(off),
        );
        knob(
            ui,
            setter,
            &wall.pocket_width,
            Ctl::new("WIDTH", ACID, "Stereo width, 0 to 200 %").dim(off),
        );
    });
    if let Some(sc) = sidechain {
        row(ui, |ui| {
            knob(ui, setter, sc, Ctl::new("SIDECHAIN", ACID, "How far the sidechain input (a kick, a vocal) opens the centre pocket; no effect without a signal"));
            let rest = (ui.available_width() - 2.0).floor();
            ui.vertical(|ui| {
                ui.add_space(18.0);
                plate(ui, "AUX IN", Some(rest), RAILING_DIM);
            });
        });
    }
    ui.add_space(8.0);
    plate(ui, "LIMIT -0.3 dBFS", Some(w), RAILING);
    gr_meter(ui, vec2(w, 10.0), gain_reduction, 12.0);
    plate(ui, &format!("GR {gain_reduction:4.1} dB"), Some(w), RAILING);
}

// ---------------------------------------------------------------------------
// Chop strip

#[allow(clippy::too_many_arguments)]
fn chop_panel(
    ui: &mut Ui,
    look: &Look,
    setter: &ParamSetter,
    wall: &WallParams,
    ep: &EngineParams,
    layout: &EditorLayout,
    playhead: Option<usize>,
    seq: &mut SeqState,
    nudge: &Nudge,
    (anchor, toggle_menu): (&mut Rect, &mut bool),
    drop_source: impl FnOnce(&mut Ui),
) -> Option<String> {
    let rect = layout.chop;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, SAGE);
    decay_blocks(&painter, rect, 7, SAGE);
    bleach(&painter, rect);
    paint_grain(&painter, look.grain, rect, look.drive, look.time, 7);
    header(&painter, rect, "07", "CHOP SEQUENCER");
    painter.text(
        pos2(rect.right() - PAD, rect.top() + HEADER_H / 2.0),
        Align2::RIGHT_CENTER,
        "PAINT MODES WITH THE BRUSH · DRAW LEVELS · CLICK A NUMBER TO EDIT THE STEP",
        mono(theme::TEXT_CAPTION),
        RAILING_DIM,
    );
    painter.rect_stroke(rect, 0.0, theme::rail(), StrokeKind::Inside);
    let chop_dim = !audible("ch_rate", ep);

    let mut spilled = child(ui, layout.chop_controls(), |ui| {
        labeled(ui, "PATTERN", |ui| {
            row(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                segmented(
                    ui,
                    setter,
                    &wall.chop_slot,
                    &["A", "B", "C", "D"],
                    112.0,
                    Ctl::new(
                        "PATTERN",
                        AMBER,
                        "Which of the four patterns plays (automatable)",
                    ),
                );
                let r = flat_button(
                    ui,
                    vec2(CHOP_COL_W - 118.0, SWITCH_H),
                    "PRESETS ▾",
                    AMBER,
                    false,
                )
                .on_hover_text("Load a pattern preset into the active pattern (undoable)");
                *anchor = r.rect;
                if r.clicked() {
                    *toggle_menu = true;
                }
            });
        });
        ui.add_space(4.0);
        labeled(ui, "RATE  (BARS / NOTE PER STEP)", |ui| {
            // Slowest to fastest; the slow rates were appended to the enum.
            segmented_mapped(
                ui,
                setter,
                &wall.chop_rate,
                &["2B", "1B", "1/2", "1/4", "1/8", "1/16", "1/32"],
                &[6, 5, 4, 3, 0, 1, 2],
                CHOP_COL_W,
                Ctl::new(
                    "RATE",
                    AMBER,
                    "Step length: 2 bars per step for slow motion down to 1/32 notes for glitches",
                )
                .dim(chop_dim),
            );
        });
        ui.add_space(4.0);
        row(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
            let half = (CHOP_COL_W - 8.0) / 2.0;
            labeled(ui, "TAIL", |ui| {
                segmented(
                    ui,
                    setter,
                    &wall.chop_tail,
                    &["CUT", "RING"],
                    half,
                    Ctl::new("TAIL", CYAN, "Cut: the gate hits the output. Ring: it closes the reverb's input, so tails ring through").dim(chop_dim),
                );
            });
            ui.vertical(|ui| {
                ui.set_width(half);
                labeled(ui, "DROP SOURCE", drop_source);
            });
        });
    });
    spilled |= child(ui, layout.chop_knobs(), |ui| {
        row(ui, |ui| {
            knob(
                ui,
                setter,
                &wall.chop_smooth,
                Ctl::new(
                    "SMOOTH",
                    RAILING,
                    "Click / Smooth: 0 % hard clicks, 100 % soft micro-fades at each step edge",
                )
                .dim(chop_dim),
            );
            knob(ui, setter, &wall.chop_glide, Ctl::new("GLIDE", RAILING, "Glide: steps crossfade over up to 4 steps, so the pattern moves the sound instead of chopping it").dim(chop_dim));
            knob(ui, setter, &wall.chop_depth, Ctl::new("DEPTH", AMBER, "How much of the pattern you hear: 0 % the untouched wall, 100 % the full pattern"));
        });
        ui.add_space(8.0);
        row(ui, |ui| {
            knob(
                ui,
                setter,
                &wall.chop_swing,
                Ctl::new(
                    "SWING",
                    RAILING,
                    "Swing: every other step starts late, up to 75 % of a step",
                )
                .dim(chop_dim),
            );
            knob(
                ui,
                setter,
                &wall.drop_trim,
                Ctl::new(
                    "TRIM",
                    CYAN,
                    "Drop Trim: level of the Drop Source on Drop steps, -12 to +24 dB",
                )
                .dim(!audible("drop_trim", ep)),
            );
        });
    });

    if sequencer(
        ui,
        layout.steps(),
        &wall.patterns,
        wall.active_slot(),
        playhead,
        seq,
    ) {
        nudge.mark();
    }
    spilled.then(|| "CHOP SEQUENCER".to_owned())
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
            assert!((l.stages[6].right() - (w as f32 - MARGIN)).abs() < 1.0);
            for pair in l.stages.windows(2) {
                assert!(pair[0].right() < pair[1].left());
            }
            for r in l.controls() {
                assert!(r.right() < l.scope().left() && r.width() > 600.0);
            }
            assert!(l.scope().width() > 300.0, "{}", l.scope().width());
            assert!(l.steps().width() > 16.0 * 48.0);
        }
        assert_eq!(window_size(SYNTH_SOURCE_W), (1428, 646));
        assert_eq!(window_size(FX_SOURCE_W), (1272, 646));
    }
}
