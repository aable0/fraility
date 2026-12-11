//! GUI-thread glue: a [`ParamStore`] over nih-plug's `GuiContext`, and the
//! temporary Phase 3 control strip (A/B, Copy, Mutate, pattern steps). The
//! strip is replaced by the real Frailty editor in Phase 4.

use crate::ab::{AbSlot, ParamStore};
use crate::mutate::apply_mutation;
use crate::patterns::PatternBank;
use crate::wall::{SlotChoice, WallParams};
use fraility_dsp::{PatternSlot, StepMode, STEPS};
use nih_plug::prelude::{GuiContext, ParamPtr, ParamSetter, Params};
use nih_plug_egui::egui::{self, Color32, RichText};
use std::collections::BTreeMap;

/// Writes parameters as host-visible gestures (begin/set/end), so A/B and
/// Mutate show up in the host's automation and undo like a knob move.
pub struct GuiParamStore<'a> {
    context: &'a dyn GuiContext,
    map: Vec<(String, ParamPtr)>,
    patterns: &'a PatternBank,
}

impl<'a> GuiParamStore<'a> {
    /// `params` is the plugin's top-level params, so A/B covers everything.
    /// Allocates (GUI thread only).
    pub fn new(
        context: &'a dyn GuiContext,
        params: &dyn Params,
        patterns: &'a PatternBank,
    ) -> Self {
        Self {
            context,
            map: params
                .param_map()
                .into_iter()
                .map(|(id, ptr, _)| (id, ptr))
                .collect(),
            patterns,
        }
    }
}

impl ParamStore for GuiParamStore<'_> {
    fn read_params(&self) -> BTreeMap<String, f32> {
        self.map
            .iter()
            // SAFETY: the pointers come from the plugin's live `Params`
            // object, which outlives the editor.
            .map(|(id, ptr)| (id.clone(), unsafe { ptr.unmodulated_normalized_value() }))
            .collect()
    }

    fn write_param(&self, id: &str, normalized: f32) {
        let Some((_, ptr)) = self.map.iter().find(|(i, _)| i == id) else {
            return;
        };
        let ptr = *ptr;
        // SAFETY: as above; the GuiContext methods are made for this use.
        unsafe {
            if ptr.unmodulated_normalized_value() == normalized {
                return;
            }
            self.context.raw_begin_set_parameter(ptr);
            self.context.raw_set_parameter_normalized(ptr, normalized);
            self.context.raw_end_set_parameter(ptr);
        }
    }

    fn patterns(&self) -> &PatternBank {
        self.patterns
    }
}

const RAILING: Color32 = Color32::from_rgb(0xEA, 0xEC, 0xEB);
const SHADOW: Color32 = Color32::from_rgb(0x1E, 0x1F, 0x22);

fn step_color(mode: StepMode) -> Color32 {
    match mode {
        StepMode::FullWall => Color32::from_rgb(0x78, 0xC8, 0x50),
        StepMode::DeadSilence => SHADOW,
        StepMode::Stutter => Color32::from_rgb(0xD8, 0x4B, 0x8A),
        StepMode::Drop => Color32::from_rgb(0x48, 0xB8, 0xC8),
    }
}

fn step_label(mode: StepMode) -> &'static str {
    match mode {
        StepMode::FullWall => "W",
        StepMode::DeadSilence => "S",
        StepMode::Stutter => "T",
        StepMode::Drop => "D",
    }
}

fn seed_from_clock() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() ^ d.as_secs() as u32)
        .unwrap_or(0x1234_5678)
}

/// The temporary Phase 3 control strip. `params` is the plugin's top-level
/// params (for A/B), `wall` its nested [`WallParams`].
pub fn phase3_strip(
    ui: &mut egui::Ui,
    setter: &ParamSetter,
    params: &dyn Params,
    wall: &WallParams,
) {
    let text = |s: &str| RichText::new(s).monospace().color(RAILING);
    let store = || GuiParamStore::new(setter.raw_context, params, &wall.patterns);

    ui.horizontal(|ui| {
        ui.label(text("STATE"));
        let active = wall.ab.active();
        for slot in [AbSlot::A, AbSlot::B] {
            let name = if slot == AbSlot::A { "A" } else { "B" };
            if ui.selectable_label(active == slot, text(name)).clicked() {
                wall.ab.switch_to(slot, &store());
            }
        }
        if ui.button(text("A → B")).clicked() {
            wall.ab.copy(AbSlot::A, AbSlot::B, &store());
        }
        if ui.button(text("B → A")).clicked() {
            wall.ab.copy(AbSlot::B, AbSlot::A, &store());
        }
        ui.separator();
        if ui.button(text("MUTATE")).clicked() {
            apply_mutation(wall, &store(), seed_from_clock());
        }
    });

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(text("PATTERN"));
        let current = wall.chop_slot.value();
        for (choice, name) in [
            (SlotChoice::A, "A"),
            (SlotChoice::B, "B"),
            (SlotChoice::C, "C"),
            (SlotChoice::D, "D"),
        ] {
            if ui.selectable_label(current == choice, text(name)).clicked() {
                setter.begin_set_parameter(&wall.chop_slot);
                setter.set_parameter(&wall.chop_slot, choice);
                setter.end_set_parameter(&wall.chop_slot);
            }
        }
    });

    ui.add_space(4.0);
    let slot: PatternSlot = wall.active_slot();
    ui.horizontal(|ui| {
        for step in 0..STEPS {
            let mode = wall.patterns.step(slot, step);
            let button = egui::Button::new(text(step_label(mode)))
                .fill(step_color(mode))
                .min_size(egui::vec2(36.0, 36.0));
            if ui.add(button).clicked() {
                wall.patterns.cycle_step(slot, step);
            }
        }
    });
    ui.label(text(
        "W full wall · S dead silence · T stutter · D drop (click to cycle)",
    ));
}
