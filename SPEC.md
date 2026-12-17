# Project Specification: Dual Wall-of-Sound VST3/CLAP Plugins

## 1. Overview & Artistic Vision
Build a pair of custom audio plugins—an **Instrument (Synth)** and an **Audio Effect Twin (FX)**—designed specifically as a background "canvas" generator for an album. The sonic aesthetic blends massive, washed-out shoegaze chord walls (Jane Remover) with harsh, grid-locked rhythmic stutters, dead-silence cuts, and sudden single-element dropouts (underscores).

- **Role in Mix:** Designed to sit behind clean pianos, guitars, vocals, or rhythms without overwhelming the center channel, while remaining capable of extreme sonic destruction.
- **Architecture:** A single Rust Cargo workspace containing one shared DSP core crate (`fraility_dsp`) and two plugin targets compiled from the same engine:
  1. `fraility_synth`, DAW name "Fraility Synth" (Instrument: MIDI input -> Synth Source -> 7-Stage Wall Engine)
  2. `fraility_fx`, DAW name "Fraility FX" (Audio Effect Twin: Stereo Audio Input -> Input/Dry-Wet Stage -> 7-Stage Wall Engine)

---

## 2. Tech Stack & Cross-Platform Build Pipeline
- **Language & Framework:** Rust using `nih-plug` (supporting both VST3 and CLAP formats) and `nih_plug_egui` for procedural GPU-accelerated UI rendering.
- **Development Environment:** Linux (primary coding & native REAPER testing).
- **Target Production Environment:** Windows 64-bit (`x86_64-pc-windows-msvc`) for Ableton Live (also testable on Linux via Wine).
- **Cross-Compilation Setup:** Configure `.cargo/config.toml` to support cross-compiling Windows `.vst3` bundles directly from Linux via `xwin` (Microsoft CRT/SDK headers) and `lld` linker so `cargo xtask bundle --release --target x86_64-pc-windows-msvc` builds Windows binaries seamlessly alongside native Linux builds.

---

## 3. Signal Flow & DSP Specification

The plugins share a fixed, left-to-right 8-stage signal path with no modular re-routing:
`[Stage 1: Source / Input] -> [Stage 2: Dirt 1] -> [Stage 3: Lush Reverb] -> [Stage 4: Texture] -> [Stage 5: Sculpt EQ] -> [Stage 6: Dirt 2] -> [Stage 7: Chop Sequencer] -> [Stage 8: Mix Pocket]`

### Stage 1A: Synth Source (`fraility_synth` only)
Polyphonic chord-focused synthesizer + noise generator:
- **Oscillators 1 & 2:** Classic waveforms (`Saw`, `Square`, `Triangle`, `Sine`), Octave switch (`-2` to `+2`), and Mix balance.
- **Unison Detune:** Thickens chords into a wide stereo wash before hitting Dirt 1.
- **Cross-Mod (FM):** Frequency/phase modulation between Osc 1 and Osc 2 to push clean chords into metallic, broken chaos.
- **Noise Generator:** Independent level control + mode selector (`White Noise`, `Static Crackle`, `Harsh Hiss`) so pure noise textures can be generated with oscillators turned down.
- **Amp Envelope:** Standard `Attack`, `Decay`, `Sustain`, `Release` (supporting instant hits and slow swells).
- **Sub:** `0%`–`100%` clean sine one octave below the lowest held note. It glides when that note changes, skips every wall stage, follows the Chop Sequencer's step level, and enters before the limiter.
- **MIDI:**
  - CC64 sustain pedal
  - pitch bend `±2` semitones
  - mod wheel adds Texture Grain and Blur
  - CC120 / CC123 (All Sound / Notes Off)
- *Internal Tap:* Outputs both the combined pre-dirt signal and isolated `Dry Synth` and `Raw Noise` taps to Stage 7 for Drop steps. It also tells the engine which notes are sounding (for the Tuned noise bed).

### Stage 1B: Audio Input (`fraility_fx` only)
- **Input Gain:** `-24 dB` to `+24 dB` drive into Dirt 1.
- **Dry/Wet Blend:** Master wet/dry mix control.
- *Internal Tap:* Passes the clean `Dry Input` signal directly to Stage 7 for Drop steps.

### Stage 2 & Stage 6: Dirt 1 & Dirt 2 (Identical Controls)
Both distortion slots share the exact same control set, allowing analog-into-digital or digital-into-analog chains:
- **Analog Drive:** `0%` to `100%` drive knob + 5-way circuit switch:
  1. `Overdrive` (warm, mid-focused tube/tape saturation)
  2. `Shoegaze Fuzz` (thick, dense, high-gain wall fuzz)
  3. `Amp Sag` (starved, spongy, blown-out speaker collapse)
  4. `Wavefold` (sine folding, glassy upper harmonics)
  5. `Octave Fuzz` (rectified octave-up fuzz)
- **Digital Crush:** `0%` to `100%` intensity knob + 3-way algorithm switch:
  1. `Hard Clip` (razor-sharp digital ceiling clipping)
  2. `Bitcrush` (bit-depth reduction from 16-bit down to 2-bit)
  3. `Sample-Rate Reduction` (aliased downsampling)
- *(Note: Analog and Digital engines can be used independently by turning the other to 0%, or blended simultaneously within the same slot.)*
- **Dry/Wet Mix:** `0%` to `100%` stage blend.
- **Stereo Offset:** Toggle switch introducing subtle asymmetrical L/R drive curves and micro-timing offset for wide stereo bloom.

### Stage 3: Lush Reverb
Massive, dense algorithmic hall designed to smear chords and noise into a continuous sky:
- **Size / Decay:** Very short room up to near-infinite decay. Below `0.4` the tank itself shrinks into a real room (sweeps glide, click-free).
- **Dry/Wet Mix:** `0%` to `100%`.
- **Tone / Damping:** Dark, velvety low-pass damping vs. bright, metallic shimmer.
- **Sway / Drift:** `0%` to `100%` internal tank pitch modulation (chorus-like tape/shoegaze warble).
- **Freeze:** Automatable toggle button that locks the current reverb buffer infinitely and mutes new input into the tank, allowing downstream stages (Texture, Sculpt EQ, Dirt 2, Chop Sequencer) to sculpt the frozen wall.
- **Shimmer:** `0%`–`100%` octave-up feedback bloom (bounded; Freeze holds it).
- **Play Over:** while frozen, new input rings in a second live reverb layer over the frozen one (it costs CPU only while in use).

### Stage 4: Texture
Turns the wall (often a frozen chord) into many kinds of texture. Zero latency; every amount at `0%` is an exact bypass. The level stays within about 3 dB as amounts rise, so a texture changes character and not loudness.
- **Grain:** `0%`–`100%` cloud mix. Grains read a ring of the reverb output. **Size** `20 ms`–`800 ms`, **Density** (sparse fragments to dense fog), **Pitch Scatter** (octaves and fifths up to `50%`, then free up to ±12 semitones), **Reverse** probability (reversed grains swell up and stop), **Spread** (stereo).
- **Wow / Flutter:** tape pitch wobble, up to about ±35 cents of wow plus flutter.
- **Tape Age:** saturation, bandwidth loss (down to about 2.4 kHz) and dropouts.
- **Blur:** modulated diffusion into a short, wide haze (no long tail, unlike more reverb).
- **Noise Bed:** level and type: `Vinyl`, `Rain`, `Radio`, `Air`, `Tuned` (rings at the held notes on the synth, follows the input's spectrum on the FX). Beds follow the playing level and are silent in silence.
- **Drift:** amount and speed (about 50 s to 2 s per movement): slow seeded motion of the wall's colour (tilt and a wandering peak) and of the textures.

### Stage 5: Sculpt EQ
Pre-Dirt-2 frequency shaper to decide which frequencies bully the second distortion stage:
- **Low-Cut (HPF):** `20 Hz` to `500 Hz` (prevents low-end reverb mud from choking Dirt 2).
- **Sweepable Mid Boost:** Frequency (`250 Hz` to `5 kHz`) + Boost Gain (`0 dB` to `+18 dB`) to make Dirt 2 scream or resonate.
- **High-Cut (LPF):** `1.5 kHz` to `20 kHz` (tames harsh digital fizz).

### Stage 7: Chop Sequencer
BPM-synced motion and glitch engine sitting at the end of the wet chain:
- **Grid & Rate:** 16-step sequencer synced to DAW host transport. Rates `2 bars`, `1 bar`, `1/2`, `1/4`, `1/8`, `1/16`, `1/32` per step. **Swing** `0%`–`75%` delays every odd step by that fraction of a step.
- **Pattern Slots:** 4 slots (`A`, `B`, `C`, `D`) switchable via UI or DAW host automation. Pattern presets: Full Wall, Breathing, Tide, Pulse, Smear Drift, Broken Tape, Glitch Fill, Gate, Stutter Fill, Drop Swap.
- **Steps:** each step has a mode, a level (`0%`–`100%`), a stutter division, a ratchet (1–4 hits) and a chance (`0%`–`100%`, deterministic per song step; a missed step plays Full Wall).
- **Step Modes:**
  1. `Full Wall` (passes the processed signal at the step's level)
  2. `Dead Silence` (mute)
  3. `Stutter` (the start of the step plays live, then loops, so a hit on the step is what repeats)
  4. `Drop` (momentarily bypasses Dirt 1, Reverb, Sculpt EQ and Dirt 2, exposing only a single raw element)
  5. `Swell` (the wall rises across the step)
  6. `Reverse` (the wall played backwards from the step start)
  7. `Tape Stop` (the wall slows to a halt)
  8. `Smear` (a short grab of the wall held as overlapping grains)
- **Drop Source Switch:**
  - On `fraility_synth`: toggles whether `Drop` steps expose `Dry Synth` or `Raw Noise`.
  - On `fraility_fx`: automatically exposes `Dry Input`.
- **Drop Trim:** `-12 dB` to `+24 dB` level of the Drop tap (new instances `-6 dB`, so drops sit near the wall).
- **Click / Smooth:** `0%` to `100%` envelope edge control (`0%` = hard mid-waveform digital clicks; `100%` = tight micro-fade to prevent pops).
- **Glide:** `0%` = only Click / Smooth acts; up = levels and sources crossfade over a growing part of the step, up to about 4 steps, on a smooth curve.
- **Depth:** `0%` (untouched wall) to `100%` (the full pattern).
- **Tail:** `Cut` (the gate acts on the output) or `Ring` (gating steps close the reverb input, so the tail rings through; falls back to Cut while Freeze holds the tank).

### Stage 8: Mix Pocket (Bypassable)
Master output spatializer and safety stage with an explicit **Active / Bypass** toggle:
- **Center Scoop:** `0%` to `100%` mid-channel EQ dip (carves a clean pocket in the stereo center for pianos, guitars, or vocals).
- **Stereo Width:** `0%` (mono) to `200%` (extra-wide side boost).
- **Sidechain (Fraility FX only):** `0%`–`100%`. A stereo sidechain input (kick, vocal) opens the centre pocket: a deeper 1 kHz mid scoop plus a slight mid duck, time-aligned with the wall. It works with the stage bypassed and has no effect without a signal.
- **Safety Limiter:** Transparent brickwall lookahead/peak limiter fixed at `-0.3 dBFS` so stacked distortions and frozen reverb never clip the DAW master bus.

---

## 4. Workflow & Global Controls
- **A/B State Compare:** Top-bar toggle switching between State A and State B, plus a `Copy A -> B` / `B -> A` button so users can test destructive edits without losing a mix-ready sweet spot.
- **Mutate Button:** Applies constrained, musical randomization within safe guardrails: Dirt 1/2 circuits (all five) and crush modes, drives, reverb size/tone/sway/shimmer, Texture amounts and bed, Sculpt EQ cuts and mid frequency, and 2–4 steps of the active Chop pattern (events or a return to `Full Wall`, so repeated presses keep the pattern balanced). An **Amount** (0–100 %, default 50 %) scales every move; **locks** keep Dirt 1, Reverb, Texture, Sculpt, Dirt 2 or Chop untouched. Changes that cannot be heard in the current state (e.g. a circuit while Mix is 0) are skipped.
- **Undo:** Mutate, factory presets and pattern presets are undoable (16 levels, params and all four patterns). Each step belongs to the A/B slot it was made in, and Undo reverts only the active slot's own steps. Undo puts back only what presets and Mutate can write: the FX's Input Gain, Dry/Wet and Sidechain keep their current values.
- **Factory Presets:** 18 presets in three groups (Drones, Walls, Glitches) stored as data in `fraility_common`. Both plugins load the wall params and all four patterns; the synth also loads its source params. Freeze presets rely on the armed Freeze filling from the first chord after loading.

---

## 5. UI & Visual Aesthetic (*Frailty*-Inspired)
Single-screen, fixed horizontal layout in `egui` inspired by the cover art of Jane Remover's *Frailty*—combining sun-bleached, nostalgic suburban tones with heavy low-res RGB chroma noise and compression decay:
- **Color Palette:**
  - Primary Canvas (faded siding / concrete gray-blue): `#7C848E`
  - Secondary Panels (sun-washed sage / moss green): `#768068`
  - Deep Shadows / Control Wells (porch shadow charcoal): `#1E1F22`
  - Structural Borders & Labels (painted porch railing off-white): `#EAECEB`
  - Chromatic Static Accents (RGB dither highlights for active steps, modulation, and clipping): Magenta `#D84B8A`, Cyan `#48B8C8`, Acid Green `#78C850`, Warm Amber `#D89848`.
- **Procedural Textures & Layout:**
  - **Chroma-Noise Grain:** Subtle procedural RGB pixel-noise overlay rendered across background panels, increasing slightly in visual density as Dirt 1 and Dirt 2 drive values rise.
  - **Framing:** Crisp `1px` stark off-white (`#EAECEB`) grid lines separating the 8 stages from left to right, paired with crisp monospace typography.
  - **Reactive Visualizer:** Top-bar stereo waveform / dither scope that displays the output signal and visibly fractures into colorful RGB pixel scatter during heavy clipping, stutters, and dropouts.
  - **Chop Sequencer Strip:** Full-width strip under the stages: pattern A–D and a pattern-preset menu, Rate, Tail, Drop Source; Smooth, Glide, Depth, Swing, Drop Trim; then a brush picker (8 step modes), the 16 mode cells (paint by click or drag, right-click erases), level bars (vertical drag, draw across), step numbers and a step editor (Level, Chance, Ratchet, Stutter slices). `Full Wall` steps are quiet and dithered so events stand out; the playhead is an outlined column with a marker.
- **Layout:** Top bar (title, factory presets, A|B, Copy, Undo, Mutate with Amount and locks, window size, scope), then the stage row `01` Source · `02` Dirt 1 · `03` Lush Reverb (decay display; Freeze shows FREEZE / ARMED / FROZEN, Play Over beside it) · `04` Texture (grain cloud, tape, haze, drift, bed) · `05` Sculpt EQ (response curve) · `06` Dirt 2 · `08` Mix Pocket, and the `07` Chop strip. Base size 1428×646 (synth) and 1272×646 (FX).
- **Window Scale:** 75 / 100 / 125 / 150 / 200 %, saved with the project, applied when the editor is reopened (the top bar says so). If the editor window is given another size, the content is scaled down or centred to fit.
- **Controls:** Knobs drag (Shift fine), scroll (Shift fine), double-click or Ctrl-click to reset, right-click to type a value. Controls that do nothing in the current state are dimmed but still work. Every host param has a control and a tooltip that says what it does to the sound.
- **Legibility:** All text meets 4.5:1 contrast (text sits on dark wells or on lit accent fills); captions are at least 10 px at 100 %.

---

## 6. Suggested Implementation Order for Claude Code
1. Initialize Cargo workspace with `fraility_dsp`, `fraility_synth`, and `fraility_fx` crates + `xtask` bundler and `.cargo/config.toml` for Linux-to-Windows (`x86_64-pc-windows-msvc`) builds.
2. Implement and unit-test the shared DSP modules in `fraility_dsp` (Dirt analog/digital engines, Schroeder/FDN Lush Reverb with Sway & Freeze, Sculpt EQ, BPM-synced Chop Sequencer with ring-buffer stutter & drop routing, and Mid-Side Mix Pocket + Limiter).
3. Wire up `fraility_synth` (polyphonic voice allocator, oscillators, cross-mod, noise, ADSR) and `fraility_fx` parameter structs with `nih-plug` state serialization (supporting A/B slots and 4 sequencer patterns).
4. Build the *Frailty*-themed `egui` interface with custom rotary knobs, 16-step Chop Sequencer editor, Mutate logic, and reactive RGB-dither waveform visualizer.
5. Verify native `.vst3` build in Linux REAPER, then cross-compile Windows `.vst3` binaries for Ableton Live.
