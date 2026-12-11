//! Small real-time helpers shared by every stage: parameter smoothing,
//! denormal/NaN guards and an allocation-free delay line.
//!
//! Nothing here allocates except `DelayLine::allocate`, which must only be
//! called from `initialize()`.

use std::f32::consts::TAU;

/// Magnitudes below this are flushed to zero in feedback/IIR state.
pub const DENORMAL: f32 = 1.0e-15;

/// Flushes tiny values to zero so feedback state never drifts into
/// subnormal floats (which are extremely slow on x86).
#[inline]
pub fn flush_denormal(x: f32) -> f32 {
    if x.abs() < DENORMAL {
        0.0
    } else {
        x
    }
}

/// Replaces NaN/inf with silence and hard-clamps to `±limit`.
#[inline]
pub fn sanitize(x: f32, limit: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-limit, limit)
    } else {
        0.0
    }
}

/// Clamps a normalized parameter into `0..=1` (non-finite becomes 0).
#[inline]
pub fn param01(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Clamps a parameter into `lo..=hi`; non-finite values become `fallback`.
#[inline]
pub fn param_range(x: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if x.is_finite() {
        x.clamp(lo, hi)
    } else {
        fallback
    }
}

#[inline]
pub fn db_to_gain(db: f32) -> f32 {
    10.0_f32.powf(db * 0.05)
}

#[inline]
pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1.0e-12).log10()
}

/// One-pole smoothing coefficient for a time constant in milliseconds.
pub fn time_coeff(time_ms: f32, sample_rate: f32) -> f32 {
    if time_ms <= 0.0 || sample_rate <= 0.0 {
        0.0
    } else {
        (-1.0 / (time_ms * 0.001 * sample_rate)).exp()
    }
}

/// One-pole low-pass coefficient `a` for `y = x + a * (y - x)`.
pub fn lowpass_coeff(cutoff_hz: f32, sample_rate: f32) -> f32 {
    let fc = cutoff_hz.clamp(1.0, sample_rate * 0.49);
    (-TAU * fc / sample_rate).exp()
}

/// Number of samples in `ms` milliseconds (rounded, never negative).
#[inline]
pub fn ms_to_samples(ms: f32, sample_rate: f32) -> u32 {
    let s = (ms * 0.001 * sample_rate).round();
    if s.is_finite() && s > 0.0 {
        s as u32
    } else {
        0
    }
}

/// Exponential one-pole parameter smoother that snaps exactly onto its
/// target once close enough, so "settled" checks and bit-exact bypasses work.
#[derive(Debug, Clone, Copy)]
pub struct Smoother {
    current: f32,
    target: f32,
    coeff: f32,
}

impl Smoother {
    const SNAP: f32 = 1.0e-5;

    pub const fn new(value: f32) -> Self {
        Self {
            current: value,
            target: value,
            coeff: 0.0,
        }
    }

    pub fn set_time(&mut self, time_ms: f32, sample_rate: f32) {
        self.coeff = time_coeff(time_ms, sample_rate);
    }

    #[inline]
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    /// Jumps straight to `value` (used on reset / first block).
    pub fn snap(&mut self, value: f32) {
        if value.is_finite() {
            self.current = value;
            self.target = value;
        }
    }

    pub fn snap_to_target(&mut self) {
        self.current = self.target;
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        if self.current != self.target {
            let next = self.target + (self.current - self.target) * self.coeff;
            self.current = if (next - self.target).abs() <= Self::SNAP * (1.0 + self.target.abs()) {
                self.target
            } else {
                next
            };
        }
        self.current
    }

    #[inline]
    pub fn value(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    #[inline]
    pub fn is_settled(&self) -> bool {
        self.current == self.target
    }
}

/// Linear ramp for toggles and crossfades; a zero-length ramp jumps.
#[derive(Debug, Clone, Copy)]
pub struct Ramp {
    current: f32,
    target: f32,
    step: f32,
    remaining: u32,
}

impl Ramp {
    pub const fn new(value: f32) -> Self {
        Self {
            current: value,
            target: value,
            step: 0.0,
            remaining: 0,
        }
    }

    /// Starts ramping towards `target` over `len` samples. Re-sending the
    /// current target does not restart the ramp.
    #[inline]
    pub fn set_target(&mut self, target: f32, len: u32) {
        if target == self.target || !target.is_finite() {
            return;
        }
        self.target = target;
        if len == 0 {
            self.current = target;
            self.remaining = 0;
        } else {
            self.step = (target - self.current) / len as f32;
            self.remaining = len;
        }
    }

    pub fn snap(&mut self, value: f32) {
        if value.is_finite() {
            self.current = value;
            self.target = value;
            self.remaining = 0;
        }
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        if self.remaining > 0 {
            self.remaining -= 1;
            if self.remaining == 0 {
                self.current = self.target;
            } else {
                self.current += self.step;
            }
        }
        self.current
    }

    #[inline]
    pub fn value(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    #[inline]
    pub fn is_settled(&self) -> bool {
        self.remaining == 0
    }
}

/// 4-point, 3rd-order Hermite interpolation between `x0` and `x1`.
#[inline]
pub fn hermite(xm1: f32, x0: f32, x1: f32, x2: f32, frac: f32) -> f32 {
    let c1 = 0.5 * (x1 - xm1);
    let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
    ((c3 * frac + c2) * frac + c1) * frac + x0
}

/// Fixed-capacity circular delay line. `tap(0)` is the most recently pushed
/// sample, `tap(d)` the one pushed `d` samples earlier.
#[derive(Debug, Clone, Default)]
pub struct DelayLine {
    buf: Vec<f32>,
    pos: usize,
}

impl DelayLine {
    pub const fn new() -> Self {
        Self {
            buf: Vec::new(),
            pos: 0,
        }
    }

    /// Allocates `capacity` samples. Not real-time safe: `initialize()` only.
    pub fn allocate(&mut self, capacity: usize) {
        self.buf = vec![0.0; capacity.max(4)];
        self.pos = 0;
    }

    pub fn clear(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
    }

    pub fn capacity(&self) -> usize {
        self.buf.len()
    }

    #[cfg(test)]
    pub(crate) fn samples(&self) -> &[f32] {
        &self.buf
    }

    #[inline]
    pub fn push(&mut self, x: f32) {
        if let Some(slot) = self.buf.get_mut(self.pos) {
            *slot = x;
        }
        self.pos += 1;
        if self.pos >= self.buf.len() {
            self.pos = 0;
        }
    }

    #[inline]
    pub fn tap(&self, delay: usize) -> f32 {
        let len = self.buf.len();
        if len == 0 {
            return 0.0;
        }
        let d = delay.min(len - 1);
        let idx = if self.pos > d {
            self.pos - 1 - d
        } else {
            self.pos + len - 1 - d
        };
        self.buf.get(idx).copied().unwrap_or(0.0)
    }

    /// Linear-interpolated fractional tap.
    #[inline]
    pub fn tap_linear(&self, delay: f32) -> f32 {
        let d = delay.max(0.0);
        let i = d as usize;
        let frac = d - i as f32;
        let a = self.tap(i);
        if frac == 0.0 {
            return a;
        }
        a + frac * (self.tap(i + 1) - a)
    }

    /// Hermite-interpolated fractional tap (delay clamped to `1..len-3`).
    #[inline]
    pub fn tap_hermite(&self, delay: f32) -> f32 {
        let max = self.buf.len().saturating_sub(3).max(1) as f32;
        let d = if delay.is_finite() {
            delay.clamp(1.0, max)
        } else {
            1.0
        };
        let i = d as usize;
        let frac = d - i as f32;
        if frac == 0.0 {
            return self.tap(i);
        }
        hermite(
            self.tap(i - 1),
            self.tap(i),
            self.tap(i + 1),
            self.tap(i + 2),
            frac,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoother_converges_and_snaps() {
        let mut s = Smoother::new(0.0);
        s.set_time(10.0, 48_000.0);
        s.set_target(1.0);
        let mut last = 0.0;
        for _ in 0..48_000 {
            let v = s.next();
            assert!(v >= last && v <= 1.0);
            last = v;
        }
        assert!(s.is_settled());
        assert_eq!(s.value(), 1.0);
        s.snap(0.25);
        assert_eq!(s.next(), 0.25);
        s.set_target(f32::NAN);
        assert_eq!(s.next(), 0.25);
    }

    #[test]
    fn ramp_is_linear_and_zero_length_jumps() {
        let mut r = Ramp::new(0.0);
        r.set_target(1.0, 4);
        let v: Vec<f32> = (0..5).map(|_| r.next()).collect();
        assert_eq!(v, vec![0.25, 0.5, 0.75, 1.0, 1.0]);
        r.set_target(0.0, 0);
        assert_eq!(r.next(), 0.0);
    }

    #[test]
    fn flush_and_sanitize() {
        assert_eq!(flush_denormal(1.0e-30), 0.0);
        assert_eq!(flush_denormal(0.5), 0.5);
        assert_eq!(sanitize(f32::NAN, 1.0), 0.0);
        assert_eq!(sanitize(f32::INFINITY, 1.0), 0.0);
        assert_eq!(sanitize(1.0e30, 64.0), 64.0);
        assert_eq!(param01(f32::NAN), 0.0);
        assert_eq!(param01(2.0), 1.0);
    }

    #[test]
    fn delay_line_taps() {
        let mut d = DelayLine::new();
        d.allocate(8);
        for i in 0..20 {
            d.push(i as f32);
        }
        assert_eq!(d.tap(0), 19.0);
        assert_eq!(d.tap(3), 16.0);
        assert_eq!(d.tap(100), 12.0); // clamped to capacity - 1
        assert_eq!(d.tap_linear(1.5), 17.5);
        assert!((d.tap_hermite(2.5) - 16.5).abs() < 1e-5);
        let empty = DelayLine::new();
        assert_eq!(empty.tap(3), 0.0);
    }
}
