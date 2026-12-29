//! Fraility FX: stereo audio input -> Input Gain -> Wall Engine -> Dry/Wet.
//!
//! Stage 1B: Input Gain drives Dirt 1 only. The clean input is both the dry
//! side of the master Dry/Wet and the Drop tap (`drop_tap: None`).

// Upstream `vst3_com::vtable` (expanded by `nih_export_vst3!`) trips this
// future-incompat lint on newer rustc; nothing in our code triggers it.
#![allow(semicolon_in_expressions_from_non_local_macros)]

use fraility_common::formatters as fmt;
use fraility_common::user_presets::Library;
use fraility_common::{
    gui, host_transport, sidechain, FeedWriter, UiFeed, WallParams, PROCESS_STATUS,
    SIDECHAIN_NAMES, SIDECHAIN_PORTS,
};
use fraility_dsp::engine::INPUT_GAIN_RANGE_DB;
use fraility_dsp::follow::CueSource;
use fraility_dsp::{BlockInputs, Transport, WallEngine};
use nih_plug::prelude::*;
use nih_plug_egui::{create_egui_editor, EguiState};
use std::sync::Arc;

mod editor;

pub struct FrailityFx {
    params: Arc<FrailityFxParams>,
    engine: WallEngine,
    /// Scope, playhead and limiter feed for the editor.
    feed: FeedWriter,
    /// Freeze armed / frozen for the editor.
    status: Arc<gui::EngineStatus>,
}

#[derive(Params)]
pub struct FrailityFxParams {
    #[persist = "editor-state"]
    editor_state: Arc<EguiState>,
    /// Window scale, percent (75..200; applies when the editor reopens).
    #[persist = "ui-scale"]
    pub ui_scale: gui::UiScale,

    /// Input Gain into Dirt 1, `-24..=24` dB.
    #[id = "in_gain"]
    pub input_gain: FloatParam,
    /// Master dry/wet.
    #[id = "dry_wet"]
    pub dry_wet: FloatParam,
    /// How far the sidechain input opens the centre pocket (FX only: the
    /// synth has no aux input, see its `AUDIO_IO_LAYOUTS`).
    #[id = "sc_amount"]
    pub sidechain_amount: FloatParam,

    #[nested(group = "Wall")]
    pub wall: WallParams,
}

impl Default for FrailityFxParams {
    fn default() -> Self {
        let (min, max) = INPUT_GAIN_RANGE_DB;
        Self {
            editor_state: {
                let (w, h) = gui::window_size(gui::FX_SOURCE_W);
                EguiState::from_size(w, h)
            },
            ui_scale: gui::UiScale::default(),
            input_gain: FloatParam::new("Input Gain", 0.0, FloatRange::Linear { min, max })
                .with_unit(" dB")
                .with_step_size(0.1)
                .with_string_to_value(fmt::s2v_number(" dB")),
            dry_wet: FloatParam::new("Dry/Wet", 1.0, FloatRange::Linear { min: 0.0, max: 1.0 })
                .with_unit("%")
                .with_value_to_string(formatters::v2s_f32_percentage(0))
                .with_string_to_value(fmt::s2v_percentage()),
            sidechain_amount: fraility_common::wall::percent(
                "Sidechain",
                fraility_dsp::PocketParams::default().sidechain,
            ),
            wall: WallParams::default(),
        }
    }
}

impl FrailityFxParams {
    /// Everything the engine needs for the next block (stack-only).
    pub fn engine_params(&self) -> fraility_dsp::EngineParams {
        let mut p = self.wall.engine_params();
        p.input_gain_db = self.input_gain.value();
        p.master_mix = self.dry_wet.value();
        p.pocket.sidechain = self.sidechain_amount.value();
        p
    }
}

impl Default for FrailityFx {
    fn default() -> Self {
        Self {
            params: Arc::new(FrailityFxParams::default()),
            engine: WallEngine::new(),
            feed: FeedWriter::new(UiFeed::new()),
            status: Arc::new(gui::EngineStatus::default()),
        }
    }
}

impl FrailityFx {
    /// One host buffer: everything `process` does besides talking to the host.
    fn run(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        sidechain: Option<(&[f32], &[f32])>,
        transport: &Transport,
    ) {
        // Taken before the params are read, and true for this block only.
        let recatch = self.params.wall.take_recatch();
        let engine_params = self.params.engine_params();
        // No drop tap: Drop steps expose the clean Dry Input. Cues are the
        // engine's own: it listens to the input while it needs to.
        let inputs = BlockInputs {
            sidechain,
            cues: CueSource::Detect,
            recatch,
            ..BlockInputs::default()
        };
        let report =
            self.engine
                .process_block_with(left, right, &inputs, &engine_params, transport);
        if self.params.editor_state.is_open() {
            self.feed.push(left, right, &report);
            self.status.publish(&report);
        }
    }
}

impl Plugin for FrailityFx {
    const NAME: &'static str = "Fraility FX";
    const VENDOR: &'static str = "Fraility";
    const URL: &'static str = "https://github.com/aable0/fraility";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    // Stereo in/out plus a stereo sidechain (default), then the 0.1 layout
    // so hosts restoring two-bus projects still match.
    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            aux_input_ports: SIDECHAIN_PORTS,
            names: PortNames {
                aux_inputs: SIDECHAIN_NAMES,
                ..PortNames::const_default()
            },
            ..AudioIOLayout::const_default()
        },
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            ..AudioIOLayout::const_default()
        },
    ];

    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn filter_state(state: &mut PluginState) {
        fraility_common::migrate::migrate_state(state, &FrailityFxParams::default());
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        let params = self.params.clone();
        let feed = self.feed.feed().clone();
        let status = self.status.clone();
        let inner = create_egui_editor(
            self.params.editor_state.clone(),
            gui::EditorState::with_preset_dir(Library::default_dir()),
            gui::build,
            move |ctx, setter, state| editor::draw(ctx, setter, state, &params, &feed, &status),
        )?;
        Some(Box::new(gui::ScaledEditor::new(
            inner,
            self.params.editor_state.clone(),
            self.params.ui_scale.clone(),
            gui::window_size(gui::FX_SOURCE_W),
        )))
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
        self.feed.initialize(buffer_config.sample_rate);
        context.set_latency_samples(self.engine.latency_samples());
        true
    }

    fn reset(&mut self) {
        self.engine.reset();
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let transport = host_transport(context.transport());
        if let [left, right, ..] = buffer.as_slice() {
            self.run(left, right, sidechain(aux), &transport);
        }
        PROCESS_STATUS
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The sidechain layout is the default; the 0.1 layout (no aux) stays
    /// listed, so hosts restoring old projects find their bus counts.
    #[test]
    fn sidechain_layout_first_old_layout_kept() {
        let [sc, old] = FrailityFx::AUDIO_IO_LAYOUTS else {
            panic!("two layouts expected");
        };
        assert_eq!(sc.main_input_channels, NonZeroU32::new(2));
        assert_eq!(sc.aux_input_ports, &[NonZeroU32::new(2).unwrap()]);
        assert_eq!(sc.names.aux_inputs, &["Sidechain"]);
        assert_eq!(old.main_input_channels, NonZeroU32::new(2));
        assert_eq!(old.main_output_channels, NonZeroU32::new(2));
        assert!(old.aux_input_ports.is_empty() && old.aux_output_ports.is_empty());
    }

    #[test]
    fn defaults_and_ids() {
        let p = FrailityFxParams::default();
        let ep = p.engine_params();
        assert_eq!(ep.input_gain_db, 0.0);
        assert_eq!(ep.master_mix, 1.0);
        assert_eq!(ep, fraility_dsp::EngineParams::default());
        let ids: Vec<String> = p.param_map().into_iter().map(|(id, _, _)| id).collect();
        for id in [
            "in_gain",
            "dry_wet",
            "sc_amount",
            "d1_drive",
            "mp_width",
            "rv_follow",
            "rv_melt",
        ] {
            assert!(ids.iter().any(|i| i == id), "{id}");
        }
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ids.len(), "duplicate param ids");
    }

    #[test]
    fn plugin_reports_keep_alive() {
        assert!(matches!(PROCESS_STATUS, ProcessStatus::KeepAlive));
    }

    #[test]
    fn editor_fits_every_scale_and_reaches_every_param() {
        use fraility_common::gui::scale::{scaled_size, SCALES};
        use fraility_common::gui::testing::{
            assert_every_param_reached, Harness, RecordingContext,
        };
        use fraility_common::gui::widgets::record_reach;
        let params = FrailityFxParams::default();
        let size = gui::window_size(gui::FX_SOURCE_W);
        assert_eq!(params.editor_state.size(), size);
        let feed = fraility_common::UiFeed::new();
        let recorder = RecordingContext::default();
        let status = gui::EngineStatus::default();
        for scale in SCALES {
            let mut state = gui::EditorState::default();
            let ppp = scale as f32 / 100.0;
            let mut h = Harness::scaled(scaled_size(size, scale), ppp, |ctx| {
                gui::build(ctx, &mut state)
            });
            record_reach(&h.ctx);
            for _ in 0..3 {
                h.frame(|ctx| {
                    let setter = ParamSetter::new(&recorder);
                    editor::draw(ctx, &setter, &mut state, &params, &feed, &status);
                });
            }
            assert!(
                state.overflowing().is_empty(),
                "{scale} %: overflowing {:?}",
                state.overflowing()
            );
            assert_every_param_reached(&h.ctx, &params, h.screen());
            assert!(recorder.take().is_empty());
        }
    }

    /// A synth preset loads its wall here; Input Gain, Dry/Wet and
    /// Sidechain stay the user's, on load and on Undo. An old preset gets a
    /// Sidechain value from migration, which must not be applied either.
    #[test]
    fn your_presets_leave_the_fx_knobs_alone() {
        use fraility_common::ab::{Snapshot, SNAPSHOT_VERSION};
        use fraility_common::gui::testing::{Gesture, Harness, RecordingContext, TempDir};
        use fraility_common::user_presets::{Library, PluginKind};

        for version in [3, SNAPSHOT_VERSION] {
            let dir = TempDir::create();
            let range = FloatRange::Linear { min: 0.0, max: 1.0 };
            let mut params = FrailityFxParams {
                sidechain_amount: FloatParam::new("Sidechain", 0.5, range),
                ..FrailityFxParams::default()
            };
            let kept = [
                params.input_gain.name().to_owned(),
                params.dry_wet.name().to_owned(),
                params.sidechain_amount.name().to_owned(),
            ];
            let mut snapshot = Snapshot {
                version,
                ..Snapshot::default()
            };
            snapshot.params.insert("d1_drive".into(), 0.8);
            snapshot.params.insert("osc_mix".into(), 0.9);
            if version == SNAPSHOT_VERSION {
                for id in ["in_gain", "dry_wet", "sc_amount"] {
                    snapshot.params.insert(id.into(), 0.9);
                }
            }
            Library::open(dir.0.clone())
                .save("From synth", PluginKind::Synth, &snapshot, false)
                .unwrap();

            let feed = fraility_common::UiFeed::new();
            let recorder = RecordingContext::default();
            let status = gui::EngineStatus::default();
            let mut state = gui::EditorState::with_preset_dir(Some(dir.0.clone()));
            let size = gui::window_size(gui::FX_SOURCE_W);
            let mut h = Harness::new(size, |ctx| gui::build(ctx, &mut state));
            let mut ui = |ctx: &nih_plug_egui::egui::Context| {
                let setter = ParamSetter::new(&recorder);
                editor::draw(ctx, &setter, &mut state, &params, &feed, &status);
            };
            h.press("FACTORY PRESETS ▾", &mut ui);
            h.press("YOURS From synth", &mut ui);
            let written = |log: &[Gesture]| -> Vec<String> {
                log.iter()
                    .filter_map(|g| match g {
                        Gesture::Set(name, _) => Some(name.clone()),
                        _ => None,
                    })
                    .collect()
            };
            let loaded = written(&recorder.take());
            assert!(loaded.contains(&"Dirt 1 Drive".to_owned()), "{loaded:?}");
            assert!(!loaded.iter().any(|n| kept.contains(n)), "{loaded:?}");

            // The user turns them after the load; Undo leaves them there.
            params.input_gain =
                FloatParam::new("Input Gain", 0.3, FloatRange::Linear { min: 0.0, max: 1.0 });
            let mut ui = |ctx: &nih_plug_egui::egui::Context| {
                let setter = ParamSetter::new(&recorder);
                editor::draw(ctx, &setter, &mut state, &params, &feed, &status);
            };
            h.press("UNDO 1", &mut ui);
            assert!(state.history.is_empty());
            let undone = written(&recorder.take());
            assert!(!undone.iter().any(|n| kept.contains(n)), "{undone:?}");
        }
    }

    #[test]
    fn host_state_saves_and_restores_patterns_and_ab() {
        use fraility_common::ab::{AbSlot, ParamStore};
        use fraility_common::patterns::PatternBank;
        use fraility_dsp::{PatternSlot, StepMode};
        use std::collections::BTreeMap;

        struct Store<'a>(&'a PatternBank);
        impl ParamStore for Store<'_> {
            fn read_params(&self) -> BTreeMap<String, f32> {
                BTreeMap::from([("d1_drive".to_string(), 0.3)])
            }
            fn write_param(&self, _: &str, _: f32) {}
            fn patterns(&self) -> &PatternBank {
                self.0
            }
        }

        let saved = FrailityFxParams::default();
        saved
            .wall
            .patterns
            .set_mode(PatternSlot::C, 9, StepMode::Stutter);
        saved
            .wall
            .ab
            .switch_to(AbSlot::B, &Store(&saved.wall.patterns));
        let fields = saved.serialize_fields();
        for key in ["steps", "ab", "editor-state", "ui-scale"] {
            assert!(fields.contains_key(key), "{key} missing from saved state");
        }

        let loaded = FrailityFxParams::default();
        loaded.deserialize_fields(&fields);
        assert_eq!(
            loaded.wall.patterns.step(PatternSlot::C, 9).mode,
            StepMode::Stutter
        );
        assert_eq!(loaded.wall.ab.slots(), saved.wall.ab.slots());
        assert_eq!(loaded.wall.ab.active(), AbSlot::B);
    }

    /// The plugin's own `filter_state` (with its nested param IDs) gives an
    /// old project the legacy values and its patterns.
    #[test]
    fn old_state_migrates_through_filter_state() {
        let mut state: PluginState =
            serde_json::from_str(fraility_common::migrate::STATE_010).unwrap();
        <FrailityFx as Plugin>::filter_state(&mut state);
        let p = |id: &str| format!("{:?}", state.params[id]);
        assert_eq!(p("ch_glide"), "F32(0.0)");
        assert_eq!(p("ch_depth"), "F32(1.0)");
        assert_eq!(p("ch_tail"), r#"String("cut")"#);
        assert!(state.fields.contains_key("steps") && !state.fields.contains_key("patterns"));
        assert_eq!(p("tx_grain"), "F32(0.0)");
        assert_eq!(p("tx_bed"), r#"String("vinyl")"#);
        assert_eq!(p("sc_amount"), "F32(0.0)");
        assert!(state.fields["ab"].contains("\"version\":4"));
    }

    const SR: f32 = 48_000.0;

    struct NoInit;
    impl InitContext<FrailityFx> for NoInit {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Clap
        }
        fn execute(&self, _: ()) {}
        fn set_latency_samples(&self, _: u32) {}
        fn set_current_voice_capacity(&self, _: u32) {}
    }

    /// Level of the tone at `hz`, +-6 Hz, in `x`.
    fn tone(x: &[f32], hz: f32) -> f32 {
        (-6..=6)
            .map(|d| {
                let w = std::f32::consts::TAU * (hz + d as f32) / SR;
                let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, v)| {
                    let a = w * i as f32;
                    (re + v * a.cos(), im + v * a.sin())
                });
                re * re + im * im
            })
            .sum()
    }

    /// Plays A3 and then E flat 4 into a frozen, fully wet wall and returns
    /// how much louder the second tone is than the first at the end, in dB.
    fn second_chord_in_the_wall(follow: bool, recatch: bool) -> f32 {
        let mut p = FrailityFx::default();
        {
            let p = Arc::get_mut(&mut p.params).expect("sole owner");
            p.wall.reverb_freeze = BoolParam::new("Reverb Freeze", true);
            p.wall.reverb_follow = BoolParam::new("Reverb Follow", follow);
            let full = FloatRange::Linear { min: 0.0, max: 1.0 };
            p.wall.reverb_mix = FloatParam::new("Reverb Mix", 1.0, full);
            p.wall.chop_depth = FloatParam::new("Chop Depth", 0.0, full);
        }
        let config = BufferConfig {
            sample_rate: SR,
            min_buffer_size: None,
            max_buffer_size: 512,
            process_mode: ProcessMode::Realtime,
        };
        assert!(p.initialize(&FrailityFx::AUDIO_IO_LAYOUTS[0], &config, &mut NoInit));
        let at = |s: f32| (s * SR) as usize;
        let mut l = vec![0.0; at(9.0)];
        for (from, hz) in [(0.0, 220.0), (3.0, 311.13)] {
            for (i, v) in l[at(from)..at(from + 1.5)].iter_mut().enumerate() {
                *v = 0.3 * (std::f32::consts::TAU * hz * i as f32 / SR).sin();
            }
        }
        let mut r = l.clone();
        let transport = fraility_dsp::Transport::default();
        for (k, (l, r)) in l.chunks_mut(512).zip(r.chunks_mut(512)).enumerate() {
            if recatch && k == at(2.5) / 512 {
                p.params.wall.request_recatch();
            }
            p.run(l, r, None, &transport);
        }
        let tail = &l[at(8.0)..];
        10.0 * (tone(tail, 311.13) / tone(tail, 220.0)).log10()
    }

    /// The FX finds the new chord in its input.
    #[test]
    fn a_new_hit_moves_the_frozen_wall_only_with_follow_or_a_recatch() {
        let held = second_chord_in_the_wall(false, false);
        assert!(held < -15.0, "the wall should keep A: {held} dB");
        let followed = second_chord_in_the_wall(true, false);
        assert!(
            followed > 15.0,
            "Follow should move to E flat: {followed} dB"
        );
        let recaught = second_chord_in_the_wall(false, true);
        assert!(
            recaught > 15.0,
            "a re-catch should move to E flat: {recaught} dB"
        );
    }

    /// Text a user or a host may hand any param's parser: it is rejected or
    /// gives a normalized value, never NaN (which a saved project cannot hold).
    #[test]
    fn hostile_text_never_gives_a_non_finite_value() {
        let values = [
            "",
            " ",
            "-1",
            "-1000",
            "0",
            "nan",
            "NaN",
            "-nan",
            "inf",
            "-inf",
            "infinity",
            "1e39",
            "-1e39",
            "99999999999999999999",
            "x",
            ":",
            ",",
            "C",
            "C#",
            "é5",
            "µs",
            "5é",
        ];
        let units = [
            "", "%", " %", "ms", " ms", " s", " dB", " ct", " Hz", " kHz", ", 0",
        ];
        let params = FrailityFxParams::default();
        for (id, ptr, _) in params.param_map() {
            for value in values {
                for unit in units {
                    let text = format!("{value}{unit}");
                    // SAFETY: the pointers come from `params`, which is alive.
                    let n = unsafe { ptr.string_to_normalized_value(&text) };
                    if let Some(n) = n {
                        assert!((0.0..=1.0).contains(&n), "{id}: {text:?} gives {n}");
                    }
                }
            }
        }
    }
}
