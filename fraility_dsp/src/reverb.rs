//! Lush Reverb: a dense stereo 8-line FDN hall with input diffusion,
//! in-loop damping, Sway (modulated delay reads) and a lossless Freeze.
//!
//! Freeze ramps feedback to exactly 1.0, bypasses damping, mutes the tank
//! input and takes in-loop modulation to zero so every loop read is an
//! integer tap. With the orthogonal Hadamard matrix the frozen loop is then
//! lossless. While frozen, Sway moves to the output taps so the wall keeps
//! its warble without decaying.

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
/// Hard clamp on tank writes: exact identity below the threshold.
const TANK_LIMIT: f32 = 8.0;
const INPUT_LIMIT: f32 = 64.0;
const SMOOTH_MS: f32 = 30.0;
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
    shimmer: f32,
    shimmer_coeff: f32,
    shimmer_lp: [f32; 2],
    needs_snap: bool,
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
            shimmer: 0.0,
            shimmer_coeff: 0.0,
            shimmer_lp: [0.0; 2],
            needs_snap: true,
        };
        r.initialize(44_100.0);
        r
    }

    /// Allocates every tank and diffuser line. Not real-time safe.
    pub fn initialize(&mut self, sample_rate: f32) {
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
        self.reset();
    }

    pub fn reset(&mut self) {
        self.clear_tank();
        for diffs in &mut self.diffusers {
            for ap in diffs {
                ap.line.clear();
            }
        }
        for (i, phase) in self.lfo_phase.iter_mut().enumerate() {
            *phase = i as f32 / N as f32;
        }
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
    }

    pub fn set_params(&mut self, p: &ReverbParams) {
        self.size.set_target(param01(p.size));
        self.mix.set_target(param01(p.mix));
        self.tone.set_target(param01(p.tone));
        self.sway.set_target(param01(p.sway));
        let freeze = if p.freeze { 1.0 } else { 0.0 };
        if self.needs_snap {
            self.needs_snap = false;
            self.size.snap_to_target();
            self.mix.snap_to_target();
            self.tone.snap_to_target();
            self.sway.snap_to_target();
            self.freeze.snap(freeze);
        } else {
            self.freeze.set_target(freeze, self.freeze_len);
        }
    }

    fn update_decay(&mut self, size: f32) {
        let rt60 = rt60_for_size(size);
        let denom = rt60 * self.sample_rate;
        for (g, len) in self.gains.iter_mut().zip(self.lengths) {
            *g = 10.0_f32.powf(-3.0 * len as f32 / denom).min(1.0);
        }
        self.last_size = size;
    }

    fn update_tone(&mut self, tone: f32) {
        let cutoff = 1_200.0 * 15.0_f32.powf(tone);
        let open = ((tone - 0.9) / 0.1).clamp(0.0, 1.0);
        self.damp_coeff = lowpass_coeff(cutoff, self.sample_rate) * (1.0 - open);
        self.shimmer = ((tone - 0.7) / 0.3).clamp(0.0, 1.0) * 0.5;
        self.last_tone = tone;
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
        let inject = [x[0] * in_gain * INPUT_SCALE, x[1] * in_gain * INPUT_SCALE];

        let mut fb = [0.0_f32; N];
        let mut wet = [0.0_f32; 2];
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

        let mut blown = false;
        for (i, (line, v)) in self.lines.iter_mut().zip(fb).enumerate() {
            let w = v + inject[i & 1];
            if !w.is_finite() {
                blown = true;
            }
            line.push(flush_denormal(w.clamp(-TANK_LIMIT, TANK_LIMIT)));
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
