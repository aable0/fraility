//! Lush Reverb: a dense stereo 8-line FDN hall with input diffusion,
//! in-loop damping, Sway (modulated delay reads), an octave Shimmer, small
//! rooms, a lossless Freeze and a Play Over layer.
//!
//! Freeze ramps feedback to exactly 1.0, bypasses damping, mutes the tank
//! input and takes in-loop modulation to zero so every loop read is an
//! integer tap. With the orthogonal Hadamard matrix the frozen loop is then
//! lossless. While frozen, Sway moves to the output taps so the wall keeps
//! its warble without decaying.
//!
//! Freeze on a tank that is not clearly audible (a project loaded with
//! Freeze on, or Freeze pressed over silence or an inaudible tail) is
//! *armed*: the reverb runs normally until the tank has stayed above
//! `AUDIBLE_TANK` for `ARM_FILL_MS`, then it locks. A host `reset()` while fully
//! frozen keeps the tank, so a transport restart does not lose the wall.
//!
//! **Rooms.** From Size 0.4 up the loop and diffuser lengths are fixed (40 to
//! 100 ms lines). Below 0.4 they shrink together, down to 15 % at Size 0 (a
//! small room whose first reflections arrive after about 6 ms). The delays
//! glide at a limited rate (a slight pitch bend while Size moves, never a
//! jump). A frozen tank latches its delays to whole samples, so Freeze stays
//! lossless at any Size.
//!
//! **Shimmer.** Each tank's wet output goes through an octave-up pitch
//! shifter (two Hann-windowed taps) and back into that tank's input. Every
//! pass moves energy one octave up, where the shimmer path's lowpass and the
//! damping end it, so the cascade blooms and cannot run away; the return also
//! backs off as the tank gets loud. The shifter's input is band-limited below
//! a quarter of the sample rate, so no doubled partial folds back down into a
//! closed loop (even at Tone 1 without Sway, the tail always decays). A
//! frozen tank takes no shimmer (it cannot lose energy), so Freeze holds
//! whatever shimmer has bloomed.
//!
//! **Play Over.** While frozen, new input goes to a second, live tank instead
//! of being muted. It runs only while it is fed or still ringing (then it
//! sleeps, costing nothing). Leaving Freeze closes its input as the first tank
//! reopens, and its tail rings out. Reset keeps the frozen tank and clears the
//! live one.
//!
//! **Follow.** While frozen, a cue ("a new chord starts here", see `follow.rs`)
//! opens the spare tank to the input (the *capture*). It locks 1.5 s later, or
//! once the playing stops, and the wall melts from the old chord to the new
//! one: the new tank fades in over the Melt time and the old one leaves only
//! as fast as the new one replaces its power. A make-up gain, kept for as long
//! as the new tank stays frozen, holds the wall at one reference loudness, set
//! by the first chord (see `Reference`). Then
//! the tanks swap roles and the old one is cleared, so between changes one
//! tank runs. A cue during a change hurries it to its end first. A re-catch is
//! Follow for a single cue. Follow and Play Over share the spare tank, so Play
//! Over has no effect while Follow is on.

use crate::biquad::{Biquad, Coeffs};
use crate::follow::ChordCues;
use crate::params::ReverbParams;
use crate::util::{
    flush_denormal, lowpass_coeff, ms_to_samples, param01, sanitize, DelayLine, Ramp, Smoother,
};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

const N: usize = 8;
/// FDN line lengths at 48 kHz (mutually prime, ~40-100 ms).
const LINE_LENGTHS_48K: [f32; N] = [
    1931.0, 2251.0, 2671.0, 3083.0, 3511.0, 3907.0, 4373.0, 4831.0,
];
/// Input diffuser lengths at 48 kHz, per channel.
const DIFFUSER_LENGTHS_48K: [[f32; 4]; 2] =
    [[229.0, 383.0, 541.0, 811.0], [241.0, 397.0, 557.0, 827.0]];
const DIFFUSER_GAIN: f32 = 0.6;
/// Sway LFO rates per line (Hz).
const LFO_RATES: [f32; N] = [0.11, 0.17, 0.23, 0.31, 0.43, 0.53, 0.67, 0.83];
/// Maximum Sway depth at 48 kHz, in samples.
const MAX_SWAY_48K: f32 = 12.0;
const OUT_SIGN_L: [f32; N] = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
const OUT_SIGN_R: [f32; N] = [1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0];
const INPUT_SCALE: f32 = 0.5;
const OUTPUT_SCALE: f32 = 0.45;
/// Tank writes are an exact identity up to the knee, then saturate softly
/// towards the limit. Compensated material stays well under the knee, so
/// Freeze stays lossless.
const TANK_KNEE: f32 = 6.0;
const TANK_LIMIT: f32 = 16.0;
/// An armed Freeze locks once the tank has stayed audible this long.
const ARM_FILL_MS: f32 = 1_500.0;
/// Mean-square tank level (-65 dB) that counts as clearly audible: a
/// -50 dBFS passage fills the tank to about -52 dB, hum or a noise floor at
/// -80 dBFS to about -82 dB. Freeze locks only onto a tank above this.
const AUDIBLE_TANK: f32 = 3.162_277_7e-7;
/// Mean-square tank level below which the tank counts as empty (-100 dB).
const TANK_EMPTY: f32 = 1.0e-10;
const TANK_LEVEL_MS: f32 = 50.0;
const INPUT_LIMIT: f32 = 64.0;
const SMOOTH_MS: f32 = 30.0;
/// Reference frequencies (Hz) for the tank energy compensation.
const COMP_FREQS: [f32; 3] = [150.0, 600.0, 2_400.0];
/// Loop energy gain is capped here so the compensation stays finite.
const COMP_MAX_LOOP: f32 = 0.9999;
const COMP_EXPONENT: f32 = 0.75;
/// Brings the compensated wet level up to about the input level (+3 dB).
const COMP_MAKEUP: f32 = 1.412_537_5;
const FREEZE_FADE_MS: f32 = 30.0;
const RT60_MIN: f32 = 0.25;
const RT60_MAX: f32 = 60.0;
/// Sizes from here up keep the full line lengths.
const ROOM_FULL_SIZE: f32 = 0.4;
/// Line and diffuser length scale at Size 0.
const ROOM_MIN_SCALE: f32 = 0.15;
/// Fastest change of the longest loop delay while Size moves (samples per
/// sample, a pitch bend of at most 6 %). The other delays move in proportion.
const ROOM_RATE: f32 = 0.06;
/// Tank gains are recomputed this often while the delays glide.
const ROOM_UPDATE: u32 = 32;
/// Shimmer: pitch shifter window, return gain at 100 % and its filters.
const SHIMMER_WINDOW_MS: f32 = 60.0;
const SHIMMER_GAIN: f32 = 0.55;
const SHIMMER_HP_HZ: f32 = 150.0;
const SHIMMER_LP_HZ: f32 = 6_000.0;
/// Shimmer anti-alias lowpass: corner as a share of the sample rate, capped.
const SHIMMER_AA_FS: f32 = 0.19;
const SHIMMER_AA_MAX_HZ: f32 = 10_000.0;
const BUTTERWORTH4_Q: [f32; 2] = [0.541_196_1, 1.306_563];
/// The shimmer return is scaled by `1 / (1 + SHIMMER_GUARD * tank level)`.
const SHIMMER_GUARD: f32 = 2.0;
/// Play Over (and Shimmer amount) fades.
const LAYER_FADE_MS: f32 = 30.0;
/// Melt time range, seconds.
const MELT_MIN_S: f32 = 0.05;
const MELT_MAX_S: f32 = 10.0;
/// A capture locks this long after its cue...
const CAPTURE_MS: f32 = 1_500.0;
/// ...or once the input has fallen 30 dB below its peak, but not before this.
/// Cues closer together than this are one chord.
const CAPTURE_MIN_MS: f32 = 150.0;
const CAPTURE_OVER: f32 = 0.031_622_776;
/// Release of the input follower that watches for that fall.
const INPUT_FOLLOW_MS: f32 = 10.0;
/// After the lock the new chord takes over the wall's full level in this time.
const SETTLE_MS: f32 = 300.0;
/// Time for a change cut short by the next cue or by Freeze off, for a dropped
/// capture and for a Play Over layer that has to leave.
const HURRY_MS: f32 = 60.0;
/// Limit of the make-up gain either way (9 dB), as a power ratio.
const MAKE_UP_MAX: f32 = 7.943_282;
/// A capture this far below the wall (-20 dB, power) is a stray noise, not a
/// chord: even with the make-up gain the wall would all but vanish.
const STRAY_CAPTURE: f32 = 0.01;
/// A chord this far above the reference (12 dB, power) shows that the reference
/// was wrong: noise or a faint tail, not playing. The synth's whole velocity
/// range is about 10.5 dB, so an accent stays below it.
const NEW_REFERENCE: f32 = 15.848_932;
/// The old chord's gain is the root of the power left to it, which would end
/// in a corner (a click); this rounds it off.
const LEAVE_ROUND: f32 = 0.2;
/// Averaging time of a tank's loudness while it runs and once it is locked.
const METER_LIVE_MS: f32 = 50.0;
const METER_LOCKED_MS: f32 = 1_000.0;

/// RT60 decay time in seconds for a Size / Decay value in `0..=1`
/// (0.25 s up to 60 s, exponential). Used by the plugins to display Size.
pub fn rt60_for_size(size: f32) -> f32 {
    RT60_MIN * (RT60_MAX / RT60_MIN).powf(param01(size))
}

/// Inverse of [`rt60_for_size`]; RT60 values outside 0.25..60 s are clamped.
pub fn size_for_rt60(rt60_s: f32) -> f32 {
    if !rt60_s.is_finite() {
        return 0.5;
    }
    let rt = rt60_s.clamp(RT60_MIN, RT60_MAX);
    (rt / RT60_MIN).ln() / (RT60_MAX / RT60_MIN).ln()
}

/// Melt time in seconds for a Melt value in `0..=1` (0.05 s up to 10 s,
/// exponential). Used by the plugins to display Melt.
pub fn melt_seconds(melt: f32) -> f32 {
    MELT_MIN_S * (MELT_MAX_S / MELT_MIN_S).powf(param01(melt))
}

/// Line and diffuser length scale for a Size: 0.15 at 0, exponential up to
/// exactly 1 at 0.4 and above.
pub fn room_scale(size: f32) -> f32 {
    let size = param01(size);
    if size >= ROOM_FULL_SIZE {
        1.0
    } else {
        ROOM_MIN_SCALE * (1.0 / ROOM_MIN_SCALE).powf(size / ROOM_FULL_SIZE)
    }
}

/// Moves `cur` towards `target` by at most `step`. Returns whether it moved.
#[inline]
fn slew(cur: &mut f32, target: f32, step: f32) -> bool {
    let d = target - *cur;
    if d == 0.0 {
        return false;
    }
    *cur = if d.abs() <= step {
        target
    } else {
        *cur + step.copysign(d)
    };
    true
}

#[derive(Debug, Clone, Default)]
struct Allpass {
    line: DelayLine,
    /// Full-size delay and the current (gliding) delay, samples.
    base: f32,
    delay: f32,
}

impl Allpass {
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let d = self.delay - 1.0;
        let delayed = if d.fract() == 0.0 {
            self.line.tap(d.max(0.0) as usize)
        } else {
            self.line.tap_linear(d)
        };
        let w = flush_denormal(x + DIFFUSER_GAIN * delayed);
        self.line.push(w);
        delayed - DIFFUSER_GAIN * w
    }
}

/// Octave-up pitch shifter: two taps sweep a delay line at double speed,
/// each faded by a Hann window, half a window apart (the windows sum to 1).
///
/// The line input is band-limited first (4th-order lowpass well below a
/// quarter of the sample rate): doubled content above `fs / 4` would fold
/// back below Nyquist, and the folded frequencies form closed loops (one at
/// `fs / 3`) through which a bright, unmodulated tank could ring forever.
#[derive(Debug, Clone, Default)]
struct Shifter {
    lines: [DelayLine; 2],
    aa: [[Biquad; 2]; 2],
    phase: f32,
    hp: [f32; 2],
    lp: [f32; 2],
    active: bool,
}

impl Shifter {
    fn clear(&mut self) {
        for l in &mut self.lines {
            l.clear();
        }
        self.phase = 0.0;
        self.hp = [0.0; 2];
        self.lp = [0.0; 2];
        for b in self.aa.iter_mut().flatten() {
            b.reset();
        }
        self.active = false;
    }

    #[inline]
    fn process(&mut self, x: [f32; 2], c: &ShimmerCoeffs) -> [f32; 2] {
        self.active = true;
        let mut phase = self.phase + c.inc;
        if phase >= 1.0 {
            phase -= 1.0;
        }
        self.phase = phase;
        let p2 = if phase >= 0.5 {
            phase - 0.5
        } else {
            phase + 0.5
        };
        let (s1, s2) = ((PI * phase).sin(), (PI * p2).sin());
        let (g1, g2) = (s1 * s1, s2 * s2);
        let (d1, d2) = (c.window * (1.0 - phase), c.window * (1.0 - p2));
        let mut out = [0.0; 2];
        for (k, o) in out.iter_mut().enumerate() {
            let (Some(line), Some(xk), Some(aa)) =
                (self.lines.get_mut(k), x.get(k), self.aa.get_mut(k))
            else {
                continue;
            };
            let mut v = *xk;
            for b in aa.iter_mut() {
                v = b.process(v);
            }
            line.push(v);
            let y = g1 * line.tap_linear(d1) + g2 * line.tap_linear(d2);
            // Highpass (one-pole, by subtracting its lowpass) then lowpass.
            let hp = &mut self.hp[k];
            *hp = flush_denormal(y + c.hp * (*hp - y));
            let h = y - *hp;
            let lp = &mut self.lp[k];
            *lp = flush_denormal(h + c.lp * (*lp - h));
            *o = *lp;
        }
        out
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct ShimmerCoeffs {
    window: f32,
    inc: f32,
    hp: f32,
    lp: f32,
}

/// Running mean of a power over the last `cap` samples or so.
#[derive(Debug, Clone, Copy, Default)]
struct Meter {
    mean: f32,
    n: u32,
}

impl Meter {
    #[inline]
    fn tick(&mut self, power: f32, cap: u32) {
        self.n = (self.n + 1).min(cap.max(1));
        self.mean = flush_denormal(self.mean + (power - self.mean) / self.n as f32);
    }
}

/// One FDN tank with its own delays, decay gains, level and shimmer.
#[derive(Debug, Clone)]
struct Tank {
    lines: [DelayLine; N],
    damp: [f32; N],
    lfo_phase: [f32; N],
    /// Loop read delay per line (`length - 1` at full size), gliding.
    delay: [f32; N],
    /// Latched whole-sample delays while frozen.
    hold: Option<[f32; N]>,
    gains: [f32; N],
    /// Injection gain that keeps the steady-state wet level near the input.
    comp: f32,
    /// The delays moved since the gains were computed.
    stale: bool,
    /// Smoothed mean square of the loop reads.
    level: f32,
    shimmer: Shifter,
    /// Last wet output (the shimmer's input), before `OUTPUT_SCALE`.
    wet: [f32; 2],
    /// 1 while locked by Freeze, 0 while running.
    freeze: Ramp,
    /// Output gain: Follow's make-up gain while locked, else 1.
    gain: Ramp,
    /// Mean square of `wet` (measured for a while after a lock, and during a
    /// capture).
    loudness: Meter,
}

impl Default for Tank {
    fn default() -> Self {
        Self {
            lines: Default::default(),
            damp: [0.0; N],
            lfo_phase: [0.0; N],
            delay: [0.0; N],
            hold: None,
            gains: [0.0; N],
            comp: 0.0,
            stale: false,
            level: 0.0,
            shimmer: Shifter::default(),
            wet: [0.0; 2],
            freeze: Ramp::new(0.0),
            gain: Ramp::new(1.0),
            loudness: Meter::default(),
        }
    }
}

impl Tank {
    fn clear(&mut self) {
        for line in &mut self.lines {
            line.clear();
        }
        self.damp = [0.0; N];
        self.level = 0.0;
        self.wet = [0.0; 2];
        self.loudness = Meter::default();
        self.shimmer.clear();
        for (i, phase) in self.lfo_phase.iter_mut().enumerate() {
            *phase = i as f32 / N as f32;
        }
    }

    /// Clears the tank and hands it back unlocked at unity gain.
    fn vacate(&mut self) {
        self.clear();
        self.hold = None;
        self.freeze.snap(0.0);
        self.gain.snap(1.0);
    }

    fn lock(&mut self, len: u32) {
        self.freeze.set_target(1.0, len);
        self.hold = Some(self.delay.map(f32::round));
        // A gain on its way back to 1 stays where it is.
        self.gain.snap(self.gain.value());
    }

    /// Runs again, and the make-up gain goes.
    fn unlock(&mut self, freeze_len: u32, gain_len: u32) {
        self.freeze.set_target(0.0, freeze_len);
        self.hold = None;
        self.gain.set_target(1.0, gain_len);
    }

    fn is_locked(&self) -> bool {
        self.freeze.value() >= 1.0 && self.freeze.target() >= 1.0
    }

    #[inline]
    fn power(&self) -> f32 {
        0.5 * (self.wet[0] * self.wet[0] + self.wet[1] * self.wet[1])
    }

    /// Loudness of this tank in the wall.
    #[inline]
    fn wall_loudness(&self) -> f32 {
        let gain = self.gain.value();
        self.loudness.mean * gain * gain
    }

    /// Glides the delays towards `base * scale` (or the latched delays).
    /// Returns whether any moved.
    #[inline]
    fn follow(&mut self, base: &[f32; N], scale: f32, step: f32) -> bool {
        let mut moved = false;
        for (i, d) in self.delay.iter_mut().enumerate() {
            let target = match &self.hold {
                Some(h) => h[i],
                None => base[i] * scale,
            };
            moved |= slew(d, target, step * base[i] / base[N - 1]);
        }
        self.stale |= moved;
        moved
    }

    fn snap(&mut self, base: &[f32; N], scale: f32) {
        if self.hold.is_none() {
            for (d, b) in self.delay.iter_mut().zip(base) {
                *d = b * scale;
            }
        }
        self.stale = true;
    }

    fn update_gains(&mut self, rt60: f32, sample_rate: f32, damp_coeff: f32) {
        let denom = rt60 * sample_rate;
        for (g, d) in self.gains.iter_mut().zip(self.delay) {
            *g = 10.0_f32.powf(-3.0 * (d + 1.0) / denom).min(1.0);
        }
        self.update_comp(sample_rate, damp_coeff);
        self.stale = false;
    }

    /// Steady-state tank energy gain for noise-like input, averaged over a
    /// few reference frequencies: per line and frequency it is
    /// `1 / (1 - (g |D(f)|)^2)` with `D` the in-loop damping filter.
    fn update_comp(&mut self, sample_rate: f32, a: f32) {
        let mut energy = 0.0;
        for f in COMP_FREQS {
            let w = TAU * f / sample_rate;
            let h2 = (1.0 - a) * (1.0 - a) / (1.0 - 2.0 * a * w.cos() + a * a);
            for g in self.gains {
                let loop2 = (g * g * h2).min(COMP_MAX_LOOP);
                energy += 1.0 / (1.0 - loop2);
            }
        }
        energy /= (COMP_FREQS.len() * N) as f32;
        // The full `1/sqrt(energy)` over-corrects real material: in-loop
        // interpolation (Sway) and Tone shed extra highs at long sizes.
        // Tuned on a fuzzed chord (see the level test). Bright broadband
        // material (white noise) comes out 2..7.6 dB low at long sizes.
        let comp = if energy.is_finite() && energy > 1.0 {
            energy.powf(-0.5 * COMP_EXPONENT)
        } else {
            1.0
        };
        self.comp = comp * COMP_MAKEUP;
    }

    /// One sample: `inject` is added to the line writes. Returns the wet
    /// (before `OUTPUT_SCALE`), or `None` if the loop blew up (then cleared).
    #[inline]
    fn tick(&mut self, inject: [f32; 2], k: &TickCtl, lfo_inc: &[f32; N]) -> Option<[f32; 2]> {
        let frozen = k.frozen;
        let loop_depth = k.depth * (1.0 - frozen);
        let damp = k.damp * (1.0 - frozen);
        let mut fb = [0.0_f32; N];
        let mut wet = [0.0_f32; 2];
        let mut level = 0.0;
        for i in 0..N {
            let mut phase = self.lfo_phase[i] + lfo_inc[i];
            if phase >= 1.0 {
                phase -= 1.0;
            }
            self.lfo_phase[i] = phase;
            let lfo = if k.depth > 0.0 {
                (TAU * phase).sin()
            } else {
                0.0
            };

            let line = &self.lines[i];
            let base = self.delay[i];
            let loop_read = if loop_depth > 0.0 || base.fract() != 0.0 {
                line.tap_hermite(base + loop_depth * lfo)
            } else {
                line.tap(base as usize)
            };
            let out_read = if k.depth != loop_depth {
                line.tap_hermite(base + k.depth * lfo)
            } else {
                loop_read
            };
            level += loop_read * loop_read;
            wet[0] += out_read * OUT_SIGN_L[i];
            wet[1] += out_read * OUT_SIGN_R[i];

            let damped = flush_denormal(loop_read + damp * (self.damp[i] - loop_read));
            self.damp[i] = damped;
            let gain = if frozen >= 1.0 {
                1.0
            } else {
                self.gains[i] + frozen * (1.0 - self.gains[i])
            };
            fb[i] = damped * gain;
        }

        hadamard8(&mut fb);
        let level = level * (1.0 / N as f32);
        self.level = flush_denormal(level + k.level_coeff * (self.level - level));

        let mut blown = false;
        for (i, (line, v)) in self.lines.iter_mut().zip(fb).enumerate() {
            let w = v + inject[i & 1];
            if !w.is_finite() {
                blown = true;
            }
            line.push(flush_denormal(soft_limit(w)));
        }
        if blown || !self.level.is_finite() {
            self.clear();
            return None;
        }
        self.wet = wet;
        Some(wet)
    }
}

/// Per-sample values shared by both tanks' `tick`.
#[derive(Debug, Clone, Copy)]
struct TickCtl {
    frozen: f32,
    depth: f32,
    damp: f32,
    level_coeff: f32,
}

/// The loudness new chords are matched to while Freeze is on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Reference {
    /// Not fixed yet: that of the chord Freeze locked onto.
    Wall,
    /// Freeze was pressed over a tail, however faint: the first new chord may
    /// raise it to its own loudness.
    Tail,
    /// Fixed by the first change. It stays while chords come and go that the
    /// make-up gain cannot bring all the way, so the wall neither creeps nor
    /// stays down after a quiet one. Only a chord more than 12 dB louder
    /// replaces it (`NEW_REFERENCE`).
    Fixed(f32),
}

/// A change cut short: how far it is through its last `HURRY_MS`, and where it
/// was when they began.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Hurry {
    at: f32,
    step: f32,
    pos: f32,
    rise: f32,
    /// None before the lock (the old tank blew up): the capture goes on, only
    /// the new chord's fade-in is cut short.
    settle: Option<f32>,
}

/// Where a chord change is heading, with its speed (progress per sample).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pace {
    /// Forward at the Melt knob's speed.
    Melt,
    /// Forward to the end: another cue came, or Freeze went off.
    Hurry(Hurry),
    /// Back to the old chord: the capture was empty or a stray noise.
    Drop(f32),
}

/// The new chord taking over the wall's full level (after its lock).
#[derive(Debug, Clone, Copy)]
struct Settle {
    pos: f32,
    step: f32,
}

/// Listens to the reverb's input from a cue on, for the chord to end.
#[derive(Debug, Clone, Copy)]
struct Watch {
    /// Samples since the cue.
    age: u32,
    /// Input peak follower and its highest value so far.
    input: f32,
    peak: f32,
}

impl Watch {
    fn new(age: u32) -> Self {
        Self {
            age,
            input: 0.0,
            peak: 0.0,
        }
    }

    #[inline]
    fn tick(&mut self, input: f32, coeff: f32) {
        self.age = self.age.saturating_add(1);
        self.input = flush_denormal(input.max(self.input * coeff));
        self.peak = self.peak.max(self.input);
    }

    /// The playing has stopped (30 dB below its peak).
    #[inline]
    fn is_over(&self, min_age: u32) -> bool {
        self.age >= min_age && self.input < self.peak * CAPTURE_OVER
    }
}

/// A chord change: the spare tank takes over from the held one.
#[derive(Debug, Clone, Copy)]
struct Melt {
    watch: Watch,
    /// Fade-in progress of the new chord, `0..=1`.
    pos: f32,
    pace: Pace,
    settle: Option<Settle>,
    /// Fades the capture's input in.
    open: Ramp,
    /// The new tank has been audible.
    heard: bool,
    /// Loudness of the wall as the old chord left it.
    wall: f32,
    /// Loudness the new chord is brought to, and how far the wall has moved
    /// there, `0..=1` (with the fade, but never in less than `SETTLE_MS`).
    target: f32,
    rise: f32,
    rise_step: f32,
    /// The chord is its own reference: the power gain it had at its lock,
    /// from where it goes to 1.
    natural: Option<f32>,
    /// Started by a re-catch, which takes a chord however quiet.
    recatch: bool,
}

impl Melt {
    fn new(cue: Cue, open_len: u32) -> Self {
        let mut open = Ramp::new(0.0);
        open.set_target(1.0, open_len);
        Self {
            watch: Watch::new(cue.age),
            pos: 0.0,
            pace: Pace::Melt,
            settle: None,
            open,
            heard: false,
            wall: 0.0,
            target: 0.0,
            rise: 0.0,
            rise_step: 0.0,
            natural: None,
            recatch: cue.recatch,
        }
    }

    fn drop_capture(&mut self, len: u32) {
        self.pace = Pace::Drop(self.pos.max(1.0e-3) / len as f32);
    }

    fn is_dropping(&self) -> bool {
        matches!(self.pace, Pace::Drop(_))
    }

    /// Goes to the end within `len` samples, picking up speed gently: a fade
    /// that changes its speed at once ticks.
    fn hurry(&mut self, len: u32) {
        if matches!(self.pace, Pace::Hurry(h) if h.settle.is_some()) {
            return;
        }
        self.settle(len);
        self.rush(len);
    }

    fn rush(&mut self, len: u32) {
        self.pace = Pace::Hurry(Hurry {
            at: 0.0,
            step: 1.0 / len as f32,
            pos: self.pos,
            rise: self.rise,
            settle: self.settle.map(|s| s.pos),
        });
    }

    /// Starts handing the whole wall to the new chord.
    fn settle(&mut self, len: u32) {
        if self.settle.is_none() {
            self.settle = Some(Settle {
                pos: 0.0,
                step: 1.0 / len as f32,
            });
        }
    }

    /// Decides at the lock, once, whether the chord (of loudness `new`) is to
    /// be matched to the reference or replaces it. It is only then that all of
    /// the chord has been heard; until then it is turned down like any other,
    /// and the way back up takes the rest of the Melt time, at least 100 ms
    /// per dB.
    fn choose_reference(&mut self, new: f32) {
        if new > NEW_REFERENCE * self.target {
            let r = share(self.wall, new);
            let gain = make_up(r * self.level(), new);
            // (`gains` takes the share `r` of it again.)
            self.natural = Some((gain * gain / r).min(1.0));
            self.target = new;
            self.rise = 0.0;
        }
    }

    /// One sample further. Returns whether the change is over.
    #[inline]
    fn advance(&mut self, melt_step: f32, settle_len: u32) -> bool {
        if self.pace == Pace::Melt && self.rise < 1.0 {
            // 100 ms per dB, up to the reach of the make-up gain.
            let far = if let Some(start) = self.natural {
                -10.0 * start.log10()
            } else if self.wall > 0.0 && self.target > 0.0 {
                10.0 * (self.target / self.wall).log10().abs()
            } else {
                0.0
            };
            let len = settle_len as f32 * (far / 3.0).clamp(1.0, 3.0);
            self.rise_step = if self.natural.is_none() {
                melt_step.min(1.0 / len)
            } else if self.pos < 1.0 {
                // Up when the fade is, not a whole Melt time from here.
                ((1.0 - self.rise) * melt_step / (1.0 - self.pos)).min(1.0 / len)
            } else {
                1.0 / len
            };
        }
        self.rise = (self.rise + self.rise_step).min(1.0);
        if let Some(s) = &mut self.settle {
            s.pos = (s.pos + s.step).min(1.0);
        }
        match &mut self.pace {
            Pace::Melt => self.pos += melt_step,
            Pace::Drop(step) => self.pos -= *step,
            Pace::Hurry(h) => {
                h.at = (h.at + h.step).min(1.0);
                // On at its own speed until the hurry overtakes it. The fades
                // end flat by themselves, the level has to be led there.
                let gain = h.at * h.at;
                let flat = gain * (3.0 - 2.0 * h.at);
                self.pos = (self.pos + melt_step).max(h.pos + (1.0 - h.pos) * gain);
                self.rise = self.rise.max(h.rise + (1.0 - h.rise) * flat);
                if let (Some(s), Some(from)) = (&mut self.settle, h.settle) {
                    s.pos = s.pos.max(from + (1.0 - from) * gain);
                }
                if h.at >= 1.0 {
                    (self.pos, self.rise) = (1.0, 1.0);
                    if h.settle.is_none() {
                        self.pace = Pace::Melt;
                    }
                }
            }
        }
        self.pos = self.pos.clamp(0.0, 1.0);
        let settled = self.settle.is_some_and(|s| s.pos >= 1.0);
        if self.is_dropping() {
            self.pos <= 0.0
        } else {
            settled && self.pos >= 1.0 && self.rise >= 1.0
        }
    }

    /// Loudness of the wall at this point of the change.
    #[inline]
    fn level(&self) -> f32 {
        if self.rise >= 1.0 || self.target <= 0.0 {
            self.target
        } else if let Some(start) = self.natural {
            self.target * start.powf(1.0 - self.rise)
        } else if self.wall <= 0.0 {
            self.target
        } else {
            self.wall * (self.target / self.wall).powf(self.rise)
        }
    }

    /// Output gains `(old, new)`, from the loudness of the new tank. The new
    /// chord has the share `r * fade^2` of the wall's power and the old one
    /// keeps the rest.
    #[inline]
    fn gains(&self, new: f32) -> (f32, f32) {
        let mut r = share(self.wall, new);
        if let Some(s) = &self.settle {
            // What it cannot replace yet goes to it as well. (The share stays
            // live: held still at the lock, its slope would break, a click.)
            let c = if s.pos >= 1.0 {
                0.0
            } else {
                (s.pos * FRAC_PI_2).cos()
            };
            r = 1.0 - (1.0 - r) * c * c;
        }
        let fade = if self.pos >= 1.0 {
            1.0
        } else {
            (self.pos * FRAC_PI_2).sin()
        };
        let left = (1.0 - r * fade * fade).max(0.0);
        let round = LEAVE_ROUND;
        let old = ((left + round * round).sqrt() - round) / ((1.0 + round * round).sqrt() - round);
        (old, fade * make_up(r * self.level(), new))
    }
}

/// The two tanks as `[held, spare]`.
#[inline]
fn roles(tanks: &mut [Tank; 2], held: usize) -> [&mut Tank; 2] {
    let [a, b] = tanks;
    if held == 0 {
        [a, b]
    } else {
        [b, a]
    }
}

/// Whether a capture caught a chord that may replace the wall.
#[inline]
fn is_chord(m: &Melt, new: &Tank) -> bool {
    m.heard && (m.recatch || new.loudness.mean >= STRAY_CAPTURE * m.target)
}

/// How much of the wall's power the new chord can replace by itself: about
/// `min(1, new / wall)`, without the corner (which would click).
#[inline]
fn share(wall: f32, new: f32) -> f32 {
    if wall <= 0.0 {
        return 1.0;
    }
    let ratio = (new / wall).min(100.0);
    let square = ratio * ratio;
    ratio / (1.0 + square * square).sqrt().sqrt()
}

/// Gain that brings power `have` to `want`, within the make-up limits; 1 when
/// there is nothing to match.
#[inline]
fn make_up(want: f32, have: f32) -> f32 {
    if want > 0.0 && have > 0.0 {
        (want / have).clamp(1.0 / MAKE_UP_MAX, MAKE_UP_MAX).sqrt()
    } else {
        1.0
    }
}

/// An accepted cue whose capture waits for the spare tank to be free.
#[derive(Debug, Clone, Copy)]
struct Cue {
    /// Samples since the cue.
    age: u32,
    recatch: bool,
}

/// What the tank that does not hold the wall is doing.
#[derive(Debug, Clone, Copy)]
enum Spare {
    /// Clear, and not running.
    Asleep,
    /// Play Over's live layer: fed, or still ringing (for so many samples
    /// unfed and silent).
    Layer { quiet: u32 },
    /// Catching the new chord and melting it in.
    Melt(Melt),
}

#[derive(Debug, Clone)]
pub struct LushReverb {
    sample_rate: f32,
    /// Full-size loop read delays (`length - 1`).
    base: [f32; N],
    tanks: [Tank; 2],
    /// The tank that is the reverb, and the wall while frozen. The other one
    /// is the spare.
    held: usize,
    spare: Spare,
    queued: Option<Cue>,
    reference: Reference,
    diffusers: [[Allpass; 4]; 2],
    lfo_inc: [f32; N],
    max_depth: f32,
    size: Smoother,
    mix: Smoother,
    tone: Smoother,
    sway: Smoother,
    shimmer: Smoother,
    play_over: Ramp,
    freeze_len: u32,
    layer_len: u32,
    follow: bool,
    /// Follow the next cue even with Follow off.
    recatch: bool,
    /// Melt progress per sample.
    melt_step: f32,
    hurry_len: u32,
    settle_len: u32,
    capture_len: u32,
    capture_min: u32,
    input_coeff: f32,
    meter_live: u32,
    meter_locked: u32,
    last_size: f32,
    /// The room (delays, gains) is at rest: skip its per-sample update.
    room_quiet: bool,
    last_tone: f32,
    damp_coeff: f32,
    /// Tone's high boost (Tone above 70 %) and its lowpass state.
    bright: f32,
    bright_coeff: f32,
    bright_lp: [f32; 2],
    shimmer_c: ShimmerCoeffs,
    /// Largest per-sample change of the longest loop delay.
    room_step: f32,
    /// Internal sample counter (the gain-update grid).
    count: u32,
    needs_snap: bool,
    /// Freeze is on but the tank was empty: waiting for signal to lock.
    armed: bool,
    arm_count: u32,
    arm_need: u32,
    /// Follow is on and a cue came while armed: the first chord, which locks
    /// as soon as it ends (the tank would lose level until `arm_need`).
    first: Option<Watch>,
    /// Freeze and Play Over parameters as last seen by `set_params`.
    freeze_param: bool,
    play_over_param: bool,
    /// `reset()` kept a frozen tank.
    kept: bool,
    tank_level_coeff: f32,
    #[cfg(test)]
    tank_peak: f32,
}

impl Default for LushReverb {
    fn default() -> Self {
        Self::new()
    }
}

impl LushReverb {
    pub fn new() -> Self {
        let mut r = Self {
            sample_rate: 44_100.0,
            base: [1.0; N],
            tanks: Default::default(),
            held: 0,
            spare: Spare::Asleep,
            queued: None,
            reference: Reference::Wall,
            diffusers: Default::default(),
            lfo_inc: [0.0; N],
            max_depth: 0.0,
            size: Smoother::new(0.5),
            mix: Smoother::new(0.0),
            tone: Smoother::new(0.5),
            sway: Smoother::new(0.0),
            shimmer: Smoother::new(0.0),
            play_over: Ramp::new(0.0),
            freeze_len: 1,
            layer_len: 1,
            follow: false,
            recatch: false,
            melt_step: 1.0,
            hurry_len: 1,
            settle_len: 1,
            capture_len: 1,
            capture_min: 1,
            input_coeff: 0.0,
            meter_live: 1,
            meter_locked: 1,
            last_size: f32::NAN,
            room_quiet: false,
            last_tone: f32::NAN,
            damp_coeff: 0.0,
            bright: 0.0,
            bright_coeff: 0.0,
            bright_lp: [0.0; 2],
            shimmer_c: ShimmerCoeffs::default(),
            room_step: 0.0,
            count: 0,
            needs_snap: true,
            armed: false,
            arm_count: 0,
            arm_need: 1,
            first: None,
            freeze_param: false,
            play_over_param: false,
            kept: false,
            tank_level_coeff: 0.0,
            #[cfg(test)]
            tank_peak: 0.0,
        };
        r.initialize(44_100.0);
        r
    }

    /// Allocates every tank, diffuser and shifter line. Not real-time safe.
    ///
    /// Hosts re-initialize on every activation: at an unchanged sample rate
    /// the lines are kept and this is a `reset()`, so a locked tank survives.
    pub fn initialize(&mut self, sample_rate: f32) {
        if sample_rate == self.sample_rate && self.tanks[0].lines.iter().all(|l| l.capacity() > 4) {
            self.reset();
            return;
        }
        self.sample_rate = sample_rate;
        let scale = sample_rate / 48_000.0;
        self.max_depth = MAX_SWAY_48K * scale;
        let headroom = self.max_depth.ceil() as usize + 8;
        for i in 0..N {
            let len = ((LINE_LENGTHS_48K[i] * scale).round() as usize).max(headroom + 4);
            self.base[i] = (len - 1) as f32;
        }
        for tank in &mut self.tanks {
            for (line, b) in tank.lines.iter_mut().zip(self.base) {
                line.allocate(b as usize + 1 + headroom);
            }
            tank.delay = self.base;
            tank.hold = None;
        }
        for (ch, diffs) in self.diffusers.iter_mut().enumerate() {
            for (k, ap) in diffs.iter_mut().enumerate() {
                let len = ((DIFFUSER_LENGTHS_48K[ch][k] * scale).round()).max(1.0);
                ap.base = len;
                ap.delay = len;
                ap.line.allocate(len as usize + 1);
            }
        }
        let window = (SHIMMER_WINDOW_MS * 0.001 * sample_rate).max(16.0);
        for tank in &mut self.tanks {
            for line in &mut tank.shimmer.lines {
                line.allocate(window as usize + 4);
            }
        }
        self.shimmer_c = ShimmerCoeffs {
            window,
            inc: 1.0 / window,
            hp: lowpass_coeff(SHIMMER_HP_HZ, sample_rate),
            lp: lowpass_coeff(SHIMMER_LP_HZ, sample_rate),
        };
        let aa_hz = (SHIMMER_AA_FS * sample_rate).min(SHIMMER_AA_MAX_HZ);
        let aa = BUTTERWORTH4_Q.map(|q| Coeffs::lowpass(aa_hz, q, sample_rate));
        for tank in &mut self.tanks {
            for (b, c) in tank
                .shimmer
                .aa
                .iter_mut()
                .flat_map(|ch| ch.iter_mut().zip(aa))
            {
                b.coeffs = c;
            }
        }
        self.room_step = ROOM_RATE;
        for (inc, rate) in self.lfo_inc.iter_mut().zip(LFO_RATES) {
            *inc = rate / sample_rate;
        }
        for s in [
            &mut self.size,
            &mut self.mix,
            &mut self.tone,
            &mut self.sway,
            &mut self.shimmer,
        ] {
            s.set_time(SMOOTH_MS, sample_rate);
        }
        self.freeze_len = ms_to_samples(FREEZE_FADE_MS, sample_rate).max(1);
        self.layer_len = ms_to_samples(LAYER_FADE_MS, sample_rate).max(1);
        self.hurry_len = ms_to_samples(HURRY_MS, sample_rate).max(1);
        self.settle_len = ms_to_samples(SETTLE_MS, sample_rate).max(1);
        self.capture_len = ms_to_samples(CAPTURE_MS, sample_rate).max(1);
        self.capture_min = ms_to_samples(CAPTURE_MIN_MS, sample_rate).max(1);
        self.input_coeff = crate::util::time_coeff(INPUT_FOLLOW_MS, sample_rate);
        self.meter_live = ms_to_samples(METER_LIVE_MS, sample_rate).max(1);
        self.meter_locked = ms_to_samples(METER_LOCKED_MS, sample_rate).max(1);
        self.bright_coeff = lowpass_coeff(3_000.0, sample_rate);
        self.arm_need = ms_to_samples(ARM_FILL_MS, sample_rate).max(1);
        self.tank_level_coeff = crate::util::time_coeff(TANK_LEVEL_MS, sample_rate);
        // The lines were just reallocated: nothing is left to keep.
        for tank in &mut self.tanks {
            tank.vacate();
        }
        self.reset();
    }

    /// Clears the reverb, except that a fully frozen (locked) tank is kept
    /// together with its Sway phases and latched delays: in the middle of a
    /// chord change the newest one. The other tank (the rest of a change, the
    /// Play Over layer) is always cleared. Without a kept tank, Freeze re-arms.
    /// A pending re-catch stays: hosts reset when playback starts.
    pub fn reset(&mut self) {
        if let Spare::Melt(m) = self.spare {
            if self.tanks[1 - self.held].is_locked() {
                self.swap_tanks(m.target);
            }
        }
        self.tanks[1 - self.held].vacate();
        self.spare = Spare::Asleep;
        self.queued = None;
        let keep = self.freeze_param
            && !self.armed
            && self.tanks[self.held].is_locked()
            && self.tanks[self.held].level > TANK_EMPTY;
        if keep {
            self.tanks[self.held].shimmer.clear();
        } else {
            self.tanks[self.held].vacate();
            self.held = 0;
        }
        for diffs in &mut self.diffusers {
            for ap in diffs {
                ap.line.clear();
            }
        }
        self.bright_lp = [0.0; 2];
        self.kept = keep;
        self.armed = false;
        self.arm_count = 0;
        self.count = 0;
        self.last_size = f32::NAN;
        self.last_tone = f32::NAN;
        self.needs_snap = true;
    }

    /// The last `reset()` kept a locked, frozen tank (until the next
    /// `set_params`). Stages after the reverb keep their view of it too.
    pub fn kept_frozen_tank(&self) -> bool {
        self.kept
    }

    /// `(armed, frozen)`: Freeze is waiting for signal, or the tank is
    /// locked (or fading into the lock).
    pub fn freeze_state(&self) -> (bool, bool) {
        let frozen = match self.spare {
            Spare::Melt(_) => self.freeze_param,
            _ => self.tanks[self.held].freeze.target() >= 1.0,
        };
        (self.armed, frozen)
    }

    /// Whether the second tank is running, for the Play Over layer or for a
    /// chord change (it costs CPU only then).
    pub fn live_layer_running(&self) -> bool {
        !matches!(self.spare, Spare::Asleep)
    }

    fn arm(&mut self) {
        self.armed = true;
        self.arm_count = 0;
        self.first = None;
        self.reference = Reference::Wall;
    }

    /// Locks the held tank.
    fn lock(&mut self) {
        self.room_quiet = false;
        let (len, live) = (self.freeze_len, self.meter_live);
        let tank = &mut self.tanks[self.held];
        tank.lock(len);
        // Until it is measured: the lines add up as noise would.
        tank.loudness = Meter {
            mean: N as f32 * tank.level,
            n: live,
        };
    }

    /// Freeze goes off. In the middle of a chord change the new chord becomes
    /// the live reverb and the old one fades out.
    fn unfreeze(&mut self) {
        self.armed = false;
        self.recatch = false;
        self.queued = None;
        let (freeze_len, gain_len) = (self.freeze_len, self.settle_len);
        let [held, spare] = roles(&mut self.tanks, self.held);
        match &mut self.spare {
            Spare::Asleep => {}
            // One that was leaving for a capture may stay after all.
            Spare::Layer { .. } => spare.gain.set_target(1.0, self.hurry_len),
            Spare::Melt(m) if !m.is_dropping() && (m.settle.is_some() || is_chord(m, spare)) => {
                if m.settle.is_none() {
                    // Freeze may be back before the change has ended.
                    m.choose_reference(spare.loudness.mean);
                }
                m.hurry(self.hurry_len);
                spare.unlock(freeze_len, gain_len);
                return;
            }
            Spare::Melt(m) => {
                m.drop_capture(self.hurry_len);
                m.open.set_target(0.0, freeze_len);
            }
        }
        held.unlock(freeze_len, gain_len);
    }

    /// Freeze goes on.
    fn freeze(&mut self) {
        match &self.spare {
            // Within the few ms a change needs to end after Freeze went off:
            // it goes on as if nothing happened.
            Spare::Melt(m) if !m.is_dropping() => {
                self.room_quiet = false;
                self.tanks[1 - self.held].lock(self.freeze_len);
                return;
            }
            _ => {}
        }
        if self.tanks[self.held].level > AUDIBLE_TANK {
            self.reference = Reference::Tail;
            self.lock();
        } else {
            self.arm();
        }
    }

    /// Asks for the next cue to change the frozen chord even with Follow off,
    /// once. Freeze going off cancels it, and so does an armed Freeze locking
    /// onto a chord.
    pub fn request_recatch(&mut self) {
        self.recatch = true;
    }

    pub fn recatch_pending(&self) -> bool {
        self.recatch
    }

    /// A new chord starts with the next sample.
    fn cue(&mut self) {
        if !self.freeze_param || !(self.follow || self.recatch) || self.queued.is_some() {
            return;
        }
        if self.armed {
            // The first chord is what Freeze waits for; a second one melts.
            if !self.follow || self.first.is_some_and(|w| w.age < self.capture_min) {
                return;
            }
            if self.tanks[self.held].level <= AUDIBLE_TANK {
                self.first = Some(Watch::new(0));
                return;
            }
            self.armed = false;
            self.lock();
        }
        let spare = &mut self.tanks[1 - self.held];
        match &mut self.spare {
            Spare::Asleep => {}
            Spare::Layer { .. } => spare.gain.set_target(0.0, self.hurry_len),
            Spare::Melt(m) if m.watch.age < self.capture_min => return,
            Spare::Melt(m) if m.is_dropping() => {}
            Spare::Melt(m) => {
                if m.settle.is_some() || is_chord(m, spare) {
                    if m.settle.is_none() {
                        self.room_quiet = false;
                        spare.lock(self.freeze_len);
                        m.choose_reference(spare.loudness.mean);
                    }
                    m.hurry(self.hurry_len);
                } else {
                    m.drop_capture(self.hurry_len);
                }
            }
        }
        self.queued = Some(Cue {
            age: 0,
            recatch: self.recatch,
        });
        self.recatch = false;
        self.start_queued();
    }

    /// Starts the queued capture once the spare tank is free.
    fn start_queued(&mut self) {
        let Some(cue) = self.queued else {
            return;
        };
        match self.spare {
            Spare::Asleep => {}
            // A layer that has faded out, or has not been heard yet.
            Spare::Layer { .. } => {
                let layer = &mut self.tanks[1 - self.held];
                if layer.gain.value() > 0.0 && layer.level > TANK_EMPTY {
                    return;
                }
                layer.vacate();
            }
            Spare::Melt(_) => return,
        }
        self.queued = None;
        self.spare = Spare::Melt(Melt::new(cue, self.layer_len));
        self.wake_spare();
        // On whole-sample delays from the start: moving there at the lock, as
        // a room's fractional ones would, is a faint tick at every chord.
        let tank = &mut self.tanks[1 - self.held];
        tank.delay = tank.delay.map(f32::round);
        tank.hold = Some(tank.delay);
        self.aim_layer();
    }

    /// Readies the (clear) spare tank to run at the current Size and Tone.
    fn wake_spare(&mut self) {
        self.room_quiet = false;
        let size = self.size.value();
        let tank = &mut self.tanks[1 - self.held];
        tank.snap(&self.base, room_scale(size));
        tank.update_gains(rt60_for_size(size), self.sample_rate, self.damp_coeff);
    }

    /// Play Over feeds its layer only while neither Follow nor a chord change
    /// needs the tank.
    fn aim_layer(&mut self) {
        let free = !self.follow && !matches!(self.spare, Spare::Melt(_));
        let target = if self.play_over_param && free {
            1.0
        } else {
            0.0
        };
        self.play_over.set_target(target, self.layer_len);
    }

    /// The new chord's tank takes the held role, at its make-up gain.
    fn swap_tanks(&mut self, target: f32) {
        let new = &mut self.tanks[1 - self.held];
        new.gain.snap(make_up(target, new.loudness.mean));
        self.held = 1 - self.held;
        self.reference = Reference::Fixed(target);
    }

    /// Watches a capture and moves a chord change on by one sample.
    #[inline]
    fn run_melt(&mut self, input: f32) {
        if let Some(cue) = &mut self.queued {
            cue.age = cue.age.saturating_add(1);
        }
        let Spare::Melt(m) = &mut self.spare else {
            if self.queued.is_some() {
                self.start_queued();
            }
            return;
        };
        m.watch.tick(input, self.input_coeff);
        let [held, spare] = roles(&mut self.tanks, self.held);
        // (A tank that blew up is empty; the wall was as loud as before. And a
        // capture on its way out keeps its gain, even if Freeze locks the wall
        // again meanwhile and starts to measure it anew.)
        if held.level > TANK_EMPTY && !m.is_dropping() {
            m.wall = held.wall_loudness();
        }
        if !m.is_dropping() {
            m.target = match self.reference {
                _ if m.natural.is_some() => spare.loudness.mean,
                Reference::Wall => m.wall,
                Reference::Tail => m.wall.max(spare.loudness.mean),
                Reference::Fixed(loudness) => loudness,
            };
        }
        if m.settle.is_none() && !m.is_dropping() {
            m.heard |= spare.level > AUDIBLE_TANK;
            if m.watch.is_over(self.capture_min) || m.watch.age >= self.capture_len {
                let new = spare.loudness.mean;
                if is_chord(m, spare) {
                    self.room_quiet = false;
                    spare.lock(self.freeze_len);
                    m.choose_reference(new);
                    // A chord too quiet for the make-up gain takes the wall
                    // down with it: 100 ms per dB, not a jump.
                    let short = 10.0 * (share(m.wall, new) * MAKE_UP_MAX).min(1.0).log10();
                    let len = self.settle_len as f32 * (-short / 3.0).max(1.0);
                    m.settle(len as u32);
                } else {
                    m.drop_capture(self.hurry_len);
                }
            }
        }
        if !m.advance(self.melt_step, self.settle_len) {
            return;
        }
        let (done, target) = (!m.is_dropping(), m.target);
        self.spare = Spare::Asleep;
        if done {
            self.swap_tanks(target);
            if !self.freeze_param {
                let len = self.settle_len;
                self.tanks[self.held].gain.set_target(1.0, len);
            }
        }
        self.tanks[1 - self.held].vacate();
        self.start_queued();
        self.aim_layer();
    }

    pub fn set_params(&mut self, p: &ReverbParams) {
        // Targets may move (Size, the latch): one full room pass.
        self.room_quiet = false;
        self.size.set_target(param01(p.size));
        self.mix.set_target(param01(p.mix));
        self.tone.set_target(param01(p.tone));
        self.sway.set_target(param01(p.sway));
        self.shimmer.set_target(param01(p.shimmer));
        self.follow = p.follow;
        self.play_over_param = p.play_over;
        self.melt_step = 1.0 / (melt_seconds(p.melt) * self.sample_rate);
        if !p.freeze && self.freeze_param {
            self.unfreeze();
        }
        self.aim_layer();
        if self.needs_snap {
            self.needs_snap = false;
            self.size.snap_to_target();
            self.mix.snap_to_target();
            self.tone.snap_to_target();
            self.sway.snap_to_target();
            self.shimmer.snap_to_target();
            self.play_over.snap(self.play_over.target());
            let lock = p.freeze && self.kept;
            let tank = &mut self.tanks[self.held];
            if lock {
                tank.freeze.snap(1.0);
            } else {
                tank.freeze.snap(0.0);
                tank.gain.snap(1.0);
                tank.hold = None;
            }
            if p.freeze && !lock {
                self.arm();
            }
            self.kept = false;
            let scale = room_scale(self.size.value());
            for tank in &mut self.tanks {
                tank.snap(&self.base, scale);
            }
            for ap in self.diffusers.iter_mut().flatten() {
                ap.delay = ap.base * scale;
            }
        } else if p.freeze && !self.freeze_param {
            self.freeze();
        }
        self.freeze_param = p.freeze;
    }

    fn update_tone(&mut self, tone: f32) {
        let cutoff = 1_200.0 * 15.0_f32.powf(tone);
        let open = ((tone - 0.9) / 0.1).clamp(0.0, 1.0);
        self.damp_coeff = lowpass_coeff(cutoff, self.sample_rate) * (1.0 - open);
        self.bright = ((tone - 0.7) / 0.3).clamp(0.0, 1.0) * 0.5;
        self.last_tone = tone;
        let (sr, a) = (self.sample_rate, self.damp_coeff);
        for tank in &mut self.tanks {
            tank.update_comp(sr, a);
        }
    }

    /// [`Self::process_block`] with the chord cues of this block.
    pub fn process_block_cued(&mut self, left: &mut [f32], right: &mut [f32], cues: &ChordCues) {
        let n = left.len().min(right.len());
        let mut from = 0;
        for at in cues.iter().chain([n]) {
            let to = at.clamp(from, n);
            if let (Some(l), Some(r)) = (left.get_mut(from..to), right.get_mut(from..to)) {
                self.process_block(l, r);
            }
            if at < n {
                self.cue();
            }
            from = to;
        }
    }

    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (ol, or) = self.process_sample(*l, *r);
            *l = ol;
            *r = or;
        }
    }

    /// Size, room delays and decay gains for this sample.
    #[inline]
    fn update_room(&mut self) {
        // (The grid counter runs on, so the grid never depends on blocks.)
        self.count = self.count.wrapping_add(1);
        if self.room_quiet && self.size.is_settled() {
            return;
        }
        let size = self.size.tick();
        let scale = room_scale(size);
        let step = self.room_step;
        let mut moved = false;
        for ap in self.diffusers.iter_mut().flatten() {
            moved |= slew(
                &mut ap.delay,
                ap.base * scale,
                step * ap.base / self.base[N - 1],
            );
        }
        let (held, both) = (self.held, self.live_layer_running());
        for (i, tank) in self.tanks.iter_mut().enumerate() {
            if i == held || both {
                moved |= tank.follow(&self.base, scale, step);
            }
        }
        let grid = self.count.is_multiple_of(ROOM_UPDATE);
        let settle = !moved && self.tanks.iter().any(|t| t.stale);
        if size != self.last_size || settle || (moved && grid) {
            let rt60 = rt60_for_size(size);
            let (sr, a) = (self.sample_rate, self.damp_coeff);
            for tank in &mut self.tanks {
                if size != self.last_size || tank.stale {
                    tank.update_gains(rt60, sr, a);
                }
            }
            self.last_size = size;
        }
        self.room_quiet = !moved && size == self.last_size && !self.tanks.iter().any(|t| t.stale);
    }

    #[inline]
    fn process_sample(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        let dry_l = sanitize(in_l, INPUT_LIMIT);
        let dry_r = sanitize(in_r, INPUT_LIMIT);

        let tone = self.tone.tick();
        if tone != self.last_tone {
            self.update_tone(tone);
        }
        self.update_room();
        let mix = self.mix.tick();
        let sway = self.sway.tick();
        let shimmer = self.shimmer.tick();
        let play_over = self.play_over.tick();
        if self.armed {
            // The tank must stay audible for the whole fill time: any dip
            // below the threshold starts the count over.
            if self.tanks[self.held].level > AUDIBLE_TANK {
                self.arm_count += 1;
            } else {
                self.arm_count = 0;
            }
            let first_over = match &mut self.first {
                Some(watch) => {
                    watch.tick(dry_l.abs().max(dry_r.abs()), self.input_coeff);
                    self.arm_count > 0 && watch.is_over(self.capture_min)
                }
                None => false,
            };
            if self.arm_count >= self.arm_need || first_over {
                self.armed = false;
                self.recatch = false;
                self.lock();
            }
        }
        if self.queued.is_some() || matches!(self.spare, Spare::Melt(_)) {
            self.run_melt(dry_l.abs().max(dry_r.abs()));
        }
        let [held, spare] = roles(&mut self.tanks, self.held);
        let frozen = held.freeze.tick();
        let new_frozen = spare.freeze.tick();

        // The held tank takes the input as it unfreezes, the spare one while
        // it captures, or (Play Over) as the held one freezes; the diffusers
        // drain while none does.
        let in_held = 1.0 - frozen;
        let in_layer = frozen * play_over;
        let in_new = match &mut self.spare {
            Spare::Melt(m) => m.open.tick() * (1.0 - new_frozen),
            _ => 0.0,
        };
        let in_gain = in_held + in_layer + in_new;
        let depth = sway * self.max_depth;

        // Input diffusion.
        let mut x = [dry_l * in_gain, dry_r * in_gain];
        for (xc, diffs) in x.iter_mut().zip(self.diffusers.iter_mut()) {
            for ap in diffs.iter_mut() {
                *xc = ap.process(*xc);
            }
        }

        let fed = in_layer > 0.0 && (x[0] != 0.0 || x[1] != 0.0);
        if fed && matches!(self.spare, Spare::Asleep) {
            // Wakes from silence: the lines are clear, start at the target.
            self.spare = Spare::Layer { quiet: 0 };
            self.wake_spare();
        }

        let ctl = TickCtl {
            frozen,
            depth,
            damp: self.damp_coeff,
            level_coeff: self.tank_level_coeff,
        };
        let sc = self.shimmer_c;
        let [held, spare] = roles(&mut self.tanks, self.held);
        // Shimmer return of each tank (its last wet, an octave up).
        let shim = shimmer_return(held, shimmer * in_held, &sc);
        let inj = in_held * INPUT_SCALE * held.comp;
        let inject = [(x[0] + shim[0]) * inj, (x[1] + shim[1]) * inj];
        let held_wet = held.tick(inject, &ctl, &self.lfo_inc).unwrap_or_else(|| {
            // It blew up and cleared itself: the new chord comes in at once.
            if let Spare::Melt(m) = &mut self.spare {
                m.rush(self.hurry_len);
            }
            [0.0; 2]
        });
        if frozen >= 1.0 && held.loudness.n < self.meter_locked {
            held.loudness.tick(held.power(), self.meter_locked);
        }
        let mut held_gain = held.gain.tick();
        #[cfg(test)]
        {
            self.tank_peak = self.tank_peak.max(held.peak_last());
        }

        let mut spare_wet = [0.0; 2];
        let mut spare_gain = spare.gain.tick();
        if !matches!(self.spare, Spare::Asleep) {
            let (feed, amount) = match self.spare {
                Spare::Melt(_) => (in_new, shimmer * (1.0 - new_frozen)),
                _ => (in_layer, shimmer),
            };
            let shim = shimmer_return(spare, amount, &sc);
            let inj = INPUT_SCALE * spare.comp;
            let inject = [(x[0] * feed + shim[0]) * inj, (x[1] * feed + shim[1]) * inj];
            let ctl = TickCtl {
                frozen: new_frozen,
                ..ctl
            };
            if let Spare::Melt(m) = &self.spare {
                let share;
                (share, spare_gain) = m.gains(spare.loudness.mean);
                held_gain *= share;
            }
            match spare.tick(inject, &ctl, &self.lfo_inc) {
                Some(w) => spare_wet = w,
                None => self.lose_spare(held_gain),
            }
            self.tend_spare(fed);
        }
        let wet = [
            held_wet[0] * held_gain + spare_wet[0] * spare_gain,
            held_wet[1] * held_gain + spare_wet[1] * spare_gain,
        ];

        let mut out = [0.0_f32; 2];
        for k in 0..2 {
            let w = wet[k] * OUTPUT_SCALE;
            let lp = flush_denormal(w + self.bright_coeff * (self.bright_lp[k] - w));
            self.bright_lp[k] = lp;
            out[k] = w + self.bright * (w - lp);
        }

        (
            dry_l + mix * (out[0] - dry_l),
            dry_r + mix * (out[1] - dry_r),
        )
    }

    /// The spare tank blew up and cleared itself. A chord change is off: the
    /// held tank, now at `held_gain`, comes back up.
    #[cold]
    fn lose_spare(&mut self, held_gain: f32) {
        let melting = matches!(self.spare, Spare::Melt(_));
        self.spare = Spare::Asleep;
        self.tanks[1 - self.held].vacate();
        if melting {
            let (freeze_len, hurry_len) = (self.freeze_len, self.hurry_len);
            let tank = &mut self.tanks[self.held];
            let gain = tank.gain.target();
            tank.gain.snap(held_gain);
            tank.gain.set_target(gain, hurry_len);
            if !self.freeze_param {
                tank.unlock(freeze_len, hurry_len);
            }
            self.aim_layer();
        }
    }

    /// After the spare tank's tick: measures a new chord, and puts a layer to
    /// sleep that is unfed and silent for two passes of the longest line.
    #[inline]
    fn tend_spare(&mut self, fed: bool) {
        let tank = &mut self.tanks[1 - self.held];
        #[cfg(test)]
        {
            self.tank_peak = self.tank_peak.max(tank.peak_last());
        }
        match &mut self.spare {
            Spare::Asleep => {}
            Spare::Melt(m) => {
                let cap = match m.settle {
                    Some(_) => self.meter_locked,
                    None => self.meter_live,
                };
                tank.loudness.tick(tank.power(), cap);
            }
            Spare::Layer { quiet } => {
                if fed || tank.level >= TANK_EMPTY {
                    *quiet = 0;
                    return;
                }
                *quiet += 1;
                if *quiet as f32 > 2.0 * self.base[N - 1] {
                    tank.vacate();
                    self.spare = Spare::Asleep;
                }
            }
        }
    }

    #[cfg(test)]
    fn tank_has_subnormals(&self) -> bool {
        self.tanks.iter().any(|t| {
            t.lines
                .iter()
                .any(|l| l.samples().iter().any(|v| v.is_subnormal()))
                || t.damp.iter().any(|v| v.is_subnormal())
        })
    }
}

/// The octave-up shimmer to add to a tank's input (before the injection
/// gain): its last wet output shifted, scaled by `amount` and backed off as
/// the tank gets loud. Zero (and the shifter idle) at amount 0.
#[inline]
fn shimmer_return(tank: &mut Tank, amount: f32, c: &ShimmerCoeffs) -> [f32; 2] {
    if amount <= 0.0 {
        if tank.shimmer.active {
            tank.shimmer.clear();
        }
        return [0.0; 2];
    }
    let y = tank.shimmer.process(tank.wet, c);
    let g = amount * SHIMMER_GAIN / (1.0 + SHIMMER_GUARD * tank.level);
    [y[0] * g, y[1] * g]
}

#[cfg(test)]
impl Tank {
    /// Peak of the last line writes (the saturator is the identity below
    /// its knee, so this crosses the knee exactly when the input did).
    fn peak_last(&self) -> f32 {
        self.lines.iter().fold(0.0, |m, l| m.max(l.tap(0).abs()))
    }
}

/// Exact identity up to `TANK_KNEE`, then a tanh curve (matching slope at
/// the knee) towards `TANK_LIMIT`.
#[inline]
fn soft_limit(x: f32) -> f32 {
    let a = x.abs();
    if a <= TANK_KNEE {
        x
    } else {
        let room = TANK_LIMIT - TANK_KNEE;
        (TANK_KNEE + room * ((a - TANK_KNEE) / room).tanh()).copysign(x)
    }
}

/// In-place normalized 8-point fast Walsh–Hadamard transform (orthogonal).
#[inline]
fn hadamard8(x: &mut [f32; N]) {
    let mut h = 1;
    while h < N {
        let mut i = 0;
        while i < N {
            for j in i..i + h {
                let a = x[j];
                let b = x[j + h];
                x[j] = a + b;
                x[j + h] = a - b;
            }
            i += h * 2;
        }
        h *= 2;
    }
    let norm = 1.0 / (N as f32).sqrt();
    for v in x.iter_mut() {
        *v *= norm;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{peak, rms, Noise, SR};

    fn reverb(p: ReverbParams) -> LushReverb {
        let mut r = LushReverb::new();
        r.initialize(SR);
        r.set_params(&p);
        r
    }

    fn run(r: &mut LushReverb, noise: Option<&mut Noise>, seconds: f32) -> (Vec<f32>, Vec<f32>) {
        let n = (seconds * SR) as usize;
        let (mut l, mut r_) = match noise {
            Some(nz) => (nz.block(n, 0.5), nz.block(n, 0.5)),
            None => (vec![0.0; n], vec![0.0; n]),
        };
        for (cl, cr) in l.chunks_mut(512).zip(r_.chunks_mut(512)) {
            r.process_block(cl, cr);
        }
        (l, r_)
    }

    const WET: ReverbParams = ReverbParams {
        size: 0.5,
        mix: 1.0,
        tone: 0.5,
        sway: 0.5,
        freeze: false,
        shimmer: 0.0,
        play_over: false,
        ..ReverbParams::NEUTRAL
    };

    #[test]
    fn hadamard_is_orthogonal() {
        let mut x = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        hadamard8(&mut x);
        let energy: f32 = x.iter().map(|v| v * v).sum();
        assert!((energy - 1.0).abs() < 1e-6);
    }

    #[test]
    fn impulse_leaves_a_tail_and_zero_mix_is_dry() {
        let mut r = reverb(WET);
        let mut l = vec![0.0; SR as usize];
        let mut rr = vec![0.0; SR as usize];
        l[0] = 1.0;
        rr[0] = 1.0;
        r.process_block(&mut l, &mut rr);
        let tail = &l[(0.2 * SR) as usize..(0.5 * SR) as usize];
        assert!(rms(tail) > 1e-3);
        assert!(l.iter().chain(rr.iter()).all(|v| v.is_finite()));

        let mut dry = reverb(ReverbParams { mix: 0.0, ..WET });
        let mut noise = Noise::new(2);
        let src = noise.block(4_096, 0.7);
        let (mut l, mut rr) = (src.clone(), src.clone());
        dry.process_block(&mut l, &mut rr);
        assert_eq!(l, src);
        assert_eq!(rr, src);
    }

    #[test]
    fn freeze_retains_tail_for_ten_seconds() {
        let mut r = reverb(WET);
        let mut noise = Noise::new(9);
        run(&mut r, Some(&mut noise), 1.0);
        r.set_params(&ReverbParams {
            freeze: true,
            ..WET
        });
        run(&mut r, None, 0.1);
        let (start, _) = run(&mut r, None, 0.5);
        run(&mut r, None, 10.0);
        let (end, _) = run(&mut r, None, 0.5);
        let (r0, r1) = (rms(&start), rms(&end));
        assert!(r0 > 1e-3, "frozen tail is silent: {r0}");
        assert!(r1 >= 0.5 * r0, "tail decayed: {r0} -> {r1}");
        assert!(r1 <= 2.0 * r0, "tail grew: {r0} -> {r1}");
    }

    #[test]
    fn freeze_mutes_new_input_and_unfreeze_decays() {
        let frozen = ReverbParams {
            freeze: true,
            ..WET
        };
        let mut a = reverb(WET);
        let mut b = reverb(WET);
        let mut na = Noise::new(4);
        let mut nb = Noise::new(4);
        run(&mut a, Some(&mut na), 1.0);
        run(&mut b, Some(&mut nb), 1.0);
        a.set_params(&frozen);
        b.set_params(&frozen);
        run(&mut a, None, 0.1);
        run(&mut b, None, 0.1);

        let mut loud = Noise::new(99);
        let (la, ra) = run(&mut a, Some(&mut loud), 2.0);
        let (lb, rb) = run(&mut b, None, 2.0);
        // Outputs equal up to the rounding of `dry + mix * (wet - dry)`.
        let max_diff = la
            .iter()
            .zip(&lb)
            .chain(ra.iter().zip(&rb))
            .fold(0.0_f32, |m, (x, y)| m.max((x - y).abs()));
        assert!(max_diff < 1e-5, "input leaked into frozen tank: {max_diff}");

        let frozen_rms = rms(&lb);
        b.set_params(&ReverbParams { size: 0.0, ..WET });
        run(&mut b, None, 3.0);
        let (after, _) = run(&mut b, None, 0.5);
        assert!(rms(&after) < 0.01 * frozen_rms);
    }

    #[test]
    fn max_settings_stay_stable_for_thirty_seconds() {
        let mut r = reverb(ReverbParams {
            size: 1.0,
            mix: 1.0,
            tone: 1.0,
            sway: 1.0,
            freeze: false,
            shimmer: 0.0,
            play_over: false,
            ..ReverbParams::NEUTRAL
        });
        let mut noise = Noise::new(13);
        for _ in 0..30 {
            let (l, rr) = run(&mut r, Some(&mut noise), 1.0);
            assert!(l.iter().chain(rr.iter()).all(|v| v.is_finite()));
            assert!(peak(&l).max(peak(&rr)) < 32.0);
        }
    }

    #[test]
    fn tiny_input_leaves_no_subnormals() {
        let mut r = reverb(ReverbParams { size: 0.0, ..WET });
        let mut noise = Noise::new(21);
        run(&mut r, Some(&mut noise), 0.2);
        let n = (5.0 * SR) as usize;
        let mut l = vec![1.0e-30_f32; n];
        let mut rr = vec![-1.0e-30_f32; n];
        r.process_block(&mut l, &mut rr);
        assert!(!r.tank_has_subnormals());
    }
}

#[cfg(test)]
mod fault_tests {
    use super::*;
    use crate::test_util::{rms, SR};

    fn reverb(p: ReverbParams) -> LushReverb {
        let mut r = LushReverb::new();
        r.initialize(SR);
        r.set_params(&p);
        r
    }

    /// A sustained "fuzzed chord": four detuned saws through a hard tanh.
    fn fuzzed_chord(n: usize, drive: f32, start: usize) -> Vec<f32> {
        let freqs = [110.0, 164.8, 220.0, 277.2];
        (start..start + n)
            .map(|i| {
                let t = i as f32 / SR;
                let s: f32 = freqs.iter().map(|f| 2.0 * (t * f).fract() - 1.0).sum();
                (drive * 0.25 * s).tanh() * 0.5
            })
            .collect()
    }

    /// Runs `seconds` of the chord (or silence); returns the wet L output.
    fn run(r: &mut LushReverb, at: &mut usize, seconds: f32, drive: Option<f32>) -> Vec<f32> {
        let n = (seconds * SR) as usize;
        let src = match drive {
            Some(d) => fuzzed_chord(n, d, *at),
            None => vec![0.0; n],
        };
        *at += n;
        let (mut l, mut rr) = (src.clone(), src);
        for (cl, cr) in l.chunks_mut(512).zip(rr.chunks_mut(512)) {
            r.process_block(cl, cr);
        }
        l
    }

    fn db(x: f32) -> f32 {
        20.0 * x.max(1e-12).log10()
    }

    fn wet(size: f32) -> ReverbParams {
        ReverbParams {
            size,
            mix: 1.0,
            tone: 0.5,
            sway: 0.3,
            freeze: false,
            shimmer: 0.0,
            play_over: false,
            ..ReverbParams::NEUTRAL
        }
    }

    /// Fault 4: the wet level follows the input level at every Size (old:
    /// +4 dB at Size 0.6 and +16 dB at Size 1 with Tone 1, steady state).
    #[test]
    fn wet_level_tracks_input_across_sizes() {
        let input = rms(&fuzzed_chord(SR as usize, 8.0, 0));
        let mut report = Vec::new();
        for tone in [0.5, 1.0] {
            for size in [0.0, 0.5, 0.8, 1.0] {
                let mut r = reverb(ReverbParams { tone, ..wet(size) });
                let mut at = 0;
                // Five energy time constants (RT60 / 13.8 each).
                let settle = (0.36 * rt60_for_size(size)).max(1.0);
                run(&mut r, &mut at, settle, Some(8.0));
                let out = run(&mut r, &mut at, 1.0, Some(8.0));
                report.push((tone, size, db(rms(&out) / input)));
            }
        }
        eprintln!("wet over input (tone, size, dB): {report:?}");
        for (tone, _, g) in &report {
            // Tone 1 keeps every high in the loop plus the shimmer boost.
            let hi = if *tone > 0.9 { 6.0 } else { 3.0 };
            assert!(*g > -3.0 && *g < hi, "{report:?}");
        }
    }

    /// Fault 4: a hot fuzzed chord at Size 1 / Tone 1 never reaches the
    /// tank saturator (old: the +-8 hard clamp acted inside the loop).
    #[test]
    fn hot_chord_stays_under_the_tank_knee() {
        let mut r = reverb(ReverbParams {
            tone: 1.0,
            sway: 1.0,
            ..wet(1.0)
        });
        let mut at = 0;
        run(&mut r, &mut at, 25.0, Some(40.0));
        eprintln!("tank peak {}", r.tank_peak);
        assert!(r.tank_peak < TANK_KNEE, "tank peak {}", r.tank_peak);
    }

    fn chord_then_freeze(size: f32) -> (LushReverb, usize) {
        let mut r = reverb(wet(size));
        let mut at = 0;
        run(&mut r, &mut at, 1.5, Some(8.0));
        r.set_params(&ReverbParams {
            freeze: true,
            ..wet(size)
        });
        assert_eq!(r.freeze_state(), (false, true), "full tank freezes at once");
        run(&mut r, &mut at, 0.2, None);
        (r, at)
    }

    /// Freeze stays lossless (old test allowed 0.5x..2x).
    #[test]
    fn freeze_is_lossless_over_ten_seconds() {
        let (mut r, mut at) = chord_then_freeze(0.5);
        let a = rms(&run(&mut r, &mut at, 1.0, None));
        run(&mut r, &mut at, 10.0, None);
        let b = rms(&run(&mut r, &mut at, 1.0, None));
        assert!(a > 1e-2 && db(b / a).abs() < 0.1, "{a} -> {b}");
    }

    /// Fault 1: a host reset while frozen keeps the wall (old: silence).
    #[test]
    fn reset_while_frozen_keeps_the_tank() {
        let (mut r, mut at) = chord_then_freeze(0.5);
        let before = rms(&run(&mut r, &mut at, 0.5, None));
        r.reset();
        r.set_params(&ReverbParams {
            freeze: true,
            ..wet(0.5)
        });
        assert_eq!(r.freeze_state(), (false, true));
        let after = rms(&run(&mut r, &mut at, 0.5, None));
        assert!(db(after / before).abs() < 0.5, "{before} -> {after}");
    }

    /// Fault 1: Freeze on with an empty tank (project load) is armed: silence
    /// never locks it, a reset before the lock re-arms, and signal fills the
    /// tank and then locks it.
    #[test]
    fn freeze_on_an_empty_tank_arms_then_locks() {
        let frozen = ReverbParams {
            freeze: true,
            ..wet(0.5)
        };
        let mut r = reverb(frozen);
        assert_eq!(r.freeze_state(), (true, false));
        let mut at = 0;
        run(&mut r, &mut at, 3.0, None);
        assert_eq!(r.freeze_state(), (true, false), "silence locked it");

        run(&mut r, &mut at, 1.0, Some(8.0));
        r.reset();
        r.set_params(&frozen);
        assert_eq!(r.freeze_state(), (true, false), "reset before lock");

        run(&mut r, &mut at, 1.0, Some(8.0));
        assert_eq!(r.freeze_state(), (true, false), "locked too early");
        run(&mut r, &mut at, 0.6, Some(8.0));
        assert_eq!(r.freeze_state(), (false, true), "never locked");
        run(&mut r, &mut at, 0.2, None);
        let a = rms(&run(&mut r, &mut at, 1.0, None));
        run(&mut r, &mut at, 4.0, None);
        let b = rms(&run(&mut r, &mut at, 1.0, None));
        assert!(a > 1e-2 && db(b / a).abs() < 0.1, "{a} -> {b}");

        // Freeze pressed over silence arms as well.
        let mut r = reverb(wet(0.5));
        run(&mut r, &mut at, 0.2, None);
        r.set_params(&frozen);
        assert_eq!(r.freeze_state(), (true, false));
    }

    /// Runs `seconds` of the chord scaled to `level_db` (its peak is about
    /// -6 dBFS at 0 dB).
    fn run_at(r: &mut LushReverb, at: &mut usize, seconds: f32, level_db: f32) {
        let n = (seconds * SR) as usize;
        let g = 10.0_f32.powf(level_db / 20.0);
        let src: Vec<f32> = fuzzed_chord(n, 8.0, *at).iter().map(|v| v * g).collect();
        *at += n;
        let (mut l, mut rr) = (src.clone(), src);
        for (cl, cr) in l.chunks_mut(512).zip(rr.chunks_mut(512)) {
            r.process_block(cl, cr);
        }
    }

    /// An armed Freeze locks only onto a clearly audible tank: a quiet
    /// -50 dBFS passage locks at any Size, hum at -80 dBFS never does, the
    /// count starts over when the tank drops, and Freeze pressed over an
    /// inaudible tail arms instead of locking.
    #[test]
    fn armed_freeze_locks_only_onto_an_audible_tank() {
        let frozen = |size| ReverbParams {
            freeze: true,
            ..wet(size)
        };
        let chord_rms_db = 20.0 * rms(&fuzzed_chord(48_000, 8.0, 0)).log10();
        for size in [0.0, 1.0] {
            let mut r = reverb(frozen(size));
            let mut at = 0;
            run_at(&mut r, &mut at, 2.5, -50.0 - chord_rms_db);
            assert_eq!(r.freeze_state(), (false, true), "size {size}: quiet chord");

            let mut r = reverb(frozen(size));
            run_at(&mut r, &mut at, 6.0, -80.0 - chord_rms_db);
            assert_eq!(r.freeze_state(), (true, false), "size {size}: hum locked");
        }

        // Audible bursts shorter than the fill time never add up to a lock.
        let mut r = reverb(frozen(0.0));
        let mut at = 0;
        for _ in 0..4 {
            run_at(&mut r, &mut at, 0.6, 0.0);
            run(&mut r, &mut at, 1.5, None);
        }
        assert_eq!(r.freeze_state(), (true, false), "bursts locked it");

        // Freeze pressed over a tail that decayed below audibility arms.
        let mut r = reverb(wet(0.3));
        run_at(&mut r, &mut at, 1.0, 0.0);
        run(&mut r, &mut at, 6.0, None);
        r.set_params(&frozen(0.3));
        assert_eq!(r.freeze_state(), (true, false), "inaudible tail locked");
    }

    /// Fingerprint of the output at Size 0.4 and above, running and frozen,
    /// pinned on the code before rooms, Shimmer and Play Over existed: these
    /// sizes must sound as they did. The comparison allows the last-digit
    /// differences between the `sin`/`exp` of different C libraries.
    fn fingerprint(size: f32, sway: f32) -> (f64, f64) {
        let p = ReverbParams {
            sway,
            tone: 0.6,
            ..wet(size)
        };
        let mut r = reverb(p);
        let mut at = 0;
        let mut out = run(&mut r, &mut at, 1.0, Some(8.0));
        r.set_params(&ReverbParams { freeze: true, ..p });
        out.extend(run(&mut r, &mut at, 1.0, None));
        let energy: f64 = out.iter().map(|v| f64::from(*v).powi(2)).sum();
        let shape: f64 = out
            .iter()
            .enumerate()
            .map(|(i, v)| f64::from(*v) * ((i % 977) as f64 - 488.0))
            .sum();
        (energy, shape)
    }

    #[test]
    fn sizes_from_0_4_sound_as_before() {
        let pinned = [
            (0.4, 0.0, (11_008.334_357_676_846, -419.552_599_978_909_7)),
            (0.6, 0.3, (8_570.843_055_757_561, 5_287.566_477_812_667)),
            (1.0, 1.0, (4_147.872_503_244_98, 1_625.595_435_410_636_1)),
        ];
        for (size, sway, want) in pinned {
            let got = fingerprint(size, sway);
            let (energy, shape): (f64, f64) = want;
            assert!(
                (got.0 - energy).abs() <= 1e-6 * energy && (got.1 - shape).abs() <= 2e-5 * energy,
                "size {size} sway {sway}: got {got:?}, want {want:?}"
            );
        }
    }
}

#[cfg(test)]
mod follow_tests;

#[cfg(test)]
mod layer_tests {
    use super::*;
    use crate::test_util::{rms, sine, SR};

    fn params(size: f32) -> ReverbParams {
        ReverbParams {
            size,
            mix: 1.0,
            tone: 0.5,
            sway: 0.3,
            ..ReverbParams::NEUTRAL
        }
    }

    fn reverb(p: ReverbParams) -> LushReverb {
        let mut r = LushReverb::new();
        r.initialize(SR);
        r.set_params(&p);
        r
    }

    /// Processes `src` (mono, both channels) in 64-sample blocks, calling
    /// `each` with the block index first. Returns the left output.
    fn process(
        r: &mut LushReverb,
        src: &[f32],
        mut each: impl FnMut(&mut LushReverb, usize),
    ) -> Vec<f32> {
        let (mut l, mut rr) = (src.to_vec(), src.to_vec());
        for (i, (cl, cr)) in l.chunks_mut(64).zip(rr.chunks_mut(64)).enumerate() {
            each(r, i);
            r.process_block(cl, cr);
        }
        l
    }

    fn silence(s: f32) -> Vec<f32> {
        vec![0.0; (s * SR) as usize]
    }

    /// Three sines (A2 E3 A3), 0.3 peak each.
    fn chord(s: f32) -> Vec<f32> {
        let n = (s * SR) as usize;
        let (a, b, c) = (
            sine(110.0, 0.3, n),
            sine(164.8, 0.3, n),
            sine(220.0, 0.3, n),
        );
        (0..n).map(|i| a[i] + b[i] + c[i]).collect()
    }

    fn db(x: f32) -> f32 {
        20.0 * x.max(1e-12).log10()
    }

    /// Power (dB) at `f` Hz over `y` (single-bin DFT).
    fn tone_db(y: &[f32], f: f32) -> f32 {
        let w = TAU * f / SR;
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (i, v) in y.iter().enumerate() {
            re += f64::from(*v) * f64::from(w * i as f32).cos();
            im += f64::from(*v) * f64::from(w * i as f32).sin();
        }
        let p = (re * re + im * im) / (y.len() as f64).powi(2);
        (10.0 * p.max(1e-30).log10()) as f32
    }

    /// Power (dB) between `lo` and `hi` Hz (1 Hz steps; `y` should be 1 s).
    fn band_db(y: &[f32], lo: u32, hi: u32) -> f32 {
        let p: f64 = (lo..=hi)
            .map(|f| 10.0_f64.powf(f64::from(tone_db(y, f as f32)) / 10.0))
            .sum();
        (10.0 * p.max(1e-30).log10()) as f32
    }

    fn first_arrival_ms(size: f32) -> f32 {
        let mut r = reverb(ReverbParams {
            sway: 0.0,
            ..params(size)
        });
        let mut x = silence(0.3);
        x[0] = 1.0;
        let y = process(&mut r, &x, |_, _| {});
        let peak = y.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
        let first = y
            .iter()
            .skip(1)
            .position(|v| v.abs() > 0.01 * peak)
            .unwrap_or(0)
            + 1;
        first as f32 * 1000.0 / SR
    }

    /// Small sizes are rooms: the first reflection arrives after about 6 ms
    /// at Size 0 (was 40 ms at every size), from 0.4 up nothing changed.
    #[test]
    fn small_sizes_are_rooms() {
        let t: Vec<f32> = [0.0, 0.2, 0.4, 1.0].map(first_arrival_ms).to_vec();
        eprintln!("first arrival at size 0 / 0.2 / 0.4 / 1: {t:?} ms");
        assert!(t[0] > 4.0 && t[0] < 8.0, "{t:?}");
        assert!(t[1] > 10.0 && t[1] < 25.0, "{t:?}");
        assert!(t[2] > 39.0 && t[2] < 42.0 && t[3] == t[2], "{t:?}");
        assert_eq!(room_scale(0.4), 1.0);
        assert_eq!(room_scale(0.0), ROOM_MIN_SCALE);
        // The small room still decays over its RT60 (0.25 s at Size 0).
        let mut r = reverb(params(0.0));
        let mut x = silence(1.0);
        x[0] = 1.0;
        let y = process(&mut r, &x, |_, _| {});
        let early = rms(&y[..(0.05 * SR) as usize]);
        let late = rms(&y[(0.5 * SR) as usize..]);
        assert!(db(late / early) < -40.0, "{:.1} dB", db(late / early));
    }

    /// Largest |second difference| of `y` (clicks show up there).
    fn max_d2(y: &[f32]) -> f32 {
        y.windows(3)
            .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
            .fold(0.0, f32::max)
    }

    /// Sweeping Size through the room range glides: no sample jumps beyond
    /// what the static sizes produce, and the level stays sensible.
    #[test]
    fn size_sweep_is_click_free() {
        let src = chord(6.0);
        let still = |size| {
            let mut r = reverb(params(size));
            max_d2(&process(&mut r, &src, |_, _| {})[24_000..])
        };
        let reference = [0.0, 0.1, 0.2, 0.3, 0.5]
            .map(still)
            .iter()
            .fold(0.0, |m: f32, v| m.max(*v));
        let mut r = reverb(params(0.0));
        let blocks = src.len() / 64;
        let y = process(&mut r, &src, |r, i| {
            // 0 -> 0.5 -> 0 -> 0.5 over 6 s, a full sweep every 2 s.
            let t = (i as f32 / blocks as f32 * 3.0).fract();
            let size = 0.5 * (1.0 - (2.0 * t - 1.0).abs());
            r.set_params(&params(size));
        });
        let swept = max_d2(&y[24_000..]);
        // A click is a second-difference spike well above its 10 ms
        // surroundings; the Doppler of the gliding delays only raises the
        // level of the whole passage a little.
        let d2: Vec<f32> = y
            .windows(3)
            .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
            .collect();
        let spike = (24_000..d2.len() - 480)
            .map(|i| {
                let local = d2[i - 480..i - 2]
                    .iter()
                    .chain(&d2[i + 3..i + 480])
                    .fold(1e-9_f32, |m, v| m.max(*v));
                d2[i] / local
            })
            .fold(0.0_f32, f32::max);
        eprintln!("max second difference: still {reference}, swept {swept}, spike ratio {spike}");
        assert!(spike < 2.0, "spike ratio {spike}");
        assert!(swept < 2.0 * reference, "still {reference}, swept {swept}");
        assert!(y.iter().all(|v| v.is_finite()));
    }

    /// Noise rings in (broadband, so the frozen level does not beat), then
    /// Freeze locks it.
    fn chord_then_freeze(p: ReverbParams) -> LushReverb {
        let noise = crate::test_util::Noise::new(9).block((1.5 * SR) as usize, 0.3);
        freeze_on(p, &noise)
    }

    fn freeze_on(p: ReverbParams, src: &[f32]) -> LushReverb {
        let mut r = reverb(ReverbParams { freeze: false, ..p });
        process(&mut r, src, |_, _| {});
        r.set_params(&ReverbParams { freeze: true, ..p });
        assert_eq!(r.freeze_state(), (false, true));
        process(&mut r, &silence(0.2), |_, _| {});
        r
    }

    /// Freeze stays lossless at room sizes, also while Size moves.
    #[test]
    fn freeze_is_lossless_at_room_sizes() {
        for size in [0.0, 0.2] {
            let mut r = chord_then_freeze(params(size));
            let a = rms(&process(&mut r, &silence(1.0), |_, _| {}));
            process(&mut r, &silence(8.0), |r, i| {
                let s = if (i / 500) % 2 == 0 { 0.0 } else { 0.3 };
                r.set_params(&ReverbParams {
                    freeze: true,
                    ..params(s)
                });
            });
            r.set_params(&ReverbParams {
                freeze: true,
                ..params(size)
            });
            let b = rms(&process(&mut r, &silence(1.0), |_, _| {}));
            assert!(a > 1e-2 && db(b / a).abs() < 0.1, "size {size}: {a} -> {b}");
        }
    }

    fn shimmer(size: f32, amount: f32) -> ReverbParams {
        ReverbParams {
            shimmer: amount,
            ..params(size)
        }
    }

    /// Shimmer builds octaves above the input over time.
    #[test]
    fn shimmer_blooms_octaves_up() {
        let src = sine(220.0, 0.5, (4.0 * SR) as usize);
        let octaves = |amount| {
            let mut r = reverb(shimmer(0.6, amount));
            let y = process(&mut r, &src, |_, _| {});
            let tail = &y[3 * SR as usize..];
            let base = band_db(tail, 200, 240);
            (
                band_db(tail, 400, 480) - base,
                band_db(tail, 800, 960) - base,
            )
        };
        let (off, on) = (octaves(0.0), octaves(1.0));
        eprintln!("octave, two octaves over the note: off {off:?}, on {on:?}");
        assert!(on.0 > off.0 + 20.0 && on.0 > -10.0, "{off:?} {on:?}");
        assert!(on.1 > off.1 + 20.0 && on.1 > -20.0, "{off:?} {on:?}");
    }

    /// The worst case (Size 1, Tone 1, Sway 1, Shimmer 1, a hot chord)
    /// stays under the tank knee and dies away once the input stops.
    #[test]
    fn shimmer_never_runs_away() {
        let p = ReverbParams {
            tone: 1.0,
            sway: 1.0,
            ..shimmer(1.0, 1.0)
        };
        let mut r = reverb(p);
        let hot: Vec<f32> = chord(20.0).iter().map(|v| (4.0 * v).tanh()).collect();
        let y = process(&mut r, &hot, |_, _| {});
        let level = db(rms(&y[(18.0 * SR) as usize..]) / rms(&hot));
        let start = rms(&process(&mut r, &silence(1.0), |_, _| {}));
        process(&mut r, &silence(18.0), |_, _| {});
        let end = rms(&process(&mut r, &silence(1.0), |_, _| {}));
        eprintln!(
            "wet over input {level:.1} dB, tank peak {}, tail {start} -> {end}",
            r.tank_peak
        );
        assert!(r.tank_peak < TANK_KNEE, "tank peak {}", r.tank_peak);
        assert!(level < 6.0, "{level:.1} dB");
        assert!(end < start, "tail grew: {start} -> {end}");
    }

    /// Fault: at Tone 1 without Sway, doubled highs above a quarter of the
    /// sample rate folded back and rang in closed loops (one at fs / 3): the
    /// tail grew by up to 19 dB after the input stopped. Now it never grows and
    /// falls by more than 6 dB in 30 s even at Size 1 (RT60 60 s), at 44.1,
    /// 48 and 96 kHz (a grid over Size, Tone, Sway 0..0.3 and Shimmer was
    /// checked by a probe).
    #[test]
    fn bright_still_shimmer_tail_decays() {
        for (sr, size) in [
            (44_100.0, 0.85),
            (44_100.0, 1.0),
            (48_000.0, 1.0),
            (96_000.0, 1.0),
        ] {
            let p = ReverbParams {
                tone: 1.0,
                sway: 0.0,
                ..shimmer(size, 1.0)
            };
            let mut r = LushReverb::new();
            r.initialize(sr);
            r.set_params(&p);
            let secs = |s: f32| (s * sr) as usize;
            // Bright broadband material, as from a fuzzed synth.
            let src = crate::test_util::Noise::new(3).block(secs(4.0), 0.3);
            process(&mut r, &src, |_, _| {});
            let level = |r: &mut LushReverb| rms(&process(r, &vec![0.0; secs(1.0)], |_, _| {}));
            // 1 s levels every 5 s over 30 s, relative to the first.
            let start = level(&mut r);
            let curve: Vec<f32> = (0..6)
                .map(|_| {
                    process(&mut r, &vec![0.0; secs(4.0)], |_, _| {});
                    db(level(&mut r) / start)
                })
                .collect();
            eprintln!("{sr} Hz, size {size}: tail every 5 s {curve:.1?} dB");
            assert!(start > 1e-3, "{sr} Hz size {size}: silent");
            assert!(
                curve.iter().all(|v| *v < 1.0),
                "{sr} Hz size {size}: grew {curve:.1?}"
            );
            assert!(curve[5] < -6.0, "{sr} Hz size {size}: {curve:.1?}");
        }
    }

    /// The Play Over layer (bright, still, full Shimmer) rings out and
    /// sleeps after the playing stops (old: it held itself up for good).
    #[test]
    fn bright_shimmer_play_over_layer_sleeps() {
        let p = ReverbParams {
            tone: 1.0,
            sway: 0.0,
            ..shimmer(0.5, 1.0)
        };
        let mut r = chord_then_freeze(p);
        let po = ReverbParams {
            freeze: true,
            play_over: true,
            ..p
        };
        r.set_params(&po);
        let frozen = rms(&process(&mut r, &silence(1.0), |_, _| {}));
        process(&mut r, &sine(659.3, 0.4, (3.0 * SR) as usize), |_, _| {});
        process(&mut r, &silence(12.0), |_, _| {});
        let after = rms(&process(&mut r, &silence(1.0), |_, _| {}));
        eprintln!("frozen {frozen}, 12 s after the playing {after}");
        assert!(!r.live_layer_running(), "live layer still running");
        assert!(db(after / frozen).abs() < 0.5, "{frozen} -> {after}");
    }

    /// A frozen tank with Shimmer stays lossless (no energy is added).
    #[test]
    fn shimmer_freeze_stays_lossless() {
        // 2 s windows over 24 s: the frozen level wanders by about 1 %
        // (the frozen modes beat), but does not grow.
        let mut r = chord_then_freeze(shimmer(0.6, 1.0));
        let v: Vec<f32> = (0..12)
            .map(|_| rms(&process(&mut r, &silence(2.0), |_, _| {})))
            .collect();
        let mean = |w: &[f32]| w.iter().sum::<f32>() / w.len() as f32;
        let drift = db(mean(&v[8..]) / mean(&v[..4]));
        assert!(v[0] > 1e-2 && drift.abs() < 0.1, "{drift:.2} dB: {v:?}");
    }

    fn frozen(play_over: bool) -> ReverbParams {
        ReverbParams {
            freeze: true,
            play_over,
            ..params(0.6)
        }
    }

    /// Play Over: while frozen, a new note rings through a live layer over
    /// the untouched frozen chord (without it the note is muted).
    #[test]
    fn play_over_layers_new_notes_over_the_frozen_chord() {
        let tones = |play_over: bool| {
            let mut r = chord_then_freeze(params(0.6));
            r.set_params(&frozen(play_over));
            let melody = sine(659.3, 0.4, (3.0 * SR) as usize);
            let y = process(&mut r, &melody, |_, _| {});
            let tail = &y[(2.0 * SR) as usize..];
            (
                tone_db(tail, 659.3),
                tone_db(tail, 110.0),
                r.live_layer_running(),
            )
        };
        let (off, on) = (tones(false), tones(true));
        eprintln!("(new note, frozen chord, layer running): off {off:?}, on {on:?}");
        assert!(on.0 > off.0 + 30.0, "{off:?} {on:?}");
        assert!((on.1 - off.1).abs() < 1.0, "{off:?} {on:?}");
        assert!(on.2 && !off.2);
    }

    /// Leaving Freeze with Play Over while playing: no click, no jump.
    #[test]
    fn leaving_freeze_with_play_over_is_smooth() {
        // A tonal frozen chord (no Sway), so a click would stand out.
        let p = ReverbParams {
            sway: 0.0,
            ..frozen(true)
        };
        let mut r = freeze_on(p, &chord(1.5));
        let melody = sine(659.3, 0.4, (2.0 * SR) as usize);
        let switch = (1.5 * SR) as usize / 64;
        let y = process(&mut r, &melody, |r, i| {
            r.set_params(&ReverbParams {
                freeze: i < switch,
                ..p
            });
        });
        let at = switch * 64;
        let ms = |a: usize, b: usize| rms(&y[a..b]);
        let w = (0.05 * SR) as usize;
        let jump = db(ms(at, at + w) / ms(at - w, at));
        let before = max_d2(&y[at - 24_000..at]);
        let around = max_d2(&y[at - 64..at + w]);
        eprintln!("level step {jump:.2} dB, d2 before {before}, around {around}");
        assert!(jump.abs() < 1.5, "{jump:.2} dB");
        assert!(around < 1.5 * before, "{before} -> {around}");
    }

    /// The live layer costs nothing unless fed: it sleeps after its tail,
    /// and never wakes without Play Over or input.
    #[test]
    fn live_layer_runs_only_while_in_use() {
        let mut r = chord_then_freeze(ReverbParams {
            play_over: true,
            ..params(0.2)
        });
        // The diffusers' last bit of chord wakes it; then it sleeps.
        process(&mut r, &silence(3.0), |_, _| {});
        assert!(!r.live_layer_running(), "never slept");
        process(&mut r, &silence(0.5), |_, _| {});
        assert!(!r.live_layer_running(), "woke on silence");
        process(&mut r, &chord(0.5), |_, _| {});
        assert!(r.live_layer_running());
        process(&mut r, &silence(3.0), |_, _| {});
        assert!(!r.live_layer_running(), "never slept");
        r.set_params(&ReverbParams {
            freeze: true,
            ..params(0.2)
        });
        process(&mut r, &silence(0.1), |_, _| {});
        process(&mut r, &chord(0.5), |_, _| {});
        assert!(!r.live_layer_running(), "ran without Play Over");
    }

    /// Reset and re-activation keep the frozen layer and clear the live one.
    #[test]
    fn reset_keeps_the_frozen_layer_and_clears_play_over() {
        let mut r = chord_then_freeze(frozen(true));
        r.set_params(&frozen(true));
        process(&mut r, &chord(0.5), |_, _| {});
        let frozen_only = |r: &mut LushReverb| {
            r.set_params(&frozen(true));
            assert!(!r.live_layer_running());
            assert_eq!(r.freeze_state(), (false, true));
            rms(&process(r, &silence(0.5), |_, _| {}))
        };
        r.reset();
        let a = frozen_only(&mut r);
        r.initialize(SR);
        let b = frozen_only(&mut r);
        assert!(a > 1e-2 && db(b / a).abs() < 0.5, "{a} -> {b}");
    }
}
