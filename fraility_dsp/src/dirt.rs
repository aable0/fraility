//! Dirt 1 / Dirt 2: one shared stereo distortion slot with simultaneous
//! Analog Drive and Digital Crush engines, dry/wet and Stereo Offset.
//!
//! Signal per channel: `input -> analog (if drive > 0) -> digital (if crush > 0)
//! -> dry + mix * (wet - dry)`. With drive and crush both at exactly 0 the
//! slot is bit-transparent.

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

#[derive(Debug, Clone, Copy, Default)]
struct OverdriveState {
    tilt: f32,
    dc: DcBlocker,
}

#[derive(Debug, Clone, Copy, Default)]
struct FuzzState {
    lp1: f32,
    lp2: f32,
    dc: DcBlocker,
}

#[derive(Debug, Clone, Copy, Default)]
struct SagState {
    env: f32,
    dc: DcBlocker,
}

#[derive(Debug, Clone, Copy, Default)]
struct ChannelState {
    od: OverdriveState,
    fuzz: FuzzState,
    sag: SagState,
    srr_phase: f32,
    srr_hold: f32,
    /// Bitcrush peak envelope: the quantizer works relative to it.
    crush_env: f32,
}

impl ChannelState {
    fn reset_analog(&mut self, mode: AnalogMode) {
        match mode {
            AnalogMode::Overdrive => self.od = OverdriveState::default(),
            AnalogMode::ShoegazeFuzz => self.fuzz = FuzzState::default(),
            AnalogMode::AmpSag => self.sag = SagState::default(),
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
    tilt_lp: f32,
    fuzz_lp: f32,
    dc_r: f32,
    sag_attack: f32,
    sag_release: f32,
    /// `400 Hz / sample_rate`, the lowest Sample-Rate Reduction ratio.
    srr_min_ratio: f32,
    crush_release: f32,
}

impl Coeffs {
    fn new(sr: f32) -> Self {
        Self {
            tilt_lp: lowpass_coeff(250.0, sr),
            fuzz_lp: lowpass_coeff(5_000.0, sr),
            dc_r: 1.0 - TAU * 12.0 / sr,
            sag_attack: crate::util::time_coeff(4.0, sr),
            sag_release: crate::util::time_coeff(160.0, sr),
            srr_min_ratio: (400.0 / sr).min(1.0),
            crush_release: crate::util::time_coeff(CRUSH_RELEASE_MS, sr),
        }
    }
}

/// Per-sample control values shared by both channels.
#[derive(Debug, Clone, Copy)]
struct Controls {
    drive: f32,
    crush: f32,
    /// Analog pre-gains per mode, computed once per sample.
    od_gain: f32,
    fuzz_gain: f32,
    sag_gain: f32,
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
    coeffs: Coeffs,
    mode_fade_len: u32,
    offset_fade_len: u32,
    offset_max_delay: f32,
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
            coeffs: Coeffs::new(44_100.0),
            mode_fade_len: 0,
            offset_fade_len: 0,
            offset_max_delay: 0.0,
            needs_snap: true,
        };
        d.initialize(44_100.0);
        d
    }

    /// Allocates the micro-timing delay. Not real-time safe.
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
        self.reset();
    }

    pub fn reset(&mut self) {
        self.ch = [ChannelState::default(); 2];
        self.r_delay.clear();
        self.needs_snap = true;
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
        let analog_fade = self.analog_fade.tick();
        let digital_fade = self.digital_fade.tick();
        self.r_delay.push(dry_r);

        if drive == 0.0 && crush == 0.0 {
            return (dry_l, dry_r);
        }

        let fa = (drive * FADE_IN_SCALE).min(1.0);
        let fc = (crush * FADE_IN_SCALE).min(1.0);
        let delay = offset * self.offset_max_delay * fa.max(fc);
        let wet_in_r = if delay > 0.0 {
            self.r_delay.tap_linear(delay)
        } else {
            dry_r
        };

        let ctl_l = self.controls(drive, crush);
        let ctl_r = if offset > 0.0 {
            self.controls((drive * (1.0 + 0.15 * offset)).min(1.15), crush)
        } else {
            ctl_l
        };
        let bias = 0.06 * offset;

        let wet_l = self.channel(0, dry_l, &ctl_l, bias, fa, fc, analog_fade, digital_fade);
        let wet_r = self.channel(
            1,
            wet_in_r,
            &ctl_r,
            -bias,
            fa,
            fc,
            analog_fade,
            digital_fade,
        );

        let out_l = dry_l + mix * (wet_l - dry_l);
        let out_r = dry_r + mix * (wet_r - dry_r);
        (
            if out_l.is_finite() { out_l } else { 0.0 },
            if out_r.is_finite() { out_r } else { 0.0 },
        )
    }

    fn controls(&self, drive: f32, crush: f32) -> Controls {
        let clip_ceiling = db_to_gain(-30.0 * crush);
        let bits = 16.0 - 14.0 * crush;
        Controls {
            drive,
            crush,
            od_gain: db_to_gain(36.0 * drive),
            fuzz_gain: db_to_gain(12.0 + 42.0 * drive),
            sag_gain: db_to_gain(30.0 * drive),
            clip_ceiling,
            clip_makeup: clip_ceiling.powf(-0.6),
            crush_levels: (2.0_f32.powf(bits - 1.0) - 1.0).max(1.0),
            srr_ratio: self.coeffs.srr_min_ratio.powf(crush),
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn channel(
        &mut self,
        idx: usize,
        x: f32,
        ctl: &Controls,
        bias: f32,
        fa: f32,
        fc: f32,
        analog_fade: f32,
        digital_fade: f32,
    ) -> f32 {
        let c = self.coeffs;
        let Some(st) = self.ch.get_mut(idx) else {
            return x;
        };

        let a = if ctl.drive > 0.0 {
            let new = analog(self.analog, x, ctl, bias, st, &c);
            let shaped = if analog_fade < 1.0 {
                let old = analog(self.analog_prev, x, ctl, bias, st, &c);
                old + analog_fade * (new - old)
            } else {
                new
            };
            x + fa * (shaped - x)
        } else {
            x
        };

        if ctl.crush > 0.0 {
            let new = digital(self.digital, a, ctl, st, &c);
            let crushed = if digital_fade < 1.0 {
                let old = digital(self.digital_prev, a, ctl, st, &c);
                old + digital_fade * (new - old)
            } else {
                new
            };
            a + fc * (crushed - a)
        } else {
            a
        }
    }
}

#[inline]
fn analog(
    mode: AnalogMode,
    x: f32,
    ctl: &Controls,
    bias: f32,
    st: &mut ChannelState,
    c: &Coeffs,
) -> f32 {
    let drive = ctl.drive;
    match mode {
        AnalogMode::Overdrive => {
            // Mid focus: pull some lows out before the asymmetric tube curve.
            let s = &mut st.od;
            s.tilt = flush_denormal(x + c.tilt_lp * (s.tilt - x));
            let e = x - 0.5 * s.tilt;
            let b = 0.2 * drive + bias;
            let y = (ctl.od_gain * e + b).tanh() - b.tanh();
            s.dc.process(y, c.dc_r) * (1.0 - 0.3 * drive)
        }
        AnalogMode::ShoegazeFuzz => {
            let s = &mut st.fuzz;
            let b = 0.1 + 2.0 * bias;
            // The static bias offset is subtracted, like the other circuits.
            let s1 = FRAC_2_PI * ((ctl.fuzz_gain * x + b).atan() - b.atan());
            let s2 = (2.5 * s1).tanh();
            s.lp1 = flush_denormal(s2 + c.fuzz_lp * (s.lp1 - s2));
            s.lp2 = flush_denormal(s.lp1 + c.fuzz_lp * (s.lp2 - s.lp1));
            s.dc.process(s.lp2, c.dc_r) * 0.9
        }
        AnalogMode::AmpSag => {
            // The output envelope starves the "supply": gain drops and the
            // bias shifts as the amp is pushed (feedback path, guarded).
            let s = &mut st.sag;
            let supply = 1.0 / (1.0 + 6.0 * drive * s.env);
            let b = bias - 0.4 * drive * s.env;
            let y = ((ctl.sag_gain * supply * x + b).tanh() - b.tanh()) * supply.sqrt();
            let rect = y.abs();
            let coeff = if rect > s.env {
                c.sag_attack
            } else {
                c.sag_release
            };
            let env = flush_denormal(rect + coeff * (s.env - rect));
            s.env = if env.is_finite() {
                env.clamp(0.0, 4.0)
            } else {
                0.0
            };
            s.dc.process(y, c.dc_r)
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

    const ANALOG: [AnalogMode; 3] = [
        AnalogMode::Overdrive,
        AnalogMode::ShoegazeFuzz,
        AnalogMode::AmpSag,
    ];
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

    #[test]
    fn zero_drive_and_crush_is_bit_transparent_for_any_mix() {
        let mut noise = Noise::new(3);
        for offset in [false, true] {
            let mut d = dirt(DirtParams {
                mix: 0.37,
                stereo_offset: offset,
                ..DirtParams::NEUTRAL
            });
            let src_l = noise.block(2_048, 0.8);
            let src_r = noise.block(2_048, 0.8);
            let (mut l, mut r) = (src_l.clone(), src_r.clone());
            d.process_block(&mut l, &mut r);
            assert_eq!(l, src_l);
            assert_eq!(r, src_r);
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
        assert!(d.ch.iter().all(|c| c.sag.env.is_finite()));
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
