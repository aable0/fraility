//! Sculpt EQ: pre-Dirt-2 shaper with a Low-Cut HPF, a sweepable Mid Boost
//! peak and a High-Cut LPF. Frequencies are smoothed in the log domain and
//! coefficients are recomputed only while a control is still moving.

use crate::biquad::{Biquad, Coeffs};
use crate::params::SculptParams;
use crate::util::{param_range, sanitize, Smoother};

const SMOOTH_MS: f32 = 25.0;
const FILTER_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;
const MID_Q: f32 = 1.0;
const INPUT_LIMIT: f32 = 64.0;

#[derive(Debug, Clone)]
pub struct SculptEq {
    sample_rate: f32,
    low_cut: Smoother,
    mid_freq: Smoother,
    mid_gain: Smoother,
    high_cut: Smoother,
    last: [f32; 4],
    /// `[channel][hpf, peak, lpf]`
    filters: [[Biquad; 3]; 2],
    needs_snap: bool,
}

impl Default for SculptEq {
    fn default() -> Self {
        Self::new()
    }
}

impl SculptEq {
    pub fn new() -> Self {
        let n = SculptParams::NEUTRAL;
        let mut eq = Self {
            sample_rate: 44_100.0,
            low_cut: Smoother::new(n.low_cut_hz.log2()),
            mid_freq: Smoother::new(n.mid_freq_hz.log2()),
            mid_gain: Smoother::new(n.mid_gain_db),
            high_cut: Smoother::new(n.high_cut_hz.log2()),
            last: [f32::NAN; 4],
            filters: [[Biquad::new(); 3]; 2],
            needs_snap: true,
        };
        eq.initialize(44_100.0);
        eq
    }

    pub fn initialize(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
        for s in [
            &mut self.low_cut,
            &mut self.mid_freq,
            &mut self.mid_gain,
            &mut self.high_cut,
        ] {
            s.set_time(SMOOTH_MS, sample_rate);
        }
        self.reset();
    }

    pub fn reset(&mut self) {
        for ch in &mut self.filters {
            for f in ch {
                f.reset();
            }
        }
        self.last = [f32::NAN; 4];
        self.needs_snap = true;
    }

    pub fn set_params(&mut self, p: &SculptParams) {
        let (lo, hi) = SculptParams::LOW_CUT_RANGE;
        self.low_cut
            .set_target(param_range(p.low_cut_hz, lo, hi, lo).log2());
        let (lo, hi) = SculptParams::MID_FREQ_RANGE;
        self.mid_freq
            .set_target(param_range(p.mid_freq_hz, lo, hi, 1_000.0).log2());
        let (lo, hi) = SculptParams::MID_GAIN_RANGE;
        self.mid_gain
            .set_target(param_range(p.mid_gain_db, lo, hi, 0.0));
        let (lo, hi) = SculptParams::HIGH_CUT_RANGE;
        self.high_cut
            .set_target(param_range(p.high_cut_hz, lo, hi, hi).log2());
        if self.needs_snap {
            self.needs_snap = false;
            self.low_cut.snap_to_target();
            self.mid_freq.snap_to_target();
            self.mid_gain.snap_to_target();
            self.high_cut.snap_to_target();
        }
    }

    fn update_coeffs(&mut self, v: [f32; 4]) {
        let sr = self.sample_rate;
        let hpf = Coeffs::highpass(v[0].exp2(), FILTER_Q, sr);
        let peak = Coeffs::peak(v[1].exp2(), MID_Q, v[2], sr);
        let lpf = Coeffs::lowpass(v[3].exp2().min(sr * 0.45), FILTER_Q, sr);
        for ch in &mut self.filters {
            ch[0].coeffs = hpf;
            ch[1].coeffs = peak;
            ch[2].coeffs = lpf;
        }
        self.last = v;
    }

    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let v = [
                self.low_cut.tick(),
                self.mid_freq.tick(),
                self.mid_gain.tick(),
                self.high_cut.tick(),
            ];
            if v != self.last {
                self.update_coeffs(v);
            }
            for (x, ch) in [l, r].into_iter().zip(self.filters.iter_mut()) {
                let mut y = sanitize(*x, INPUT_LIMIT);
                for f in ch.iter_mut() {
                    y = f.process(y);
                }
                *x = y;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{rms, sine, SR};

    fn gain_db(p: SculptParams, freq: f32) -> f32 {
        let mut eq = SculptEq::new();
        eq.initialize(SR);
        eq.set_params(&p);
        let src = sine(freq, 0.25, SR as usize);
        let (mut l, mut r) = (src.clone(), src.clone());
        eq.process_block(&mut l, &mut r);
        let half = src.len() / 2;
        assert_eq!(l, r);
        20.0 * (rms(&l[half..]) / rms(&src[half..])).log10()
    }

    #[test]
    fn neutral_is_flat_in_the_midrange() {
        for f in [200.0, 1_000.0, 5_000.0] {
            assert!(gain_db(SculptParams::NEUTRAL, f).abs() < 0.1, "{f} Hz");
        }
    }

    #[test]
    fn low_cut_removes_sub_mud() {
        let p = SculptParams {
            low_cut_hz: 500.0,
            ..SculptParams::NEUTRAL
        };
        assert!(gain_db(p, 30.0) < -20.0);
    }

    #[test]
    fn mid_boost_hits_plus_eighteen() {
        let p = SculptParams {
            mid_freq_hz: 2_000.0,
            mid_gain_db: 18.0,
            ..SculptParams::NEUTRAL
        };
        assert!((gain_db(p, 2_000.0) - 18.0).abs() < 1.0);
    }

    #[test]
    fn high_cut_tames_fizz() {
        let p = SculptParams {
            high_cut_hz: 1_500.0,
            ..SculptParams::NEUTRAL
        };
        assert!(gain_db(p, 15_000.0) < -20.0);
    }

    #[test]
    fn out_of_range_params_are_clamped() {
        let p = SculptParams {
            low_cut_hz: f32::NAN,
            mid_freq_hz: -5.0,
            mid_gain_db: 1_000.0,
            high_cut_hz: f32::INFINITY,
        };
        let g = gain_db(p, 250.0);
        assert!(g.is_finite() && g < 19.0);
    }
}
