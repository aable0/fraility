//! Follow, Melt and re-catch, and that none of it changes the reverb while
//! it is off.

use super::*;
use crate::test_util::{peak, rms, spike, Noise, SR};
use crate::util::db_to_gain;

/// Four detuned saws through a hard tanh: a sustained fuzzed chord.
fn fuzzed(freqs: [f32; 4], start: usize, n: usize) -> Vec<f32> {
    (start..start + n)
        .map(|i| {
            let t = i as f32 / SR;
            let s: f32 = freqs.iter().map(|f| 2.0 * (t * f).fract() - 1.0).sum();
            // tanh as a rational function: no maths library in the input.
            let x = 2.0 * s;
            0.5 * (x * (27.0 + x * x) / (27.0 + 9.0 * x * x)).clamp(-1.0, 1.0)
        })
        .collect()
}

const A_MAJOR: [f32; 4] = [110.0, 164.8, 220.0, 277.2];

/// 20 s of everything the reverb could do before Follow: a chord, Freeze,
/// Play Over notes, unfreeze, Size and Tone moves, Shimmer, a reset while
/// frozen and Freeze armed over silence.
fn scripted_run() -> Vec<f32> {
    let mut r = LushReverb::new();
    r.initialize(SR);
    let mut out = Vec::new();
    let n = 20 * SR as usize;
    let mut pos = 0;
    let mut was_reset = false;
    while pos < n {
        let t = pos as f32 / SR;
        let playing = [
            (0.0, 1.5),
            (3.0, 4.0),
            (6.0, 9.5),
            (13.0, 13.5),
            (16.5, 18.5),
        ]
        .iter()
        .any(|(a, b)| t >= *a && t < *b);
        let p = ReverbParams {
            size: match t {
                t if t < 6.0 => 0.6,
                t if t < 8.0 => 0.1 + 0.4 * (t - 6.0),
                t if t < 15.0 => 0.9,
                _ => 0.2,
            },
            mix: 0.9,
            tone: if t < 7.0 { 0.5 } else { 0.8 },
            sway: 0.4,
            freeze: (1.5..5.5).contains(&t) || (9.5..14.5).contains(&t) || t >= 16.0,
            shimmer: if t < 8.0 { 0.0 } else { 0.7 },
            play_over: t < 13.25 || t >= 16.0,
            ..ReverbParams::NEUTRAL
        };
        if t >= 11.0 && !was_reset {
            was_reset = true;
            r.reset();
        }
        r.set_params(&p);
        let freqs = if t < 3.0 || t > 6.0 {
            A_MAJOR
        } else {
            [329.6, 392.0, 493.9, 587.3]
        };
        let len = 64.min(n - pos);
        let mut left = if playing {
            fuzzed(freqs, pos, len)
        } else {
            vec![0.0; len]
        };
        let mut right: Vec<f32> = left.iter().map(|v| 0.8 * v).collect();
        r.process_block(&mut left, &mut right);
        out.extend(left.into_iter().zip(right).flat_map(|(l, r)| [l, r]));
        pos += len;
    }
    out
}

/// The hash was recorded from the code before Follow existed. Never record it
/// again: a mismatch means old projects sound different.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "other maths libraries differ in the last digit"
)]
fn follow_off_is_bit_identical() {
    let hash = scripted_run()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, v| {
            (h ^ u64::from(v.to_bits())).wrapping_mul(0x0000_0100_0000_01b3)
        });
    assert_eq!(hash, 0xe631_324b_9936_4796, "got {hash:#018x}");
}

const FOLLOW: ReverbParams = ReverbParams {
    size: 0.6,
    mix: 1.0,
    tone: 0.5,
    sway: 0.3,
    freeze: true,
    follow: true,
    ..ReverbParams::NEUTRAL
};

/// Fuzzed chords, all as loud as each other.
const CHORDS: [[f32; 4]; 4] = [
    A_MAJOR,
    [87.3, 130.8, 174.6, 220.0],
    [98.0, 146.8, 196.0, 246.9],
    [82.4, 123.5, 164.8, 196.0],
];

/// Sine chords without a shared partial, far enough apart to be told apart
/// in a tank whose shortest line (40 ms) smears a tone over 25 Hz.
const LOW: [f32; 3] = [110.0, 164.8, 220.0];
const HIGH: [f32; 3] = [440.0, 554.4, 659.3];
const THIRD: [f32; 3] = [880.0, 1108.7, 1318.5];
/// Low ones, over which a click stands out.
const LOW_2: [f32; 3] = [130.8, 196.0, 293.7];
const LOW_3: [f32; 3] = [146.8, 246.9, 349.2];

fn secs(s: f32) -> usize {
    (s * SR) as usize
}

fn silence(s: f32) -> Vec<f32> {
    vec![0.0; secs(s)]
}

/// A sine chord with 10 ms edges, so the source itself never clicks.
fn sines(freqs: [f32; 3], s: f32, amp: f32) -> Vec<f32> {
    let n = secs(s);
    (0..n)
        .map(|i| {
            let edge = (i.min(n - 1 - i) as f32 / secs(0.01) as f32).min(1.0);
            let fade = edge * edge * (3.0 - 2.0 * edge);
            let tone: f32 = freqs
                .iter()
                .map(|f| (TAU * (f * i as f32 / SR).fract()).sin())
                .sum();
            amp * fade * tone
        })
        .collect()
}

/// `chord` for `held` seconds in a slot of `slot` seconds.
fn stab(chord: usize, held: f32, slot: f32) -> Vec<f32> {
    let mut out = fuzzed(CHORDS[chord % CHORDS.len()], 0, secs(held));
    out.resize(secs(slot), 0.0);
    out
}

struct Rig {
    r: LushReverb,
    p: ReverbParams,
    block: usize,
    /// Chord changes completed (the tanks swapped roles).
    changes: usize,
}

impl Rig {
    fn new(p: ReverbParams) -> Self {
        let mut r = LushReverb::new();
        r.initialize(SR);
        r.set_params(&p);
        Self {
            r,
            p,
            block: 64,
            changes: 0,
        }
    }

    /// Runs `src` (mono) with cues at these sample positions. Returns the left
    /// output.
    fn run(&mut self, src: &[f32], cues: &[usize]) -> Vec<f32> {
        self.run_stereo(src, cues).0
    }

    /// Sends the params every block, as the engine does.
    fn run_stereo(&mut self, src: &[f32], cues: &[usize]) -> (Vec<f32>, Vec<f32>) {
        let mut left = src.to_vec();
        let mut right = src.to_vec();
        for (b, (l, r)) in left
            .chunks_mut(self.block)
            .zip(right.chunks_mut(self.block))
            .enumerate()
        {
            let start = b * self.block;
            let mut now = ChordCues::NONE;
            for at in cues {
                if (start..start + l.len()).contains(at) {
                    now.push(at - start);
                }
            }
            self.r.set_params(&self.p);
            let held = self.r.held;
            self.r.process_block_cued(l, r, &now);
            self.changes += usize::from(self.r.held != held);
        }
        assert!(left.iter().chain(&right).all(|v| v.is_finite()));
        (left, right)
    }

    /// Level (dB) of both channels over the next `s` seconds of silence.
    fn level(&mut self, s: f32) -> f32 {
        let (left, right) = self.run_stereo(&silence(s), &[]);
        db(rms(&left).hypot(rms(&right)))
    }

    /// A chord that starts with a cue.
    fn chord(&mut self, src: &[f32]) -> Vec<f32> {
        self.run(src, &[0])
    }

    /// Freeze on over silence, then `freqs` fills the tank and locks.
    fn locked_on(p: ReverbParams, freqs: [f32; 3]) -> Self {
        let mut rig = Self::new(p);
        rig.chord(&sines(freqs, 2.0, 0.2));
        rig.run(&silence(0.5), &[]);
        assert_eq!(rig.r.freeze_state(), (false, true));
        rig
    }
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-12).log10()
}

/// Power at `f` Hz over `y`, Hann-windowed.
fn power_at(y: &[f32], f: f32) -> f64 {
    let (mut re, mut im) = (0.0_f64, 0.0_f64);
    let n = y.len() as f64;
    for (i, v) in y.iter().enumerate() {
        let hann = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n).cos();
        let phase = std::f64::consts::TAU * f64::from(f) * i as f64 / f64::from(SR);
        re += hann * f64::from(*v) * phase.cos();
        im += hann * f64::from(*v) * phase.sin();
    }
    (re * re + im * im) * 8.0 / (n * n)
}

/// Level (dB) of a tone. A tank holds it at its own modes, about 2 Hz apart,
/// so this adds up the 12 Hz around it.
fn tone_db(y: &[f32], f: f32) -> f32 {
    let power: f64 = (-12..=12).map(|k| power_at(y, f + 0.5 * k as f32)).sum();
    (10.0 * power.max(1e-30).log10()) as f32
}

/// How far the tones of chord `a` are above those of `b` together, in dB.
fn apart(y: &[f32], a: [f32; 3], b: [f32; 3]) -> f32 {
    let level = |chord: [f32; 3]| {
        let power: f32 = chord
            .map(|f| 10.0_f32.powf(0.1 * tone_db(y, f)))
            .iter()
            .sum();
        10.0 * power.max(1e-30).log10()
    };
    level(a) - level(b)
}

/// Levels (dB) of consecutive 100 ms windows.
fn windows(y: &[f32]) -> Vec<f32> {
    y.chunks_exact(secs(0.1)).map(|w| db(rms(w))).collect()
}

/// Lowest and highest window relative to the median window.
fn spread(levels: &[f32]) -> (f32, f32) {
    let mut sorted = levels.to_vec();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[sorted.len() / 2];
    (sorted[0] - median, sorted[sorted.len() - 1] - median)
}

fn assert_no_click(what: &str, y: &[f32]) {
    let (ratio, at) = spike(y);
    eprintln!("{what}: spike ratio {ratio:.2} at {:.3} s", at as f32 / SR);
    assert!(ratio < 2.0, "{what}: spike {ratio} at sample {at}");
}

#[test]
fn melt_seconds_spans_its_range() {
    assert!((melt_seconds(0.0) - 0.05).abs() < 1e-6);
    assert!((melt_seconds(0.6) - 1.2).abs() < 0.02);
    assert!((melt_seconds(1.0) - 10.0).abs() < 1e-3);
    assert!((melt_seconds(f32::NAN) - 0.05).abs() < 1e-6);
}

#[test]
fn follow_melts_to_the_new_chord() {
    let mut rig = Rig::locked_on(FOLLOW, LOW);
    let before = rig.run(&silence(1.0), &[]);
    assert!(apart(&before, LOW, HIGH) > 25.0);

    rig.chord(&sines(HIGH, 2.0, 0.2));
    assert!(!rig.r.live_layer_running(), "the change is not over");
    let after = rig.run(&silence(2.0), &[]);
    rig.run(&silence(8.0), &[]);
    let late = rig.run(&silence(2.0), &[]);
    let (now, then) = (apart(&after, HIGH, LOW), apart(&late, HIGH, LOW));
    let drift = db(rms(&late) / rms(&after));
    eprintln!("new over old: {now:.1} dB, 10 s later {then:.1} dB, drift {drift:.2} dB");
    assert!(now > 25.0 && then > 25.0, "{now} {then}");
    assert!(drift.abs() < 0.5, "{drift}");
}

/// From the first lock on every 100 ms window stays near the median, at any
/// Melt, for held chords and for short stabs.
#[test]
fn no_gap_and_no_jump() {
    for melt in [0.0, 0.6, 1.0] {
        for held in [2.0, 0.3] {
            let mut rig = Rig::new(ReverbParams { melt, ..FOLLOW });
            let mut y = rig.chord(&stab(0, held, 2.0));
            assert_eq!(rig.r.freeze_state(), (false, true));
            y.drain(..secs(1.7));
            for chord in 1..10 {
                y.extend(rig.chord(&stab(chord, held, 2.0)));
            }
            y.extend(rig.run(&silence(3.0), &[]));
            // (At Melt 1 the last one still runs.)
            let running = usize::from(rig.r.live_layer_running());
            assert_eq!(rig.changes + running, 9, "melt {melt} held {held}");
            let levels = windows(&y);
            let (low, high) = spread(&levels);
            eprintln!("melt {melt} held {held} s: {low:.1} .. {high:+.1} dB");
            assert!(
                low > -4.5 && high < 4.5,
                "melt {melt} held {held}: {levels:.1?}"
            );
        }
    }
}

/// A chord of another loudness melts in without a jump: the wall keeps its
/// level as far as the make-up gain reaches.
#[test]
fn louder_and_quieter_chords_keep_the_level() {
    for (melt, level) in [(0.0, 8.0), (0.0, -8.0), (0.6, 8.0), (0.6, -8.0)] {
        let mut rig = Rig::new(ReverbParams { melt, ..FOLLOW });
        rig.chord(&stab(0, 2.0, 2.0));
        let gain = 10.0_f32.powf(level / 20.0);
        let other: Vec<f32> = stab(1, 2.0, 4.0).iter().map(|v| v * gain).collect();
        let mut y = rig.run(&silence(1.0), &[]);
        y.extend(rig.chord(&other));
        assert_eq!(rig.changes, 1);
        let (low, high) = spread(&windows(&y));
        eprintln!("melt {melt}, {level:+} dB chord: {low:.1} .. {high:+.1} dB");
        assert!(low > -4.5 && high < 4.5, "{low} {high}");
    }
}

/// Beyond the reach of the make-up gain the wall sinks with the chord, but
/// gradually.
#[test]
fn a_much_quieter_chord_sinks_the_wall_gently() {
    let mut rig = Rig::new(ReverbParams {
        melt: 0.0,
        ..FOLLOW
    });
    rig.chord(&stab(0, 2.0, 2.0));
    let quiet: Vec<f32> = stab(1, 2.0, 5.0).iter().map(|v| v * 0.08).collect();
    let levels = windows(&rig.chord(&quiet));
    let step = levels
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    let sunk = levels[45] - levels[0];
    eprintln!("sunk by {sunk:.1} dB, at most {step:.1} dB per 100 ms");
    assert!((-14.0..-5.0).contains(&sunk), "{sunk}");
    assert!(step < 4.0, "{step}: {levels:.1?}");
}

/// Plays `chord` at `level_db` for 2 s and lets the change end.
fn play(rig: &mut Rig, chord: usize, level_db: f32) -> Vec<f32> {
    let gain = db_to_gain(level_db);
    let src: Vec<f32> = stab(chord, 2.0, 4.0).iter().map(|v| v * gain).collect();
    let y = rig.chord(&src);
    assert!(!rig.r.live_layer_running());
    y
}

/// A chord the make-up gain cannot bring all the way does not move the wall's
/// reference: the next normal one is back at the first one's level, also
/// after a host reset in between.
#[test]
fn a_quiet_chord_does_not_pull_the_wall_down_for_good() {
    for (melt, reset) in [(0.0, false), (0.6, false), (0.6, true)] {
        let mut rig = Rig::new(ReverbParams { melt, ..FOLLOW });
        play(&mut rig, 1, 0.0);
        let first = rig.level(4.0);
        play(&mut rig, 0, -15.0);
        let quiet = rig.level(4.0);
        if reset {
            rig.r.reset();
        }
        let y = play(&mut rig, 2, 0.0);
        let third = rig.level(4.0);
        // A loud one beyond the reach the other way does not lift it either.
        play(&mut rig, 3, 6.0);
        let last = rig.level(4.0);
        assert_eq!(rig.changes, 3);
        let step = windows(&y)
            .windows(2)
            .map(|w| w[1] - w[0])
            .fold(0.0, f32::max);
        eprintln!(
            "melt {melt}: quiet {:.1}, then {:+.1}, {:+.1} dB, at most {step:+.1} dB per 100 ms",
            quiet - first,
            third - first,
            last - first
        );
        assert!(quiet - first < -2.5, "the quiet chord was no test");
        assert!((third - first).abs() < 1.5, "{first} {third}");
        assert!((last - first).abs() < 1.5, "{first} {last}");
        assert!(step < 4.5, "jumped back by {step} dB");
        assert_no_click("back up", &y);
    }
}

/// Freeze locked onto something faint: an intro chord 18 dB down, or a noise
/// that was there before the playing. The first normal chord sets the level
/// anew, as loud as with a fresh Freeze.
#[test]
fn a_faint_first_wall_does_not_set_the_level() {
    let faint = |rig: &mut Rig, noise: Option<f32>| match noise {
        None => play(rig, 3, -18.0),
        // (`rms` of `Noise` is 0.577 of its amplitude.)
        Some(level) => {
            let src = Noise::new(5).block(secs(2.0), db_to_gain(level) / 0.577);
            rig.chord(&src)
        }
    };
    for melt in [0.0, 0.6, 0.8] {
        for noise in [None, Some(-50.0), Some(-40.0)] {
            let mut rig = Rig::new(ReverbParams { melt, ..FOLLOW });
            let mut fresh = Rig::new(ReverbParams { melt, ..FOLLOW });
            faint(&mut rig, noise);
            assert_eq!(rig.r.freeze_state(), (false, true));
            for chord in 0..3 {
                let mut y = play(&mut rig, chord, 0.0);
                play(&mut fresh, chord, 0.0);
                let off = rig.level(4.0) - fresh.level(4.0);
                y.truncate(secs(4.0));
                eprintln!("melt {melt}, noise {noise:?}, chord {chord}: {off:+.1} dB");
                assert!(off.abs() < 3.0, "chord {chord}: {off:+.1} dB");
                assert_no_click("after a faint wall", &y);
            }
            assert_eq!(rig.changes, 3);
        }
    }
}

/// The same with low sines, over which a click stands out, for chords that
/// end by themselves, by the next cue, or are held.
#[test]
fn a_new_reference_is_click_free() {
    for melt in [0.0, 0.3, 0.6, 1.0] {
        for (held, slot) in [(0.1, 2.5), (0.4, 0.4), (1.0, 2.5), (2.5, 3.0)] {
            let p = ReverbParams {
                sway: 0.0,
                melt,
                ..FOLLOW
            };
            let mut rig = Rig::new(p);
            rig.chord(&sines(LOW_2, 2.0, 0.2 * db_to_gain(-24.0)));
            let mut y = rig.run(&silence(0.5), &[]);
            for chord in [LOW, LOW_3] {
                y.extend(rig.chord(&sines(chord, held, 0.2)));
                y.extend(rig.run(&silence(slot - held), &[]));
            }
            y.extend(rig.run(&silence(1.0), &[]));
            assert_no_click(&format!("melt {melt}, held {held} s"), &y);
        }
    }
}

/// A chord cut short by the next cue sets the level anew as well: the quieter
/// one after it is brought up to it.
#[test]
fn a_chord_cut_short_can_be_the_new_reference() {
    let last = |faint: bool| {
        let mut rig = Rig::new(FOLLOW);
        if faint {
            play(&mut rig, 3, -18.0);
        }
        rig.chord(&stab(0, 0.6, 0.6));
        play(&mut rig, 1, -8.0);
        rig.level(4.0)
    };
    let off = last(true) - last(false);
    assert!(off.abs() < 3.0, "{off:+.1} dB");
}

/// So does one that Freeze off, for a moment, cuts short before its lock.
#[test]
fn a_new_reference_survives_a_freeze_toggle() {
    let mut fresh = Rig::new(FOLLOW);
    play(&mut fresh, 0, 0.0);
    let normal = fresh.level(4.0);
    let mut rig = Rig::new(FOLLOW);
    play(&mut rig, 3, -24.0);
    let mut y = rig.chord(&stab(0, 1.0, 1.0));
    rig.p.freeze = false;
    y.extend(rig.run(&silence(0.03), &[]));
    rig.p.freeze = true;
    y.extend(rig.run(&silence(1.0), &[]));
    assert_eq!((rig.changes, rig.r.freeze_state()), (1, (false, true)));
    let off = rig.level(4.0) - normal;
    assert!(off.abs() < 3.0, "{off:+.1} dB");
    assert_no_click("freeze off and on", &y);
}

/// Freeze off drops a stray capture, and is on again before that has faded:
/// locking the wall anew does not move the fading one's gain.
#[test]
fn freeze_back_on_during_a_dropped_capture_is_click_free() {
    let p = ReverbParams {
        sway: 0.0,
        melt: 0.0,
        ..FOLLOW
    };
    let mut rig = Rig::new(p);
    rig.chord(&sines(LOW_3, 2.0, 0.2 * db_to_gain(-18.0)));
    let mut y = Vec::new();
    for (chord, level, held, rest) in [
        (LOW, 0.0, 1.0, 0.3),
        (LOW_2, -24.0, 0.4, 0.3),
        (LOW_3, 0.0, 0.4, 0.3),
        (LOW, -8.0, 0.4, 0.3),
        (LOW_2, -24.0, 0.25, 0.0),
    ] {
        y.extend(rig.chord(&sines(chord, held, 0.2 * db_to_gain(level))));
        y.extend(rig.run(&silence(rest), &[]));
    }
    rig.p.freeze = false;
    y.extend(rig.run(&silence(0.03), &[]));
    assert!(matches!(&rig.r.spare, Spare::Melt(m) if m.is_dropping()));
    rig.p.freeze = true;
    y.extend(rig.run(&silence(0.5), &[]));
    assert_no_click("freeze back on", &y);
}

/// The old tank blew up during a capture: the new chord fades in at once, but
/// its lock still hands over the level gently.
#[test]
fn a_rushed_capture_still_settles() {
    let cue = Cue {
        age: 0,
        recatch: false,
    };
    let mut m = Melt::new(cue, 1);
    (m.wall, m.target) = (1.0, 1.0);
    let advance = |m: &mut Melt| m.advance(1e-6, secs(0.3) as u32);
    m.rush(secs(0.06) as u32);
    for _ in 0..secs(0.1) {
        assert!(!advance(&mut m));
    }
    assert_eq!(m.pos, 1.0);
    let before = m.gains(0.1);
    m.settle(secs(0.3) as u32);
    advance(&mut m);
    assert!((m.gains(0.1).1 - before.1).abs() < 1e-3);
    assert!((0..secs(0.31)).any(|_| advance(&mut m)), "never ends");
}

/// An accent is no new reference: up to 12 dB louder, a chord is brought to
/// the wall and the later ones keep to it.
#[test]
fn an_accent_does_not_move_the_wall() {
    let mut rig = Rig::new(FOLLOW);
    play(&mut rig, 1, -8.0);
    let wall = rig.level(4.0);
    for (chord, level) in [(1, 0.0), (2, -8.0), (1, 1.5), (3, -8.0)] {
        let y = play(&mut rig, chord, level);
        assert_no_click("accent", &y);
        let off = rig.level(4.0) - wall;
        eprintln!("chord {chord} at {level:+} dB: {off:+.1} dB");
        assert!(off.abs() < 1.5, "chord {chord} at {level} dB: {off:+.1} dB");
    }
    // The same chord more than 12 dB above it is one.
    let y = play(&mut rig, 1, 6.0);
    assert_no_click("new reference", &y);
    let off = rig.level(4.0) - wall;
    assert!((off - 14.0).abs() < 1.5, "{off:+.1} dB");
}

/// Freeze pressed over what is left of a tail: the first chord sets the
/// level, as loud as with a fresh Freeze, and the later ones keep to it.
#[test]
fn a_faint_tail_does_not_set_the_level() {
    let mut fresh = Rig::new(FOLLOW);
    play(&mut fresh, 0, 0.0);
    let normal = fresh.level(4.0);

    let mut rig = Rig::new(ReverbParams {
        freeze: false,
        ..FOLLOW
    });
    rig.run(&stab(0, 1.0, 1.0), &[]);
    while rig.level(0.1) > -46.0 {}
    rig.p.freeze = true;
    rig.run(&silence(0.2), &[]);
    assert_eq!(rig.r.freeze_state(), (false, true));
    let tail = rig.level(1.0);
    assert!((-52.0..-42.0).contains(&tail), "{tail}");
    // The third one is louder: by then the level is set.
    for (chord, level) in [(0, 0.0), (1, 0.0), (2, 6.0)] {
        let y = play(&mut rig, chord, level);
        assert_no_click("over a tail", &y);
        let off = rig.level(4.0) - normal;
        eprintln!("tail {tail:.0} dB, chord {chord}: {off:+.1} dB from a fresh Freeze");
        assert!(off.abs() < 3.0, "chord {chord}: {off}");
    }
    assert_eq!(rig.changes, 3);
}

/// Freeze pressed over a loud tail: a quieter first chord is brought up to it,
/// and that stays the level.
#[test]
fn a_loud_tail_sets_the_level() {
    let mut rig = Rig::new(ReverbParams {
        freeze: false,
        ..FOLLOW
    });
    rig.run(&stab(0, 2.0, 2.0), &[]);
    rig.p.freeze = true;
    rig.run(&silence(0.1), &[]);
    let wall = rig.level(4.0);
    for (chord, level) in [(1, -8.0), (2, 0.0), (3, 6.0)] {
        play(&mut rig, chord, level);
        let off = rig.level(4.0) - wall;
        assert!(off.abs() < 1.5, "chord {chord}: {off:+.1} dB");
    }
}

/// The old chord's gain reaches 0 without a corner: its slope never moves by
/// more than a small part of the fade's own. (A bare root ends at full slope.)
#[test]
fn the_old_chord_leaves_without_a_corner() {
    let step = 1.0 / (MELT_MIN_S * SR);
    for ratio in [0.1, 0.5, 1.0, 2.0, 8.0] {
        // The change ends by itself, or is cut short.
        for hurry_at in [None, Some(300)] {
            let cue = Cue {
                age: 0,
                recatch: false,
            };
            let mut m = Melt::new(cue, 1);
            (m.wall, m.target) = (1.0, 1.0);
            m.settle(secs(0.3) as u32);
            let mut old = vec![m.gains(ratio).0; 2];
            for i in 0..secs(1.0) {
                if hurry_at == Some(i) {
                    m.hurry(secs(0.06) as u32);
                }
                m.advance(step, secs(0.3) as u32);
                old.push(m.gains(ratio).0);
            }
            assert_eq!(old[old.len() - 1], 0.0);
            let worst = old
                .windows(3)
                .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs() / (FRAC_PI_2 * step))
                .fold(0.0, f32::max);
            eprintln!("new/old {ratio}, hurry {hurry_at:?}: {worst:.4} of the slope");
            assert!(worst < 0.05, "new/old {ratio}, hurry {hurry_at:?}: {worst}");
        }
    }
}

/// At every cue, lock, hurried change and unfreeze.
#[test]
fn changes_are_click_free() {
    for melt in [0.0, 0.6, 1.0] {
        let mut rig = Rig::locked_on(
            ReverbParams {
                sway: 0.0,
                melt,
                ..FOLLOW
            },
            LOW,
        );
        let mut y = rig.run(&silence(0.5), &[]);
        // A full change, one cut short by the next cue before its lock, one
        // after it, and a cue in the middle of a held chord.
        y.extend(rig.chord(&sines(LOW_2, 1.8, 0.2)));
        y.extend(rig.chord(&sines(LOW, 0.4, 0.2)));
        y.extend(rig.chord(&sines(LOW_3, 1.7, 0.2)));
        y.extend(rig.chord(&sines(LOW_2, 0.2, 0.2)));
        y.extend(rig.run(&silence(1.0), &[]));
        y.extend(rig.run(&sines(LOW, 2.0, 0.2), &[secs(0.7)]));
        y.extend(rig.run(&silence(0.5), &[]));
        // Freeze off at rest, on again, and off within a change.
        rig.p.freeze = false;
        y.extend(rig.run(&silence(0.5), &[]));
        rig.p.freeze = true;
        y.extend(rig.run(&silence(0.5), &[]));
        y.extend(rig.chord(&sines(LOW_2, 0.6, 0.2)));
        rig.p.freeze = false;
        y.extend(rig.run(&silence(0.02), &[]));
        rig.p.freeze = true;
        y.extend(rig.run(&silence(1.0), &[]));
        assert_eq!(rig.changes, 6, "melt {melt}");
        assert_no_click(&format!("melt {melt}"), &y);
    }
    // The wall's own chord again, as short stabs: nothing masks the lock.
    for melt in [0.0, 0.3] {
        for held in [0.06, 0.1, 0.2] {
            let mut rig = Rig::locked_on(
                ReverbParams {
                    sway: 0.0,
                    melt,
                    ..FOLLOW
                },
                LOW,
            );
            let mut y = rig.run(&silence(0.5), &[]);
            for _ in 0..4 {
                y.extend(rig.chord(&sines(LOW, held, 0.2)));
                y.extend(rig.run(&silence(0.9), &[]));
            }
            assert_eq!(rig.changes, 4, "melt {melt}, {held} s stabs");
            assert_no_click(&format!("melt {melt}, {held} s stabs"), &y);
        }
    }
}

/// Rooms (Size below 0.4) have fractional delays, which a lock rounds; a
/// capture has whole ones from the start, so nothing moves when it locks.
#[test]
fn room_sized_changes_are_click_free() {
    let mut rig = Rig::locked_on(
        ReverbParams {
            size: 0.2,
            sway: 0.0,
            melt: 0.0,
            ..FOLLOW
        },
        LOW,
    );
    let mut y = Vec::new();
    for chord in [LOW_2, LOW_3, LOW, LOW_3] {
        y.extend(rig.chord(&sines(chord, 0.16, 0.2)));
        let capture = &rig.r.tanks[1 - rig.r.held];
        assert!(capture.delay.iter().all(|d| d.fract() == 0.0));
        y.extend(rig.run(&silence(0.8), &[]));
        y.extend(rig.chord(&sines(chord, 1.8, 0.2)));
    }
    assert_no_click("room", &y);
}

#[test]
fn fast_chords_end_on_the_last_one() {
    let mut rig = Rig::locked_on(FOLLOW, LOW);
    rig.p.melt = 1.0;
    let mut y = Vec::new();
    for i in 0..12 {
        let freqs = [THIRD, LOW][i % 2];
        y.extend(rig.chord(&sines(freqs, 0.25, 0.2)));
    }
    y.extend(rig.chord(&sines(HIGH, 0.25, 0.2)));
    y.extend(rig.run(&silence(11.0), &[]));
    assert_no_click("fast chords", &y);
    let end = rig.run(&silence(2.0), &[]);
    let gap = apart(&end, HIGH, LOW).min(apart(&end, HIGH, THIRD));
    let levels = windows(&y);
    eprintln!(
        "last chord over the others: {gap:.1} dB, {:.1?}",
        spread(&levels)
    );
    assert!(gap > 25.0, "{gap}");
    assert_eq!(rig.r.freeze_state(), (false, true));
}

#[test]
fn quiet_or_empty_cue_keeps_the_old_chord() {
    // Nothing, a hum far below the wall, and one a cue can still come from.
    for level in [0.0, 0.2e-4, 0.2 * 0.02] {
        let mut rig = Rig::locked_on(FOLLOW, LOW);
        let before = rms(&rig.run(&silence(1.0), &[]));
        let y = rig.chord(&sines(HIGH, 3.0, level));
        assert_no_click("dropped capture", &y);
        let end = rig.run(&silence(1.0), &[]);
        assert!(!rig.r.live_layer_running(), "the capture was not dropped");
        assert!(apart(&end, LOW, HIGH) > 25.0, "level {level}");
        let change = db(rms(&end) / before);
        assert!(change.abs() < 1.0, "level {level}: {change} dB");
    }
}

#[test]
fn first_chord_while_armed_is_not_lost() {
    let mut rig = Rig::new(FOLLOW);
    rig.run(&silence(0.5), &[]);
    rig.chord(&sines(LOW, 0.5, 0.2));
    assert_eq!(rig.r.freeze_state(), (true, false), "the cue locked early");
    rig.run(&silence(1.5), &[]);
    assert_eq!(rig.r.freeze_state(), (false, true));
    let end = rig.run(&silence(1.0), &[]);
    assert!(rms(&end) > 0.01 && apart(&end, LOW, HIGH) > 25.0);
}

#[test]
fn second_chord_while_armed_melts() {
    let mut rig = Rig::new(FOLLOW);
    rig.chord(&sines(LOW, 0.6, 0.2));
    assert_eq!(rig.r.freeze_state(), (true, false));
    rig.chord(&sines(HIGH, 0.1, 0.2));
    assert_eq!(
        rig.r.freeze_state(),
        (false, true),
        "the cue did not lock it"
    );
    rig.run(&sines(HIGH, 2.0, 0.2), &[]);
    rig.run(&silence(0.5), &[]);
    let end = rig.run(&silence(1.0), &[]);
    assert!(rms(&end) > 0.01 && apart(&end, HIGH, LOW) > 25.0);
}

#[test]
fn freeze_off_mid_melt_keeps_the_new_chord() {
    let mut rig = Rig::locked_on(
        ReverbParams {
            size: 0.8,
            ..FOLLOW
        },
        LOW,
    );
    rig.p.melt = 1.0;
    let mut y = rig.chord(&sines(HIGH, 1.0, 0.2));
    rig.p.freeze = false;
    y.extend(rig.run(&silence(0.1), &[]));
    assert_eq!(rig.r.freeze_state(), (false, false));
    assert!(!rig.r.live_layer_running(), "the old chord is still there");
    let tail = rig.run(&silence(1.0), &[]);
    let gap = apart(&tail, HIGH, LOW);
    assert!(rms(&tail) > 0.01 && gap > 25.0, "{gap}");
    y.extend(tail);
    // It is the live reverb now: new input rings, and all of it decays.
    y.extend(rig.run(&sines(THIRD, 1.0, 0.2), &[]));
    let live = rig.run(&silence(1.0), &[]);
    assert!(tone_db(&live, THIRD[0]) > tone_db(&live, HIGH[0]));
    y.extend(live);
    assert_no_click("freeze off", &y);
}

/// The new tank holds a stray noise when Freeze goes off: the wall is what
/// stays and rings out, not the noise.
#[test]
fn freeze_off_during_a_stray_capture_keeps_the_wall() {
    // (This chord rings about 8 dB louder than the wall's at the same input.)
    for level_db in [-33.0, -39.0, -45.0] {
        let p = ReverbParams {
            size: 0.9,
            ..FOLLOW
        };
        let mut rig = Rig::locked_on(p, LOW);
        let wall = rig.level(1.0);
        rig.chord(&sines(HIGH, 1.0, 0.2 * db_to_gain(level_db)));
        rig.p.freeze = false;
        rig.run(&silence(0.1), &[]);
        let after = rig.level(0.5) - wall;
        assert!(after > -3.0, "{level_db} dB noise: {after:.1} dB");
        assert!(!rig.r.live_layer_running());
    }
}

/// Freeze off while a hurried change ends: the chord waiting for its tank is
/// off as well.
#[test]
fn freeze_off_cancels_a_waiting_capture() {
    let mut rig = Rig::locked_on(FOLLOW, LOW);
    rig.chord(&sines(HIGH, 0.5, 0.2));
    rig.chord(&sines(THIRD, 0.02, 0.2));
    rig.p.freeze = false;
    rig.run(&silence(0.1), &[]);
    assert_eq!(rig.changes, 1);
    assert!(!rig.r.live_layer_running(), "a capture started unfrozen");
    assert_eq!(rig.r.freeze_state(), (false, false));
}

/// Melt sets how long a change takes, from the cue to the old chord's end.
#[test]
fn melt_sets_the_length_of_a_change() {
    for melt in [0.6, 0.8, 1.0] {
        let mut rig = Rig::locked_on(ReverbParams { melt, ..FOLLOW }, LOW);
        let mut y = rig.chord(&sines(HIGH, 0.4, 0.2));
        while rig.changes == 0 && y.len() < secs(15.0) {
            y.extend(rig.run(&silence(64.0 / SR), &[]));
        }
        let took = y.len() as f32 / SR;
        // Half way through, both chords sound.
        let half = y.len() / 2;
        let middle = &y[half - half / 4..half + half / 4];
        let both = apart(middle, HIGH, LOW);
        eprintln!("melt {melt}: {took:.2} s, new over old half way {both:.1} dB");
        assert!((took / melt_seconds(melt) - 1.0).abs() < 0.02, "{took} s");
        assert!(both.abs() < 15.0, "{both}");
    }
}

/// The tank of an old chord with a make-up gain is as good as new for the
/// Play Over layer.
#[test]
fn a_used_tank_plays_over_at_full_level() {
    let over = |chords: &[f32]| {
        let mut rig = Rig::locked_on(
            ReverbParams {
                sway: 0.0,
                ..FOLLOW
            },
            LOW,
        );
        for gain in chords {
            rig.chord(&sines(HIGH, 1.8, 0.2 * gain));
            rig.run(&silence(1.0), &[]);
        }
        assert_eq!(rig.changes, chords.len());
        rig.p.follow = false;
        rig.p.play_over = true;
        let y = rig.run(&sines(THIRD, 2.0, 0.2), &[]);
        assert!(rig.r.live_layer_running());
        tone_db(&y[secs(1.0)..], THIRD[0])
    };
    let (fresh, used) = (over(&[]), over(&[0.3, 1.0]));
    assert!(
        (used - fresh).abs() < 0.5,
        "{fresh:.1} dB, used {used:.1} dB"
    );
}

/// The make-up gain is gone some time after Freeze: the reverb is as loud as
/// one that never froze.
#[test]
fn freeze_off_returns_the_make_up_gain() {
    let mut rig = Rig::locked_on(
        ReverbParams {
            sway: 0.0,
            ..FOLLOW
        },
        LOW,
    );
    rig.chord(&sines(HIGH, 2.0, 0.07));
    let make_up = db(rig.r.tanks[rig.r.held].gain.value());
    assert!(make_up > 3.0, "{make_up} dB");
    rig.p.freeze = false;
    let y = rig.run(&silence(1.0), &[]);
    assert_no_click("gain back to 1", &y);
    let mut fresh = Rig::new(rig.p);
    let src = sines(THIRD, 4.0, 0.2);
    rig.run(&silence(20.0), &[]);
    let level = |y: Vec<f32>| rms(&y[secs(3.0)..]);
    let (a, b) = (level(rig.run(&src, &[])), level(fresh.run(&src, &[])));
    assert!(db(a / b).abs() < 0.3, "{:.2} dB", db(a / b));
}

#[test]
fn follow_off_mid_melt_finishes() {
    let mut rig = Rig::locked_on(FOLLOW, LOW);
    rig.chord(&sines(HIGH, 0.5, 0.2));
    rig.p.follow = false;
    rig.run(&sines(HIGH, 1.5, 0.2), &[]);
    rig.run(&silence(0.5), &[]);
    let end = rig.run(&silence(1.0), &[]);
    assert!(apart(&end, HIGH, LOW) > 25.0);
    // Then Freeze is Freeze: a cue changes nothing, and Play Over works.
    rig.p.play_over = true;
    let over = rig.chord(&sines(THIRD, 2.0, 0.2));
    assert!(rig.r.live_layer_running());
    assert!(tone_db(&over, THIRD[0]) > -40.0);
    rig.run(&silence(25.0), &[]);
    let end = rig.run(&silence(1.0), &[]);
    assert!(apart(&end, HIGH, THIRD) > 25.0);
}

/// A host reset at any point of a change keeps a whole chord ringing at the
/// wall's level.
#[test]
fn reset_mid_melt_keeps_a_chord() {
    // Before the new chord's lock, during it, just after it and in a hurried
    // change: the newest chord that is locked stays.
    for (at, second, new_one) in [
        (0.5, false, false),
        (1.51, false, false),
        (1.6, false, true),
        (0.4, true, true),
    ] {
        let mut rig = Rig::locked_on(FOLLOW, LOW);
        let wall = rig.level(2.0);
        rig.chord(&sines(HIGH, at, 0.2));
        if second {
            rig.chord(&sines(THIRD, 0.04, 0.2));
        }
        rig.r.reset();
        assert!(rig.r.kept_frozen_tank());
        let y = rig.run(&silence(1.0), &[]);
        assert_eq!(rig.r.freeze_state(), (false, true));
        assert!(!rig.r.live_layer_running());
        let kept = apart(&y, HIGH, LOW);
        let change = rig.level(2.0) - wall;
        eprintln!("reset at {at} s: new over old {kept:.1} dB, level {change:+.1} dB");
        assert_eq!(kept > 0.0, new_one, "{at}: {kept}");
        assert!(
            kept.abs() > 25.0 && change.abs() < 4.5,
            "{at}: {kept} {change}"
        );
        // And the next chord still melts in.
        rig.chord(&sines(THIRD, 2.0, 0.2));
        let y = rig.run(&silence(1.0), &[]);
        assert!(apart(&y, THIRD, LOW).min(apart(&y, THIRD, HIGH)) > 25.0);
    }
    // Reset right after Freeze went off mid-change: nothing is kept.
    let mut rig = Rig::locked_on(FOLLOW, LOW);
    rig.chord(&sines(HIGH, 0.5, 0.2));
    rig.p.freeze = false;
    rig.run(&silence(0.01), &[]);
    rig.r.reset();
    assert_eq!(rms(&rig.run(&silence(0.5), &[])), 0.0);
}

/// Three chords, a hurried change, Freeze off and on, with the cues at odd
/// places in the blocks.
#[test]
fn follow_does_not_depend_on_block_size() {
    let mut src = sines(LOW, 2.0, 0.2);
    for (chord, held) in [(HIGH, 1.9), (THIRD, 0.4), (LOW, 0.9)] {
        src.extend(sines(chord, held, 0.2));
    }
    src.extend(silence(2.0));
    let cues = [0, 96_000, 187_201, 206_403];
    let run = |block: usize| {
        let mut rig = Rig::new(FOLLOW);
        rig.block = block;
        rig.run(&src, &cues)
    };
    let one = run(1);
    assert!(one == run(64), "1 and 64 differ");
    assert!(one == run(4_096), "1 and 4096 differ");
}

fn recatch(play_over: bool) {
    let mut rig = Rig::locked_on(
        ReverbParams {
            follow: false,
            play_over,
            ..FOLLOW
        },
        LOW,
    );
    assert!(!rig.r.recatch_pending());
    rig.r.request_recatch();
    assert!(rig.r.recatch_pending());
    rig.chord(&sines(HIGH, 2.0, 0.2));
    assert!(!rig.r.recatch_pending());
    rig.run(&silence(0.5), &[]);
    let caught = rig.run(&silence(1.0), &[]);
    assert!(apart(&caught, HIGH, LOW) > 25.0, "not caught");
    // Once only: the next cue is an ordinary note again.
    let over = rig.chord(&sines(THIRD, 2.0, 0.2));
    assert_eq!(rig.r.live_layer_running(), play_over);
    assert_eq!(tone_db(&over, THIRD[0]) > -40.0, play_over);
    rig.run(&silence(25.0), &[]);
    let end = rig.run(&silence(1.0), &[]);
    assert!(apart(&end, HIGH, THIRD) > 25.0, "caught twice");
}

#[test]
fn recatch_works_once_with_follow_off() {
    recatch(false);
}

#[test]
fn recatch_works_once_with_play_over_on() {
    recatch(true);
}

#[test]
fn freeze_off_clears_recatch() {
    let mut rig = Rig::locked_on(
        ReverbParams {
            follow: false,
            ..FOLLOW
        },
        LOW,
    );
    rig.r.request_recatch();
    rig.p.freeze = false;
    rig.run(&silence(0.01), &[]);
    assert!(!rig.r.recatch_pending());
}

/// An armed tank locking onto a chord has caught it; a host reset (pressing
/// play) in between does not lose the request.
#[test]
fn arming_clears_recatch_and_reset_keeps_it() {
    let p = ReverbParams {
        follow: false,
        ..FOLLOW
    };
    let mut rig = Rig::new(p);
    rig.r.request_recatch();
    rig.chord(&sines(LOW, 1.0, 0.2));
    assert_eq!(rig.r.freeze_state(), (true, false));
    assert!(rig.r.recatch_pending());
    rig.run(&sines(LOW, 1.0, 0.2), &[]);
    assert_eq!(rig.r.freeze_state(), (false, true));
    assert!(!rig.r.recatch_pending());

    rig.r.request_recatch();
    rig.r.reset();
    rig.run(&silence(0.1), &[]);
    assert!(rig.r.recatch_pending());
    rig.chord(&sines(HIGH, 2.0, 0.2));
    rig.run(&silence(0.5), &[]);
    assert!(apart(&rig.run(&silence(1.0), &[]), HIGH, LOW) > 25.0);
}

/// The layer leaves by a fade before its tank is reused, for Follow and for
/// a re-catch, and it is gone from the wall for good.
#[test]
fn play_over_tail_still_ringing_when_a_cue_comes_is_click_free() {
    for follow in [true, false] {
        let mut rig = Rig::locked_on(
            ReverbParams {
                follow: false,
                play_over: true,
                sway: 0.0,
                melt: 0.0,
                ..FOLLOW
            },
            LOW,
        );
        let mut y = rig.run(&sines(THIRD, 1.0, 0.3), &[]);
        assert!(rig.r.live_layer_running());
        rig.p.follow = follow;
        if !follow {
            rig.r.request_recatch();
        }
        y.extend(rig.run(&silence(0.3), &[]));
        assert!(rig.r.live_layer_running(), "the tail was cut");
        y.extend(rig.chord(&sines(HIGH, 2.0, 0.2)));
        y.extend(rig.run(&silence(0.5), &[]));
        assert_no_click("layer to capture", &y);
        let end = rig.run(&silence(1.0), &[]);
        let gap = apart(&end, HIGH, LOW).min(apart(&end, HIGH, THIRD));
        assert!(gap > 25.0, "follow {follow}: {gap}");
    }
}

/// Freeze off just after a cue that made the layer leave: the capture is off,
/// so the layer comes back instead of staying mute.
#[test]
fn freeze_off_while_the_layer_leaves_brings_it_back() {
    let mut rig = Rig::locked_on(
        ReverbParams {
            follow: false,
            play_over: true,
            ..FOLLOW
        },
        LOW,
    );
    let mut y = rig.run(&sines(HIGH, 1.0, 0.3), &[]);
    rig.r.request_recatch();
    y.extend(rig.run(&silence(0.03), &[0]));
    rig.p.freeze = false;
    y.extend(rig.run(&silence(0.1), &[]));
    rig.p.freeze = true;
    y.extend(rig.run(&silence(0.3), &[]));
    assert_no_click("layer back", &y);
    let over = rig.run(&sines(THIRD, 1.0, 0.3), &[]);
    let level = tone_db(&over[secs(0.5)..], THIRD[0]);
    assert!(level > -40.0, "Play Over is mute: {level:.1} dB");
}

/// With Follow on, Play Over does nothing: a note without a cue stays out.
#[test]
fn follow_overrides_play_over() {
    let mut rig = Rig::locked_on(
        ReverbParams {
            play_over: true,
            ..FOLLOW
        },
        LOW,
    );
    rig.run(&sines(HIGH, 1.0, 0.2), &[]);
    assert!(!rig.r.live_layer_running());
}

/// A tank that blows up clears itself; the other one carries on.
#[test]
fn a_blown_tank_leaves_the_other_sounding() {
    for new_one in [false, true] {
        let mut rig = Rig::locked_on(FOLLOW, LOW);
        let wall = rig.level(2.0);
        rig.p.melt = 1.0;
        rig.chord(&sines(HIGH, 1.0, 0.2));
        let tank = if new_one { 1 - rig.r.held } else { rig.r.held };
        rig.r.tanks[tank].damp[3] = f32::NAN;
        for _ in 0..12 {
            rig.run(&sines(HIGH, 0.1, 0.2), &[]);
        }
        rig.run(&silence(0.5), &[]);
        let end = rig.run(&silence(1.0), &[]);
        let gap = apart(&end, HIGH, LOW);
        let change = rig.level(2.0) - wall;
        eprintln!("new blown {new_one}: new over old {gap:.1} dB, level {change:+.1} dB");
        assert_eq!(gap < -25.0, new_one, "{gap}");
        assert!(gap.abs() > 25.0 && change.abs() < 3.0, "{gap} {change}");
    }
}

/// 94 changes at random times, to chords of random length and loudness, at
/// the settings that hold the most energy. Every wall is matched to the one
/// before it, so an error that adds up would show.
#[test]
fn two_minutes_of_changes_stay_stable() {
    let mut rig = Rig::new(ReverbParams {
        size: 1.0,
        tone: 1.0,
        shimmer: 1.0,
        melt: 0.4,
        ..FOLLOW
    });
    let mut dice = Noise::new(5);
    let mut within = |lo: f32, hi: f32| lo + (hi - lo) * 0.5 * (dice.next() + 1.0);
    let mut y = rig.chord(&stab(0, 2.0, 2.0));
    y.drain(..secs(1.7));
    for chord in 1..95 {
        let slot = within(0.3, 2.7);
        let gain = db_to_gain(within(-4.0, 4.0));
        let src = stab(chord, slot * within(0.3, 1.0), slot);
        y.extend(rig.chord(&src.iter().map(|v| v * gain).collect::<Vec<_>>()));
    }
    assert!(
        y.len() > secs(120.0) && peak(&y) < 2.0,
        "{} {}",
        y.len(),
        peak(&y)
    );
    assert!(rig.changes >= 90, "only {} changes", rig.changes);
    let tens: Vec<f32> = y.chunks_exact(secs(10.0)).map(|w| db(rms(w))).collect();
    let mean = |w: &[f32]| w.iter().sum::<f32>() / w.len() as f32;
    let creep = mean(&tens[tens.len() - 3..]) - mean(&tens[..3]);
    let (low, high) = spread(&windows(&y));
    eprintln!(
        "every 10 s {tens:.1?}, creep {creep:.2} dB, windows {low:.1} .. {high:+.1} dB, tank peak {}",
        rig.r.tank_peak
    );
    assert!(creep.abs() < 1.0, "creep {creep}: {tens:.2?}");
    assert!(low > -4.5 && high < 4.5, "{low} {high}");
    assert!(rig.r.tank_peak < TANK_KNEE, "tank peak {}", rig.r.tank_peak);
}

/// Only one tank runs unless a chord is changing.
#[test]
fn one_tank_runs_between_changes() {
    let mut rig = Rig::locked_on(FOLLOW, LOW);
    assert!(!rig.r.live_layer_running());
    rig.chord(&sines(HIGH, 0.5, 0.2));
    assert!(rig.r.live_layer_running());
    rig.run(&silence(1.5), &[]);
    assert!(!rig.r.live_layer_running());
}
