//! Noise beds: Vinyl, Rain, Radio, Air and Tuned. Each generator gives a
//! bed of roughly unit RMS; the stage scales it by the playing level.

use super::{Rng, SmoothRandom, CONTROL};
use crate::biquad::{Biquad, Coeffs};
use crate::params::{HeldNotes, NoiseBed};
use crate::util::flush_denormal;
use std::f32::consts::TAU;

/// Resonator slots for the held notes (each rings at f and 2f).
const SLOTS: usize = 8;
const RES_Q: f32 = 60.0;
/// FX spectrum-following bands (half-octave from 150 Hz).
const BANDS: usize = 13;
const BAND_Q: f32 = 2.9;
const SWITCH_MS: f32 = 15.0;
/// Per-bed gains that bring each generator to about unit RMS (Tuned: the
/// held-note resonators; the FX spectrum follower uses `VOCODE_GAIN`).
const GAIN: [f32; 5] = [1.58, 0.93, 0.86, 1.58, 0.31];
const VOCODE_GAIN: f32 = 0.43;

#[derive(Debug, Clone, Copy, Default)]
struct Slot {
    hz: f32,
    pending: f32,
    gain: f32,
    target: f32,
    norm: f32,
    res: [[Biquad; 2]; 2],
}

#[derive(Debug, Clone, Default)]
pub struct Beds {
    sr: f32,
    rng: Rng,
    current: NoiseBed,
    switch: f32,
    switch_step: f32,
    // Vinyl
    click: [f32; 2],
    click_decay: f32,
    click_hp: [f32; 2],
    hp_coef: f32,
    rumble: [f32; 2],
    rumble_coef: f32,
    hiss: [Biquad; 2],
    // Rain
    drops: [[Biquad; 2]; 2],
    wash: [f32; 2],
    wash_coef: f32,
    // Radio
    radio_bp: [Biquad; 2],
    fade: SmoothRandom,
    whistle_hz: SmoothRandom,
    whistle_phase: f32,
    burst: u32,
    burst_wait: u32,
    // Air
    air: [[Biquad; 2]; 2],
    breath: SmoothRandom,
    // Tuned
    slots: [Slot; SLOTS],
    slot_norm: f32,
    has_notes: bool,
    band_coeffs: [Coeffs; BANDS],
    band_norm: [f32; BANDS],
    analysis: [Biquad; BANDS],
    band_env: [f32; BANDS],
    band_coef: f32,
    synth: [[Biquad; 2]; BANDS],
    gain_step: f32,
}

impl Beds {
    pub fn initialize(&mut self, sr: f32) {
        self.sr = sr;
        self.switch_step = 1.0 / (SWITCH_MS * 0.001 * sr);
        self.click_decay = (-1.0 / (0.0003 * sr)).exp();
        self.hp_coef = (-TAU * 400.0 / sr).exp();
        self.rumble_coef = (-TAU * 30.0 / sr).exp();
        self.wash_coef = (-TAU * 3_500.0 / sr).exp();
        self.band_coef = (-1.0 / (0.02 * sr)).exp();
        self.gain_step = 1.0 / (0.03 * sr);
        for (k, (c, n)) in self
            .band_coeffs
            .iter_mut()
            .zip(self.band_norm.iter_mut())
            .enumerate()
        {
            let hz = 150.0 * (k as f32 * 0.5).exp2();
            *c = bandpass(hz, BAND_Q, sr);
            // Mean |x| of the analysed band -> RMS, times the noise band gain.
            *n = 1.2 * (BAND_Q * sr / (std::f32::consts::PI * hz)).sqrt();
        }
        self.reset(11);
    }

    pub fn reset(&mut self, seed: u32) {
        let sr = self.sr;
        self.rng = Rng::new(seed);
        self.switch = 1.0;
        self.click = [0.0; 2];
        self.click_hp = [0.0; 2];
        self.rumble = [0.0; 2];
        self.wash = [0.0; 2];
        for (ch, h) in self.hiss.iter_mut().enumerate() {
            *h = Biquad::new();
            h.coeffs = bandpass(3_200.0 + 400.0 * ch as f32, 0.8, sr);
        }
        for (ch, pair) in self.drops.iter_mut().enumerate() {
            pair[0] = Biquad::new();
            pair[0].coeffs = bandpass(2_700.0 + 300.0 * ch as f32, 5.0, sr);
            pair[1] = Biquad::new();
            pair[1].coeffs = bandpass(5_200.0 - 400.0 * ch as f32, 4.0, sr);
        }
        self.radio_bp = [Biquad::new(), Biquad::new()];
        self.radio_bp[0].coeffs = Coeffs::highpass(480.0, 1.1, sr);
        self.radio_bp[1].coeffs = Coeffs::lowpass(2_300.0, 1.4, sr);
        self.fade = SmoothRandom::new(seed ^ 0x0f0f);
        self.fade.set_period(0.9, sr, CONTROL);
        self.whistle_hz = SmoothRandom::new(seed ^ 0x3c3c);
        self.whistle_hz.set_period(5.0, sr, CONTROL);
        self.whistle_phase = 0.0;
        self.burst = 0;
        self.burst_wait = (0.7 * sr) as u32;
        for pair in &mut self.air {
            pair[0] = Biquad::new();
            pair[0].coeffs = Coeffs::highpass(600.0, 0.5, sr);
            pair[1] = Biquad::new();
            pair[1].coeffs = Coeffs::lowpass(7_000.0, 0.5, sr);
        }
        self.breath = SmoothRandom::new(seed ^ 0x7777);
        self.breath.set_period(2.5, sr, CONTROL);
        self.slots = [Slot::default(); SLOTS];
        self.slot_norm = 1.0;
        self.has_notes = false;
        for (a, c) in self.analysis.iter_mut().zip(self.band_coeffs.iter()) {
            *a = Biquad::new();
            a.coeffs = *c;
        }
        for (pair, c) in self.synth.iter_mut().zip(self.band_coeffs.iter()) {
            for b in pair.iter_mut() {
                *b = Biquad::new();
                b.coeffs = *c;
            }
        }
        self.band_env = [0.0; BANDS];
    }

    /// Starts on `bed` without a crossfade (first block after a reset).
    pub fn snap(&mut self, bed: NoiseBed) {
        self.current = bed;
        self.switch = 1.0;
    }

    /// New note set (empty sets keep the last notes ringing).
    pub fn set_notes(&mut self, notes: &HeldNotes) {
        let nyq = 0.22 * self.sr;
        let mut wanted = [0.0_f32; SLOTS];
        let mut n = 0;
        for &hz in notes.hz.iter().filter(|f| **f > 20.0 && **f < nyq) {
            let dup = wanted.iter().take(n).any(|w| (w / hz - 1.0).abs() < 0.005);
            if !dup && n < SLOTS {
                if let Some(w) = wanted.get_mut(n) {
                    *w = hz;
                }
                n += 1;
            }
        }
        if n == 0 {
            return;
        }
        self.has_notes = true;
        let wanted = wanted.get(..n).unwrap_or(&[]);
        let mut used = [false; SLOTS];
        for s in &mut self.slots {
            let keep = |hz: f32| hz > 0.0 && wanted.iter().any(|w| (w / hz - 1.0).abs() < 0.005);
            if keep(s.hz) && s.pending == 0.0 {
                s.target = 1.0;
                if let Some(i) = wanted.iter().position(|w| (w / s.hz - 1.0).abs() < 0.005) {
                    if let Some(u) = used.get_mut(i) {
                        *u = true;
                    }
                }
            } else if keep(s.pending) {
                if let Some(i) = wanted
                    .iter()
                    .position(|w| (w / s.pending - 1.0).abs() < 0.005)
                {
                    if let Some(u) = used.get_mut(i) {
                        *u = true;
                    }
                }
            } else {
                s.target = 0.0;
                s.pending = 0.0;
            }
        }
        for (i, &hz) in wanted.iter().enumerate() {
            if used.get(i).copied().unwrap_or(true) {
                continue;
            }
            // A silent slot, else one that is fading out.
            let free = self
                .slots
                .iter()
                .position(|s| s.target == 0.0 && s.pending == 0.0);
            if let Some(s) = free.and_then(|k| self.slots.get_mut(k)) {
                s.pending = hz;
            }
        }
        let active = self
            .slots
            .iter()
            .filter(|s| s.target > 0.0 || s.pending > 0.0)
            .count();
        self.slot_norm = 1.0 / (1.25 * active.max(1) as f32).sqrt();
    }

    /// Control-rate tick (every `CONTROL` samples).
    pub fn control(&mut self) {
        self.fade.tick();
        self.whistle_hz.tick();
        self.breath.tick();
    }

    #[inline]
    fn noise(&mut self) -> f32 {
        self.rng.bipolar() * 1.732
    }

    /// One stereo sample of `bed`, scaled by the playing level `env` (RMS).
    /// `mono` is the stage input (Tuned follows its spectrum on the FX).
    #[inline]
    pub fn tick(&mut self, bed: NoiseBed, env: f32, mono: f32) -> (f32, f32) {
        if bed != self.current {
            self.switch -= self.switch_step;
            if self.switch <= 0.0 {
                self.switch = 0.0;
                self.current = bed;
            }
        } else if self.switch < 1.0 {
            self.switch = (self.switch + self.switch_step).min(1.0);
        }
        let (l, r) = match self.current {
            NoiseBed::Vinyl => self.vinyl(),
            NoiseBed::Rain => self.rain(),
            NoiseBed::Radio => self.radio(),
            NoiseBed::Air => self.air(),
            NoiseBed::Tuned => {
                if self.has_notes {
                    self.resonate()
                } else {
                    let (l, r) = self.vocode(mono);
                    // Already at the input's level.
                    let g = self.switch * VOCODE_GAIN;
                    return (l * g, r * g);
                }
            }
        };
        let g = env * self.switch * GAIN[self.current as usize];
        (l * g, r * g)
    }

    fn vinyl(&mut self) -> (f32, f32) {
        let sr = self.sr;
        // Crackle: many faint ticks, a few pops.
        let u = self.rng.unit();
        if u < 45.0 / sr {
            let ch = (self.rng.unit() * 2.0) as usize;
            let a = self.rng.unit();
            let sign = if self.rng.unit() < 0.5 { -1.0 } else { 1.0 };
            if let Some(c) = self.click.get_mut(ch.min(1)) {
                *c += sign * 6.0 * a * a * a;
            }
        } else if u > 1.0 - 1.2 / sr {
            let a = 8.0 + 8.0 * self.rng.unit();
            self.click[0] += a;
            self.click[1] += a * 0.8;
        }
        let hiss = (self.noise(), self.noise());
        let rum = (self.noise(), self.noise());
        let mut out = [0.0; 2];
        for (ch, o) in out.iter_mut().enumerate() {
            let c = self.click[ch];
            self.click[ch] = flush_denormal(c * self.click_decay);
            // One-pole high-pass makes the decays into clicks.
            let lp = &mut self.click_hp[ch];
            *lp = flush_denormal(c + self.hp_coef * (*lp - c));
            let click = c - *lp;
            let n = if ch == 0 { rum.0 } else { rum.1 };
            let rb = &mut self.rumble[ch];
            *rb = flush_denormal(n + self.rumble_coef * (*rb - n));
            let h = self.hiss[ch].process(if ch == 0 { hiss.0 } else { hiss.1 });
            *o = click + 1.6 * *rb + 0.12 * h;
        }
        (out[0], out[1])
    }

    fn rain(&mut self) -> (f32, f32) {
        let sr = self.sr;
        let mut out = [0.0; 2];
        for (ch, o) in out.iter_mut().enumerate() {
            let mut imp = 0.0;
            if self.rng.unit() < 420.0 / sr {
                let a = self.rng.unit();
                imp = 9.0 * a * a * a * a * if self.rng.unit() < 0.5 { -1.0 } else { 1.0 };
            }
            let n = self.noise();
            let Some(pair) = self.drops.get_mut(ch) else {
                continue;
            };
            let d = pair[0].process(imp) + 0.7 * pair[1].process(imp);
            let w = &mut self.wash[ch];
            *w = flush_denormal(n + self.wash_coef * (*w - n));
            *o = 4.0 * d + 0.4 * imp + 0.06 * (n - *w) + 0.12 * *w;
        }
        (out[0], out[1])
    }

    fn radio(&mut self) -> (f32, f32) {
        let n = self.noise();
        let [hp, lp] = &mut self.radio_bp;
        let mut x = lp.process(hp.process(n));
        // Static bursts.
        if self.burst > 0 {
            self.burst -= 1;
            x = (x * 3.0).clamp(-1.6, 1.6);
        } else if self.burst_wait > 0 {
            self.burst_wait -= 1;
        } else {
            self.burst = (self.sr * (0.05 + 0.25 * self.rng.unit())) as u32;
            self.burst_wait = (self.sr * (0.8 + 2.5 * self.rng.unit())) as u32;
        }
        // Fading (deep, slow) and a drifting heterodyne whistle.
        let f = 0.5 + 0.5 * self.fade.value();
        let fade = 0.15 + 0.85 * f * f;
        let hz = 1_300.0 + 900.0 * self.whistle_hz.value();
        self.whistle_phase += hz / self.sr;
        self.whistle_phase -= self.whistle_phase.floor();
        let whistle = 0.25 * fast_sin(self.whistle_phase);
        let y = 1.4 * x * fade + whistle;
        (y, y)
    }

    fn air(&mut self) -> (f32, f32) {
        let b = 0.5 + 0.5 * self.breath.value();
        let swell = 0.35 + 0.65 * b * b;
        let mut out = [0.0; 2];
        for (ch, o) in out.iter_mut().enumerate() {
            let n = self.noise();
            let Some(pair) = self.air.get_mut(ch) else {
                continue;
            };
            let [hp, lp] = pair;
            *o = 1.2 * swell * lp.process(hp.process(n));
        }
        (out[0], out[1])
    }

    fn resonate(&mut self) -> (f32, f32) {
        let (nl, nr) = (self.noise(), self.noise());
        let step = self.gain_step;
        let sr = self.sr;
        let mut out = (0.0, 0.0);
        for s in &mut self.slots {
            if s.gain <= 0.0 && s.target == 0.0 {
                if s.pending > 0.0 {
                    // Retune while silent.
                    s.hz = s.pending;
                    s.pending = 0.0;
                    s.target = 1.0;
                    for (p, mul) in s.res.iter_mut().zip([1.0, 2.0]) {
                        for b in p.iter_mut() {
                            *b = Biquad::new();
                            b.coeffs = bandpass(s.hz * mul, RES_Q, sr);
                        }
                    }
                    s.norm = (RES_Q * sr / (std::f32::consts::PI * s.hz)).sqrt();
                } else {
                    continue;
                }
            }
            s.gain = if s.gain < s.target {
                (s.gain + step).min(s.target)
            } else {
                (s.gain - step).max(s.target)
            };
            let [[f0l, f0r], [f1l, f1r]] = &mut s.res;
            let g = s.gain * s.norm;
            out.0 += g * (f0l.process(nl) + 0.5 * 0.707 * f1l.process(nl));
            out.1 += g * (f0r.process(nr) + 0.5 * 0.707 * f1r.process(nr));
        }
        (out.0 * self.slot_norm, out.1 * self.slot_norm)
    }

    fn vocode(&mut self, mono: f32) -> (f32, f32) {
        let (nl, nr) = (self.noise(), self.noise());
        let c = self.band_coef;
        let mut out = (0.0, 0.0);
        for k in 0..BANDS {
            let (Some(a), Some(e), Some(pair), Some(norm)) = (
                self.analysis.get_mut(k),
                self.band_env.get_mut(k),
                self.synth.get_mut(k),
                self.band_norm.get(k),
            ) else {
                continue;
            };
            let y = a.process(mono).abs();
            *e = flush_denormal(y + c * (*e - y));
            let g = *e * norm;
            out.0 += g * pair[0].process(nl);
            out.1 += g * pair[1].process(nr);
        }
        out
    }
}

/// Constant 0 dB peak band-pass.
fn bandpass(hz: f32, q: f32, sr: f32) -> Coeffs {
    let w = TAU * hz.clamp(10.0, 0.45 * sr) / sr;
    let alpha = w.sin() / (2.0 * q);
    let a0 = 1.0 + alpha;
    Coeffs {
        b0: alpha / a0,
        b1: 0.0,
        b2: -alpha / a0,
        a1: -2.0 * w.cos() / a0,
        a2: (1.0 - alpha) / a0,
    }
}

/// sin(2π x) for x in 0..1 (parabolic, ~0.1 % error).
#[inline]
fn fast_sin(x: f32) -> f32 {
    let t = 2.0 * x - 1.0; // -1..1, sin(π(t+1)) = -sin(π t)
    let y = 4.0 * t * (1.0 - t.abs());
    -(y * (0.775 + 0.225 * y.abs()))
}
