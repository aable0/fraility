//! Stage 1A (Synth Source) panel and the synth's Drop Source switch, drawn
//! into the shared editor from `fraility_common::gui`.

use crate::FrailitySynthParams;
use fraility_common::audible::audible;
use fraility_common::gui::theme::{ACID, AMBER, CYAN, MAGENTA, RAILING};
use fraility_common::gui::widgets::{
    group, knob, plate, row, segmented, segmented_column, Ctl, KNOB_CELL,
};
use fraility_common::gui::{self, EditorSpec, EditorState, EngineStatus};
use fraility_common::presets::Voicing;
use fraility_common::user_presets::PluginKind;
use fraility_common::UiFeed;
use nih_plug::prelude::ParamSetter;
use nih_plug_egui::egui::{vec2, Context, Ui};

/// One editor frame (the `create_egui_editor` update callback).
pub fn draw(
    ctx: &Context,
    setter: &ParamSetter,
    state: &mut EditorState,
    params: &FrailitySynthParams,
    feed: &UiFeed,
    status: &EngineStatus,
) {
    let extra = |v: &Voicing| params.synth_targets(&v.synth, v.drop);
    let spec = EditorSpec {
        title: "FRAILITY SYNTH",
        source_title: "SYNTH SOURCE",
        source_width: gui::SYNTH_SOURCE_W,
        params,
        wall: &params.wall,
        feed,
        status,
        scale: &params.ui_scale,
        sidechain: None,
        preset_extra: &extra,
        kind: PluginKind::Synth,
        scratch: &|| Box::new(FrailitySynthParams::default()),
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
const OSC_W: f32 = 139.0;

/// Body of the `01 SYNTH SOURCE` panel (284 pt inner width).
pub fn source(ui: &mut Ui, setter: &ParamSetter, p: &FrailitySynthParams) {
    let mix = p.osc_mix.value();
    let osc1_heard = mix < 1.0 || p.cross_mod.value() > 0.0;
    row(ui, |ui| {
        for (i, (name, wave, octave, heard)) in [
            ("OSC 1", &p.osc1_wave, &p.osc1_octave, osc1_heard),
            ("OSC 2", &p.osc2_wave, &p.osc2_octave, mix > 0.0),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                ui.add_space(2.0);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
                plate(ui, name, Some(OSC_W), AMBER);
                segmented(
                    ui,
                    setter,
                    wave,
                    &WAVES,
                    OSC_W,
                    Ctl::new("WAVE", CYAN, "Waveform: saw, square, triangle, sine").dim(!heard),
                );
                segmented(
                    ui,
                    setter,
                    octave,
                    &OCTAVES,
                    OSC_W,
                    Ctl::new("OCTAVE", AMBER, "Octave, -2 to +2").dim(!heard),
                );
            });
        }
    });
    ui.add_space(2.0);
    group(ui, "OSCILLATORS", 4, |ui| {
        knob(
            ui,
            setter,
            &p.osc_mix,
            Ctl::new("MIX", CYAN, "Blend of Osc 1 (0 %) and Osc 2 (100 %)"),
        );
        knob(
            ui,
            setter,
            &p.osc_level,
            Ctl::new(
                "LEVEL",
                CYAN,
                "Synth level into the wall (more level drives the dirt harder)",
            ),
        );
        knob(
            ui,
            setter,
            &p.cross_mod,
            Ctl::new(
                "X-MOD",
                MAGENTA,
                "Osc 1 bends Osc 2's phase: metallic, harsh tones",
            )
            .dim(mix <= 0.0),
        );
        knob(ui, setter, &p.sub_level, Ctl::new("SUB", ACID, "A clean sine an octave below the lowest note; it skips the wall and follows the steps"));
    });
    ui.add_space(3.0);
    row(ui, |ui| {
        group(ui, "UNISON", 2, |ui| {
            knob(
                ui,
                setter,
                &p.unison_voices,
                Ctl::new(
                    "VOICES",
                    ACID,
                    "Stacked copies of each oscillator, spread across the stereo field",
                ),
            );
            knob(
                ui,
                setter,
                &p.unison_detune,
                Ctl::new(
                    "DETUNE",
                    ACID,
                    "How far the unison copies drift apart in pitch",
                )
                .dim(p.unison_voices.value() <= 1),
            );
        });
        group(ui, "NOISE", 2, |ui| {
            knob(
                ui,
                setter,
                &p.noise_level,
                Ctl::new("NOISE", MAGENTA, "Noise under each note's envelope"),
            );
            segmented_column(
                ui,
                setter,
                &p.noise_mode,
                &["WHITE", "CRACKLE", "HISS"],
                KNOB_CELL,
                Ctl::new(
                    "MODE",
                    MAGENTA,
                    "Noise colour: white, static crackle, harsh hiss",
                )
                .dim(p.noise_level.value() <= 0.0),
            );
        });
    });
    ui.add_space(3.0);
    group(ui, "ENVELOPE", 4, |ui| {
        knob(
            ui,
            setter,
            &p.attack,
            Ctl::new("ATTACK", RAILING, "How slowly a note fades in"),
        );
        knob(
            ui,
            setter,
            &p.decay,
            Ctl::new(
                "DECAY",
                RAILING,
                "How long the fall to the sustain level takes",
            ),
        );
        knob(
            ui,
            setter,
            &p.sustain,
            Ctl::new("SUSTAIN", RAILING, "Level held while the key is down"),
        );
        knob(
            ui,
            setter,
            &p.release,
            Ctl::new(
                "RELEASE",
                RAILING,
                "How long a note rings after the key is let go",
            ),
        );
    });
}

/// The Chop strip's Drop Source slot: which raw bus `Drop` steps expose.
pub fn drop_source(ui: &mut Ui, setter: &ParamSetter, p: &FrailitySynthParams) {
    let dim = !audible("drop_src", &p.wall.engine_params());
    segmented(
        ui,
        setter,
        &p.drop_source,
        &["SYNTH", "NOISE"],
        ui.available_width(),
        Ctl::new(
            "DROP",
            CYAN,
            "What Drop steps reveal: the clean synth or its raw noise",
        )
        .dim(dim),
    );
}
