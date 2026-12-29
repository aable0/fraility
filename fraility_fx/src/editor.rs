//! Stage 1B (Audio Input) panel and the FX's fixed Drop Source readout,
//! drawn into the shared editor from `fraility_common::gui`.

use crate::FrailityFxParams;
use fraility_common::gui::theme::{AMBER, CYAN, RAILING, RAILING_DIM};
use fraility_common::gui::widgets::{knob, plate, readout, Ctl, SWITCH_H};
use fraility_common::gui::{self, EditorSpec, EditorState, EngineStatus};
use fraility_common::presets::Voicing;
use fraility_common::user_presets::PluginKind;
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
    status: &EngineStatus,
) {
    // Presets set only the wall on the FX.
    let extra = |_: &Voicing| Vec::new();
    let spec = EditorSpec {
        title: "FRAILITY FX",
        source_title: "AUDIO IN",
        source_width: gui::FX_SOURCE_W,
        params,
        wall: &params.wall,
        feed,
        status,
        scale: &params.ui_scale,
        sidechain: Some(&params.sidechain_amount),
        preset_extra: &extra,
        kind: PluginKind::Fx,
        scratch: &|| Box::new(FrailityFxParams::default()),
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

/// Body of the `01 AUDIO IN` panel.
pub fn source(ui: &mut Ui, setter: &ParamSetter, p: &FrailityFxParams) {
    let w = ui.available_width();
    ui.with_layout(Layout::top_down(Align::Center), |ui| {
        knob(
            ui,
            setter,
            &p.input_gain,
            Ctl::new(
                "IN GAIN",
                AMBER,
                "Input Gain: drive into Dirt 1 (the dry signal and Drop stay clean)",
            ),
        );
        ui.add_space(6.0);
        knob(
            ui,
            setter,
            &p.dry_wet,
            Ctl::new(
                "DRY/WET",
                CYAN,
                "Dry/Wet: 0 % is your input untouched, 100 % the whole wall",
            ),
        );
        ui.add_space(10.0);
        plate(ui, "STEREO IN", Some(w), RAILING);
        plate(ui, "→ DIRT 1", Some(w), RAILING_DIM);
    });
}

/// The Chop strip's Drop Source slot: always the clean input on the FX.
pub fn drop_source(ui: &mut Ui) {
    readout(
        ui,
        vec2(ui.available_width(), SWITCH_H),
        "DRY INPUT",
        RAILING,
    )
    .on_hover_text("Drop steps reveal the clean input");
}
