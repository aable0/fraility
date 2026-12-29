# Changelog

All notable changes to Fraility Synth and Fraility FX. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added

- Follow, a switch next to Freeze. While a chord is frozen, the next chord you play melts into the wall and replaces it, so you can play a whole progression as one endless wall. On the FX, a clear new hit in your input does it. While Follow is on, Play Over has no effect. While Freeze and Follow are both on, the synth cuts long releases short.
- Melt sets how long that change takes, from 50 ms to 10 s.
- Your own presets: save what you hear under a name, load it and delete it, in a YOURS column of the preset menu. Both plugins see the same list. A preset of yours puts Follow and Melt back too; the FX keeps its Input Gain, Dry/Wet and Sidechain.
- Loading a factory preset leaves Follow and Melt as you set them, and Mutate never switches Follow.

### Changed

- Loading a preset that uses Freeze over an already frozen chord now catches the next chord you play. You no longer need to turn Freeze off first.

### Fixed

- Typing something that is not a number, such as `nan`, into a knob (or your DAW's value box) no longer gets through. It could leave the project unable to load.
- Typing an accented letter into Low Cut, Mid Freq or High Cut no longer crashes the plugin.
- Editing a pattern, switching or copying A/B and changing the window size now mark the project as changed, so the DAW knows there is something to save (tested in REAPER on Linux, where its undo also takes back a painted step).

## [0.2.0] - 2026-12-19

The first public release. VST3 and CLAP for Windows and Linux.

### Added

- A new Texture stage after the reverb: a grain cloud, tape wobble and age, blur, slow drift, and noise beds (Vinyl, Rain, Radio, Air, and Tuned, which rings at the notes you hold).
- Two new Dirt circuits: Wavefold and Octave Fuzz.
- Lush Reverb goes down to small rooms below Size 0.4, and has a new Shimmer control that blooms an octave up.
- Play Over: while Freeze holds a chord, you can play on top of it into a second, live reverb.
- Freeze turned on over silence waits for the next chord, catches it and holds it.
- Four new sequencer step modes: Swell, Reverse, Tape Stop and Smear.
- Each step now has its own level, chance, ratchet (up to 4 hits) and stutter length.
- Sequencer Glide, Depth and Swing, slow rates from 1/4 up to 2 Bars, and a Ring tail mode that lets the reverb ring through gated steps.
- Drop Trim sets how loud Drop steps are.
- 10 sequencer pattern presets, and 18 factory presets in three groups: Drones, Walls and Glitches.
- The synth has a clean Sub an octave below the lowest note, and responds to the sustain pedal, pitch bend (2 semitones), the mod wheel (adds Grain and Blur) and all-notes-off.
- The FX has a sidechain input that opens the Mix Pocket when another track plays.
- Mutate has an Amount control and locks for each section, and Undo (16 steps) takes back Mutate and preset loads.
- The window has five sizes, from 75 to 200 %.
- Knobs respond to the scroll wheel, Shift for fine steps, double-click to reset, and right-click to type a value.

### Changed

- The editor shows all eight stages, with an EQ curve, a reverb decay display, and a sequencer you paint with a brush, with level bars and a step editor.
- Controls that do nothing in the current setting are dimmed. They still work.
- The analog Dirt circuits are oversampled and level-matched, so they alias less and the level stays steadier as you turn up the drive.
- The reverb's wet level is evened out across sizes and tones, and Bitcrush now follows the level of what you play.
- The plugins now add about 2 ms of latency, which your DAW compensates for.
- In a new instance, Drop steps are 6 dB quieter so they sit closer to the wall.
- Projects saved with 0.1 still open, with their sequencer patterns, and every new control starts switched off. They will not sound the same, though, because the Dirt circuits, the reverb level and Bitcrush were reworked.

### Fixed

- A frozen chord survives a transport restart.
- Stereo Offset no longer sounds hollow at partial Mix settings.
- The dry signal, Drop steps and the sequencer stay in time with the processed wall.

## [0.1.0]

First version of both plugins, never published: synth source, Dirt, Lush Reverb with Freeze, Sculpt EQ, a 4-mode Chop Sequencer, Mix Pocket, A/B and Mutate.
