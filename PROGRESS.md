# Progress

## Done — Phase 1: workspace setup
- Cargo workspace: `fraility_dsp`, `fraility_synth` ("Fraility Synth"), `fraility_fx` ("Fraility FX"), `xtask` (nih_plug_xtask).
- nih-plug pinned to git rev `de421011f41a6d10fc8c7a6084e4f4dee0143683` (rustc 1.100.1 OK).
- Placeholder egui windows (960×540, `#7C848E` canvas).
- Native Linux VST3 + CLAP bundles and Windows (`x86_64-pc-windows-msvc`) cross-compile both work (lld-link + xwin, static CRT, no VC++ redistributable needed).

## Done — Phase 2: shared DSP core (`fraility_dsp`, no dependencies)
- `WallEngine::process_block(left, right, drop_tap, &EngineParams, &Transport) -> EngineReport` runs Dirt 1 → Lush Reverb → Sculpt EQ → Dirt 2 → Chop Sequencer → Mix Pocket.
  - `drop_tap: None` makes the engine use a copy of its input (FX "Dry Input"). The synth will pass its Dry Synth / Raw Noise buffers.
  - `EngineParams::default()` gives musical defaults. `EngineParams::neutral()` makes every stage transparent. `master_mix` is the FX Stage 1B dry/wet, applied before the limiter.
  - `EngineReport` carries the step, step mode, limiter gain reduction and output peaks, for the UI.
- Modules:
  - `dirt` (shared by both slots; 3 analog + 3 digital modes, Stereo Offset)
  - `reverb` (8-line Hadamard FDN, Sway, lossless Freeze)
  - `sculpt` (RBJ HPF / peak / LPF)
  - `chop` (sample-exact clock, stutter ring, drop routing)
  - `pocket` (M/S scoop + width, lookahead limiter)
  - `util` / `biquad` / `params`
- Design decisions:
  - **Mix Pocket bypass** skips only scoop and width. The −0.3 dBFS limiter always runs.
  - **Limiter latency** is a 1.5 ms lookahead, reported via `latency_samples()`. Both plugins pass it to the host in `initialize`.
  - **Stopped transport:** the Chop clock free-runs at the host tempo (120 BPM if unknown) and re-locks to the song position on play.
  - **Engine input** is sanitized: NaN/inf become 0, then a hard clamp to ±64.
  - **Allocation:** everything is allocated in `initialize()`. Blocks larger than `max_block` are split internally.
- 49 unit tests, plus a harness-free `tests/no_alloc.rs` that uses a counting global allocator to prove `process_block` makes 0 heap allocations. Covered:
  - NaN-free output under extreme input
  - Freeze retention and input muting
  - Dead Silence / Drop routing
  - the −0.3 dBFS ceiling, plus a check that the lookahead never needs the hard clamp
  - block-size independence
  - filter responses
- Plugins call the new API with `EngineParams::default()` and the host transport. Real parameter wiring is Phase 3.
- Performance: about 2% of one core for stereo at 48 kHz (release build).

## Done — Phase 3: synth source, FX input, params, persistent state
- **Synth source** (`fraility_dsp::synth`, host-agnostic):
  - 16 fixed voices. A note goes to a free voice, else steals the oldest releasing voice, else the oldest voice. A stolen voice fades out over 3 ms before the new note starts; same-note retrigger reuses its voice.
  - Osc 1/2: Saw/Square (polyBLEP), Triangle, Sine; octave −2..+2; equal-power Osc Mix; Osc Level.
  - Unison 1–7 sub-oscillators with 0–50 ct detune, spread across the stereo field.
  - Cross-Mod: Osc 1 phase-modulates Osc 2 (up to 8 rad, sanitized).
  - Per-voice stereo noise under the ADSR: White, Static Crackle, Harsh Hiss.
  - Renders separate osc ("Dry Synth") and noise ("Raw Noise") buses; `drop_tap(DropSource)` picks the Drop tap.
  - Worst case (16 voices × 7 unison × 2 osc, cross-mod, noise) is about 9.5% of one core at 48 kHz.
- **Engine:** new `EngineParams.input_gain_db` (±24 dB, smoothed), applied after the dry capture. Dry/wet and the FX Drop tap stay clean at unity. `Transport::advanced_by` lets the synth split a host block without upsetting the Chop clock.
- **`fraility_common`** (new crate, nih-plug glue shared by both plugins):
  - `WallParams`: every Wall Engine param, the persisted pattern bank (`"patterns"`) and A/B slots (`"ab"`). Defaults equal `EngineParams::default()`. No nih-plug smoothing, because every stage smooths internally.
  - `PatternBank`: 4 × `AtomicU32` (2 bits per step), lock-free for the audio thread. Factory patterns: A full wall, B off-beat gate, C stutter fill, D drop alternation.
  - `AbStore`: the live state is the active slot. Switch captures and applies; Copy A→B / B→A applies live when the destination is active. Snapshots are keyed by param ID (normalized values) and include all 4 patterns.
  - `mutate`: pure and seeded. Per Dirt slot: analog mode flip p=0.35, digital p=0.25, drive ±0.05..0.2 within 0..0.9. Mid freq moves ±1 octave max. 2–4 steps of the active pattern flip to Stutter/Drop/Silence, with at most 8 Dead Silence steps.
  - `gui`: `GuiParamStore` (host-visible begin/set/end gestures) and a temporary Phase 3 strip in both editors: A|B, A→B, B→A, MUTATE, pattern A–D, 16 clickable steps.
- **Both plugins return `ProcessStatus::KeepAlive`** (VST3 infinite tail / CLAP continue), so hosts never suspend them and cut a tail or frozen wall.
- **Synth `process()`** walks the block in sections of at most `max_block` samples and splits each section at note-event timings.
- **FX `process()`** maps `in_gain` to `input_gain_db` and `dry_wet` to `master_mix`.
- **Tests:** 94 in total plus `no_alloc`, which now also churns synth notes (stealing, pending notes, releases) at 0 heap events. Covered: voice allocation and stealing (click test, victim ending mid-fade, soft retrigger without a level step), bus isolation, drop-tap routing through the engine for both Drop Sources, input-gain dry/drop cleanliness, pattern pack/persist, A/B switching/copy/serde/old snapshots, Mutate bounds over 30k seeds, param ID stability and defaults, and plugin-level save/restore of `patterns` + `ab`.

### Parameter IDs (permanent: renaming breaks saved projects)
- Wall (both): `d1_/d2_` + `analog drive digital crush mix offset`; `rv_size rv_mix rv_tone rv_sway rv_freeze`; `eq_lo eq_mid eq_gain eq_hi`; `ch_rate ch_slot ch_smooth`; `mp_active mp_scoop mp_width`.
- Synth: `osc1_wave osc1_oct osc2_wave osc2_oct osc_mix osc_lvl uni_voices uni_detune xmod noise_lvl noise_mode env_a env_d env_s env_r drop_src`.
- FX: `in_gain dry_wet`.
- Persisted fields: `patterns`, `ab`, `editor-state`.

### Known limitations
- Pattern step edits and A/B slot changes are not parameters, so they don't mark the host project dirty (nih-plug TODO in `persist.rs`). Touch any knob before saving if only steps changed.
- The plugins haven't been auditioned in a host yet. Tests cover the DSP and state logic, and the bundles build, but nothing has run in REAPER or Ableton.

## Commands
```sh
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
cargo xtask bundle -p fraility_synth -p fraility_fx --release                                    # -> target/bundled/
CARGO_TARGET_DIR=target/windows cargo xtask bundle -p fraility_synth -p fraility_fx --release --target x86_64-pc-windows-msvc  # -> target/windows/bundled/
```
Note: bundling several packages needs `-p` before each one.

## Windows toolchain: READY
- Rust via `rustup` (stable 1.100.1) with the `x86_64-pc-windows-msvc` target. This replaced Arch's `rust` package.
- `xwin` 0.10.0 is in `~/.cargo/bin`. The CRT/SDK is splatted to `~/.xwin` (the paths in `.cargo/config.toml` are machine-specific).
- The download cache at `~/.xwin-cache` (~1.1 GB) is safe to delete.
- To reinstall the toolchain: `sudo pacman -S --needed rustup && rustup default stable && rustup target add x86_64-pc-windows-msvc && cargo install --locked xwin && xwin --accept-license splat --output ~/.xwin`

## Next — Phase 4: Frailty UI
- Replace the Phase 3 strip with the full single-screen egui layout from SPEC §5:
  - custom rotary knobs, the 7-stage grid, the A/B top bar and Mutate
  - the 16-step Chop strip with a live playhead (needs the `EngineReport` sent to the GUI, lock-free)
  - the reactive RGB-dither scope and chroma-noise grain
- Audition in REAPER and tune the first-pass voicings: drive ranges, reverb wet level and tank headroom at max size, stutter slice, the 1 kHz scoop, and synth gain staging (`VOICE_GAIN` / `NOISE_GAIN`).
- Optional: sustain pedal (CC64, needs `MidiConfig::MidiCCs`), and a host-dirty nudge for pattern edits.
