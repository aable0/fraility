//! Mix Pocket: bypassable mid/side Center Scoop + Stereo Width, followed by
//! an always-on stereo-linked lookahead Safety Limiter at -0.3 dBFS.
//!
//! Limiter design: per-sample required gain `min(1, threshold / peak)` goes
//! through a sliding-window minimum over `L + 1` samples, then a box average
//! over another `L + 1` samples, applied to audio delayed by `L` samples.
//! Every term of the average covers the delayed sample, so the gain is never
//! above what that sample needs: the threshold holds without overshoot. A
//! release follower can only lower the gain further, and a final hard clamp
//! at the ceiling is a last-resort guard (counted, and never hit in tests).

use crate::biquad::{Biquad, Coeffs};
use crate::params::PocketParams;
use crate::util::{
    db_to_gain, flush_denormal, gain_to_db, ms_to_samples, param01, param_range, sanitize,
    time_coeff, DelayLine, Ramp, Smoother,
};

/// Output ceiling, dBFS.
pub const CEILING_DB: f32 = -0.3;
/// The limiter aims slightly under the ceiling so the hard clamp never acts.
const THRESHOLD_DB: f32 = -0.4;
const LOOKAHEAD_MS: f32 = 1.5;
const RELEASE_MS: f32 = 80.0;
const SCOOP_FREQ: f32 = 1_000.0;
const SCOOP_Q: f32 = 0.5;
const SCOOP_MAX_DB: f32 = 12.0;
const SMOOTH_MS: f32 = 20.0;
const BYPASS_FADE_MS: f32 = 10.0;
const INPUT_LIMIT: f32 = 64.0;

#[derive(Debug, Clone)]
pub struct SafetyLimiter {
    lookahead: usize,
    ceiling: f32,
    threshold: f32,
    delay: [DelayLine; 2],
    // Monotonic deque (sliding-window minimum) in fixed rings.
    dq_val: Vec<f32>,
    dq_idx: Vec<u64>,
    dq_head: usize,
    dq_len: usize,
    // Box average ring.
    box_buf: Vec<f32>,
    box_pos: usize,
    box_sum: f64,
    env: f32,
    release: f32,
    counter: u64,
    clamp_hits: u64,
}

impl Default for SafetyLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl SafetyLimiter {
    pub fn new() -> Self {
        let mut l = Self {
            lookahead: 1,
            ceiling: db_to_gain(CEILING_DB),
            threshold: db_to_gain(THRESHOLD_DB),
            delay: Default::default(),
            dq_val: Vec::new(),
            dq_idx: Vec::new(),
            dq_head: 0,
            dq_len: 0,
            box_buf: Vec::new(),
            box_pos: 0,
            box_sum: 0.0,
            env: 1.0,
            release: 0.0,
            counter: 0,
            clamp_hits: 0,
        };
        l.initialize(44_100.0);
        l
    }

    /// Allocates the lookahead and window rings. Not real-time safe.
    pub fn initialize(&mut self, sample_rate: f32) {
        self.lookahead = (ms_to_samples(LOOKAHEAD_MS, sample_rate) as usize).max(1);
        let window = self.lookahead + 1;
        for d in &mut self.delay {
            d.allocate(window + 1);
        }
        self.dq_val = vec![1.0; window + 1];
        self.dq_idx = vec![0; window + 1];
        self.box_buf = vec![1.0; window];
        self.release = time_coeff(RELEASE_MS, sample_rate);
        self.reset();
    }

    pub fn reset(&mut self) {
        for d in &mut self.delay {
            d.clear();
        }
        self.dq_head = 0;
        self.dq_len = 0;
        self.box_buf.fill(1.0);
        self.box_pos = 0;
        self.box_sum = self.box_buf.len() as f64;
        self.env = 1.0;
        self.counter = 0;
    }

    pub fn latency(&self) -> usize {
        self.lookahead
    }

    pub fn ceiling(&self) -> f32 {
        self.ceiling
    }

    /// Current gain reduction as a positive dB amount.
    pub fn gain_reduction_db(&self) -> f32 {
        -gain_to_db(self.env)
    }

    /// How many samples needed the last-resort hard clamp.
    pub fn clamp_hits(&self) -> u64 {
        self.clamp_hits
    }

    #[inline]
    fn window_min(&mut self, req: f32) -> f32 {
        let cap = self.dq_val.len();
        if cap == 0 {
            return req;
        }
        let n = self.counter;
        let window = self.lookahead as u64;
        // Drop entries that left the window [n - L, n].
        while self.dq_len > 0 {
            let front = self.dq_idx.get(self.dq_head).copied().unwrap_or(n);
            if front + window < n {
                self.dq_head = (self.dq_head + 1) % cap;
                self.dq_len -= 1;
            } else {
                break;
            }
        }
        // Drop entries that can never be the minimum again.
        while self.dq_len > 0 {
            let back = (self.dq_head + self.dq_len - 1) % cap;
            if self.dq_val.get(back).copied().unwrap_or(f32::MIN) >= req {
                self.dq_len -= 1;
            } else {
                break;
            }
        }
        if self.dq_len < cap {
            let slot = (self.dq_head + self.dq_len) % cap;
            if let (Some(v), Some(i)) = (self.dq_val.get_mut(slot), self.dq_idx.get_mut(slot)) {
                *v = req;
                *i = n;
                self.dq_len += 1;
            }
        }
        self.dq_val
            .get(self.dq_head)
            .copied()
            .unwrap_or(req)
            .min(1.0)
    }

    #[inline]
    pub fn process(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        let l = sanitize(in_l, INPUT_LIMIT);
        let r = sanitize(in_r, INPUT_LIMIT);
        let peak = l.abs().max(r.abs());
        let req = if peak > self.threshold {
            self.threshold / peak
        } else {
            1.0
        };
        let gmin = self.window_min(req);

        let len = self.box_buf.len();
        if let Some(slot) = self.box_buf.get_mut(self.box_pos) {
            self.box_sum += gmin as f64 - *slot as f64;
            *slot = gmin;
        }
        self.box_pos += 1;
        if self.box_pos >= len {
            self.box_pos = 0;
        }
        let avg = (self.box_sum / len.max(1) as f64) as f32;
        let avg = avg.clamp(0.0, 1.0);

        self.env = if avg < self.env {
            avg
        } else {
            avg + self.release * (self.env - avg)
        };

        let [dl, dr] = &mut self.delay;
        dl.push(l);
        dr.push(r);
        let out_l = dl.tap(self.lookahead) * self.env;
        let out_r = dr.tap(self.lookahead) * self.env;
        self.counter += 1;

        if out_l.abs() > self.ceiling || out_r.abs() > self.ceiling {
            self.clamp_hits += 1;
        }
        (
            out_l.clamp(-self.ceiling, self.ceiling),
            out_r.clamp(-self.ceiling, self.ceiling),
        )
    }
}

#[derive(Debug, Clone)]
pub struct MixPocket {
    scoop: Smoother,
    width: Smoother,
    active: Ramp,
    active_len: u32,
    last_scoop: f32,
    scoop_filter: Biquad,
    sample_rate: f32,
    limiter: SafetyLimiter,
    needs_snap: bool,
}

impl Default for MixPocket {
    fn default() -> Self {
        Self::new()
    }
}

impl MixPocket {
    pub fn new() -> Self {
        let mut p = Self {
            scoop: Smoother::new(0.0),
            width: Smoother::new(1.0),
            active: Ramp::new(0.0),
            active_len: 1,
            last_scoop: f32::NAN,
            scoop_filter: Biquad::new(),
            sample_rate: 44_100.0,
            limiter: SafetyLimiter::new(),
            needs_snap: true,
        };
        p.initialize(44_100.0);
        p
    }

    pub fn initialize(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
        self.scoop.set_time(SMOOTH_MS, sample_rate);
        self.width.set_time(SMOOTH_MS, sample_rate);
        self.active_len = ms_to_samples(BYPASS_FADE_MS, sample_rate).max(1);
        self.limiter.initialize(sample_rate);
        self.reset();
    }

    pub fn reset(&mut self) {
        self.scoop_filter.reset();
        self.last_scoop = f32::NAN;
        self.limiter.reset();
        self.needs_snap = true;
    }

    pub fn latency(&self) -> usize {
        self.limiter.latency()
    }

    pub fn limiter(&self) -> &SafetyLimiter {
        &self.limiter
    }

    pub fn set_params(&mut self, p: &PocketParams) {
        self.scoop.set_target(param01(p.scoop));
        self.width.set_target(param_range(p.width, 0.0, 2.0, 1.0));
        let active = if p.active { 1.0 } else { 0.0 };
        if self.needs_snap {
            self.needs_snap = false;
            self.scoop.snap_to_target();
            self.width.snap_to_target();
            self.active.snap(active);
        } else {
            self.active.set_target(active, self.active_len);
        }
    }

    /// Scoop/width then the limiter (see `process_stereo` and `process_limiter`).
    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.process_stereo(left, right);
        self.process_limiter(left, right);
    }

    /// The safety limiter alone (the engine mixes its master dry/wet in
    /// between the stereo stage and this).
    pub fn process_limiter(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (ol, or) = self.limiter.process(*l, *r);
            *l = ol;
            *r = or;
        }
    }

    /// The bypassable Center Scoop + Stereo Width stage alone.
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let scoop = self.scoop.tick();
            let width = self.width.tick();
            let active = self.active.tick();
            let (mut pl, mut pr) = (sanitize(*l, INPUT_LIMIT), sanitize(*r, INPUT_LIMIT));
            if active > 0.0 {
                if scoop != self.last_scoop {
                    self.scoop_filter.coeffs =
                        Coeffs::peak(SCOOP_FREQ, SCOOP_Q, -SCOOP_MAX_DB * scoop, self.sample_rate);
                    self.last_scoop = scoop;
                }
                let mid = self.scoop_filter.process((pl + pr) * 0.5);
                let side = (pl - pr) * 0.5 * width;
                let (ql, qr) = (mid + side, mid - side);
                if active >= 1.0 {
                    (pl, pr) = (ql, qr);
                } else {
                    pl += active * (ql - pl);
                    pr += active * (qr - pr);
                }
            }
            *l = pl;
            *r = pr;
        }
    }
}

/// Sidechain peak detector release (rides over low-frequency ripple), then
/// the pocket depth's own attack and release.
const SC_PEAK_RELEASE_MS: f32 = 20.0;
const SC_ATTACK_MS: f32 = 5.0;
const SC_RELEASE_MS: f32 = 110.0;
/// Depth below which the pocket is shut (exactly).
const SC_DEPTH_EPS: f32 = 1e-4;
/// Sidechain level (dBFS peak envelope) where the pocket starts to open,
/// and where it is fully open.
const SC_FLOOR_DB: f32 = -50.0;
const SC_FULL_DB: f32 = -12.0;
/// At full depth: the 1 kHz band of the mid drops by 1 - SC_SCOOP (-12 dB),
/// and the whole mid by 1 - SC_DUCK (-2.5 dB).
const SC_SCOOP: f32 = 0.75;
const SC_DUCK: f32 = 0.25;
const SC_FREQ: f32 = 1_000.0;
const SC_Q: f32 = 0.6;

/// Sidechain pocket: the envelope of a stereo sidechain (kick, vocal)
/// carves the centre: a deeper 1 kHz scoop plus a slight duck of the mid.
/// The sidechain is delayed by the wall's latency, so the pocket opens in
/// time with the wall. Silence, no sidechain or amount 0 leave the signal
/// bit-exact.
#[derive(Debug, Clone)]
pub struct SidechainPocket {
    amount: Smoother,
    delay: [DelayLine; 2],
    lead: usize,
    env: f32,
    env_release: f32,
    depth: f32,
    attack: f32,
    release: f32,
    floor: f32,
    band: Biquad,
    /// The band filter has state that must be cleared once idle.
    band_live: bool,
    needs_snap: bool,
}

impl Default for SidechainPocket {
    fn default() -> Self {
        Self::new()
    }
}

impl SidechainPocket {
    pub fn new() -> Self {
        let mut s = Self {
            amount: Smoother::new(0.0),
            delay: Default::default(),
            lead: 0,
            env: 0.0,
            env_release: 0.0,
            depth: 0.0,
            attack: 0.0,
            release: 0.0,
            floor: db_to_gain(SC_FLOOR_DB),
            band: Biquad::new(),
            band_live: false,
            needs_snap: true,
        };
        s.initialize(44_100.0, 0);
        s
    }

    /// `delay`: the wall's latency, by which the sidechain is held back.
    pub fn initialize(&mut self, sample_rate: f32, delay: usize) {
        self.amount.set_time(SMOOTH_MS, sample_rate);
        self.lead = delay;
        for d in &mut self.delay {
            d.allocate(delay + 2);
        }
        self.env_release = time_coeff(SC_PEAK_RELEASE_MS, sample_rate);
        self.attack = time_coeff(SC_ATTACK_MS, sample_rate);
        self.release = time_coeff(SC_RELEASE_MS, sample_rate);
        self.band.coeffs = Coeffs::bandpass(SC_FREQ, SC_Q, sample_rate);
        self.reset();
    }

    pub fn reset(&mut self) {
        for d in &mut self.delay {
            d.clear();
        }
        self.env = 0.0;
        self.depth = 0.0;
        self.band.reset();
        self.band_live = false;
        self.needs_snap = true;
    }

    pub fn set_amount(&mut self, amount: f32) {
        self.amount.set_target(param01(amount));
        if self.needs_snap {
            self.needs_snap = false;
            self.amount.snap_to_target();
        }
    }

    /// Current pocket depth `0..=1`.
    pub fn depth(&self) -> f32 {
        self.depth
    }

    #[inline]
    fn target_depth(&self, amount: f32) -> f32 {
        if amount <= 0.0 || self.env <= self.floor {
            return 0.0;
        }
        let db = 20.0 * self.env.log10();
        amount * ((db - SC_FLOOR_DB) / (SC_FULL_DB - SC_FLOOR_DB)).clamp(0.0, 1.0)
    }

    /// `sc`: the sidechain for this chunk (starting at `offset` in it);
    /// shorter than the chunk reads as silence.
    pub fn process(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        sc: Option<(&[f32], &[f32])>,
        offset: usize,
    ) {
        let idle = self.amount.is_settled() && self.amount.value() == 0.0;
        let (sl, sr) = sc.unwrap_or((&[], &[]));
        if (sc.is_none() || idle) && self.env == 0.0 && self.depth == 0.0 && !self.band_live {
            // Nothing to do; keep the delay current so a later start lines up.
            if sc.is_some() {
                let [dl, dr] = &mut self.delay;
                for i in 0..left.len() {
                    dl.push(sanitize(
                        sl.get(offset + i).copied().unwrap_or(0.0),
                        INPUT_LIMIT,
                    ));
                    dr.push(sanitize(
                        sr.get(offset + i).copied().unwrap_or(0.0),
                        INPUT_LIMIT,
                    ));
                }
            }
            return;
        }
        for (i, (l, r)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
            let amount = self.amount.tick();
            let [dl, dr] = &mut self.delay;
            dl.push(sanitize(
                sl.get(offset + i).copied().unwrap_or(0.0),
                INPUT_LIMIT,
            ));
            dr.push(sanitize(
                sr.get(offset + i).copied().unwrap_or(0.0),
                INPUT_LIMIT,
            ));
            let rect = dl.tap(self.lead).abs().max(dr.tap(self.lead).abs());
            // Instant peak, short release: the level, ripple-free enough.
            self.env = if rect >= self.env {
                rect
            } else {
                flush_denormal(rect + self.env_release * (self.env - rect))
            };
            let target = self.target_depth(amount);
            let c = if target > self.depth {
                self.attack
            } else {
                self.release
            };
            self.depth = target + c * (self.depth - target);
            if (target == 0.0 && self.depth < SC_DEPTH_EPS)
                || !self.depth.is_finite()
                || !self.env.is_finite()
            {
                // Shut (exactly) once released, NaN-safe.
                self.depth = 0.0;
                if !self.env.is_finite() {
                    self.env = 0.0;
                }
            }
            let d = self.depth;
            if d <= 0.0 {
                if self.band_live {
                    self.band.reset();
                    self.band_live = false;
                }
                continue;
            }
            self.band_live = true;
            let mid = (*l + *r) * 0.5;
            let side = (*l - *r) * 0.5;
            let m = (mid - d * SC_SCOOP * self.band.process(mid)) * (1.0 - d * SC_DUCK);
            *l = m + side;
            *r = m - side;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{peak, sine, Noise, SR};

    fn pocket(p: PocketParams) -> MixPocket {
        let mut m = MixPocket::new();
        m.initialize(SR);
        m.set_params(&p);
        m
    }

    fn ceiling() -> f32 {
        db_to_gain(CEILING_DB)
    }

    #[test]
    fn ceiling_holds_for_hot_sine_and_noise() {
        let hot = db_to_gain(24.0);
        let mut m = pocket(PocketParams::default());
        let mut l = sine(997.0, hot, SR as usize);
        let mut r = sine(1_499.0, hot, SR as usize);
        m.process_block(&mut l, &mut r);
        assert!(peak(&l).max(peak(&r)) <= ceiling());

        let mut noise = Noise::new(1);
        let mut l = noise.block(SR as usize, hot * 3.0);
        let mut r = noise.block(SR as usize, hot * 3.0);
        // Sprinkle isolated spikes and garbage.
        l[1_000] = 1.0e30;
        r[2_000] = f32::NAN;
        l[3_000] = f32::INFINITY;
        m.process_block(&mut l, &mut r);
        assert!(l.iter().chain(r.iter()).all(|v| v.is_finite()));
        assert!(peak(&l).max(peak(&r)) <= ceiling());
        assert_eq!(m.limiter().clamp_hits(), 0, "lookahead limiter overshot");
    }

    #[test]
    fn steady_hot_sine_is_limited_cleanly() {
        // A broken lookahead would either lean on the hard clamp or distort.
        let mut lim = SafetyLimiter::new();
        lim.initialize(SR);
        let src = sine(1_000.0, db_to_gain(24.0), SR as usize);
        let out: Vec<f32> = src.iter().map(|x| lim.process(*x, *x).0).collect();
        assert_eq!(lim.clamp_hits(), 0);
        let lat = lim.latency();
        let start = SR as usize / 2;
        let seg_out = &out[start..];
        let seg_in = &src[start - lat..src.len() - lat];
        let k = seg_out.iter().zip(seg_in).map(|(o, i)| o * i).sum::<f32>()
            / seg_in.iter().map(|i| i * i).sum::<f32>();
        let resid: f32 = seg_out
            .iter()
            .zip(seg_in)
            .map(|(o, i)| (o - k * i).powi(2))
            .sum::<f32>()
            .sqrt();
        let energy: f32 = seg_out.iter().map(|o| o * o).sum::<f32>().sqrt();
        assert!(resid / energy < 1e-3, "THD-ish ratio {}", resid / energy);
        assert!(peak(seg_out) > db_to_gain(-1.0), "over-limited");
        assert!(lim.gain_reduction_db() > 20.0);
    }

    #[test]
    fn width_zero_is_mono() {
        let mut m = pocket(PocketParams {
            active: true,
            scoop: 0.5,
            width: 0.0,
            sidechain: 0.0,
        });
        let mut noise = Noise::new(8);
        let mut l = noise.block(4_096, 0.3);
        let mut r = noise.block(4_096, 0.3);
        m.process_block(&mut l, &mut r);
        assert_eq!(l, r);
    }

    fn assert_delayed_identity(p: PocketParams) {
        let mut m = pocket(p);
        let lat = m.latency();
        let mut noise = Noise::new(6);
        let src_l = noise.block(8_192, 0.4);
        let src_r = noise.block(8_192, 0.4);
        let (mut l, mut r) = (src_l.clone(), src_r.clone());
        m.process_block(&mut l, &mut r);
        for i in lat..l.len() {
            assert!((l[i] - src_l[i - lat]).abs() < 1e-5, "L at {i}");
            assert!((r[i] - src_r[i - lat]).abs() < 1e-5, "R at {i}");
        }
        assert!(l[..lat].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn unity_width_without_scoop_is_delayed_identity() {
        assert_delayed_identity(PocketParams {
            active: true,
            scoop: 0.0,
            width: 1.0,
            sidechain: 0.0,
        });
    }

    #[test]
    fn bypass_is_delayed_identity_but_limiter_stays_on() {
        let bypass = PocketParams {
            active: false,
            scoop: 1.0,
            width: 2.0,
            sidechain: 0.0,
        };
        assert_delayed_identity(bypass);
        let mut m = pocket(bypass);
        let mut l = vec![10.0; 4_096];
        let mut r = vec![-10.0; 4_096];
        m.process_block(&mut l, &mut r);
        assert!(peak(&l).max(peak(&r)) <= ceiling());
    }

    #[test]
    fn latency_matches_lookahead() {
        let mut m = pocket(PocketParams::NEUTRAL);
        let lat = m.latency();
        assert_eq!(lat, 72); // 1.5 ms at 48 kHz
        let mut l = vec![0.0; 256];
        let mut r = vec![0.0; 256];
        l[0] = 0.5;
        r[0] = 0.5;
        m.process_block(&mut l, &mut r);
        let pos = l.iter().position(|v| *v != 0.0);
        assert_eq!(pos, Some(lat));
    }
}
