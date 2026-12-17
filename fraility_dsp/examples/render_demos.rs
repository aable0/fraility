//! Renders short demo clips of the Wall Engine (synth chord, freeze,
//! textures, motion presets) into `target/demos/` as 16-bit stereo WAVs.
//!
//! `cargo run --release -p fraility_dsp --example render_demos`
//!
//! Each clip is checked for silence, clipping and clicks; a failed check is
//! printed and makes the run exit with an error.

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

struct Clip {
    name: &'static str,
    note: &'static str,
    seconds: f32,
    /// Engine params at time `t` (seconds).
    params: Box<dyn Fn(f32) -> EngineParams>,
    /// Chord held over `[start, end)` seconds, re-struck at each start.
    chords: Vec<(f32, f32, [u8; 5])>,
}

fn base() -> EngineParams {
    let mut p = EngineParams::default();
    p.reverb.size = 0.7;
    p.reverb.mix = 0.55;
    p.reverb.sway = 0.4;
    p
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
        },
        Clip {
            name: "02_frozen_grain_cloud",
            note: "Grain 70 %, default size/density/pitch: the frozen chord moves",
            seconds: 14.0,
            params: tx(|t| t.grain = 0.7),
            chords: held(3.0),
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
    synth.set_params(&SynthParams::default());
    let mut engine = WallEngine::new();
    engine.initialize(SR, BLOCK);
    let n = (clip.seconds * SR) as usize;
    let (mut out_l, mut out_r) = (vec![0.0; n], vec![0.0; n]);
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
        if want != on {
            if let Some(old) = on {
                old.iter().for_each(|k| synth.note_off(*k));
            }
            if let Some(new) = want {
                new.iter().for_each(|k| synth.note_on(*k, 0.8));
            }
            on = want;
        }
        synth.render(0, len);
        let (l, r) = (&mut out_l[pos..pos + len], &mut out_r[pos..pos + len]);
        synth.mix_into(l, r);
        let inputs = BlockInputs {
            drop_tap: Some(synth.drop_tap(synth::DropSource::DrySynth, len)),
            notes: HeldNotes::from_notes(synth.sounding_notes(), 0),
            sub: Some(synth.sub_bus(len)),
            sidechain: None,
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
