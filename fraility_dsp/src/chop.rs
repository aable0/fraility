//! Chop Sequencer: host-synced 16-step motion and glitch engine.
//!
//! **Clock.** The host song position becomes an integer sample counter once
//! per block. With swing `s`, steps come in pairs: the even step starts at
//! `2k * sps`, the odd one at `(2k + 1 + s) * sps`. Sample `n` belongs to the
//! step whose start is at or before `n + 0.5`, so boundaries land on exact
//! samples and nothing depends on how the host splits blocks. With the
//! transport stopped the counter free-runs at the host tempo. Chance is a
//! hash of the absolute step number, so renders repeat.
//!
//! **Gains.** Each sample, the active step gives target gains for three
//! sources: the live wall, the drop tap and the ring player (Stutter,
//! Reverse, Tape Stop, Smear). Followers move the gains there:
//! - Glide 0: a linear slew of `smooth * 6 ms` per full swing (Click /
//!   Smooth; 0 = hard, mid-waveform clicks).
//! - Glide > 0: a critically damped two-pole glide that settles (95 %) in
//!   `4 * glide^2` steps (at least the Click / Smooth time). Its slope is
//!   continuous, so level changes and source swaps never zipper.
//!
//! Depth blends the result with the untouched wall.
//!
//! **Tail.** In Cut the gate acts on the output. In Ring, gating steps (Full
//! Wall level, Dead Silence, Swell, ratchet pulses) close the *reverb input*
//! instead and the wall passes, so the tail rings through; the engine runs
//! that gate through [`ChopSequencer::render_input_gate`], on the same clock
//! shifted to the reverb's place in the chain. Steps that swap the source
//! (Drop and the ring modes) still act on the output. While the reverb is
//! frozen the tank never decays, so Ring crossfades back to Cut.
//!
//! **Ring player.** Everything the sequencer hears goes into a 4 s ring. Two
//! heads let a new ring step crossfade from the previous one.
//! - Stutter captures forward into the head's own buffer: the first slice
//!   plays live, then loops, so a hit on the step is what repeats. The end
//!   of each pass crossfades into the few ms before the slice, which run on
//!   into its start, so the hit itself is never faded. Slices are capped at
//!   2 s.
//! - Reverse plays backwards from the step start. A reversed chunk covers at
//!   most 1.3 s of a 4 s ring; a longer (sub)step reverses the most recent
//!   chunk again, crossfaded.
//! - Tape Stop slows to a halt over the (sub)step, at most 3.9 s, then holds
//!   silence until the step ends.
//! - Smear copies the last 250 ms into the head and plays four overlapping
//!   80 ms Hann grains from random places in it (equal power), so there is no
//!   loop pitch. It never reads the ring again, so any step length works.

use crate::params::{ChopParams, ChopTail, Step, StepMode, Transport, STEPS};
use crate::util::{flush_denormal, param01, Ramp, Smoother};
use std::f32::consts::PI;

/// Time constant of the offset that hides a head reused mid-crossfade.
const DECLICK_MS: f32 = 4.0;
const FALLBACK_BPM: f64 = 120.0;
const MIN_BPM: f64 = 20.0;
const MAX_BPM: f64 = 999.0;
/// Capture ring length.
const RING_SECONDS: f32 = 4.0;
/// Each head's own buffer (Stutter slice + seam, Smear grab).
const HEAD_SECONDS: f32 = 2.0;
/// Edge slew at Click / Smooth = 100 %.
const EDGE_MAX_MS: f32 = 6.0;
/// Stutter loop seam crossfade at Click / Smooth = 100 %.
const SEAM_MAX_MS: f32 = 3.0;
/// Reverse chunk crossfade.
const REVERSE_FADE_MS: f32 = 10.0;
const MIN_SLICE: usize = 16;
/// Glide at 100 % settles over this many steps.
const GLIDE_MAX_STEPS: f64 = 4.0;
/// A two-pole glide reaches 95 % after `GLIDE_TAUS` time constants.
const GLIDE_TAUS: f64 = 4.744;
/// Ratchet pulses on Full Wall and Drop are on for this part of each hit.
const RATCHET_DUTY: f32 = 0.5;
const SMEAR_GRAB_MS: f32 = 250.0;
const GRAIN_MS: f32 = 80.0;
const GRAINS: usize = 4;
/// Four Hann grains at a quarter-length hop sum to 1.5 in power.
const GRAIN_NORM: f32 = 0.816_496_6;
const TAIL_FADE_MS: f32 = 30.0;
const DEPTH_SMOOTH_MS: f32 = 20.0;
const CHANCE_SALT: u64 = 0x6a09_e667_f3bc_c909;

const WALL: usize = 0;
const DROP: usize = 1;
const RING: usize = 2;

#[inline]
fn hash(x: u64) -> u64 {
    // splitmix64
    let mut z = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Whether absolute step `abs_step` plays, at `chance` percent.
#[inline]
pub fn chance_plays(abs_step: i64, chance: u8) -> bool {
    chance >= 100 || (hash(abs_step as u64 ^ CHANCE_SALT) % 100) < u64::from(chance)
}

/// Declick offset: zero once inaudible, so the normal path stays exact.
#[inline]
fn settle(x: f32) -> f32 {
    if x.abs() < 1e-6 {
        0.0
    } else {
        x
    }
}

/// Where a sample sits in the pattern.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    abs_step: i64,
    /// The step as it plays (a step that failed its chance is Full Wall).
    step: Step,
    /// Ratchet hit index within the step.
    sub: u8,
    /// Samples since the hit started.
    t: usize,
    /// Hit length in samples.
    sub_len: f64,
    /// Position in the hit, `0..1`.
    u: f32,
}

/// Per-sample targets of one lane before Depth.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Targets {
    out: [f32; 3],
    /// Reverb input gain (Ring tail).
    input: f32,
}

/// How the gain followers move.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Motion {
    /// Linear slew per sample (glide off). Infinite = hard.
    slew: f32,
    /// Two-pole coefficient; 1 = glide off.
    a: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Follower {
    y1: f32,
    y2: f32,
}

impl Follower {
    fn new(v: f32) -> Self {
        Self { y1: v, y2: v }
    }

    #[inline]
    fn tick(&mut self, d: f32, m: &Motion) -> f32 {
        if m.a >= 1.0 {
            let y = self.y2;
            let next = if m.slew.is_finite() {
                y + (d - y).clamp(-m.slew, m.slew)
            } else {
                d
            };
            self.y1 = next;
            self.y2 = next;
        } else {
            self.y1 = flush_denormal(self.y1 + m.a * (d - self.y1));
            self.y2 = flush_denormal(self.y2 + m.a * (self.y1 - self.y2));
            if (self.y1 - d).abs() < 1.0e-6 && (self.y2 - d).abs() < 1.0e-6 {
                self.y1 = d;
                self.y2 = d;
            }
        }
        self.y2
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum HeadKind {
    #[default]
    Idle,
    Loop,
    Reverse,
    Tape,
    Smear,
}

#[derive(Debug, Clone, Copy, Default)]
struct Grain {
    offset: usize,
    pos: usize,
}

#[derive(Debug, Clone, Default)]
struct Head {
    kind: HeadKind,
    t: usize,
    /// Ring index of the head's first sample.
    anchor: u64,
    /// Loop slice / reverse chunk / tape stop length (samples).
    len: usize,
    /// Loop seam or reverse chunk crossfade (samples).
    seam: usize,
    buf: [Vec<f32>; 2],
    grains: [Grain; GRAINS],
    grab: usize,
    grain_len: usize,
    rng: u64,
}

impl Head {
    fn next_rand(&mut self) -> u64 {
        self.rng = hash(self.rng);
        self.rng
    }

    fn new_grain_offset(&mut self) -> usize {
        let span = self.grab.saturating_sub(self.grain_len).max(1);
        (self.next_rand() % span as u64) as usize
    }
}

#[derive(Debug, Clone)]
pub struct ChopSequencer {
    sample_rate: f64,
    counter: i64,
    /// The wall reaches the sequencer this many samples after the host
    /// position (upstream latency): the clock runs that late.
    offset: i64,
    /// The reverb input runs this many samples ahead of the sequencer.
    input_lead: i64,
    tempo: f64,
    params: ChopParams,
    motion: Motion,
    edge_len: u32,
    ring: [Vec<f32>; 2],
    write_count: u64,
    heads: [Head; 2],
    cur_head: usize,
    head_fade: Ramp,
    /// Head mix of the previous sample, and the decaying offset that hides
    /// the jump when a head is entered while the last crossfade still runs
    /// (the head fading out is the one reused).
    head_prev: (f32, f32),
    declick: (f32, f32),
    declick_pending: bool,
    declick_coef: f32,
    cur: Option<(i64, u8, StepMode)>,
    cur_report: (u8, StepMode),
    gains: [Follower; 3],
    input_gain: Follower,
    /// The step level alone (Ring tail ignored), for the synth's sub.
    level: Follower,
    /// The step-level follower skipped blocks (no sub): snap it on resume.
    level_stale: bool,
    depth: Smoother,
    ring_tail: Ramp,
    reverb_frozen: bool,
    needs_snap: bool,
    seam_len: usize,
    reverse_fade: usize,
    head_cap: usize,
    grab_len: usize,
    grain_len: usize,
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
            input_lead: 0,
            tempo: FALLBACK_BPM,
            params: ChopParams::NEUTRAL,
            motion: Motion {
                slew: f32::INFINITY,
                a: 1.0,
            },
            edge_len: 0,
            ring: Default::default(),
            write_count: 0,
            heads: Default::default(),
            cur_head: 0,
            head_fade: Ramp::new(1.0),
            head_prev: (0.0, 0.0),
            declick: (0.0, 0.0),
            declick_pending: false,
            declick_coef: 0.0,
            cur: None,
            cur_report: (0, StepMode::FullWall),
            gains: [Follower::new(1.0), Follower::new(0.0), Follower::new(0.0)],
            input_gain: Follower::new(1.0),
            level: Follower::new(1.0),
            level_stale: true,
            depth: Smoother::new(1.0),
            ring_tail: Ramp::new(0.0),
            reverb_frozen: false,
            needs_snap: true,
            seam_len: 0,
            reverse_fade: 1,
            head_cap: 0,
            grab_len: 0,
            grain_len: 1,
        };
        c.initialize(44_100.0);
        c
    }

    /// Allocates the capture ring and head buffers. Not real-time safe.
    pub fn initialize(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate as f64;
        let ms = |ms: f32| (ms * 0.001 * sample_rate).round().max(1.0) as usize;
        let ring = ms(RING_SECONDS * 1_000.0).max(16 * MIN_SLICE);
        for ch in &mut self.ring {
            *ch = vec![0.0; ring];
        }
        self.head_cap = ms(HEAD_SECONDS * 1_000.0).max(8 * MIN_SLICE);
        for head in &mut self.heads {
            for ch in &mut head.buf {
                *ch = vec![0.0; self.head_cap];
            }
        }
        self.grab_len = ms(SMEAR_GRAB_MS).min(self.head_cap);
        self.grain_len = ms(GRAIN_MS).clamp(4, self.grab_len);
        self.reverse_fade = ms(REVERSE_FADE_MS);
        self.declick_coef = (-1.0 / (DECLICK_MS * 0.001 * sample_rate).max(1.0)).exp();
        self.depth.set_time(DEPTH_SMOOTH_MS, sample_rate);
        self.reset();
        let p = self.params;
        self.set_params(&p);
    }

    pub fn reset(&mut self) {
        for ch in &mut self.ring {
            ch.fill(0.0);
        }
        self.write_count = 0;
        self.counter = 0;
        for head in &mut self.heads {
            head.kind = HeadKind::Idle;
            head.t = 0;
        }
        self.cur_head = 0;
        self.head_fade.snap(1.0);
        self.head_prev = (0.0, 0.0);
        self.declick = (0.0, 0.0);
        self.declick_pending = false;
        self.cur = None;
        self.cur_report = (0, StepMode::FullWall);
        self.needs_snap = true;
    }

    pub fn set_params(&mut self, p: &ChopParams) {
        self.params = *p;
        let smooth = param01(p.smooth);
        self.params.smooth = smooth;
        self.params.glide = param01(p.glide);
        self.params.swing = if p.swing.is_finite() {
            p.swing.clamp(0.0, 0.75)
        } else {
            0.0
        };
        let sr = self.sample_rate as f32;
        self.edge_len = (smooth * EDGE_MAX_MS * 0.001 * sr).round() as u32;
        self.seam_len = (smooth * SEAM_MAX_MS * 0.001 * sr).round() as usize;
        self.depth.set_target(param01(p.depth));
        let ring = p.tail == ChopTail::Ring && !self.reverb_frozen;
        let tail_len = (TAIL_FADE_MS * 0.001 * sr).round().max(1.0) as u32;
        self.ring_tail
            .set_target(if ring { 1.0 } else { 0.0 }, tail_len);
        self.update_motion();
    }

    /// After a reset, the first chunk starts every gain on its target.
    fn snap_if_needed(&mut self) {
        if !self.needs_snap {
            return;
        }
        self.needs_snap = false;
        self.depth.snap_to_target();
        let ring = self.ring_tail.target();
        self.ring_tail.snap(ring);
        let t = self.targets_at(self.counter, ring);
        for (g, v) in self.gains.iter_mut().zip(t.out) {
            *g = Follower::new(v);
        }
        self.level = Follower::new(step_level(&self.place(self.counter)));
        let t = self.targets_at(self.counter + self.input_lead, ring);
        self.input_gain = Follower::new(t.input);
    }

    /// Whether the reverb is frozen (Ring falls back to Cut). Call before
    /// `set_params` each block.
    pub fn set_reverb_frozen(&mut self, frozen: bool) {
        self.reverb_frozen = frozen;
    }

    fn update_motion(&mut self) {
        let slew = if self.edge_len == 0 {
            f32::INFINITY
        } else {
            1.0 / self.edge_len as f32
        };
        let g = f64::from(self.params.glide);
        let a = if g > 0.0 {
            let len =
                (GLIDE_MAX_STEPS * g * g * self.samples_per_step()).max(f64::from(self.edge_len));
            if len >= 1.0 {
                (1.0 - (-GLIDE_TAUS / len).exp()) as f32
            } else {
                1.0
            }
        } else {
            1.0
        };
        self.motion = Motion { slew, a };
    }

    /// Re-locks the clock to the host. Call once per host block, before
    /// processing it.
    pub fn sync(&mut self, transport: &Transport) {
        if let Some(bpm) = transport.tempo_bpm {
            if bpm.is_finite() && bpm > 0.0 {
                let bpm = bpm.clamp(MIN_BPM, MAX_BPM);
                if bpm != self.tempo {
                    self.tempo = bpm;
                    self.update_motion();
                }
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

    /// Sets how many samples the reverb input runs ahead of the sequencer
    /// input (the latency between them).
    pub fn set_input_lead(&mut self, samples: usize) {
        self.input_lead = samples.min(1 << 20) as i64;
    }

    pub fn samples_per_step(&self) -> f64 {
        60.0 * self.sample_rate / (self.tempo * self.params.rate.steps_per_beat())
    }

    /// Step (0..16) and mode (as played) at the last processed sample.
    pub fn current(&self) -> (u8, StepMode) {
        self.cur_report
    }

    /// Where sample `n` sits: step, ratchet hit, position.
    #[inline]
    fn place(&self, n: i64) -> Place {
        let sps = self.samples_per_step();
        let swing = f64::from(self.params.swing);
        let x = (n as f64 + 0.5) / sps;
        let pair = (x * 0.5).floor();
        let w = x - 2.0 * pair;
        let split = 1.0 + swing;
        let (abs_step, start, len) = if w < split {
            (2.0 * pair, 2.0 * pair * sps, split * sps)
        } else {
            (
                2.0 * pair + 1.0,
                (2.0 * pair + split) * sps,
                (1.0 - swing) * sps,
            )
        };
        let abs_step = if abs_step.is_finite() {
            abs_step as i64
        } else {
            0
        };
        let first = (start - 0.5).ceil();
        let t = (n as f64 - first).max(0.0);
        let mut step = self
            .params
            .step_at(abs_step.rem_euclid(STEPS as i64) as usize);
        if !chance_plays(abs_step, step.chance) {
            step = Step::FULL;
        }
        let hits = f64::from(step.ratchet.clamp(1, 4));
        let sub_len = (len / hits).max(1.0);
        let sub = ((t / sub_len).floor()).clamp(0.0, hits - 1.0);
        let t_sub = (t - (sub * sub_len).round()).max(0.0);
        Place {
            abs_step,
            step,
            sub: sub as u8,
            t: t_sub as usize,
            sub_len,
            u: ((t_sub + 0.5) / sub_len).clamp(0.0, 1.0) as f32,
        }
    }

    /// Lane targets at sample `n` with Ring-tail amount `ring`.
    #[inline]
    fn targets_at(&self, n: i64, ring: f32) -> Targets {
        let pl = self.place(n);
        Self::targets(&pl, ring)
    }

    #[inline]
    fn targets(pl: &Place, ring: f32) -> Targets {
        let s = pl.step;
        let level = s.gain();
        let pulse = if s.ratchet > 1 && pl.u >= RATCHET_DUTY {
            0.0
        } else {
            1.0
        };
        // Gating steps: the wall's own gain.
        let gate = match s.mode {
            StepMode::FullWall => Some(level * pulse),
            StepMode::DeadSilence => Some(0.0),
            StepMode::Swell => {
                let r = (0.5 * PI * pl.u).sin();
                Some(level * r * r)
            }
            _ => None,
        };
        match gate {
            Some(g) => Targets {
                out: [g + ring * (1.0 - g), 0.0, 0.0],
                input: 1.0 - ring * (1.0 - g),
            },
            None => {
                let mut out = [0.0; 3];
                if s.mode == StepMode::Drop {
                    out[DROP] = level * pulse;
                } else {
                    out[RING] = level;
                }
                Targets { out, input: 1.0 }
            }
        }
    }

    /// Renders the reverb-input gain for the next `out.len()` samples (Ring
    /// tail). Call before `process_block` for the same chunk. Returns false
    /// (and leaves `out` alone) when the gain is exactly 1 throughout.
    pub fn render_input_gate(&mut self, out: &mut [f32]) -> bool {
        self.snap_if_needed();
        let ring = self.ring_tail.value();
        let settled = self.ring_tail.is_settled()
            && ring == 0.0
            && self.input_gain.y1 == 1.0
            && self.input_gain.y2 == 1.0;
        if settled {
            return false;
        }
        let base = self.counter + self.input_lead;
        // Copies tick in step with the ones `process_block` ticks later.
        let mut tail = self.ring_tail;
        let mut depth_s = self.depth;
        let motion = self.motion;
        let mut any = false;
        for (i, g) in out.iter_mut().enumerate() {
            let r = tail.tick();
            let depth = depth_s.tick();
            let t = self.targets_at(base + i as i64, r);
            let v = self.input_gain.tick(t.input, &motion);
            *g = 1.0 - depth + depth * v;
            any |= *g != 1.0;
        }
        any
    }

    fn enter_head(&mut self, pl: &Place) {
        let mode = pl.step.mode;
        let had_old = self
            .heads
            .get(self.cur_head)
            .is_some_and(|h| h.kind != HeadKind::Idle);
        // The head about to be reused is still audible: hide the cut.
        self.declick_pending = self.head_fade.value() < 1.0
            && self
                .heads
                .get(self.cur_head ^ 1)
                .is_some_and(|h| h.kind != HeadKind::Idle);
        self.cur_head ^= 1;
        let sub_len = pl.sub_len;
        let cap = self.ring.first().map_or(0, Vec::len);
        let head_cap = self.head_cap;
        let write = self.write_count;
        let seam_len = self.seam_len;
        let grab_len = self.grab_len;
        let grain_len = self.grain_len;
        let reverse_fade = self.reverse_fade;
        let seed = hash((pl.abs_step as u64) << 3 ^ u64::from(pl.sub));
        let Some(head) = self.heads.get_mut(self.cur_head) else {
            return;
        };
        head.t = 0;
        head.anchor = write;
        head.rng = seed;
        match mode {
            StepMode::Stutter => {
                let slice = (sub_len / f64::from(pl.step.divisor())).round();
                let slice = if slice.is_finite() {
                    slice as usize
                } else {
                    MIN_SLICE
                };
                let seam = seam_len.min(head_cap / 4);
                head.len = slice.clamp(MIN_SLICE, head_cap - seam - 1);
                head.seam = seam.min(head.len / 4);
                // Pre-roll: the `seam` samples before the slice, which the
                // end of each pass crossfades into.
                let pre = head.seam as u64;
                for (dst, src) in head.buf.iter_mut().zip(self.ring.iter()) {
                    for (k, d) in dst.iter_mut().take(head.seam).enumerate() {
                        let idx = (write + cap as u64 * 2 - pre + k as u64) % cap as u64;
                        *d = src.get(idx as usize).copied().unwrap_or(0.0);
                    }
                }
                head.kind = HeadKind::Loop;
            }
            StepMode::Reverse => {
                let fade = reverse_fade.min(cap / 16);
                let max_chunk = (cap - 4 * fade) / 3;
                head.len = (sub_len.round() as usize).clamp(MIN_SLICE, max_chunk.max(MIN_SLICE));
                head.seam = fade.min(head.len / 4);
                head.kind = HeadKind::Reverse;
            }
            StepMode::TapeStop => {
                let max_t = 2 * (cap - cap / 32);
                head.len = (sub_len.round() as usize).clamp(MIN_SLICE, max_t.min(cap * 2 - 64));
                head.kind = HeadKind::Tape;
            }
            StepMode::Smear => {
                // Copy the `grab` samples before this one from the ring.
                let grab = grab_len.min(cap - 1).max(grain_len);
                for (dst, src) in head.buf.iter_mut().zip(self.ring.iter()) {
                    for (k, d) in dst.iter_mut().take(grab).enumerate() {
                        let idx = (write + cap as u64 * 2 - grab as u64 + k as u64) % cap as u64;
                        *d = src.get(idx as usize).copied().unwrap_or(0.0);
                    }
                }
                head.grab = grab;
                head.grain_len = grain_len.min(grab);
                let hop = head.grain_len / GRAINS;
                for g in 0..GRAINS {
                    let offset = head.new_grain_offset();
                    if let Some(gr) = head.grains.get_mut(g) {
                        gr.offset = offset;
                        gr.pos = g * hop;
                    }
                }
                head.kind = HeadKind::Smear;
            }
            _ => head.kind = HeadKind::Idle,
        }
        // Crossfade from the previous head over the glide (at least the
        // Click / Smooth edge), finished within what is left of the hit: a
        // step entered partway (slot switch, edit, rate change, locate) must
        // not leave the old head fading when the next hit reuses it.
        let left = (sub_len - pl.t as f64).max(0.0) as u32;
        let len = if had_old {
            let glide = if self.motion.a < 1.0 {
                (GLIDE_TAUS / -f64::from(1.0 - self.motion.a).ln()) as u32
            } else {
                0
            };
            let want = glide
                .max(self.edge_len)
                .min((sub_len as u32).saturating_sub(1));
            let len = want.min(left.saturating_sub(1));
            // Too few samples left for the wanted fade: hide the cut too.
            self.declick_pending |= len < want;
            len
        } else {
            0
        };
        self.head_fade.snap(0.0);
        self.head_fade.set_target(1.0, len);
    }

    #[inline]
    fn ring_at(&self, idx: u64) -> (f32, f32) {
        let [rl, rr] = &self.ring;
        let cap = rl.len() as u64;
        if cap == 0 {
            return (0.0, 0.0);
        }
        let i = (idx % cap) as usize;
        (
            rl.get(i).copied().unwrap_or(0.0),
            rr.get(i).copied().unwrap_or(0.0),
        )
    }

    /// One sample from head `h`; `live` is the current wall sample.
    #[inline]
    fn head_sample(&mut self, h: usize, live: (f32, f32)) -> (f32, f32) {
        let cap = self.ring.first().map_or(0, Vec::len) as u64;
        let Some(head) = self.heads.get(h) else {
            return (0.0, 0.0);
        };
        let (kind, t, anchor, len, seam) = (head.kind, head.t, head.anchor, head.len, head.seam);
        let out = match kind {
            HeadKind::Idle => (0.0, 0.0),
            HeadKind::Loop => {
                let Some(head) = self.heads.get_mut(h) else {
                    return (0.0, 0.0);
                };
                // Capture the slice forward, after the pre-roll.
                if t < len {
                    let [bl, br] = &mut head.buf;
                    if let (Some(l), Some(r)) = (bl.get_mut(seam + t), br.get_mut(seam + t)) {
                        *l = live.0;
                        *r = live.1;
                    }
                }
                let p = t % len.max(1);
                let get = |head: &Head, i: usize| {
                    let [bl, br] = &head.buf;
                    (
                        bl.get(i).copied().unwrap_or(0.0),
                        br.get(i).copied().unwrap_or(0.0),
                    )
                };
                let a = get(head, seam + p);
                // The end of each pass crossfades into the pre-roll, which
                // runs on into the slice start: the hit is never faded.
                if seam > 0 && p + seam >= len {
                    let j = p + seam - len;
                    let w = (j as f32 + 0.5) / seam as f32;
                    let b = get(head, j);
                    (a.0 + w * (b.0 - a.0), a.1 + w * (b.1 - a.1))
                } else {
                    a
                }
            }
            HeadKind::Reverse => {
                let c = (t / len.max(1)) as u64;
                let q = (t % len.max(1)) as u64;
                let chunk_anchor = anchor + c * len as u64;
                let a = self.ring_at(chunk_anchor + cap * 4 - q);
                if c > 0 && (q as usize) < seam {
                    let w = (q as f32 + 0.5) / seam as f32;
                    let b = self.ring_at(chunk_anchor + cap * 4 - 2 * len as u64 - q);
                    (b.0 + w * (a.0 - b.0), b.1 + w * (a.1 - b.1))
                } else {
                    a
                }
            }
            HeadKind::Tape => {
                if t >= len {
                    (0.0, 0.0)
                } else {
                    let u = t as f64 / len as f64;
                    let phase = t as f64 - 0.5 * (t as f64) * u;
                    let whole = phase.floor();
                    let frac = (phase - whole) as f32;
                    let i = anchor + whole as u64;
                    let a = self.ring_at(i);
                    let b = self.ring_at(i + 1);
                    let amp = (0.5 * PI * (u * u) as f32).cos();
                    (
                        amp * (a.0 + frac * (b.0 - a.0)),
                        amp * (a.1 + frac * (b.1 - a.1)),
                    )
                }
            }
            HeadKind::Smear => {
                let Some(head) = self.heads.get_mut(h) else {
                    return (0.0, 0.0);
                };
                let gl = head.grain_len.max(1);
                let mut acc = (0.0, 0.0);
                for g in 0..GRAINS {
                    let (offset, pos) = match head.grains.get(g) {
                        Some(gr) => (gr.offset, gr.pos),
                        None => continue,
                    };
                    let x = (pos as f32 + 0.5) / gl as f32;
                    let s = (PI * x).sin();
                    let w = s * s;
                    let i = offset + pos;
                    let [bl, br] = &head.buf;
                    acc.0 += w * bl.get(i).copied().unwrap_or(0.0);
                    acc.1 += w * br.get(i).copied().unwrap_or(0.0);
                    let next = pos + 1;
                    if next >= gl {
                        let off = head.new_grain_offset();
                        if let Some(gr) = head.grains.get_mut(g) {
                            gr.offset = off;
                            gr.pos = 0;
                        }
                    } else if let Some(gr) = head.grains.get_mut(g) {
                        gr.pos = next;
                    }
                }
                (acc.0 * GRAIN_NORM, acc.1 * GRAIN_NORM)
            }
        };
        if let Some(head) = self.heads.get_mut(h) {
            head.t = head.t.saturating_add(1);
        }
        out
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
        self.process_block_levels(left, right, drop_l, drop_r, &mut []);
    }

    /// [`Self::process_block`] that also writes the step level (each step's
    /// level and gate shape with the same glide and Depth, but no Ring tail:
    /// what the sub follows) into `levels` (as far as it reaches).
    pub fn process_block_levels(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        drop_l: &[f32],
        drop_r: &[f32],
        levels: &mut [f32],
    ) {
        self.snap_if_needed();
        let cap = self.ring.first().map_or(0, Vec::len);
        let motion = self.motion;
        for (i, (l, r)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
            let tail = self.ring_tail.tick();
            let depth = self.depth.tick();
            let pl = self.place(self.counter);
            let key = (pl.abs_step, pl.sub, pl.step.mode);
            if self.cur != Some(key) {
                if pl.step.mode.uses_ring() {
                    // The head starts on this sample (written below).
                    self.enter_head(&pl);
                }
                self.cur = Some(key);
                self.cur_report = (pl.abs_step.rem_euclid(STEPS as i64) as u8, pl.step.mode);
            }
            let t = Self::targets(&pl, tail);

            let (wall_l, wall_r) = (*l, *r);
            if cap > 0 {
                let w = (self.write_count % cap as u64) as usize;
                let [rl, rr] = &mut self.ring;
                if let (Some(a), Some(b)) = (rl.get_mut(w), rr.get_mut(w)) {
                    *a = wall_l;
                    *b = wall_r;
                }
            }

            if let Some(o) = levels.get_mut(i) {
                let target = step_level(&pl);
                if self.level_stale {
                    self.level_stale = false;
                    self.level = Follower::new(target);
                }
                *o = 1.0 - depth + depth * self.level.tick(target, &motion);
            } else {
                self.level_stale = true;
            }
            let gw = self.gains[WALL].tick(t.out[WALL], &motion);
            let gd = self.gains[DROP].tick(t.out[DROP], &motion);
            let gr = self.gains[RING].tick(t.out[RING], &motion);
            let (mut sl, mut sr) = (0.0, 0.0);
            if gr == 0.0 && !pl.step.mode.uses_ring() {
                for h in &mut self.heads {
                    h.kind = HeadKind::Idle;
                }
                self.head_prev = (0.0, 0.0);
                self.declick = (0.0, 0.0);
                self.declick_pending = false;
            } else {
                let fade = self.head_fade.tick();
                let cur = self.cur_head;
                let a = self.head_sample(cur, (wall_l, wall_r));
                let b = if fade < 1.0 {
                    self.head_sample(cur ^ 1, (wall_l, wall_r))
                } else {
                    if let Some(h) = self.heads.get_mut(cur ^ 1) {
                        h.kind = HeadKind::Idle;
                    }
                    (0.0, 0.0)
                };
                sl = b.0 + fade * (a.0 - b.0);
                sr = b.1 + fade * (a.1 - b.1);
                if self.declick_pending {
                    self.declick_pending = false;
                    self.declick = (self.head_prev.0 - sl, self.head_prev.1 - sr);
                }
                if self.declick != (0.0, 0.0) {
                    sl += self.declick.0;
                    sr += self.declick.1;
                    let k = self.declick_coef;
                    self.declick = (settle(self.declick.0 * k), settle(self.declick.1 * k));
                }
                self.head_prev = (sl, sr);
            }
            self.write_count += 1;

            let dl = drop_l.get(i).copied().unwrap_or(0.0);
            let dr = drop_r.get(i).copied().unwrap_or(0.0);
            let gw = 1.0 - depth + depth * gw;
            let (gd, gr) = (depth * gd, depth * gr);
            *l = wall_l * gw + dl * gd + sl * gr;
            *r = wall_r * gw + dr * gd + sr * gr;
            self.counter += 1;
        }
    }
}
/// The level a step gives (gate shape, Drop and ring-mode levels), ignoring
/// the Ring tail.
#[inline]
fn step_level(pl: &Place) -> f32 {
    ChopSequencer::targets(pl, 0.0).out.iter().sum()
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
        // Forward capture: step 1 (samples 6000..12000) plays its first
        // 1500 samples live, then loops them (was: the 1500 before it).
        assert_eq!(&out[6_000..7_500], &wall[6_000..7_500]);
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

    use crate::params::{ChopTail, Step};
    use crate::test_util::rms;

    fn motion(pattern: crate::params::Pattern, f: impl FnOnce(&mut ChopParams)) -> ChopSequencer {
        let mut c = ChopSequencer::new();
        c.initialize(SR);
        let mut p = ChopParams {
            smooth: 0.5,
            ..ChopParams::NEUTRAL
        };
        p.patterns[0] = pattern;
        f(&mut p);
        c.set_params(&p);
        c
    }

    fn levels(l: [u8; STEPS]) -> crate::params::Pattern {
        l.map(|v| Step::at(StepMode::FullWall, v))
    }

    fn max_diff(x: &[f32]) -> f32 {
        x.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
    }

    const LEVELS: [u8; STEPS] = [
        100, 40, 80, 20, 100, 60, 30, 90, 100, 40, 80, 20, 100, 60, 30, 90,
    ];

    /// The complaint: slow rate + glide + levels over a held chord must move
    /// smoothly. On a constant wall the output is the gain itself.
    #[test]
    fn glide_moves_levels_smoothly_and_reaches_them() {
        let n = 16 * 24_000; // 1/4 at 120 BPM: 24000 samples per step
        let wall = vec![1.0; n];
        let rate = |p: &mut ChopParams| p.rate = ChopRate::Quarter;
        let jump = 0.8;

        // 35 % (the new-instance glide): settles in 0.49 steps.
        let mut c = motion(levels(LEVELS), |p| {
            rate(p);
            p.glide = 0.35;
        });
        let out = run(&mut c, &wall, &vec![0.0; n], 120.0);
        let len = 4.0 * 0.35 * 0.35 * 24_000.0;
        let slope = max_diff(&out);
        assert!(slope <= 1.8 * jump / len, "slope {slope} vs {}", jump / len);
        for k in 1..16 {
            let end = out[(k + 1) * 24_000 - 1];
            let want = f32::from(LEVELS[k]) / 100.0;
            assert!((end - want).abs() < 0.01, "step {k}: {end} vs {want}");
        }

        // 100 %: a four-step glide, still curved (bounded second difference).
        let mut c = motion(levels(LEVELS), |p| {
            rate(p);
            p.glide = 1.0;
        });
        let out = run(&mut c, &wall, &vec![0.0; n], 120.0);
        let len = 4.0 * 24_000.0;
        let a = GLIDE_TAUS as f32 / len;
        assert!(max_diff(&out) <= 1.8 * jump / len);
        // Second difference over 64-sample hops (f32 steps are too fine to
        // see curvature per sample). A linear ramp's corner would be
        // `jump / len * 64` = 5.3e-4.
        let coarse: Vec<f32> = out.iter().step_by(64).copied().collect();
        let curve: Vec<f32> = coarse.windows(2).map(|w| w[1] - w[0]).collect();
        let bend = max_diff(&curve);
        let limit = 1.5 * a * a * jump * 64.0 * 64.0;
        assert!(bend <= limit, "bend {bend} vs {limit}");
        let (lo, hi) = out[24_000..]
            .iter()
            .fold((1.0_f32, 0.0_f32), |(l, h), v| (l.min(*v), h.max(*v)));
        assert!(hi - lo > 0.2 && lo > 0.2, "range {lo}..{hi}");

        // Glide 0 with Click / Smooth 0 still cuts in one sample.
        let mut c = motion(levels(LEVELS), |p| {
            rate(p);
            p.smooth = 0.0;
        });
        let out = run(&mut c, &wall, &vec![0.0; n], 120.0);
        assert!((max_diff(&out) - jump).abs() < 1e-6);
        assert_eq!(out[24_000 - 1], 1.0);
        assert_eq!(out[24_000], 0.4);
    }

    #[test]
    fn swell_rises_across_the_step_and_ratchets_pulse() {
        let n = 48_000;
        let wall = vec![1.0; n];
        let mut c = motion([Step::at(StepMode::Swell, 80); STEPS], |p| {
            p.rate = ChopRate::Quarter;
            p.smooth = 0.0;
        });
        let out = run(&mut c, &wall, &vec![0.0; n], 120.0);
        let at = |u: f32| out[24_000 + (u * 24_000.0) as usize];
        assert!(at(0.0) < 0.001 && (at(0.25) - 0.117).abs() < 0.01);
        assert!((at(0.5) - 0.4).abs() < 0.01 && at(0.999) > 0.79);
        assert!(out[24_000..].windows(2).all(|w| w[1] >= w[0]));

        let pulse = Step {
            ratchet: 3,
            ..Step::FULL
        };
        let mut c = motion([pulse; STEPS], |p| p.smooth = 0.0);
        let out = run(&mut c, &wall, &vec![0.0; n], 120.0);
        // 6000-sample steps, three 2000-sample hits, each on for half.
        for k in 0..3 {
            let h = 6_000 + 2_000 * k;
            assert!(out[h..h + 1_000].iter().all(|v| *v == 1.0));
            assert!(out[h + 1_000..h + 2_000].iter().all(|v| *v == 0.0));
        }
    }

    /// Forward capture: the transient on the step is what repeats.
    #[test]
    fn stutter_repeats_the_hit_on_the_step() {
        let n = 24_000;
        let mut noise = Noise::new(8);
        let mut wall = noise.block(n, 0.01);
        for k in 0..4 {
            wall[6_000 * k] = 1.0;
        }
        let mut c = motion([Step::of(StepMode::Stutter); STEPS], |p| p.smooth = 1.0);
        let out = run(&mut c, &wall, &vec![0.0; n], 120.0);
        for step in 1..4 {
            for j in 1..4 {
                let i = 6_000 * step + 1_500 * j;
                assert_eq!(out[i], 1.0, "step {step} repeat {j}");
            }
        }
    }

    /// 20 BPM, 2-bar steps (24 s, six times the ring): Reverse re-reverses
    /// fresh chunks, Tape Stop ends in silence, Smear and Stutter hold.
    #[test]
    fn ring_modes_survive_steps_longer_than_the_ring() {
        let bpm = 20.0;
        let sps = 1_152_000;
        let n = sps + 48_000;
        let src = crate::test_util::sine(220.0, 0.5, n);
        let src_rms = rms(&src);
        let window_db = |out: &[f32], s: usize| 20.0 * (rms(&out[s..s + 48_000]) / src_rms).log10();
        for mode in [
            StepMode::Reverse,
            StepMode::TapeStop,
            StepMode::Smear,
            StepMode::Stutter,
        ] {
            let step = Step {
                division: 7, // a slice of the whole step (capped)
                ..Step::of(mode)
            };
            let mut pattern = [step; STEPS];
            pattern[15] = Step::FULL;
            let mut c = motion(pattern, |p| {
                p.rate = ChopRate::TwoBars;
                p.smooth = 1.0;
            });
            // One second of Full Wall (step 15) fills the ring, then step 0.
            let pre = 48_000;
            let src_all = crate::test_util::sine(220.0, 0.5, n + pre);
            let mut out = src_all.clone();
            let mut right = src_all.clone();
            let mut pos = 0;
            for (cl, cr) in out.chunks_mut(512).zip(right.chunks_mut(512)) {
                let beats = (pos as f64 - pre as f64) * bpm / 60.0 / SR as f64;
                c.sync(&Transport::playing_at(bpm, beats));
                let z = vec![0.0; cl.len()];
                c.process_block(cl, cr, &z, &z);
                pos += cl.len();
            }
            let out = out.split_off(pre);
            assert!(
                out.iter().all(|v| v.is_finite() && v.abs() <= 1.0),
                "{mode:?}"
            );
            let starts = (0..sps - 48_000).step_by(240_000);
            match mode {
                StepMode::TapeStop => {
                    assert!(window_db(&out, 0) > -1.5);
                    let stop = 2 * (192_000 - 192_000 / 32);
                    assert!(out[stop + 10..sps].iter().all(|v| *v == 0.0));
                }
                StepMode::Stutter => {
                    let slice = 96_000 - 144 - 1;
                    for i in (slice..sps - slice).step_by(997) {
                        assert_eq!(out[i], out[i + slice], "not periodic at {i}");
                    }
                }
                _ => {
                    for s in starts {
                        let db = window_db(&out, s);
                        assert!(db.abs() < 3.0, "{mode:?} at {s}: {db:.1} dB");
                    }
                }
            }
        }
    }

    #[test]
    fn chance_is_deterministic_per_song_step() {
        let plays = (0..10_000).filter(|k| chance_plays(*k, 30)).count();
        assert!((2_700..3_300).contains(&plays), "{plays}");
        assert!((0..1_000).all(|k| chance_plays(k, 100) && !chance_plays(k, 0)));

        // A Silence step at 50 %: whether it mutes depends only on the song
        // step, not on where playback started.
        let step = Step {
            chance: 50,
            ..Step::of(StepMode::DeadSilence)
        };
        let silent_at = |start_step: i64| {
            let mut c = motion([step; STEPS], |p| p.smooth = 0.0);
            let mut out = Vec::new();
            for k in start_step..start_step + 8 {
                c.sync(&Transport::playing_at(120.0, k as f64 / 4.0));
                let (mut l, mut r) = (vec![1.0; 6_000], vec![1.0; 6_000]);
                c.process_block(&mut l, &mut r, &[0.0; 6_000], &[0.0; 6_000]);
                out.push((k, l[3_000] == 0.0));
            }
            out
        };
        let a = silent_at(16);
        let b = silent_at(20);
        for (k, s) in &b[..4] {
            assert_eq!(a.iter().find(|(j, _)| j == k).map(|x| x.1), Some(*s));
        }
        // The Silence step mutes exactly when it plays.
        for (k, s) in a {
            assert_eq!(s, chance_plays(k, 50));
        }
    }

    #[test]
    fn swing_delays_odd_steps_and_depth_zero_is_the_wall() {
        let n = 24_000;
        let wall = vec![1.0; n];
        let mut c = motion(
            alternating(StepMode::FullWall, StepMode::DeadSilence).map(Step::of),
            |p| {
                p.smooth = 0.0;
                p.swing = 0.5;
            },
        );
        let out = run(&mut c, &wall, &vec![0.0; n], 120.0);
        assert_eq!((out[8_999], out[9_000]), (1.0, 0.0));
        assert_eq!((out[11_999], out[12_000]), (0.0, 1.0));
        assert_eq!((out[20_999], out[21_000]), (1.0, 0.0));

        let mut noise = Noise::new(12);
        let wall = noise.block(n, 1.0);
        for mode in StepMode::ALL {
            let mut c = motion([Step::of(mode); STEPS], |p| {
                p.depth = 0.0;
                p.glide = 0.6;
                p.tail = ChopTail::Ring;
            });
            let out = run(&mut c, &wall, &noise.block(n, 1.0), 120.0);
            assert_eq!(out, wall, "{mode:?}");
        }
    }

    /// A ring step entered partway through a hit (slot switch, edit, rate
    /// change) must finish its head crossfade within the samples left in the
    /// hit, so the next hit never cuts off a head that is still fading out.
    #[test]
    fn ring_steps_entered_mid_hit_do_not_click() {
        use std::f32::consts::TAU;
        let n = 6_000 * 6;
        let wall: Vec<f32> = (0..n)
            .map(|i| 0.5 * (TAU * 60.0 * i as f32 / SR).sin())
            .collect();
        let modes = [
            StepMode::Reverse,
            StepMode::Stutter,
            StepMode::TapeStop,
            StepMode::Smear,
        ];
        let mut worst = 0.0_f32;
        for (ai, &a) in modes.iter().enumerate() {
            let b = alternating(modes[(ai + 1) % 4], modes[(ai + 2) % 4]).map(Step::of);
            for glide in [0.0, 0.35, 1.0] {
                for k in [300, 1_500, 3_000, 4_500, 5_900, 5_990, 5_998] {
                    let mut c = motion([Step::of(a); STEPS], |p| {
                        p.glide = glide;
                        p.patterns[1] = b;
                    });
                    let switch = 2 * 6_000 + k;
                    let (mut l, mut r) = (wall.clone(), wall.clone());
                    let z = vec![0.0; n];
                    let mut pos = 0;
                    while pos < n {
                        let end = if pos < switch {
                            switch.min(pos + 512)
                        } else {
                            n.min(pos + 512)
                        };
                        if pos == switch {
                            let mut p = c.params;
                            p.slot = PatternSlot::B;
                            c.set_params(&p);
                        }
                        let beats = pos as f64 * 120.0 / 60.0 / f64::from(SR);
                        c.sync(&Transport::playing_at(120.0, beats));
                        c.process_block(
                            &mut l[pos..end],
                            &mut r[pos..end],
                            &z[pos..end],
                            &z[pos..end],
                        );
                        pos = end;
                    }
                    // Skip the start-up (empty ring for Reverse / Smear).
                    let d = max_diff(&l[6_000..]);
                    worst = worst.max(d);
                    assert!(d < 0.05, "{a:?} glide {glide} offset {k}: jump {d}");
                }
            }
        }
        eprintln!("worst step {worst}");
    }
}
