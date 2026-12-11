# Progress

## Done — Phase 1: workspace setup
- Cargo workspace: `fraility_dsp` (placeholder `WallEngine`, passthrough + 4 unit tests), `fraility_synth` ("Fraility Synth", MIDI in → silence → engine), `fraility_fx` ("Fraility FX", stereo passthrough via engine), `xtask` (nih_plug_xtask).
- nih-plug pinned to git rev `de421011f41a6d10fc8c7a6084e4f4dee0143683` (rustc 1.100.1 OK).
- Placeholder egui windows (960×540, `#7C848E` canvas).
- Native Linux VST3 + CLAP bundles build and export `GetPluginFactory` / `clap_entry`.
- `.cargo/config.toml` has the Windows (`x86_64-pc-windows-msvc`) target block (lld-link + xwin libs, static CRT).

## Commands
```sh
cargo check --workspace
cargo test --workspace
cargo xtask bundle -p fraility_synth -p fraility_fx --release                                    # -> target/bundled/
cargo xtask bundle -p fraility_synth -p fraility_fx --release --target x86_64-pc-windows-msvc    # Windows
```
Note: bundling several packages needs `-p` before each one.

## Windows toolchain: PENDING
This machine uses Arch's system `rust` (no rustup, so it can't add the msvc std). To install it (replaces the `rust` package with `rustup`; `--accept-license` accepts Microsoft's CRT/SDK terms):
```sh
sudo pacman -S --needed rustup && rustup default stable && rustup target add x86_64-pc-windows-msvc && cargo install --locked xwin && xwin --accept-license splat --output ~/.xwin
```
After that, check that `~/.xwin/{crt/lib/x86_64,sdk/lib/um/x86_64,sdk/lib/ucrt/x86_64}` exist (they're referenced in `.cargo/config.toml`), then run the Windows bundle command.

## Next — Phase 2
Implement and unit-test the DSP stages in `fraility_dsp`: Dirt (analog/digital), Lush Reverb (Sway, Freeze), Sculpt EQ, Chop Sequencer (stutter ring buffer, drop routing), Mix Pocket + limiter.
