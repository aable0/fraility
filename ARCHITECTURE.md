# Architecture

A map of the code. Rules and recipes are in `AGENTS.md`.

## Signal chain

Both plugins run the same fixed chain, `fraility_dsp::WallEngine`:

```
Source -> Dirt 1 -> Lush Reverb -> Texture -> Sculpt EQ -> Dirt 2 -> Chop Sequencer -> Mix Pocket
```

- Source is the synth (MIDI to two oscillator and noise buses) or the FX input (Input Gain into Dirt 1).
- The engine sanitizes its input first (NaN and infinity become silence, then a clamp to +-64).
- The Drop tap enters at the Chop Sequencer: the synth passes Dry Synth or Raw Noise, the FX passes `None` and the engine uses a copy of its input.
- The synth's Sub skips every wall stage and joins just before the limiter, at the sequencer's step level.
- The FX's sidechain opens the Mix Pocket's centre. The synth has no sidechain (see known limits).
- Mix Pocket ends with an always-on stereo-linked lookahead limiter at -0.3 dBFS.

## Crates and modules

`fraility_dsp`: the sound engine. No dependencies, host-agnostic.
- `engine.rs`: `WallEngine`, `BlockInputs`, `EngineReport`; wiring, latency alignment, master mix.
- `params.rs`: plain parameter structs (`EngineParams` and one struct per stage), enums, the packed `Step`, the 0.1.0 factory patterns (`LEGACY_PATTERNS`).
- `dirt.rs`: Dirt 1 and Dirt 2: five analog circuits (4x oversampled, loudness-matched), three crush modes, Mix, Stereo Offset.
- `oversample.rs`: 4x linear-phase half-band oversampler, constant latency `LATENCY` (19 samples).
- `reverb.rs`: Lush Reverb: 8-line FDN, Sway, rooms below Size 0.4, Shimmer, Freeze, Play Over, Follow (its tests are in `reverb/follow_tests.rs`).
- `follow.rs`: chord cues for Follow: `CueGate` (note-ons, strums merged) and `OnsetDetector` (attacks in audio, on the whole signal and on the highs).
- `texture/`: Texture stage. `mod.rs` wiring and drift, `grain.rs` grain cloud, `tape.rs` wow, Age and Blur, `beds.rs` noise beds, `tests.rs`.
- `sculpt.rs`: Sculpt EQ (low cut, mid boost, high cut).
- `chop.rs`: Chop Sequencer: sample-exact host-synced clock, gain followers, the ring player (Stutter, Reverse, Tape Stop, Smear).
- `pocket.rs`: Mix Pocket (scoop, width), the sidechain pocket and the safety limiter.
- `synth.rs`: `SynthSource`: 16 voices, unison, cross-mod, noise, ADSR, Sub, MIDI handling.
- `presets.rs`: the 10 sequencer pattern presets and the default patterns of a new instance.
- `feed.rs`: lock-free audio to GUI feed (scope columns, playhead, limiter gain reduction, peaks).
- `biquad.rs`, `util.rs`: filters, smoothers, NaN and denormal guards, `DelayLine`.
- `test_util.rs`: helpers for unit tests only.

`fraility_common`: nih-plug glue shared by both plugins.
- `lib.rs`: `PROCESS_STATUS` (KeepAlive, so tails and the clock run on silent input) and the sidechain port helpers.
- `wall.rs`: `WallParams`: every wall host param, the `ids` module, `engine_params()` (host values to `EngineParams`) and `targets()` (engine values to normalized host values, used by presets and Mutate).
- `patterns.rs`: `PatternBank`: 4 patterns x 16 steps, one `AtomicU32` per step.
- `ab.rs`: A/B compare: `Snapshot`, `AbStore`, `SNAPSHOT_VERSION`.
- `migrate.rs`: loading projects saved by older versions: `LEGACY_PARAMS`, `APPENDED_ENUMS`.
- `mutate.rs`: Mutate as a pure function of state, options and seed.
- `audible.rs`: which params can be heard right now (dims controls, steers Mutate).
- `history.rs`: 16-level undo for Mutate, pattern loads and preset loads, per A/B slot, not saved. It restores Follow only for the user's own presets, and undoing a factory preset load leaves Melt too.
- `presets.rs`: the 18 factory presets (`FACTORY`), `load_preset` (which leaves `PLAYING_PARAMS`, Follow and Melt, as they are), `render`.
- `user_presets.rs`: the user's own presets, one JSON file each (`Library`); older snapshots are converted through `migrate` on load. GUI thread only.
- `formatters.rs`: value and string formatters. Every float param parses typed text through one of these, which refuse NaN and infinity.
- `gui/`: the shared egui editor. `editor.rs` layout and stage panels, `chop.rs` sequencer strip, `widgets.rs` knobs and switches, `scope.rs`, `curves.rs` EQ and decay displays, `scale.rs` window scale and fit, `status.rs` Freeze state, `preset_menu.rs` factory presets and the user's own, `store.rs` `GuiParamStore`, `nudge.rs` marking the project changed, `theme.rs`, `texture.rs` panel grain, `testing.rs` headless test harness.
- `examples/render_presets.rs`: renders every factory preset to `target/demos/presets/`.

`fraility_synth` and `fraility_fx`: the plugins. `lib.rs` holds the params struct, `filter_state`, `initialize`, `process`, `CLAP_ID` and `VST3_CLASS_ID`; `editor.rs` draws the Source panel; `main.rs` is the dev-only standalone.

`xtask`: the nih-plug bundler (`cargo xtask bundle`). `bundler.toml` sets the DAW names.

Large files (1,500 lines or more): `fraility_dsp/src/synth.rs`, `reverb.rs`, `engine.rs`, `fraility_common/src/gui/editor.rs`, and `chop.rs` close behind. Splitting one is welcome only as its own change, when a feature needs that file.

## Audio thread and GUI

- Once per block, `process()` reads every param with `.value()` into a stack-only `EngineParams` (`WallParams::engine_params()`), reads the host transport, and calls `WallEngine::process_block_with(left, right, &BlockInputs, &EngineParams, &Transport)`. `BlockInputs` carries the drop tap, held notes (Tuned bed), the Sub bus, the sidechain, the chord cues (`CueSource`) and the re-catch request.
- The params use no nih-plug smoothing. Each stage smooths its own controls.
- The GUI changes params through nih-plug's `ParamSetter` (host gestures). A/B, Mutate, Undo and presets write through `GuiParamStore`.
- Patterns are not params: the GUI writes `PatternBank` atomics, the audio thread does 64 relaxed loads per block.
- Back to the GUI: `FeedWriter::push` (atomics only) and `EngineStatus` (one atomic store for Freeze armed or frozen), both only while the editor is open.
- The audio path takes no locks, so it never waits on the GUI. Locks exist off the audio path: the A/B store's `RwLock` (its sections only clone or swap, because the pinned VST3 wrapper may restore state on the audio thread) and a `Mutex` in `gui/scale.rs`.
- All buffers are allocated in `WallEngine::initialize` and `SynthSource::initialize`, from the host's sample rate and max block size. nih-plug's `assert_process_allocs` feature is on, so debug builds catch an allocation inside `process()`.

## State and migration

Persisted with the project:
- every host param, by ID (enum params by their variant `#[id]` string)
- `steps`: the pattern bank, one packed `u32` per step (`Step::pack`: mode bits 0-3, level, division, ratchet, chance)
- `ab`: the A/B slots; each `Snapshot` has a `version`, params by ID as normalized values, and `steps`
- `editor-state`: the egui window size, reset to the base size on every open
- `ui-scale`: the window scale, 75 to 200 %, applied when the editor reopens

The user's own presets live outside the project, one `*.fraility.json` file each, shared by both plugins: `$XDG_DATA_HOME/fraility/presets` or `~/.local/share/fraility/presets` on Linux, `%APPDATA%\Fraility\Presets` on Windows. A file is `{"format":1,"plugin":"synth"|"fx","name":...,"snapshot":...}`, where the snapshot is the A/B `Snapshot` and migrates the same way. Files are untrusted: over 256 KiB, damaged or newer ones are left out and never written over, and values are clamped.

- The editor reads the folder when the preset menu opens and writes it on a click, never per frame and never on the audio thread. `EditorState::with_preset_dir` injects the folder; a default `EditorState` has none, so tests cannot reach the user's.
- A save is `Snapshot::capture` of the live state. It is refused while something the last preset load wrote has not reached its param (a bypassed plugin may not apply writes): until the param moves or two audio blocks have run. A load writes the params the plugin's presets can set (the wall, and the synth source in the synth), Follow and Melt included, and the patterns; the FX's Input Gain, Dry/Wet and Sidechain stay. A preset from the other plugin sets the shared wall params only, so an FX preset leaves the synth source alone whatever migration added to it.

Loading an old project (`Plugin::filter_state` calls `migrate::migrate_state`):
- nih-plug restores only the params a state contains. Every `LEGACY_PARAMS` row the state lacks gets its legacy value, the one that reproduces the old sound (new features load switched off).
- A 0.1.0 `patterns` field (2 bits per step) becomes `steps`. A state with neither loads the 0.1.0 factory patterns.
- A/B snapshots older than `SNAPSHOT_VERSION` (now 4) get the legacy rows (normalized) and re-normalized enum values for `APPENDED_ENUMS`, then are marked current. Snapshots at the current version are left alone.
- Applying a snapshot skips IDs it does not contain, so such a param keeps its live value.

## Latency

- Total = Dirt 1 + Dirt 2 oversampler latency (`wall_latency`, 2 x 19 samples, constant) + the limiter lookahead (1.5 ms). 110 samples at 48 kHz, pinned by an engine test.
- The plugins report it with `set_latency_samples(engine.latency_samples())` in `initialize`.
- The dry copy, drop tap, Sub and sidechain are delayed by `wall_latency` so they line up with the wall.
- `chop.set_latency_offset(wall_latency)` keeps steps on the host's beat. `chop.set_input_lead(dirt2.latency())` aligns the Ring tail gate, which acts at the reverb input, Dirt 2's latency ahead of the sequencer.
- Texture, Sculpt EQ and the reverb add no latency.

## Freeze and Play Over

- Freeze ramps the tank's feedback to exactly 1 and mutes its input; the frozen loop is lossless. A host `reset()` keeps a fully frozen tank.
- Freeze on over silence or an inaudible tail is armed: the reverb runs until the tank is audible for a moment, then locks. The editor shows FREEZE, ARMED or FROZEN from `EngineReport`.
- Play Over sends new input to a second, live tank while frozen. It sleeps when unused.
- Follow (params `rv_follow` and `rv_melt`) changes the frozen chord at a cue. The synth passes note offsets (a `CueGate` it advances between note events); the FX leaves the default, hits the engine finds in its input after Input Gain (`OnsetDetector`, which runs only while Follow is on or a re-catch is pending).
- The two tanks have roles, `held` (the reverb and the wall) and spare (asleep, Play Over's layer, or a chord change). At a cue the spare one is cleared and captures the input. It locks 1.5 s after the cue, or once at least 150 ms have passed and the input has fallen by 30 dB. The first chord of an armed Freeze locks by the same rule while Follow is on.
- The melt keeps the wall's power: the new chord fades in over the Melt time and the old one leaves only as fast as the new one replaces its power. A make-up gain (at most 9 dB either way) matches the new chord to a reference loudness (`Reference`): that of the chord Freeze locked onto, or, when Freeze was pressed over a tail, that of the tail or the first new chord, whichever is louder. The first change fixes it until Freeze goes off, so the wall does not creep, and a chord out of the gain's reach sits lower or higher without moving it. One exception: a chord more than 12 dB above the reference shows that the reference was noise or a faint tail, not playing. It keeps its own loudness and becomes the reference. This is decided once, at its lock; until then it is turned down by up to 9 dB, and it comes up over the rest of the Melt time, at least 100 ms per dB. When both are done the roles swap and the old tank is cleared: one tank runs between changes.
- A cue during a change ends it in 60 ms, then starts the next capture. A capture that was never audible, or is more than 20 dB below the reference, is dropped and the old chord stays. Freeze off keeps the newest audible chord as the live reverb, and the make-up gain returns to 1. A host `reset()` keeps the newest locked tank.
- While Follow is on, Play Over has no effect. A layer still ringing at a cue fades out in 60 ms before its tank is reused.
- A re-catch (`BlockInputs::recatch`) is Follow for one cue, whatever its loudness. `load_preset` asks for one when the preset has Freeze on (`WallParams::request_recatch`, a one-shot atomic that `process()` takes for one block). Freeze off clears it, and so does an armed Freeze locking. It survives a host reset. The user's own presets ask the same way (`presets::set_recatch`).
- While Freeze and Follow are both on, the synth caps releases at 150 ms (`SynthParams::release_cap_ms`), so an old chord does not bleed into the next capture.

## Tests

`.github/workflows/ci.yml` runs formatting, clippy and all tests on Linux for every pull request and every push to `master`, plus a compile check on Windows.

- Unit tests sit in each module (`#[cfg(test)]`), plus `fraility_dsp/src/texture/tests.rs`. They pin DSP behaviour: bit-exact bypasses, latency alignment, reset equals fresh, no runaway feedback.
- `fraility_dsp/tests/no_alloc.rs` (no libtest harness): the engine, the synth's real-time methods and `FeedWriter::push` make zero heap allocations.
- `fraility_common/tests/presets.rs`: every factory preset rendered through a fresh synth: no NaN, no clipping, no silence, loudness within 1.75 dB of the median, every pair distinct, Freeze presets lock the first chord.
- Param-ID stability: `wall.rs` `param_ids_are_stable` (the exact wall set), the synth's `param_ids_are_unique_and_stable` and the FX's `defaults_and_ids` (plugin IDs present, no duplicates), and `targets_cover_every_param_and_match_the_defaults`.
- Migration: `migrate.rs` tests (a 0.1.0 state, version 1 and 2 snapshots, new state untouched) and `old_state_migrates_through_filter_state` in each plugin. `STATE_010` in `migrate.rs` and the saved-state fixtures under `tests/fixtures/` pin that saved projects keep loading.
- Saved projects: `tests/saved_state.rs` in each plugin loads `tests/fixtures/state-0.2.0.json` through the plugin's own state filter and compares every parameter, step and A/B slot with `expected-0.2.0.json`; a param added since must load at its `LEGACY_PARAMS` value. The checker is shared in `fraility_common/tests/support/saved_state.rs`. The fixtures were generated from the 0.2.0 code; they are never edited, and each release adds a new pair.
- Editor: `fraility_common/tests/editor.rs` and `editor_fits_every_scale_and_reaches_every_param` in each plugin: every scale and forced window size fits, every param is on screen with a tooltip, controls, A/B, Mutate, Undo and preset menus work, and saving, loading and deleting the user's own presets (in temp folders).
- `fraility_dsp/examples/render_demos.rs` and `fraility_common/examples/render_presets.rs` write WAVs for listening; render_demos also checks for silence, clipping and clicks.

## Permanent IDs

Renaming any of these breaks saved projects, automation or presets.

Wall params (both plugins):
- Dirt 1 and 2: `d1_analog d1_drive d1_digital d1_crush d1_mix d1_offset`, `d2_analog d2_drive d2_digital d2_crush d2_mix d2_offset`
- Reverb: `rv_size rv_mix rv_tone rv_sway rv_freeze rv_shimmer rv_play_over rv_follow rv_melt`
- Texture: `tx_grain tx_gsize tx_gdens tx_gpitch tx_grev tx_gspread tx_wow tx_age tx_blur tx_noise tx_bed drift_amt drift_rate`
- Sculpt EQ: `eq_lo eq_mid eq_gain eq_hi`
- Chop: `ch_rate ch_slot ch_smooth ch_glide ch_depth ch_swing ch_tail drop_trim`
- Mix Pocket: `mp_active mp_scoop mp_width`

Synth only: `osc1_wave osc1_oct osc2_wave osc2_oct osc_mix osc_lvl uni_voices uni_detune xmod noise_lvl noise_mode env_a env_d env_s env_r drop_src sub_lvl`

FX only: `in_gain dry_wet sc_amount`

Persisted fields: `steps ab editor-state ui-scale`

User preset files: the suffix `.fraility.json` and the keys `format`, `plugin` (`synth` or `fx`), `name` and `snapshot`.

Plugin IDs: synth `CLAP_ID = "com.fraility.synth"`, `VST3_CLASS_ID = *b"FrailitySynthPlg"`; FX `CLAP_ID = "com.fraility.fx"`, `VST3_CLASS_ID = *b"FrailityFxPlugin"`.

Also permanent: enum variant `#[id]` strings and order, `StepMode` codes, the `Step::pack` bit layout.

## Known limits

- Pattern edits, A/B switches and copies and the window scale are not params, and nih-plug has no call to mark the project changed (a TODO in `params/persist.rs`). After such an edit the editor writes Dirt 2 Stereo Offset's own value back (`gui/nudge.rs`), which can record an automation point on that switch if automation recording is armed; with the track in latch or write mode the gesture may start writing automation for it. REAPER 7.86 on Linux (VST3 and CLAP) then marks the project changed, unless nothing saved differs. Other hosts are untested.
- Loading a Freeze preset over an already frozen tank keeps the old chord until the next chord is played: the re-catch needs a cue.
- Undo of a Freeze preset load does not cancel its re-catch: the next chord still replaces the wall.
- While the host applies no writes and runs no audio (a bypassed VST3, for example), saving a preset is refused after a preset load, also when that load was undone. It works again once audio runs.
- The preset menu reads at most 1000 files from the preset folder.
- The synth has no sidechain: nih-plug's VST3 `setBusArrangements` (pinned rev, `wrapper.rs` line 744) reads past the host's array for a plugin with an aux input and no main input. The FX keeps its 0.1 layout (no aux) as a second layout.
- `1 Bar` and `2 Bars` are 4 and 8 quarter notes (`ChopRate::steps_per_beat`), whatever the time signature.
- After a transport reset, the first Reverse or Smear step plays silence until the ring has audio.
- Follow captures at most 1.5 s of a chord. With a synth Attack above about 5 s and legato changes the wall does not follow: the capture ends while the new chord is still quiet.
- A frozen wall survives a transport restart, so with Follow on, a song played again starts on its last chord until the first chord melts in. The first pass of a fresh instance starts silent.
- Turning Freeze off and on sets a new reference loudness for Follow, so the wall can come back a few dB louder or quieter.
- Follow in tiny rooms (Size below about 0.2) with short stabs at Melt 0: the level jumps by up to 7 dB, because the room decays before the capture locks.
- Drift colours the wall after the reverb; it does not move the reverb's Tone.
- On macOS the window scale setting has no effect; the system scale is kept (`gui/scale.rs`).
- A new window scale applies only when the editor is reopened.
- nih-plug is pinned to one git revision in `Cargo.toml`; comments that cite its line numbers refer to that revision.
