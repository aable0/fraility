//! Stage 1B (Audio Input) panel and the FX's fixed Drop Source readout,
//! drawn into the shared *Frailty* editor from `fraility_common::gui`.

use crate::FrailityFxParams;
use fraility_common::gui::theme::{AMBER, CYAN, RAILING_DIM};
use fraility_common::gui::widgets::{caption, knob, readout, SWITCH_H};
use fraility_common::gui::{self, EditorSpec, EditorState};
use fraility_common::UiFeed;
use nih_plug::prelude::ParamSetter;
use nih_plug_egui::egui::{vec2, Align, Context, Layout, Ui};

/// One editor frame (the `create_egui_editor` update callback).
pub fn draw(
    ctx: &Context,
    setter: &ParamSetter,
    state: &mut EditorState,
    params: &FrailityFxParams,
    feed: &UiFeed,
) {
    let spec = EditorSpec {
        title: "FRAILITY FX",
        source_title: "AUDIO INPUT",
        source_width: gui::FX_SOURCE_W,
        params,
        wall: &params.wall,
        feed,
    };
    gui::draw(
        ctx,
        setter,
        state,
        &spec,
        |ui| source(ui, setter, params),
        drop_source,
    );
}

/// Body of the `01 AUDIO INPUT` panel.
pub fn source(ui: &mut Ui, setter: &ParamSetter, p: &FrailityFxParams) {
    ui.with_layout(Layout::top_down(Align::Center), |ui| {
        knob(ui, setter, &p.input_gain, "IN GAIN", AMBER)
            .on_hover_text("Input Gain: drive into Dirt 1 (dry and Drop stay clean)");
        ui.add_space(6.0);
        knob(ui, setter, &p.dry_wet, "DRY/WET", CYAN);
        ui.add_space(10.0);
        caption(ui, "STEREO IN");
        caption(ui, "→ DIRT 1");
    });
}

/// The Chop strip's Drop Source slot: always the clean input on the FX.
pub fn drop_source(ui: &mut Ui) {
    readout(
        ui,
        vec2(ui.available_width(), SWITCH_H),
        "DRY INPUT",
        RAILING_DIM,
    )
    .on_hover_text("Drop steps expose the clean Dry Input");
}
