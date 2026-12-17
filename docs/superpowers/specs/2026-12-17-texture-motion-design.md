# Phase 5: texture, motion and fixes — design (approved by the user 2026-12-17)

## Why
The user makes background "canvas" beds (Jane Remover / underscores, SPEC §1). Their words: the plugin
"doesn't give much texture options, I need to be able to create more kinds of texture", and the
sequencer "sounds way too abrupt"; the only use they liked was Freeze + sequencer as a **drone**.
Success: many distinct textures, and a sequencer that can *move* a sound slowly as well as chop it.
Failure: more knobs that all sound alike, or a sequencer that still only gates.

## Rules for every part
- CLAUDE.md applies in full: no alloc/lock/panic in audio code, NaN/denormal guards on feedback,
  smoothed params, DSP only in `fraility_dsp`, no new dependencies in `fraility_dsp`.
- Existing param IDs and enum variant `#[id]`s never change. New enum variants are **appended**.
- Every new effect at 0 / Off is exactly transparent and costs almost nothing.
- **New instance vs old project:** new-instance defaults may be musical. Old saved state must get
  *legacy* values for params it lacks (glide 0, tail Cut, depth 100%, textures off, ...), via nih-plug's
  `Plugin::filter_state`. Workspace version goes 0.1.0 -> 0.2.0; state without the new keys is "old".
  One shared migration function lives in `fraility_common`, tested with a hand-written 0.1.0 state.
- A/B snapshots store *normalized* values, so appending enum variants shifts them. Snapshots get a
  version, and old ones are converted in the same migration.
- Randomness is seeded and tied to song position or reset, so offline renders repeat.
- Tests measure behaviour (levels, spectra, timing), not just "doesn't crash". `no_alloc` covers new paths.
- CPU target, release, stereo 48 kHz: Wall Engine with everything on <= 12% of one core, typical <= 6%.

## Part 1: faults (measured on 878d70f)
1. Freeze + `reset()` = silence until unfreeze. Fix: a reset while fully frozen keeps the tank. With an
   empty tank and Freeze on (project load), Freeze is *armed*: input fills the tank, then it locks.
   Expose armed/frozen in `EngineReport`.
2. Fuzz static bias is never subtracted: -24 dBFS thump on load, up to -20 dBFS on switching to Fuzz.
3. Bitcrush at 2 bits rounds anything under 0.5 to zero (one default note = digital silence). It must stay
   audible at any input level and 100% crush, and still sound like brutal bit reduction.
4. Reverb tank: the hard clamp (±8) acts inside the loop at Size 1 with a fuzzed chord; wet is +5.6 dB over
   input at Size 0.6 and +14 dB at 1.0. Level-compensate and replace hard clipping with soft saturation
   that normal material does not reach. Freeze stays lossless.
5. Fuzz: 0 -> 5% drive jumps 12 dB, then only 3 dB more to 100%. Make the knob useful across its range.
6. Unison voice count change on a held note clicks (step 0.126 against a 0.003 baseline). Crossfade.
7. Stereo Offset combs R at Mix < 100% (wet delayed, dry not).
8. Chop: after a locate onto a step boundary with non-integer samples-per-step, the first sample plays the
   previous step.
9. FX Dry/Wet at 0% must equal the input (only the limiter and its latency remain): mix after Mix Pocket.
10. Loudness-match: at equal settings the three circuits, and drive 10..100%, stay within about 3 dB RMS for a
    chord. Fixed compensation curves, no auto-gain follower.
11. Oversample the *analog* circuits only (digital modes stay raw). Target: inharmonic energy for a 1245 Hz
    -12 dBFS sine through Fuzz 100% <= -50 dB (now -25). Any latency is reported, and dry paths, Drop taps
    and partial Mix stay aligned (no comb).

## Part 2: motion sequencer (Stage 6)
- Step = mode + level + stutter division + ratchet + chance, packed into one `AtomicU32` each
  (4 slots x 16). Persist under a new key; the old `patterns` key is migrated.
- Modes, old codes unchanged: Full Wall, Dead Silence, Stutter, Drop, + Swell (rises across the step),
  Reverse, Tape Stop, Smear (a short grab of the wall held as overlapping grains, no audible loop pitch).
- `ch_glide`: 0 = only Click/Smooth acts; up = gains and sources crossfade over a growing part of the step, up
  to ~4 steps, curved, never zippery. New instance about 35%. `ch_depth`: blend from untouched wall (0) to
  the full pattern (100).
- `ch_rate` gains 1/4, 1/2, 1 bar, 2 bars (appended). `ch_swing` 0..75%.
- `ch_tail`: Cut (today: the gate hits the output) or Ring (the gate closes the reverb *input*, so the tail
  rings through). While frozen the tank never decays, so Ring falls back to Cut there. New instance: Ring.
- Stutter captures forward: the first slice of the step plays live, then loops, so a hit on the step is what
  repeats.
- Pattern presets (data, usable by the UI): Breathing, Tide, Pulse, Broken Tape, Glitch Fill and a few more.
  New-instance bank: A Full Wall, B Breathing, C Pulse, D Glitch Fill.

## Part 3: Texture stage (new Stage 4, between Reverb and Sculpt EQ) and reverb/dirt additions
- Grain cloud: mix, size (~20–800 ms), density, pitch scatter (musical: octaves/fifths first, then free),
  reverse probability, stereo spread. Reads a ring of the reverb output; must shine on a frozen chord.
- Tape: wow/flutter amount, Age (dropouts, bandwidth loss, gentle saturation).
- Blur: diffusion/smear into soft haze, distinct from more reverb.
- Noise beds: Vinyl, Rain, Radio, Air, Tuned. They follow the playing level. Tuned rings at the held notes on the
  synth and follows the input's spectrum on the FX.
- Drift: slow seeded random motion over texture and reverb colour; amount + speed.
- Dirt circuits appended: Wavefold, Octave Fuzz (loudness-matched and oversampled like the others).
- Reverb: octave Shimmer; small Sizes become real rooms (today the first reflection is always at 40 ms);
  `Play Over` option: while frozen, new input goes to a second live layer.
- Mutate and the engine docs learn the new stage. Update SPEC.md (8 stages).

## Part 4: playing and mixing
- CC64 sustain (with re-strike and stealing handled), pitch bend (±2 st, smoothed), mod wheel adds Texture
  (grain + blur), CC120/123.
- Clean sine sub one octave below the lowest held note, `sub_lvl` default off, bypassing dirt and reverb, following the step level.
- `drop_trim` -12..+24 dB (both plugins); new instances get a trim that puts Drop Synth near the wall.
- Stereo sidechain aux input on both plugins; `sc_amount` opens the centre pocket (scoop + slight mid duck)
  with the sidechain's envelope. Unconnected = no effect. (Part 5: the synth dropped its sidechain because of
  a nih-plug VST3 bus-arrangement bug; FX only.)

## Part 5: interface
- Larger layout with the Texture stage, window scale 75–200% persisted, content always fits the window.
- Steps: level bars (vertical drag), mode brush picker in place of the legend, per-step chance/ratchet/division
  editing, quiet textured Full Wall, pattern preset menu, clear playhead.
- Text contrast >= 4.5:1, captions >= 10 px at 100%. Stronger grain at default drive, still readable.
- EQ response curve in Sculpt, decay display in Reverb, Freeze shows ARMED/FROZEN.
- Knobs: typed values, scroll wheel (Shift = fine). Controls that do nothing right now look dimmed.
- Mutate: undo, amount, locks per section; can restore Full Wall; skips inaudible changes; includes textures.
- Factory presets (about 18) in three groups: Drones, Walls, Glitches. Loading one is undoable like Mutate.

## Not in scope
Installing into any DAW folder (the user must bounce first), pushing, user preset files, modular routing.
