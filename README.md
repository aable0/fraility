# Fraility

Two audio plugins for walls of sound, drones and glitches, written in Rust. They are made to sit behind a song as a moving background: washed-out shoegaze chords, frozen drones and broken rhythmic cuts. The look and sound are inspired by Jane Remover's *Frailty* and by underscores.

- **Fraility Synth** is an instrument: play chords and they become a wall.
- **Fraility FX** is the same engine as an effect, for guitars, vocals, pianos or anything else.

Both come as VST3 and CLAP, for Linux and 64-bit Windows.

> **Status:** version 0.2.0. Everything is built and tested automatically, but this version has not been used in a DAW yet.

## Signal path

Source → Dirt 1 → Lush Reverb → Texture → Sculpt EQ → Dirt 2 → Chop Sequencer → Mix Pocket

| Stage | What it does |
| --- | --- |
| **Source** | Synth: two oscillators with unison, cross-mod, noise and a clean sub. FX: input gain and dry/wet. |
| **Dirt 1 and 2** | Overdrive, Shoegaze Fuzz, Amp Sag, Wavefold or Octave Fuzz, plus digital clipping, bitcrush or sample-rate reduction. |
| **Lush Reverb** | From small rooms to a 60-second hall, with shimmer. Freeze holds a chord forever, and Play Over lets you play on top of it. |
| **Texture** | Grain cloud, tape wobble and age, blur, slow drift, and noise beds: vinyl, rain, radio, air and tuned. |
| **Sculpt EQ** | Shapes what hits the second distortion. |
| **Chop Sequencer** | 16 steps that can cut, stutter, swell, reverse, tape-stop or smear. Glide and slow rates turn it from a gate into gentle motion. |
| **Mix Pocket** | Clears space in the center for other instruments, sets the width, and limits the output to -0.3 dBFS. The FX can open the pocket from a sidechain. |

There are also 18 factory presets (Drones, Walls and Glitches), A/B compare, and a Mutate button with amount, section locks and undo.

## Quick start

1. Load **Fraility Synth** and pick the **Porch Light** preset.
2. Hold a chord for a couple of seconds. Freeze catches it and it keeps moving on its own.
3. Play something over it.
4. Turn up **Grain**, or draw step levels in the sequencer, to change how it moves.

Knobs: drag or scroll (hold Shift for fine control), double-click to reset, right-click to type a value.

## Build

You need a stable [Rust toolchain](https://rustup.rs).

```sh
# Linux: output in target/bundled/
cargo xtask bundle -p fraility_synth -p fraility_fx --release
```

On Linux, copy the `.vst3` bundles to `~/.vst3/` and the `.clap` files to `~/.clap/`, then rescan plugins in your DAW.

To build the Windows version from Linux you also need `lld-link`, the `x86_64-pc-windows-msvc` Rust target and the Microsoft libraries from [xwin](https://github.com/Jake-Shadle/xwin). The library paths in `.cargo/config.toml` are specific to one machine, so change them to yours.

```sh
# Windows: output in target/windows/bundled/
CARGO_TARGET_DIR=target/windows cargo xtask bundle -p fraility_synth -p fraility_fx --release --target x86_64-pc-windows-msvc
```

Copy the Windows `.vst3` bundles to `C:\Program Files\Common Files\VST3\`.

## Listen without a DAW

```sh
cargo run --release -p fraility_common --example render_presets   # every preset, in target/demos/presets/
cargo run --release -p fraility_dsp --example render_demos        # feature demos, in target/demos/
```

## Development

| Folder | Contents |
| --- | --- |
| `fraility_dsp` | The sound engine and synth, with no dependencies |
| `fraility_common` | Parameters, presets, Mutate and the interface, shared by both plugins |
| `fraility_synth`, `fraility_fx` | The two plugins |
| `xtask` | The bundler |

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

[SPEC.md](SPEC.md) describes the design, and [PROGRESS.md](PROGRESS.md) lists the current state and known limits.

## License

GPL-3.0-or-later. Built with [NIH-plug](https://github.com/robbert-vdh/nih-plug).
