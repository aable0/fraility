//! The Wall Engine: the fixed shared chain
//! `Dirt 1 -> Lush Reverb -> Texture -> Sculpt EQ -> Dirt 2 -> Chop Sequencer
//! -> Mix Pocket`.
//!
//! Input is sanitized (NaN/inf become silence, then a hard clamp to ±64) before
//! anything else touches it. The Drop tap enters at the Chop Sequencer:
//! plugins either pass their own tap (synth: Dry Synth / Raw Noise) or `None`
//! to use a copy of the engine input (FX: Dry Input).

use crate::chop::ChopSequencer;
use crate::dirt::Dirt;
use crate::follow::{ChordCues, CueSource, OnsetDetector};
use crate::params::{EngineParams, HeldNotes, StepMode, Transport};
use crate::pocket::{MixPocket, SidechainPocket};
use crate::reverb::LushReverb;
use crate::sculpt::SculptEq;
use crate::texture::TextureStage;
use crate::util::DelayLine;
use crate::util::{db_to_gain, param01, param_range, sanitize, Smoother};

/// Every input (and drop tap) sample is clamped to this magnitude.
pub const INPUT_LIMIT: f32 = 64.0;
const MASTER_SMOOTH_MS: f32 = 20.0;
const INPUT_GAIN_SMOOTH_MS: f32 = 20.0;
/// At master mixes from 0 up to this, the dry right channel's Stereo Offset
/// alignment delay fades in from zero (bit-exact dry at 0 %).
const OFFSET_ALIGN_MIX: f32 = 0.05;
/// Input Gain range (FX Stage 1B), in dB.
pub const INPUT_GAIN_RANGE_DB: (f32, f32) = (-24.0, 24.0);

/// What the UI needs to know about the block just processed.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EngineReport {
    /// Chop Sequencer step (0..16) at the end of the block.
    pub step: u8,
    pub step_mode: StepMode,
    /// Safety limiter gain reduction at the end of the block, positive dB.
    pub gain_reduction_db: f32,
    /// Absolute output peak per channel over the block.
    pub peak: [f32; 2],
    /// Freeze is on but the reverb tank was empty (e.g. project load): it
    /// fills from the input and then locks.
    pub freeze_armed: bool,
    /// The reverb tank is locked by Freeze (or fading into the lock).
    pub frozen: bool,
}

/// Per-block inputs besides the main stereo signal.
#[derive(Debug, Clone, Copy, Default)]
pub struct BlockInputs<'a> {
    /// Drop tap (synth: Dry Synth / Raw Noise); `None` uses a copy of the
    /// engine input (FX: Dry Input). Shorter than the block reads as silence.
    pub drop_tap: Option<(&'a [f32], &'a [f32])>,
    /// Notes the synth is sounding (Tuned noise bed). The FX passes none, and
    /// Tuned follows the input's spectrum instead.
    pub notes: HeldNotes,
    /// Sub bus (synth): mono, added to both channels just before the safety
    /// limiter, past every wall stage, at the sequencer's step level.
    pub sub: Option<&'a [f32]>,
    /// Stereo sidechain (aux input). It opens the centre pocket by
    /// `PocketParams::sidechain`. `None`, silence or amount 0: no effect.
    pub sidechain: Option<(&'a [f32], &'a [f32])>,
    /// Where new chords start, for Follow. By default the engine listens for
    /// hits in its own input.
    pub cues: CueSource,
    /// Follow the next chord even with Follow off, once (a Freeze preset was
    /// loaded). True for one block; see [`LushReverb::request_recatch`].
    pub recatch: bool,
}

#[derive(Debug, Clone)]
pub struct WallEngine {
    sample_rate: f32,
    max_block: usize,
    dirt1: Dirt,
    onsets: OnsetDetector,
    /// The detector runs on this block (and ran on the last one).
    listening: bool,
    reverb: LushReverb,
    texture: TextureStage,
    sculpt: SculptEq,
    dirt2: Dirt,
    chop: ChopSequencer,
    pocket: MixPocket,
    sidechain: SidechainPocket,
    dry: [Vec<f32>; 2],
    drop: [Vec<f32>; 2],
    /// Reverb input gain from the Chop Sequencer (Ring tail).
    gate: Vec<f32>,
    /// Delay the dry copy and the Drop tap by the two Dirt slots' latency so
    /// they stay aligned with the wall at the Chop Sequencer and the mix.
    dry_delay: [DelayLine; 2],
    drop_delay: [DelayLine; 2],
    /// Latency of Dirt 1 + Dirt 2 (samples).
    wall_latency: usize,
    /// The sub, delayed by `wall_latency`, and the step level it follows.
    sub_delay: DelayLine,
    sub_levels: Vec<f32>,
    /// Zero sub samples pushed in a row (at least; the line is silent at
    /// every tap up to `lat` once this passes it).
    sub_silent: usize,
    master_mix: Smoother,
    /// Linear input gain into Dirt 1 (applied after the dry capture).
    input_gain: Smoother,
    /// Linear Drop Trim gain on the drop tap.
    drop_trim: Smoother,
    needs_snap: bool,
}

impl Default for WallEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WallEngine {
    pub const DEFAULT_SAMPLE_RATE: f32 = 44_100.0;
    pub const DEFAULT_MAX_BLOCK: usize = 512;

    pub fn new() -> Self {
        let mut e = Self {
            sample_rate: Self::DEFAULT_SAMPLE_RATE,
            max_block: Self::DEFAULT_MAX_BLOCK,
            dirt1: Dirt::new(),
            onsets: OnsetDetector::default(),
            listening: false,
            reverb: LushReverb::new(),
            texture: TextureStage::new(),
            sculpt: SculptEq::new(),
            dirt2: Dirt::new(),
            chop: ChopSequencer::new(),
            pocket: MixPocket::new(),
            sidechain: SidechainPocket::new(),
            dry: Default::default(),
            drop: Default::default(),
            gate: Vec::new(),
            dry_delay: Default::default(),
            drop_delay: Default::default(),
            wall_latency: 0,
            sub_delay: DelayLine::new(),
            sub_levels: Vec::new(),
            sub_silent: usize::MAX,
            master_mix: Smoother::new(1.0),
            input_gain: Smoother::new(1.0),
            drop_trim: Smoother::new(1.0),
            needs_snap: true,
        };
        e.initialize(Self::DEFAULT_SAMPLE_RATE, Self::DEFAULT_MAX_BLOCK);
        e
    }

    /// Called from the plugin's `initialize()` (not real-time). Allocates
    /// every delay line, reverb tank, stutter ring and scratch buffer.
    pub fn initialize(&mut self, sample_rate: f32, max_block: usize) {
        self.sample_rate = if sample_rate.is_finite() && sample_rate >= 1_000.0 {
            sample_rate.min(1_536_000.0)
        } else {
            Self::DEFAULT_SAMPLE_RATE
        };
        self.max_block = max_block.clamp(1, 1 << 16);
        let sr = self.sample_rate;
        self.dirt1.initialize(sr);
        self.onsets.initialize(sr);
        self.reverb.initialize(sr);
        self.texture.initialize(sr);
        self.sculpt.initialize(sr);
        self.dirt2.initialize(sr);
        self.chop.initialize(sr);
        self.pocket.initialize(sr);
        for buf in self.dry.iter_mut().chain(self.drop.iter_mut()) {
            *buf = vec![0.0; self.max_block];
        }
        self.gate = vec![1.0; self.max_block];
        self.sub_levels = vec![1.0; self.max_block];
        self.wall_latency = self.dirt1.latency() + self.dirt2.latency();
        self.chop.set_latency_offset(self.wall_latency);
        // The reverb input is Dirt 2's latency ahead of the sequencer.
        self.chop.set_input_lead(self.dirt2.latency());
        for line in self.dry_delay.iter_mut().chain(self.drop_delay.iter_mut()) {
            line.allocate(self.wall_latency + 2);
        }
        self.sub_delay.allocate(self.wall_latency + 2);
        self.sidechain.initialize(sr, self.wall_latency);
        // The dry right channel is also read behind the whole chunk, by up to
        // both slots' Stereo Offset delay (see the master mix).
        let offset_max = self.dirt1.max_right_delay() + self.dirt2.max_right_delay();
        self.dry_delay[1]
            .allocate(self.wall_latency + self.max_block + offset_max.ceil() as usize + 4);
        self.master_mix.set_time(MASTER_SMOOTH_MS, sr);
        self.input_gain.set_time(INPUT_GAIN_SMOOTH_MS, sr);
        self.drop_trim.set_time(INPUT_GAIN_SMOOTH_MS, sr);
        self.reset();
    }

    /// Clears all internal state (tails, ring buffers, envelopes), except a
    /// fully frozen reverb tank, which survives a host transport reset.
    pub fn reset(&mut self) {
        self.dirt1.reset();
        self.onsets.reset();
        self.listening = false;
        self.reverb.reset();
        // A kept frozen wall keeps its grain cloud too.
        self.texture.reset_with(self.reverb.kept_frozen_tank());
        self.sculpt.reset();
        self.dirt2.reset();
        self.chop.reset();
        self.pocket.reset();
        for line in self.dry_delay.iter_mut().chain(self.drop_delay.iter_mut()) {
            line.clear();
        }
        self.sub_delay.clear();
        self.sub_silent = usize::MAX;
        self.sidechain.reset();
        self.needs_snap = true;
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn max_block(&self) -> usize {
        self.max_block
    }

    /// Total latency: the two Dirt slots' oversamplers plus the safety
    /// limiter lookahead.
    pub fn latency_samples(&self) -> u32 {
        (self.wall_latency + self.pocket.latency()) as u32
    }

    /// Samples that needed the limiter's last-resort hard clamp (should stay 0).
    pub fn limiter_clamp_hits(&self) -> u64 {
        self.pocket.limiter().clamp_hits()
    }

    /// Processes one stereo block in place. If the slices differ in length,
    /// only the common prefix is touched. Blocks longer than `max_block` are
    /// split internally. A drop tap shorter than the block reads as silence.
    pub fn process_block(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        drop_tap: Option<(&[f32], &[f32])>,
        params: &EngineParams,
        transport: &Transport,
    ) -> EngineReport {
        let inputs = BlockInputs {
            drop_tap,
            ..BlockInputs::default()
        };
        self.process_block_with(left, right, &inputs, params, transport)
    }

    /// [`Self::process_block`] with every per-block input.
    pub fn process_block_with(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        inputs: &BlockInputs,
        params: &EngineParams,
        transport: &Transport,
    ) -> EngineReport {
        self.dirt1.set_params(&params.dirt1);
        self.reverb.set_params(&params.reverb);
        if inputs.recatch {
            self.reverb.request_recatch();
        }
        self.listen(inputs.cues, params.reverb.follow);
        self.texture.set_params(&params.texture);
        self.texture.set_notes(&inputs.notes);
        self.sculpt.set_params(&params.sculpt);
        self.dirt2.set_params(&params.dirt2);
        self.chop.set_reverb_frozen(self.reverb.freeze_state().1);
        self.chop.set_params(&params.chop);
        self.pocket.set_params(&params.pocket);
        self.sidechain.set_amount(params.pocket.sidechain);
        self.master_mix.set_target(param01(params.master_mix));
        let (lo, hi) = INPUT_GAIN_RANGE_DB;
        self.input_gain
            .set_target(db_to_gain(param_range(params.input_gain_db, lo, hi, 0.0)));
        let (lo, hi) = crate::params::DROP_TRIM_RANGE_DB;
        self.drop_trim
            .set_target(db_to_gain(param_range(params.drop_trim_db, lo, hi, 0.0)));
        if self.needs_snap {
            self.needs_snap = false;
            self.master_mix.snap_to_target();
            self.input_gain.snap_to_target();
            self.drop_trim.snap_to_target();
        }
        self.chop.sync(transport);

        let n = left.len().min(right.len());
        let mut peak = [0.0_f32; 2];
        let mut offset = 0;
        while offset < n {
            let len = (n - offset).min(self.max_block);
            let range = offset..offset + len;
            let (Some(l), Some(r)) = (left.get_mut(range.clone()), right.get_mut(range)) else {
                break;
            };
            self.process_chunk(l, r, inputs, offset);
            for (p, ch) in peak.iter_mut().zip([&*l, &*r]) {
                *p = ch.iter().fold(*p, |m, v| m.max(v.abs()));
            }
            offset += len;
        }

        let (step, step_mode) = self.chop.current();
        let (freeze_armed, frozen) = self.reverb.freeze_state();
        EngineReport {
            step,
            step_mode,
            gain_reduction_db: self.pocket.limiter().gain_reduction_db(),
            peak,
            freeze_armed,
            frozen,
        }
    }

    /// Runs the onset detector only while a cue could matter. Switched on in
    /// mid-signal, what already sounds is not a hit. After a reset it is: a
    /// reset is where playback starts, and a song that starts on a chord looks
    /// just like a chord that was sounding before. Taking up a sounding chord
    /// does no harm, missing the first one of the song would.
    fn listen(&mut self, cues: CueSource, follow: bool) {
        let on = cues == CueSource::Detect && (follow || self.reverb.recatch_pending());
        if on && !self.listening {
            if self.needs_snap {
                self.onsets.reset();
            } else {
                self.onsets.join();
            }
        }
        self.listening = on;
    }

    /// The cues of one chunk, `start` samples into the block. `left` and
    /// `right` are the input of Dirt 1.
    fn chunk_cues(
        &mut self,
        source: CueSource,
        start: usize,
        left: &[f32],
        right: &[f32],
    ) -> ChordCues {
        match source {
            CueSource::Notes(cues) => cues.within(start, left.len()),
            CueSource::Detect if self.listening => self.onsets.process(left, right),
            CueSource::Detect => ChordCues::NONE,
        }
    }

    fn process_chunk(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        inputs: &BlockInputs,
        offset: usize,
    ) {
        let drop_tap = inputs.drop_tap;
        let start = offset;
        let len = left.len();
        let lat = self.wall_latency;
        let [dry_l, dry_r] = &mut self.dry;
        let (Some(dry_l), Some(dry_r)) = (dry_l.get_mut(..len), dry_r.get_mut(..len)) else {
            return;
        };
        let [delay_l, delay_r] = &mut self.dry_delay;
        for (((l, r), dl), dr) in left
            .iter_mut()
            .zip(right.iter_mut())
            .zip(dry_l.iter_mut())
            .zip(dry_r.iter_mut())
        {
            let (xl, xr) = (sanitize(*l, INPUT_LIMIT), sanitize(*r, INPUT_LIMIT));
            delay_l.push(xl);
            delay_r.push(xr);
            *dl = delay_l.tap(lat);
            *dr = delay_r.tap(lat);
            // Input Gain drives Dirt 1 only: the dry copy (master dry/wet
            // and the FX Drop tap) stays clean at unity.
            let g = self.input_gain.tick();
            *l = sanitize(xl * g, INPUT_LIMIT);
            *r = sanitize(xr * g, INPUT_LIMIT);
        }

        let use_tap = if let Some((tap_l, tap_r)) = drop_tap {
            let [drop_l, drop_r] = &mut self.drop;
            let [delay_l, delay_r] = &mut self.drop_delay;
            for ((dst, src), line) in [(drop_l, tap_l), (drop_r, tap_r)]
                .into_iter()
                .zip([delay_l, delay_r])
            {
                for (i, d) in dst.iter_mut().take(len).enumerate() {
                    line.push(sanitize(
                        src.get(offset + i).copied().unwrap_or(0.0),
                        INPUT_LIMIT,
                    ));
                    *d = line.tap(lat);
                }
            }
            true
        } else if self.drop_trim.is_settled() && self.drop_trim.value() == 1.0 {
            false
        } else {
            // Trimmed copy of the dry input (the dry side itself stays clean).
            let [drop_l, drop_r] = &mut self.drop;
            for (dst, src) in [(drop_l, &*dry_l), (drop_r, &*dry_r)] {
                for (d, s) in dst.iter_mut().zip(src.iter()) {
                    *d = *s;
                }
            }
            true
        };
        // Drop Trim (one gain for both channels, smoothed).
        if use_tap && !(self.drop_trim.is_settled() && self.drop_trim.value() == 1.0) {
            let [drop_l, drop_r] = &mut self.drop;
            for (l, r) in drop_l.iter_mut().zip(drop_r.iter_mut()).take(len) {
                let g = self.drop_trim.tick();
                *l *= g;
                *r *= g;
            }
        }

        let cues = self.chunk_cues(inputs.cues, start, left, right);
        self.dirt1.process_block(left, right);
        // Ring tail: gating steps close the reverb input, on the song grid.
        if let Some(gate) = self.gate.get_mut(..len) {
            if self.chop.render_input_gate(gate) {
                for ((l, r), g) in left.iter_mut().zip(right.iter_mut()).zip(gate.iter()) {
                    *l *= g;
                    *r *= g;
                }
            }
        }
        self.reverb.process_block_cued(left, right, &cues);
        self.texture.process_block(left, right);
        self.sculpt.process_block(left, right);
        self.dirt2.process_block(left, right);

        let [dry_l, dry_r] = &self.dry;
        let [tap_l, tap_r] = &self.drop;
        let (src_l, src_r) = if use_tap {
            (tap_l, tap_r)
        } else {
            (dry_l, dry_r)
        };
        // The sub is heard while its chunk or its latency line has signal
        // (a synth with the sub off sends zeros: skip the step levels then).
        // Skipped chunks are zeros into a line whose last `lat + 1` pushes
        // were zeros already: nothing would be heard, nothing changes.
        let sub = inputs.sub.filter(|sub| {
            let chunk = sub.get(start..).unwrap_or(&[]);
            let chunk = chunk.get(..len).unwrap_or(chunk);
            if chunk.iter().any(|v| *v != 0.0) {
                self.sub_silent = 0;
                true
            } else if self.sub_silent > lat {
                false
            } else {
                self.sub_silent = self.sub_silent.saturating_add(len);
                true
            }
        });
        let levels = match (sub, self.sub_levels.get_mut(..len)) {
            (Some(_), Some(levels)) => levels,
            _ => &mut [],
        };
        self.chop
            .process_block_levels(left, right, src_l, src_r, levels);
        self.pocket.process_stereo(left, right);
        self.sidechain.process(left, right, inputs.sidechain, start);

        // Master dry/wet (FX Stage 1B), after Mix Pocket's stereo stage so 0 %
        // is the clean input, and before the limiter so the ceiling holds.
        // Stereo Offset delays the wall's right channel; the dry right channel
        // takes the same delay so a partial mix does not comb. It fades in
        // over the first few percent of mix, so 0 % stays bit-exact.
        let offset = self.dirt1.right_delay() + self.dirt2.right_delay();
        let line_r = &self.dry_delay[1];
        for (i, (((l, r), dl), dr)) in left
            .iter_mut()
            .zip(right.iter_mut())
            .zip(dry_l.iter())
            .zip(dry_r.iter())
            .enumerate()
        {
            let m = self.master_mix.tick();
            if m < 1.0 {
                let extra = offset * (m * (1.0 / OFFSET_ALIGN_MIX)).min(1.0);
                let dr = if extra > 0.0 {
                    // Integer and fractional parts kept apart, so the result
                    // does not depend on where the chunk boundaries fall.
                    let whole = extra.floor();
                    let frac = extra - whole;
                    let d = lat + len - 1 - i + whole as usize;
                    let a = line_r.tap(d);
                    a + frac * (line_r.tap(d + 1) - a)
                } else {
                    *dr
                };
                *l = dl + m * (*l - dl);
                *r = dr + m * (*r - dr);
            }
        }

        // Sub: past every wall stage, at the step level, before the limiter.
        // (Once silent, its latency line holds only zeros.)
        if let Some(sub) = sub {
            let line = &mut self.sub_delay;
            for (i, ((l, r), g)) in left
                .iter_mut()
                .zip(right.iter_mut())
                .zip(self.sub_levels.iter())
                .enumerate()
            {
                line.push(sanitize(
                    sub.get(start + i).copied().unwrap_or(0.0),
                    INPUT_LIMIT,
                ));
                let s = line.tap(lat) * g;
                *l += s;
                *r += s;
            }
        }

        self.pocket.process_limiter(left, right);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::*;
    use crate::pocket::CEILING_DB;
    use crate::test_util::{peak, rms, sine, spike, Noise, SR};
    use crate::util::db_to_gain;

    fn engine(max_block: usize) -> WallEngine {
        let mut e = WallEngine::new();
        e.initialize(SR, max_block);
        e
    }

    /// Runs `left/right` through the engine in host blocks of `block` samples
    /// with a playing transport at 120 BPM.
    fn run(
        e: &mut WallEngine,
        left: &mut [f32],
        right: &mut [f32],
        tap: Option<(&[f32], &[f32])>,
        params: &EngineParams,
        block: usize,
    ) {
        run_with(
            e,
            left,
            right,
            tap,
            None,
            None,
            params,
            &mut std::iter::repeat(block),
        );
    }

    /// [`run`] with a sub bus and a sidechain, in host blocks from `blocks`.
    #[allow(clippy::too_many_arguments)]
    fn run_with(
        e: &mut WallEngine,
        left: &mut [f32],
        right: &mut [f32],
        tap: Option<(&[f32], &[f32])>,
        sub: Option<&[f32]>,
        sidechain: Option<(&[f32], &[f32])>,
        params: &EngineParams,
        blocks: &mut dyn Iterator<Item = usize>,
    ) {
        let mut pos = 0;
        let n = left.len();
        while pos < n {
            let len = blocks.next().unwrap_or(n).clamp(1, n - pos);
            let beats = pos as f64 * 120.0 / 60.0 / SR as f64;
            let range = pos..pos + len;
            let inputs = BlockInputs {
                drop_tap: tap.map(|(l, r)| (&l[range.clone()], &r[range.clone()])),
                sub: sub.map(|s| &s[range.clone()]),
                sidechain: sidechain.map(|(l, r)| (&l[range.clone()], &r[range.clone()])),
                ..BlockInputs::default()
            };
            e.process_block_with(
                &mut left[pos..pos + len],
                &mut right[pos..pos + len],
                &inputs,
                params,
                &Transport::playing_at(120.0, beats),
            );
            pos += len;
        }
    }

    fn ceiling() -> f32 {
        db_to_gain(CEILING_DB)
    }

    fn extreme() -> EngineParams {
        let mut chop = ChopParams {
            smooth: 0.0,
            ..ChopParams::NEUTRAL
        };
        chop.patterns[0] = std::array::from_fn(|i| match i % 4 {
            0 => StepMode::FullWall,
            1 => StepMode::Stutter,
            2 => StepMode::Drop,
            _ => StepMode::DeadSilence,
        })
        .map(Step::of);
        EngineParams {
            dirt1: DirtParams {
                analog_mode: AnalogMode::ShoegazeFuzz,
                drive: 1.0,
                digital_mode: DigitalMode::Bitcrush,
                crush: 1.0,
                mix: 1.0,
                stereo_offset: true,
            },
            reverb: ReverbParams {
                size: 1.0,
                mix: 1.0,
                tone: 1.0,
                sway: 1.0,
                freeze: false,
                shimmer: 1.0,
                play_over: true,
                ..ReverbParams::NEUTRAL
            },
            texture: TextureParams {
                grain: 1.0,
                grain_density: 1.0,
                grain_pitch: 1.0,
                wow: 1.0,
                age: 1.0,
                blur: 1.0,
                noise: 1.0,
                noise_bed: NoiseBed::Tuned,
                drift: 1.0,
                drift_speed: 1.0,
                ..TextureParams::OFF
            },
            sculpt: SculptParams {
                low_cut_hz: 500.0,
                mid_freq_hz: 2_000.0,
                mid_gain_db: 18.0,
                high_cut_hz: 20_000.0,
            },
            dirt2: DirtParams {
                analog_mode: AnalogMode::AmpSag,
                drive: 1.0,
                digital_mode: DigitalMode::SampleRateReduction,
                crush: 1.0,
                mix: 1.0,
                stereo_offset: true,
            },
            chop,
            pocket: PocketParams {
                active: true,
                scoop: 1.0,
                width: 2.0,
                sidechain: 1.0,
            },
            master_mix: 1.0,
            input_gain_db: 0.0,
            drop_trim_db: 24.0,
        }
    }

    #[test]
    fn neutral_chain_is_a_delayed_identity_in_band() {
        let mut e = engine(512);
        let lat = e.latency_samples() as usize;
        let src = sine(1_000.0, 0.5, SR as usize);
        let (mut l, mut r) = (src.clone(), src.clone());
        run(&mut e, &mut l, &mut r, None, &EngineParams::neutral(), 512);
        for i in (SR as usize / 2)..l.len() {
            assert!((l[i] - src[i - lat]).abs() < 0.01, "at {i}");
        }
        assert_eq!(l, r);
    }

    #[test]
    fn extreme_settings_with_garbage_input_stay_finite_under_ceiling() {
        let mut e = engine(512);
        let mut noise = Noise::new(17);
        let n = 4 * SR as usize;
        let mut l = noise.block(n, 1.0e3);
        let mut r = noise.block(n, 1.0e3);
        for i in (0..n).step_by(997) {
            l[i] = [f32::NAN, f32::INFINITY, -1.0e30, 1.0e30][i % 4];
            r[i] = [f32::NEG_INFINITY, f32::NAN, 1.0e30, -1.0e30][i % 4];
        }
        let mut p = extreme();
        let half = n / 2;
        // Garbage on the sub bus and the sidechain too.
        let (sub, sc) = (l.clone(), r.clone());
        let (sub_a, sub_b) = sub.split_at(half);
        let (sc_a, sc_b) = sc.split_at(half);
        let blocks = &mut std::iter::repeat(512);
        run_with(
            &mut e,
            &mut l[..half],
            &mut r[..half],
            None,
            Some(sub_a),
            Some((sc_a, sc_a)),
            &p,
            blocks,
        );
        p.reverb.freeze = true;
        run_with(
            &mut e,
            &mut l[half..],
            &mut r[half..],
            None,
            Some(sub_b),
            Some((sc_b, sc_b)),
            &p,
            blocks,
        );
        assert!(l.iter().chain(r.iter()).all(|v| v.is_finite()));
        assert!(peak(&l).max(peak(&r)) <= ceiling());
        assert_eq!(e.limiter_clamp_hits(), 0);
    }

    #[test]
    fn drop_steps_expose_the_raw_tap_through_the_whole_chain() {
        let mut p = extreme();
        p.chop.patterns[0] = [Step::of(StepMode::Drop); STEPS];
        p.reverb.freeze = true;
        p.pocket = PocketParams::NEUTRAL;
        p.drop_trim_db = 0.0;
        let n = SR as usize;
        let mut noise = Noise::new(23);

        // Synth: an explicit drop tap (e.g. Dry Synth).
        let mut e = engine(256);
        let lat = e.latency_samples() as usize;
        let tap_l = sine(440.0, 0.3, n);
        let tap_r = sine(660.0, 0.3, n);
        let mut l = noise.block(n, 4.0);
        let mut r = noise.block(n, 4.0);
        run(&mut e, &mut l, &mut r, Some((&tap_l, &tap_r)), &p, 512);
        assert_eq!(&l[lat..], &tap_l[..n - lat]);
        assert_eq!(&r[lat..], &tap_r[..n - lat]);

        // FX: no tap means the clean Dry Input.
        let mut e = engine(256);
        let src_l = noise.block(n, 0.5);
        let src_r = noise.block(n, 0.5);
        let (mut l, mut r) = (src_l.clone(), src_r.clone());
        run(&mut e, &mut l, &mut r, None, &p, 512);
        assert_eq!(&l[lat..], &src_l[..n - lat]);
        assert_eq!(&r[lat..], &src_r[..n - lat]);
    }

    #[test]
    fn input_gain_drives_the_wall_but_not_the_dry_or_drop_signal() {
        let n = SR as usize / 2;
        let mut noise = Noise::new(91);
        let src_l = noise.block(n, 0.01);
        let src_r = noise.block(n, 0.01);

        // 0 % wet at +24 dB: the output is the clean input at unity, delayed.
        let mut p = EngineParams::neutral();
        p.input_gain_db = 24.0;
        p.master_mix = 0.0;
        let mut e = engine(512);
        let lat = e.latency_samples() as usize;
        let (mut l, mut r) = (src_l.clone(), src_r.clone());
        run(&mut e, &mut l, &mut r, None, &p, 512);
        assert_eq!(&l[lat..], &src_l[..n - lat]);
        assert_eq!(&r[lat..], &src_r[..n - lat]);

        // 100 % wet, all Drop: the FX Drop tap is the clean (ungained) input.
        p.master_mix = 1.0;
        p.chop.patterns[0] = [Step::of(StepMode::Drop); STEPS];
        let mut e = engine(512);
        let (mut l, mut r) = (src_l.clone(), src_r.clone());
        run(&mut e, &mut l, &mut r, None, &p, 512);
        assert_eq!(&l[lat..], &src_l[..n - lat]);

        // 100 % wet, Full Wall: the wall itself is +24 dB hotter than at 0 dB.
        p.chop.patterns[0] = [Step::of(StepMode::FullWall); STEPS];
        let wall = |gain_db: f32| {
            let mut p = p;
            p.input_gain_db = gain_db;
            let mut e = engine(512);
            let (mut l, mut r) = (src_l.clone(), src_r.clone());
            run(&mut e, &mut l, &mut r, None, &p, 512);
            rms(&l[n / 2..])
        };
        let gain_db = 20.0 * (wall(24.0) / wall(0.0)).log10();
        assert!((gain_db - 24.0).abs() < 0.05, "{gain_db}");
    }

    /// Fault 9: FX Dry/Wet at 0 % is the input (only the limiter's delay),
    /// whatever Mix Pocket does (old: scoop and width still applied).
    #[test]
    fn zero_dry_wet_is_the_delayed_input_with_any_pocket() {
        let n = SR as usize / 2;
        let mut noise = Noise::new(17);
        let src_l = noise.block(n, 0.2);
        let src_r = noise.block(n, 0.2);
        let mut p = extreme();
        p.pocket = PocketParams {
            active: true,
            scoop: 0.8,
            width: 1.7,
            sidechain: 1.0,
        };
        p.master_mix = 0.0;
        let mut e = engine(512);
        let lat = e.latency_samples() as usize;
        let (mut l, mut r) = (src_l.clone(), src_r.clone());
        run(&mut e, &mut l, &mut r, None, &p, 512);
        assert_eq!(&l[lat..], &src_l[..n - lat]);
        assert_eq!(&r[lat..], &src_r[..n - lat]);
    }

    /// With the Dirt oversamplers' latency in the wall, a step boundary
    /// still lands exactly `latency_samples()` after its song position.
    #[test]
    fn step_boundaries_stay_on_the_song_grid_after_latency() {
        let mut p = EngineParams::neutral();
        p.chop.smooth = 0.0;
        p.chop.patterns[0] = std::array::from_fn(|i| {
            if i % 2 == 0 {
                StepMode::FullWall
            } else {
                StepMode::DeadSilence
            }
        })
        .map(Step::of);
        let n = 24_000;
        let mut noise = Noise::new(4);
        let src = noise.block(n, 0.3);
        let mut e = engine(512);
        let lat = e.latency_samples() as usize;
        assert!(lat > e.pocket.latency(), "Dirt latency missing");
        let (mut l, mut r) = (src.clone(), src.clone());
        run(&mut e, &mut l, &mut r, None, &p, 512);
        // 120 BPM sixteenths: 6000 samples per step.
        // The first silent output sample is the step-1 boundary, late by
        // exactly the reported latency.
        let first_zero = (lat..n).find(|&i| l[i] == 0.0);
        assert_eq!(first_zero, Some(6_000 + lat));
        assert!(l[6_000 + lat..12_000 + lat].iter().all(|v| *v == 0.0));
        assert!(l[12_000 + lat] != 0.0);
    }

    /// A 50 % master mix of the (latent) wall and the delayed dry copy does
    /// not comb, even at 10 kHz.
    #[test]
    fn half_master_mix_is_phase_aligned() {
        let mut p = EngineParams::neutral();
        p.master_mix = 0.5;
        for freq in [200.0, 10_000.0] {
            let src = sine(freq, 0.25, SR as usize / 2);
            let mut e = engine(512);
            let (mut l, mut r) = (src.clone(), src.clone());
            run(&mut e, &mut l, &mut r, None, &p, 512);
            let g = 20.0 * (rms(&l[12_000..]) / rms(&src[12_000..])).log10();
            assert!(g.abs() < 0.1, "{freq} Hz: {g:.2} dB");
        }
    }

    /// Stereo Offset delays the wall's right channel; at a partial master mix
    /// the dry right channel follows, so there is no comb (was -25 dB at
    /// 1428 Hz at 50 %).
    #[test]
    fn partial_master_mix_with_stereo_offset_does_not_comb() {
        let mut p = EngineParams::neutral();
        p.dirt1 = DirtParams {
            drive: 1.0,
            mix: 0.0,
            stereo_offset: true,
            ..DirtParams::NEUTRAL
        };
        p.dirt2 = p.dirt1;
        // The wall's own right channel loses some highs to the offset's
        // linear interpolation (-3.3 dB at 12 kHz); a partial mix lands
        // between that and the dry level instead of notching.
        for freq in [1_428.0, 5_000.0, 12_000.0] {
            let gains = |mix: f32| {
                let mut p = p;
                p.master_mix = mix;
                let src = sine(freq, 0.25, SR as usize / 2);
                let mut e = engine(512);
                let (mut l, mut r) = (src.clone(), src.clone());
                run(&mut e, &mut l, &mut r, None, &p, 512);
                let db = |x: &[f32]| 20.0 * (rms(&x[12_000..]) / rms(&src[12_000..])).log10();
                (db(&l), db(&r))
            };
            let (_, wall_r) = gains(1.0);
            for mix in [0.1, 0.25, 0.5, 0.75] {
                let (gl, gr) = gains(mix);
                assert!(gl.abs() < 0.2, "{mix} mix, {freq} Hz: L {gl:.2} dB");
                assert!(
                    gr <= 0.2 && gr >= wall_r - 0.5,
                    "{mix} mix, {freq} Hz: R {gr:.2} dB (wall {wall_r:.2})"
                );
            }
        }
    }

    /// Hosts re-initialize on every activation: at the same sample rate a
    /// frozen wall survives, at a new one Freeze re-arms.
    #[test]
    fn reactivation_keeps_a_frozen_wall_at_the_same_rate() {
        let mut p = EngineParams::neutral();
        p.reverb.mix = 1.0;
        let mut e = engine(512);
        let mut noise = Noise::new(9);
        let (mut l, mut r) = (noise.block(SR as usize, 0.3), noise.block(SR as usize, 0.3));
        run(&mut e, &mut l, &mut r, None, &p, 512);
        p.reverb.freeze = true;
        let block = |e: &mut WallEngine| {
            let (mut l, mut r) = (vec![0.0; 9_600], vec![0.0; 9_600]);
            let mut report = EngineReport::default();
            for (cl, cr) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                report = e.process_block(cl, cr, None, &p, &Transport::default());
            }
            (rms(&l), report)
        };
        block(&mut e);
        let (before, _) = block(&mut e);
        e.initialize(SR, 1_024);
        e.reset();
        let (after, report) = block(&mut e);
        assert!(report.frozen && !report.freeze_armed);
        assert!(before > 1e-2 && (20.0 * (after / before).log10()).abs() < 0.5);
        e.initialize(SR * 2.0, 512);
        e.reset();
        let (out, report) = block(&mut e);
        assert!(report.freeze_armed && out == 0.0);
    }

    fn wall_silence(f: impl FnOnce(&mut ChopParams)) -> EngineParams {
        let mut p = EngineParams::neutral();
        p.chop.smooth = 0.0;
        p.chop.rate = ChopRate::Eighth; // 12000 samples per step
        p.chop.patterns[0] = std::array::from_fn(|i| {
            if i % 2 == 0 {
                StepMode::FullWall
            } else {
                StepMode::DeadSilence
            }
        })
        .map(Step::of);
        f(&mut p.chop);
        p
    }

    /// Ring closes the reverb input on gating steps, so a silent step keeps
    /// the tail; Cut mutes it. Frozen, Ring falls back to Cut.
    #[test]
    fn ring_tail_rings_through_silent_steps() {
        let n = 48_000;
        let mut noise = Noise::new(21);
        let src = noise.block(n, 0.3);
        let silent_rms = |tail: ChopTail, freeze: bool| {
            let mut p = wall_silence(|c| c.tail = tail);
            p.reverb.mix = 1.0;
            p.reverb.size = 0.5;
            let mut e = engine(512);
            let (mut l, mut r) = (src.clone(), src.clone());
            run(&mut e, &mut l, &mut r, None, &p, 512);
            if freeze {
                p.reverb.freeze = true;
                let (mut l2, mut r2) = (src.clone(), src.clone());
                run(&mut e, &mut l2, &mut r2, None, &p, 512);
                l = l2;
            }
            let lat = e.latency_samples() as usize;
            (
                rms(&l[12_000 + lat + 500..24_000 + lat]),
                rms(&l[lat + 2_000..12_000 + lat]),
            )
        };
        let (cut, wall) = silent_rms(ChopTail::Cut, false);
        let (ring, _) = silent_rms(ChopTail::Ring, false);
        assert!(cut < 1e-6, "cut {cut}");
        let db = 20.0 * (ring / wall).log10();
        assert!(db > -12.0, "ring tail {db:.1} dB under the wall");
        let (frozen_ring, frozen_wall) = silent_rms(ChopTail::Ring, true);
        assert!(frozen_wall > 0.01 && frozen_ring < 1e-6, "{frozen_ring}");
    }

    /// The Ring gate runs at the reverb input, Dirt 2's latency before the
    /// sequencer: on a neutral chain Ring and Cut gate the same samples (up
    /// to Sculpt EQ's filter transients, since Ring gates before it).
    #[test]
    fn ring_gate_is_aligned_with_the_output_grid() {
        let n = 30_000;
        let src = sine(1_000.0, 0.3, n);
        for glide in [0.0, 0.4] {
            let render = |tail: ChopTail| {
                let p = wall_silence(|c| {
                    c.tail = tail;
                    c.glide = glide;
                });
                let mut e = engine(512);
                let (mut l, mut r) = (src.clone(), src.clone());
                run(&mut e, &mut l, &mut r, None, &p, 512);
                l
            };
            let (cut, ring) = (render(ChopTail::Cut), render(ChopTail::Ring));
            let err = |lag: i64| {
                (200..n - 200).fold(0.0_f32, |m, i| {
                    let j = (i as i64 + lag) as usize;
                    m.max((cut[i] - ring[j]).abs())
                })
            };
            let best = (-40..=40).min_by(|a, b| err(*a).total_cmp(&err(*b)));
            assert_eq!(best, Some(0), "glide {glide}");
            assert!(err(0) < 0.03, "glide {glide}: {}", err(0));
        }
    }

    /// Acceptance for the "too abrupt" complaint: Breathing at 1/4 with the
    /// new-instance Glide over a held chord moves the level by several dB in
    /// Ring (levels close the reverb input, so the wet part follows with the
    /// decay: 5 to 7.6 dB over 16 steps, depending on Size and reverb mix)
    /// and frozen (Ring falls back to Cut: 8.2 dB, the full pattern).
    #[test]
    fn breathing_moves_a_held_chord_in_every_tail() {
        let steps = 13; // Breathing's low point is step 6
        let sps = 24_000; // 1/4 at 120 BPM
        let n = (steps + 2) * sps;
        let chord: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / SR;
                [110.0, 164.8, 220.0, 277.2]
                    .iter()
                    .map(|f| 0.08 * (2.0 * (t * f).fract() - 1.0))
                    .sum()
            })
            .collect();
        // (tail, size, reverb mix, frozen, minimum range in dB). Breathing
        // spans 100 % to 40 % (8 dB).
        for (tail, size, mix, freeze, min_db) in [
            (ChopTail::Ring, 1.0, 0.4, false, 4.5),
            (ChopTail::Ring, 0.6, 1.0, false, 5.5),
            (ChopTail::Ring, 0.6, 0.4, true, 7.0),
        ] {
            let mut p = EngineParams::default();
            p.chop.rate = ChopRate::Quarter;
            p.chop.slot = PatternSlot::B; // Breathing
            p.chop.tail = tail;
            p.reverb.size = size;
            p.reverb.mix = mix;
            let mut e = engine(512);
            if freeze {
                let (mut l, mut r) = (chord[..2 * sps].to_vec(), chord[..2 * sps].to_vec());
                run(&mut e, &mut l, &mut r, None, &p, 512);
                p.reverb.freeze = true;
            }
            let (mut l, mut r) = (chord.clone(), chord.clone());
            run(&mut e, &mut l, &mut r, None, &p, 512);
            let lat = e.latency_samples() as usize;
            let db: Vec<f32> = (2..steps + 1)
                .map(|k| 20.0 * rms(&l[k * sps + lat + sps / 2..(k + 1) * sps + lat]).log10())
                .collect();
            let (lo, hi) = db
                .iter()
                .fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
            assert!(
                hi - lo >= min_db && hi - lo <= 9.0,
                "{tail:?} size {size} mix {mix} frozen {freeze}: {:.1} dB",
                hi - lo
            );
            // Neighbouring steps never jump by more than the pattern does.
            for w in db.windows(2) {
                assert!((w[1] - w[0]).abs() < 4.0, "{tail:?}: {w:?}");
            }
        }
    }

    /// The Texture stage adds no latency, and with every amount at 0 the
    /// engine renders exactly as without it (any secondary values, notes).
    #[test]
    fn texture_off_changes_nothing_and_adds_no_latency() {
        let e = engine(512);
        assert_eq!(e.latency_samples(), 110);
        let n = SR as usize;
        let mut noise = Noise::new(21);
        let (src_l, src_r) = (noise.block(n, 0.5), noise.block(n, 0.5));
        let render = |p: &EngineParams, notes: HeldNotes| {
            let mut e = engine(512);
            let (mut l, mut r) = (src_l.clone(), src_r.clone());
            for (i, (cl, cr)) in l.chunks_mut(512).zip(r.chunks_mut(512)).enumerate() {
                let beats = (i * 512) as f64 * 2.0 / SR as f64;
                let inputs = BlockInputs {
                    notes,
                    ..BlockInputs::default()
                };
                e.process_block_with(cl, cr, &inputs, p, &Transport::playing_at(120.0, beats));
            }
            (l, r)
        };
        let base = render(&EngineParams::default(), HeldNotes::NONE);
        let mut p = EngineParams {
            texture: TextureParams {
                grain_size: 1.0,
                grain_pitch: 1.0,
                noise_bed: NoiseBed::Tuned,
                drift_speed: 1.0,
                ..TextureParams::OFF
            },
            ..EngineParams::default()
        };
        assert!(render(&p, HeldNotes::from_notes([60, 67], 0)) == base);
        p.texture.grain = 0.5;
        assert!(render(&p, HeldNotes::NONE) != base);
    }

    /// Glide, swing, chance, ratchets, every mode and the Ring tail render
    /// the same for any host block size, and on a second run.
    #[test]
    fn motion_render_repeats_across_block_sizes() {
        let mut p = extreme();
        p.chop.glide = 0.5;
        p.chop.swing = 0.3;
        p.chop.tail = ChopTail::Ring;
        p.chop.depth = 0.8;
        p.chop.smooth = 0.3;
        p.chop.patterns[0] = std::array::from_fn(|i| Step {
            mode: StepMode::ALL[i % 8],
            level: (30 + 5 * i) as u8,
            division: (i % 8) as u8,
            ratchet: (i % 4 + 1) as u8,
            chance: if i % 3 == 0 { 50 } else { 100 },
        });
        let n = SR as usize;
        let mut noise = Noise::new(43);
        let src_l = noise.block(n, 0.5);
        let src_r = noise.block(n, 0.5);
        let render = |sizes: &mut dyn FnMut() -> usize| {
            let mut e = engine(512);
            let (mut l, mut r) = (src_l.clone(), src_r.clone());
            let mut pos = 0;
            while pos < n {
                let len = sizes().clamp(1, n - pos);
                let beats = pos as f64 * 120.0 / 60.0 / SR as f64;
                e.process_block(
                    &mut l[pos..pos + len],
                    &mut r[pos..pos + len],
                    None,
                    &p,
                    &Transport::playing_at(120.0, beats),
                );
                pos += len;
            }
            (l, r)
        };
        let reference = render(&mut || 512);
        assert!(reference.0.iter().all(|v| v.is_finite()));
        let mut sizes = Noise::new(5);
        let random = render(&mut || (sizes.next().abs() * 700.0) as usize + 1);
        assert!(reference == random, "block size changed the output");
        assert!(reference == render(&mut || 512), "second run differs");
    }

    #[test]
    fn dead_silence_steps_mute_the_wall() {
        let mut p = EngineParams::default();
        p.chop.smooth = 0.5;
        // The 0.1.0 behaviour (new instances glide and let the tail ring).
        p.chop.glide = 0.0;
        p.chop.tail = ChopTail::Cut;
        p.chop.patterns[0] = std::array::from_fn(|i| {
            if i % 2 == 0 {
                StepMode::FullWall
            } else {
                StepMode::DeadSilence
            }
        })
        .map(Step::of);
        let mut e = engine(512);
        let lat = e.latency_samples() as usize;
        let mut noise = Noise::new(31);
        let n = 24_000;
        let mut l = noise.block(n, 0.8);
        let mut r = noise.block(n, 0.8);
        run(&mut e, &mut l, &mut r, None, &p, 480);
        // Step 1 spans samples 6000..12000 (120 BPM, 1/16, 48 kHz).
        let quiet = &l[6_000 + lat + 480..12_000 + lat];
        assert!(peak(quiet) < 1.0e-4, "{}", peak(quiet));
        assert!(peak(&l[1_000..5_000]) > 0.05);
    }

    #[test]
    fn output_is_independent_of_host_block_size() {
        let mut p = extreme();
        p.chop.smooth = 0.4;
        p.reverb.mix = 0.5;
        p.master_mix = 0.8;
        let n = SR as usize;
        let mut noise = Noise::new(41);
        let src_l = noise.block(n, 0.5);
        let src_r = noise.block(n, 0.5);
        let tap = noise.block(n, 0.2);
        // The sub and the sidechain (pulses) ride along.
        let sub = sine(55.0, 0.3, n);
        let sc: Vec<f32> = (0..n)
            .map(|i| {
                if (i / 6_000) % 2 == 0 {
                    noise.next()
                } else {
                    0.0
                }
            })
            .collect();
        let side = |e: &mut WallEngine,
                    l: &mut [f32],
                    r: &mut [f32],
                    blocks: &mut dyn Iterator<Item = usize>| {
            run_with(
                e,
                l,
                r,
                Some((&tap, &tap)),
                Some(&sub),
                Some((&sc, &sc)),
                &p,
                blocks,
            );
        };

        // One host block larger than the engine's max_block, then random sizes.
        let mut reference = (src_l.clone(), src_r.clone());
        let mut e = engine(512);
        side(
            &mut e,
            &mut reference.0,
            &mut reference.1,
            &mut std::iter::repeat(n),
        );

        let mut e = engine(512);
        let (mut l, mut r) = (src_l.clone(), src_r.clone());
        let mut sizes = Noise::new(5);
        side(
            &mut e,
            &mut l,
            &mut r,
            &mut std::iter::from_fn(|| Some((sizes.next().abs() * 700.0) as usize + 1)),
        );
        assert!(
            reference.0 == l && reference.1 == r,
            "block size changed the output"
        );
    }

    /// Fault 1: a host reset (transport restart) keeps a frozen wall, and a
    /// fresh engine with Freeze on reports it as armed.
    #[test]
    fn host_reset_keeps_a_frozen_wall() {
        let mut p = EngineParams::neutral();
        p.reverb.mix = 1.0;
        p.reverb.size = 0.5;
        let mut e = engine(512);
        let mut noise = Noise::new(5);
        let (mut l, mut r) = (noise.block(SR as usize, 0.3), noise.block(SR as usize, 0.3));
        run(&mut e, &mut l, &mut r, None, &p, 512);
        p.reverb.freeze = true;
        let block = |e: &mut WallEngine, n: usize| {
            let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
            let mut report = EngineReport::default();
            for (cl, cr) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                report = e.process_block(cl, cr, None, &p, &Transport::default());
            }
            (rms(&l), report)
        };
        block(&mut e, 9_600);
        let (before, report) = block(&mut e, 24_000);
        assert!(report.frozen && !report.freeze_armed);
        e.reset();
        let (after, report) = block(&mut e, 24_000);
        assert!(report.frozen && !report.freeze_armed);
        let change = 20.0 * (after / before).log10();
        assert!(before > 1e-2 && change.abs() < 0.5, "{before} -> {after}");

        let mut fresh = engine(512);
        let (out, report) = block(&mut fresh, 512);
        assert!(report.freeze_armed && !report.frozen && out == 0.0);
    }

    /// A frozen wall with Grain at 100 % carries on through a host reset
    /// and a same-rate re-activation (old: the grain ring restarted from
    /// silence, so the cloud dropped out and then piled up). A reset that is
    /// not frozen still clears everything (see the next test).
    #[test]
    fn reset_keeps_a_frozen_grained_wall_moving() {
        let mut p = EngineParams::neutral();
        p.reverb.mix = 1.0;
        p.reverb.size = 0.5;
        p.texture.grain = 1.0;
        p.texture.grain_density = 1.0;
        let mut e = engine(512);
        let mut noise = Noise::new(5);
        let (mut l, mut r) = (noise.block(SR as usize, 0.3), noise.block(SR as usize, 0.3));
        run(&mut e, &mut l, &mut r, None, &p, 512);
        p.reverb.freeze = true;
        // dB levels of 0.5 s windows.
        let windows = |e: &mut WallEngine, k: usize| -> Vec<f32> {
            (0..k)
                .map(|_| {
                    let (mut l, mut r) = (vec![0.0; 24_000], vec![0.0; 24_000]);
                    for (cl, cr) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                        e.process_block(cl, cr, None, &p, &Transport::default());
                    }
                    20.0 * rms(&l).log10()
                })
                .collect()
        };
        windows(&mut e, 2);
        let wall = windows(&mut e, 8);
        let mean = 10.0 * (wall.iter().map(|v| 10.0_f32.powf(v / 10.0)).sum::<f32>() / 8.0).log10();
        for reinit in [false, true] {
            if reinit {
                e.initialize(SR, 512);
            }
            e.reset();
            let after: Vec<f32> = windows(&mut e, 6).iter().map(|v| v - mean).collect();
            eprintln!("re-init {reinit}: {after:+.2?} dB");
            assert!(
                mean > -30.0 && after.iter().all(|v| v.abs() < 1.0),
                "re-init {reinit}: {after:+.2?}"
            );
        }
    }

    #[test]
    fn reset_engine_matches_a_fresh_one() {
        let mut p = extreme();
        p.chop.smooth = 0.7;
        let mut noise = Noise::new(77);
        let src_l = noise.block(SR as usize / 2, 0.6);
        let src_r = noise.block(SR as usize / 2, 0.6);
        // A sub and a sidechain leave state too.
        let sub = sine(45.0, 0.4, SR as usize / 2);
        let sc = noise.block(SR as usize / 2, 0.5);

        // Run both engines from beat 0.25, i.e. starting inside step 1 (Stutter).
        let from_step_one = |e: &mut WallEngine| {
            let (mut l, mut r) = (src_l.clone(), src_r.clone());
            for (i, (cl, cr)) in l.chunks_mut(512).zip(r.chunks_mut(512)).enumerate() {
                let beats = 0.25 + (i * 512) as f64 * 2.0 / SR as f64;
                let at = i * 512..i * 512 + cl.len();
                let inputs = BlockInputs {
                    sub: Some(&sub[at.clone()]),
                    sidechain: Some((&sc[at.clone()], &sc[at])),
                    ..BlockInputs::default()
                };
                e.process_block_with(cl, cr, &inputs, &p, &Transport::playing_at(120.0, beats));
            }
            (l, r)
        };

        // Stop mid-way through the Stutter on step 1, then reset: the next
        // run starts on that same step and must re-capture its slice.
        let mut used = engine(512);
        let (mut l, mut r) = (src_l[..9_000].to_vec(), src_r[..9_000].to_vec());
        let blocks = &mut std::iter::repeat(300);
        run_with(
            &mut used,
            &mut l,
            &mut r,
            None,
            Some(&sub),
            Some((&sc, &sc)),
            &p,
            blocks,
        );
        used.reset();
        let used_out = from_step_one(&mut used);
        let fresh_out = from_step_one(&mut engine(512));
        assert!(used_out == fresh_out, "reset left stale state behind");
    }

    #[test]
    fn odd_shapes_and_rates_do_not_panic() {
        for sr in [22_050.0, 44_100.0, 96_000.0, 192_000.0] {
            let mut e = WallEngine::new();
            e.initialize(sr, 64);
            let p = extreme();
            let t = Transport::stopped(Some(140.0));
            let mut l = vec![0.5; 1_000]; // longer than max_block
            let mut r = vec![-0.5; 700]; // mismatched
            let short_tap = [0.1_f32; 10];
            e.process_block(&mut l, &mut r, Some((&short_tap, &short_tap)), &p, &t);
            e.process_block(&mut [], &mut [], None, &p, &t);
            let mut noise = Noise::new(3);
            let mut l = noise.block(sr as usize, 1.0);
            let mut r = noise.block(sr as usize, 1.0);
            for (cl, cr) in l.chunks_mut(64).zip(r.chunks_mut(64)) {
                e.process_block(cl, cr, None, &p, &t);
            }
            assert!(l
                .iter()
                .chain(r.iter())
                .all(|v| v.is_finite() && v.abs() <= ceiling()));
            e.reset();
        }
    }

    #[test]
    fn report_tracks_step_and_limiter() {
        let mut e = engine(512);
        let mut p = EngineParams::neutral();
        p.chop.patterns[0][3] = Step::of(StepMode::Stutter);
        let mut l = vec![8.0; 512];
        let mut r = vec![8.0; 512];
        // Beat 0.75 is step 3 at 1/16.
        let rep = e.process_block(
            &mut l,
            &mut r,
            None,
            &p,
            &Transport::playing_at(120.0, 0.75),
        );
        assert_eq!(rep.step, 3);
        assert_eq!(rep.step_mode, StepMode::Stutter);
        assert!(rep.gain_reduction_db > 10.0);
        assert!(rep.peak[0] <= ceiling());
    }

    #[test]
    fn initialize_sanitizes_bad_host_values() {
        let mut e = WallEngine::new();
        e.initialize(f32::NAN, 0);
        assert_eq!(e.sample_rate(), WallEngine::DEFAULT_SAMPLE_RATE);
        assert_eq!(e.max_block(), 1);
        let mut l = [0.25_f32; 8];
        let mut r = [0.25_f32; 8];
        e.process_block(
            &mut l,
            &mut r,
            None,
            &EngineParams::default(),
            &Transport::default(),
        );
        assert!(l.iter().all(|v| v.is_finite()));
    }

    /// The favourite use: a frozen chord moved by Breathing (Ring tail,
    /// glide) while new notes play over it through Play Over, then Freeze
    /// is released mid-phrase without a step.
    #[test]
    fn frozen_chord_breathes_under_play_over() {
        let run_case = |play_over: bool| {
            let mut e = engine(512);
            let mut p = EngineParams {
                reverb: ReverbParams {
                    size: 0.7,
                    mix: 1.0,
                    sway: 0.0,
                    play_over,
                    ..ReverbParams::default()
                },
                ..EngineParams::default()
            };
            p.chop.patterns[0] = crate::presets::BREATHING.steps;
            p.chop.rate = ChopRate::Sixteenth;
            let n = (2.0 * SR) as usize;
            let chord: Vec<f32> = (0..n)
                .map(|i| {
                    let t = i as f32 / SR;
                    [110.0_f32, 164.8, 220.0]
                        .iter()
                        .map(|f| 0.15 * (2.0 * (t * f).fract() - 1.0))
                        .sum()
                })
                .collect();
            let (mut l, mut r) = (chord.clone(), chord);
            let mut pos = 0;
            let mut go = |e: &mut WallEngine, l: &mut [f32], r: &mut [f32], p: &EngineParams| {
                for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
                    let beats = pos as f64 * 2.0 / SR as f64;
                    e.process_block(cl, cr, None, p, &Transport::playing_at(120.0, beats));
                    pos += cl.len();
                }
            };
            go(&mut e, &mut l, &mut r, &p);
            p.reverb.freeze = true;
            // 4 s frozen with a melody note on top, then Freeze off.
            let m = (4.0 * SR) as usize;
            let note = sine(659.3, 0.3, m + (SR as usize));
            let (mut l, mut r) = (note.clone(), note);
            let (a, b) = l.split_at_mut(m);
            let (ra, rb) = r.split_at_mut(m);
            go(&mut e, a, ra, &p);
            p.reverb.freeze = false;
            go(&mut e, b, rb, &p);
            l
        };
        let on = run_case(true);
        let off = run_case(false);
        let w = (0.1 * SR) as usize;
        let levels: Vec<f32> = on[..(4.0 * SR) as usize]
            .chunks(w)
            .map(|c| 20.0 * rms(c).log10())
            .collect();
        let (lo, hi) = levels
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        let band = |y: &[f32], f: f32| {
            let wv = std::f32::consts::TAU * f / SR;
            let (mut re, mut im) = (0.0_f64, 0.0_f64);
            for (i, v) in y.iter().enumerate() {
                re += f64::from(*v) * f64::from(wv * i as f32).cos();
                im += f64::from(*v) * f64::from(wv * i as f32).sin();
            }
            10.0 * ((re * re + im * im) / (y.len() as f64).powi(2)).log10()
        };
        let span = (2.0 * SR) as usize..(4.0 * SR) as usize;
        let note_on = band(&on[span.clone()], 659.3);
        let note_off = band(&off[span], 659.3);
        // Around the release of Freeze (4 s): 50 ms windows, no step.
        let at = (4.0 * SR) as usize;
        let k = (0.05 * SR) as usize;
        let step = 20.0 * (rms(&on[at..at + k]) / rms(&on[at - k..at])).log10();
        eprintln!(
            "breath {lo:.1}..{hi:.1} dB, note {note_on:.1} vs muted {note_off:.1} dB, release step {step:.2} dB"
        );
        assert!(hi - lo > 5.0, "the frozen chord does not move: {levels:?}");
        // Reverb mix 100 %: without Play Over the note is muted.
        assert!(note_on > note_off + 20.0, "{note_on:.1} vs {note_off:.1}");
        assert!(step.abs() < 1.5, "{step:.2} dB");
        assert!(on.iter().all(|v| v.is_finite()));
    }

    /// The sub passes every wall stage untouched (clean even with the
    /// wall at its most extreme) and follows the step level in Cut and Ring.
    #[test]
    fn sub_skips_the_wall_and_follows_the_step_level() {
        for tail in [ChopTail::Cut, ChopTail::Ring] {
            let mut p = extreme();
            p.texture = TextureParams::OFF;
            p.chop = ChopParams {
                smooth: 0.5,
                tail,
                ..ChopParams::NEUTRAL
            };
            p.chop.patterns[0] = std::array::from_fn(|i| {
                Step::at(StepMode::FullWall, if i % 2 == 0 { 100 } else { 20 })
            });
            let mut e = engine(512);
            let n = 4 * SR as usize;
            let sub = sine(60.0, 0.3, n);
            let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
            for (k, (cl, cr)) in l.chunks_mut(512).zip(r.chunks_mut(512)).enumerate() {
                let beats = (k * 512) as f64 * 2.0 / SR as f64;
                let inputs = BlockInputs {
                    sub: Some(&sub[k * 512..k * 512 + cl.len()]),
                    ..BlockInputs::default()
                };
                e.process_block_with(cl, cr, &inputs, &p, &Transport::playing_at(120.0, beats));
            }
            assert_eq!(l, r);
            // 6000 samples per step; the wall is 38 samples late, the
            // limiter adds its lookahead.
            let lat = e.latency_samples() as usize;
            let step = |k: usize| rms(&l[k * 6_000 + lat + 600..(k + 1) * 6_000 + lat - 600]);
            for k in 2..10 {
                let want = if k % 2 == 0 { 1.0 } else { 0.2 };
                let got = step(k) / (0.3 / 2.0_f32.sqrt());
                assert!((got / want - 1.0).abs() < 0.05, "{tail:?} step {k}: {got}");
            }
            // Clean: during a full step the output is the sub sine itself.
            let k = 4 * 6_000 + lat + 600;
            let seg = &l[k..k + 4_800];
            let src = &sub[k - lat..k - lat + 4_800];
            let err = seg
                .iter()
                .zip(src)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(err < 1e-4, "{tail:?}: {err}");
        }
    }

    /// Drop Trim scales the FX's drop (the dry input) only: a Drop step at
    /// -6.02 dB is the input at half level, the master dry stays clean.
    #[test]
    fn drop_trim_scales_the_fx_drop_only() {
        let mut p = EngineParams::neutral();
        p.chop.patterns[0] = [Step::of(StepMode::Drop); STEPS];
        p.drop_trim_db = 20.0 * 0.5_f32.log10();
        let mut e = engine(256);
        let lat = e.latency_samples() as usize;
        let n = SR as usize / 2;
        let src = sine(440.0, 0.5, n);
        let (mut l, mut r) = (src.clone(), src.clone());
        run(&mut e, &mut l, &mut r, None, &p, 256);
        for i in lat..n {
            assert!((l[i] - 0.5 * src[i - lat]).abs() < 1e-6, "at {i}");
        }
        // Dry/Wet 0 %: the clean input whatever the trim.
        p.master_mix = 0.0;
        let mut e = engine(256);
        let (mut l, mut r) = (src.clone(), src.clone());
        run(&mut e, &mut l, &mut r, None, &p, 256);
        assert_eq!(&l[lat..], &src[..n - lat]);
    }

    /// Runs `main` (stereo) with an optional sidechain through the neutral
    /// engine with Sidechain at `amount`; returns (L, R).
    fn with_sidechain(
        main: (&[f32], &[f32]),
        sc: Option<(&[f32], &[f32])>,
        amount: f32,
    ) -> (Vec<f32>, Vec<f32>) {
        let mut p = EngineParams::neutral();
        p.pocket.sidechain = amount;
        let mut e = engine(512);
        let (mut l, mut r) = (main.0.to_vec(), main.1.to_vec());
        for (k, (cl, cr)) in l.chunks_mut(256).zip(r.chunks_mut(256)).enumerate() {
            let at = k * 256;
            let inputs = BlockInputs {
                sidechain: sc.map(|(a, b)| (&a[at..at + cl.len()], &b[at..at + cl.len()])),
                ..BlockInputs::default()
            };
            e.process_block_with(cl, cr, &inputs, &p, &Transport::default());
        }
        (l, r)
    }

    /// Sidechain: kick pulses open the centre pocket (deep at 1 kHz in the
    /// mid, the sides untouched), in time with the wall, and let go; no
    /// sidechain, a silent one, or amount 0 change nothing at all.
    #[test]
    fn sidechain_opens_the_centre_pocket() {
        let n = 2 * SR as usize;
        // Mid: 1 kHz; side: 3 kHz (L = m + s, R = m - s).
        let (m, sd) = (sine(1_000.0, 0.2, n), sine(3_000.0, 0.1, n));
        let l: Vec<f32> = m.iter().zip(&sd).map(|(a, b)| a + b).collect();
        let r: Vec<f32> = m.iter().zip(&sd).map(|(a, b)| a - b).collect();
        // A 60 Hz kick (80 ms, -6 dBFS) every 500 ms, from 250 ms.
        let kick: Vec<f32> = (0..n)
            .map(|i| {
                let t = (i as f32 / SR - 0.25).rem_euclid(0.5);
                if t < 0.08 {
                    0.5 * (std::f32::consts::TAU * 60.0 * t).sin()
                } else {
                    0.0
                }
            })
            .collect();
        let (dry_l, dry_r) = with_sidechain((&l, &r), None, 1.0);
        let silent = vec![0.0; n];
        assert_eq!(
            with_sidechain((&l, &r), Some((&silent, &silent)), 1.0),
            (dry_l.clone(), dry_r.clone())
        );
        assert_eq!(
            with_sidechain((&l, &r), Some((&kick, &kick)), 0.0),
            (dry_l.clone(), dry_r.clone())
        );

        let (wl, wr) = with_sidechain((&l, &r), Some((&kick, &kick)), 1.0);
        let lat = engine(512).latency_samples() as usize;
        let mid_side = |l: &[f32], r: &[f32]| -> (Vec<f32>, Vec<f32>) {
            l.iter()
                .zip(r)
                .map(|(a, b)| (0.5 * (a + b), 0.5 * (a - b)))
                .unzip()
        };
        let (mid, side) = mid_side(&wl, &wr);
        let (dry_mid, dry_side) = mid_side(&dry_l, &dry_r);
        let at = |t: f32| (t * SR) as usize + lat;
        let w = (0.01 * SR) as usize;
        // Level change against no sidechain in the 10 ms from `t` (s).
        let duck = |x: &[f32], dry: &[f32], t: f32| {
            20.0 * (rms(&x[at(t)..at(t) + w]) / rms(&dry[at(t)..at(t) + w])).log10()
        };
        let open = duck(&mid, &dry_mid, 0.29);
        let between = duck(&mid, &dry_mid, 0.7);
        eprintln!("mid: {open:.1} dB open, {between:.1} dB 370 ms after the kick");
        assert!(open < -12.0, "{open:.1} dB");
        assert!(between > -1.0, "{between:.1} dB");
        assert!(duck(&side, &dry_side, 0.29).abs() < 0.05, "the sides moved");
        // In time with the wall: shut until the kick, -3 dB within 8 ms.
        assert_eq!(&mid[..at(0.25)], &dry_mid[..at(0.25)]);
        let first = (at(0.25)..at(0.3))
            .step_by(24)
            .find(|i| rms(&mid[*i..*i + 48]) < 0.708 * rms(&dry_mid[*i..*i + 48]))
            .unwrap_or(usize::MAX);
        let ms = (first - at(0.25)) as f32 * 1000.0 / SR;
        eprintln!("-3 dB {ms:.1} ms after the kick");
        assert!(ms < 8.0, "{ms:.1} ms");
        // Small amounts still work (a little, not nothing).
        let (sl, sr) = with_sidechain((&l, &r), Some((&kick, &kick)), 0.02);
        let (m2, _) = mid_side(&sl, &sr);
        let small = duck(&m2, &dry_mid, 0.29);
        assert!((-0.6..-0.05).contains(&small), "2 %: {small:.2} dB");
    }

    /// The sub sleeps while silent and resumes exactly: through a neutral
    /// wall the output is the sub, latency-delayed, across the gaps.
    #[test]
    fn silent_sub_sleeps_and_resumes_exactly() {
        let n = SR as usize;
        let sub: Vec<f32> = sine(70.0, 0.3, n)
            .into_iter()
            .enumerate()
            .map(|(i, v)| {
                if (12_000..30_000).contains(&i) || i < 500 {
                    0.0
                } else {
                    v
                }
            })
            .collect();
        let mut e = engine(512);
        let lat = e.latency_samples() as usize;
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        let blocks = &mut [37, 512, 100, 700].into_iter().cycle();
        run_with(
            &mut e,
            &mut l,
            &mut r,
            None,
            Some(&sub),
            None,
            &EngineParams::neutral(),
            blocks,
        );
        for i in lat..n {
            assert!(
                (l[i] - sub[i - lat]).abs() < 1e-6,
                "at {i}: {} vs {}",
                l[i],
                sub[i - lat]
            );
        }
    }

    /// Hits of a fuzzed chord, each `ring` seconds long: `(seconds, root)`.
    fn hits(n: usize, at: &[(f32, f32)], ring: f32) -> Vec<f32> {
        let mut out = vec![0.0; n];
        for (start, root) in at {
            let start = (start * SR) as usize;
            for (i, x) in out[start..].iter_mut().enumerate() {
                let t = i as f32 / SR;
                if t >= ring {
                    break;
                }
                let s: f32 = [1.0, 1.5, 2.0]
                    .iter()
                    .map(|k| 2.0 * (t * root * k).fract() - 1.0)
                    .sum();
                *x = 0.15 * s * (1.0 - t / ring);
            }
        }
        out
    }

    fn followed(follow: bool) -> EngineParams {
        EngineParams {
            reverb: ReverbParams {
                size: 0.6,
                mix: 1.0,
                sway: 0.3,
                freeze: true,
                follow,
                melt: 0.3,
                ..ReverbParams::NEUTRAL
            },
            ..EngineParams::neutral()
        }
    }

    /// Runs `src` in blocks of `block`; `cues` are absolute sample positions
    /// (`None`: the engine listens), a re-catch is asked for at the start of
    /// the block at `recatch`. Returns the left output and the last report.
    fn follow_run(
        p: &EngineParams,
        src: &[f32],
        block: usize,
        cues: Option<&[usize]>,
        recatch: Option<usize>,
    ) -> (Vec<f32>, EngineReport) {
        let mut e = engine(512);
        let (mut l, mut r) = (src.to_vec(), src.to_vec());
        let mut report = EngineReport::default();
        for (k, (cl, cr)) in l.chunks_mut(block).zip(r.chunks_mut(block)).enumerate() {
            let start = k * block;
            let inputs = BlockInputs {
                cues: match cues {
                    None => CueSource::Detect,
                    Some(cues) => {
                        let mut now = ChordCues::NONE;
                        for at in cues {
                            if (start..start + cl.len()).contains(at) {
                                now.push(at - start);
                            }
                        }
                        CueSource::Notes(now)
                    }
                },
                recatch: recatch.is_some_and(|at| (start..start + cl.len()).contains(&at)),
                ..BlockInputs::default()
            };
            report = e.process_block_with(cl, cr, &inputs, p, &Transport::default());
        }
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        (l, report)
    }

    /// Power around the partials 1 and 1.5 of `root` in `y`, dB.
    fn chord_db(y: &[f32], root: f32) -> f32 {
        let mut power = 0.0;
        for f in [root, 1.5 * root] {
            for k in -6..=6 {
                let w = std::f64::consts::TAU * f64::from(f + k as f32) / f64::from(SR);
                let (mut re, mut im) = (0.0, 0.0);
                for (i, v) in y.iter().enumerate() {
                    let hann =
                        0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / y.len() as f64).cos();
                    re += hann * f64::from(*v) * (w * i as f64).cos();
                    im += hann * f64::from(*v) * (w * i as f64).sin();
                }
                power += re * re + im * im;
            }
        }
        10.0 * (power / (y.len() as f64).powi(2)).max(1e-30).log10() as f32
    }

    const FIRST: f32 = 110.0;
    const SECOND: f32 = 466.2;
    const THIRD: f32 = 740.0;

    /// The FX: hits in the input change the frozen chord. The result does
    /// not depend on the host's block size, nor on where in a block (or in
    /// the engine's own chunks of it) a hit or a note falls.
    #[test]
    fn follow_does_not_depend_on_block_size() {
        let n = 7 * SR as usize;
        let src = hits(n, &[(0.1, FIRST), (2.6, FIRST), (4.013, SECOND)], 1.2);
        let p = followed(true);
        for cues in [None, Some(&[4_800, 124_801, 192_625][..])] {
            let (one, report) = follow_run(&p, &src, 1, cues, None);
            assert!(report.frozen && !report.freeze_armed);
            let tail = &one[n - SR as usize..];
            let apart = chord_db(tail, SECOND) - chord_db(tail, FIRST);
            assert!(apart > 20.0, "did not follow: {apart:.1} dB");
            for block in [64, 4_096] {
                let (other, _) = follow_run(&p, &src, block, cues, None);
                assert!(one == other, "block {block}, notes {}", cues.is_some());
            }
        }
    }

    /// The wall counts as frozen all through a chord change.
    #[test]
    fn a_melting_wall_reports_frozen() {
        let n = 6 * SR as usize;
        let src = hits(n, &[(0.1, FIRST), (2.6, SECOND)], 1.2);
        let at = |s: f32| (s * SR) as usize;
        for end in [2.7, 3.5, 4.2, 6.0] {
            let (_, report) = follow_run(&followed(true), &src[..at(end)], 64, None, None);
            assert!(report.frozen && !report.freeze_armed, "at {end} s");
        }
    }

    /// The detector is switched on by the re-catch in the middle of a ringing
    /// chord, and a hit 100 ms later is already heard.
    #[test]
    fn a_hit_soon_after_the_recatch_request_is_caught() {
        let n = 6 * SR as usize;
        let src = hits(n, &[(0.1, FIRST), (2.6, FIRST), (3.0, SECOND)], 0.5);
        let (y, _) = follow_run(&followed(false), &src, 64, None, Some((2.9 * SR) as usize));
        let tail = &y[n - SR as usize..];
        let apart = chord_db(tail, SECOND) - chord_db(tail, FIRST);
        assert!(apart > 20.0, "missed: {apart:.1} dB");
    }

    /// Playback starts (the host resets) on a chord: it is the next chord of
    /// a kept wall, from the first sample on.
    #[test]
    fn a_song_that_starts_on_a_chord_is_followed_after_a_reset() {
        let p = followed(true);
        let mut e = engine(512);
        let play = |e: &mut WallEngine, root| {
            let mut l = hits(4 * SR as usize, &[(0.0, root)], 1.5);
            let mut r = l.clone();
            for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
                e.process_block(cl, cr, None, &p, &Transport::default());
            }
            let tail = &l[3 * SR as usize..];
            chord_db(tail, SECOND) - chord_db(tail, FIRST)
        };
        assert!(play(&mut e, FIRST) < -20.0);
        e.reset();
        let apart = play(&mut e, SECOND);
        assert!(apart > 20.0, "missed: {apart:.1} dB");
    }

    /// The FX waits armed over a noisy input. The noise locks Freeze, but it
    /// does not set the level: the chords are as loud as without it.
    #[test]
    fn noise_before_the_first_chord_does_not_set_the_level() {
        let p = followed(true);
        for noise_s in [0.6, 4.0] {
            let at: Vec<(f32, f32)> = [FIRST, SECOND, FIRST, SECOND, FIRST]
                .iter()
                .enumerate()
                .map(|(i, root)| (noise_s + 4.0 * i as f32, *root))
                .collect();
            let n = ((noise_s + 20.0) * SR) as usize;
            let walls = |noise_db: Option<f32>| {
                let mut src = hits(n, &at, 1.2);
                if let Some(level) = noise_db {
                    // (`rms` of `Noise` is 0.577 of its amplitude.)
                    let amp = crate::util::db_to_gain(level) / 0.577;
                    let len = (noise_s * SR) as usize;
                    src[..len].copy_from_slice(&Noise::new(9).block(len, amp));
                }
                let (y, _) = follow_run(&p, &src, 256, None, None);
                let levels: Vec<f32> = at
                    .iter()
                    .map(|(t, _)| {
                        let end = ((t + 4.0) * SR) as usize;
                        20.0 * rms(&y[end - SR as usize..end]).log10()
                    })
                    .collect();
                let (click, _) = spike(&y[(noise_s * SR) as usize..]);
                eprintln!("noise {noise_db:?} for {noise_s} s: {levels:.1?} dB, click {click:.2}");
                assert!(click < 2.0, "click {click}");
                levels
            };
            let fresh = walls(None);
            for level in [-50.0, -40.0] {
                for (a, b) in walls(Some(level)).iter().zip(&fresh) {
                    assert!((a - b).abs() < 3.0, "{level} dBFS: {a:.1} / {b:.1} dB");
                }
            }
        }
    }

    /// A re-catch with Follow off waits for the next hit. The chord that is
    /// still sounding when it is asked for does not use it up.
    #[test]
    fn recatch_takes_the_next_hit_not_the_sounding_chord() {
        let n = 9 * SR as usize;
        let src = hits(
            n,
            &[(0.1, FIRST), (2.6, FIRST), (4.0, SECOND), (6.0, THIRD)],
            1.3,
        );
        let last = |recatch| {
            let (y, _) = follow_run(&followed(false), &src, 64, None, recatch);
            let tail = &y[n - SR as usize..];
            [FIRST, SECOND, THIRD].map(|root| chord_db(tail, root))
        };
        let off = last(None);
        assert!(off[0] > off[1] + 20.0 && off[0] > off[2] + 20.0, "{off:?}");
        let on = last(Some((2.9 * SR) as usize));
        assert!(on[1] > on[0] + 20.0 && on[1] > on[2] + 20.0, "{on:?}");
    }
}
