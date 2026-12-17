//! Lush Reverb: a dense stereo 8-line FDN hall with input diffusion,
//! in-loop damping, Sway (modulated delay reads) and a lossless Freeze.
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

use crate::params::ReverbParams;
use crate::util::{
    flush_denormal, lowpass_coeff, ms_to_samples, param01, sanitize, DelayLine, Ramp, Smoother,
};
use std::f32::consts::TAU;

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

#[derive(Debug, Clone, Default)]
struct Allpass {
    line: DelayLine,
    delay: usize,
}

impl Allpass {
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let delayed = self.line.tap(self.delay.saturating_sub(1));
        let w = flush_denormal(x + DIFFUSER_GAIN * delayed);
        self.line.push(w);
        delayed - DIFFUSER_GAIN * w
    }
}

#[derive(Debug, Clone)]
pub struct LushReverb {
    sample_rate: f32,
    lines: [DelayLine; N],
    lengths: [usize; N],
    diffusers: [[Allpass; 4]; 2],
    damp: [f32; N],
    gains: [f32; N],
    lfo_phase: [f32; N],
    lfo_inc: [f32; N],
    max_depth: f32,
    size: Smoother,
    mix: Smoother,
    tone: Smoother,
    sway: Smoother,
    freeze: Ramp,
    freeze_len: u32,
    last_size: f32,
    last_tone: f32,
    damp_coeff: f32,
    /// Injection gain that keeps the tank's steady-state energy (and so the
    /// wet level) near the input level at any Size and Tone.
    comp: f32,
    shimmer: f32,
    shimmer_coeff: f32,
    shimmer_lp: [f32; 2],
    needs_snap: bool,
    /// Freeze is on but the tank was empty: waiting for signal to lock.
    armed: bool,
    arm_count: u32,
    arm_need: u32,
    /// Freeze parameter as last seen by `set_params`.
    freeze_param: bool,
    /// `reset()` kept a frozen tank.
    kept: bool,
    /// Smoothed mean square of the loop reads.
    tank_level: f32,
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
            lines: Default::default(),
            lengths: [1; N],
            diffusers: Default::default(),
            damp: [0.0; N],
            gains: [0.0; N],
            lfo_phase: [0.0; N],
            lfo_inc: [0.0; N],
            max_depth: 0.0,
            size: Smoother::new(0.5),
            mix: Smoother::new(0.0),
            tone: Smoother::new(0.5),
            sway: Smoother::new(0.0),
            freeze: Ramp::new(0.0),
            freeze_len: 1,
            last_size: f32::NAN,
            last_tone: f32::NAN,
            damp_coeff: 0.0,
            comp: 1.0,
            shimmer: 0.0,
            shimmer_coeff: 0.0,
            shimmer_lp: [0.0; 2],
            needs_snap: true,
            armed: false,
            arm_count: 0,
            arm_need: 1,
            freeze_param: false,
            kept: false,
            tank_level: 0.0,
            tank_level_coeff: 0.0,
            #[cfg(test)]
            tank_peak: 0.0,
        };
        r.initialize(44_100.0);
        r
    }

    /// Allocates every tank and diffuser line. Not real-time safe.
    ///
    /// Hosts re-initialize on every activation: at an unchanged sample rate
    /// the lines are kept and this is a `reset()`, so a locked tank survives.
    pub fn initialize(&mut self, sample_rate: f32) {
        if sample_rate == self.sample_rate && self.lines.iter().all(|l| l.capacity() > 4) {
            self.reset();
            return;
        }
        self.sample_rate = sample_rate;
        let scale = sample_rate / 48_000.0;
        self.max_depth = MAX_SWAY_48K * scale;
        let headroom = self.max_depth.ceil() as usize + 8;
        for (i, line) in self.lines.iter_mut().enumerate() {
            let len = ((LINE_LENGTHS_48K[i] * scale).round() as usize).max(headroom + 4);
            self.lengths[i] = len;
            line.allocate(len + headroom);
        }
        for (ch, diffs) in self.diffusers.iter_mut().enumerate() {
            for (k, ap) in diffs.iter_mut().enumerate() {
                let len = ((DIFFUSER_LENGTHS_48K[ch][k] * scale).round() as usize).max(1);
                ap.delay = len;
                ap.line.allocate(len + 1);
            }
        }
        for (inc, rate) in self.lfo_inc.iter_mut().zip(LFO_RATES) {
            *inc = rate / sample_rate;
        }
        for s in [
            &mut self.size,
            &mut self.mix,
            &mut self.tone,
            &mut self.sway,
        ] {
            s.set_time(SMOOTH_MS, sample_rate);
        }
        self.freeze_len = ms_to_samples(FREEZE_FADE_MS, sample_rate).max(1);
        self.shimmer_coeff = lowpass_coeff(3_000.0, sample_rate);
        self.arm_need = ms_to_samples(ARM_FILL_MS, sample_rate).max(1);
        self.tank_level_coeff = crate::util::time_coeff(TANK_LEVEL_MS, sample_rate);
        // The lines were just reallocated: nothing is left to keep.
        self.tank_level = 0.0;
        self.freeze.snap(0.0);
        self.reset();
    }

    /// Clears the reverb, except that a fully frozen (locked) tank is kept
    /// together with its Sway phases. Without a kept tank, Freeze re-arms.
    pub fn reset(&mut self) {
        let keep = self.freeze.value() >= 1.0
            && self.freeze.target() >= 1.0
            && !self.armed
            && self.tank_level > TANK_EMPTY;
        if !keep {
            self.clear_tank();
            for (i, phase) in self.lfo_phase.iter_mut().enumerate() {
                *phase = i as f32 / N as f32;
            }
        }
        for diffs in &mut self.diffusers {
            for ap in diffs {
                ap.line.clear();
            }
        }
        self.kept = keep;
        self.armed = false;
        self.arm_count = 0;
        self.last_size = f32::NAN;
        self.last_tone = f32::NAN;
        self.needs_snap = true;
    }

    fn clear_tank(&mut self) {
        for line in &mut self.lines {
            line.clear();
        }
        self.damp = [0.0; N];
        self.shimmer_lp = [0.0; 2];
        self.tank_level = 0.0;
    }

    /// `(armed, frozen)`: Freeze is waiting for signal, or the tank is
    /// locked (or fading into the lock).
    pub fn freeze_state(&self) -> (bool, bool) {
        (self.armed, self.freeze.target() >= 1.0)
    }

    fn arm(&mut self) {
        self.armed = true;
        self.arm_count = 0;
    }

    pub fn set_params(&mut self, p: &ReverbParams) {
        self.size.set_target(param01(p.size));
        self.mix.set_target(param01(p.mix));
        self.tone.set_target(param01(p.tone));
        self.sway.set_target(param01(p.sway));
        if self.needs_snap {
            self.needs_snap = false;
            self.size.snap_to_target();
            self.mix.snap_to_target();
            self.tone.snap_to_target();
            self.sway.snap_to_target();
            let lock = p.freeze && self.kept;
            self.freeze.snap(if lock { 1.0 } else { 0.0 });
            if p.freeze && !lock {
                self.arm();
            }
            self.kept = false;
        } else if !p.freeze {
            self.armed = false;
            self.freeze.set_target(0.0, self.freeze_len);
        } else if !self.freeze_param {
            if self.tank_level > AUDIBLE_TANK {
                self.freeze.set_target(1.0, self.freeze_len);
            } else {
                self.arm();
            }
        }
        self.freeze_param = p.freeze;
    }

    fn update_decay(&mut self, size: f32) {
        let rt60 = rt60_for_size(size);
        let denom = rt60 * self.sample_rate;
        for (g, len) in self.gains.iter_mut().zip(self.lengths) {
            *g = 10.0_f32.powf(-3.0 * len as f32 / denom).min(1.0);
        }
        self.last_size = size;
        self.update_comp();
    }

    /// Steady-state tank energy gain for noise-like input, averaged over a
    /// few reference frequencies: per line and frequency it is
    /// `1 / (1 - (g |D(f)|)^2)` with `D` the in-loop damping filter.
    fn update_comp(&mut self) {
        let a = self.damp_coeff;
        let mut energy = 0.0;
        for f in COMP_FREQS {
            let w = TAU * f / self.sample_rate;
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

    fn update_tone(&mut self, tone: f32) {
        let cutoff = 1_200.0 * 15.0_f32.powf(tone);
        let open = ((tone - 0.9) / 0.1).clamp(0.0, 1.0);
        self.damp_coeff = lowpass_coeff(cutoff, self.sample_rate) * (1.0 - open);
        self.shimmer = ((tone - 0.7) / 0.3).clamp(0.0, 1.0) * 0.5;
        self.last_tone = tone;
        self.update_comp();
    }

    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (ol, or) = self.process_sample(*l, *r);
            *l = ol;
            *r = or;
        }
    }

    #[inline]
    fn process_sample(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        let dry_l = sanitize(in_l, INPUT_LIMIT);
        let dry_r = sanitize(in_r, INPUT_LIMIT);

        let size = self.size.tick();
        if size != self.last_size {
            self.update_decay(size);
        }
        let tone = self.tone.tick();
        if tone != self.last_tone {
            self.update_tone(tone);
        }
        let mix = self.mix.tick();
        let sway = self.sway.tick();
        if self.armed {
            // The tank must stay audible for the whole fill time: any dip
            // below the threshold starts the count over.
            if self.tank_level > AUDIBLE_TANK {
                self.arm_count += 1;
            } else {
                self.arm_count = 0;
            }
            if self.arm_count >= self.arm_need {
                self.armed = false;
                self.freeze.set_target(1.0, self.freeze_len);
            }
        }
        let frozen = self.freeze.tick();

        let in_gain = 1.0 - frozen;
        let depth = sway * self.max_depth;
        let loop_depth = depth * (1.0 - frozen);
        let damp = self.damp_coeff * (1.0 - frozen);

        // Input diffusion (drains naturally while frozen).
        let mut x = [dry_l * in_gain, dry_r * in_gain];
        for (xc, diffs) in x.iter_mut().zip(self.diffusers.iter_mut()) {
            for ap in diffs.iter_mut() {
                *xc = ap.process(*xc);
            }
        }
        let inj = in_gain * INPUT_SCALE * self.comp;
        let inject = [x[0] * inj, x[1] * inj];

        let mut fb = [0.0_f32; N];
        let mut wet = [0.0_f32; 2];
        let mut level = 0.0;
        for i in 0..N {
            let mut phase = self.lfo_phase[i] + self.lfo_inc[i];
            if phase >= 1.0 {
                phase -= 1.0;
            }
            self.lfo_phase[i] = phase;
            let lfo = if depth > 0.0 {
                (TAU * phase).sin()
            } else {
                0.0
            };

            let line = &self.lines[i];
            let base = (self.lengths[i] - 1) as f32;
            let loop_read = if loop_depth > 0.0 {
                line.tap_hermite(base + loop_depth * lfo)
            } else {
                line.tap(self.lengths[i] - 1)
            };
            let out_read = if depth != loop_depth {
                line.tap_hermite(base + depth * lfo)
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
        self.tank_level = flush_denormal(level + self.tank_level_coeff * (self.tank_level - level));

        let mut blown = false;
        for (i, (line, v)) in self.lines.iter_mut().zip(fb).enumerate() {
            let w = v + inject[i & 1];
            if !w.is_finite() {
                blown = true;
            }
            #[cfg(test)]
            {
                self.tank_peak = self.tank_peak.max(w.abs());
            }
            line.push(flush_denormal(soft_limit(w)));
        }
        if blown {
            self.clear_tank();
            return (dry_l, dry_r);
        }

        let mut out = [0.0_f32; 2];
        for k in 0..2 {
            let w = wet[k] * OUTPUT_SCALE;
            let lp = flush_denormal(w + self.shimmer_coeff * (self.shimmer_lp[k] - w));
            self.shimmer_lp[k] = lp;
            out[k] = w + self.shimmer * (w - lp);
        }

        (
            dry_l + mix * (out[0] - dry_l),
            dry_r + mix * (out[1] - dry_r),
        )
    }

    #[cfg(test)]
    fn tank_has_subnormals(&self) -> bool {
        self.lines
            .iter()
            .any(|l| l.samples().iter().any(|v| v.is_subnormal()))
            || self.damp.iter().any(|v| v.is_subnormal())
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
}
