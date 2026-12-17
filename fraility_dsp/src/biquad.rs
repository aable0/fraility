//! RBJ-cookbook biquads in transposed direct form II.

use crate::util::flush_denormal;
use std::f32::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coeffs {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

impl Default for Coeffs {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Coeffs {
    pub const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    fn normalized(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        let inv = 1.0 / a0;
        let c = Self {
            b0: b0 * inv,
            b1: b1 * inv,
            b2: b2 * inv,
            a1: a1 * inv,
            a2: a2 * inv,
        };
        if [c.b0, c.b1, c.b2, c.a1, c.a2].iter().all(|v| v.is_finite()) {
            c
        } else {
            Self::IDENTITY
        }
    }

    fn omega(freq: f32, sample_rate: f32) -> (f32, f32) {
        let sr = if sample_rate > 0.0 {
            sample_rate
        } else {
            44_100.0
        };
        let f = if freq.is_finite() { freq } else { 1_000.0 };
        let w = TAU * f.clamp(1.0, sr * 0.49) / sr;
        (w.cos(), w.sin())
    }

    fn safe_q(q: f32) -> f32 {
        if q.is_finite() {
            q.max(0.05)
        } else {
            0.707
        }
    }

    pub fn lowpass(freq: f32, q: f32, sample_rate: f32) -> Self {
        let (cos, sin) = Self::omega(freq, sample_rate);
        let alpha = sin / (2.0 * Self::safe_q(q));
        let b1 = 1.0 - cos;
        Self::normalized(b1 * 0.5, b1, b1 * 0.5, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    pub fn highpass(freq: f32, q: f32, sample_rate: f32) -> Self {
        let (cos, sin) = Self::omega(freq, sample_rate);
        let alpha = sin / (2.0 * Self::safe_q(q));
        let b0 = (1.0 + cos) * 0.5;
        Self::normalized(b0, -(1.0 + cos), b0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    /// Band-pass with 0 dB gain at `freq`.
    pub fn bandpass(freq: f32, q: f32, sample_rate: f32) -> Self {
        let (cos, sin) = Self::omega(freq, sample_rate);
        let alpha = sin / (2.0 * Self::safe_q(q));
        Self::normalized(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    pub fn peak(freq: f32, q: f32, gain_db: f32, sample_rate: f32) -> Self {
        let (cos, sin) = Self::omega(freq, sample_rate);
        let alpha = sin / (2.0 * Self::safe_q(q));
        let db = if gain_db.is_finite() { gain_db } else { 0.0 };
        let a = 10.0_f32.powf(db / 40.0);
        Self::normalized(
            1.0 + alpha * a,
            -2.0 * cos,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos,
            1.0 - alpha / a,
        )
    }
}

/// Single-channel TDF-II biquad with denormal flushing and NaN recovery.
#[derive(Debug, Clone, Copy, Default)]
pub struct Biquad {
    pub coeffs: Coeffs,
    z1: f32,
    z2: f32,
}

impl Biquad {
    pub const fn new() -> Self {
        Self {
            coeffs: Coeffs::IDENTITY,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let c = &self.coeffs;
        let y = c.b0 * x + self.z1;
        self.z1 = flush_denormal(c.b1 * x - c.a1 * y + self.z2);
        self.z2 = flush_denormal(c.b2 * x - c.a2 * y);
        if y.is_finite() && self.z1.is_finite() && self.z2.is_finite() {
            y
        } else {
            self.reset();
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{sine_gain_db, SR};

    fn run(coeffs: Coeffs, freq: f32) -> f32 {
        let mut bq = Biquad::new();
        bq.coeffs = coeffs;
        sine_gain_db(freq, |x| bq.process(x))
    }

    #[test]
    fn highpass_attenuates_lows() {
        let c = Coeffs::highpass(500.0, 0.707, SR);
        assert!(run(c, 30.0) < -20.0);
        assert!(run(c, 5_000.0).abs() < 0.5);
    }

    #[test]
    fn lowpass_attenuates_highs() {
        let c = Coeffs::lowpass(1_500.0, 0.707, SR);
        assert!(run(c, 15_000.0) < -20.0);
        assert!(run(c, 100.0).abs() < 0.5);
    }

    #[test]
    fn peak_hits_its_gain_at_center() {
        let c = Coeffs::peak(1_000.0, 1.0, 18.0, SR);
        assert!((run(c, 1_000.0) - 18.0).abs() < 1.0);
        assert!(run(c, 50.0).abs() < 1.0);
    }

    #[test]
    fn zero_gain_peak_is_transparent() {
        let c = Coeffs::peak(1_000.0, 1.0, 0.0, SR);
        assert!(run(c, 1_000.0).abs() < 0.01);
    }

    #[test]
    fn bad_inputs_give_safe_coeffs_and_recover() {
        let c = Coeffs::lowpass(f32::NAN, f32::NAN, f32::NAN);
        assert!([c.b0, c.b1, c.b2, c.a1, c.a2].iter().all(|v| v.is_finite()));
        let mut bq = Biquad::new();
        bq.coeffs = Coeffs::lowpass(1_000.0, 0.707, SR);
        assert_eq!(bq.process(f32::NAN), 0.0);
        assert!(bq.process(0.5).is_finite());
    }
}
