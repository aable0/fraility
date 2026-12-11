# Project Rules: fraility 

Read `@SPEC.md` for the full DSP architecture, parameter list, and Frailty-inspired UI specification.

## Workspace Layout
- `wall_dsp`: Shared 6-stage DSP core (Dirt 1, Lush Reverb, Sculpt EQ, Dirt 2, Chop Sequencer, Mix Pocket).
- `wall_synth`: Instrument plugin (`nih-plug` + `egui`) feeding polyphonic synth + noise into `wall_dsp`.
- `wall_fx`: Audio effect twin feeding stereo input into `wall_dsp`.
- `xtask`: `nih_plug_xtask` bundler for VST3 and CLAP builds.

## Build & Verification Commands
- Run DSP unit tests: `cargo test --workspace`
- Build native Linux VST3/CLAP for REAPER: `cargo xtask bundle wall_synth wall_fx --release`
- Cross-compile Windows 64-bit VST3 for Ableton: `cargo xtask bundle wall_synth wall_fx --release --target x86_64-pc-windows-msvc`
- Always run `cargo check --workspace` and `cargo test --workspace` after modifying DSP or parameter code before finishing a task.

## Real-Time Audio Safety (Strict)
- Zero heap allocations (`Vec::push`, `String`, `Box::new`), no blocking locks (`Mutex`), and no `unwrap()`/`panic!()` inside `process()` or any per-sample/per-block DSP method.
- Pre-allocate all delay lines, reverb tanks, and Chop Sequencer stutter ring buffers in `initialize()` using the host's max buffer size and sample rate.
- Guard all feedback loops (Lush Reverb, Amp Sag, cross-mod) against NaNs, infinities, and denormal floats.
- Smooth all continuous parameters to prevent zipper noise, except where the Chop Sequencer's `Click / Smooth` parameter intentionally approaches `0%`.

## Workflow Conventions
- Build incrementally phase-by-phase rather than generating the entire codebase in one pass.
- Keep both plugins compiling from the shared `wall_dsp` crate; never duplicate DSP logic between `wall_synth` and `wall_fx`.
