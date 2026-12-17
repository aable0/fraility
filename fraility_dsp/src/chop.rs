//! Chop Sequencer: host-synced 16-step gate/glitch engine.
//!
//! The clock runs in the sample domain: the host song position is turned into
//! an integer sample index once per block, and each sample's step is
//! `floor((sample + 0.5) / samples_per_step) mod 16`, so step k starts on
//! sample `round(k * samples_per_step)`. Step boundaries land on exact
//! samples and the output does not depend on how the host splits blocks.
//! With the transport stopped the same counter free-runs at the host tempo.
//!
//! Each step drives three gains (wall, drop tap, stutter) that move with a
//! linear ramp of `smooth * 6 ms`. At `smooth = 0` the ramp has zero length:
//! the cuts are intentional hard, mid-waveform clicks.

use crate::params::{ChopParams, StepMode, Transport, STEPS};
use crate::util::{param01, Ramp};

const FALLBACK_BPM: f64 = 120.0;
const MIN_BPM: f64 = 20.0;
const MAX_BPM: f64 = 999.0;
/// Stutter ring length. A 1/8 step at 20 BPM is 1.5 s.
const STUTTER_SECONDS: f32 = 2.0;
/// Edge fade at Click / Smooth = 100 %.
const EDGE_MAX_MS: f32 = 6.0;
/// Stutter loop seam fade at Click / Smooth = 100 %.
const SEAM_MAX_MS: f32 = 3.0;
/// A stutter slice is this fraction of one step.
const SLICE_DIVISOR: f64 = 4.0;
const MIN_SLICE: usize = 16;

const WALL: usize = 0;
const DROP: usize = 1;
const STUTTER: usize = 2;

#[derive(Debug, Clone)]
pub struct ChopSequencer {
    sample_rate: f64,
    counter: i64,
    /// The wall reaches the sequencer this many samples after the host
    /// position (upstream oversampler latency): the clock runs that late.
    offset: i64,
    tempo: f64,
    params: ChopParams,
    ring: [Vec<f32>; 2],
    write_count: u64,
    cur_step: i64,
    cur_mode: StepMode,
    started: bool,
    gains: [Ramp; 3],
    edge_len: u32,
    slice_start: u64,
    slice_len: usize,
    slice_pos: usize,
    seam_len: usize,
}

impl Default for ChopSequencer {
    fn default() -> Self {
        Self::new()
    }
}

impl ChopSequencer {
    pub fn new() -> Self {
        let mut c = Self {
            sample_rate: 44_100.0,
            counter: 0,
            offset: 0,
            tempo: FALLBACK_BPM,
            params: ChopParams::NEUTRAL,
            ring: Default::default(),
            write_count: 0,
            cur_step: 0,
            cur_mode: StepMode::FullWall,
            started: false,
            gains: [Ramp::new(1.0), Ramp::new(0.0), Ramp::new(0.0)],
            edge_len: 0,
            slice_start: 0,
            slice_len: MIN_SLICE,
            slice_pos: 0,
            seam_len: 0,
        };
        c.initialize(44_100.0);
        c
    }

    /// Allocates the stutter ring. Not real-time safe.
    pub fn initialize(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate as f64;
        let cap = (STUTTER_SECONDS * sample_rate).ceil() as usize + 1;
        for ch in &mut self.ring {
            *ch = vec![0.0; cap.max(4 * MIN_SLICE)];
        }
        self.reset();
    }

    pub fn reset(&mut self) {
        for ch in &mut self.ring {
            ch.fill(0.0);
        }
        self.write_count = 0;
        self.counter = 0;
        self.started = false;
        self.cur_step = 0;
        self.cur_mode = StepMode::FullWall;
        self.gains = [Ramp::new(1.0), Ramp::new(0.0), Ramp::new(0.0)];
        self.slice_start = 0;
        self.slice_len = MIN_SLICE;
        self.slice_pos = 0;
        self.seam_len = 0;
    }

    pub fn set_params(&mut self, p: &ChopParams) {
        self.params = *p;
        let smooth = param01(p.smooth);
        self.params.smooth = smooth;
        self.edge_len = (smooth * EDGE_MAX_MS * 0.001 * self.sample_rate as f32).round() as u32;
    }

    /// Re-locks the clock to the host. Call once per host block, before
    /// processing it.
    pub fn sync(&mut self, transport: &Transport) {
        if let Some(bpm) = transport.tempo_bpm {
            if bpm.is_finite() && bpm > 0.0 {
                self.tempo = bpm.clamp(MIN_BPM, MAX_BPM);
            }
        }
        if transport.playing {
            if let Some(pos) = transport.pos_beats {
                let s = (pos * 60.0 * self.sample_rate / self.tempo).round();
                if s.is_finite() && s.abs() < 1.0e15 {
                    self.counter = s as i64 - self.offset;
                }
            }
        }
    }

    /// Sets how many samples the incoming wall lags the host song position.
    pub fn set_latency_offset(&mut self, samples: usize) {
        self.offset = samples.min(1 << 20) as i64;
    }

    pub fn samples_per_step(&self) -> f64 {
        60.0 * self.sample_rate / (self.tempo * self.params.rate.steps_per_beat())
    }

    /// Step (0..16) and mode currently playing.
    pub fn current(&self) -> (u8, StepMode) {
        (self.cur_step.rem_euclid(STEPS as i64) as u8, self.cur_mode)
    }

    fn enter(&mut self, mode: StepMode, new_step: bool, samples_per_step: f64) {
        let targets = match mode {
            StepMode::FullWall | StepMode::Swell => [1.0, 0.0, 0.0],
            StepMode::DeadSilence => [0.0, 0.0, 0.0],
            StepMode::Stutter | StepMode::Reverse | StepMode::TapeStop | StepMode::Smear => {
                [0.0, 0.0, 1.0]
            }
            StepMode::Drop => [0.0, 1.0, 0.0],
        };
        let len = if self.started { self.edge_len } else { 0 };
        for (g, t) in self.gains.iter_mut().zip(targets) {
            g.set_target(t, len);
        }
        if mode.uses_ring() && (new_step || !self.cur_mode.uses_ring()) {
            let cap = self.ring[0].len();
            let slice = (samples_per_step / SLICE_DIVISOR).round();
            let slice = if slice.is_finite() {
                slice as usize
            } else {
                MIN_SLICE
            };
            self.slice_len = slice.clamp(MIN_SLICE, cap / 2);
            self.slice_start = self.write_count.saturating_sub(self.slice_len as u64);
            self.slice_pos = 0;
            let seam = self.params.smooth * SEAM_MAX_MS * 0.001 * self.sample_rate as f32;
            self.seam_len = (seam.round() as usize).min(self.slice_len / 4);
        }
        self.started = true;
    }

    #[inline]
    fn stutter_sample(&mut self) -> (f32, f32) {
        let cap = self.ring[0].len() as u64;
        if cap == 0 || self.slice_len == 0 {
            return (0.0, 0.0);
        }
        let idx = ((self.slice_start + self.slice_pos as u64) % cap) as usize;
        let mut l = self.ring[0].get(idx).copied().unwrap_or(0.0);
        let mut r = self.ring[1].get(idx).copied().unwrap_or(0.0);
        if self.seam_len > 0 {
            let edge = (self.slice_pos + 1).min(self.slice_len - self.slice_pos);
            let w = (edge as f32 / self.seam_len as f32).min(1.0);
            l *= w;
            r *= w;
        }
        self.slice_pos += 1;
        if self.slice_pos >= self.slice_len {
            self.slice_pos = 0;
        }
        (l, r)
    }

    /// Processes the wall signal in place. `drop_l`/`drop_r` must be at least
    /// as long as the block; missing samples are treated as silence.
    pub fn process_block(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        drop_l: &[f32],
        drop_r: &[f32],
    ) {
        let sps = self.samples_per_step();
        let cap = self.ring[0].len();
        for (i, (l, r)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
            // Sample n belongs to the step whose start is nearest at or
            // before n + 0.5: the boundary sample is `round(k * sps)`, the
            // same sample a locate onto beat position k rounds to.
            let abs_step = ((self.counter as f64 + 0.5) / sps).floor() as i64;
            let mode = self
                .params
                .mode_at(abs_step.rem_euclid(STEPS as i64) as usize);
            if !self.started || abs_step != self.cur_step || mode != self.cur_mode {
                let new_step = abs_step != self.cur_step;
                self.enter(mode, new_step, sps);
                self.cur_step = abs_step;
                self.cur_mode = mode;
            }

            let (wall_l, wall_r) = (*l, *r);
            if cap > 0 {
                let w = (self.write_count % cap as u64) as usize;
                if let Some(s) = self.ring[0].get_mut(w) {
                    *s = wall_l;
                }
                if let Some(s) = self.ring[1].get_mut(w) {
                    *s = wall_r;
                }
            }
            self.write_count += 1;

            let gw = self.gains[WALL].tick();
            let gd = self.gains[DROP].tick();
            let gs = self.gains[STUTTER].tick();
            let (sl, sr) = if gs > 0.0 {
                self.stutter_sample()
            } else {
                (0.0, 0.0)
            };
            let dl = drop_l.get(i).copied().unwrap_or(0.0);
            let dr = drop_r.get(i).copied().unwrap_or(0.0);
            *l = wall_l * gw + dl * gd + sl * gs;
            *r = wall_r * gw + dr * gd + sr * gs;
            self.counter += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{ChopRate, PatternSlot, STEPS};
    use crate::test_util::{Noise, SR};

    fn chop(pattern: [StepMode; STEPS], smooth: f32) -> ChopSequencer {
        let pattern = pattern.map(crate::params::Step::of);
        let mut c = ChopSequencer::new();
        c.initialize(SR);
        let mut p = ChopParams {
            smooth,
            ..ChopParams::NEUTRAL
        };
        p.patterns[0] = pattern;
        c.set_params(&p);
        c
    }

    fn alternating(a: StepMode, b: StepMode) -> [StepMode; STEPS] {
        std::array::from_fn(|i| if i % 2 == 0 { a } else { b })
    }

    /// Runs `n` samples in 512-sample host blocks with a playing transport.
    fn run(c: &mut ChopSequencer, wall: &[f32], drop: &[f32], bpm: f64) -> Vec<f32> {
        let mut out = wall.to_vec();
        let mut out_r = wall.to_vec();
        let mut pos = 0usize;
        for (cl, cr) in out.chunks_mut(512).zip(out_r.chunks_mut(512)) {
            let beats = pos as f64 * bpm / 60.0 / SR as f64;
            c.sync(&Transport::playing_at(bpm, beats));
            let n = cl.len();
            c.process_block(cl, cr, &drop[pos..pos + n], &drop[pos..pos + n]);
            pos += n;
        }
        assert_eq!(out, out_r);
        out
    }

    /// Fault 8: a locate onto a step boundary with fractional samples per
    /// step must start on that step, matching the free-running clock.
    #[test]
    fn locate_onto_fractional_boundary_plays_the_new_step() {
        let bpm = 127.0;
        let pattern = alternating(StepMode::FullWall, StepMode::DeadSilence);
        let mut late = Vec::new();
        for k in 1..64_i64 {
            let mut c = chop(pattern, 0.0);
            let beats = k as f64 / 4.0;
            c.sync(&Transport::playing_at(bpm, beats));
            let (mut l, mut r) = ([1.0_f32; 4], [1.0_f32; 4]);
            c.process_block(&mut l, &mut r, &[0.0; 4], &[0.0; 4]);
            let want = if k % 2 == 0 { 1.0 } else { 0.0 };
            if l[0] != want || c.current().0 != (k % 16) as u8 {
                late.push(k);
            }
        }
        assert!(late.is_empty(), "steps that started late: {late:?}");

        // The located boundary sample is the same one the free-running clock uses.
        let mut c = chop(pattern, 0.0);
        let n = 60_000;
        let out = run(&mut c, &vec![1.0; n], &vec![0.0; n], bpm);
        let sps = c.samples_per_step();
        for k in 1..10_i64 {
            let b = (k as f64 * sps).round() as usize;
            assert_ne!(out[b - 1], out[b], "boundary {k} not at sample {b}");
        }
    }

    #[test]
    fn step_boundaries_land_on_exact_samples() {
        let mut c = chop(alternating(StepMode::FullWall, StepMode::DeadSilence), 0.0);
        assert_eq!(c.samples_per_step(), 6_000.0);
        let wall = vec![1.0; 24_000];
        let drop = vec![0.5; 24_000];
        let out = run(&mut c, &wall, &drop, 120.0);
        assert_eq!(c.samples_per_step(), 6_000.0);
        assert_eq!(out[5_999], 1.0);
        assert_eq!(out[6_000], 0.0); // hard cut on the first sample
        assert_eq!(out[11_999], 0.0);
        assert_eq!(out[12_000], 1.0);
    }

    #[test]
    fn dead_silence_is_exact_zero_mid_step() {
        let mut c = chop(alternating(StepMode::FullWall, StepMode::DeadSilence), 1.0);
        let mut noise = Noise::new(3);
        let wall = noise.block(24_000, 1.0);
        let drop = noise.block(24_000, 1.0);
        let out = run(&mut c, &wall, &drop, 120.0);
        assert!(out[6_500..11_999].iter().all(|v| *v == 0.0));
        assert_eq!(&out[500..5_999], &wall[500..5_999]); // Full Wall is exact
    }

    #[test]
    fn drop_exposes_the_drop_tap() {
        let mut c = chop(alternating(StepMode::FullWall, StepMode::Drop), 0.5);
        let mut noise = Noise::new(4);
        let wall = noise.block(24_000, 1.0);
        let drop = noise.block(24_000, 1.0);
        let out = run(&mut c, &wall, &drop, 120.0);
        assert_eq!(&out[6_500..11_999], &drop[6_500..11_999]);
        assert_eq!(&out[12_500..17_999], &wall[12_500..17_999]);
    }

    #[test]
    fn stutter_loops_the_captured_slice() {
        let mut c = chop([StepMode::Stutter; STEPS], 0.0);
        let mut noise = Noise::new(5);
        let wall = noise.block(24_000, 1.0);
        let drop = vec![0.0; 24_000];
        let out = run(&mut c, &wall, &drop, 120.0);
        let slice = 1_500;
        // Step 1 (samples 6000..12000) loops the 1500 samples before it.
        assert_eq!(&out[6_000..7_500], &wall[4_500..6_000]);
        for n in 6_000..12_000 - slice {
            assert_eq!(out[n], out[n + slice], "not periodic at {n}");
        }
    }

    #[test]
    fn smooth_stutter_stays_periodic_and_bounded() {
        let mut c = chop([StepMode::Stutter; STEPS], 1.0);
        let mut noise = Noise::new(6);
        let wall = noise.block(24_000, 1.0);
        let out = run(&mut c, &wall, &vec![0.0; 24_000], 120.0);
        for n in 6_500..12_000 - 1_500 {
            assert_eq!(out[n], out[n + 1_500]);
        }
        assert!(out.iter().all(|v| v.abs() <= 1.0));
    }

    #[test]
    fn pattern_slot_switch_changes_modes() {
        let mut c = ChopSequencer::new();
        c.initialize(SR);
        let mut p = ChopParams {
            smooth: 0.0,
            ..ChopParams::NEUTRAL
        };
        p.patterns[1] = [crate::params::Step::of(StepMode::DeadSilence); STEPS];
        c.set_params(&p);
        let mut l = vec![1.0; 1_000];
        let mut r = vec![1.0; 1_000];
        let z = vec![0.0; 1_000];
        c.sync(&Transport::playing_at(120.0, 0.0));
        c.process_block(&mut l, &mut r, &z, &z);
        assert!(l.iter().all(|v| *v == 1.0));
        p.slot = PatternSlot::B;
        c.set_params(&p);
        let mut l = vec![1.0; 1_000];
        let mut r = vec![1.0; 1_000];
        c.process_block(&mut l, &mut r, &z, &z);
        assert!(l.iter().all(|v| *v == 0.0));
        assert_eq!(c.current().1, StepMode::DeadSilence);
    }

    #[test]
    fn stopped_transport_free_runs_at_host_tempo() {
        let mut c = chop(alternating(StepMode::FullWall, StepMode::DeadSilence), 0.0);
        let mut p = c.params;
        p.rate = ChopRate::Eighth;
        c.set_params(&p);
        let z = vec![0.0; 512];
        let mut out = Vec::new();
        for _ in 0..60 {
            c.sync(&Transport::stopped(Some(60.0)));
            let mut l = vec![1.0; 512];
            let mut r = vec![1.0; 512];
            c.process_block(&mut l, &mut r, &z, &z);
            out.extend_from_slice(&l);
        }
        // 60 BPM, 1/8 => 24000 samples per step.
        assert_eq!(out[23_999], 1.0);
        assert_eq!(out[24_000], 0.0);
        // No tempo at all falls back to 120 BPM.
        let mut c = chop(alternating(StepMode::FullWall, StepMode::DeadSilence), 0.0);
        c.sync(&Transport::stopped(None));
        assert_eq!(c.samples_per_step(), 6_000.0);
    }

    #[test]
    fn click_smooth_controls_edge_steepness() {
        let wall = vec![1.0; 24_000];
        let drop = vec![0.0; 24_000];
        let pattern = alternating(StepMode::FullWall, StepMode::DeadSilence);

        let out = run(&mut chop(pattern, 1.0), &wall, &drop, 120.0);
        let max_step = out
            .windows(2)
            .fold(0.0_f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(max_step <= 1.0 / 288.0 + 1e-6, "{max_step}");

        let out = run(&mut chop(pattern, 0.0), &wall, &drop, 120.0);
        let max_step = out
            .windows(2)
            .fold(0.0_f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert_eq!(max_step, 1.0);
    }

    #[test]
    fn hostile_transport_values_do_not_panic() {
        let mut c = chop([StepMode::Stutter; STEPS], 0.3);
        let z = vec![0.0; 64];
        for t in [
            Transport::playing_at(f64::NAN, f64::NAN),
            Transport::playing_at(0.0, -3.5),
            Transport::playing_at(1.0e9, 1.0e300),
            Transport::playing_at(-120.0, f64::INFINITY),
        ] {
            c.sync(&t);
            let mut l = vec![0.5; 64];
            let mut r = vec![0.5; 64];
            c.process_block(&mut l, &mut r, &z, &z[..10]);
            assert!(l.iter().all(|v| v.is_finite()));
        }
    }
}
