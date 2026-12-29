# Fraility

Two free plugins for walls of sound, drones and glitchy backgrounds.

I make background textures for songs: washed-out chords, drones that keep moving, noise that sits behind everything else. I wanted all of that in one plugin, so I made this.

- **Fraility Synth** is an instrument. Play a chord and it turns into a wall.
- **Fraility FX** is the same engine as an effect. Put it on a guitar, a vocal, a piano, anything.

VST3 and CLAP, for Windows and Linux.

![Fraility Synth](assets/screenshot.png)

## Download and install

Get the zip for your system from the [latest release](https://github.com/aable0/fraility/releases/latest) and unzip it.

On Windows, copy the two `.vst3` folders into `C:\Program Files\Common Files\VST3\`. If your DAW uses CLAP, the `.clap` files go into `C:\Program Files\Common Files\CLAP\`.

On Linux, copy the `.vst3` folders into `~/.vst3/` and the `.clap` files into `~/.clap/`.

Then rescan plugins in your DAW. You only need one format, so pick VST3 if you're not sure.

## Start here

1. Load Fraility Synth and pick the **Porch Light** preset.
2. Hold a chord for a couple of seconds. Freeze catches it and it keeps moving on its own.
3. Play something over it.
4. Turn up Grain, or draw step levels in the sequencer, and hear how the movement changes.

## What's inside

The sound runs through eight stages, left to right in the window.

| Stage | What it does |
| --- | --- |
| Source | The synth has two oscillators with unison, cross-mod, noise and a clean sub. The FX has input gain and dry/wet. |
| Dirt 1 | Overdrive, Shoegaze Fuzz, Amp Sag, Wavefold or Octave Fuzz, plus clipping, bitcrush or sample-rate reduction. |
| Lush Reverb | From a small room to a 60 second hall, with shimmer. Freeze holds a chord forever, Play Over lets you play on top of it, and Follow melts it into the next chord you play. |
| Texture | Grain cloud, tape wobble and age, blur, slow drift, and noise beds (vinyl, rain, radio, air, tuned). |
| Sculpt EQ | Shapes what goes into the second dirt. |
| Dirt 2 | The same circuits again, after the reverb. This is where the wall gets heavy. |
| Chop Sequencer | 16 steps that can cut, stutter, swell, reverse, tape-stop or smear. With Glide and the slow rates it turns into gentle motion. |
| Mix Pocket | Clears room in the middle for your other tracks, sets the width, and limits the output so it can't clip. |

There are 18 presets (drones, walls and glitches) and an A/B switch. Mutate changes the sound by a little or a lot, depending on Amount. You can lock the sections you want to keep, and Undo takes you back. You can also save your own presets from the preset menu. They are kept in `~/.local/share/fraility/presets` on Linux and `%APPDATA%\Fraility\Presets` on Windows.

## Good to know

- Drag or scroll a knob to turn it, and hold Shift for small steps. Double-click resets it. Right-click lets you type a value.
- The window has five sizes, from 75 to 200 %. A new size shows up after you close and reopen the window.
- If a chord is already frozen and you load a preset that uses Freeze, the next chord you play replaces it.
- Sidechain is only on the FX. It opens the Mix Pocket when the other track plays.
- The `1 Bar` and `2 Bars` step rates are 4 and 8 quarter notes long, in any time signature.
- The plugins add about 2 ms of latency. Your DAW compensates for it.

## Build it yourself

You need [Rust](https://rustup.rs). On Linux you also need the X11 and OpenGL development packages.

```sh
cargo xtask bundle -p fraility_synth -p fraility_fx --release
```

The plugins land in `target/bundled/`. Run the tests with `cargo test --workspace`.

You can hear every preset without a DAW:

```sh
cargo run --release -p fraility_common --example render_presets
```

That writes one WAV per preset into `target/demos/presets/`.

The code is split into `fraility_dsp` (the sound engine, no dependencies), `fraility_common` (parameters, presets and the interface), and the two plugins. To build the Windows version from Linux, read the comment at the top of `.cargo/config.toml`. If you want to change the code, start with `ARCHITECTURE.md` for how it fits together and `AGENTS.md` for the rules and recipes.

## Credits and licence

I designed Fraility and did the listening. Most of the code was written with Claude.

It is built on [NIH-plug](https://github.com/robbert-vdh/nih-plug) and released under the [GPL-3.0-or-later](LICENSE) licence. The download includes the licences of the libraries it uses.

VST is a registered trademark of Steinberg Media Technologies GmbH.
