//! Texture stage (Stage 4, between Lush Reverb and Sculpt EQ):
//! `Drift colour -> Grain cloud -> Blur -> Tape (wow, Age) -> + Noise bed`.
//!
//! Zero latency. Every amount at 0 is a bit-exact bypass (the grain ring
//! keeps recording, so raising Grain has material at once). All control
//! work runs on an internal sample grid, so renders do not depend on the
//! host block size, and every random source is seeded on reset.

mod beds;
mod grain;
mod tape;

use crate::biquad::{Biquad, Coeffs};
use crate::engine::INPUT_LIMIT;
use crate::params::{HeldNotes, TextureParams};
use crate::util::{flush_denormal, sanitize, Smoother};
use beds::Beds;
use grain::{GrainCloud, GrainShape};
use tape::{Blur, Tape};

/// Control period in samples (coefficients, drift, grain shape).
pub(crate) const CONTROL: u32 = 32;
const AMOUNT_SMOOTH_MS: f32 = 40.0;
/// Noise bed level at 100 % relative to the playing level.
const BED_MAX: f32 = 0.6;
/// Below this envelope (-80 dBFS) the beds are exactly silent.
const ENV_FLOOR: f32 = 1.0e-4;
const DRIFT_PERIOD_S: (f32, f32) = (50.0, 2.0);
const DRIFT_TILT_DB: f32 = 12.0;
const DRIFT_PEAK_DB: f32 = 9.0;
const TILT_HZ: f32 = 650.0;

/// xorshift32: tiny, seeded, allocation-free.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rng(u32);

impl Default for Rng {
    fn default() -> Self {
        Self::new(1)
    }
}

impl Rng {
    pub fn new(seed: u32) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9) | 1)
    }

    #[inline]
    pub fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform in `0..1`.
    #[inline]
    pub fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 * (1.0 / 16_777_216.0)
    }

    /// Uniform in `-1..1`.
    #[inline]
    pub fn bipolar(&mut self) -> f32 {
        2.0 * self.unit() - 1.0
    }
}

/// Smoothly interpolated random curve in `-1..1`, ticked at control rate.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SmoothRandom {
    a: f32,
    b: f32,
    t: f32,
    inc: f32,
    jitter: f32,
    value: f32,
    rng: Rng,
}

impl SmoothRandom {
    pub fn new(seed: u32) -> Self {
        let mut rng = Rng::new(seed);
        let a = rng.bipolar();
        let b = rng.bipolar();
        let jitter = 0.75 + 0.5 * rng.unit();
        Self {
            a,
            b,
            t: 0.0,
            inc: 0.0,
            jitter,
            value: a,
            rng,
        }
    }

    /// Mean time between random targets.
    pub fn set_period(&mut self, seconds: f32, sr: f32, control: u32) {
        self.inc = control as f32 / (seconds.max(0.01) * sr) * self.jitter;
    }

    #[inline]
    pub fn tick(&mut self) {
        self.t += self.inc;
        if self.t >= 1.0 {
            self.t -= self.t.floor();
            self.a = self.b;
            self.b = self.rng.bipolar();
        }
        let s = self.t * self.t * (3.0 - 2.0 * self.t);
        self.value = self.a + (self.b - self.a) * s;
    }

    #[inline]
    pub fn value(&self) -> f32 {
        self.value
    }
}

/// Quadrature sine oscillator (renormalize at control rate).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Quad {
    c: f32,
    s: f32,
    cw: f32,
    sw: f32,
}

impl Quad {
    pub fn new(hz: f32, sr: f32, phase: f32) -> Self {
        let w = std::f32::consts::TAU * hz / sr.max(1.0);
        Self {
            c: phase.cos(),
            s: phase.sin(),
            cw: w.cos(),
            sw: w.sin(),
        }
    }

    #[inline]
    pub fn tick(&mut self) -> f32 {
        let s = self.s;
        let (c, sn) = (self.c, self.s);
        self.c = c * self.cw - sn * self.sw;
        self.s = sn * self.cw + c * self.sw;
        s
    }

    pub fn renormalize(&mut self) {
        let k = 1.5 - 0.5 * (self.c * self.c + self.s * self.s);
        self.c *= k;
        self.s *= k;
    }
}

/// sin(π t / 2) for t in 0..1 (equal-power gain; exact at 0 and 1).
#[inline]
fn ep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * (std::f32::consts::FRAC_PI_2 - t * t * (std::f32::consts::FRAC_PI_2 - 1.0))
}

/// Indices into the smoothed amounts.
const AGE: usize = 2;
const BLUR: usize = 3;
const DRIFT: usize = 5;
const AMTS: usize = 6;

#[derive(Debug, Clone)]
pub struct TextureStage {
    sr: f32,
    params: TextureParams,
    amounts: [Smoother; AMTS],
    counter: u32,
    active: bool,
    needs_snap: bool,
    grain: GrainCloud,
    blur: Blur,
    blur_on: bool,
    tape: Tape,
    beds: Beds,
    env: f32,
    env_att: f32,
    env_rel: f32,
    // Drift
    drift: [SmoothRandom; 6],
    drift_mul: [f32; AMTS],
    tilt: [f32; 2],
    tilt_coef: f32,
    tilt_gain: (f32, f32),
    peak: [Biquad; 2],
    /// Drift tilt gains: current (ramped per sample) and per-sample step.
    tilt_step: (f32, f32),
}

impl Default for TextureStage {
    fn default() -> Self {
        Self::new()
    }
}

impl TextureStage {
    pub fn new() -> Self {
        let mut s = Self {
            sr: 44_100.0,
            params: TextureParams::OFF,
            amounts: [Smoother::new(0.0); AMTS],
            counter: 0,
            active: false,
            needs_snap: true,
            grain: GrainCloud::default(),
            blur: Blur::default(),
            blur_on: false,
            tape: Tape::default(),
            beds: Beds::default(),
            env: 0.0,
            env_att: 0.0,
            env_rel: 0.0,
            drift: [SmoothRandom::default(); 6],
            drift_mul: [1.0; AMTS],
            tilt: [0.0; 2],
            tilt_coef: 0.0,
            tilt_gain: (1.0, 1.0),
            peak: [Biquad::new(); 2],
            tilt_step: (0.0, 0.0),
        };
        s.initialize(44_100.0);
        s
    }

    /// Not real-time safe: allocates the grain ring and the delay lines. At
    /// an unchanged rate the grain cloud is kept (the engine's `reset`
    /// that follows clears it unless the reverb kept a frozen tank).
    pub fn initialize(&mut self, sr: f32) {
        self.sr = sr;
        for a in &mut self.amounts {
            a.set_time(AMOUNT_SMOOTH_MS, sr);
        }
        let kept = self.grain.initialize(sr);
        self.blur.initialize(sr);
        self.tape.initialize(sr);
        self.beds.initialize(sr);
        self.env_att = (-1.0 / (0.01 * sr)).exp();
        self.env_rel = (-1.0 / (0.3 * sr)).exp();
        self.tilt_coef = (-std::f32::consts::TAU * TILT_HZ / sr).exp();
        self.reset_with(kept);
    }

    /// Clears every state and re-seeds the random sources.
    pub fn reset(&mut self) {
        self.reset_with(false);
    }

    /// Like [`Self::reset`], but with `keep_grains` the grain ring and the
    /// sounding grains carry on: a frozen wall that survives a host reset
    /// keeps its grain cloud instead of restarting it from silence.
    pub fn reset_with(&mut self, keep_grains: bool) {
        self.counter = 0;
        self.active = false;
        self.needs_snap = true;
        self.grain.reset(0x6A1E, keep_grains);
        self.blur.reset();
        self.blur_on = false;
        self.tape.reset(0x7A9E);
        self.beds.reset(0xBED5);
        self.env = 0.0;
        for (k, d) in self.drift.iter_mut().enumerate() {
            *d = SmoothRandom::new(0xD21F + 977 * k as u32);
        }
        self.drift_mul = [1.0; AMTS];
        self.tilt = [0.0; 2];
        self.tilt_gain = (1.0, 1.0);
        self.tilt_step = (0.0, 0.0);
        for p in &mut self.peak {
            *p = Biquad::new();
        }
    }

    pub fn set_params(&mut self, p: &TextureParams) {
        self.params = *p;
        let v = [p.grain, p.wow, p.age, p.blur, p.noise, p.drift];
        for (s, x) in self.amounts.iter_mut().zip(v) {
            s.set_target(if x.is_finite() {
                x.clamp(0.0, 1.0)
            } else {
                0.0
            });
        }
        if self.needs_snap {
            self.needs_snap = false;
            for s in &mut self.amounts {
                s.snap_to_target();
            }
            self.beds.snap(p.noise_bed);
        }
    }

    pub fn set_notes(&mut self, notes: &HeldNotes) {
        self.beds.set_notes(notes);
    }

    fn settled_off(&self) -> bool {
        self.amounts
            .iter()
            .all(|s| s.is_settled() && s.value() == 0.0)
    }

    fn shape(&self) -> GrainShape {
        let p = &self.params;
        GrainShape {
            size: p.grain_size,
            density: p.grain_density,
            pitch: p.grain_pitch,
            reverse: p.grain_reverse,
            spread: p.grain_spread,
        }
    }

    /// Control-rate work, on the internal sample grid.
    fn control(&mut self) {
        let amt = |s: &Self, a: usize| s.amounts.get(a).map_or(0.0, Smoother::value);
        let d = amt(self, DRIFT);
        let speed = self.params.drift_speed;
        let speed = if speed.is_finite() {
            speed.clamp(0.0, 1.0)
        } else {
            0.4
        };
        let period = DRIFT_PERIOD_S.0 * (DRIFT_PERIOD_S.1 / DRIFT_PERIOD_S.0).powf(speed);
        for r in &mut self.drift {
            r.set_period(period, self.sr, CONTROL);
            r.tick();
        }
        let r = self.drift.map(|r| r.value());
        if d > 0.0 {
            // Slope 2 at 0, so the first control step after switching on is
            // small; the tilt gains ramp per sample to the new values.
            let depth = d * (2.0 - d.min(1.0));
            let tilt = DRIFT_TILT_DB * depth * r[0];
            let peak_db = DRIFT_PEAK_DB * depth * (0.6 + 0.4 * r[5]);
            // A third of the peak comes off the broadband level (fixed curve).
            let g = 10.0_f32.powf(tilt / 40.0);
            let comp = 10.0_f32.powf(-0.35 * peak_db / 20.0);
            let target = (comp / g, comp * g);
            let k = 1.0 / CONTROL as f32;
            self.tilt_step = (
                (target.0 - self.tilt_gain.0) * k,
                (target.1 - self.tilt_gain.1) * k,
            );
            let hz = 1_000.0 * 3.5_f32.powf(r[1]);
            let c = Coeffs::peak(hz, 1.2, peak_db, self.sr);
            for p in &mut self.peak {
                p.coeffs = c;
            }
            self.drift_mul = [
                1.0 + 0.45 * d * r[2],
                1.0 + 0.6 * d * r[3],
                1.0 + 0.4 * d * r[4],
                1.0 + 0.5 * d * r[3],
                1.0 + 0.6 * d * r[5],
                1.0,
            ];
        } else {
            self.drift_mul = [1.0; AMTS];
            self.tilt_gain = (1.0, 1.0);
            self.tilt_step = (0.0, 0.0);
        }
        let size_mul = (0.9 * d * r[4]).exp2();
        let density_mul = (0.8 * d * r[2]).exp2();
        let shape = self.shape();
        self.grain.update(&shape, size_mul, density_mul);
        let age = (amt(self, AGE) * self.drift_mul[AGE]).min(1.0);
        self.tape.update_age(age);
        self.tape.control();
        let blur = (amt(self, BLUR) * self.drift_mul[BLUR]).min(1.0);
        self.blur.update(blur);
        self.beds.control();
    }

    /// Processes one stereo block in place.
    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        if !self.active && self.params.is_off() && self.settled_off() {
            // Bypass: only the grain ring records, and the grid advances.
            for (l, r) in left.iter().zip(right.iter()).take(n) {
                self.grain
                    .record(sanitize(*l, INPUT_LIMIT), sanitize(*r, INPUT_LIMIT));
            }
            self.counter = (self.counter + n as u32) % CONTROL;
            return;
        }
        if !self.active {
            // Waking up: drop stale delay-line contents.
            self.active = true;
            self.tape.reset_lines();
        }
        let bed = self.params.noise_bed;
        let shape = self.shape();
        for (l, r) in left.iter_mut().zip(right.iter_mut()).take(n) {
            if self.counter == 0 {
                self.control();
            }
            self.counter = (self.counter + 1) % CONTROL;
            let mut a = [0.0; AMTS];
            for ((v, s), m) in a
                .iter_mut()
                .zip(self.amounts.iter_mut())
                .zip(self.drift_mul)
            {
                *v = (s.tick() * m).min(1.0);
            }
            let [g, wow, age, b, noise, d] = a;
            let (in_l, in_r) = (sanitize(*l, INPUT_LIMIT), sanitize(*r, INPUT_LIMIT));
            let (mut xl, mut xr) = (in_l, in_r);

            // Playing level (stage input), exactly zero in silence.
            let e = 0.5 * (in_l.abs() + in_r.abs());
            let coef = if e > self.env {
                self.env_att
            } else {
                self.env_rel
            };
            self.env = e + coef * (self.env - e);
            if self.env.is_nan() || self.env < ENV_FLOOR {
                self.env = 0.0;
            }

            if d > 0.0 {
                self.tilt_gain.0 += self.tilt_step.0;
                self.tilt_gain.1 += self.tilt_step.1;
                let (lo, hi) = self.tilt_gain;
                for (x, (z, p)) in [&mut xl, &mut xr]
                    .into_iter()
                    .zip(self.tilt.iter_mut().zip(self.peak.iter_mut()))
                {
                    *z = flush_denormal(*x + self.tilt_coef * (*z - *x));
                    let t = *z * lo + (*x - *z) * hi;
                    *x = p.process(t);
                }
            }

            self.grain.record(xl, xr);
            if g > 0.0 {
                let (gl, gr) = self.grain.tick(&shape);
                let (dry, wet) = (ep(1.0 - g), ep(g));
                xl = dry * xl + wet * gl;
                xr = dry * xr + wet * gr;
            }

            if b > 0.0 {
                if !self.blur_on {
                    self.blur_on = true;
                    self.blur.reset();
                }
                let (bl, br) = self.blur.tick(xl, xr);
                let (dry, wet) = (ep(1.0 - b), ep(b));
                xl = dry * xl + wet * bl;
                xr = dry * xr + wet * br;
            } else {
                self.blur_on = false;
            }

            // Per-sample depth (concave: audible early), so the delay glides.
            (xl, xr) = self.tape.wow(xl, xr, wow * (2.0 - wow));
            if age > 0.0 {
                (xl, xr) = self.tape.age(xl, xr, age);
            }

            if noise > 0.0 && self.env > 0.0 {
                let level = noise * BED_MAX;
                let (nl, nr) = self.beds.tick(bed, self.env * 1.2, 0.5 * (in_l + in_r));
                xl += level * nl;
                xr += level * nr;
            }
            *l = xl;
            *r = xr;
        }
        if self.params.is_off() && self.settled_off() {
            self.active = false;
        }
    }
}

#[cfg(test)]
mod tests;
