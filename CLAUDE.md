# Project Rules: fraility 

Read `@SPEC.md` for the full DSP architecture, parameter list, and UI specification. It is a local working file (git-ignored).

## Workspace Layout
- `fraility_dsp`: Shared DSP core, the 7 stages after the source (Dirt 1, Lush Reverb, Texture, Sculpt EQ, Dirt 2, Chop Sequencer, Mix Pocket), plus the synth source (`synth` module). Dependency-free and host-agnostic.
- `fraility_common`: nih-plug glue shared by both plugins: `WallParams` (Wall Engine host params, persisted pattern bank and A/B slots), A/B compare, Mutate, GUI param store.
- `fraility_synth` (DAW name "Fraility Synth"): Instrument plugin (`nih-plug` + `egui`) feeding polyphonic synth + noise into `fraility_dsp`.
- `fraility_fx` (DAW name "Fraility FX"): Audio effect twin feeding stereo input into `fraility_dsp`.
- `xtask`: `nih_plug_xtask` bundler for VST3 and CLAP builds.

## Build & Verification Commands
- Run DSP unit tests: `cargo test --workspace`
- Build native Linux VST3/CLAP for REAPER: `cargo xtask bundle -p fraility_synth -p fraility_fx --release`
- Cross-compile Windows 64-bit VST3 for Ableton: `CARGO_TARGET_DIR=target/windows cargo xtask bundle -p fraility_synth -p fraility_fx --release --target x86_64-pc-windows-msvc` (output: `target/windows/bundled/`; needs the xwin library paths in `~/.cargo/config.toml`, see `.cargo/config.toml`)
- Always run `cargo check --workspace` and `cargo test --workspace` after modifying DSP or parameter code before finishing a task.

## Real-Time Audio Safety (Strict)
- Zero heap allocations (`Vec::push`, `String`, `Box::new`), no blocking locks (`Mutex`), and no `unwrap()`/`panic!()` inside `process()` or any per-sample/per-block DSP method.
- Pre-allocate all delay lines, reverb tanks, and Chop Sequencer stutter ring buffers in `initialize()` using the host's max buffer size and sample rate.
- Guard all feedback loops (Lush Reverb, Amp Sag, cross-mod) against NaNs, infinities, and denormal floats.
- Smooth all continuous parameters to prevent zipper noise, except where the Chop Sequencer's `Click / Smooth` parameter intentionally approaches `0%`.

## Workflow Conventions
- Build incrementally phase-by-phase rather than generating the entire codebase in one pass.
- Keep both plugins compiling from the shared `fraility_dsp` crate; never duplicate DSP logic between `fraility_synth` and `fraility_fx`.

## Git & Docs
- Keep a short `PROGRESS.md` listing what's done, exact build/bundle commands, and what's next. It is a local working file (git-ignored), like `docs/`.
- Make a short git commit (e.g. `phase 1: workspace setup`) after each working milestone once `cargo test` passes.
- Ignore `/target` and never commit broken builds.
