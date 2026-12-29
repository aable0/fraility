//! The preset menu: the factory groups, and YOURS with the user's own
//! presets, which can be saved, loaded and deleted here.
//!
//! The preset folder is read when the menu opens and written on a click,
//! never per frame.

use super::editor::{extra_ids, preset_ids, EditorSpec, EditorState, Menu};
use super::nudge::SETTLE_BEATS;
use super::store::GuiParamStore;
use super::theme::{self, mono, ACID, AMBER, CYAN, MAGENTA, RAILING, RAILING_DIM, WELL};
use super::widgets::{elide, flat_button, mark, SWITCH_H};
use crate::ab::Snapshot;
use crate::presets::{
    load_preset, set_recatch, FactoryPreset, PresetGroup, FACTORY, PLAYING_PARAMS,
};
use crate::user_presets::{Entry, Library, PluginKind, PresetError, MAX_NAME_CHARS};
use crate::wall::ids;
use nih_plug::prelude::{ParamPtr, ParamSetter};
use nih_plug_egui::egui::style::ScrollStyle;
use nih_plug_egui::egui::text::{CCursor, CCursorRange};
use nih_plug_egui::egui::{
    pos2, vec2, Align, Align2, Color32, Context, Id, Key, Layout, Rect, ScrollArea, Sense, Stroke,
    TextEdit, Ui, UiBuilder, Vec2,
};
use std::path::PathBuf;

pub(super) const ITEM_H: f32 = 20.0;
pub(super) const COL_W: f32 = 176.0;
const YOURS_W: f32 = 224.0;
/// Rows of your own presets shown at once; more scroll.
const ROWS: usize = 10;
pub(super) const SIZE: Vec2 = vec2(
    COL_W * PresetGroup::ALL.len() as f32 + YOURS_W + 8.0,
    ITEM_H * (ROWS as f32 + 1.0) + 8.0,
);
/// Offered when no preset is loaded, so saving works without typing (some
/// hosts keep the keys).
const DEFAULT_NAME: &str = "My preset";

/// What the preset menu keeps between frames. The default has no folder, so
/// nothing can be read or written.
#[derive(Debug, Default)]
pub(super) struct PresetMenu {
    dir: Option<PathBuf>,
    /// Read when the menu is first opened.
    library: Option<Library>,
    open: bool,
    /// The name to save under.
    name: String,
    /// The name field just got the keys: select all of it.
    select: bool,
    /// A save waiting for "replace?", by its name.
    replace: Option<String>,
    /// The listed preset whose delete waits for a second click, until the
    /// pointer leaves its row.
    armed: Option<Armed>,
    error: Option<String>,
    unarrived: Unarrived,
}

const NOT_ARRIVED: &str =
    "The loaded preset has not reached the knobs yet. Let the audio run, then save.";

/// What the last preset load wrote and the params do not show yet. A save
/// would store those old values with the new patterns.
#[derive(Debug, Default)]
struct Unarrived {
    /// Each with the value it had before the load.
    params: Vec<(ParamPtr, f32)>,
    /// The audio heartbeat at the load.
    beat: u32,
}

impl Unarrived {
    /// Forgets what has arrived and says whether anything is still missing.
    /// A param that has moved at all counts, whoever moved it, and so does
    /// everything once audio has run: by then the params hold what is heard.
    fn pending(&mut self, heartbeat: u32) -> bool {
        if heartbeat.wrapping_sub(self.beat) >= SETTLE_BEATS {
            self.params.clear();
        }
        // SAFETY: the pointers come from the plugin's live params, which
        // outlive the editor state.
        self.params
            .retain(|(p, before)| unsafe { p.unmodulated_normalized_value() } == *before);
        !self.params.is_empty()
    }
}

#[derive(Debug, Clone, Copy)]
struct Armed {
    index: usize,
    /// When its delete button was last clicked.
    clicked: f64,
}

fn name_field() -> Id {
    Id::new("fraility-preset-name")
}

impl PresetMenu {
    pub(super) fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            ..Self::default()
        }
    }

    /// Reads the folder and offers `loaded`'s name, once per opening.
    fn open(&mut self, loaded: Option<&str>) {
        if self.open {
            return;
        }
        self.open = true;
        self.name = loaded.unwrap_or(DEFAULT_NAME).to_owned();
        match &mut self.library {
            Some(library) => library.refresh(),
            None => self.library = self.dir.clone().map(Library::open),
        }
    }

    /// Forgets what was in progress and gives the keys back.
    pub(super) fn close(&mut self, ctx: &Context) {
        if !self.open {
            return;
        }
        self.open = false;
        self.select = false;
        self.replace = None;
        self.armed = None;
        self.error = None;
        ctx.memory_mut(|m| m.surrender_focus(name_field()));
    }

    /// Escape: drops a pending question. Returns whether there was one.
    pub(super) fn cancel(&mut self) -> bool {
        let replace = self.replace.take().is_some();
        self.armed.take().is_some() || replace
    }
}

/// One clickable line of a menu.
pub(super) fn menu_item(
    ui: &mut Ui,
    r: Rect,
    id: impl std::hash::Hash,
    text: &str,
    help: &str,
    color: Color32,
) -> bool {
    let response = ui
        .interact(r, Id::new(id), Sense::click())
        .on_hover_text(help);
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(r, 0.0, theme::lit_fill(color));
    }
    painter.text(
        pos2(r.left() + 6.0, r.center().y),
        Align2::LEFT_CENTER,
        text,
        mono(theme::TEXT_BODY),
        if response.hovered() { WELL } else { RAILING },
    );
    response.clicked()
}

fn heading(ui: &Ui, x: f32, top: f32, text: &str) {
    ui.painter().text(
        pos2(x + 6.0, top + 4.0 + ITEM_H / 2.0),
        Align2::LEFT_CENTER,
        text,
        mono(theme::TEXT_CAPTION),
        AMBER,
    );
}

/// Text wrapped to `width` at `pos` (left-top).
fn wrapped(ui: &Ui, pos: nih_plug_egui::egui::Pos2, width: f32, text: &str, color: Color32) {
    let painter = ui.painter();
    let galley = painter.layout(text.to_owned(), mono(theme::TEXT_CAPTION), color, width);
    painter.galley(pos, galley, color);
}

/// Draws the menu's contents into `rect` and acts on clicks.
pub(super) fn show(
    ui: &mut Ui,
    setter: &ParamSetter,
    state: &mut EditorState,
    spec: &EditorSpec,
    rect: Rect,
) {
    state.presets.open(state.preset.as_deref());
    mark(ui, "PRESET MENU", rect);
    if let Some(p) = factory_columns(ui, rect) {
        load_factory(setter, state, spec, p);
    }
    if let Some(entry) = your_column(ui, state, spec, rect) {
        load_yours(setter, state, spec, &entry);
    }
    save_row(ui, setter, state, spec, rect);
}

/// Returns the clicked preset.
fn factory_columns(ui: &mut Ui, rect: Rect) -> Option<&'static FactoryPreset> {
    let mut chosen = None;
    for (c, g) in PresetGroup::ALL.iter().enumerate() {
        let x = rect.left() + 4.0 + c as f32 * COL_W;
        heading(ui, x, rect.top(), g.name());
        let group = FACTORY.iter().filter(|p| p.group == *g);
        for (r, p) in group.enumerate() {
            let y = rect.top() + 4.0 + ITEM_H * (r as f32 + 1.0);
            let cell = Rect::from_min_size(pos2(x, y), vec2(COL_W - 4.0, ITEM_H));
            mark(ui, p.name, cell);
            let color = [ACID, CYAN, MAGENTA][c % 3];
            if menu_item(
                ui,
                cell,
                ("fraility-factory", p.name),
                p.name,
                p.note,
                color,
            ) {
                chosen = Some(p);
            }
        }
    }
    chosen
}

fn load_factory(
    setter: &ParamSetter,
    state: &mut EditorState,
    spec: &EditorSpec,
    p: &FactoryPreset,
) {
    let wall = spec.wall;
    let nudge = spec.scale.nudge();
    let store = GuiParamStore::new(setter.raw_context, spec.params, &wall.patterns, nudge);
    state.history.record_keeping(
        &format!("PRESET {}", p.name.to_uppercase()),
        wall.ab.active(),
        &store,
        &PLAYING_PARAMS,
    );
    let extra = (spec.preset_extra)(&(p.voicing)());
    if load_preset(p, wall, &store, &extra) {
        nudge.mark();
    }
    loaded(state, spec, &store, p.name);
}

fn loaded(state: &mut EditorState, spec: &EditorSpec, store: &GuiParamStore, name: &str) {
    state.presets.unarrived = Unarrived {
        params: store.take_changes(),
        beat: spec.feed.heartbeat(),
    };
    state.preset = Some(name.to_owned());
    state.notice = format!("LOADED {}", name.to_uppercase());
    state.menu = None;
}

/// A preset of the user's own puts back everything they heard, Follow and
/// Melt included. Params this plugin's presets never set, such as the FX's
/// Input Gain, are dropped. One from the other plugin sets the shared wall
/// only: whatever it holds for this plugin's own params was added by
/// migration, not saved by the user.
fn load_yours(setter: &ParamSetter, state: &mut EditorState, spec: &EditorSpec, entry: &Entry) {
    let Some(library) = &mut state.presets.library else {
        return;
    };
    let preset = match library.load(entry, &*(spec.scratch)()) {
        Ok(preset) => preset,
        Err(e) => {
            state.presets.error = Some(e.to_string());
            state.presets.armed = None;
            library.refresh();
            return;
        }
    };
    let mut snapshot = preset.snapshot;
    let mut ids_here = preset_ids(spec);
    let mut kept = Vec::new();
    if preset.kind != spec.kind {
        kept = extra_ids(spec);
        ids_here.retain(|id| !kept.contains(id));
    }
    snapshot
        .params
        .retain(|id, _| ids_here.contains(&id.as_str()));
    let wall = spec.wall;
    let nudge = spec.scale.nudge();
    let store = GuiParamStore::new(setter.raw_context, spec.params, &wall.patterns, nudge);
    state.history.record_keeping(
        &format!("PRESET {}", preset.name.to_uppercase()),
        wall.ab.active(),
        &store,
        &kept,
    );
    let freeze = snapshot.params.get(ids::RV_FREEZE);
    let freeze = freeze.is_some_and(|v| *v > 0.5);
    if snapshot.apply(&store) {
        nudge.mark();
    }
    set_recatch(wall, freeze);
    loaded(state, spec, &store, &preset.name);
}

fn tag(kind: PluginKind) -> &'static str {
    match kind {
        PluginKind::Synth => "SYNTH",
        PluginKind::Fx => "FX",
    }
}

/// The YOURS column. Returns the preset to load.
fn your_column(
    ui: &mut Ui,
    state: &mut EditorState,
    spec: &EditorSpec,
    rect: Rect,
) -> Option<Entry> {
    let x = rect.left() + 4.0 + PresetGroup::ALL.len() as f32 * COL_W;
    heading(ui, x, rect.top(), "YOURS");
    ui.painter().line_segment(
        [
            pos2(x - 2.0, rect.top() + 4.0),
            pos2(x - 2.0, rect.bottom() - 4.0),
        ],
        Stroke::new(1.0_f32, RAILING_DIM),
    );
    let list = Rect::from_min_size(
        pos2(x, rect.top() + 4.0 + ITEM_H),
        vec2(YOURS_W, ITEM_H * ROWS as f32),
    );
    let note = |ui: &Ui, text: &str, color| {
        wrapped(
            ui,
            list.min + vec2(6.0, 4.0),
            list.width() - 12.0,
            text,
            color,
        );
    };
    let menu = &mut state.presets;
    let Some(library) = &mut menu.library else {
        note(ui, "PRESETS CANNOT BE SAVED ON THIS SYSTEM", AMBER);
        return None;
    };
    if let Some(e) = library.list_error() {
        note(ui, &e.to_string(), AMBER);
        return None;
    }
    if library.list().is_empty() {
        note(ui, "NOTHING SAVED YET", RAILING_DIM);
        return None;
    }

    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(list)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(list);
    child.spacing_mut().item_spacing = Vec2::ZERO;
    // A floating bar would cover the delete buttons and take their clicks.
    child.spacing_mut().scroll = ScrollStyle {
        // The theme's handle fill is the menu's own colour.
        foreground_color: true,
        ..ScrollStyle::solid()
    };
    let (mut load, mut delete) = (None, None);
    let armed = &mut menu.armed;
    let now = ui.input(|i| i.time);
    // A click sooner than this after the last one is part of a double click.
    let double = ui.ctx().options(|o| o.input_options.max_double_click_delay);
    ScrollArea::vertical()
        .id_salt("fraility-your-presets")
        .auto_shrink([false, false])
        .show_rows(&mut child, ITEM_H, library.list().len(), |ui, range| {
            let shown = library.list().iter().enumerate().skip(range.start);
            for (i, entry) in shown.take(range.len()) {
                let size = vec2(ui.available_width(), ITEM_H);
                let (row, _) = ui.allocate_exact_size(size, Sense::hover());
                let was = armed.filter(|a| a.index == i);
                let is_armed = was.is_some();
                let button_w = if is_armed { 64.0 } else { 18.0 };
                let (name, button) = row.split_left_right_at_x(row.right() - button_w);
                let other = (entry.kind != spec.kind).then(|| tag(entry.kind));
                let tag_w = if other.is_some() { 44.0 } else { 0.0 };
                let text = elide(
                    ui,
                    &entry.name,
                    mono(theme::TEXT_BODY),
                    name.width() - tag_w - 10.0,
                );
                let help = match other {
                    Some(from) => format!("{} (saved from Fraility {from})", entry.name),
                    None => entry.name.clone(),
                };
                let visible = ui.clip_rect().contains(row.center());
                if visible {
                    mark(ui, &format!("YOURS {}", entry.name), name);
                    mark(ui, &format!("DELETE {}", entry.name), button);
                }
                if menu_item(ui, name, ("fraility-yours", i), &text, &help, AMBER) {
                    load = Some(entry.clone());
                }
                if let Some(from) = other {
                    ui.painter().text(
                        pos2(name.right() - 4.0, name.center().y),
                        Align2::RIGHT_CENTER,
                        from,
                        mono(theme::TEXT_CAPTION),
                        CYAN,
                    );
                }

                let response = ui
                    .interact(
                        button,
                        Id::new(("fraility-yours-delete", i)),
                        Sense::click(),
                    )
                    .on_hover_text("Delete: click twice");
                let hot = response.hovered() || is_armed;
                if hot {
                    ui.painter().rect_filled(button, 0.0, MAGENTA);
                }
                ui.painter().text(
                    button.center(),
                    Align2::CENTER_CENTER,
                    if is_armed { "DELETE?" } else { "×" },
                    mono(theme::TEXT_BODY),
                    if hot { WELL } else { RAILING_DIM },
                );
                if response.clicked() {
                    if was.is_some_and(|a| now - a.clicked > double) {
                        delete = Some(entry.clone());
                    } else {
                        *armed = Some(Armed {
                            index: i,
                            clicked: now,
                        });
                    }
                } else if is_armed && !ui.rect_contains_pointer(row) {
                    *armed = None;
                }
            }
        });
    if let Some(entry) = delete {
        menu.armed = None;
        menu.error = library.delete(&entry).err().map(|e| e.to_string());
    }
    load
}

/// Under the factory groups: the name and SAVE, or the question whether to
/// replace, and the last error.
fn save_row(
    ui: &mut Ui,
    setter: &ParamSetter,
    state: &mut EditorState,
    spec: &EditorSpec,
    rect: Rect,
) {
    let menu = &mut state.presets;
    if menu.library.is_none() {
        return;
    }
    let width = PresetGroup::ALL.len() as f32 * COL_W - 16.0;
    let top = rect.top() + 4.0 + ITEM_H * 7.5;
    let left = rect.left() + 10.0;
    ui.painter().line_segment(
        [pos2(left, top), pos2(left + width, top)],
        Stroke::new(1.0_f32, RAILING_DIM),
    );
    let line = Rect::from_min_size(pos2(left, top + 8.0), vec2(width, SWITCH_H + 4.0));
    let mut save = None;
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(line)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let ui = &mut child;
    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
    let button = vec2(72.0, SWITCH_H + 4.0);
    let text = |ui: &mut Ui, text: &str, width: f32| {
        let (r, _) = ui.allocate_exact_size(vec2(width, SWITCH_H), Sense::hover());
        ui.painter().text(
            r.left_center(),
            Align2::LEFT_CENTER,
            elide(ui, text, mono(theme::TEXT_BODY), width),
            mono(theme::TEXT_BODY),
            AMBER,
        );
    };
    if let Some(name) = menu.replace.clone() {
        let other = menu.library.as_ref().and_then(|l| {
            l.list()
                .iter()
                .find(|e| e.kind != spec.kind && e.name.to_lowercase() == name.to_lowercase())
        });
        let other = other.map_or(String::new(), |e| format!(" ({})", tag(e.kind)));
        // Too long a question loses some of the name, never its end.
        let room = width - 2.0 * (button.x + 6.0);
        let ask = |name: &str| format!("REPLACE \u{201c}{name}\u{201d}{other}?");
        let around = ui
            .painter()
            .layout_no_wrap(ask(""), mono(theme::TEXT_BODY), AMBER);
        let short = elide(
            ui,
            &name,
            mono(theme::TEXT_BODY),
            room - around.size().x - 2.0,
        );
        text(ui, &ask(&short), room);
        if flat_button(ui, button, "REPLACE", MAGENTA, false).clicked() {
            save = Some((name, true));
        }
        if flat_button(ui, button, "CANCEL", AMBER, false).clicked() {
            menu.replace = None;
        }
    } else {
        text(ui, "SAVE AS", 56.0);
        let (enter, typed) = name_edit(ui, menu, 320.0);
        let clicked = flat_button(ui, button, "SAVE", AMBER, false)
            .on_hover_text("Save what you hear now as a preset of your own")
            .clicked();
        if enter || clicked {
            save = Some((typed, false));
        }
    }
    if let Some((name, replace)) = save {
        save_as(setter, state, spec, &name, replace);
    }
    if let Some(error) = &state.presets.error {
        let pos = pos2(left, line.bottom() + 6.0);
        wrapped(&child, pos, width, error, AMBER);
    }
}

/// The name field. Returns whether Enter was pressed in it, and the name.
fn name_edit(ui: &mut Ui, menu: &mut PresetMenu, width: f32) -> (bool, String) {
    // The theme's selection would hide amber text, and its frame the focus.
    let selection = &mut ui.visuals_mut().selection;
    selection.bg_fill = CYAN.gamma_multiply(0.3);
    selection.stroke = Stroke::new(1.0_f32, AMBER);
    let mut out = TextEdit::singleline(&mut menu.name)
        .id(name_field())
        .char_limit(MAX_NAME_CHARS)
        .desired_width(width)
        .font(mono(theme::TEXT_BODY))
        .text_color(AMBER)
        .show(ui);
    mark(ui, "PRESET NAME", out.response.rect);
    // A paste can bring line breaks, which a name cannot hold.
    if menu.name.contains(char::is_control) {
        menu.name = menu.name.replace(char::is_control, " ");
    }
    menu.select |= out.response.gained_focus();
    if menu.select {
        // Typing replaces the offered name. Until the click is over, egui
        // keeps moving the cursor to the pointer.
        let end = CCursor::new(menu.name.chars().count());
        let all = CCursorRange::two(CCursor::new(0), end);
        out.state.cursor.set_char_range(Some(all));
        out.state.store(ui.ctx(), name_field());
        menu.select = ui.input(|i| i.pointer.any_down());
    }
    let enter = out.response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    (enter, menu.name.clone())
}

/// Saves the live state, or asks first if the name is taken.
fn save_as(
    setter: &ParamSetter,
    state: &mut EditorState,
    spec: &EditorSpec,
    name: &str,
    replace: bool,
) {
    let menu = &mut state.presets;
    let Some(library) = &mut menu.library else {
        return;
    };
    let name = name.trim();
    let nudge = spec.scale.nudge();
    let patterns = &spec.wall.patterns;
    let store = GuiParamStore::new(setter.raw_context, spec.params, patterns, nudge);
    let snapshot = Snapshot::capture(&store);
    menu.replace = None;
    menu.armed = None;
    menu.error = None;
    if menu.unarrived.pending(spec.feed.heartbeat()) {
        menu.error = Some(NOT_ARRIVED.to_owned());
        return;
    }
    match library.save(name, spec.kind, &snapshot, replace) {
        Ok(()) => {
            state.preset = Some(name.to_owned());
            state.notice = format!("SAVED {}", name.to_uppercase());
        }
        Err(PresetError::Exists) if !replace => menu.replace = Some(name.to_owned()),
        Err(e) => menu.error = Some(e.to_string()),
    }
}

/// Call at the end of every frame: notes what of a load has arrived, and
/// closes the preset menu's state once the menu is gone.
pub(super) fn settle(ctx: &Context, state: &mut EditorState, heartbeat: u32) {
    state.presets.unarrived.pending(heartbeat);
    if state.menu != Some(Menu::Presets) {
        state.presets.close(ctx);
    }
}
