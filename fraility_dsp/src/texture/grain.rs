//! Grain cloud: Hann (or swell-shaped, for reversed grains) fragments read
//! from a ring of the reverb output, pitched, reversed and spread.
//!
//! Each grain keeps the level normalization of the overlap it was born
//! with, so a Density move never rescales grains already sounding. A Size
//! move re-times the sounding grains to the new length (their windows go
//! on from where they are, faster or slower), and the spawn clock counts
//! in grain intervals, so Size and Density act at once and the cloud's
//! expected level stays put while they move.

use super::Rng;
use std::f32::consts::FRAC_PI_4;

/// Ring length: enough for an 800 ms grain two octaves up plus spray.
const RING_SECONDS: f32 = 5.0;
const POOL: usize = 32;
const WINDOW_LEN: usize = 1024;
const SIZE_MS: (f32, f32) = (20.0, 800.0);
/// Overlap (grains per grain length), sparse to dense.
const OVERLAP: (f32, f32) = (0.12, 14.0);
/// Mean square of the Hann window (0.375), lowered a little because
/// overlapping grains of one source partly cancel.
const HANN_MS: f32 = 0.3;
/// Largest per-grain gain (sparse settings).
const MAX_NORM: f32 = 2.0;
/// Musical intervals for scattered grains (semitones) and their weights.
const INTERVALS: [(f32, f32); 6] = [
    (12.0, 0.32),
    (-12.0, 0.22),
    (7.0, 0.18),
    (19.0, 0.1),
    (-5.0, 0.1),
    (24.0, 0.08),
];

#[derive(Debug, Clone, Copy, Default)]
struct Grain {
    active: bool,
    swell: bool,
    /// Absolute ring read position and step per output sample.
    pos: f64,
    step: f64,
    phase: f32,
    phase_inc: f32,
    /// Smallest `phase_inc` (keeps the read span inside the ring).
    inc_floor: f32,
    gain_mid: (f32, f32),
    gain_side: f32,
}

/// Values read at each grain spawn (no smoothing needed).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrainShape {
    pub size: f32,
    pub density: f32,
    pub pitch: f32,
    pub reverse: f32,
    pub spread: f32,
}

#[derive(Debug, Clone, Default)]
pub struct GrainCloud {
    sample_rate: f32,
    ring: [Vec<f32>; 2],
    mask: usize,
    write: u64,
    hann: Vec<f32>,
    swell: Vec<f32>,
    grains: [Grain; POOL],
    /// Grain intervals left until the next spawn, and spawns per sample.
    until: f64,
    rate: f64,
    len: f32,
    overlap: f32,
    norm: f32,
    rng: Rng,
}

impl GrainCloud {
    /// Not real-time safe. At an unchanged rate the ring and the sounding
    /// grains are kept (returns `true`); otherwise everything is cleared.
    pub fn initialize(&mut self, sample_rate: f32) -> bool {
        let len = ((RING_SECONDS * sample_rate) as usize).next_power_of_two();
        if sample_rate == self.sample_rate && self.ring.iter().all(|c| c.len() == len) {
            return true;
        }
        self.sample_rate = sample_rate;
        self.ring = [vec![0.0; len], vec![0.0; len]];
        self.mask = len - 1;
        let w = |x: f32| (std::f32::consts::PI * x).sin().powi(2);
        self.hann = (0..=WINDOW_LEN)
            .map(|i| w(i as f32 / WINDOW_LEN as f32))
            .collect();
        // Reversed grains swell: a slow sin² rise over 80 %, a quick fall.
        self.swell = (0..=WINDOW_LEN)
            .map(|i| {
                let x = i as f32 / WINDOW_LEN as f32;
                if x < 0.8 {
                    w(x / 1.6)
                } else {
                    w(0.5 + (x - 0.8) / 0.4)
                }
            })
            .collect();
        self.reset(1, false);
        false
    }

    /// Re-seeds the grain choices. With `keep`, the ring and the sounding
    /// grains carry on (a frozen wall survives a host reset); otherwise
    /// everything is cleared.
    pub fn reset(&mut self, seed: u32, keep: bool) {
        self.rng = Rng::new(seed);
        if keep {
            return;
        }
        for ch in &mut self.ring {
            ch.fill(0.0);
        }
        self.write = 0;
        self.grains = [Grain::default(); POOL];
        self.until = 0.0;
        self.rate = 0.0;
        self.len = 0.0;
        self.overlap = 1.0;
        self.norm = 1.0;
    }

    #[inline]
    pub fn record(&mut self, l: f32, r: f32) {
        let i = (self.write as usize) & self.mask;
        let [rl, rr] = &mut self.ring;
        if let (Some(a), Some(b)) = (rl.get_mut(i), rr.get_mut(i)) {
            *a = l;
            *b = r;
        }
        self.write += 1;
    }

    /// Control-rate update. `size_mul` and `density_mul` come from Drift.
    pub fn update(&mut self, shape: &GrainShape, size_mul: f32, density_mul: f32) {
        let size_ms = SIZE_MS.0 * (SIZE_MS.1 / SIZE_MS.0).powf(shape.size.clamp(0.0, 1.0));
        let len = (size_ms * size_mul * 0.001 * self.sample_rate).max(16.0);
        self.overlap = OVERLAP.0
            * (OVERLAP.1 / OVERLAP.0).powf(shape.density.clamp(0.0, 1.0))
            * density_mul.max(0.1);
        self.norm = (1.0 / (self.overlap * HANN_MS).sqrt()).min(MAX_NORM);
        if len != self.len {
            self.len = len;
            self.retime();
        }
        self.rate = f64::from(self.overlap / len);
    }

    /// Re-times the sounding grains to the current length. Their phases go
    /// on, so the windows stay smooth; a uniform spread of phases then fades
    /// out exactly as the new grains fade in. A stretched grain never reads
    /// past the write head or beyond the ring's oldest sample.
    fn retime(&mut self) {
        let inc = 1.0 / self.len;
        let (write, cap) = (self.write as f64, (self.mask + 1) as f64);
        for g in self.grains.iter_mut().filter(|g| g.active) {
            let mut new = inc.max(g.inc_floor).min(1.0 / 16.0);
            let ahead = write - g.pos;
            let room = if g.step > 1.0 {
                (ahead - 2.0) / (g.step - 1.0)
            } else {
                (cap - 8.0 - ahead) / (1.0 - g.step)
            };
            let left = 1.0 - g.phase;
            if f64::from(left / new) > room {
                new = new.max(left / room.max(1.0) as f32);
            }
            g.phase_inc = new;
        }
    }

    /// Grain sum for this sample (call after `record` and `update`).
    #[inline]
    pub fn tick(&mut self, shape: &GrainShape) -> (f32, f32) {
        self.until -= self.rate;
        if self.until <= 0.0 {
            self.spawn(shape, self.len);
            // Jittered spacing: organic, never a metronome.
            self.until += f64::from(0.4 + 1.2 * self.rng.unit());
        }
        let mask = self.mask;
        let [rl, rr] = &self.ring;
        let (mut ol, mut or) = (0.0, 0.0);
        for g in self.grains.iter_mut().filter(|g| g.active) {
            let table = if g.swell { &self.swell } else { &self.hann };
            let x = g.phase * WINDOW_LEN as f32;
            let i = x as usize;
            let f = x - i as f32;
            let w0 = table.get(i).copied().unwrap_or(0.0);
            let w1 = table.get(i + 1).copied().unwrap_or(0.0);
            let w = w0 + f * (w1 - w0);
            let p = g.pos.floor();
            let frac = (g.pos - p) as f32;
            let j = (p as i64 as usize) & mask;
            let k = (j + 1) & mask;
            let read = |ch: &Vec<f32>| {
                let a = ch.get(j).copied().unwrap_or(0.0);
                let b = ch.get(k).copied().unwrap_or(0.0);
                a + frac * (b - a)
            };
            let (l, r) = (read(rl), read(rr));
            let m = 0.5 * (l + r) * w;
            let s = 0.5 * (l - r) * w * g.gain_side;
            ol += g.gain_mid.0 * m + s;
            or += g.gain_mid.1 * m - s;
            g.pos += g.step;
            g.phase += g.phase_inc;
            if g.phase >= 1.0 {
                g.active = false;
            }
        }
        (ol, or)
    }

    fn spawn(&mut self, shape: &GrainShape, len: f32) {
        let Some(slot) = self.grains.iter().position(|g| !g.active) else {
            return;
        };
        let rng = &mut self.rng;
        // Pitch: musical intervals first, then free scatter on top.
        let p = shape.pitch.clamp(0.0, 1.0);
        let mut st = 0.0;
        if rng.unit() < (p * 2.0).min(1.0) * 0.7 {
            let mut u = rng.unit();
            for (iv, w) in INTERVALS {
                st = iv;
                if u < w {
                    break;
                }
                u -= w;
            }
        }
        st += (2.0 * rng.unit() - 1.0) * ((p - 0.5).max(0.0) * 24.0 + p * 0.12);
        let ratio = (st.clamp(-24.0, 24.0) / 12.0).exp2();
        let reverse = rng.unit() < shape.reverse.clamp(0.0, 1.0);
        let sr = self.sample_rate;
        let cap = (self.mask + 1) as f32;
        // Keep the whole read span inside the ring.
        let len = len.min(1.6 * sr / ratio).max(16.0);
        let span = len * ratio;
        let ahead = if reverse {
            2.0
        } else {
            (span - len).max(0.0) + 2.0
        };
        // Only material already written (after a reset the ring is silent,
        // and grains piled up on its first sample would add up coherently).
        let written =
            (self.write as f64 - f64::from(ahead) - if reverse { f64::from(span) } else { 0.0 })
                .max(0.0);
        let spray = (0.25 * sr + 1.5 * len)
            .min(cap - span - ahead - 8.0)
            .max(0.0)
            .min(written as f32);
        let back = ahead + rng.unit() * spray;
        let start = self.write as f64 - f64::from(back);
        let theta = shape.spread.clamp(0.0, 1.0) * (2.0 * rng.unit() - 1.0);
        let angle = FRAC_PI_4 * (1.0 + theta);
        // The level normalization of the overlap the grain is born with.
        let amp = (0.75 + 0.25 * rng.unit()) * self.norm;
        let g = Grain {
            active: true,
            swell: reverse,
            pos: start,
            step: if reverse {
                -f64::from(ratio)
            } else {
                f64::from(ratio)
            },
            phase: 0.0,
            phase_inc: 1.0 / len,
            inc_floor: ratio / (1.6 * sr),
            gain_mid: (
                amp * std::f32::consts::SQRT_2 * angle.cos(),
                amp * std::f32::consts::SQRT_2 * angle.sin(),
            ),
            gain_side: amp * (1.0 - theta.abs()),
        };
        if let Some(s) = self.grains.get_mut(slot) {
            *s = g;
        }
    }
}
