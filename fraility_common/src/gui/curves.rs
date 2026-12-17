//! Display maths: the Sculpt EQ response and the reverb decay.
//!
//! The EQ curve rebuilds the same RBJ biquads as `fraility_dsp::sculpt`
//! (whose Q constants are private, so they are repeated here and pinned by
//! a test against the real `SculptEq`).

use fraility_dsp::biquad::Coeffs;
use fraility_dsp::SculptParams;
use std::f32::consts::{FRAC_1_SQRT_2, TAU};

/// The sample rate the curve is drawn for.
pub const DISPLAY_SR: f32 = 48_000.0;
const FILTER_Q: f32 = FRAC_1_SQRT_2;
const MID_Q: f32 = 1.0;

fn magnitude(c: &Coeffs, f: f32, sr: f32) -> f32 {
    // H(z) = (b0 + b1 z^-1 + b2 z^-2) / (1 + a1 z^-1 + a2 z^-2)
    let w = TAU * f / sr;
    let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
    let num = (c.b0 + c.b1 * c1 + c.b2 * c2, -(c.b1 * s1 + c.b2 * s2));
    let den = (1.0 + c.a1 * c1 + c.a2 * c2, -(c.a1 * s1 + c.a2 * s2));
    ((num.0 * num.0 + num.1 * num.1) / (den.0 * den.0 + den.1 * den.1).max(1e-20)).sqrt()
}

/// The Sculpt EQ's gain at `f` Hz, dB.
pub fn sculpt_db(p: &SculptParams, f: f32) -> f32 {
    let sr = DISPLAY_SR;
    let hpf = Coeffs::highpass(p.low_cut_hz, FILTER_Q, sr);
    let peak = Coeffs::peak(p.mid_freq_hz, MID_Q, p.mid_gain_db, sr);
    let lpf = Coeffs::lowpass(p.high_cut_hz.min(sr * 0.45), FILTER_Q, sr);
    let g = magnitude(&hpf, f, sr) * magnitude(&peak, f, sr) * magnitude(&lpf, f, sr);
    20.0 * g.max(1e-6).log10()
}

/// Level (dB, 0 down to -60) of a decay with `rt60` seconds, `t` seconds in.
pub fn decay_db(rt60: f32, t: f32) -> f32 {
    (-60.0 * t / rt60.max(1e-3)).max(-60.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fraility_dsp::sculpt::SculptEq;

    fn measured_db(p: &SculptParams, f: f32) -> f32 {
        let mut eq = SculptEq::new();
        eq.initialize(DISPLAY_SR);
        eq.set_params(p);
        let n = 48_000;
        let x: Vec<f32> = (0..n)
            .map(|i| (TAU * f * i as f32 / DISPLAY_SR).sin() * 0.1)
            .collect();
        let (mut l, mut r) = (x.clone(), x.clone());
        eq.process_block(&mut l, &mut r);
        let tail = n / 2;
        let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
        20.0 * (rms(&l[tail..]) / rms(&x[tail..])).log10()
    }

    #[test]
    fn the_curve_matches_the_real_eq() {
        let p = SculptParams {
            low_cut_hz: 120.0,
            mid_freq_hz: 1_500.0,
            mid_gain_db: 9.0,
            high_cut_hz: 6_000.0,
        };
        for f in [60.0, 200.0, 1_500.0, 4_000.0, 12_000.0] {
            let (want, got) = (measured_db(&p, f), sculpt_db(&p, f));
            assert!(
                (want - got).abs() < 0.5,
                "{f} Hz: eq {want:.2} dB, curve {got:.2} dB"
            );
        }
    }

    #[test]
    fn decay_falls_60_db_in_rt60() {
        assert_eq!(decay_db(2.0, 0.0), 0.0);
        assert!((decay_db(2.0, 1.0) + 30.0).abs() < 1e-4);
        assert_eq!(decay_db(2.0, 9.0), -60.0);
    }
}
