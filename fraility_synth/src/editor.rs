//! Stage 1A (Synth Source) panel and the synth's Drop Source switch, drawn
//! into the shared *Frailty* editor from `fraility_common::gui`.

use crate::FrailitySynthParams;
use fraility_common::gui::theme::{ACID, AMBER, CYAN, MAGENTA, RAILING};
use fraility_common::gui::widgets::{caption, knob, labeled, row, segmented};
use fraility_common::gui::{self, EditorSpec, EditorState};
use fraility_common::UiFeed;
use nih_plug::prelude::ParamSetter;
use nih_plug_egui::egui::{Context, Ui};

/// One editor frame (the `create_egui_editor` update callback).
pub fn draw(
    ctx: &Context,
    setter: &ParamSetter,
    state: &mut EditorState,
    params: &FrailitySynthParams,
    feed: &UiFeed,
) {
    let spec = EditorSpec {
        title: "FRAILITY SYNTH",
        source_title: "SYNTH SOURCE",
        source_width: gui::SYNTH_SOURCE_W,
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
        |ui| drop_source(ui, setter, params),
    );
}

const WAVES: [&str; 4] = ["SAW", "SQR", "TRI", "SIN"];
const OCTAVES: [&str; 5] = ["-2", "-1", "0", "+1", "+2"];
const NOISES: [&str; 3] = ["WHITE", "CRKL", "HISS"];
const OSC_W: f32 = 180.0;
const NOISE_W: f32 = 116.0;

/// Body of the `01 SYNTH SOURCE` panel (368 px inner width).
pub fn source(ui: &mut Ui, setter: &ParamSetter, p: &FrailitySynthParams) {
    row(ui, |ui| {
        for (i, (name, wave, octave)) in [
            ("OSC 1", &p.osc1_wave, &p.osc1_octave),
            ("OSC 2", &p.osc2_wave, &p.osc2_octave),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                ui.add_space(4.0);
            }
            ui.vertical(|ui| {
                caption(ui, name);
                segmented(ui, setter, wave, &WAVES, OSC_W, CYAN);
                segmented(ui, setter, octave, &OCTAVES, OSC_W, AMBER);
            });
        }
    });
    ui.add_space(4.0);
    row(ui, |ui| {
        knob(ui, setter, &p.osc_mix, "MIX", CYAN);
        knob(ui, setter, &p.osc_level, "LEVEL", CYAN);
        knob(ui, setter, &p.unison_voices, "VOICES", ACID);
        knob(ui, setter, &p.unison_detune, "DETUNE", ACID);
        knob(ui, setter, &p.cross_mod, "X-MOD", MAGENTA);
        knob(ui, setter, &p.noise_level, "NOISE", MAGENTA);
    });
    ui.add_space(2.0);
    row(ui, |ui| {
        ui.vertical(|ui| {
            ui.add_space(14.0);
            labeled(ui, "NOISE MODE", |ui| {
                segmented(ui, setter, &p.noise_mode, &NOISES, NOISE_W, MAGENTA);
            });
        });
        ui.add_space(8.0);
        knob(ui, setter, &p.attack, "ATTACK", RAILING);
        knob(ui, setter, &p.decay, "DECAY", RAILING);
        knob(ui, setter, &p.sustain, "SUSTAIN", RAILING);
        knob(ui, setter, &p.release, "RELEASE", RAILING);
    });
}

/// The Chop strip's Drop Source slot: which raw bus `Drop` steps expose.
pub fn drop_source(ui: &mut Ui, setter: &ParamSetter, p: &FrailitySynthParams) {
    segmented(
        ui,
        setter,
        &p.drop_source,
        &["SYNTH", "NOISE"],
        ui.available_width(),
        CYAN,
    );
}
