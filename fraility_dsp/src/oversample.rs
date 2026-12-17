//! 4x linear-phase oversampling for the analog Dirt circuits.
//!
//! Two cascaded half-band FIR stages (Kaiser-windowed sinc): 31 taps between
//! the base rate and 2x, 15 taps between 2x and 4x. In a half-band filter
//! every other tap is zero and the centre tap is 0.5, so each stage needs
//! only its symmetric "sinc" taps, and one polyphase branch is a pure delay.
//!
//! The round trip (up, nonlinearity, down) is linear phase with an integer
//! latency of [`LATENCY`] base-rate samples: 15 for the outer stage, 3.5 for
//! the inner one, plus a one-sample delay at 2x that rounds it up to 19. A
//! dry path delayed by `LATENCY` therefore lines up exactly with the wet one.
//! Passband: -0.004 dB at 16 kHz, -0.24 dB at 18 kHz (48 kHz base rate).

/// Round-trip latency in base-rate samples.
pub const LATENCY: usize = 19;

/// Outer stage (31 taps): the first half of its 16 symmetric sinc taps.
const H1: [f32; 8] = [
    -4.962_823e-5,
    6.422_327e-4,
    -2.734_350_7e-3,
    8.020_058e-3,
    -1.922_700_1e-2,
    4.153_532_7e-2,
    -9.122_178e-2,
    0.313_035_15,
];
/// Inner stage (15 taps): the first half of its 8 symmetric sinc taps.
const H2: [f32; 4] = [-2.696_712e-4, 9.397_768e-3, -5.693_043_6e-2, 0.297_802_34];

/// Newest-first history of the last `P` samples (`P <= 16`), kept twice in
/// a row so the window is always one contiguous slice (no shifting).
#[derive(Debug, Clone, Copy)]
struct Hist<const P: usize> {
    buf: [f32; 32],
    pos: usize,
}

impl<const P: usize> Default for Hist<P> {
    fn default() -> Self {
        Self {
            buf: [0.0; 32],
            pos: 0,
        }
    }
}

impl<const P: usize> Hist<P> {
    #[inline]
    fn push(&mut self, x: f32) {
        self.pos = if self.pos == 0 { P - 1 } else { self.pos - 1 };
        for i in [self.pos, self.pos + P] {
            if let Some(v) = self.buf.get_mut(i) {
                *v = x;
            }
        }
    }

    #[inline]
    fn window(&self) -> &[f32] {
        self.buf.get(self.pos..self.pos + P).unwrap_or(&[])
    }

    #[inline]
    fn get(&self, k: usize) -> f32 {
        self.window().get(k).copied().unwrap_or(0.0)
    }

    /// Symmetric FIR: `sum_p h[p] * (x[n-p] + x[n-(P-1-p)])`.
    #[inline]
    fn fir<const H: usize>(&self, h: &[f32; H]) -> f32 {
        let w = self.window();
        h.iter()
            .zip(w.iter())
            .zip(w.iter().rev())
            .map(|((h, a), b)| h * (a + b))
            .sum()
    }
}

/// One 2x half-band stage, `P` sinc taps (`H = P / 2` stored).
#[derive(Debug, Clone, Copy, Default)]
struct Stage<const P: usize, const H: usize> {
    up: Hist<P>,
    down_even: Hist<P>,
    down_odd: Hist<P>,
}

impl<const P: usize, const H: usize> Stage<P, H> {
    /// One input sample in, two output samples (in time order) out.
    #[inline]
    fn up(&mut self, x: f32, h: &[f32; H]) -> (f32, f32) {
        self.up.push(x);
        (2.0 * self.up.fir(h), self.up.get(H - 1))
    }

    /// Two input samples (in time order) in, one output sample out.
    #[inline]
    fn down(&mut self, even: f32, odd: f32, h: &[f32; H]) -> f32 {
        self.down_even.push(even);
        self.down_odd.push(odd);
        self.down_even.fir(h) + 0.5 * self.down_odd.get(H)
    }
}

/// Per-channel 4x oversampler state.
#[derive(Debug, Clone, Copy, Default)]
pub struct Oversampler4 {
    outer: Stage<16, 8>,
    inner: Stage<8, 4>,
    /// The odd 2x sample held back one 2x step (the half-sample alignment).
    held: f32,
}

impl Oversampler4 {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Runs one base-rate sample through `f` at 4x and returns the
    /// decimated result, `LATENCY` samples late.
    #[inline]
    pub fn process(&mut self, x: f32, mut f: impl FnMut(f32) -> f32) -> f32 {
        let (a0, a1) = self.outer.up(x, &H1);
        let mut inner = |a: f32| {
            let (b0, b1) = self.inner.up(a, &H2);
            let (s0, s1) = (f(b0), f(b1));
            self.inner.down(s0, s1, &H2)
        };
        let v0 = inner(a0);
        let v1 = inner(a1);
        let even = self.held;
        self.held = v1;
        self.outer.down(even, v0, &H1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{rms, sine, SR};

    #[test]
    fn identity_round_trip_is_an_integer_delay() {
        let mut os = Oversampler4::default();
        let mut out = Vec::new();
        for i in 0..200 {
            out.push(os.process(if i == 50 { 1.0 } else { 0.0 }, |u| u));
        }
        let (peak_at, _) =
            out.iter().enumerate().fold(
                (0, 0.0_f32),
                |m, (i, v)| if v.abs() > m.1 { (i, v.abs()) } else { m },
            );
        assert_eq!(peak_at, 50 + LATENCY);
        // Symmetric (linear phase) around the peak.
        for k in 1..30 {
            let (a, b) = (out[peak_at - k], out[peak_at + k]);
            assert!((a - b).abs() < 1e-6, "{k}: {a} vs {b}");
        }
    }

    /// A 50/50 mix with the dry delayed by `LATENCY` has no comb.
    #[test]
    fn half_mix_with_delayed_dry_is_flat() {
        for freq in [100.0, 1_000.0, 8_000.0, 16_000.0] {
            let src = sine(freq, 0.5, 9_600);
            let mut os = Oversampler4::default();
            let out: Vec<f32> = src
                .iter()
                .enumerate()
                .map(|(i, x)| {
                    let wet = os.process(*x, |u| u);
                    let dry = if i >= LATENCY { src[i - LATENCY] } else { 0.0 };
                    0.5 * (wet + dry)
                })
                .collect();
            let g = 20.0 * (rms(&out[4_800..]) / rms(&src[4_800..])).log10();
            assert!(g.abs() < 0.01, "{freq} Hz: {g} dB");
        }
        let _ = SR;
    }
}
