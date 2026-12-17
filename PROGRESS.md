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

## Done — Phase 4: Frailty UI
- **Audio → UI feed** (`fraility_dsp::feed`, dependency-free):
  - `UiFeed` is all atomics, shared via `Arc`. It holds a 1024-column scope ring (per-channel min/max over `sr / 2000` samples, about 0.5 s), the Chop step and mode, the limiter GR, held peaks and a heartbeat.
  - `FeedWriter::push` runs after every `process_block` (per section on the synth), only while the editor is open. It never locks, allocates or panics; `no_alloc` covers it.
  - Each column has a tag: step mode plus clip intensity from limiter GR. It is 0 up to 1.5 dB (a loud wall riding the ceiling is normal) and full at 9 dB.
- **Shared editor** (`fraility_common::gui`, one layout for both plugins):
  - `theme`: the SPEC palette, everything monospace, 0 corner radius.
  - `widgets`: generic over nih-plug `Param`.
    - knob: vertical drag (200 px covers the full range), Shift-drag 10× finer, double-click or Ctrl-click resets, value readout
    - N-way segmented switch for enum and int params
    - toggle, flat button, GR meter
    - every change is a begin/set/end host gesture
  - `texture`: 128² chroma-grain textures baked at 3 dot densities (4/8/14%) × 3 shimmer frames, tiled once per panel. The average Dirt 1/2 drive picks the density and sets alpha 0.08–0.33; the frames cycle every 90 ms.
  - `scope`: 2 px dither, L cyan / R magenta. Fractures:
    - clipping: RGB split above 15% intensity, plus scatter that grows with intensity squared, and column jitter
    - Stutter: ghost smear
    - Drop: amber/acid banding
    - Dead Silence: grey static
    - The title also splits chromatically with GR.
  - `chop`: 16 colour-coded steps with W/S/T/D glyphs.
    - A press advances a step and latches that mode; dragging paints every step crossed. Right-drag erases to Full Wall.
    - The playhead shows while audio published a block in the last 250 ms of this window's clock (egui's time restarts on reopen, so a stale beat never counts).
  - `editor`: a fixed pixel budget (`EditorLayout`).
    - Top bar: title, `A|B`, `COPY A → B` (copies active → other; the label follows the active slot), `MUTATE`, scope, peak LEDs.
    - Stage row: `01` source · `02` Dirt 1 · `03` Lush Reverb (FREEZE) · `04` Sculpt EQ · `05` Dirt 2 · `07` Mix Pocket (ACTIVE/BYPASS, GR meter).
    - Full-width `06 CHOP SEQUENCER` strip: pattern A–D, rate, Drop Source, Click/Smooth.
  - `testing`: a headless harness (recording `GuiContext`, synthetic pointer input), plus an overflow check that reports any panel whose contents spill.
- **Plugins:** each `editor.rs` holds only its Stage 1 body and its Drop Source slot.
  - Synth: osc 1/2 wave and octave switches; MIX LEVEL VOICES DETUNE X-MOD NOISE; noise mode; ADSR; Drop `SYNTH|NOISE`.
  - FX: IN GAIN and DRY/WET; Drop shows a fixed `DRY INPUT`.
- **Window sizes:** synth 1158×452, FX 902×452 (`gui::window_size`).
  - The `editor-state` key is unchanged, so a state saved before Phase 4 would reopen at 960×540, clipped. None exists, since nothing has been saved from a host yet.
- **Tests:** 121 in total, plus `no_alloc`. Added:
  - feed ring, tags, peaks and sanitizing
  - widget maths, paint latch, grain, scope merge, layout bounds
  - headless editor runs that check:
    - both plugin layouts render with no overflow
    - a knob drag is exactly one begin…set…end gesture with rising values
    - a double-click resets to the default
    - drag-painting steps 3→7 (skipping a frame) latches Dead Silence; right-drag erases
    - the B cell switches A/B
    - Mutate flips steps and sends gestures
- **Visual check:** done with the dev-only standalone build (dummy backend) and a temporary test tone, which was not committed.
  - Seen working: layout, playhead, pattern switching (via real X clicks), knob drag, grain density at Dirt drives 0% vs 100%, and scope fracture across stutter, Drop and limiter GR from 1.4 to 3.5 dB.
  - Step painting, Shift-fine drag, double-click reset, A/B, Copy and Mutate are covered only by the headless tests, not by real-window clicks.

### Known limitations
- Pattern step edits and A/B slot changes are not parameters, so they don't mark the host project dirty (nih-plug TODO in `persist.rs`). Touch any knob before saving if only steps changed.
- Nothing has run inside REAPER or Ableton yet. The editor was seen only in the standalone build (Linux, X11 through XWayland). Hosts may apply DPI scaling differently; nih-plug's egui reports a 1.0 scale on Windows and Linux unless the host sets one.
- The scope's fracture thresholds were tuned against a test saw, not real material.

## Done — Phase 5 part 1: faults (design: `docs/superpowers/specs/2026-12-17-texture-motion-design.md`)
No new host params, no GUI changes. Each fault has a regression test. "Old" numbers were measured on 878d70f, partly with the same probes run in a scratch worktree. Tests that use new API (freeze state, `LATENCY`) cannot run there. Old → new:
1. **Freeze + host reset:** a reset while fully frozen keeps the tank (was silence). Freeze on an empty tank (project load, or pressed over silence) is *armed*: the reverb runs normally until it has heard 1.5 s of signal, then it locks. `EngineReport` has `freeze_armed` and `frozen`.
2. **Fuzz static bias** is subtracted: the load thump was -17 dBFS at 50% drive; now under -90 dBFS.
3. **Bitcrush:** block-floating-point (level-relative, so quiet material at mid crush is less crushed than before). The full scale is the power of two above a 50 ms peak envelope, so a 0.4 peak sine at 2 bits was silent (-240 dB) and is now within 6 dB of the input, with at most 5 levels. Zero in gives exact zero out. A decaying tail stays a 3-level staircase that follows the tail down.
4. **Reverb level:** the injection gain is set from the modelled tank energy (`energy^-0.375`, +3 dB makeup). Steady-state wet over input for a fuzzed chord went from +4 dB at Size 0.6 and +16 dB at Size 1 / Tone 1 to between -2.8 and +1.3 dB, and +4.6 dB at Size 1 / Tone 1, where the shimmer and undamped highs remain. The ±8 hard clamp is now identity up to 6, then a tanh curve to 16. A -6 dBFS square-ish chord at Size 1 / Tone 1 peaks at 2.1 in the tank. Freeze is lossless: within 0.1 dB over 10 s.
5. **Fuzz curve:** the pre-gain goes from 0 to 40 dB, linear in dB (was 12 to 54). 0 → 5% was +12 dB and is now under 1 dB. THD (240 Hz, -18 dBFS) at 5/25/50/75/100% is -36/-23/-13/-9/-8 dB, where the old curve was within 4 dB of maximum by 25%.
6. **Unison count change** on a held note: each sub-oscillator's gain and pan ramps over 20 ms. The metric is our own (max second difference, 55 Hz sines), because the design's 0.126/0.003 was not reproduced. It went from 0.011 (the fade set to zero, the same as the old code) to 0.0002.
7. **Stereo Offset at partial Mix:** the dry right channel takes the same micro-delay as the wet. The comb (-6 dB at 1 kHz, deeper at 1.43 kHz) is gone: the response is flat within 0.5 dB.
8. **Chop locate:** sample n belongs to step `floor((n + 0.5) / sps)`, so every fractional boundary moves to the nearest sample, not only the first after a locate. 33 of 63 located boundaries used to start on the previous step; none do now.
9. **FX Dry/Wet** mixes after Mix Pocket's scoop/width and before the limiter. At 0% the output is the input delayed by the latency, bit-exact, with any pocket setting. `MixPocket::process_block` is now `process_stereo` + `process_limiter`.
10. **Loudness:** fixed curves `comp(g) = sqrt(1/(k g)^2 + 1/G^2)` per circuit. Overdrive, Fuzz and Amp Sag at drive 10..100% stay within -1.5..+1.4 dB of the input for a -18 dBFS chord (old spread 15.6 dB). Overdrive max gain went from 36 to 30 dB. With Stereo Offset the right channel now runs at 0.87× drive (it was 1.15×), so it never exceeds the 100% gain the oversampling was sized for. The match holds around -18 dBFS: hotter input saturates to the same level, so the default patch (Dirt 2 Fuzz at 20%) is now about -1 dB where it was +14.6 dB.
11. **4x oversampling** of the analog circuits only (`oversample.rs`): two linear-phase half-band FIRs, 31 + 15 taps, latency 19 samples per Dirt slot. It is flat to 16 kHz, -0.24 dB at 18 kHz, -1.4 dB at 20 kHz (48 kHz). Inharmonic power for a 1245 Hz -12 dBFS sine at 100% drive: Fuzz -25 → -62 dB, Overdrive -28 → -55 dB, Sag -70 → -71 dB. Both channels with Stereo Offset on stay at or below -50 dB. The oversampler always runs, so the slot is a bit-exact 19-sample delay at drive and crush 0. The engine delays its dry copy and Drop tap by 38 samples and runs the Chop clock 38 samples late, so boundaries stay on the song grid. `latency_samples()` = 38 + limiter (110 at 48 kHz, was 72).
- **CPU** (release, stereo 48 kHz, 512 blocks): neutral 1.3%, default 3.2% (was 1.7%), everything on 4.1% (was 2.1%).
- **Tests changed:**
  - `zero_drive_and_crush_is_bit_transparent_for_any_mix` became `..._is_a_bit_exact_delay_...` (constant oversampler latency)
  - the freeze test tightened to 0.1 dB in a new test

## Done — Phase 5 part 2: motion sequencer (same design doc)
**Part 1 leftovers** (own commit):
- An armed Freeze locks only when the *tank* has stayed above -65 dB (mean square) for 1.5 s; any dip starts the count over. A -50 dBFS chord locks at Size 0 and 1, -80 dBFS hum never does. Freeze pressed over a tail below -65 dB arms instead of locking.
- `LushReverb::initialize` at an unchanged sample rate is a `reset()`, so a locked tank survives host re-activation (VST3 setActive / CLAP activate).
- FX Dry/Wet with Stereo Offset: the dry right channel takes the wall's offset delay, faded in over 0..5 % mix (0 % stays bit-exact). The comb (-25 dB at 1428 Hz) is gone; R now sits between dry and the wall's own level (the offset's linear interpolation is -3.3 dB at 12 kHz on the wall itself).

**Steps.** One packed `u32` per step, 4 x 16, persisted under the key **`steps`** (`[[u32; 16]; 4]`). Fields: mode (8), level 0..100 %, stutter division (step/4, /2, /3, /6, /8, /12, /16, /1), ratchet 1..4, chance 0..100 %. The all-zero word is a plain Full Wall, so an old 2-bit code is already a valid step with the same meaning.

**Modes** (old codes unchanged): Full Wall, Dead Silence, Stutter, Drop, plus Swell (sin² rise across the step), Reverse, Tape Stop and Smear. Ratchet: Full Wall and Drop pulse (half on), and the other modes re-trigger per hit. A step that fails its chance plays as Full Wall. Chance hashes the absolute song step.
- **Stutter** captures forward. The first slice plays live, then loops. The end of each pass crossfades (Click/Smooth x 3 ms) into the few ms before the slice, so the hit itself repeats unfaded.
- **Long steps** (up to 8 beats, 24 s at 20 BPM; ring fixed at 4 s, two heads with 2 s buffers):
  - Stutter slices cap at 2 s.
  - Reverse reverses chunks of at most 1.3 s, re-anchored on fresh audio and crossfaded.
  - Tape Stop stops within at most 3.9 s, then is silent until the step ends.
  - Smear copies 250 ms into its head (four 80 ms Hann grains, random positions, equal power), so step length does not matter.

**Gains.** Glide 0 is the old linear Click/Smooth slew. Glide > 0 uses a critically damped two-pole that settles (95 %) in `4 * glide²` steps (at least the Click/Smooth time). Ring-mode heads also crossfade over the glide time.
- Measured at 1/4, 120 BPM, levels 100/40/80/20...: at 35 % glide the max slope is under 1.8 x jump / 11760 samples, and every step ends within 1 % of its level. At 100 % glide there is no corner (bounded second difference). At glide 0 and smooth 0 the cut is still one sample.

**Tail.**
- **Ring** moves the *gating* (Full Wall level, Silence, Swell, ratchet pulses) to the reverb input. The engine renders it with `ChopSequencer::render_input_gate` on the same clock, Dirt 2's latency ahead. Lag search on a neutral chain: 0 samples (6 with the lead removed).
- Drop and the ring modes still swap at the output.
- A silent step keeps the tail within 12 dB of the wall. Cut is exact silence. While frozen, Ring crossfades (30 ms) to Cut.
- **Acceptance:** Breathing at 1/4 with 35 % glide over a held chord moves the output by 5–7.6 dB in Ring (depending on Size and reverb mix) and by 8.2 dB frozen (the full 100→40 % pattern), with no step-to-step jump.

**Depth** blends with the untouched wall (0 % = bit-exact wall).

**Presets** (`fraility_dsp::presets`, plain data): Full Wall, Breathing, Tide, Pulse, Smear Drift, Broken Tape, Glitch Fill, and the old factory Gate, Stutter Fill and Drop Swap. New-instance bank: A Full Wall, B Breathing, C Pulse, D Glitch Fill.

**New params** (new instance / legacy for old projects):

| ID | New instance | Legacy (old projects) |
| --- | --- | --- |
| `ch_glide` | 35 % | 0 |
| `ch_depth` | 100 % | 100 % |
| `ch_swing` (0..75 %, odd steps start that much of a step late) | 0 | 0 |
| `ch_tail` (`cut` / `ring`) | Ring | Cut |

`ch_rate` gains the appended variants `4th`, `half`, `bar`, `2bars`.

**Migration** (`fraility_common::migrate`, called from both plugins' `filter_state`; workspace version 0.2.0):
- Each `LEGACY_PARAMS` row (id -> legacy value) is inserted when the state lacks that param.
- `patterns` is converted to `steps`. A state with neither gets the 0.1.0 factory bank.
- A/B snapshots now carry `version` (1) and `steps`. Older ones get the legacy values (normalized through the real params), re-normalized appended enums (`APPENDED_ENUMS`: `ch_rate` had 3 variants), and converted steps.
- New state passes through unchanged.
- **To extend:** add a row to `LEGACY_PARAMS`. If you append enum variants, add an `APPENDED_ENUMS` row and bump `ab::SNAPSHOT_VERSION`. Tested with `migrate::STATE_010`, a 0.1.0 state hand-edited from a capture of the 0.1.0 `WallParams` state shape (A/B included), both in `fraility_common` and through each plugin's own `filter_state`.

**GUI** (minimal; the real UI is Part 5):
- The step strip shows 8 colours and glyphs (W S T D U R P M), and a block's height shows its level. Click cycles through all 8 modes, painting changes only the mode, and Mutate keeps level, division, ratchet and chance.
- RATE is a 7-cell row (2B 1B 2 4 8 16 32).
- A GLIDE knob sits next to SMOOTH. Depth, Swing and Tail are host-only for now.
- The scope tag now has 3 mode bits, so clip intensity is 5 bits.

**CPU** (release, stereo 48 kHz, 512 blocks, scratch probe without LTO): neutral 1.6 %, default 3.9 %, everything on with all modes, glide and Ring 4.9 %, all Smear 5.0 %.

**Tests changed:**
- `stutter_loops_the_captured_slice` now expects forward capture.
- `dead_silence_steps_mute_the_wall` pins glide 0 / Cut, because the new defaults ring.
- The pattern and step tests use the `Step` type.
- The `patterns` key tests now check `steps`.
- `freeze_on_an_empty_tank_arms_then_locks` is unchanged and passes.

**Known limitations (part 2):**
- **Old projects:** Stutter steps now capture forward, as the design mandates, so they sound different.
- **After a transport reset** the ring is empty: a first Reverse or Smear step plays silence until there is audio before it.
- **`1 Bar` / `2 Bars` rates** mean 4 and 8 quarter notes whatever the host time signature (a 6/8 or 7/4 bar is not followed).
- **Fixed after review:** a ring step (Stutter, Reverse, Tape Stop, Smear) entered partway through a hit (slot switch, step edit, rate or swing change, loop jump, transport restart) sized its crossfade by the whole hit, and the next hit cut the still-fading head off in one sample (jumps 0.28–0.66 on a 0.5 sine). The crossfade now ends within the samples left in the hit, and a head reused mid-crossfade (or a fade cut short by the end of the hit) gets a 4 ms decaying offset. Worst step in `ring_steps_entered_mid_hit_do_not_click` (offsets up to 2 samples before the hit ends): 0.022 (normal steps about 0.01).
- **Stereo Offset dry-R alignment** reads the offset delay once per chunk, so it steps during the 10 ms offset fade.
- **GUI reach:**
  - No controls for Depth, Swing or Tail (host only).
  - No per-step level, division, ratchet or chance editing, and no preset menu.
  - Level patterns are reachable only through the new-instance bank (B Breathing, C Pulse).

**For Parts 3–5:**
- Any latency added between Reverb and Chop (the Texture stage) must go into both `wall_latency` and `chop.set_input_lead`.
- The feed tag has 3 mode bits and 5 clip bits.
- `Step` has bit 3 and bits 23–31 free.
- To append enum variants:
  - add an `APPENDED_ENUMS` row
  - bump `SNAPSHOT_VERSION`
  - use `segmented_mapped` in the GUI

## Done — Phase 5 part 3a: Texture stage (same design doc)
New Stage 4 between Lush Reverb and Sculpt EQ (`fraility_dsp::texture`: `grain.rs`, `tape.rs` (Tape + Blur), `beds.rs`, `mod.rs` (Drift, orchestration)). Order: Drift colour -> Grain -> Blur -> Wow -> Age -> + Noise bed.
- **Zero latency**, so `wall_latency` and `set_input_lead` are unchanged (the Wow delay is an effect delay that grows with the amount, not reported).
- **Off:** every amount at 0 is a bit-exact bypass that only records the grain ring.
- **Determinism:** all control work runs on an internal 32-sample grid, and every random source is seeded on reset, so renders repeat at any block size.
- **Engine input:** `WallEngine::process_block_with(.., &BlockInputs { drop_tap, notes }, ..)`. `process_block` is a wrapper with no notes. `HeldNotes` is a fixed `[f32; 16]` of Hz (0 = empty). The synth fills it from `sounding_notes()` and Osc 1's octave; the FX passes none. Add the sidechain and sub bus to `BlockInputs`.

**Measured** (stage alone, 6 s frozen A-minor chord unless noted; "flux" = mean frame-to-frame spectral change):
- **Grain 0 / 0.5 / 1:** flux 0.031 / 0.158 / 0.247, level within ±0.3 dB.
  - Sparse (density 0, 33 ms): 8.8 onsets/s, 34 dB level swing, -8.7 dB RMS (each fragment at up to 2x the wall's level).
  - Fog (density 1, 800 ms): flux 0.11, 0.6 onsets/s.
  - Pitch 0 / 0.5 / 1: new-pitch energy share 0.07 / 0.28 / 0.81.
  - Spread 0 / 1: L/R correlation 1.00 / 0.64.
  - Reverse 0 / 1 on hits: level-step skew +4.4 / -3.9 (swells that stop).
- **Wow 0.3 / 1:** 33 / 65 cents peak-to-peak on a 440 Hz sine, level unchanged. The depth follows the per-sample smoothed amount, so automation glides.
- **Age 0.25 / 0.5 / 1:** energy above 2 kHz on noise -2 / -5 / -11 dB. Dropouts (3 dB or more under the median) take 4.6 % of the time at 50 % and more at 100 %. Level is within ±0.5 dB on the chord.
- **Blur 0.5 / 1:** L/R correlation 0.57 / 0.04, level ±0.5 dB, the level swing of 4 hits/s drops 11.3 -> 5.7 dB, and 99.4 % of an impulse's energy is within 400 ms (a haze, not a tail).
- **Drift 0 / 0.3 / 1 / 1 fast** (30 s): spread over time of the share of energy above 1.5 kHz 0.5 / 1.4 / 2.2 / 4.1 dB, level within ±2.5 dB.
- **Noise beds** (bed alone at 100 %, relative to the chord):

| Bed | Level | Centroid | Flatness | Onsets/s | L/R corr |
| --- | --- | --- | --- | --- | --- |
| Vinyl | -9.3 dB | 1.9 kHz | 0.52 | 2.6 | 0.0 |
| Rain | -9.3 dB | 7.0 kHz | 0.71 | 2.6 | 0.0 |
| Radio | -7.6 dB | 1.8 kHz | 0.07 | 0.2 | 1.0 |
| Air | -7.3 dB | 4.3 kHz | 0.66 | 0 | 0.0 |
| Tuned, FX (follows input) | -7.0 dB | 1.6 kHz | 0.26 | 0 | 0.0 |
| Tuned, held notes | -7.3 dB | 0.47 kHz | 0.01 | 0 | 0.0 |

- **Bed behaviour:**
  - Chord plus bed is at most +0.8 dB.
  - Beds scale with the stage input's envelope, which is forced to exact zero below -80 dBFS: no output in silence, tested for every bed.
  - Tuned with notes puts 74 % of its energy within half a semitone of the notes and their octaves.
  - Tuned on the FX: the centroid for bright input is more than 3x the centroid for dark input.
- **All textures together** at 50 % / 100 %: +1.1 / +2.6 dB at most.

**Params** (new instance = legacy for old projects unless noted):

| ID | Range | Default | Legacy |
| --- | --- | --- | --- |
| `tx_grain` | 0..100 % | 0 | 0 |
| `tx_gsize` | 20..800 ms (log) | 126 ms | 126 ms |
| `tx_gdens` | 0..100 % (overlap 0.12..14) | 60 % | 60 % |
| `tx_gpitch` | 0..100 % | 30 % | 30 % |
| `tx_grev` | 0..100 % | 25 % | 25 % |
| `tx_gspread` | 0..100 % | 70 % | 70 % |
| `tx_wow` | 0..100 % | 0 | 0 |
| `tx_age` | 0..100 % | 0 | 0 |
| `tx_blur` | 0..100 % | 0 | 0 |
| `tx_noise` | 0..100 % | 0 | 0 |
| `tx_bed` | `vinyl` `rain` `radio` `air` `tuned` | Vinyl | Vinyl |
| `drift_amt` | 0..100 % | 0 | 0 |
| `drift_rate` | 0..100 % (about 50 s .. 2 s per move) | 50 % (10 s) | 50 % |

All rows are in `LEGACY_PARAMS`. `ab::SNAPSHOT_VERSION` is now 2, so A/B snapshots saved before the Texture stage get the legacy values.

**CPU** (release, stereo 48 kHz, 512 blocks, whole Wall Engine, scratch probe without LTO):

| Setting | CPU |
| --- | --- |
| Neutral | 1.3 % |
| Default | 3.3 % |
| All other stages on, textures off | 3.7 % |
| Plus every texture at 50 % | 4.6 % |
| Worst case (grain 100 % at full density with 20 ms grains, Tuned spectrum follower) | 5.5 % |

**Demos:** `cargo run --release -p fraility_dsp --example render_demos` writes 12 clips (12–15 s) to `target/demos/`. Each clip is checked for silence, clipping and isolated clicks (beds off for the click check, because crackle is meant to click).

**Tests changed:**
- `old_ab_snapshots_are_converted` checks every legacy row generically.
- The plugins' `old_state_migrates_through_filter_state` expects snapshot version 2.
- `param_ids_are_stable` lists the 13 new IDs.
- The engine's `extreme()` turns every texture on, so the NaN/garbage, block-size and reset tests cover the stage.
- `no_alloc` covers every bed, drift, grains and synth notes through `process_block_with`.
- New tests:
  - `moving_amounts_do_not_click`: each amount automated 0 -> 1 -> 0 in 64-sample blocks is as smooth as held.
  - `version_1_snapshots_get_the_texture_rows`.
  - The NaN and dropout tests.

**Known limitations (3a):**
- Sparse grain settings (density near 0) are up to 8.7 dB quieter in RMS. Each fragment plays at up to 2x the wall's level; louder fragments would hit the limiter.
- Vinyl and Rain are about 2 dB lower in RMS than the steady beds, so their peaks stay moderate.
- Drift colours the wall after the reverb (a tilt and a wandering peak) rather than moving the reverb's own Tone. Moving Tone would need per-block reverb params, which breaks block-size independence.
- No GUI controls yet (host-only params).

## Done — Phase 5 parts 3b and 4: dirt circuits, reverb rooms / Shimmer / Play Over, synth MIDI, Sub, Drop Trim, sidechain (same design doc)
- **Dirt circuits** `Wavefold` (`fold`) and `Octave Fuzz` (`octave`) are appended to both analog switches. Both are 4x oversampled and loudness-matched.
  - Aliasing for a 1245 Hz -12 dBFS sine at 100 %: Fold -62.2 dB, Octave -57.4 dB (OD -55.3, Fuzz -62.3, Sag -72.8).
  - A test checks that the five circuits have distinct harmonic profiles.
  - A/B snapshots are now version 3, so v2 snapshots keep their circuit.
- **Reverb rooms:** Size < 0.4 shrinks the lines and diffusers down to 0.15x. The delays glide, so a Size sweep does not click. Size >= 0.4 is pinned bit-exact to the old output.
- **Shimmer:** an octave-up shifter in the input path, guarded by the tank level, so it blooms and stays bounded (+1.8 dB). Freeze holds the bloom losslessly (drift < 0.1 dB over 24 s).
- **Play Over:** while frozen, input feeds a second tank. Leaving Freeze steps by -0.08 dB. The second tank sleeps (cleared, no CPU) once unfed and silent. Reset keeps the frozen layer and clears Play Over.
- **Synth MIDI** (`MidiConfig::MidiCCs`):
  - CC64 sustain: re-strike, stealing prefers pedal-held notes, pedal up releases them.
  - Pitch bend ±2 st, 15 ms smoothing.
  - Mod wheel adds Grain +60 % and Blur +50 % on top of the knobs, 30 ms smoothing, nothing at 0.
  - CC120 (3 ms fade) and CC123.
- **Sub:** a sine one octave below the lowest held note (Osc 1 octave, pitch bend). It glides over 40 ms and folds up below 25 Hz. It skips every wall stage, follows the sequencer's step level (gate shape, glide, Depth; Ring counts as the step), and is added before the limiter. It is latency-aligned and costs nothing while silent.
- **Drop Trim:** applies to the Drop tap only; the master dry stays clean. The default patch's Dry Synth drop was 5.9 dB over the default wall; with -6 dB it is -0.1 dB.
- **Sidechain (FX only since part 5, see below):** the FX lists a stereo "Sidechain" aux layout first and the 0.1 layout second. The synth has its single output-only layout: nih-plug's VST3 bug (below) reads past the host's array for an aux input without a main input, so `sc_amount` moved from `WallParams` to the FX params (same ID, default and legacy value).
  - The envelope (instant peak, 20 ms release) maps -50..-12 dBFS to a depth. The depth uses 5 ms attack and 110 ms release.
  - At full depth: the 1 kHz mid band -12 dB, the whole mid -2.5 dB, sides untouched.
  - The sidechain is delayed by the wall latency (-3 dB 2 ms after a kick).
  - No sidechain, a silent one, or 0 % is bit-exact. It works with Mix Pocket bypassed.

| ID | Range | Default (new) | Legacy (old projects) |
| --- | --- | --- | --- |
| `d1_analog` / `d2_analog` | + `fold`, `octave` | Overdrive (unchanged) | unchanged |
| `rv_shimmer` | 0..100 % | 0 | 0 |
| `rv_play_over` | on / off | on | off |
| `sub_lvl` (synth) | 0..100 % | 0 | 0 |
| `drop_trim` | -12..+24 dB | -6 dB | 0 dB |
| `sc_amount` (FX only) | 0..100 % | 50 % | 0 |

**Behaviour change:** projects saved with Size < 0.4 now sound like rooms (shorter lines), not short-decay halls.

**CPU** (release, stereo 48 kHz, 512 blocks, scratch probe without LTO; noisy ±0.2 %):

| Setting | CPU |
| --- | --- |
| Engine neutral / default | 1.6 % / 3.6 % (3b baseline 1.4 / 3.4 %) |
| Default + live sidechain + sub | 3.7 % |
| Default, frozen, Play Over fed (two tanks) | 4.7 % |
| Default, Size sweeping 0..0.4 | 4.9 % |
| Worst case: Octave Fuzz + Wavefold, Shimmer, Play Over, Size sweep, every texture max, sidechain, sub | 8.2 % |
| Synth default patch, 5 notes, + engine default (typical) | 5.8–6.1 % |

**Demos:** 13–17 were added (Wavefold / Octave Fuzz, shimmer bloom into Freeze, Play Over over a breathing frozen chord, Size sweep, sub plus a sidechain kick).

**Tests changed:**
- The engine `extreme()` turns on Shimmer, Play Over, Drop Trim +24 and sidechain 100 %.
- The block-size test now feeds a sub and a sidechain, including one block larger than `max_block`. The reset test and the NaN/garbage test do the same.
- `no_alloc` churns sustain, bend, the mod wheel, All Sound Off, the sub and the sidechain.
- `old_ab_snapshots_are_converted` skips rows for the other plugin's params (`sub_lvl`).
- Drop tests that expect the raw tap set Drop Trim to 0 dB.

**Known limitations:**
- **nih-plug (pinned de42101):** VST3 `setBusArrangements` (`src/wrapper/vst3/wrapper.rs` line 744) uses `aux_input_start_idx = if has_main_input { 0 } else { 1 }`, which is inverted.
  - The synth (no main input, one aux): a host's arrangement call reads `inputs[1]`, past the host's array.
  - The FX: the aux's own channel count is never checked.
  - Upstream fix: `{ 1 } else { 0 }`.
  - The process loops guard aux indices with `> num_outputs` (VST3 line 1269) and `> audio_inputs_count` (CLAP line 2083), which should be `>=` on the input count. This is harmless when hosts pass every bus.
  - Not yet tried in a real host.
- No GUI controls yet for the new params (host-only).

## Commands
```sh
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
cargo run --release -p fraility_dsp --example render_demos   # -> target/demos/*.wav
cargo xtask bundle -p fraility_synth -p fraility_fx --release                                    # -> target/bundled/
cargo run -p fraility_synth --features standalone -- --backend dummy   # dev-only editor preview (also fraility_fx)
CARGO_TARGET_DIR=target/windows cargo xtask bundle -p fraility_synth -p fraility_fx --release --target x86_64-pc-windows-msvc  # -> target/windows/bundled/
```
Note: bundling several packages needs `-p` before each one.

## Windows toolchain: READY
- Rust via `rustup` (stable 1.100.1) with the `x86_64-pc-windows-msvc` target. This replaced Arch's `rust` package.
- `xwin` 0.10.0 is in `~/.cargo/bin`. The CRT/SDK is splatted to `~/.xwin` (the paths in `.cargo/config.toml` are machine-specific).
- The download cache at `~/.xwin-cache` (~1.1 GB) is safe to delete.
- To reinstall the toolchain: `sudo pacman -S --needed rustup && rustup default stable && rustup target add x86_64-pc-windows-msvc && cargo install --locked xwin && xwin --accept-license splat --output ~/.xwin`

## Next — Phase 5 part 5, GUI for the new params, then host audition and voicing
- Load the native bundles in REAPER and the Windows VST3 in Ableton (or Wine). Check:
  - editor DPI and scaling
  - the playhead with transport running
  - A/B and Mutate in host undo
  - automation of `ch_slot`
- Tune the first-pass voicings: drive ranges, reverb wet level and tank headroom at max size, stutter slice, the 1 kHz scoop, synth gain staging (`VOICE_GAIN` / `NOISE_GAIN`), and the scope fracture thresholds on real material.
- Check the FX sidechain in REAPER and Ableton.
- Optional:
  - a host-dirty nudge for pattern edits
  - an EQ response curve in the Sculpt panel
