# Progress

## Done — Phase 1: workspace setup
- Cargo workspace: `fraility_dsp` (placeholder `WallEngine`, passthrough + 4 unit tests), `fraility_synth` ("Fraility Synth", MIDI in → silence → engine), `fraility_fx` ("Fraility FX", stereo passthrough via engine), `xtask` (nih_plug_xtask).
- nih-plug pinned to git rev `de421011f41a6d10fc8c7a6084e4f4dee0143683` (rustc 1.100.1 OK).
- Placeholder egui windows (960×540, `#7C848E` canvas).
- Native Linux VST3 + CLAP bundles build and export `GetPluginFactory` / `clap_entry`.
- Windows (`x86_64-pc-windows-msvc`) cross-compile works: lld-link + xwin libs, static CRT. The DLLs export `GetPluginFactory` / `clap_entry` and import only Windows system DLLs (no VC++ redistributable needed).

## Commands
```sh
cargo check --workspace
cargo test --workspace
cargo xtask bundle -p fraility_synth -p fraility_fx --release                                    # -> target/bundled/
CARGO_TARGET_DIR=target/windows cargo xtask bundle -p fraility_synth -p fraility_fx --release --target x86_64-pc-windows-msvc  # -> target/windows/bundled/
```
Note: bundling several packages needs `-p` before each one.

## Windows toolchain: READY
- Rust via `rustup` (stable 1.100.1) with the `x86_64-pc-windows-msvc` target; this replaced Arch's `rust` package.
- `xwin` 0.10.0 in `~/.cargo/bin`; CRT/SDK splatted to `~/.xwin` (machine-specific paths in `.cargo/config.toml`).
- Download cache at `~/.xwin-cache` (~1.1 GB) is safe to delete.
- If the toolchain needs reinstalling: `sudo pacman -S --needed rustup && rustup default stable && rustup target add x86_64-pc-windows-msvc && cargo install --locked xwin && xwin --accept-license splat --output ~/.xwin`

## Next — Phase 2
Implement and unit-test the DSP stages in `fraility_dsp`: Dirt (analog/digital), Lush Reverb (Sway, Freeze), Sculpt EQ, Chop Sequencer (stutter ring buffer, drop routing), Mix Pocket + limiter.
