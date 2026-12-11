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

## Next — Phase 3
- `fraility_synth`:
  - polyphonic voice allocator, Osc 1/2 (waveforms, octave, mix), unison detune, cross-mod FM, noise generator (3 modes), ADSR
  - render the Dry Synth / Raw Noise taps for `drop_tap`, with a Drop Source switch
- `fraility_fx`: Input Gain (−24..+24 dB) and Dry/Wet mapped to `master_mix`.
- nih-plug params for every `EngineParams` field, with state serialization: A/B slots and the 4 sequencer patterns as persisted state.
- Check the host-facing `ProcessStatus`. Both plugins return `Normal`, so a host may suspend FX on silent input and cut the reverb tail or frozen wall. Look at `Tail`/`KeepAlive` in the pinned nih-plug.
- Audition in REAPER and tune the first-pass voicings: drive ranges, reverb wet level and tank headroom at max size, stutter slice (1/4 step) and the 1 kHz scoop.
