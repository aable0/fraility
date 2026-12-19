//! Dirt 1 / Dirt 2: one shared stereo distortion slot with simultaneous
//! Analog Drive and Digital Crush engines, dry/wet and Stereo Offset.
//!
//! Signal per channel: `input -> analog (4x oversampled, if drive > 0) ->
//! digital (base rate, if crush > 0) -> dry + mix * (wet - dry)`. The
//! oversampler always runs, so the slot has a constant latency of
//! [`LATENCY`] samples; every blend (analog fade-in, crush fade-in, Mix) uses
//! the input delayed by exactly that much, so partial mixes never comb. With
//! drive and crush both at exactly 0 the slot is a bit-exact delay.
//!
//! The analog circuits are loudness-matched by fixed compensation curves:
//! `comp(g) = sqrt(1 / (k g)^2 + 1 / G^2)` per circuit, where `k` is the
//! small-signal gain per unit pre-gain `g` and `G` the gain at which a
//! reference chord (-18 dBFS RMS) saturates. Small signals come out at unity,
//! saturated ones at the reference level.

use crate::oversample::Oversampler4;
pub use crate::oversample::LATENCY;
use crate::params::{AnalogMode, DigitalMode, DirtParams};
use crate::util::{
    db_to_gain, flush_denormal, lowpass_coeff, ms_to_samples, param01, sanitize, DelayLine, Ramp,
    Smoother,
};
use std::f32::consts::{FRAC_2_PI, TAU};

const SMOOTH_MS: f32 = 20.0;
const MODE_FADE_MS: f32 = 5.0;
const OFFSET_FADE_MS: f32 = 10.0;
/// Right-channel micro-timing offset at full Stereo Offset.
const OFFSET_DELAY_MS: f32 = 0.35;
/// Input clamp; the engine already sanitizes, this is defence in depth.
const INPUT_LIMIT: f32 = 64.0;
/// Below this fraction of the knob range the engines fade in from identity.
const FADE_IN_SCALE: f32 = 20.0;
/// Release of the Bitcrush level follower.
const CRUSH_RELEASE_MS: f32 = 50.0;
/// Below this envelope the Bitcrush full scale stops shrinking (about -240 dB).
const CRUSH_FLOOR: f32 = 1.0e-12;
/// Oversampling factor of the analog circuits.
const OS_FACTOR: f32 = 4.0;
/// Pre-gain at full Drive, dB (each is linear in dB over the knob).
const OD_GAIN_DB: f32 = 30.0;
const FUZZ_GAIN_DB: f32 = 40.0;
const SAG_GAIN_DB: f32 = 30.0;
const FOLD_GAIN_DB: f32 = 30.0;
const OCT_GAIN_DB: f32 = 32.0;
/// Loudness compensation `(k, G)` per circuit (see the module docs).
const OD_COMP: (f32, f32) = (1.0, 8.0);
const FUZZ_COMP: (f32, f32) = (1.576, 7.0);
const SAG_COMP: (f32, f32) = (0.77, 2.2);
const FOLD_COMP: (f32, f32) = (1.0, 5.6);
const OCT_COMP: (f32, f32) = (0.6, 7.0);
/// Corner of the Octave Fuzz rectifier: `sqrt(x^2 + e^2) - e` is `|x|`
/// with the kink rounded off (fewer high harmonics to alias).
const OCT_CORNER: f32 = 0.004;

#[derive(Debug, Clone, Copy, Default)]
struct DcBlocker {
    x1: f32,
    y1: f32,
}

impl DcBlocker {
    #[inline]
    fn process(&mut self, x: f32, r: f32) -> f32 {
        let y = flush_denormal(x - self.x1 + r * self.y1);
        self.x1 = x;
        self.y1 = y;
        y
    }
}

/// Per-circuit state, all running at the oversampled rate.
#[derive(Debug, Clone, Copy, Default)]
struct AnalogState {
    od_tilt: f32,
    fuzz_lp1: f32,
    fuzz_lp2: f32,
    sag_env: f32,
    fold_lp1: f32,
    fold_lp2: f32,
    /// Octave Fuzz: running mean of the rectified signal, output lowpass.
    oct_dc: f32,
    oct_lp: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct ChannelState {
    an: AnalogState,
    os: Oversampler4,
    dc: DcBlocker,
    srr_phase: f32,
    srr_hold: f32,
    /// Bitcrush peak envelope: the quantizer works relative to it.
    crush_env: f32,
}

impl ChannelState {
    fn reset_analog(&mut self, mode: AnalogMode) {
        match mode {
            AnalogMode::Overdrive => self.an.od_tilt = 0.0,
            AnalogMode::ShoegazeFuzz => {
                self.an.fuzz_lp1 = 0.0;
                self.an.fuzz_lp2 = 0.0;
            }
            AnalogMode::AmpSag => self.an.sag_env = 0.0,
            AnalogMode::Wavefold => {
                self.an.fold_lp1 = 0.0;
                self.an.fold_lp2 = 0.0;
            }
            AnalogMode::OctaveFuzz => {
                self.an.oct_dc = 0.0;
                self.an.oct_lp = 0.0;
            }
        }
    }

    fn reset_digital(&mut self, mode: DigitalMode) {
        if mode == DigitalMode::SampleRateReduction {
            self.srr_phase = 0.0;
            self.srr_hold = 0.0;
        }
        if mode == DigitalMode::Bitcrush {
            self.crush_env = 0.0;
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Coeffs {
    /// At the oversampled rate.
    tilt_lp: f32,
    fuzz_lp: f32,
    sag_attack: f32,
    sag_release: f32,
    fold_lp: f32,
    oct_dc: f32,
    oct_lp: f32,
    /// At the base rate.
    dc_r: f32,
    /// `400 Hz / sample_rate`, the lowest Sample-Rate Reduction ratio.
    srr_min_ratio: f32,
    crush_release: f32,
}

impl Coeffs {
    fn new(sr: f32) -> Self {
        let os = sr * OS_FACTOR;
        Self {
            tilt_lp: lowpass_coeff(250.0, os),
            fuzz_lp: lowpass_coeff(5_000.0, os),
            sag_attack: crate::util::time_coeff(4.0, os),
            sag_release: crate::util::time_coeff(160.0, os),
            fold_lp: lowpass_coeff(7_000.0, os),
            oct_dc: lowpass_coeff(20.0, os),
            oct_lp: lowpass_coeff(4_500.0, os),
            dc_r: 1.0 - TAU * 12.0 / sr,
            srr_min_ratio: (400.0 / sr).min(1.0),
            crush_release: crate::util::time_coeff(CRUSH_RELEASE_MS, sr),
        }
    }
}

/// `sqrt(1 / (k g)^2 + 1 / G^2)`: unity for small signals, `1 / G` once the
/// circuit saturates.
#[inline]
fn loudness_comp(gain: f32, (k, sat): (f32, f32)) -> f32 {
    let kg = k * gain;
    (1.0 / (kg * kg) + 1.0 / (sat * sat)).sqrt()
}

/// Per-sample control values shared by both channels.
#[derive(Debug, Clone, Copy)]
struct Controls {
    drive: f32,
    crush: f32,
    /// Analog pre-gain and output compensation of the active circuit(s).
    od_gain: f32,
    od_comp: f32,
    fuzz_gain: f32,
    fuzz_comp: f32,
    sag_gain: f32,
    sag_comp: f32,
    fold_gain: f32,
    fold_comp: f32,
    oct_gain: f32,
    oct_comp: f32,
    clip_ceiling: f32,
    clip_makeup: f32,
    crush_levels: f32,
    srr_ratio: f32,
}

#[derive(Debug, Clone)]
pub struct Dirt {
    sample_rate: f32,
    drive: Smoother,
    crush: Smoother,
    mix: Smoother,
    offset: Ramp,
    analog: AnalogMode,
    analog_prev: AnalogMode,
    analog_fade: Ramp,
    digital: DigitalMode,
    digital_prev: DigitalMode,
    digital_fade: Ramp,
    ch: [ChannelState; 2],
    r_delay: DelayLine,
    /// Per channel: the analog input delayed by `LATENCY` (the dry reference).
    dry_delay: [DelayLine; 2],
    coeffs: Coeffs,
    mode_fade_len: u32,
    offset_fade_len: u32,
    offset_max_delay: f32,
    /// Stereo Offset delay of the right channel at the last sample (samples).
    r_delay_now: f32,
    needs_snap: bool,
}

impl Default for Dirt {
    fn default() -> Self {
        Self::new()
    }
}

impl Dirt {
    pub fn new() -> Self {
        let mut d = Self {
            sample_rate: 44_100.0,
            drive: Smoother::new(0.0),
            crush: Smoother::new(0.0),
            mix: Smoother::new(1.0),
            offset: Ramp::new(0.0),
            analog: AnalogMode::Overdrive,
            analog_prev: AnalogMode::Overdrive,
            analog_fade: Ramp::new(1.0),
            digital: DigitalMode::HardClip,
            digital_prev: DigitalMode::HardClip,
            digital_fade: Ramp::new(1.0),
            ch: [ChannelState::default(); 2],
            r_delay: DelayLine::new(),
            dry_delay: [DelayLine::new(), DelayLine::new()],
            coeffs: Coeffs::new(44_100.0),
            mode_fade_len: 0,
            offset_fade_len: 0,
            offset_max_delay: 0.0,
            r_delay_now: 0.0,
            needs_snap: true,
        };
        d.initialize(44_100.0);
        d
    }

    /// Allocates the micro-timing and dry delays. Not real-time safe.
    pub fn initialize(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
        self.coeffs = Coeffs::new(sample_rate);
        for s in [&mut self.drive, &mut self.crush, &mut self.mix] {
            s.set_time(SMOOTH_MS, sample_rate);
        }
        self.mode_fade_len = ms_to_samples(MODE_FADE_MS, sample_rate).max(1);
        self.offset_fade_len = ms_to_samples(OFFSET_FADE_MS, sample_rate).max(1);
        self.offset_max_delay = OFFSET_DELAY_MS * 0.001 * sample_rate;
        self.r_delay
            .allocate(self.offset_max_delay.ceil() as usize + 4);
        for line in &mut self.dry_delay {
            line.allocate(LATENCY + 2);
        }
        self.reset();
    }

    pub fn reset(&mut self) {
        self.ch = [ChannelState::default(); 2];
        self.r_delay.clear();
        self.r_delay_now = 0.0;
        for line in &mut self.dry_delay {
            line.clear();
        }
        self.needs_snap = true;
    }

    /// Constant latency of the slot (the analog oversampler), in samples.
    pub fn latency(&self) -> usize {
        LATENCY
    }

    /// The right channel's current Stereo Offset delay (samples), applied to
    /// the whole slot output (dry and wet).
    pub fn right_delay(&self) -> f32 {
        self.r_delay_now
    }

    /// Largest possible [`Self::right_delay`] at this sample rate.
    pub fn max_right_delay(&self) -> f32 {
        self.offset_max_delay
    }

    /// Sets new targets; called once per block.
    pub fn set_params(&mut self, p: &DirtParams) {
        let offset = if p.stereo_offset { 1.0 } else { 0.0 };
        self.drive.set_target(param01(p.drive));
        self.crush.set_target(param01(p.crush));
        self.mix.set_target(param01(p.mix));

        if self.needs_snap {
            self.needs_snap = false;
            self.drive.snap_to_target();
            self.crush.snap_to_target();
            self.mix.snap_to_target();
            self.offset.snap(offset);
            self.analog = p.analog_mode;
            self.analog_prev = p.analog_mode;
            self.analog_fade.snap(1.0);
            self.digital = p.digital_mode;
            self.digital_prev = p.digital_mode;
            self.digital_fade.snap(1.0);
            return;
        }

        self.offset.set_target(offset, self.offset_fade_len);
        if p.analog_mode != self.analog {
            self.analog_prev = self.analog;
            self.analog = p.analog_mode;
            for ch in &mut self.ch {
                ch.reset_analog(p.analog_mode);
            }
            self.analog_fade.snap(0.0);
            self.analog_fade.set_target(1.0, self.mode_fade_len);
        }
        if p.digital_mode != self.digital {
            self.digital_prev = self.digital;
            self.digital = p.digital_mode;
            for ch in &mut self.ch {
                ch.reset_digital(p.digital_mode);
            }
            self.digital_fade.snap(0.0);
            self.digital_fade.set_target(1.0, self.mode_fade_len);
        }
    }

    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (ol, or) = self.process_sample(*l, *r);
            *l = ol;
            *r = or;
        }
    }

    #[inline]
    fn process_sample(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        let dry_l = sanitize(in_l, INPUT_LIMIT);
        let dry_r = sanitize(in_r, INPUT_LIMIT);
        let drive = self.drive.tick();
        let crush = self.crush.tick();
        let mix = self.mix.tick();
        let offset = self.offset.tick();
        let fades = (self.analog_fade.tick(), self.digital_fade.tick());
        self.r_delay.push(dry_r);

        let fa = (drive * FADE_IN_SCALE).min(1.0);
        let fc = (crush * FADE_IN_SCALE).min(1.0);
        let delay = offset * self.offset_max_delay * fa.max(fc);
        self.r_delay_now = delay;
        let in_r = if delay > 0.0 {
            self.r_delay.tap_linear(delay)
        } else {
            dry_r
        };

        let ctl_l = self.controls(drive, crush);
        // The right channel runs a little cooler (never hotter than the
        // knob's 100 %, which is what the oversampling is sized for).
        let ctl_r = if offset > 0.0 {
            self.controls(drive * (1.0 - 0.13 * offset), crush)
        } else {
            ctl_l
        };
        let bias = 0.06 * offset;
        let blend = Blend { mix, fa, fc, fades };

        let out_l = self.channel(0, dry_l, &ctl_l, bias, &blend);
        let out_r = self.channel(1, in_r, &ctl_r, -bias, &blend);
        (
            if out_l.is_finite() { out_l } else { 0.0 },
            if out_r.is_finite() { out_r } else { 0.0 },
        )
    }

    fn controls(&self, drive: f32, crush: f32) -> Controls {
        let clip_ceiling = db_to_gain(-30.0 * crush);
        let bits = 16.0 - 14.0 * crush;
        let mut ctl = Controls {
            drive,
            crush,
            od_gain: 0.0,
            od_comp: 0.0,
            fuzz_gain: 0.0,
            fuzz_comp: 0.0,
            sag_gain: 0.0,
            sag_comp: 0.0,
            fold_gain: 0.0,
            fold_comp: 0.0,
            oct_gain: 0.0,
            oct_comp: 0.0,
            clip_ceiling,
            clip_makeup: clip_ceiling.powf(-0.6),
            crush_levels: (2.0_f32.powf(bits - 1.0) - 1.0).max(1.0),
            srr_ratio: self.coeffs.srr_min_ratio.powf(crush),
        };
        if drive > 0.0 {
            // Only the circuits that are sounding (two during a mode fade).
            for mode in [self.analog, self.analog_prev] {
                match mode {
                    AnalogMode::Overdrive => {
                        ctl.od_gain = db_to_gain(OD_GAIN_DB * drive);
                        ctl.od_comp = loudness_comp(ctl.od_gain, OD_COMP);
                    }
                    AnalogMode::ShoegazeFuzz => {
                        ctl.fuzz_gain = db_to_gain(FUZZ_GAIN_DB * drive);
                        ctl.fuzz_comp = loudness_comp(ctl.fuzz_gain, FUZZ_COMP);
                    }
                    AnalogMode::AmpSag => {
                        ctl.sag_gain = db_to_gain(SAG_GAIN_DB * drive);
                        ctl.sag_comp = loudness_comp(ctl.sag_gain, SAG_COMP);
                    }
                    AnalogMode::Wavefold => {
                        ctl.fold_gain = db_to_gain(FOLD_GAIN_DB * drive);
                        ctl.fold_comp = loudness_comp(ctl.fold_gain, FOLD_COMP);
                    }
                    AnalogMode::OctaveFuzz => {
                        ctl.oct_gain = db_to_gain(OCT_GAIN_DB * drive);
                        ctl.oct_comp = loudness_comp(ctl.oct_gain, OCT_COMP);
                    }
                }
            }
        }
        ctl
    }

    /// One channel: `x` is the (offset-delayed) input, the result is
    /// `LATENCY` samples late.
    #[inline]
    fn channel(&mut self, idx: usize, x: f32, ctl: &Controls, bias: f32, b: &Blend) -> f32 {
        let c = self.coeffs;
        let (Some(st), Some(line)) = (self.ch.get_mut(idx), self.dry_delay.get_mut(idx)) else {
            return x;
        };
        line.push(x);
        let xd = line.tap(LATENCY);

        // The oversampler always runs (identity at drive 0) so it is warm
        // and the latency never changes.
        let (mode, prev) = (self.analog, self.analog_prev);
        let (analog_fade, digital_fade) = b.fades;
        let an = &mut st.an;
        let shaped = if ctl.drive > 0.0 {
            st.os.process(x, |u| {
                let new = analog(mode, u, ctl, bias, an, &c);
                if analog_fade < 1.0 {
                    let old = analog(prev, u, ctl, bias, an, &c);
                    old + analog_fade * (new - old)
                } else {
                    new
                }
            })
        } else {
            st.os.process(x, |u| u)
        };
        let shaped = st.dc.process(shaped, c.dc_r);
        if ctl.drive == 0.0 && ctl.crush == 0.0 {
            return xd;
        }

        let a = if ctl.drive > 0.0 {
            xd + b.fa * (shaped - xd)
        } else {
            xd
        };
        let w = if ctl.crush > 0.0 {
            let new = digital(self.digital, a, ctl, st, &c);
            let crushed = if digital_fade < 1.0 {
                let old = digital(self.digital_prev, a, ctl, st, &c);
                old + digital_fade * (new - old)
            } else {
                new
            };
            a + b.fc * (crushed - a)
        } else {
            a
        };
        xd + b.mix * (w - xd)
    }
}

/// Per-sample blend amounts shared by both channels.
struct Blend {
    mix: f32,
    /// Analog / digital fade-in from identity near zero.
    fa: f32,
    fc: f32,
    /// Mode-switch crossfades `(analog, digital)`.
    fades: (f32, f32),
}

/// One analog circuit at the oversampled rate, loudness-compensated.
#[inline]
fn analog(
    mode: AnalogMode,
    x: f32,
    ctl: &Controls,
    bias: f32,
    s: &mut AnalogState,
    c: &Coeffs,
) -> f32 {
    let drive = ctl.drive;
    match mode {
        AnalogMode::Overdrive => {
            // Mid focus: pull some lows out before the asymmetric tube curve.
            s.od_tilt = flush_denormal(x + c.tilt_lp * (s.od_tilt - x));
            let e = x - 0.5 * s.od_tilt;
            let b = 0.2 * drive + bias;
            ((ctl.od_gain * e + b).tanh() - b.tanh()) * ctl.od_comp
        }
        AnalogMode::ShoegazeFuzz => {
            let b = 0.1 + 2.0 * bias;
            // The static bias offset is subtracted, like the other circuits.
            let s1 = FRAC_2_PI * ((ctl.fuzz_gain * x + b).atan() - b.atan());
            let s2 = (2.5 * s1).tanh();
            s.fuzz_lp1 = flush_denormal(s2 + c.fuzz_lp * (s.fuzz_lp1 - s2));
            s.fuzz_lp2 = flush_denormal(s.fuzz_lp1 + c.fuzz_lp * (s.fuzz_lp2 - s.fuzz_lp1));
            s.fuzz_lp2 * ctl.fuzz_comp
        }
        AnalogMode::AmpSag => {
            // The output envelope starves the "supply": gain drops and the
            // bias shifts as the amp is pushed (feedback path, guarded).
            let supply = 1.0 / (1.0 + 6.0 * drive * s.sag_env);
            let b = bias - 0.4 * drive * s.sag_env;
            let y = ((ctl.sag_gain * supply * x + b).tanh() - b.tanh()) * supply.sqrt();
            let rect = y.abs();
            let coeff = if rect > s.sag_env {
                c.sag_attack
            } else {
                c.sag_release
            };
            let env = flush_denormal(rect + coeff * (s.sag_env - rect));
            s.sag_env = if env.is_finite() {
                env.clamp(0.0, 4.0)
            } else {
                0.0
            };
            y * ctl.sag_comp
        }
        AnalogMode::Wavefold => {
            // A sine folder: past full scale the wave folds back on itself
            // (more folds with more drive), then a gentle two-pole lowpass
            // takes the glassy top off (and keeps the folds from aliasing).
            let b = 0.12 * drive + bias;
            let y = (ctl.fold_gain * x + b).sin() - b.sin();
            s.fold_lp1 = flush_denormal(y + c.fold_lp * (s.fold_lp1 - y));
            s.fold_lp2 = flush_denormal(s.fold_lp1 + c.fold_lp * (s.fold_lp2 - s.fold_lp1));
            s.fold_lp2 * ctl.fold_comp
        }
        AnalogMode::OctaveFuzz => {
            // Rounded full-wave rectifier (exactly 0 at 0): the octave up.
            let x2 = x * x;
            let r = x2 / ((x2 + OCT_CORNER * OCT_CORNER).sqrt() + OCT_CORNER);
            // Its running mean is removed, so the fuzz sees a centred wave.
            s.oct_dc = flush_denormal(r + c.oct_dc * (s.oct_dc - r));
            let e = r - s.oct_dc + 0.2 * x;
            let b = 0.08 + bias;
            let y = (ctl.oct_gain * e + b).tanh() - b.tanh();
            s.oct_lp = flush_denormal(y + c.oct_lp * (s.oct_lp - y));
            s.oct_lp * ctl.oct_comp
        }
    }
}

#[inline]
fn digital(mode: DigitalMode, x: f32, ctl: &Controls, st: &mut ChannelState, c: &Coeffs) -> f32 {
    match mode {
        DigitalMode::HardClip => x.clamp(-ctl.clip_ceiling, ctl.clip_ceiling) * ctl.clip_makeup,
        DigitalMode::Bitcrush => {
            // Block-floating-point crush: the full scale is the power of two
            // just above the signal's peak envelope, so a quiet note keeps
            // its 2-bit staircase instead of rounding to zero. Power-of-two
            // scaling is exact, so the levels stay exact multiples.
            let x = x.clamp(-1.0, 1.0);
            let rect = x.abs();
            let env = if rect > st.crush_env {
                rect
            } else {
                flush_denormal(rect + c.crush_release * (st.crush_env - rect))
            };
            st.crush_env = env;
            let scale = pow2_ceil(env.max(CRUSH_FLOOR));
            let q = ctl.crush_levels;
            (x / scale * q).round() / q * scale
        }
        DigitalMode::SampleRateReduction => {
            st.srr_phase += ctl.srr_ratio;
            if st.srr_phase >= 1.0 {
                st.srr_phase -= 1.0;
                st.srr_hold = x;
            }
            st.srr_hold
        }
    }
}

/// Smallest power of two `>= v`, for positive normal `v` (at most 2^127).
#[inline]
fn pow2_ceil(v: f32) -> f32 {
    let bits = v.to_bits();
    let exp = (bits >> 23) & 0xff;
    let exp = exp + u32::from(bits & 0x7f_ffff != 0);
    f32::from_bits(exp.clamp(1, 254) << 23)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{Noise, SR};

    const ANALOG: [AnalogMode; 5] = AnalogMode::ALL;
    const DIGITAL: [DigitalMode; 3] = [
        DigitalMode::HardClip,
        DigitalMode::Bitcrush,
        DigitalMode::SampleRateReduction,
    ];

    fn dirt(p: DirtParams) -> Dirt {
        let mut d = Dirt::new();
        d.initialize(SR);
        d.set_params(&p);
        d
    }

    #[test]
    fn extreme_settings_stay_finite_and_bounded() {
        let nasty = [
            1.0e6_f32,
            -1.0e6,
            1.0e30,
            -1.0e30,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            0.0,
            f32::MIN_POSITIVE,
        ];
        let mut noise = Noise::new(7);
        for analog_mode in ANALOG {
            for digital_mode in DIGITAL {
                let mut d = dirt(DirtParams {
                    analog_mode,
                    drive: 1.0,
                    digital_mode,
                    crush: 1.0,
                    mix: 1.0,
                    stereo_offset: true,
                });
                let mut l: Vec<f32> = (0..4_800)
                    .map(|i| nasty[i % nasty.len()] * if i % 2 == 0 { 1.0 } else { noise.next() })
                    .collect();
                let mut r = l.clone();
                r.reverse();
                d.process_block(&mut l, &mut r);
                for v in l.iter().chain(r.iter()) {
                    assert!(v.is_finite(), "{analog_mode:?}/{digital_mode:?}");
                    assert!(v.abs() <= 8.0, "{analog_mode:?}/{digital_mode:?}: {v}");
                }
            }
        }
    }

    /// Drive and crush at 0: a bit-exact delay of `LATENCY` samples (the
    /// slot's constant oversampler latency; it was a plain identity before
    /// Phase 5).
    #[test]
    fn zero_drive_and_crush_is_a_bit_exact_delay_for_any_mix() {
        let mut noise = Noise::new(3);
        for offset in [false, true] {
            let mut d = dirt(DirtParams {
                mix: 0.37,
                stereo_offset: offset,
                ..DirtParams::NEUTRAL
            });
            let n = 2_048;
            let src_l = noise.block(n, 0.8);
            let src_r = noise.block(n, 0.8);
            let (mut l, mut r) = (src_l.clone(), src_r.clone());
            d.process_block(&mut l, &mut r);
            assert!(l[..LATENCY].iter().chain(&r[..LATENCY]).all(|v| *v == 0.0));
            assert!(l[LATENCY..] == src_l[..n - LATENCY], "left changed");
            assert!(r[LATENCY..] == src_r[..n - LATENCY], "right changed");
        }
    }

    #[test]
    fn two_bit_crush_has_at_most_four_levels() {
        let mut d = dirt(DirtParams {
            digital_mode: DigitalMode::Bitcrush,
            crush: 1.0,
            ..DirtParams::NEUTRAL
        });
        let mut noise = Noise::new(11);
        let mut l = noise.block(4_096, 1.5);
        let mut r = l.clone();
        d.process_block(&mut l, &mut r);
        let mut levels: Vec<u32> = l.iter().map(|v| v.to_bits()).collect();
        levels.sort_unstable();
        levels.dedup();
        assert!(levels.len() <= 4, "{} levels", levels.len());
    }

    #[test]
    fn amp_sag_survives_long_full_scale_dc() {
        let mut d = dirt(DirtParams {
            analog_mode: AnalogMode::AmpSag,
            drive: 1.0,
            ..DirtParams::NEUTRAL
        });
        for block in 0..(10 * SR as usize / 512) {
            let v = if block % 40 < 30 { 1.0 } else { 0.0 };
            let mut l = [v; 512];
            let mut r = [-v; 512];
            d.process_block(&mut l, &mut r);
            assert!(l
                .iter()
                .chain(r.iter())
                .all(|s| s.is_finite() && s.abs() <= 4.0));
        }
        assert!(d.ch.iter().all(|c| c.an.sag_env.is_finite()));
    }

    #[test]
    fn stereo_offset_splits_mono_input() {
        let mut d = dirt(DirtParams {
            drive: 0.6,
            stereo_offset: true,
            ..DirtParams::NEUTRAL
        });
        let mut l = crate::test_util::sine(220.0, 0.5, 4_800);
        let mut r = l.clone();
        d.process_block(&mut l, &mut r);
        let diff: f32 = l.iter().zip(&r).map(|(a, b)| (a - b).abs()).sum();
        assert!(diff > 1.0);

        let mut d = dirt(DirtParams {
            drive: 0.6,
            ..DirtParams::NEUTRAL
        });
        let mut l = crate::test_util::sine(220.0, 0.5, 4_800);
        let mut r = l.clone();
        d.process_block(&mut l, &mut r);
        assert_eq!(l, r);
    }

    #[test]
    fn mode_switch_crossfades_without_nans() {
        let mut d = dirt(DirtParams {
            drive: 0.7,
            crush: 0.5,
            ..DirtParams::NEUTRAL
        });
        let mut noise = Noise::new(5);
        for (i, (a, g)) in ANALOG
            .iter()
            .zip(DIGITAL.iter())
            .cycle()
            .take(12)
            .enumerate()
        {
            d.set_params(&DirtParams {
                analog_mode: *a,
                digital_mode: *g,
                drive: 0.7,
                crush: 0.5,
                stereo_offset: i % 2 == 0,
                ..DirtParams::NEUTRAL
            });
            let mut l = noise.block(97, 0.9);
            let mut r = noise.block(97, 0.9);
            d.process_block(&mut l, &mut r);
            assert!(l.iter().chain(r.iter()).all(|v| v.is_finite()));
        }
    }
}

#[cfg(test)]
mod fault_tests {
    use super::*;
    use crate::test_util::{peak, rms, sine, SR};

    fn dirt(p: DirtParams) -> Dirt {
        let mut d = Dirt::new();
        d.initialize(SR);
        d.set_params(&p);
        d
    }

    fn db(x: f32) -> f32 {
        20.0 * x.max(1e-12).log10()
    }

    /// Fault 2: a static bias must not reach the output as a thump.
    #[test]
    fn fuzz_has_no_static_offset_on_silence_or_switch() {
        let fuzz = DirtParams {
            analog_mode: AnalogMode::ShoegazeFuzz,
            drive: 0.5,
            ..DirtParams::NEUTRAL
        };
        for offset in [false, true] {
            let mut d = dirt(DirtParams {
                stereo_offset: offset,
                ..fuzz
            });
            let (mut l, mut r) = (vec![0.0; 9_600], vec![0.0; 9_600]);
            d.process_block(&mut l, &mut r);
            let p = db(peak(&l).max(peak(&r)));
            assert!(p < -90.0, "load thump {p:.1} dBFS");

            let mut d = dirt(DirtParams {
                analog_mode: AnalogMode::Overdrive,
                stereo_offset: offset,
                ..fuzz
            });
            let (mut l, mut r) = (vec![0.0; 960], vec![0.0; 960]);
            d.process_block(&mut l, &mut r);
            d.set_params(&DirtParams {
                stereo_offset: offset,
                ..fuzz
            });
            let (mut l, mut r) = (vec![0.0; 9_600], vec![0.0; 9_600]);
            d.process_block(&mut l, &mut r);
            let p = db(peak(&l).max(peak(&r)));
            assert!(p < -90.0, "switch thump {p:.1} dBFS");
        }
    }

    /// Fault 7: Stereo Offset at partial Mix must not comb the right channel
    /// (old: delayed wet + undelayed dry notched 1.43 kHz by about 30 dB).
    #[test]
    fn stereo_offset_partial_mix_has_no_comb() {
        let gain_at = |freq: f32| {
            let mut d = dirt(DirtParams {
                digital_mode: DigitalMode::HardClip,
                crush: 0.05,
                mix: 0.5,
                stereo_offset: true,
                ..DirtParams::NEUTRAL
            });
            let src = sine(freq, 0.01, 19_200);
            let (mut l, mut r) = (src.clone(), src.clone());
            d.process_block(&mut l, &mut r);
            db(rms(&r[9_600..]) / rms(&src[9_600..]))
        };
        let flat = gain_at(200.0);
        for f in [1_000.0, 1_428.0, 2_000.0, 4_285.0] {
            let g = gain_at(f);
            assert!((g - flat).abs() < 0.5, "{f} Hz: {g:.1} dB vs {flat:.1} dB");
        }
    }

    const ANALOG: [AnalogMode; 5] = AnalogMode::ALL;

    fn analog_at(mode: AnalogMode, drive: f32) -> DirtParams {
        DirtParams {
            analog_mode: mode,
            drive,
            ..DirtParams::NEUTRAL
        }
    }

    /// Fault 11: a 1245 Hz -12 dBFS sine at full drive leaves at most -50 dB
    /// of inharmonic (aliased) power. Old: Fuzz -25, Overdrive -28 dB.
    #[test]
    fn analog_circuits_alias_below_minus_50_db() {
        let sine = sine(1_245.0, 0.2512, (1.25 * SR) as usize);
        for mode in ANALOG {
            for stereo_offset in [false, true] {
                let mut d = dirt(DirtParams {
                    stereo_offset,
                    ..analog_at(mode, 1.0)
                });
                let (mut l, mut r) = (sine.clone(), sine.clone());
                d.process_block(&mut l, &mut r);
                for out in [l, r] {
                    let db = measure::inharmonic_db(&out, 1_245);
                    eprintln!("{mode:?} offset {stereo_offset}: {db:.1} dB");
                    assert!(db <= -50.0, "{mode:?} offset {stereo_offset}: {db:.1} dB");
                }
            }
        }
    }

    /// Fault 10: for a -18 dBFS chord the three circuits at drive 10..100 %
    /// stay within 3 dB RMS of each other. Old spread: 15.6 dB.
    #[test]
    fn analog_circuits_are_loudness_matched() {
        let src = measure::chord(SR as usize / 2);
        let rin = rms(&src[12_000..]);
        let mut levels = Vec::new();
        for mode in ANALOG {
            for k in 1..=10 {
                let out = measure::run(analog_at(mode, k as f32 / 10.0), &src);
                levels.push(db(rms(&out[12_000..]) / rin));
            }
        }
        let (lo, hi) = levels
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!(hi - lo <= 3.0, "{lo:.1}..{hi:.1} dB: {levels:?}");
        assert!(lo > -2.0 && hi < 2.0, "{lo:.1}..{hi:.1} dB");
    }

    /// Fault 5: the Fuzz knob works across its range. Old: +12 dB from 0 to
    /// 5 %, and the distortion was within 4.4 dB of maximum by 25 %.
    #[test]
    fn fuzz_drive_spreads_across_the_knob() {
        let src = measure::chord(SR as usize / 2);
        let level =
            |d: f32| rms(&measure::run(analog_at(AnalogMode::ShoegazeFuzz, d), &src)[12_000..]);
        let jump = db(level(0.05) / rms(&src[12_000..]));
        assert!(jump.abs() < 1.0, "0 -> 5 %: {jump:.1} dB");

        // 240 Hz sine at -18 dBFS RMS.
        let sine = sine(240.0, 0.177, (1.25 * SR) as usize);
        let thd: Vec<f32> = [0.05, 0.25, 0.5, 0.75, 1.0]
            .iter()
            .map(|d| {
                measure::thd_db(
                    &measure::run(analog_at(AnalogMode::ShoegazeFuzz, *d), &sine),
                    240,
                )
            })
            .collect();
        eprintln!("fuzz THD at 5/25/50/75/100 %: {thd:?}");
        assert!(thd.windows(2).all(|w| w[1] > w[0]), "{thd:?}");
        assert!(thd[1] < thd[4] - 10.0, "saturated by 25 %: {thd:?}");
    }

    /// Harmonic profile (dB of each of the first 8 harmonics over their sum)
    /// of a 240 Hz sine at -18 dBFS RMS.
    fn profile(mode: AnalogMode, drive: f32) -> Vec<f32> {
        let src = sine(240.0, 0.177, (1.25 * SR) as usize);
        let h = measure::harmonics(&measure::run(analog_at(mode, drive), &src), 240);
        let sum: f64 = h.iter().take(8).sum();
        h.iter()
            .take(8)
            .map(|p| (10.0 * (p / sum).max(1e-9).log10()) as f32)
            .collect()
    }

    /// The appended circuits each have their own character: Octave Fuzz puts
    /// the octave above the note, Wavefold moves the energy up into higher
    /// odd harmonics as it folds, and every pair of circuits differs.
    #[test]
    fn every_circuit_has_its_own_character() {
        let oct = profile(AnalogMode::OctaveFuzz, 0.5);
        assert!(oct[1] > oct[0] + 3.0, "octave fuzz: {oct:?}");
        let fold = profile(AnalogMode::Wavefold, 1.0);
        let upper: f32 = fold.iter().skip(2).map(|v| 10.0_f32.powf(v / 10.0)).sum();
        assert!(
            upper > 10.0_f32.powf(fold[0] / 10.0),
            "wavefold at 100 %: {fold:?}"
        );
        for drive in [0.5, 1.0] {
            let all: Vec<Vec<f32>> = ANALOG.iter().map(|m| profile(*m, drive)).collect();
            for (i, a) in all.iter().enumerate() {
                for (j, b) in all.iter().enumerate().skip(i + 1) {
                    let d =
                        (a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f32>() / 8.0).sqrt();
                    eprintln!(
                        "drive {drive}: {:?} vs {:?}: {d:.1} dB",
                        ANALOG[i], ANALOG[j]
                    );
                    assert!(
                        d > 3.0,
                        "{:?} vs {:?} at {drive}: {d:.1} dB",
                        ANALOG[i],
                        ANALOG[j]
                    );
                }
            }
        }
    }

    /// Fault 3: 2-bit crush of a quiet note stays audible and stays crushed.
    #[test]
    fn full_bitcrush_keeps_quiet_signals_audible() {
        for amp in [0.4, 0.05, 0.005] {
            let mut d = dirt(DirtParams {
                digital_mode: DigitalMode::Bitcrush,
                crush: 1.0,
                ..DirtParams::NEUTRAL
            });
            let src = sine(220.0, amp, 9_600);
            let (mut l, mut r) = (src.clone(), src.clone());
            d.process_block(&mut l, &mut r);
            let ratio = db(rms(&l[4_800..]) / rms(&src[4_800..]));
            assert!(ratio.abs() < 6.0, "amp {amp}: {ratio:.1} dB");
            // Brutal: the output takes very few distinct values.
            let mut levels: Vec<u32> = l[4_800..].iter().map(|v| v.to_bits()).collect();
            levels.sort_unstable();
            levels.dedup();
            assert!(levels.len() <= 5, "amp {amp}: {} levels", levels.len());
        }
        // Exact silence in, exact silence out.
        let mut d = dirt(DirtParams {
            digital_mode: DigitalMode::Bitcrush,
            crush: 1.0,
            ..DirtParams::NEUTRAL
        });
        let (mut l, mut r) = (vec![0.0; 4_800], vec![0.0; 4_800]);
        d.process_block(&mut l, &mut r);
        assert!(l.iter().chain(&r).all(|v| *v == 0.0));
    }
}

#[cfg(test)]
pub(crate) mod measure {
    use super::*;
    use crate::test_util::SR;

    /// Inharmonic share of the power (dB) of `y` over its last `SR` samples
    /// for fundamental `f0` (an integer number of cycles per second, so every
    /// harmonic sits exactly on a DFT bin of the 1 s window).
    pub fn inharmonic_db(y: &[f32], f0: usize) -> f32 {
        let (total, harm) = harmonic_powers(y, f0);
        let harm: f64 = harm.iter().sum();
        (10.0 * ((total - harm).max(1e-30) / total).log10()) as f32
    }

    /// Power of each harmonic below Nyquist (last `SR` samples).
    pub fn harmonics(y: &[f32], f0: usize) -> Vec<f64> {
        harmonic_powers(y, f0).1
    }

    /// Total harmonic distortion (dB, harmonics 2+ over the fundamental).
    pub fn thd_db(y: &[f32], f0: usize) -> f32 {
        let (_, harm) = harmonic_powers(y, f0);
        let rest: f64 = harm.iter().skip(1).sum();
        (10.0 * (rest.max(1e-30) / harm[0]).log10()) as f32
    }

    /// `(total power without DC, power of each harmonic below Nyquist)`
    /// over the last `SR` samples.
    fn harmonic_powers(y: &[f32], f0: usize) -> (f64, Vec<f64>) {
        let n = SR as usize;
        let seg = &y[y.len() - n..];
        let mean = seg.iter().map(|v| *v as f64).sum::<f64>() / n as f64;
        let total = seg.iter().map(|v| (*v as f64 - mean).powi(2)).sum::<f64>() / n as f64;
        let mut harm = Vec::new();
        let mut k = f0;
        while k < n / 2 {
            let w = std::f64::consts::TAU * k as f64 / n as f64;
            let (mut re, mut im) = (0.0, 0.0);
            for (i, v) in seg.iter().enumerate() {
                let x = *v as f64 - mean;
                re += x * (w * i as f64).cos();
                im -= x * (w * i as f64).sin();
            }
            harm.push(2.0 * (re * re + im * im) / (n as f64 * n as f64));
            k += f0;
        }
        (total, harm)
    }

    /// Three saws (A3 C#4 E4) at -18 dBFS RMS.
    pub fn chord(n: usize) -> Vec<f32> {
        let raw: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / SR;
                [220.0_f32, 277.18, 329.63]
                    .iter()
                    .map(|f| 2.0 * (t * f).fract() - 1.0)
                    .sum()
            })
            .collect();
        let g = 0.125 / crate::test_util::rms(&raw);
        raw.iter().map(|v| v * g).collect()
    }

    pub fn run(p: DirtParams, src: &[f32]) -> Vec<f32> {
        let mut d = Dirt::new();
        d.initialize(SR);
        d.set_params(&p);
        let (mut l, mut r) = (src.to_vec(), src.to_vec());
        for (cl, cr) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
            d.process_block(cl, cr);
        }
        l
    }
}
