//! Tape (wow/flutter, Age) and Blur.

use super::{Quad, Rng, SmoothRandom};
use crate::biquad::{Biquad, Coeffs};
use crate::util::{flush_denormal, DelayLine};

const WOW_HZ: f32 = 0.55;
const FLUTTER_HZ: (f32, f32) = (6.5, 11.3);
/// Peak pitch deviation at full Wow (cents) for the wow and flutter parts.
const WOW_CENTS: f32 = 34.0;
const FLUTTER_CENTS: f32 = 7.0;
const LINE_MS: f32 = 40.0;

fn delay_for_cents(cents: f32, hz: f32, sr: f32) -> f32 {
    ((cents / 1_200.0).exp2() - 1.0) / (std::f32::consts::TAU * hz) * sr
}

/// Soft saturation, `tanh`-like, unity slope at 0.
#[inline]
fn soft(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

#[derive(Debug, Clone, Default)]
pub struct Tape {
    sr: f32,
    line: [DelayLine; 2],
    wow: Quad,
    flutter: [Quad; 2],
    wander: SmoothRandom,
    wow_depth: f32,
    flutter_depth: f32,
    // Age
    lp: [Biquad; 2],
    hp: [Biquad; 2],
    drive: f32,
    makeup: f32,
    drop_gain: f32,
    drop_target: f32,
    drop_coef: f32,
    drop_left: u32,
    drop_wait: u32,
    rng: Rng,
}

impl Tape {
    pub fn initialize(&mut self, sr: f32) {
        self.sr = sr;
        let cap = (LINE_MS * 0.001 * sr) as usize + 8;
        for l in &mut self.line {
            l.allocate(cap);
        }
        self.wow_depth = delay_for_cents(WOW_CENTS, WOW_HZ, sr);
        self.flutter_depth = delay_for_cents(FLUTTER_CENTS, FLUTTER_HZ.0, sr);
        self.drop_coef = (-1.0 / (0.008 * sr)).exp();
        self.reset(7);
    }

    pub fn reset(&mut self, seed: u32) {
        for l in &mut self.line {
            l.clear();
        }
        self.wow = Quad::new(WOW_HZ, self.sr, 0.0);
        self.flutter = [
            Quad::new(FLUTTER_HZ.0, self.sr, 0.3),
            Quad::new(FLUTTER_HZ.1, self.sr, 1.1),
        ];
        self.rng = Rng::new(seed);
        self.wander = SmoothRandom::new(seed ^ 0x51);
        for f in self.lp.iter_mut().chain(self.hp.iter_mut()) {
            f.reset();
        }
        self.drop_gain = 1.0;
        self.drop_target = 1.0;
        self.drop_left = 0;
        self.drop_wait = 0;
        self.update_age(0.0);
    }

    pub fn reset_lines(&mut self) {
        for l in &mut self.line {
            l.clear();
        }
    }

    /// Control-rate update of the Age filters (call every control period).
    pub fn update_age(&mut self, age: f32) {
        let a = age.clamp(0.0, 1.0);
        let lp = Coeffs::lowpass(
            18_000.0 * (2_400.0_f32 / 18_000.0).powf(a.powf(0.7)),
            0.6,
            self.sr,
        );
        let hp = Coeffs::highpass(12.0 * (110.0_f32 / 12.0).powf(a), 0.6, self.sr);
        for f in &mut self.lp {
            f.coeffs = lp;
        }
        for f in &mut self.hp {
            f.coeffs = hp;
        }
        self.drive = 1.0 + 2.2 * a;
        // Restores the level the band limit and saturation take away.
        self.makeup = 1.0 + 0.35 * a;
        self.wander.set_period(1.4, self.sr, 32);
    }

    /// Control-rate tick of the slow wander (every `CONTROL` samples).
    pub fn control(&mut self) {
        self.wander.tick();
        self.wow.renormalize();
        for f in &mut self.flutter {
            f.renormalize();
        }
    }

    /// Wow and flutter at amount `w` (smoothed). Exact identity at `w == 0`.
    #[inline]
    pub fn wow(&mut self, l: f32, r: f32, w: f32) -> (f32, f32) {
        let [ll, lr] = &mut self.line;
        ll.push(l);
        lr.push(r);
        let s = self.wow.tick();
        let f0 = self.flutter[0].tick();
        let f1 = self.flutter[1].tick();
        if w <= 0.0 {
            return (l, r);
        }
        let c = w.powf(0.8);
        let m = 0.65 * s + 0.35 * self.wander.value();
        let d = c * (self.wow_depth * (1.0 + m) + self.flutter_depth * (1.3 + 0.8 * f0 + 0.3 * f1));
        (ll.tap_linear(d), lr.tap_linear(d))
    }

    /// Age at amount `a` (smoothed, > 0).
    #[inline]
    pub fn age(&mut self, l: f32, r: f32, a: f32) -> (f32, f32) {
        // Dropouts: rarer and shallower when young.
        if self.drop_left > 0 {
            self.drop_left -= 1;
            if self.drop_left == 0 {
                self.drop_target = 1.0;
            }
        } else if self.drop_wait > 0 {
            self.drop_wait -= 1;
        } else {
            let rng = &mut self.rng;
            let rate = 0.05 + 1.8 * a * a; // per second
            self.drop_wait = (self.sr / rate * (0.3 + 1.4 * rng.unit())) as u32;
            if rng.unit() < a {
                self.drop_left = (self.sr * (0.03 + 0.2 * rng.unit())) as u32;
                self.drop_target = 1.0 - a * (0.35 + 0.55 * rng.unit());
            }
        }
        self.drop_gain =
            flush_denormal(self.drop_target + (self.drop_gain - self.drop_target) * self.drop_coef);
        let k = self.drive;
        let g = self.drop_gain * self.makeup / k;
        let [lpl, lpr] = &mut self.lp;
        let [hpl, hpr] = &mut self.hp;
        // Saturated on the way in, band-limited on playback.
        let yl = hpl.process(lpl.process(soft(l * k))) * g;
        let yr = hpr.process(lpr.process(soft(r * k))) * g;
        (l + a.min(1.0) * (yl - l), r + a.min(1.0) * (yr - r))
    }
}

const BLUR_STAGES: usize = 6;
const BLUR_MS: [[f32; BLUR_STAGES]; 2] = [
    [5.3, 8.9, 13.1, 19.7, 27.1, 37.9],
    [5.9, 9.7, 12.3, 21.1, 25.3, 40.3],
];
const BLUR_MOD_HZ: [f32; BLUR_STAGES] = [0.13, 0.21, 0.17, 0.29, 0.11, 0.23];
const BLUR_MOD_MS: f32 = 1.2;

/// Modulated allpass diffusion with a soft top: smears transients over
/// about 100–200 ms with no long tail, and decorrelates the channels.
#[derive(Debug, Clone, Default)]
pub struct Blur {
    sr: f32,
    lines: [[DelayLine; BLUR_STAGES]; 2],
    base: [[f32; BLUR_STAGES]; 2],
    mods: [Quad; BLUR_STAGES],
    lp: [f32; 2],
    lp_coef: f32,
    g: f32,
}

impl Blur {
    pub fn initialize(&mut self, sr: f32) {
        self.sr = sr;
        for (ch, lines) in self.lines.iter_mut().enumerate() {
            for (k, line) in lines.iter_mut().enumerate() {
                let ms = BLUR_MS[ch][k] + BLUR_MOD_MS + 1.0;
                line.allocate((ms * 0.001 * sr) as usize + 4);
                self.base[ch][k] = BLUR_MS[ch][k] * 0.001 * sr;
            }
        }
        self.reset();
    }

    pub fn reset(&mut self) {
        for line in self.lines.iter_mut().flatten() {
            line.clear();
        }
        for (k, m) in self.mods.iter_mut().enumerate() {
            *m = Quad::new(BLUR_MOD_HZ[k], self.sr, k as f32 * 1.3);
        }
        self.lp = [0.0; 2];
        self.update(0.0);
    }

    pub fn update(&mut self, b: f32) {
        let b = b.clamp(0.0, 1.0);
        self.g = 0.5 + 0.25 * b;
        let hz = 14_000.0 * (0.35_f32).powf(b);
        self.lp_coef = (-std::f32::consts::TAU * hz / self.sr).exp();
        for m in &mut self.mods {
            m.renormalize();
        }
    }

    /// Wet blur signal for one stereo sample.
    #[inline]
    pub fn tick(&mut self, l: f32, r: f32) -> (f32, f32) {
        let depth = BLUR_MOD_MS * 0.001 * self.sr;
        let mut m = [0.0; BLUR_STAGES];
        for (v, q) in m.iter_mut().zip(self.mods.iter_mut()) {
            *v = q.tick() * depth;
        }
        let g = self.g;
        let mut out = [l, r];
        for (ch, x) in out.iter_mut().enumerate() {
            let (Some(lines), Some(base)) = (self.lines.get_mut(ch), self.base.get(ch)) else {
                continue;
            };
            let sign = if ch == 0 { 1.0 } else { -1.0 };
            for ((line, d), mv) in lines.iter_mut().zip(base.iter()).zip(m.iter()) {
                let delayed = line.tap_linear(d + sign * mv - 1.0);
                let w = flush_denormal(*x + g * delayed);
                line.push(w);
                *x = delayed - g * w;
            }
            if let Some(z) = self.lp.get_mut(ch) {
                *z = flush_denormal(*x + self.lp_coef * (*z - *x));
                *x = *z;
            }
        }
        (out[0], out[1])
    }
}
