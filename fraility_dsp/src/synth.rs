//! Stage 1A: the polyphonic chord synth + noise source of Fraility Synth.
//!
//! [`SynthSource`] renders two separate stereo buses into buffers allocated in
//! `initialize()`: the oscillators ("Dry Synth") and the noise generator
//! ("Raw Noise"). Their sum feeds Dirt 1, and the Drop Source switch picks one
//! of them as the Wall Engine's drop tap.
//!
//! Real-time contract (same as the engine): only `initialize()` allocates.
//! Voices live in a fixed array, the cross-mod path is sanitized, and every
//! recursive state is flushed of denormals.

use crate::util::{flush_denormal, lowpass_coeff, param01, param_range, sanitize, Smoother};
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

/// Fixed polyphony.
pub const MAX_VOICES: usize = 16;
/// Maximum unison sub-oscillators per oscillator.
pub const MAX_UNISON: usize = 7;
/// Fade-out length of a stolen voice.
pub const STEAL_FADE_MS: f32 = 3.0;

pub const ATTACK_RANGE_MS: (f32, f32) = (0.5, 10_000.0);
pub const DECAY_RANGE_MS: (f32, f32) = (1.0, 10_000.0);
pub const RELEASE_RANGE_MS: (f32, f32) = (1.0, 20_000.0);
pub const DETUNE_RANGE_CENTS: (f32, f32) = (0.0, 50.0);
pub const OCTAVE_RANGE: (i32, i32) = (-2, 2);
/// Peak cross-mod phase-modulation index, in radians.
pub const CROSS_MOD_MAX_RAD: f32 = 8.0;

const SMOOTH_MS: f32 = 20.0;
/// Control-rate frame: smoothed values that need transcendental maths
/// (detune ratios) are refreshed once per frame.
const FRAME: usize = 16;
const VOICE_GAIN: f32 = 0.25;
const NOISE_GAIN: f32 = 0.25;
/// Envelope level treated as silence when finishing a release.
const ENV_FLOOR: f32 = 1.0e-4;
/// ln(0.001): decay/release segments fall 60 dB over their set time.
const LN_MINUS_60DB: f32 = -6.907_755;
const UNISON_PAN_WIDTH: f32 = 0.9;
/// A unison count change fades each sub-oscillator's gain and pan over this.
const UNISON_FADE_MS: f32 = 20.0;
const CRACKLE_RATE_HZ: f32 = 120.0;
const CRACKLE_DECAY_MS: f32 = 0.4;
const HISS_HP_HZ: f32 = 3_000.0;
/// Cross-mod oscillator input is clamped to this before modulating.
const XMOD_LIMIT: f32 = 4.0;
/// Pitch bend range (each way) and its smoothing.
pub const BEND_RANGE_ST: f32 = 2.0;
const BEND_SMOOTH_MS: f32 = 15.0;
const WHEEL_SMOOTH_MS: f32 = 30.0;
/// Sub peak at full level and full voice amplitude.
const SUB_GAIN: f32 = 0.5;
/// Glide time constant when the lowest note changes, and the amplitude
/// follower's time constant.
const SUB_GLIDE_MS: f32 = 40.0;
const SUB_AMP_MS: f32 = 4.0;
/// The sub folds up an octave below this.
const SUB_MIN_HZ: f32 = 25.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Waveform {
    #[default]
    Saw,
    Square,
    Triangle,
    Sine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoiseMode {
    #[default]
    White,
    StaticCrackle,
    HarshHiss,
}

/// Which isolated bus a `Drop` step exposes on Fraility Synth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DropSource {
    #[default]
    DrySynth,
    RawNoise,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OscParams {
    pub waveform: Waveform,
    /// Octave switch, `-2..=2`.
    pub octave: i32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SynthParams {
    pub osc1: OscParams,
    pub osc2: OscParams,
    /// Osc 1/2 balance, `0` = Osc 1 only, `1` = Osc 2 only (equal power).
    pub osc_mix: f32,
    /// Oscillator bus level, `0..=1` (0 leaves pure noise).
    pub osc_level: f32,
    /// Unison sub-oscillators per oscillator, `1..=7`.
    pub unison_voices: u32,
    /// Unison spread, `0..=50` cents (outermost pair).
    pub unison_detune_cents: f32,
    /// Osc 1 -> Osc 2 phase modulation, `0..=1`.
    pub cross_mod: f32,
    /// Noise level, `0..=1`.
    pub noise_level: f32,
    pub noise_mode: NoiseMode,
    pub attack_ms: f32,
    pub decay_ms: f32,
    /// Sustain level, `0..=1`.
    pub sustain: f32,
    pub release_ms: f32,
    /// Longest release while set, also for voices already releasing: with
    /// Follow the old chord must not bleed into the next capture.
    pub release_cap_ms: Option<f32>,
    /// Sub level, `0..=1` (0 = off): a clean sine one octave below the
    /// lowest held note, on its own bus (see [`SynthSource::sub_bus`]).
    pub sub_level: f32,
}

impl Default for SynthParams {
    fn default() -> Self {
        Self {
            osc1: OscParams {
                waveform: Waveform::Saw,
                octave: 0,
            },
            osc2: OscParams {
                waveform: Waveform::Square,
                octave: -1,
            },
            osc_mix: 0.35,
            osc_level: 0.8,
            unison_voices: 5,
            unison_detune_cents: 18.0,
            cross_mod: 0.0,
            noise_level: 0.05,
            noise_mode: NoiseMode::White,
            attack_ms: 30.0,
            decay_ms: 800.0,
            sustain: 0.8,
            release_ms: 1_200.0,
            release_cap_ms: None,
            sub_level: 0.0,
        }
    }
}

/// Per-block envelope increments shared by all voices.
#[derive(Debug, Clone, Copy)]
struct EnvCoefs {
    attack_inc: f32,
    decay_coef: f32,
    sustain: f32,
    release_coef: f32,
}

impl EnvCoefs {
    fn new(p: &SynthParams, sr: f32) -> Self {
        let samples = |ms: f32, (lo, hi): (f32, f32), fallback: f32| {
            (param_range(ms, lo, hi, fallback) * 0.001 * sr).max(1.0)
        };
        let mut release = samples(p.release_ms, RELEASE_RANGE_MS, 500.0);
        if let Some(cap) = p.release_cap_ms {
            release = release.min(samples(cap, RELEASE_RANGE_MS, RELEASE_RANGE_MS.1));
        }
        Self {
            attack_inc: 1.0 / samples(p.attack_ms, ATTACK_RANGE_MS, 10.0),
            decay_coef: (LN_MINUS_60DB / samples(p.decay_ms, DECAY_RANGE_MS, 500.0)).exp(),
            sustain: param01(p.sustain),
            release_coef: (LN_MINUS_60DB / release).exp(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Idle,
    Attack,
    /// Decay towards the sustain level, then hold there.
    Decay,
    Release,
}

#[derive(Debug, Clone, Copy, Default)]
struct Envelope {
    stage: Stage,
    level: f32,
}

impl Envelope {
    #[inline]
    fn tick(&mut self, c: &EnvCoefs) -> f32 {
        match self.stage {
            Stage::Idle => {}
            Stage::Attack => {
                self.level += c.attack_inc;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                self.level = flush_denormal(c.sustain + (self.level - c.sustain) * c.decay_coef);
                if c.sustain <= 0.0 && self.level < ENV_FLOOR {
                    self.kill();
                }
            }
            Stage::Release => {
                self.level = flush_denormal(self.level * c.release_coef);
                if self.level < ENV_FLOOR {
                    self.kill();
                }
            }
        }
        self.level
    }

    fn kill(&mut self) {
        self.stage = Stage::Idle;
        self.level = 0.0;
    }
}

/// xorshift32 in `-1..1`.
#[derive(Debug, Clone, Copy)]
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(seed.max(1))
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    #[inline]
    fn bipolar(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (2.0 / (1u32 << 24) as f32) - 1.0
    }

    #[inline]
    fn unit(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / (1u32 << 24) as f32)
    }
}

/// Per-sample noise constants.
#[derive(Debug, Clone, Copy)]
struct NoiseCoefs {
    crackle_prob: f32,
    crackle_decay: f32,
    hiss_lp: f32,
}

/// One channel of the noise generator.
#[derive(Debug, Clone, Copy)]
struct NoiseGen {
    rng: Rng,
    crackle: f32,
    lp: f32,
}

impl NoiseGen {
    fn new(seed: u32) -> Self {
        Self {
            rng: Rng::new(seed),
            crackle: 0.0,
            lp: 0.0,
        }
    }

    #[inline]
    fn next(&mut self, mode: NoiseMode, c: &NoiseCoefs) -> f32 {
        let white = self.rng.bipolar();
        match mode {
            NoiseMode::White => white,
            NoiseMode::StaticCrackle => {
                // Sparse random-sign impulses with a very short decay over a
                // faint hiss bed: vinyl / broken-cable static.
                if self.rng.unit() < c.crackle_prob {
                    let amp = 0.4 + 0.6 * self.rng.unit();
                    self.crackle = if white >= 0.0 { amp } else { -amp } * 2.0;
                }
                self.crackle = flush_denormal(self.crackle * c.crackle_decay);
                self.crackle + 0.03 * white
            }
            NoiseMode::HarshHiss => {
                // High-passed white noise pushed into a hard ceiling.
                self.lp = flush_denormal(white + c.hiss_lp * (self.lp - white));
                ((white - self.lp) * 3.0).clamp(-1.0, 1.0)
            }
        }
    }
}

/// Everything a voice needs for one control frame.
#[derive(Debug, Clone, Copy)]
struct Frame {
    len: usize,
    /// Sub-oscillators to render (the active ones plus any fading out).
    unison: usize,
    ratios: [f32; MAX_UNISON],
    /// Per sub-oscillator (L, R) gain (unison norm times pan) at the frame
    /// start, and its per-sample increment while a count change fades.
    coef: [(f32, f32); MAX_UNISON],
    dcoef: [(f32, f32); MAX_UNISON],
    fading: bool,
    g1: [f32; FRAME],
    g2: [f32; FRAME],
    xmod: [f32; FRAME],
    osc_level: [f32; FRAME],
    noise_level: [f32; FRAME],
    /// Pitch bend as a frequency ratio for this frame.
    bend: f32,
}

#[derive(Debug, Clone, Copy)]
struct Voice {
    /// `None` when free.
    note: Option<u8>,
    velocity_gain: f32,
    /// Note-on order; lower is older.
    age: u64,
    env: Envelope,
    phase1: [f32; MAX_UNISON],
    phase2: [f32; MAX_UNISON],
    /// Gain of the steal fade-out (1 when not stealing).
    steal_gain: f32,
    stealing: bool,
    /// Note to start once the steal fade-out reaches zero.
    pending: Option<(u8, f32, u64)>,
    /// The pending note was released before it could start.
    pending_off: bool,
    /// Key released while the sustain pedal is down: keeps sounding until
    /// the pedal comes up (the same for a pending note).
    sustained: bool,
    pending_sustain: bool,
    rng: Rng,
    noise: [NoiseGen; 2],
}

impl Voice {
    fn new(index: usize) -> Self {
        let seed = 0x9E37_79B9_u32.wrapping_mul(index as u32 + 1);
        Self {
            note: None,
            velocity_gain: 0.0,
            age: 0,
            env: Envelope::default(),
            phase1: [0.0; MAX_UNISON],
            phase2: [0.0; MAX_UNISON],
            steal_gain: 1.0,
            stealing: false,
            pending: None,
            pending_off: false,
            sustained: false,
            pending_sustain: false,
            rng: Rng::new(seed),
            noise: [
                NoiseGen::new(seed ^ 0x1234_5678),
                NoiseGen::new(seed ^ 0x8765_4321),
            ],
        }
    }

    fn is_free(&self) -> bool {
        self.note.is_none()
    }

    fn start(&mut self, note: u8, velocity: f32, age: u64) {
        self.note = Some(note);
        self.velocity_gain = 0.3 + 0.7 * param01(velocity);
        self.age = age;
        self.env = Envelope {
            stage: Stage::Attack,
            level: 0.0,
        };
        for p in self.phase1.iter_mut().chain(self.phase2.iter_mut()) {
            *p = self.rng.unit();
        }
        self.steal_gain = 1.0;
        self.stealing = false;
        self.sustained = false;
    }

    /// Same note again: continue from the current output level, no phase
    /// reset. The envelope is rescaled so a new velocity does not step the
    /// amplitude. Below the new peak it re-attacks; above it (a softer
    /// re-strike) it glides down through the decay segment.
    fn retrigger(&mut self, velocity: f32, age: u64) {
        let gain = 0.3 + 0.7 * param01(velocity);
        if self.velocity_gain > 0.0 {
            // Bounded by 1 / 0.3: the gain ratio is at most that.
            self.env.level *= self.velocity_gain / gain;
        }
        self.velocity_gain = gain;
        self.age = age;
        self.env.stage = if self.env.level < 1.0 {
            Stage::Attack
        } else {
            Stage::Decay
        };
    }

    fn steal(&mut self, note: u8, velocity: f32, age: u64) {
        self.stealing = true;
        self.pending = Some((note, velocity, age));
        self.pending_off = false;
        self.pending_sustain = false;
    }

    fn release(&mut self) {
        if self.env.stage != Stage::Idle {
            self.env.stage = Stage::Release;
        }
    }

    fn free(&mut self) {
        self.note = None;
        self.env.kill();
        self.stealing = false;
        self.steal_gain = 1.0;
        self.pending = None;
        self.pending_off = false;
        self.sustained = false;
        self.pending_sustain = false;
    }

    /// Called when the steal fade reaches zero.
    fn finish_steal(&mut self) {
        let pending_off = self.pending_off;
        let pending_sustain = self.pending_sustain;
        match self.pending.take() {
            Some((note, velocity, age)) => {
                self.start(note, velocity, age);
                if pending_off {
                    self.release();
                } else {
                    self.sustained = pending_sustain;
                }
                self.pending_off = false;
                self.pending_sustain = false;
            }
            None => self.free(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render(
        &mut self,
        f: &Frame,
        p: &SynthParams,
        env_c: &EnvCoefs,
        noise_c: &NoiseCoefs,
        steal_step: f32,
        inv_sr: f32,
        out: [&mut [f32]; 4],
    ) {
        let Some(note) = self.note else {
            return;
        };
        let [osc_l, osc_r, noise_l, noise_r] = out;
        let base = 440.0 * ((note as f32 - 69.0) / 12.0).exp2() * f.bend;
        let oct = |o: &OscParams| {
            let (lo, hi) = OCTAVE_RANGE;
            (o.octave.clamp(lo, hi) as f32).exp2()
        };
        let (f1, f2) = (base * oct(&p.osc1), base * oct(&p.osc2));
        let n = f.unison;
        let mut dt1 = [0.0_f32; MAX_UNISON];
        let mut dt2 = [0.0_f32; MAX_UNISON];
        for u in 0..n {
            dt1[u] = (f1 * f.ratios[u] * inv_sr).min(0.45);
            dt2[u] = (f2 * f.ratios[u] * inv_sr).min(0.45);
        }
        let xmod_scale = CROSS_MOD_MAX_RAD / std::f32::consts::TAU;

        for j in 0..f.len {
            if self.stealing {
                self.steal_gain -= steal_step;
                if self.steal_gain <= 0.0 {
                    // The pending note starts on the next frame, so its
                    // pitch is computed fresh (not this frame's `dt`s).
                    self.finish_steal();
                    return;
                }
            }
            let env = self.env.tick(env_c);
            if self.env.stage == Stage::Idle {
                // A victim whose envelope ends mid-fade still hands over
                // its pending note.
                if self.stealing {
                    self.finish_steal();
                } else {
                    self.free();
                }
                return;
            }
            let amp = env * self.velocity_gain * self.steal_gain.max(0.0);

            let (mut l, mut r) = (0.0, 0.0);
            let xm = f.xmod[j] * xmod_scale;
            for u in 0..n {
                let p1 = self.phase1[u];
                let o1 = sanitize(wave(p.osc1.waveform, p1, dt1[u]), XMOD_LIMIT);
                self.phase1[u] = wrap(p1 + dt1[u]);
                let p2 = self.phase2[u];
                let o2 = wave(p.osc2.waveform, wrap(p2 + xm * o1), dt2[u]);
                self.phase2[u] = wrap(p2 + dt2[u]);
                let s = o1 * f.g1[j] + o2 * f.g2[j];
                let (mut cl, mut cr) = f.coef[u];
                if f.fading {
                    let (dl, dr) = f.dcoef[u];
                    let t = (j + 1) as f32;
                    cl += dl * t;
                    cr += dr * t;
                }
                l += s * cl;
                r += s * cr;
            }
            let osc_amp = amp * f.osc_level[j];
            if let (Some(ol), Some(or)) = (osc_l.get_mut(j), osc_r.get_mut(j)) {
                *ol += l * osc_amp;
                *or += r * osc_amp;
            }
            let noise_amp = amp * NOISE_GAIN * f.noise_level[j];
            let [gl, gr] = &mut self.noise;
            let (nl, nr) = (
                gl.next(p.noise_mode, noise_c),
                gr.next(p.noise_mode, noise_c),
            );
            if let (Some(dl), Some(dr)) = (noise_l.get_mut(j), noise_r.get_mut(j)) {
                *dl += nl * noise_amp;
                *dr += nr * noise_amp;
            }
        }
    }
}

/// Wraps a phase into `0..1`; non-finite phases restart at 0.
#[inline]
fn wrap(p: f32) -> f32 {
    let w = p - p.floor();
    if w.is_finite() && w < 1.0 {
        w
    } else {
        0.0
    }
}

/// PolyBLEP residual for a discontinuity at phase 0.
#[inline]
fn poly_blep(t: f32, dt: f32) -> f32 {
    if dt <= 0.0 {
        0.0
    } else if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

/// Fast sine of a phase in cycles (`0..1`), max error about 1e-3.
#[inline]
fn fast_sin(phase: f32) -> f32 {
    // Map to -0.5..0.5 cycles, then a parabola with one correction pass.
    let t = phase - 0.5;
    let y = -8.0 * t * (1.0 - 2.0 * t.abs());
    0.225 * (y * y.abs() - y) + y
}

#[inline]
fn wave(w: Waveform, p: f32, dt: f32) -> f32 {
    match w {
        Waveform::Saw => 2.0 * p - 1.0 - poly_blep(p, dt),
        Waveform::Square => {
            let naive = if p < 0.5 { 1.0 } else { -1.0 };
            naive + poly_blep(p, dt) - poly_blep(wrap(p + 0.5), dt)
        }
        Waveform::Triangle => 1.0 - 4.0 * (p - 0.5).abs(),
        Waveform::Sine => fast_sin(p),
    }
}

/// Unison spread position of sub-oscillator `u` of `n`, in `-1..=1`.
fn spread(u: usize, n: usize) -> f32 {
    if n <= 1 {
        0.0
    } else {
        u as f32 / (n - 1) as f32 * 2.0 - 1.0
    }
}

/// Per sub-oscillator gain/pan state shared by all voices, so a unison count
/// change fades slots in and out instead of stepping the level.
#[derive(Debug, Clone, Copy)]
struct UnisonFade {
    /// Stereo position (-1..1) of each slot; a fading-out slot keeps its own.
    spread: [f32; MAX_UNISON],
    coef: [(f32, f32); MAX_UNISON],
    /// Largest coefficient change per sample.
    step: f32,
    snap: bool,
}

impl Default for UnisonFade {
    fn default() -> Self {
        Self {
            spread: [0.0; MAX_UNISON],
            coef: [(0.0, 0.0); MAX_UNISON],
            step: 1.0,
            snap: true,
        }
    }
}

impl UnisonFade {
    /// Fills the frame's ratios and gains for `n` active slots and advances
    /// the fades by `len` samples.
    fn frame(&mut self, n: usize, detune: f32, len: usize, f: &mut Frame) {
        let norm = (2.0 / n.max(1) as f32).sqrt() * VOICE_GAIN;
        let max_move = self.step * len as f32;
        let inv_len = 1.0 / len.max(1) as f32;
        let mut count = 0;
        for u in 0..MAX_UNISON {
            let target = if u < n {
                self.spread[u] = spread(u, n);
                let angle = (self.spread[u] * UNISON_PAN_WIDTH + 1.0) * FRAC_PI_4;
                (norm * angle.cos(), norm * angle.sin())
            } else {
                (0.0, 0.0)
            };
            let cur = self.coef[u];
            let end = if self.snap {
                target
            } else {
                (
                    cur.0 + (target.0 - cur.0).clamp(-max_move, max_move),
                    cur.1 + (target.1 - cur.1).clamp(-max_move, max_move),
                )
            };
            f.ratios[u] = (self.spread[u] * detune / 1_200.0).exp2();
            if self.snap {
                f.coef[u] = end;
            } else {
                f.coef[u] = cur;
                f.dcoef[u] = ((end.0 - cur.0) * inv_len, (end.1 - cur.1) * inv_len);
                f.fading |= end != cur;
            }
            self.coef[u] = end;
            if cur != (0.0, 0.0) || end != (0.0, 0.0) {
                count = u + 1;
            }
        }
        self.snap = false;
        f.unison = count.max(1);
    }
}

#[derive(Debug, Clone)]
pub struct SynthSource {
    sample_rate: f32,
    max_block: usize,
    voices: [Voice; MAX_VOICES],
    next_age: u64,
    params: SynthParams,
    env: EnvCoefs,
    noise: NoiseCoefs,
    steal_step: f32,
    osc_mix: Smoother,
    osc_level: Smoother,
    detune: Smoother,
    cross_mod: Smoother,
    noise_level: Smoother,
    /// Pitch bend in semitones and mod wheel `0..=1`, smoothed.
    bend: Smoother,
    wheel: Smoother,
    /// Sustain pedal (CC64) down.
    pedal: bool,
    needs_snap: bool,
    unison: UnisonFade,
    /// `[osc L, osc R, noise L, noise R]`, each `max_block` long.
    buses: [Vec<f32>; 4],
    sub: Sub,
    sub_bus: Vec<f32>,
}

/// The sub oscillator: a phase-continuous sine whose log frequency glides
/// to one octave below the lowest held note, with the loudest voice's
/// amplitude.
#[derive(Debug, Clone)]
struct Sub {
    level: Smoother,
    phase: f32,
    /// log2 of the frequency (Hz), current and target.
    log_f: f32,
    target: f32,
    amp: f32,
    amp_target: f32,
    glide: f32,
    amp_coeff: f32,
}

impl Sub {
    /// Picks the frequency and amplitude targets from the voices (after a
    /// frame was rendered).
    fn follow(&mut self, voices: &[Voice; MAX_VOICES], octave: i32, bend: f32) {
        let held = |v: &&Voice| !v.is_free() && (v.stealing || v.env.stage != Stage::Release);
        let note_of = |v: &Voice| {
            if v.stealing {
                v.pending.map(|(n, _, _)| n).or(v.note)
            } else {
                v.note
            }
        };
        let lowest = voices
            .iter()
            .filter(held)
            .filter_map(note_of)
            .min()
            .or_else(|| voices.iter().filter_map(note_of).min());
        self.amp_target = voices
            .iter()
            .filter(|v| !v.is_free())
            .map(|v| v.env.level * v.velocity_gain * v.steal_gain.max(0.0))
            .fold(0.0, f32::max);
        if let Some(n) = lowest {
            let (lo, hi) = OCTAVE_RANGE;
            let mut hz = 440.0
                * ((f32::from(n) - 69.0) / 12.0 + octave.clamp(lo, hi) as f32 - 1.0).exp2()
                * bend;
            while hz < SUB_MIN_HZ {
                hz *= 2.0;
            }
            self.target = hz.log2();
            if self.amp < 1.0e-4 {
                // Silent: start on the new note instead of gliding to it.
                self.log_f = self.target;
            }
        }
    }

    fn render(&mut self, out: &mut [f32], inv_sr: f32) {
        for o in out.iter_mut() {
            let level = self.level.tick();
            self.amp =
                flush_denormal(self.amp_target + self.amp_coeff * (self.amp - self.amp_target));
            self.log_f = self.target + self.glide * (self.log_f - self.target);
            let dt = (self.log_f.exp2() * inv_sr).min(0.45);
            self.phase = wrap(self.phase + dt);
            let g = level * self.amp * SUB_GAIN;
            *o = if g > 0.0 {
                g * (std::f32::consts::TAU * self.phase).sin()
            } else {
                0.0
            };
        }
    }
}

impl Default for SynthSource {
    fn default() -> Self {
        Self::new()
    }
}

impl SynthSource {
    pub const DEFAULT_SAMPLE_RATE: f32 = 44_100.0;
    pub const DEFAULT_MAX_BLOCK: usize = 512;

    pub fn new() -> Self {
        let params = SynthParams::default();
        let mut s = Self {
            sample_rate: Self::DEFAULT_SAMPLE_RATE,
            max_block: Self::DEFAULT_MAX_BLOCK,
            voices: std::array::from_fn(Voice::new),
            next_age: 0,
            params,
            env: EnvCoefs::new(&params, Self::DEFAULT_SAMPLE_RATE),
            noise: NoiseCoefs {
                crackle_prob: 0.0,
                crackle_decay: 0.0,
                hiss_lp: 0.0,
            },
            steal_step: 1.0,
            osc_mix: Smoother::new(0.0),
            osc_level: Smoother::new(0.0),
            detune: Smoother::new(0.0),
            cross_mod: Smoother::new(0.0),
            noise_level: Smoother::new(0.0),
            bend: Smoother::new(0.0),
            wheel: Smoother::new(0.0),
            pedal: false,
            needs_snap: true,
            unison: UnisonFade::default(),
            buses: Default::default(),
            sub: Sub {
                level: Smoother::new(0.0),
                phase: 0.0,
                log_f: 0.0,
                target: 0.0,
                amp: 0.0,
                amp_target: 0.0,
                glide: 0.0,
                amp_coeff: 0.0,
            },
            sub_bus: Vec::new(),
        };
        s.initialize(Self::DEFAULT_SAMPLE_RATE, Self::DEFAULT_MAX_BLOCK);
        s
    }

    /// Not real-time safe: allocates the bus buffers.
    pub fn initialize(&mut self, sample_rate: f32, max_block: usize) {
        self.sample_rate = if sample_rate.is_finite() && sample_rate >= 1_000.0 {
            sample_rate.min(1_536_000.0)
        } else {
            Self::DEFAULT_SAMPLE_RATE
        };
        self.max_block = max_block.clamp(1, 1 << 16);
        let sr = self.sample_rate;
        for bus in self.buses.iter_mut() {
            *bus = vec![0.0; self.max_block];
        }
        self.sub_bus = vec![0.0; self.max_block];
        self.sub.level.set_time(SMOOTH_MS, sr);
        self.sub.glide = crate::util::time_coeff(SUB_GLIDE_MS, sr);
        self.sub.amp_coeff = crate::util::time_coeff(SUB_AMP_MS, sr);
        for s in [
            &mut self.osc_mix,
            &mut self.osc_level,
            &mut self.detune,
            &mut self.cross_mod,
            &mut self.noise_level,
        ] {
            s.set_time(SMOOTH_MS, sr);
        }
        self.bend.set_time(BEND_SMOOTH_MS, sr);
        self.wheel.set_time(WHEEL_SMOOTH_MS, sr);
        self.noise = NoiseCoefs {
            crackle_prob: CRACKLE_RATE_HZ / sr,
            crackle_decay: (-1.0 / (CRACKLE_DECAY_MS * 0.001 * sr)).exp(),
            hiss_lp: lowpass_coeff(HISS_HP_HZ, sr),
        };
        self.steal_step = 1.0 / (STEAL_FADE_MS * 0.001 * sr).max(1.0);
        self.unison.step = VOICE_GAIN / (UNISON_FADE_MS * 0.001 * sr).max(1.0);
        self.env = EnvCoefs::new(&self.params, sr);
        self.reset();
    }

    /// Kills every voice and clears all state (the pedal comes up; bend and
    /// mod wheel keep their positions, as the controller has not moved).
    pub fn reset(&mut self) {
        self.voices = std::array::from_fn(Voice::new);
        self.next_age = 0;
        self.pedal = false;
        self.bend.snap_to_target();
        self.wheel.snap_to_target();
        self.unison.snap = true;
        for bus in self.buses.iter_mut() {
            bus.fill(0.0);
        }
        self.sub_bus.fill(0.0);
        self.sub.phase = 0.0;
        self.sub.amp = 0.0;
        self.sub.amp_target = 0.0;
        self.needs_snap = true;
    }

    pub fn max_block(&self) -> usize {
        self.max_block
    }

    /// Call once per block before rendering.
    pub fn set_params(&mut self, p: &SynthParams) {
        self.params = *p;
        self.params.unison_voices = p.unison_voices.clamp(1, MAX_UNISON as u32);
        self.env = EnvCoefs::new(p, self.sample_rate);
        let (dlo, dhi) = DETUNE_RANGE_CENTS;
        self.osc_mix.set_target(param01(p.osc_mix));
        self.osc_level.set_target(param01(p.osc_level));
        self.detune
            .set_target(param_range(p.unison_detune_cents, dlo, dhi, 0.0));
        self.cross_mod.set_target(param01(p.cross_mod));
        self.noise_level.set_target(param01(p.noise_level));
        self.sub.level.set_target(param01(p.sub_level));
        if self.needs_snap {
            self.sub.level.snap_to_target();
            self.needs_snap = false;
            for s in [
                &mut self.osc_mix,
                &mut self.osc_level,
                &mut self.detune,
                &mut self.cross_mod,
                &mut self.noise_level,
            ] {
                s.snap_to_target();
            }
        }
    }

    /// Starts a note. Velocity `<= 0` is treated as a note-off.
    pub fn note_on(&mut self, note: u8, velocity: f32) {
        if velocity.is_nan() || velocity <= 0.0 {
            self.note_off(note);
            return;
        }
        let age = self.next_age;
        self.next_age += 1;

        // 1. The same note still sounding: retrigger it in place.
        if let Some(v) = self
            .voices
            .iter_mut()
            .find(|v| v.note == Some(note) && !v.stealing)
        {
            // A re-strike (also of a note the pedal holds) is held by the key.
            v.retrigger(velocity, age);
            v.sustained = false;
            return;
        }
        // 2. A free voice.
        if let Some(v) = self.voices.iter_mut().find(|v| v.is_free()) {
            v.start(note, velocity, age);
            return;
        }
        // 3. Steal the oldest releasing voice, else the oldest one the pedal
        //    holds, else the oldest voice, else replace the pending note of
        //    the oldest voice already fading out.
        let oldest = |keep: fn(&Voice) -> bool, want_stealing: bool| {
            self.voices
                .iter()
                .enumerate()
                .filter(|(_, v)| v.stealing == want_stealing && keep(v))
                .min_by_key(|(_, v)| v.age)
                .map(|(i, _)| i)
        };
        let victim = oldest(|v| v.env.stage == Stage::Release, false)
            .or_else(|| oldest(|v| v.sustained, false))
            .or_else(|| oldest(|_| true, false))
            .or_else(|| oldest(|_| true, true));
        if let Some(v) = victim.and_then(|i| self.voices.get_mut(i)) {
            v.steal(note, velocity, age);
        }
    }

    /// Key up. With the sustain pedal down the note keeps sounding until
    /// the pedal comes up.
    pub fn note_off(&mut self, note: u8) {
        let pedal = self.pedal;
        for v in self.voices.iter_mut() {
            if v.stealing {
                if matches!(v.pending, Some((n, _, _)) if n == note) {
                    if pedal {
                        v.pending_sustain = true;
                    } else {
                        v.pending_off = true;
                    }
                }
            } else if v.note == Some(note) {
                if pedal && v.env.stage != Stage::Release {
                    v.sustained = true;
                } else {
                    v.release();
                }
            }
        }
    }

    /// Sustain pedal (CC64). Pedal up releases every note it was holding.
    pub fn set_sustain(&mut self, down: bool) {
        if down == self.pedal {
            return;
        }
        self.pedal = down;
        if down {
            return;
        }
        for v in self.voices.iter_mut() {
            if v.sustained && !v.stealing {
                v.sustained = false;
                v.release();
            }
            if v.stealing && v.pending_sustain {
                v.pending_sustain = false;
                v.pending_off = true;
            }
        }
    }

    pub fn sustain(&self) -> bool {
        self.pedal
    }

    /// Pitch bend, `0..=1` with 0.5 at rest (nih-plug's normalized value):
    /// ±2 semitones, smoothed.
    pub fn pitch_bend(&mut self, value: f32) {
        if value.is_finite() {
            self.bend
                .set_target((value.clamp(0.0, 1.0) - 0.5) * 2.0 * BEND_RANGE_ST);
        }
    }

    /// Mod wheel (CC1), `0..=1`.
    pub fn set_mod_wheel(&mut self, value: f32) {
        self.wheel.set_target(param01(value));
    }

    /// The smoothed mod wheel position (exactly 0 at rest).
    pub fn mod_wheel(&self) -> f32 {
        self.wheel.value()
    }

    /// All Sound Off (CC120): every voice fades out within the 3 ms steal
    /// fade, held and pending notes included.
    pub fn all_sound_off(&mut self) {
        for v in self.voices.iter_mut().filter(|v| !v.is_free()) {
            v.stealing = true;
            v.pending = None;
            v.pending_off = false;
            v.pending_sustain = false;
            v.sustained = false;
        }
    }

    /// Hard-stops a note (host choke).
    pub fn choke(&mut self, note: u8) {
        for v in self.voices.iter_mut() {
            if v.note == Some(note) && !v.stealing {
                v.free();
            } else if v.stealing && matches!(v.pending, Some((n, _, _)) if n == note) {
                v.pending = None;
            }
        }
    }

    /// Releases every voice (All Notes Off, CC123), also the ones the pedal
    /// holds.
    pub fn all_notes_off(&mut self) {
        for v in self.voices.iter_mut() {
            v.sustained = false;
            if v.stealing {
                v.pending_sustain = false;
                v.pending_off = true;
            } else {
                v.release();
            }
        }
    }

    /// Number of voices currently producing sound (including fading ones).
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| !v.is_free()).count()
    }

    /// Notes the voices are currently playing (a stealing voice reports its
    /// pending note), in voice order.
    pub fn sounding_notes(&self) -> impl Iterator<Item = u8> + '_ {
        self.voices.iter().filter_map(|v| {
            if v.stealing {
                v.pending.map(|(n, _, _)| n)
            } else {
                v.note
            }
        })
    }

    /// Renders samples `start..end` of the current block into the buses
    /// (overwriting them). `end` is clamped to `max_block`.
    pub fn render(&mut self, start: usize, end: usize) {
        let end = end.min(self.max_block);
        if start >= end {
            return;
        }
        let inv_sr = 1.0 / self.sample_rate;
        let p = self.params;
        let env_c = self.env;
        let noise_c = self.noise;
        let steal_step = self.steal_step;
        let unison = p.unison_voices.clamp(1, MAX_UNISON as u32) as usize;
        let [bus_osc_l, bus_osc_r, bus_noise_l, bus_noise_r] = &mut self.buses;

        let mut pos = start;
        while pos < end {
            let len = (end - pos).min(FRAME);
            let range = pos..pos + len;
            let (Some(ol), Some(or), Some(nl), Some(nr)) = (
                bus_osc_l.get_mut(range.clone()),
                bus_osc_r.get_mut(range.clone()),
                bus_noise_l.get_mut(range.clone()),
                bus_noise_r.get_mut(range),
            ) else {
                return;
            };
            for b in [&mut *ol, &mut *or, &mut *nl, &mut *nr] {
                b.fill(0.0);
            }

            let detune = self.detune.value();
            let mut frame = Frame {
                len,
                unison,
                ratios: [1.0; MAX_UNISON],
                coef: [(0.0, 0.0); MAX_UNISON],
                dcoef: [(0.0, 0.0); MAX_UNISON],
                fading: false,
                g1: [0.0; FRAME],
                g2: [0.0; FRAME],
                xmod: [0.0; FRAME],
                osc_level: [0.0; FRAME],
                noise_level: [0.0; FRAME],
                bend: 1.0,
            };
            self.unison.frame(unison, detune, len, &mut frame);
            for j in 0..len {
                let m = self.osc_mix.tick() * FRAC_PI_2;
                frame.g1[j] = m.cos();
                frame.g2[j] = m.sin();
                frame.xmod[j] = self.cross_mod.tick();
                frame.osc_level[j] = self.osc_level.tick();
                frame.noise_level[j] = self.noise_level.tick();
                self.detune.tick();
                self.wheel.tick();
            }
            // The bend moves once per frame (about 0.3 ms): smooth enough.
            let st = self.bend.value();
            frame.bend = if st == 0.0 { 1.0 } else { (st / 12.0).exp2() };
            for _ in 0..len {
                self.bend.tick();
            }

            for v in self.voices.iter_mut() {
                v.render(
                    &frame,
                    &p,
                    &env_c,
                    &noise_c,
                    steal_step,
                    inv_sr,
                    [&mut *ol, &mut *or, &mut *nl, &mut *nr],
                );
            }
            let sub = &mut self.sub;
            if let Some(out) = self.sub_bus.get_mut(pos..pos + len) {
                if sub.level.value() > 0.0 || sub.level.target() > 0.0 {
                    sub.follow(&self.voices, p.osc1.octave, frame.bend);
                    sub.render(out, inv_sr);
                } else {
                    out.fill(0.0);
                    sub.amp = 0.0;
                }
            }
            pos += len;
        }
    }

    /// The oscillator ("Dry Synth") bus for the first `len` samples.
    pub fn osc_bus(&self, len: usize) -> (&[f32], &[f32]) {
        let [l, r, _, _] = &self.buses;
        (head(l, len), head(r, len))
    }

    /// The noise ("Raw Noise") bus for the first `len` samples.
    pub fn noise_bus(&self, len: usize) -> (&[f32], &[f32]) {
        let [_, _, l, r] = &self.buses;
        (head(l, len), head(r, len))
    }

    /// The sub bus (mono, before any wall stage) for the first `len` samples.
    pub fn sub_bus(&self, len: usize) -> &[f32] {
        head(&self.sub_bus, len)
    }

    /// The drop tap selected by the Drop Source switch.
    pub fn drop_tap(&self, source: DropSource, len: usize) -> (&[f32], &[f32]) {
        match source {
            DropSource::DrySynth => self.osc_bus(len),
            DropSource::RawNoise => self.noise_bus(len),
        }
    }

    /// Writes osc + noise (the signal into Dirt 1) for the first
    /// `min(left.len(), right.len(), max_block)` samples.
    pub fn mix_into(&self, left: &mut [f32], right: &mut [f32]) {
        let [osc_l, osc_r, noise_l, noise_r] = &self.buses;
        for (out, (a, b)) in [(left, (osc_l, noise_l)), (right, (osc_r, noise_r))] {
            for ((o, x), y) in out.iter_mut().zip(a.iter()).zip(b.iter()) {
                *o = x + y;
            }
        }
    }
}

#[inline]
fn head(buf: &[f32], len: usize) -> &[f32] {
    buf.get(..len).unwrap_or(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{EngineParams, PocketParams, StepMode, Transport, STEPS};
    use crate::test_util::{peak, rms, SR};
    use crate::WallEngine;

    fn source(max_block: usize, p: &SynthParams) -> SynthSource {
        let mut s = SynthSource::new();
        s.initialize(SR, max_block);
        s.set_params(p);
        s
    }

    /// Renders `n` samples in `block`-sized chunks; returns (osc L, noise L, mix L).
    fn render(s: &mut SynthSource, p: &SynthParams, n: usize, block: usize) -> [Vec<f32>; 3] {
        let mut out = [vec![], vec![], vec![]];
        let mut pos = 0;
        while pos < n {
            let len = block.min(n - pos);
            s.set_params(p);
            s.render(0, len);
            out[0].extend_from_slice(s.osc_bus(len).0);
            out[1].extend_from_slice(s.noise_bus(len).0);
            let (mut l, mut r) = (vec![0.0; len], vec![0.0; len]);
            s.mix_into(&mut l, &mut r);
            out[2].extend_from_slice(&l);
            pos += len;
        }
        out
    }

    fn sine_pad() -> SynthParams {
        SynthParams {
            osc1: OscParams {
                waveform: Waveform::Sine,
                octave: 0,
            },
            osc2: OscParams {
                waveform: Waveform::Sine,
                octave: 0,
            },
            unison_voices: 1,
            noise_level: 0.0,
            attack_ms: 5.0,
            sustain: 1.0,
            ..SynthParams::default()
        }
    }

    fn quick_release() -> SynthParams {
        SynthParams {
            release_ms: 20.0,
            ..sine_pad()
        }
    }

    /// RMS of the osc bus over the next `seconds`.
    fn level(s: &mut SynthSource, p: &SynthParams, seconds: f32) -> f32 {
        rms(&render(s, p, (seconds * SR) as usize, 64)[0])
    }

    /// CC64: released keys ring on until the pedal comes up; a re-strike
    /// reuses the voice; pedal up releases everything it held.
    #[test]
    fn sustain_pedal_holds_released_keys() {
        let p = quick_release();
        let mut s = source(256, &p);
        s.set_sustain(true);
        s.note_on(60, 0.8);
        s.note_on(64, 0.8);
        level(&mut s, &p, 0.1);
        s.note_off(60);
        s.note_off(64);
        assert!(level(&mut s, &p, 0.5) > 0.05, "pedal did not hold");
        for _ in 0..3 {
            s.note_on(60, 0.8);
            level(&mut s, &p, 0.05);
            s.note_off(60);
        }
        assert_eq!(s.active_voices(), 2, "re-strikes stack voices");
        s.set_sustain(false);
        level(&mut s, &p, 0.3);
        assert_eq!(s.active_voices(), 0, "pedal up did not release");
        // A key still down when the pedal comes up keeps sounding.
        s.set_sustain(true);
        s.note_on(67, 0.8);
        s.set_sustain(false);
        assert!(level(&mut s, &p, 0.3) > 0.05);
    }

    /// Stealing takes pedal-held notes before keys that are down, and a
    /// stolen voice's pending note released under the pedal still sustains.
    #[test]
    fn stealing_prefers_pedal_held_notes() {
        let p = quick_release();
        let mut s = source(256, &p);
        s.set_sustain(true);
        for n in 40..48 {
            s.note_on(n, 0.8);
            s.note_off(n); // held by the pedal
        }
        for n in 60..68 {
            s.note_on(n, 0.8); // keys down
        }
        level(&mut s, &p, 0.05);
        s.note_on(80, 0.8);
        s.note_off(80); // released while its steal fade runs
        level(&mut s, &p, 0.2);
        let notes: Vec<u8> = s.sounding_notes().collect();
        assert!((60..68).all(|n| notes.contains(&n)), "{notes:?}");
        assert!(!notes.contains(&40) && notes.contains(&80), "{notes:?}");
        s.set_sustain(false);
        level(&mut s, &p, 0.3);
        let mut left: Vec<u8> = s.sounding_notes().collect();
        left.sort_unstable();
        assert_eq!(left, (60..68).collect::<Vec<u8>>());
    }

    /// Frequency (Hz) from the zero crossings of `y`.
    fn freq(y: &[f32]) -> f32 {
        let ups: Vec<usize> = (1..y.len())
            .filter(|&i| y[i - 1] < 0.0 && y[i] >= 0.0)
            .collect();
        let (a, b) = (ups[0], ups[ups.len() - 1]);
        (ups.len() - 1) as f32 * SR / (b - a) as f32
    }

    /// Pitch bend: ±2 semitones, gliding over about 15 ms.
    #[test]
    fn pitch_bend_is_two_semitones_and_smoothed() {
        let p = sine_pad();
        let mut s = source(64, &p);
        s.note_on(69, 0.8);
        render(&mut s, &p, 4_800, 64);
        s.pitch_bend(1.0);
        let y = render(&mut s, &p, 24_000, 64)[0].clone();
        let early = freq(&y[..240]);
        let late = freq(&y[12_000..]);
        let want = 440.0 * 2.0_f32.powf(2.0 / 12.0);
        assert!((late / want - 1.0).abs() < 0.002, "{late} Hz");
        assert!(early < want - 5.0, "bend jumped: {early} Hz");
        s.pitch_bend(0.0);
        let y = render(&mut s, &p, 24_000, 64)[0].clone();
        let down = freq(&y[12_000..]);
        assert!((down / (440.0 * 2.0_f32.powf(-2.0 / 12.0)) - 1.0).abs() < 0.002);
    }

    /// CC120 silences within a few ms; CC123 releases, also pedal-held notes;
    /// the mod wheel glides and rests at exactly 0.
    #[test]
    fn all_sound_off_all_notes_off_and_mod_wheel() {
        let p = quick_release();
        let mut s = source(64, &p);
        s.set_sustain(true);
        for n in [48, 52, 55] {
            s.note_on(n, 0.8);
        }
        s.note_off(48);
        level(&mut s, &p, 0.05);
        s.all_notes_off();
        level(&mut s, &p, 0.3);
        assert_eq!(s.active_voices(), 0);
        for n in [48, 52, 55] {
            s.note_on(n, 0.8);
        }
        level(&mut s, &p, 0.05);
        s.all_sound_off();
        level(&mut s, &p, 0.005);
        assert_eq!(s.active_voices(), 0);

        s.set_mod_wheel(1.0);
        render(&mut s, &p, 64, 64);
        let w = s.mod_wheel();
        assert!(w > 0.0 && w < 0.2, "{w}");
        render(&mut s, &p, 24_000, 64);
        assert!(s.mod_wheel() > 0.999);
        s.set_mod_wheel(0.0);
        render(&mut s, &p, 24_000, 64);
        assert_eq!(s.mod_wheel(), 0.0);
    }

    fn sub_out(s: &mut SynthSource, p: &SynthParams, n: usize) -> Vec<f32> {
        let mut out = Vec::new();
        for _ in 0..n / 64 {
            s.set_params(p);
            s.render(0, 64);
            out.extend_from_slice(s.sub_bus(64));
        }
        out
    }

    /// The sub: an octave below the lowest held note, gliding (no clicks)
    /// when that note changes, silent and free when off.
    #[test]
    fn sub_follows_the_lowest_held_note() {
        let p = SynthParams {
            sub_level: 1.0,
            ..sine_pad()
        };
        let mut s = source(64, &p);
        assert!(sub_out(&mut s, &p, 4_800).iter().all(|v| *v == 0.0));
        s.note_on(60, 0.8);
        s.note_on(48, 0.8);
        let y = sub_out(&mut s, &p, 24_000);
        let hz = |n: f32| 440.0 * ((n - 69.0) / 12.0 - 1.0).exp2();
        assert!((freq(&y[9_600..]) / hz(48.0) - 1.0).abs() < 0.003);
        s.note_off(48);
        let glide = sub_out(&mut s, &p, 24_000);
        let f = freq(&glide[12_000..]);
        assert!((f / hz(60.0) - 1.0).abs() < 0.003, "{f} Hz");
        // A clean sine's second difference is A w^2; the glide stays under
        // the settled value at the new pitch (no corner, no jump).
        let d2 = |y: &[f32]| {
            y.windows(3)
                .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
                .fold(0.0, f32::max)
        };
        assert!(d2(&glide[..9_600]) <= 1.02 * d2(&glide[12_000..]));
        assert!(peak(&glide) < 0.5 && peak(&glide) > 0.3);
        // Osc 1's octave moves the sub with it.
        let low = SynthParams {
            osc1: OscParams {
                octave: -1,
                ..p.osc1
            },
            ..p
        };
        let y = sub_out(&mut s, &low, 24_000);
        assert!((freq(&y[12_000..]) / hz(48.0) - 1.0).abs() < 0.003);
        // Off: exact zeros once the level has faded.
        let off = SynthParams {
            sub_level: 0.0,
            ..p
        };
        let y = sub_out(&mut s, &off, 24_000);
        assert!(y[19_200..].iter().all(|v| *v == 0.0));
    }

    /// Output RMS (last 2 s of 4) of the default patch playing a chord
    /// through every step in `mode`, Dry Synth as the drop tap.
    fn default_patch_level(mode: StepMode, trim_db: f32) -> f32 {
        let p = SynthParams::default();
        let mut s = source(512, &p);
        let mut e = WallEngine::new();
        e.initialize(SR, 512);
        let mut ep = EngineParams::default();
        ep.chop.patterns[0] = [crate::params::Step::of(mode); STEPS];
        ep.drop_trim_db = trim_db;
        for n in [45, 57, 60, 64, 71] {
            s.note_on(n, 0.8);
        }
        let mut out = Vec::new();
        for k in 0..(4 * SR as usize / 512) {
            s.set_params(&p);
            s.render(0, 512);
            let (mut l, mut r) = (vec![0.0; 512], vec![0.0; 512]);
            s.mix_into(&mut l, &mut r);
            let tap = s.drop_tap(DropSource::DrySynth, 512);
            let beats = (k * 512) as f64 * 2.0 / SR as f64;
            e.process_block(
                &mut l,
                &mut r,
                Some(tap),
                &ep,
                &Transport::playing_at(120.0, beats),
            );
            out.extend_from_slice(&l);
        }
        rms(&out[2 * SR as usize..])
    }

    /// Drop Trim: the new-instance default puts Dry Synth drops near the
    /// wall (untrimmed they were 5.9 dB louder).
    #[test]
    fn default_drop_trim_puts_dry_synth_drops_near_the_wall() {
        let wall = default_patch_level(StepMode::FullWall, 0.0);
        let db = |trim| 20.0 * (default_patch_level(StepMode::Drop, trim) / wall).log10();
        let (old, new) = (db(0.0), db(EngineParams::default().drop_trim_db));
        eprintln!("drop over wall: untrimmed {old:.1} dB, default trim {new:.1} dB");
        assert!(old > 4.0, "{old:.1} dB");
        assert!(new.abs() < 1.0, "{new:.1} dB");
        let up = db(24.0);
        // (+24 dB runs into the safety limiter.)
        assert!(up > old + 3.0, "trim +24 dB: {up:.1} dB");
    }

    /// Fault 6: changing the unison count on a held note crossfades.
    #[test]
    fn unison_count_change_on_a_held_note_does_not_click() {
        // Second difference: a level step shows up, a 55 Hz sine barely does.
        let max_jump = |x: &[f32]| {
            x.windows(3)
                .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
                .fold(0.0_f32, f32::max)
        };
        let mut p = SynthParams {
            unison_voices: 5,
            unison_detune_cents: 18.0,
            ..sine_pad()
        };
        let mut s = source(256, &p);
        s.note_on(33, 0.9);
        let settle = render(&mut s, &p, 9_600, 256);
        let baseline = max_jump(&settle[0][4_800..]);
        let mut worst = 0.0_f32;
        for n in [2, 7, 1, 3, 6, 1, 7] {
            p.unison_voices = n;
            let out = render(&mut s, &p, 4_800, 256);
            worst = worst.max(max_jump(&out[0]));
        }
        // A hard step (the old behaviour) measures 0.011 here; the 20 ms
        // ramps leave only their corners (about 0.0002).
        assert!(
            worst < 0.001,
            "jump {worst:.6} against baseline {baseline:.6}"
        );
    }

    #[test]
    fn sixteen_notes_use_sixteen_voices() {
        let p = sine_pad();
        let mut s = source(256, &p);
        for n in 40..56 {
            s.note_on(n, 0.8);
        }
        assert_eq!(s.active_voices(), 16);
        let mut notes: Vec<u8> = s.sounding_notes().collect();
        notes.sort();
        assert_eq!(notes, (40..56).collect::<Vec<_>>());
    }

    #[test]
    fn seventeenth_note_steals_oldest_releasing_voice_first() {
        let p = sine_pad();
        let mut s = source(256, &p);
        for n in 40..56 {
            s.note_on(n, 0.8);
        }
        render(&mut s, &p, 2_000, 256);
        // Release two notes; the older one (42) is stolen, not the oldest overall (40).
        s.note_off(45);
        s.note_off(42);
        s.note_on(60, 0.8);
        render(&mut s, &p, 1_000, 256);
        let notes: Vec<u8> = s.sounding_notes().collect();
        assert!(notes.contains(&60) && !notes.contains(&42), "{notes:?}");
        assert!(notes.contains(&40) && notes.contains(&45));

        // No releasing voices left (45 still releases, so steal it next)...
        s.note_on(61, 0.8);
        render(&mut s, &p, 1_000, 256);
        let notes: Vec<u8> = s.sounding_notes().collect();
        assert!(notes.contains(&61) && !notes.contains(&45), "{notes:?}");
        // ...then the oldest held note (40).
        s.note_on(62, 0.8);
        render(&mut s, &p, 1_000, 256);
        let notes: Vec<u8> = s.sounding_notes().collect();
        assert!(notes.contains(&62) && !notes.contains(&40), "{notes:?}");
        assert_eq!(s.active_voices(), 16);
    }

    #[test]
    fn retriggering_a_note_reuses_its_voice() {
        let p = sine_pad();
        let mut s = source(256, &p);
        s.note_on(48, 0.8);
        render(&mut s, &p, 1_000, 256);
        s.note_off(48);
        render(&mut s, &p, 100, 256);
        s.note_on(48, 0.5);
        s.note_on(48, 0.9);
        assert_eq!(s.active_voices(), 1);
        assert_eq!(s.sounding_notes().collect::<Vec<_>>(), vec![48]);
    }

    #[test]
    fn released_voices_free_themselves() {
        let p = SynthParams {
            release_ms: 50.0,
            ..sine_pad()
        };
        let mut s = source(256, &p);
        s.note_on(48, 1.0);
        s.note_on(52, 1.0);
        render(&mut s, &p, 2_000, 256);
        s.all_notes_off();
        // -80 dB at 4/3 of the 50 ms release: gone well within 100 ms.
        let out = render(&mut s, &p, (0.1 * SR) as usize, 256);
        assert_eq!(s.active_voices(), 0);
        assert!(peak(&out[2][out[2].len() - 256..]) == 0.0);
    }

    #[test]
    fn zero_sustain_frees_after_decay() {
        let p = SynthParams {
            sustain: 0.0,
            decay_ms: 20.0,
            ..sine_pad()
        };
        let mut s = source(256, &p);
        s.note_on(48, 1.0);
        render(&mut s, &p, (0.1 * SR) as usize, 256);
        assert_eq!(s.active_voices(), 0);
    }

    #[test]
    fn voice_stealing_does_not_click() {
        let p = SynthParams {
            unison_voices: 1,
            ..sine_pad()
        };
        let mut s = source(128, &p);
        for n in 30..46 {
            s.note_on(n, 1.0);
        }
        let mut out = render(&mut s, &p, 4_800, 128)[2].clone();
        // Steal a full-level held voice mid-waveform.
        s.note_on(70, 1.0);
        out.extend(render(&mut s, &p, 4_800, 128)[2].clone());
        let max_step = out
            .windows(2)
            .skip(1_000)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0_f32, f32::max);
        // Measured: ~0.015 with the 3 ms fade, ~0.13 with a hard cut.
        assert!(max_step < 0.05, "{max_step}");
        assert!(s.sounding_notes().any(|n| n == 70));
    }

    #[test]
    fn steal_survives_the_victim_finishing_its_release_mid_fade() {
        let p = SynthParams {
            release_ms: 1.0,
            ..sine_pad()
        };
        let mut s = source(256, &p);
        for n in 40..56 {
            s.note_on(n, 1.0);
        }
        render(&mut s, &p, 2_000, 256);
        s.note_off(40);
        render(&mut s, &p, 40, 256);
        // Voice 40 is releasing (1 ms) and gets stolen; its envelope ends
        // before the 3 ms fade does.
        s.note_on(70, 1.0);
        render(&mut s, &p, 1_000, 256);
        assert!(s.sounding_notes().any(|n| n == 70));
        assert_eq!(s.active_voices(), 16);
    }

    #[test]
    fn retrigger_at_a_new_velocity_does_not_step_the_level() {
        let p = SynthParams {
            unison_voices: 1,
            release_ms: 2_000.0,
            ..sine_pad()
        };
        let mut s = source(64, &p);
        s.note_on(40, 1.0);
        let mut out = render(&mut s, &p, 4_800, 64)[2].clone();
        s.note_off(40);
        out.extend(render(&mut s, &p, 2_400, 64)[2].clone());
        s.note_on(40, 0.0001);
        out.extend(render(&mut s, &p, 2_400, 64)[2].clone());
        let max_step = out
            .windows(2)
            .skip(100)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_step < 0.01, "{max_step}");
    }

    #[test]
    fn note_released_while_its_steal_is_pending_still_releases() {
        let p = sine_pad();
        let mut s = source(256, &p);
        for n in 40..56 {
            s.note_on(n, 1.0);
        }
        s.note_on(70, 1.0);
        s.note_off(70);
        render(&mut s, &p, (2.0 * SR) as usize, 256);
        // Default release (1.2 s) has finished: only the 15 held notes remain.
        assert_eq!(s.active_voices(), 15);
        assert!(!s.sounding_notes().any(|n| n == 70));
    }

    #[test]
    fn buses_are_isolated() {
        // Osc level 0: the osc bus is silent, the noise bus is not.
        let p = SynthParams {
            osc_level: 0.0,
            noise_level: 1.0,
            ..SynthParams::default()
        };
        let mut s = source(256, &p);
        s.note_on(48, 1.0);
        let out = render(&mut s, &p, 4_800, 256);
        assert_eq!(peak(&out[0]), 0.0);
        assert!(rms(&out[1]) > 0.01);

        // Noise level 0: the noise bus is silent, the osc bus is not.
        let p = SynthParams {
            noise_level: 0.0,
            ..SynthParams::default()
        };
        let mut s = source(256, &p);
        s.note_on(48, 1.0);
        let out = render(&mut s, &p, 4_800, 256);
        assert_eq!(peak(&out[1]), 0.0);
        assert!(rms(&out[0]) > 0.01);
        // The mix is the sum of both buses.
        assert_eq!(out[2], out[0]);
    }

    #[test]
    fn every_noise_mode_is_bounded_and_distinct() {
        let mut levels = vec![];
        for mode in [
            NoiseMode::White,
            NoiseMode::StaticCrackle,
            NoiseMode::HarshHiss,
        ] {
            let p = SynthParams {
                osc_level: 0.0,
                noise_level: 1.0,
                noise_mode: mode,
                attack_ms: 0.5,
                sustain: 1.0,
                ..SynthParams::default()
            };
            let mut s = source(256, &p);
            s.note_on(60, 1.0);
            let out = render(&mut s, &p, SR as usize, 256);
            assert!(out[1].iter().all(|v| v.is_finite() && v.abs() <= 1.0));
            levels.push(rms(&out[1][4_800..]));
        }
        // Crackle is sparse: far less energy than continuous white noise.
        assert!(levels[1] < 0.5 * levels[0], "{levels:?}");
        assert!(levels.iter().all(|l| *l > 0.001), "{levels:?}");
    }

    #[test]
    fn extreme_and_garbage_params_stay_finite() {
        let p = SynthParams {
            osc1: OscParams {
                waveform: Waveform::Square,
                octave: 99,
            },
            osc2: OscParams {
                waveform: Waveform::Saw,
                octave: -99,
            },
            osc_mix: f32::NAN,
            osc_level: f32::INFINITY,
            unison_voices: 1_000,
            unison_detune_cents: f32::NAN,
            cross_mod: 1.0,
            noise_level: 1.0,
            noise_mode: NoiseMode::HarshHiss,
            attack_ms: f32::NAN,
            decay_ms: -5.0,
            sustain: f32::INFINITY,
            release_ms: f32::NEG_INFINITY,
            release_cap_ms: Some(f32::NAN),
            sub_level: f32::INFINITY,
        };
        let mut s = source(64, &p);
        for n in 0..=127u8 {
            s.note_on(n, 1.0);
        }
        let out = render(&mut s, &p, SR as usize, 64);
        assert!(out
            .iter()
            .flatten()
            .all(|v| v.is_finite() && v.abs() < 16.0));
        s.note_on(127, f32::NAN);
        s.render(10, 5);
        s.render(0, 10_000);
    }

    #[test]
    fn cross_mod_changes_the_spectrum_but_stays_bounded() {
        let base = SynthParams {
            unison_voices: 1,
            osc_mix: 1.0,
            ..sine_pad()
        };
        let mut outs = vec![];
        for xmod in [0.0, 1.0] {
            let p = SynthParams {
                cross_mod: xmod,
                ..base
            };
            let mut s = source(256, &p);
            s.note_on(57, 1.0);
            outs.push(render(&mut s, &p, 9_600, 256)[0].clone());
        }
        let diff: Vec<f32> = outs[0].iter().zip(&outs[1]).map(|(a, b)| a - b).collect();
        assert!(rms(&diff[4_800..]) > 0.05);
        assert!(peak(&outs[1]) < 1.0);
    }

    #[test]
    fn reset_matches_a_fresh_source() {
        let p = SynthParams::default();
        let run = |s: &mut SynthSource| {
            s.note_on(50, 0.7);
            s.note_on(57, 0.9);
            render(s, &p, 6_000, 200)[2].clone()
        };
        let mut used = source(256, &p);
        run(&mut used);
        used.note_on(70, 1.0);
        used.reset();
        assert_eq!(used.active_voices(), 0);
        let mut fresh = source(256, &p);
        assert_eq!(run(&mut used), run(&mut fresh));
    }

    /// Synth drop-tap routing through the Wall Engine: on an all-Drop
    /// pattern the output is exactly the selected bus, delayed by the
    /// limiter lookahead.
    #[test]
    fn drop_source_routes_the_selected_bus_through_the_engine() {
        let p = SynthParams {
            noise_level: 0.0,
            ..SynthParams::default()
        };
        let mut ep = EngineParams {
            drop_trim_db: 0.0,
            pocket: PocketParams::NEUTRAL,
            ..EngineParams::default()
        };
        ep.chop.patterns[0] = [crate::params::Step::of(StepMode::Drop); STEPS];
        let n = 9_600;
        let block = 256;

        for source_sel in [DropSource::DrySynth, DropSource::RawNoise] {
            let mut s = source(block, &p);
            let mut e = WallEngine::new();
            e.initialize(SR, block);
            let lat = e.latency_samples() as usize;
            s.note_on(48, 1.0);
            s.note_on(55, 1.0);
            let (mut osc, mut out) = (vec![], vec![]);
            let mut pos = 0;
            while pos < n {
                let len = block.min(n - pos);
                s.set_params(&p);
                s.render(0, len);
                let (mut l, mut r) = (vec![0.0; len], vec![0.0; len]);
                s.mix_into(&mut l, &mut r);
                let beats = pos as f64 * 2.0 / SR as f64;
                e.process_block(
                    &mut l,
                    &mut r,
                    Some(s.drop_tap(source_sel, len)),
                    &ep,
                    &Transport::playing_at(120.0, beats),
                );
                osc.extend_from_slice(s.osc_bus(len).0);
                out.extend_from_slice(&l);
                pos += len;
            }
            match source_sel {
                DropSource::DrySynth => {
                    assert!(rms(&osc) > 0.01);
                    assert_eq!(&out[lat..], &osc[..n - lat]);
                }
                DropSource::RawNoise => assert_eq!(peak(&out), 0.0),
            }
        }
    }

    /// A release cap shortens releases that start under it and those already
    /// under way; the level carries on from where it was.
    #[test]
    fn release_cap_shortens_without_a_step() {
        let long = SynthParams {
            release_ms: 5_000.0,
            ..sine_pad()
        };
        let capped = SynthParams {
            release_cap_ms: Some(150.0),
            ..long
        };
        let peaks = |y: &[f32]| y.chunks(480).map(peak).collect::<Vec<_>>();

        // Already releasing when the cap comes.
        let mut s = source(64, &long);
        s.note_on(69, 1.0);
        render(&mut s, &long, SR as usize / 2, 64);
        s.note_off(69);
        let [mut y, ..] = render(&mut s, &long, 9_600, 64);
        assert!(s.active_voices() == 1);
        let before = y.len();
        y.extend(&render(&mut s, &capped, 9_600, 64)[0]);
        let slope = |y: &[f32]| {
            y.windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0, f32::max)
        };
        assert!(slope(&y[before - 480..]) <= 1.01 * slope(&y[before - 960..before - 480]));
        let levels = peaks(&y[before - 480..]);
        assert!(levels[1] > 0.6 * levels[0], "a step: {levels:?}");
        assert!(levels[16] < 1.5e-3 * levels[0], "not capped: {levels:?}");

        // Released under the cap; a shorter Release is left alone.
        for (p, ms) in [(capped, 150), (quick_release(), 20)] {
            let p = SynthParams {
                release_cap_ms: Some(150.0),
                ..p
            };
            let mut s = source(64, &p);
            s.note_on(69, 1.0);
            render(&mut s, &p, SR as usize / 2, 64);
            s.note_off(69);
            let [y, ..] = render(&mut s, &p, 12_000, 64);
            let at = |t: usize| peak(&y[t * 48..t * 48 + 240]) / peak(&y[..240]);
            assert!(at(ms) < 2.0e-3 && at(ms / 2) > 0.01, "{ms} ms");
        }
    }

    #[test]
    fn fast_sine_is_close() {
        for i in 0..1_000 {
            let p = i as f32 / 1_000.0;
            let exact = (p * std::f32::consts::TAU).sin();
            assert!((fast_sin(p) - exact).abs() < 2.0e-3, "{p}");
        }
    }
}
