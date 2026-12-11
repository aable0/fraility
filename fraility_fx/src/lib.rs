//! Fraility FX: stereo audio input -> Wall Engine.
//!
//! Phase 1 stub: passes stereo audio through the shared `fraility_dsp` engine
//! and opens a placeholder editor window.

// Upstream `vst3_com::vtable` (expanded by `nih_export_vst3!`) trips this
// future-incompat lint on newer rustc; nothing in our code triggers it.
#![allow(semicolon_in_expressions_from_non_local_macros)]

use fraility_dsp::{EngineParams, Transport, WallEngine};
use nih_plug::prelude::*;
use nih_plug_egui::{
    create_egui_editor,
    egui::{self, Color32, RichText},
    EguiState,
};
use std::sync::Arc;

const CANVAS: Color32 = Color32::from_rgb(0x7C, 0x84, 0x8E);
const RAILING: Color32 = Color32::from_rgb(0xEA, 0xEC, 0xEB);

pub struct FrailityFx {
    params: Arc<FrailityFxParams>,
    engine: WallEngine,
    /// Phase 3 maps the nih-plug params onto this every block.
    engine_params: EngineParams,
}

#[derive(Params)]
pub struct FrailityFxParams {
    #[persist = "editor-state"]
    editor_state: Arc<EguiState>,
}

impl Default for FrailityFxParams {
    fn default() -> Self {
        Self {
            editor_state: EguiState::from_size(960, 540),
        }
    }
}

impl Default for FrailityFx {
    fn default() -> Self {
        Self {
            params: Arc::new(FrailityFxParams::default()),
            engine: WallEngine::new(),
            engine_params: EngineParams::default(),
        }
    }
}

impl Plugin for FrailityFx {
    const NAME: &'static str = "Fraility FX";
    const VENDOR: &'static str = "Fraility";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: NonZeroU32::new(2),
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];

    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        create_egui_editor(
            self.params.editor_state.clone(),
            (),
            |_, _| {},
            |ctx, _setter, _state| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::default().fill(CANVAS))
                    .show(ctx, |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new("FRAILITY FX — phase 2")
                                    .monospace()
                                    .size(18.0)
                                    .color(RAILING),
                            );
                        });
                    });
            },
        )
    }

    fn initialize(
        &mut self,
        _audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        context: &mut impl InitContext<Self>,
    ) -> bool {
        self.engine.initialize(
            buffer_config.sample_rate,
            buffer_config.max_buffer_size as usize,
        );
        context.set_latency_samples(self.engine.latency_samples());
        true
    }

    fn reset(&mut self) {
        self.engine.reset();
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let transport = host_transport(context.transport());
        if let [left, right, ..] = buffer.as_slice() {
            // `None`: Drop steps expose the clean Dry Input.
            self.engine
                .process_block(left, right, None, &self.engine_params, &transport);
        }
        ProcessStatus::Normal
    }
}

fn host_transport(t: &nih_plug::prelude::Transport) -> Transport {
    Transport {
        playing: t.playing,
        tempo_bpm: t.tempo,
        pos_beats: t.pos_beats(),
    }
}

impl ClapPlugin for FrailityFx {
    const CLAP_ID: &'static str = "com.fraility.fx";
    const CLAP_DESCRIPTION: Option<&'static str> =
        Some("Shoegaze wall-of-sound effect: dirt, lush reverb, chop sequencer");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::AudioEffect, ClapFeature::Stereo];
}

impl Vst3Plugin for FrailityFx {
    const VST3_CLASS_ID: [u8; 16] = *b"FrailityFxPlugin";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Fx, Vst3SubCategory::Stereo];
}

nih_export_clap!(FrailityFx);
nih_export_vst3!(FrailityFx);
