//! Renders short demo clips of the Wall Engine (synth chord, freeze,
//! textures, motion presets, Follow) into `target/demos/` as 16-bit stereo
//! WAVs.
//!
//! `cargo run --release -p fraility_dsp --example render_demos`
//!
//! Each clip is checked for silence, clipping and clicks; a failed check is
//! printed and makes the run exit with an error.

use fraility_dsp::follow::{ChordCues, CueGate, CueSource};
use fraility_dsp::synth::{SynthParams, SynthSource};
use fraility_dsp::*;
use std::fs;
use std::io::Write;
use std::path::Path;

const SR: f32 = 48_000.0;
const BLOCK: usize = 256;
const BPM: f64 = 90.0;

/// A minor add9 voicing, then F major 7 for the played clip.
const CHORD: [u8; 5] = [45, 57, 60, 64, 71];
const CHORD2: [u8; 5] = [41, 53, 57, 60, 64];
/// Am9, Fmaj7, C, G: 3 s each, the last one let go at 12 s.
const PROGRESSION: [(f32, f32, [u8; 5]); 4] = [
    (0.0, 3.0, CHORD),
    (3.0, 6.0, CHORD2),
    (6.0, 9.0, [48, 55, 60, 64, 72]),
    (9.0, 12.0, [43, 55, 59, 62, 67]),
];
/// Am9, Fmaj7, C held 9 s each, long enough for a 6 s melt to finish.
const SLOW_PROGRESSION: [(f32, f32, [u8; 5]); 3] = [
    (0.0, 9.0, CHORD),
    (9.0, 18.0, CHORD2),
    (18.0, 27.0, [48, 55, 60, 64, 72]),
];

struct Clip {
    name: &'static str,
    note: &'static str,
    seconds: f32,
    /// Engine params at time `t` (seconds).
    params: Box<dyn Fn(f32) -> EngineParams>,
    /// Chord held over `[start, end)` seconds, re-struck at each start.
    chords: Vec<(f32, f32, [u8; 5])>,
    extra: Extra,
}

/// Synth Sub level and an optional kick: fed to the sidechain, and mixed
/// into the clip (delayed like a host's latency compensation would).
#[derive(Clone, Copy)]
struct Extra {
    sub: f32,
    kick: bool,
    player: Player,
}

/// Who plays the chords, and where Follow's cues come from.
#[derive(Clone, Copy, PartialEq)]
enum Player {
    /// The default synth.
    Synth,
    /// The Porch Light pad, cueing at each chord, its releases capped as the
    /// plugin caps them while following.
    FollowingPad,
    /// Plucked strings into the engine, as on the FX: it finds the hits.
    Plucked,
}

impl Extra {
    const NONE: Self = Self {
        sub: 0.0,
        kick: false,
        player: Player::Synth,
    };
}

/// A 55 Hz kick on every beat at `BPM`, `t` in seconds.
fn kick(t: f32) -> f32 {
    let beat = 60.0 / BPM as f32;
    let k = t.rem_euclid(beat);
    let f = 55.0 + 90.0 * (-k * 40.0).exp();
    0.45 * (-k * 9.0).exp() * (std::f32::consts::TAU * f * k).sin()
}

fn base() -> EngineParams {
    let mut p = EngineParams::default();
    p.reverb.size = 0.7;
    p.reverb.mix = 0.55;
    p.reverb.sway = 0.4;
    p
}

/// The Porch Light factory preset's wall (frozen, breathing at 1/4, a light
/// grain cloud, slow drift), with Follow on.
fn porch_light_following(melt: f32) -> Box<dyn Fn(f32) -> EngineParams> {
    Box::new(move |_| {
        let mut p = base();
        p.reverb.freeze = true;
        p.reverb.mix = 0.8;
        p.reverb.follow = true;
        p.reverb.melt = melt;
        p.chop.patterns[0] = preset("Breathing");
        p.chop.rate = ChopRate::Quarter;
        p.chop.glide = 0.6;
        p.chop.tail = ChopTail::Ring;
        p.texture.grain = 0.4;
        p.texture.drift = 0.5;
        p
    })
}

/// The chords of `clip` as picked strings: a quick strum of decaying
/// harmonics, muted when the next chord comes.
fn plucked(clip: &Clip, n: usize) -> Vec<f32> {
    let mut out = vec![0.0; n];
    for (c, (from, to, chord)) in clip.chords.iter().enumerate() {
        let last = c + 1 == clip.chords.len();
        for (k, note) in chord.iter().enumerate() {
            let hz = 440.0 * ((f32::from(*note) - 69.0) / 12.0).exp2();
            let start = ((from + 0.012 * k as f32) * SR) as usize;
            for (i, v) in out.iter_mut().enumerate().skip(start) {
                let t = (i - start) as f32 / SR;
                let held = i as f32 / SR - to;
                let mute = if last || held < 0.0 {
                    1.0
                } else {
                    (-held * 60.0).exp()
                };
                let string: f32 = (1..=10)
                    .map(|h| {
                        let h = h as f32;
                        (std::f32::consts::TAU * hz * h * t).sin() * (-t * h / 1.6).exp() / h
                    })
                    .sum();
                *v += 0.13 * (t / 0.002).min(1.0) * mute * string;
            }
        }
    }
    out
}

/// Freeze from 2.5 s on (the chord rings into the tank first).
fn frozen(t: f32) -> EngineParams {
    let mut p = base();
    p.reverb.freeze = t >= 2.5;
    p.reverb.mix = 0.8;
    p
}

fn tx(f: impl Fn(&mut TextureParams) + 'static) -> Box<dyn Fn(f32) -> EngineParams> {
    Box::new(move |t| {
        let mut p = frozen(t);
        f(&mut p.texture);
        p
    })
}

fn preset(name: &str) -> Pattern {
    PATTERN_PRESETS
        .iter()
        .find(|p| p.name == name)
        .map_or([Step::FULL; STEPS], |p| p.steps)
}

fn clips() -> Vec<Clip> {
    let held = |s: f32| vec![(0.0, s, CHORD)];
    vec![
        Clip {
            name: "01_frozen_chord_no_texture",
            note: "reference: the chord rings into the reverb, Freeze locks it at 2.5 s",
            seconds: 12.0,
            params: Box::new(frozen),
            chords: held(3.0),
            extra: Extra::NONE,
        },
        Clip {
            name: "02_frozen_grain_cloud",
            note: "Grain 70 %, default size/density/pitch: the frozen chord moves",
            seconds: 14.0,
            params: tx(|t| t.grain = 0.7),
            chords: held(3.0),
            extra: Extra::NONE,
        },
        Clip {
            name: "03_frozen_grain_glitter",
            note: "sparse 30 ms grains, octaves and fifths, full spread",
            seconds: 14.0,
            params: tx(|t| {
                t.grain = 1.0;
                t.grain_size = 0.12;
                t.grain_density = 0.15;
                t.grain_pitch = 0.5;
                t.grain_spread = 1.0;
                t.grain_reverse = 0.1;
            }),
            chords: held(3.0),
            extra: Extra::NONE,
        },
        Clip {
            name: "04_frozen_reversed_fog",
            note: "dense 600 ms grains, mostly reversed (swells), a little Blur",
            seconds: 14.0,
            params: tx(|t| {
                t.grain = 0.9;
                t.grain_size = 0.9;
                t.grain_density = 1.0;
                t.grain_reverse = 0.85;
                t.grain_pitch = 0.2;
                t.blur = 0.4;
            }),
            chords: held(3.0),
            extra: Extra::NONE,
        },
        Clip {
            name: "05_frozen_tape_wow_age",
            note: "Wow 55 %, Age 70 %: seasick pitch, dull top, dropouts",
            seconds: 12.0,
            params: tx(|t| {
                t.wow = 0.55;
                t.age = 0.7;
            }),
            chords: held(3.0),
            extra: Extra::NONE,
        },
        Clip {
            name: "06_frozen_blur_drift",
            note: "Blur 85 % and Drift 80 % (faster speed): a hazy, wandering colour",
            seconds: 14.0,
            params: tx(|t| {
                t.blur = 0.85;
                t.drift = 0.8;
                t.drift_speed = 0.75;
            }),
            chords: held(3.0),
            extra: Extra::NONE,
        },
        Clip {
            name: "07_noise_beds_vinyl_rain_radio_air",
            note: "Noise 80 % under the frozen chord: Vinyl, Rain, Radio, Air (3.5 s each)",
            seconds: 14.0,
            params: Box::new(|t| {
                let mut p = frozen(t);
                p.texture.noise = 0.8;
                p.texture.noise_bed = NoiseBed::ALL[((t / 3.5) as usize).min(3)];
                p
            }),
            chords: held(3.0),
            extra: Extra::NONE,
        },
        Clip {
            name: "08_tuned_bed_on_played_chords",
            note: "Tuned bed rings at the held notes; it fades out with the playing (silence at the end)",
            seconds: 13.0,
            params: Box::new(|_| {
                let mut p = base();
                p.texture.noise = 0.9;
                p.texture.noise_bed = NoiseBed::Tuned;
                p.texture.grain = 0.3;
                p
            }),
            chords: vec![(0.0, 3.5, CHORD), (4.0, 7.5, CHORD2)],
            extra: Extra::NONE,
        },
        Clip {
            name: "09_drone_breathing_sequencer",
            note: "frozen chord + Breathing at 1/4, glide 60 %, Ring tail, Grain 40 %, Drift 50 %",
            seconds: 15.0,
            params: Box::new(|t| {
                let mut p = frozen(t);
                p.chop.patterns[0] = preset("Breathing");
                p.chop.rate = ChopRate::Quarter;
                p.chop.glide = 0.6;
                p.chop.tail = ChopTail::Ring;
                p.texture.grain = 0.4;
                p.texture.drift = 0.5;
                p
            }),
            chords: held(3.0),
            extra: Extra::NONE,
        },
        Clip {
            name: "10_drone_tide_blur_air",
            note: "frozen chord + Tide at 1/2, glide 80 %, Blur 30 %, Air bed",
            seconds: 15.0,
            params: Box::new(|t| {
                let mut p = frozen(t);
                p.chop.patterns[0] = preset("Tide");
                p.chop.rate = ChopRate::Half;
                p.chop.glide = 0.8;
                p.chop.tail = ChopTail::Ring;
                p.texture.blur = 0.3;
                p.texture.noise = 0.5;
                p.texture.noise_bed = NoiseBed::Air;
                p
            }),
            chords: held(3.0),
            extra: Extra::NONE,
        },
        Clip {
            name: "11_broken_tape_sequence",
            note: "Broken Tape preset at 1/8 over the chord, Wow 40 %, Age 50 %, Vinyl",
            seconds: 12.0,
            params: Box::new(|_| {
                let mut p = base();
                p.chop.patterns[0] = preset("Broken Tape");
                p.chop.rate = ChopRate::Eighth;
                p.chop.glide = 0.2;
                p.texture.wow = 0.4;
                p.texture.age = 0.5;
                p.texture.noise = 0.5;
                p
            }),
            chords: vec![(0.0, 11.0, CHORD)],
            extra: Extra::NONE,
        },
        Clip {
            name: "12_glitch_fill_grain_pitch",
            note: "Glitch Fill at 1/16 with free pitch-scattered grains and Rain",
            seconds: 12.0,
            params: Box::new(|_| {
                let mut p = base();
                p.chop.patterns[0] = preset("Glitch Fill");
                p.chop.rate = ChopRate::Sixteenth;
                p.texture.grain = 0.6;
                p.texture.grain_pitch = 0.8;
                p.texture.noise = 0.5;
                p.texture.noise_bed = NoiseBed::Rain;
                p
            }),
            chords: vec![(0.0, 11.0, CHORD)],
            extra: Extra::NONE,
        },
        Clip {
            name: "13_wavefold_then_octave_fuzz",
            note: "Dirt 1 Wavefold (0-6 s) then Octave Fuzz (6-12 s), drive 70 %, Size 0.7",
            seconds: 12.0,
            params: Box::new(|t| {
                let mut p = base();
                p.dirt1.analog_mode = if t < 6.0 {
                    AnalogMode::Wavefold
                } else {
                    AnalogMode::OctaveFuzz
                };
                p.dirt1.drive = 0.7;
                p.dirt1.mix = 1.0;
                p
            }),
            chords: vec![(0.0, 2.8, CHORD), (3.0, 5.8, CHORD2), (6.0, 8.8, CHORD), (9.0, 11.5, CHORD2)],
            extra: Extra::NONE,
        },
        Clip {
            name: "14_shimmer_bloom_then_freeze",
            note: "Shimmer 70 %: the octave-up bloom grows, Freeze at 4 s holds it",
            seconds: 12.0,
            params: Box::new(|t| {
                let mut p = base();
                p.reverb.shimmer = 0.7;
                p.reverb.mix = 0.7;
                p.reverb.freeze = t >= 4.0;
                p
            }),
            chords: vec![(0.0, 3.0, CHORD)],
            extra: Extra::NONE,
        },
        Clip {
            name: "15_play_over_frozen_breathing",
            note: "frozen chord under Breathing at 1/4 (Ring), new chords played over it (Play Over)",
            seconds: 16.0,
            params: Box::new(|t| {
                let mut p = frozen(t);
                p.reverb.play_over = true;
                p.chop.patterns[0] = preset("Breathing");
                p.chop.rate = ChopRate::Quarter;
                p.chop.glide = 0.6;
                p.chop.tail = ChopTail::Ring;
                p
            }),
            chords: vec![
                (0.0, 2.4, CHORD),
                (5.0, 7.0, [65, 69, 72, 76, 79]),
                (9.0, 11.0, [64, 67, 71, 74, 76]),
            ],
            extra: Extra::NONE,
        },
        Clip {
            name: "16_room_size_sweep",
            note: "Size swept 0.6 -> 0 -> 0.6 over chord stabs: hall to small room and back",
            seconds: 12.0,
            params: Box::new(|t| {
                let mut p = base();
                p.reverb.size = 0.6 * (1.0 - (t / 12.0 * std::f32::consts::TAU).sin().abs());
                p.reverb.mix = 0.6;
                p
            }),
            chords: (0..12)
                .map(|i| (i as f32, i as f32 + 0.4, if i % 2 == 0 { CHORD } else { CHORD2 }))
                .collect(),
            extra: Extra::NONE,
        },
        Clip {
            name: "17_sub_and_sidechain_kick",
            note: "Sub 60 % under the wall at 1/8 Pulse; a kick on the sidechain (100 %) opens the pocket",
            seconds: 12.0,
            params: Box::new(|_| {
                let mut p = base();
                p.chop.patterns[0] = preset("Pulse");
                p.chop.rate = ChopRate::Eighth;
                p.pocket.sidechain = 1.0;
                p
            }),
            chords: vec![(0.0, 5.8, CHORD), (6.0, 11.5, CHORD2)],
            extra: Extra {
                sub: 0.6,
                kick: true,
                ..Extra::NONE
            },
        },
        Clip {
            name: "18_follow_progression",
            note: "Porch Light with Follow, Melt 0.6: Am9, Fmaj7, C, G melt into one wall; G rings on",
            seconds: 18.0,
            params: porch_light_following(0.6),
            chords: PROGRESSION.to_vec(),
            extra: Extra {
                player: Player::FollowingPad,
                ..Extra::NONE
            },
        },
        Clip {
            name: "19_follow_slow_melt",
            note: "Am9, Fmaj7, C, 9 s each, at Melt 0.9: each takes 6 s to replace the wall; C rings on",
            seconds: 33.0,
            params: porch_light_following(0.9),
            chords: SLOW_PROGRESSION.to_vec(),
            extra: Extra {
                player: Player::FollowingPad,
                ..Extra::NONE
            },
        },
        Clip {
            name: "20_follow_plucked_input",
            note: "the same chords plucked into the FX: it hears each new hit and follows",
            seconds: 18.0,
            params: porch_light_following(0.6),
            chords: PROGRESSION.to_vec(),
            extra: Extra {
                player: Player::Plucked,
                ..Extra::NONE
            },
        },
    ]
}

struct Check {
    peak: f32,
    rms_db: f32,
    /// Largest isolated second-difference jump (0 if none).
    max_step: f32,
    clipped: usize,
}

/// `beds`: false renders without the noise beds (Vinyl crackle and Rain
/// are meant to click, so the click check runs on that render).
fn render(clip: &Clip, beds: bool) -> (Vec<f32>, Vec<f32>) {
    let mut synth = SynthSource::new();
    synth.initialize(SR, BLOCK);
    let pad = SynthParams {
        attack_ms: 250.0,
        release_ms: 3_000.0,
        release_cap_ms: Some(150.0),
        sustain: 0.9,
        osc_level: 0.66,
        ..SynthParams::default()
    };
    let synth_params = SynthParams {
        sub_level: clip.extra.sub,
        ..match clip.extra.player {
            Player::FollowingPad => pad,
            Player::Synth | Player::Plucked => SynthParams::default(),
        }
    };
    synth.set_params(&synth_params);
    let mut gate = CueGate::default();
    gate.initialize(SR);
    let mut engine = WallEngine::new();
    engine.initialize(SR, BLOCK);
    let n = (clip.seconds * SR) as usize;
    let (mut out_l, mut out_r) = (vec![0.0; n], vec![0.0; n]);
    // The kick track: sidechain now, heard `lat` samples later (PDC).
    let lat = engine.latency_samples() as usize;
    let kick_track: Vec<f32> = (0..n)
        .map(|i| {
            if clip.extra.kick {
                kick(i as f32 / SR)
            } else {
                0.0
            }
        })
        .collect();
    let strings = (clip.extra.player == Player::Plucked).then(|| plucked(clip, n));
    let mut pos = 0;
    let mut on: Option<[u8; 5]> = None;
    while pos < n {
        let len = BLOCK.min(n - pos);
        let t = pos as f32 / SR;
        let want = clip
            .chords
            .iter()
            .find(|(a, b, _)| t >= *a && t < *b)
            .map(|c| c.2);
        let mut cues = ChordCues::NONE;
        if want != on {
            if let Some(old) = on {
                old.iter().for_each(|k| synth.note_off(*k));
            }
            if let Some(new) = want {
                new.iter().for_each(|k| synth.note_on(*k, 0.8));
                if gate.accept() {
                    cues.push(0);
                }
            }
            on = want;
        }
        gate.advance(len);
        synth.render(0, len);
        let (l, r) = (&mut out_l[pos..pos + len], &mut out_r[pos..pos + len]);
        match &strings {
            Some(strings) => {
                l.copy_from_slice(&strings[pos..pos + len]);
                r.copy_from_slice(&strings[pos..pos + len]);
            }
            None => synth.mix_into(l, r),
        }
        let inputs = BlockInputs {
            drop_tap: Some(synth.drop_tap(synth::DropSource::DrySynth, len)),
            notes: HeldNotes::from_notes(synth.sounding_notes(), 0),
            sub: Some(synth.sub_bus(len)),
            sidechain: clip
                .extra
                .kick
                .then(|| (&kick_track[pos..pos + len], &kick_track[pos..pos + len])),
            cues: match clip.extra.player {
                Player::FollowingPad => CueSource::Notes(cues),
                Player::Synth | Player::Plucked => CueSource::Detect,
            },
            ..BlockInputs::default()
        };
        let beats = pos as f64 * BPM / 60.0 / f64::from(SR);
        engine.process_block_with(
            l,
            r,
            &inputs,
            &{
                let mut p = (clip.params)(t);
                if !beds {
                    p.texture.noise = 0.0;
                }
                p
            },
            &Transport::playing_at(BPM, beats),
        );
        pos += len;
    }
    if clip.extra.kick {
        for (i, (l, r)) in out_l.iter_mut().zip(out_r.iter_mut()).enumerate().skip(lat) {
            *l += kick_track[i - lat];
            *r += kick_track[i - lat];
        }
    }
    (out_l, out_r)
}

fn check(l: &[f32], r: &[f32]) -> Check {
    let peak = l.iter().chain(r).fold(0.0_f32, |m, v| m.max(v.abs()));
    let ms = l.iter().chain(r).map(|v| v * v).sum::<f32>() / (2 * l.len()) as f32;
    // Clicks: isolated jumps in the second difference, more than 3x the
    // largest within 10 ms around (a raw saw's periodic edges are not
    // clicks; a lone step is).
    let mut max_step = 0.0_f32;
    for x in [l, r] {
        let d2: Vec<f32> = x
            .windows(3)
            .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
            .collect();
        let near = 480;
        for (i, d) in d2.iter().enumerate().filter(|(_, d)| **d > 0.05) {
            let lo = i.saturating_sub(near);
            let hi = (i + near).min(d2.len());
            let around = d2[lo..i.saturating_sub(3).max(lo)]
                .iter()
                .chain(&d2[(i + 4).min(hi)..hi])
                .fold(0.0_f32, |m, v| m.max(*v));
            if *d > 3.0 * around {
                max_step = max_step.max(*d);
            }
        }
    }
    Check {
        peak,
        rms_db: 10.0 * ms.max(1e-12).log10(),
        max_step,
        clipped: l.iter().chain(r).filter(|v| v.abs() >= 0.999).count(),
    }
}

fn write_wav(path: &Path, l: &[f32], r: &[f32]) -> std::io::Result<()> {
    let data_len = (l.len() * 4) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16_u32.to_le_bytes());
    b.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    b.extend_from_slice(&2_u16.to_le_bytes()); // stereo
    b.extend_from_slice(&(SR as u32).to_le_bytes());
    b.extend_from_slice(&(SR as u32 * 4).to_le_bytes());
    b.extend_from_slice(&4_u16.to_le_bytes());
    b.extend_from_slice(&16_u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for (a, c) in l.iter().zip(r) {
        for v in [a, c] {
            let s = (v.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
            b.extend_from_slice(&s.to_le_bytes());
        }
    }
    fs::File::create(path)?.write_all(&b)
}

fn main() -> std::process::ExitCode {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/demos");
    if let Err(e) = fs::create_dir_all(&dir) {
        eprintln!("cannot create {}: {e}", dir.display());
        return std::process::ExitCode::FAILURE;
    }
    // The click check must fire on a lone step in a smooth signal.
    let mut probe: Vec<f32> = (0..48_000).map(|i| 0.3 * (i as f32 * 0.02).sin()).collect();
    for v in probe.iter_mut().skip(24_000) {
        *v += 0.1;
    }
    if check(&probe, &probe).max_step < 0.05 {
        eprintln!("click detector does not fire");
        return std::process::ExitCode::FAILURE;
    }
    let mut ok = true;
    for clip in clips() {
        let (l, r) = render(&clip, true);
        let mut c = check(&l, &r);
        let (bl, br) = render(&clip, false);
        c.max_step = check(&bl, &br).max_step;
        let mut problems = Vec::new();
        if c.rms_db < -40.0 {
            problems.push("near silent");
        }
        if c.clipped > 0 || c.peak > 0.99 {
            problems.push("clips");
        }
        if c.max_step > 0.1 {
            problems.push("click");
        }
        let path = dir.join(format!("{}.wav", clip.name));
        if let Err(e) = write_wav(&path, &l, &r) {
            eprintln!("{}: {e}", path.display());
            ok = false;
        }
        println!(
            "{:<38} {:4.1} s  rms {:6.1} dB  peak {:.2}  click {:.3}  {}  - {}",
            clip.name,
            clip.seconds,
            c.rms_db,
            c.peak,
            c.max_step,
            if problems.is_empty() {
                "ok".to_string()
            } else {
                problems.join(", ")
            },
            clip.note
        );
        ok &= problems.is_empty();
    }
    println!("wrote {}", dir.display());
    if ok {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
