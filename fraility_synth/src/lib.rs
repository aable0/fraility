//! Fraility Synth: MIDI -> polyphonic synth + noise (Stage 1A) -> Wall Engine.
//!
//! The synth renders its oscillator ("Dry Synth") and noise ("Raw Noise")
//! buses separately. Their sum feeds Dirt 1, and the Drop Source switch
//! chooses which bus `Drop` steps expose.

// Upstream `vst3_com::vtable` (expanded by `nih_export_vst3!`) trips this
// future-incompat lint on newer rustc; nothing in our code triggers it.
#![allow(semicolon_in_expressions_from_non_local_macros)]

use fraility_common::formatters as fmt;
use fraility_common::{gui, host_transport, FeedWriter, UiFeed, WallParams, PROCESS_STATUS};
use fraility_dsp::follow::{ChordCues, CueSource};
use fraility_dsp::synth::{
    DropSource, NoiseMode, OscParams, SynthParams, SynthSource, Waveform, ATTACK_RANGE_MS,
    DECAY_RANGE_MS, DETUNE_RANGE_CENTS, MAX_UNISON, OCTAVE_RANGE, RELEASE_RANGE_MS,
};
use fraility_dsp::{BlockInputs, HeldNotes, WallEngine};
use nih_plug::prelude::*;
use nih_plug_egui::{create_egui_editor, EguiState};
use std::sync::Arc;

mod editor;

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveChoice {
    #[id = "saw"]
    Saw,
    #[id = "square"]
    Square,
    #[id = "triangle"]
    Triangle,
    #[id = "sine"]
    Sine,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoiseChoice {
    #[id = "white"]
    #[name = "White Noise"]
    White,
    #[id = "crackle"]
    #[name = "Static Crackle"]
    StaticCrackle,
    #[id = "hiss"]
    #[name = "Harsh Hiss"]
    HarshHiss,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropChoice {
    #[id = "synth"]
    #[name = "Dry Synth"]
    DrySynth,
    #[id = "noise"]
    #[name = "Raw Noise"]
    RawNoise,
}

macro_rules! mirror {
    ($ours:ident <=> $dsp:ident { $($v:ident),+ $(,)? }) => {
        impl From<$ours> for $dsp {
            fn from(x: $ours) -> Self {
                match x { $($ours::$v => $dsp::$v),+ }
            }
        }
        impl From<$dsp> for $ours {
            fn from(x: $dsp) -> Self {
                match x { $($dsp::$v => $ours::$v),+ }
            }
        }
    };
}

mirror!(WaveChoice <=> Waveform { Saw, Square, Triangle, Sine });
mirror!(NoiseChoice <=> NoiseMode { White, StaticCrackle, HarshHiss });
mirror!(DropChoice <=> DropSource { DrySynth, RawNoise });

pub struct FrailitySynth {
    params: Arc<FrailitySynthParams>,
    source: SynthSource,
    engine: WallEngine,
    /// Scope, playhead and limiter feed for the editor.
    feed: FeedWriter,
    /// Freeze armed / frozen for the editor.
    status: Arc<gui::EngineStatus>,
    sample_rate: f32,
}

#[derive(Params)]
pub struct FrailitySynthParams {
    #[persist = "editor-state"]
    editor_state: Arc<EguiState>,
    /// Window scale, percent (75..200; applies when the editor reopens).
    #[persist = "ui-scale"]
    pub ui_scale: gui::UiScale,

    #[id = "osc1_wave"]
    pub osc1_wave: EnumParam<WaveChoice>,
    #[id = "osc1_oct"]
    pub osc1_octave: IntParam,
    #[id = "osc2_wave"]
    pub osc2_wave: EnumParam<WaveChoice>,
    #[id = "osc2_oct"]
    pub osc2_octave: IntParam,
    #[id = "osc_mix"]
    pub osc_mix: FloatParam,
    #[id = "osc_lvl"]
    pub osc_level: FloatParam,
    #[id = "uni_voices"]
    pub unison_voices: IntParam,
    #[id = "uni_detune"]
    pub unison_detune: FloatParam,
    #[id = "xmod"]
    pub cross_mod: FloatParam,
    #[id = "noise_lvl"]
    pub noise_level: FloatParam,
    #[id = "noise_mode"]
    pub noise_mode: EnumParam<NoiseChoice>,
    #[id = "env_a"]
    pub attack: FloatParam,
    #[id = "env_d"]
    pub decay: FloatParam,
    #[id = "env_s"]
    pub sustain: FloatParam,
    #[id = "env_r"]
    pub release: FloatParam,
    #[id = "drop_src"]
    pub drop_source: EnumParam<DropChoice>,
    /// Clean sine one octave below the lowest held note, past the wall.
    #[id = "sub_lvl"]
    pub sub_level: FloatParam,

    #[nested(group = "Wall")]
    pub wall: WallParams,
}

fn level(name: &str, default: f32) -> FloatParam {
    FloatParam::new(
        name,
        default,
        FloatRange::Skewed {
            min: 0.0,
            max: 1.0,
            factor: FloatRange::gain_skew_factor(-60.0, 0.0),
        },
    )
    .with_unit(" dB")
    .with_value_to_string(formatters::v2s_f32_gain_to_db(1))
    .with_string_to_value(formatters::s2v_f32_gain_to_db())
}

fn time(name: &str, default: f32, (min, max): (f32, f32)) -> FloatParam {
    FloatParam::new(
        name,
        default,
        FloatRange::Skewed {
            min,
            max,
            factor: FloatRange::skew_factor(-2.5),
        },
    )
    .with_value_to_string(fmt::v2s_ms_then_s())
    .with_string_to_value(fmt::s2v_ms_then_s())
}

fn percent(name: &str, default: f32) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min: 0.0, max: 1.0 })
        .with_unit("%")
        .with_value_to_string(formatters::v2s_f32_percentage(0))
        .with_string_to_value(formatters::s2v_f32_percentage())
}

fn octave(name: &str, default: i32) -> IntParam {
    let (min, max) = OCTAVE_RANGE;
    IntParam::new(name, default, IntRange::Linear { min, max })
        .with_value_to_string(Arc::new(|v| format!("{v:+}")))
}

impl Default for FrailitySynthParams {
    fn default() -> Self {
        let d = SynthParams::default();
        Self {
            editor_state: {
                let (w, h) = gui::window_size(gui::SYNTH_SOURCE_W);
                EguiState::from_size(w, h)
            },
            ui_scale: gui::UiScale::default(),
            osc1_wave: EnumParam::new("Osc 1 Wave", d.osc1.waveform.into()),
            osc1_octave: octave("Osc 1 Octave", d.osc1.octave),
            osc2_wave: EnumParam::new("Osc 2 Wave", d.osc2.waveform.into()),
            osc2_octave: octave("Osc 2 Octave", d.osc2.octave),
            osc_mix: percent("Osc Mix", d.osc_mix),
            osc_level: level("Osc Level", d.osc_level),
            unison_voices: IntParam::new(
                "Unison Voices",
                d.unison_voices as i32,
                IntRange::Linear {
                    min: 1,
                    max: MAX_UNISON as i32,
                },
            ),
            unison_detune: {
                let (min, max) = DETUNE_RANGE_CENTS;
                FloatParam::new(
                    "Unison Detune",
                    d.unison_detune_cents,
                    FloatRange::Skewed {
                        min,
                        max,
                        factor: FloatRange::skew_factor(-1.0),
                    },
                )
                .with_unit(" ct")
                .with_value_to_string(formatters::v2s_f32_rounded(1))
            },
            cross_mod: percent("Cross-Mod", d.cross_mod),
            noise_level: level("Noise Level", d.noise_level),
            noise_mode: EnumParam::new("Noise Mode", d.noise_mode.into()),
            attack: time("Attack", d.attack_ms, ATTACK_RANGE_MS),
            decay: time("Decay", d.decay_ms, DECAY_RANGE_MS),
            sustain: percent("Sustain", d.sustain),
            release: time("Release", d.release_ms, RELEASE_RANGE_MS),
            drop_source: EnumParam::new("Drop Source", DropChoice::DrySynth),
            sub_level: level("Sub Level", d.sub_level),
            wall: WallParams::default(),
        }
    }
}

impl FrailitySynthParams {
    /// Current synth source values (stack-only, real-time safe).
    pub fn synth_params(&self) -> SynthParams {
        SynthParams {
            osc1: OscParams {
                waveform: self.osc1_wave.value().into(),
                octave: self.osc1_octave.value(),
            },
            osc2: OscParams {
                waveform: self.osc2_wave.value().into(),
                octave: self.osc2_octave.value(),
            },
            osc_mix: self.osc_mix.value(),
            osc_level: self.osc_level.value(),
            unison_voices: self.unison_voices.value().max(1) as u32,
            unison_detune_cents: self.unison_detune.value(),
            cross_mod: self.cross_mod.value(),
            noise_level: self.noise_level.value(),
            noise_mode: self.noise_mode.value().into(),
            attack_ms: self.attack.value(),
            decay_ms: self.decay.value(),
            sustain: self.sustain.value(),
            release_cap_ms: None,
            release_ms: self.release.value(),
            sub_level: self.sub_level.value(),
        }
    }
    /// The normalized value of every synth param (not the wall) for a
    /// preset's synth source and Drop Source.
    pub fn synth_targets(&self, s: &SynthParams, drop: DropSource) -> Vec<(&'static str, f32)> {
        vec![
            (
                "osc1_wave",
                self.osc1_wave.preview_normalized(s.osc1.waveform.into()),
            ),
            (
                "osc1_oct",
                self.osc1_octave.preview_normalized(s.osc1.octave),
            ),
            (
                "osc2_wave",
                self.osc2_wave.preview_normalized(s.osc2.waveform.into()),
            ),
            (
                "osc2_oct",
                self.osc2_octave.preview_normalized(s.osc2.octave),
            ),
            ("osc_mix", self.osc_mix.preview_normalized(s.osc_mix)),
            ("osc_lvl", self.osc_level.preview_normalized(s.osc_level)),
            (
                "uni_voices",
                self.unison_voices
                    .preview_normalized(s.unison_voices as i32),
            ),
            (
                "uni_detune",
                self.unison_detune.preview_normalized(s.unison_detune_cents),
            ),
            ("xmod", self.cross_mod.preview_normalized(s.cross_mod)),
            (
                "noise_lvl",
                self.noise_level.preview_normalized(s.noise_level),
            ),
            (
                "noise_mode",
                self.noise_mode.preview_normalized(s.noise_mode.into()),
            ),
            ("env_a", self.attack.preview_normalized(s.attack_ms)),
            ("env_d", self.decay.preview_normalized(s.decay_ms)),
            ("env_s", self.sustain.preview_normalized(s.sustain)),
            ("env_r", self.release.preview_normalized(s.release_ms)),
            ("drop_src", self.drop_source.preview_normalized(drop.into())),
            ("sub_lvl", self.sub_level.preview_normalized(s.sub_level)),
        ]
    }
}

impl Default for FrailitySynth {
    fn default() -> Self {
        Self {
            params: Arc::new(FrailitySynthParams::default()),
            source: SynthSource::new(),
            engine: WallEngine::new(),
            feed: FeedWriter::new(UiFeed::new()),
            status: Arc::new(gui::EngineStatus::default()),
            sample_rate: SynthSource::DEFAULT_SAMPLE_RATE,
        }
    }
}

impl FrailitySynth {
    fn handle_event(&mut self, event: NoteEvent<()>) {
        match event {
            NoteEvent::NoteOn { note, velocity, .. } => self.source.note_on(note, velocity),
            NoteEvent::NoteOff { note, .. } => self.source.note_off(note),
            NoteEvent::Choke { note, .. } => self.source.choke(note),
            NoteEvent::MidiPitchBend { value, .. } => self.source.pitch_bend(value),
            NoteEvent::MidiCC { cc, value, .. } => match cc {
                1 => self.source.set_mod_wheel(value),
                64 => self.source.set_sustain(value >= 0.5),
                120 => self.source.all_sound_off(),
                123 => self.source.all_notes_off(),
                _ => {}
            },
            _ => {}
        }
    }
}

impl Plugin for FrailitySynth {
    const NAME: &'static str = "Fraility Synth";
    const VENDOR: &'static str = "Fraility";
    const URL: &'static str = "https://github.com/aable0/fraility";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    // Stereo out only. No sidechain: nih-plug's VST3 `setBusArrangements`
    // (pinned de42101, wrapper.rs line 744) reads past the host's input
    // array for a plugin with an aux input but no main input.
    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];

    // CCs: sustain (64), mod wheel (1), All Sound / Notes Off (120 / 123),
    // and pitch bend.
    const MIDI_INPUT: MidiConfig = MidiConfig::MidiCCs;
    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn filter_state(state: &mut PluginState) {
        fraility_common::migrate::migrate_state(state, &FrailitySynthParams::default());
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        let params = self.params.clone();
        let feed = self.feed.feed().clone();
        let status = self.status.clone();
        let inner = create_egui_editor(
            self.params.editor_state.clone(),
            gui::EditorState::default(),
            gui::build,
            move |ctx, setter, state| editor::draw(ctx, setter, state, &params, &feed, &status),
        )?;
        Some(Box::new(gui::ScaledEditor::new(
            inner,
            self.params.editor_state.clone(),
            self.params.ui_scale.clone(),
            gui::window_size(gui::SYNTH_SOURCE_W),
        )))
    }

    fn initialize(
        &mut self,
        _audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        context: &mut impl InitContext<Self>,
    ) -> bool {
        let max_block = buffer_config.max_buffer_size as usize;
        self.sample_rate = buffer_config.sample_rate;
        self.source.initialize(buffer_config.sample_rate, max_block);
        self.engine.initialize(buffer_config.sample_rate, max_block);
        self.feed.initialize(buffer_config.sample_rate);
        context.set_latency_samples(self.engine.latency_samples());
        true
    }

    fn reset(&mut self) {
        self.source.reset();
        self.engine.reset();
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let transport = host_transport(context.transport());
        let engine_params = self.params.wall.engine_params();
        let drop_source: DropSource = self.params.drop_source.value().into();
        let synth_params = self.params.synth_params();
        self.source.set_params(&synth_params);
        let editor_open = self.params.editor_state.is_open();

        let num_samples = buffer.samples();
        let section_len = self.source.max_block().max(1);
        let mut next_event = context.next_event();
        let channels = buffer.as_slice();
        let [left, right, ..] = channels else {
            while context.next_event().is_some() {}
            return PROCESS_STATUS;
        };

        // Sections fit the preallocated buses; inside each, rendering is
        // split at note-event timings so notes start sample-accurately.
        let mut start = 0;
        while start < num_samples {
            let end = (start + section_len).min(num_samples);
            let mut pos = start;
            while pos < end {
                while let Some(event) = next_event {
                    if event.timing() as usize > pos {
                        break;
                    }
                    self.handle_event(event);
                    next_event = context.next_event();
                }
                let sub_end = next_event.map_or(end, |e| (e.timing() as usize).clamp(pos + 1, end));
                self.source.render(pos - start, sub_end - start);
                pos = sub_end;
            }

            let (Some(l), Some(r)) = (left.get_mut(start..end), right.get_mut(start..end)) else {
                break;
            };
            self.source.mix_into(l, r);
            let inputs = BlockInputs {
                drop_tap: Some(self.source.drop_tap(drop_source, end - start)),
                // The Tuned noise bed rings at the sounding notes.
                notes: HeldNotes::from_notes(
                    self.source.sounding_notes(),
                    synth_params.osc1.octave,
                ),
                // The sub skips the wall and follows the step level.
                sub: Some(self.source.sub_bus(end - start)),
                sidechain: None,
                // Not wired yet; never the onset detector of the FX.
                cues: CueSource::Notes(ChordCues::NONE),
                recatch: false,
            };
            // The mod wheel adds Grain and Blur (nothing at rest).
            let mut params = engine_params;
            params.texture = params.texture.with_mod_wheel(self.source.mod_wheel());
            let report = self.engine.process_block_with(
                l,
                r,
                &inputs,
                &params,
                &transport.advanced_by(start, self.sample_rate),
            );
            if editor_open {
                self.feed.push(l, r, &report);
                self.status.publish(&report);
            }
            start = end;
        }
        // Events timed past the end of the buffer (should not happen).
        while let Some(event) = next_event {
            self.handle_event(event);
            next_event = context.next_event();
        }
        PROCESS_STATUS
    }
}

impl ClapPlugin for FrailitySynth {
    const CLAP_ID: &'static str = "com.fraility.synth";
    const CLAP_DESCRIPTION: Option<&'static str> =
        Some("Shoegaze wall-of-sound chord synth with dirt, reverb and chop sequencer");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::Instrument,
        ClapFeature::Synthesizer,
        ClapFeature::Stereo,
    ];
}

impl Vst3Plugin for FrailitySynth {
    const VST3_CLASS_ID: [u8; 16] = *b"FrailitySynthPlg";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[
        Vst3SubCategory::Instrument,
        Vst3SubCategory::Synth,
        Vst3SubCategory::Stereo,
    ];
}

nih_export_clap!(FrailitySynth);
nih_export_vst3!(FrailitySynth);

#[cfg(test)]
mod tests {
    use super::*;

    /// Output only, as in 0.1: no sidechain (see `AUDIO_IO_LAYOUTS`).
    #[test]
    fn single_output_only_layout() {
        let [layout] = FrailitySynth::AUDIO_IO_LAYOUTS else {
            panic!("one layout expected");
        };
        assert_eq!(layout.main_input_channels, None);
        assert_eq!(layout.main_output_channels, NonZeroU32::new(2));
        assert!(layout.aux_input_ports.is_empty() && layout.aux_output_ports.is_empty());
    }

    #[test]
    fn defaults_map_to_the_source_and_engine_defaults() {
        let p = FrailitySynthParams::default();
        assert_eq!(p.synth_params(), SynthParams::default());
        let mut engine = fraility_dsp::EngineParams::default();
        engine.pocket.sidechain = 0.0;
        assert_eq!(p.wall.engine_params(), engine);
        assert_eq!(
            DropSource::from(p.drop_source.value()),
            DropSource::DrySynth
        );
    }

    #[test]
    fn param_ids_are_unique_and_stable() {
        let p = FrailitySynthParams::default();
        let ids: Vec<String> = p.param_map().into_iter().map(|(id, _, _)| id).collect();
        for id in [
            "osc1_wave",
            "osc1_oct",
            "osc2_wave",
            "osc2_oct",
            "osc_mix",
            "osc_lvl",
            "uni_voices",
            "uni_detune",
            "xmod",
            "noise_lvl",
            "noise_mode",
            "env_a",
            "env_d",
            "env_s",
            "env_r",
            "drop_src",
            "sub_lvl",
            "d1_drive",
            "ch_slot",
        ] {
            assert!(ids.iter().any(|i| i == id), "{id}");
        }
        assert!(
            !ids.iter().any(|i| i == "sc_amount"),
            "the sidechain is FX-only"
        );
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ids.len(), "duplicate param ids");
    }

    /// Every synth param has a preset target, and the default synth maps to
    /// each param's default; with the wall's targets that covers every param.
    #[test]
    fn synth_and_wall_targets_cover_every_param() {
        let p = FrailitySynthParams::default();
        let mut targets = p.synth_targets(&SynthParams::default(), DropSource::DrySynth);
        targets.extend(p.wall.targets(&p.wall.engine_params()));
        let map: std::collections::BTreeMap<String, ParamPtr> = p
            .param_map()
            .into_iter()
            .map(|(id, ptr, _)| (id, ptr))
            .collect();
        assert_eq!(targets.len(), map.len());
        for (id, v) in targets {
            let default = unsafe { map[id].default_normalized_value() };
            assert!((v - default).abs() < 1e-5, "{id}: {v} vs {default}");
        }
    }

    #[test]
    fn drop_choice_selects_the_matching_bus() {
        assert_eq!(DropSource::from(DropChoice::DrySynth), DropSource::DrySynth);
        assert_eq!(DropSource::from(DropChoice::RawNoise), DropSource::RawNoise);
        let p = FrailitySynthParams::default();
        assert_eq!(p.attack.normalized_value_to_string(0.0, true), "0.5 ms");
        assert_eq!(p.release.normalized_value_to_string(1.0, true), "20.00 s");
        assert_eq!(p.osc2_octave.normalized_value_to_string(0.25, true), "-1");
    }

    #[test]
    fn editor_fits_every_scale_and_reaches_every_param() {
        use fraility_common::gui::scale::{scaled_size, SCALES};
        use fraility_common::gui::testing::{
            assert_every_param_reached, Harness, RecordingContext,
        };
        use fraility_common::gui::widgets::record_reach;
        let params = FrailitySynthParams::default();
        let size = gui::window_size(gui::SYNTH_SOURCE_W);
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

        let saved = FrailitySynthParams::default();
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

        let loaded = FrailitySynthParams::default();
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
        <FrailitySynth as Plugin>::filter_state(&mut state);
        let p = |id: &str| format!("{:?}", state.params[id]);
        assert_eq!(p("ch_glide"), "F32(0.0)");
        assert_eq!(p("ch_depth"), "F32(1.0)");
        assert_eq!(p("ch_tail"), r#"String("cut")"#);
        assert!(state.fields.contains_key("steps") && !state.fields.contains_key("patterns"));
        assert_eq!(p("tx_grain"), "F32(0.0)");
        assert_eq!(p("tx_bed"), r#"String("vinyl")"#);
        assert_eq!(p("sub_lvl"), "F32(0.0)");
        assert!(!state.params.contains_key("sc_amount"));
        assert!(state.fields["ab"].contains("\"version\":3"));
    }
}
