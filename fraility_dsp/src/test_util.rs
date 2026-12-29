//! Shared helpers for unit tests (compiled only under `cfg(test)`).
#![allow(dead_code)]

use std::f32::consts::TAU;

pub const SR: f32 = 48_000.0;

/// Deterministic xorshift noise in `-1..1`.
pub struct Noise(u32);

impl Noise {
    pub fn new(seed: u32) -> Self {
        Self(seed.max(1))
    }

    pub fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    pub fn block(&mut self, n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|_| self.next() * amp).collect()
    }
}

pub fn sine(freq: f32, amp: f32, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| amp * (TAU * freq * i as f32 / SR).sin())
        .collect()
}

pub fn rms(x: &[f32]) -> f32 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / x.len() as f64).sqrt() as f32
}

pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0_f32, |m, v| m.max(v.abs()))
}

/// Gain in dB of a per-sample processor at `freq`, measured on the second
/// half of a one-second sine (after transients settle).
pub fn sine_gain_db(freq: f32, mut f: impl FnMut(f32) -> f32) -> f32 {
    let input = sine(freq, 0.25, SR as usize);
    let output: Vec<f32> = input.iter().map(|x| f(*x)).collect();
    let half = input.len() / 2;
    20.0 * (rms(&output[half..]) / rms(&input[half..])).log10()
}

/// The largest second difference relative to its 10 ms surroundings (the
/// measure of `size_sweep_is_click_free`), and where it is.
pub fn spike(y: &[f32]) -> (f32, usize) {
    let d2: Vec<f32> = y
        .windows(3)
        .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
        .collect();
    (480..d2.len() - 480)
        .map(|i| {
            let around = d2[i - 480..i - 2].iter().chain(&d2[i + 3..i + 480]);
            (d2[i] / around.fold(1e-7_f32, |m, v| m.max(*v)), i)
        })
        .fold((0.0, 0), |m, v| if v.0 > m.0 { v } else { m })
}
