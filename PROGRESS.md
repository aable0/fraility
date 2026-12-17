# Progress

Two plugins, **Fraility Synth** (instrument) and **Fraility FX** (effect), share one 8-stage Wall Engine. Phases 1–5 are built. The plugins have not yet been auditioned in a host. The detailed history of each phase is in `git log`, and the design for Phase 5 is in `docs/superpowers/specs/2026-12-17-texture-motion-design.md`.

## What exists

### DSP (`fraility_dsp`, no dependencies)
- **Signal chain:** Dirt 1 → Lush Reverb → Texture → Sculpt EQ → Dirt 2 → Chop Sequencer → Mix Pocket (always-on −0.3 dBFS limiter with a 1.5 ms lookahead, reported as latency).
- **Dirt:** five analog circuits (Overdrive, Shoegaze Fuzz, Amp Sag, Wavefold, Octave Fuzz; the last two 4x oversampled), three digital modes (Hard Clip, Bitcrush, SRR) and Stereo Offset.
- **Reverb:** 8-line FDN; Size below 0.4 gives real rooms. Sway, Shimmer (octave-up bloom), lossless Freeze (armed over silence) and Play Over (a second live tank while frozen).
- **Texture:** grain cloud (size, density, pitch, reverse, spread), tape (Wow, Age), Blur, Drift and noise beds (Vinyl, Rain, Radio, Air, Tuned). Zero latency, deterministic.
- **Chop Sequencer:** 4 patterns of 16 packed steps.
  - Each step has a mode (Full Wall, Dead Silence, Stutter, Drop, Swell, Reverse, Tape Stop, Smear), a level, a stutter division, a ratchet and a chance.
  - Global controls: Rate from 1/32 to 2 bars, Swing, Glide, Depth, Tail Cut or Ring (gates the reverb input), Drop Source and Drop Trim.
  - 10 pattern presets.
- **Synth source:** 16 voices, 2 oscillators with unison, cross-mod, noise, ADSR, a Sub that skips the wall, and MIDI (bend, mod wheel, sustain).
- **FX:** input gain, dry/wet and a sidechain that opens the pocket.
- **Real-time safety:** all buffers are allocated in `initialize()`. `tests/no_alloc.rs` proves zero heap events in the engine, the synth and the UI feed.

### Plugin glue (`fraility_common`)
- **`WallParams`:** every wall param, the persisted step bank (`steps`), A/B slots (`ab`) and migration of 0.1 projects (`migrate`).
- **`mutate`:**
  - **Amount** (0–100 %) and per-section locks.
  - What it touches: all five circuits, crush modes, reverb, textures, EQ and 2–4 steps.
  - Repeated presses settle around 4 events, because steps can return to Full Wall.
  - It skips changes that cannot be heard (`audible`).
- **`history`:** 16 levels of undo over params and all four patterns, for Mutate, factory presets and pattern presets. Undo is per A/B slot and leaves the FX's Input Gain, Dry/Wet and Sidechain alone.
- **`presets`:** 18 factory presets (below), with `load_preset`. FX presets set wall params and patterns; synth presets also set synth params.
- **`gui`:** the shared editor (below).

### Editor
- **Layout:**
  - Top bar: presets menu, A|B, Copy, Undo, Mutate + Amount + locks (D1 RV TX EQ D2 CH), window size, scope.
  - Stages: `01` source · `02` Dirt 1 · `03` Lush Reverb (decay plot; FREEZE / ARMED / FROZEN; Play Over) · `04` Texture · `05` Sculpt EQ (response curve) · `06` Dirt 2 · `08` Mix Pocket (+ sidechain on the FX).
  - `07` Chop strip: pattern A–D and a preset menu, Rate, Tail, Drop Source; Smooth, Glide, Depth, Swing, Trim; brush picker, mode cells, level bars, step numbers and a step editor (Level, Chance, Ratchet, Slices).
- **Size:** base synth 1428×646, FX 1272×646 points. The scale is 75/100/125/150/200 %, persisted as `ui-scale`, and applies when the editor is reopened (the top bar says so).
  - `ScaledEditor` reports the scaled size to the host and gives egui the matching scale factor.
  - Every open resets `editor-state` to the base size, so an old 1158×452 state cannot reopen clipped.
  - If the egui window gets another size, `scale::fit` shrinks or centres the content; pointer input follows the transform (tested at 900×500).
- **Knobs:** drag (Shift fine), wheel (Shift fine), double-click or Ctrl-click reset, right-click to type a value (Enter / Esc).
- **Dimming:** controls that do nothing in the current state are dimmed but still work (`audible`).
- **Legibility:**
  - Every text colour pair is tested at 4.5:1 or better; captions are 10 px or more.
  - The grain is visible at default drive (alpha 0.22 + 0.3 × drive).
- **Screenshots:** `target/scratch/fraility_synth.png` and `target/scratch/fraility_fx.png` (100 %, standalone). They predate the wider gap between the step mode row and the level bars, which has not been seen on screen yet.

### Factory presets (render: `target/demos/presets/`)
- **Drones:** Porch Light, Low Tide, Glitter Under Glass, Tape Memory, Fog Choir, Shimmer Rise.
- **Walls:** Shoegaze Wall, Octave Sky, Wavefold Static, Sag Bloom, Sun Bleached, Rain Wall.
- **Glitches:** Broken Tape, Glitch Fill, Stutter Gate, Drop Swap, Smear Drift, Ratchet Room.
- **Test:** every preset renders with no silence, no clipping and no NaN. Held RMS stays within ±1.75 dB of the median. Every pair is distinct. Freeze presets hold a tail from a fresh load.

### Parameter IDs (permanent: renaming breaks saved projects)
- **Wall (both plugins):**
  - Dirt: `d1_` / `d2_` + `analog drive digital crush mix offset`.
  - Reverb: `rv_size rv_mix rv_tone rv_sway rv_freeze rv_shimmer rv_play_over`.
  - Texture: `tx_grain tx_gsize tx_gdens tx_gpitch tx_grev tx_gspread tx_wow tx_age tx_blur tx_noise tx_bed drift_amt drift_rate`.
  - Sculpt EQ: `eq_lo eq_mid eq_gain eq_hi`.
  - Chop: `ch_rate ch_slot ch_smooth ch_glide ch_depth ch_swing ch_tail drop_trim`.
  - Mix Pocket: `mp_active mp_scoop mp_width`.
- **Synth:** `osc1_wave osc1_oct osc2_wave osc2_oct osc_mix osc_lvl uni_voices uni_detune xmod noise_lvl noise_mode env_a env_d env_s env_r drop_src sub_lvl`.
- **FX:** `in_gain dry_wet sc_amount`.
- **Persisted fields:** `steps`, `ab`, `editor-state`, `ui-scale`.
- **Extending:**
  - New params need a `LEGACY_PARAMS` row.
  - Appended enum variants need an `APPENDED_ENUMS` row and a bump of `ab::SNAPSHOT_VERSION`.
  - Latency added between the Reverb and Chop stages goes into `wall_latency` and `chop.set_input_lead`.

## Commands
```sh
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
cargo run --release -p fraility_dsp --example render_demos              # -> target/demos/*.wav
cargo run --release -p fraility_common --example render_presets         # -> target/demos/presets/*.wav
cargo run -p fraility_synth --features standalone -- --backend dummy    # dev-only editor preview (also fraility_fx)
cargo xtask bundle -p fraility_synth -p fraility_fx --release           # -> target/bundled/
CARGO_TARGET_DIR=target/windows cargo xtask bundle -p fraility_synth -p fraility_fx --release --target x86_64-pc-windows-msvc  # -> target/windows/bundled/
```
- Bundling several packages needs `-p` before each one.
- `fraility_dsp` builds at opt-level 3 in dev and test (debug assertions stay on).
- **Windows toolchain:**
  - Installed: rustup stable with the `x86_64-pc-windows-msvc` target, and `xwin` 0.10.0.
  - The CRT/SDK is splatted to `~/.xwin`; the paths in `.cargo/config.toml` are machine-specific.
  - To reinstall: `sudo pacman -S --needed rustup && rustup default stable && rustup target add x86_64-pc-windows-msvc && cargo install --locked xwin && xwin --accept-license splat --output ~/.xwin`.

## Known limitations
- **Not yet in a host:** nothing has run in REAPER or Ableton. The editor has only been seen in the standalone (XWayland).
- **Standalone window size:** in the standalone, the nih-plug wrapper does not resize the embedded editor when a tiling window manager resizes the outer window, so the content is clipped rather than fitted. `fit` only acts when the egui window itself gets a different size. On small screens, pick 75 %.
- **Scale on macOS:** on macOS the scale stays at 100 %, because the host owns the backing scale.
- **Host dirty flag:** pattern edits and A/B switches are not params, so they do not mark the host project dirty (a nih-plug TODO). Touch any knob before saving.
- **Stale reads while not processing (VST3):** nih-plug applies GUI param writes only when the host passes them back in `process`. If a host stops calling `process` but keeps the plugin active (the wrapper's REAPER-bypass FIXME), Mutate, Undo and A/B see stale param values (patterns apply at once). At normal click rates in a processing host this does not arise.
- **Freeze presets:** loading a Freeze preset over an already-frozen tank (or over a still-ringing tail) keeps the old chord. To capture a new one, turn Freeze off, play the chord, and turn Freeze on. Turning Freeze on while the old tail still rings locks that tail. A fix needs a GUI-to-audio re-arm request and a short fade-out of the tank before it re-arms. A plain clear would click, and the request can arrive before the Freeze param does.
- **nih-plug VST3 `setBusArrangements`** (pinned de42101, `wrapper.rs` line 744): `aux_input_start_idx` is inverted. This is why the synth has no sidechain.
  - On the FX, the aux channel count is never checked.
  - The upstream fix is `{ 1 } else { 0 }`.
- **Chop:**
  - `1 Bar` / `2 Bars` rates assume 4/4.
  - After a transport reset, the first Reverse or Smear step plays silence until the ring has audio.
- **Texture:** sparse grains are up to 8.7 dB quieter in RMS. Drift colours the wall after the reverb rather than moving the reverb's Tone.

## Next: host audition
- Load the native bundles in REAPER and the Windows VST3 in Ableton (or Wine), then check:
  - each window scale and the host's DPI handling
  - the playhead with transport running
  - A/B, Mutate and presets with host undo
  - automation of `ch_slot`
  - the FX sidechain
  - keyboard focus for typed knob entry (some hosts take the keys)
- Voice the presets and defaults on real material: drive ranges, reverb headroom at max size, scope fracture thresholds, and synth gain staging.
- Optional: a host-dirty nudge for pattern edits.
