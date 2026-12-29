//! Chord cues: "a new chord starts here", sample-accurate, for Follow.
//!
//! The synth passes its note-ons through a [`CueGate`]; the FX finds hits in
//! its input with an [`OnsetDetector`]. Neither allocates.
//!
//! The detector listens for attacks, so a smooth legato change with none may be
//! missed.

use crate::biquad::{Biquad, Coeffs};
use crate::util::{db_to_gain, flush_denormal, ms_to_samples, sanitize, time_coeff};
use std::f32::consts::FRAC_1_SQRT_2;

/// Notes closer than this to the last cue are a strum and join it.
pub const STRUM_MS: f32 = 150.0;

/// Most cues one block can carry.
const MAX_CUES: usize = 4;

/// The cues of one block, as sample offsets into it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChordCues {
    at: [usize; MAX_CUES],
    len: usize,
}

impl ChordCues {
    pub const NONE: Self = Self {
        at: [0; MAX_CUES],
        len: 0,
    };

    /// Adds a cue. Offsets must arrive in ascending order; a full list drops
    /// the new one.
    #[inline]
    pub fn push(&mut self, at: usize) {
        if let Some(slot) = self.at.get_mut(self.len) {
            *slot = at;
            self.len += 1;
        }
    }

    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.at.iter().take(self.len).copied()
    }

    /// The cues within `len` samples from `start` on, as offsets from there.
    pub fn within(&self, start: usize, len: usize) -> Self {
        let mut cues = Self::NONE;
        for at in self.iter() {
            if (start..start.saturating_add(len)).contains(&at) {
                cues.push(at - start);
            }
        }
        cues
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Where the chord cues of a block come from.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum CueSource {
    /// Hits in the engine's input (FX).
    #[default]
    Detect,
    /// Note-ons, as offsets into the block (synth).
    Notes(ChordCues),
}

/// Turns note-ons into cues: one per chord, however it is strummed.
///
/// Call `accept` at each note-on, with `advance` covering the samples between.
#[derive(Debug, Clone, Copy)]
pub struct CueGate {
    strum: u32,
    /// Samples since the last accepted cue; `u32::MAX` when there is none.
    since: u32,
}

impl Default for CueGate {
    fn default() -> Self {
        Self {
            strum: 0,
            since: u32::MAX,
        }
    }
}

impl CueGate {
    pub fn initialize(&mut self, sample_rate: f32) {
        self.strum = ms_to_samples(STRUM_MS, sample_rate);
        self.reset();
    }

    pub fn reset(&mut self) {
        self.since = u32::MAX;
    }

    /// Whether a note starting now begins a new chord.
    #[inline]
    pub fn accept(&mut self) -> bool {
        let new_chord = self.since > self.strum;
        if new_chord {
            self.since = 0;
        }
        new_chord
    }

    #[inline]
    pub fn advance(&mut self, samples: usize) {
        let samples = u32::try_from(samples).unwrap_or(u32::MAX);
        self.since = self.since.saturating_add(samples);
    }
}

// The detector compares a fast envelope (the level now) with a slow one that
// trails it (the level just before). A hit makes the first jump ahead. It does
// so twice: on the whole signal, and on the highs alone, where a new pick
// attack stands out over a chord that is still ringing.
/// Fast envelope: quick up, so a cue lands within a few ms of the hit.
const FAST_ATTACK_MS: f32 = 1.0;
/// Long enough not to follow the cycles of a low note.
const FAST_RELEASE_MS: f32 = 50.0;
/// Short, so swells and beating notes are tracked rather than cued.
const SLOW_ATTACK_MS: f32 = 40.0;
/// Short, so a ringing tail does not hide the next, softer hit.
const SLOW_RELEASE_MS: f32 = 60.0;
/// Fast over slow that counts as a hit (6 dB), above what tremolo reaches.
const ONSET_RATIO: f32 = 2.0;
/// A band listens again once its fast is back within this ratio of its slow.
const REARM_RATIO: f32 = 1.2;
/// Quieter than this is noise floor, never a chord.
const FLOOR_DB: f32 = -50.0;
/// Cutoff of the high band (24 dB per octave): above the body of guitar and
/// piano notes.
const HIGH_HZ: f32 = 2500.0;
/// The high band's floor; less of a signal lives up there.
const HIGH_FLOOR_DB: f32 = -50.0;
/// Closest two cues can be. A hit just inside it still cues, as soon as it is
/// over: a player's fast chords are never spaced exactly, and a wall that is
/// a few ms late is better than one that misses the chord.
const SPACING_MS: f32 = 250.0;
/// Time to take in a signal that already sounds: a cycle of a low note.
const JOIN_MS: f32 = 20.0;
/// Input clamp, so a wild sample cannot park the envelopes up high.
const INPUT_LIMIT: f32 = 64.0;

/// The envelope time constants, as one-pole coefficients.
#[derive(Debug, Clone, Copy, Default)]
struct Times {
    fast_attack: f32,
    fast_release: f32,
    slow_attack: f32,
    slow_release: f32,
}

/// The envelope pair of one band.
#[derive(Debug, Clone, Copy, Default)]
struct Band {
    floor: f32,
    fast: f32,
    slow: f32,
    armed: bool,
}

impl Band {
    fn reset(&mut self) {
        self.fast = 0.0;
        self.slow = 0.0;
        self.armed = true;
    }

    /// Takes the level now for the level before: nothing is a jump.
    #[inline]
    fn settle(&mut self) {
        self.slow = self.fast;
    }

    /// Takes one rectified sample; true while the band is jumping.
    #[inline]
    fn jumps(&mut self, x: f32, t: &Times) -> bool {
        let fast = if x > self.fast {
            t.fast_attack
        } else {
            t.fast_release
        };
        self.fast = flush_denormal(x + fast * (self.fast - x));
        let slow = if self.fast > self.slow {
            t.slow_attack
        } else {
            t.slow_release
        };
        self.slow = flush_denormal(self.fast + slow * (self.slow - self.fast));
        self.armed |= self.fast < self.slow * REARM_RATIO;
        self.armed && self.fast > self.floor && self.fast > self.slow * ONSET_RATIO
    }
}

/// Two highpasses in a row, so the body of a ringing chord stays out.
#[inline]
fn steep(filters: &mut [Biquad; 2], x: f32) -> f32 {
    let [first, second] = filters;
    second.process(first.process(x))
}

/// Finds new hits in a stereo signal.
#[derive(Debug, Clone, Copy, Default)]
pub struct OnsetDetector {
    times: Times,
    full: Band,
    high: Band,
    /// Left and right of the high band.
    highpass: [[Biquad; 2]; 2],
    spacing: u32,
    /// Samples left before another cue is allowed.
    hold: u32,
    /// Samples left of settling onto a signal that already sounds.
    joining: u32,
    join_len: u32,
}

impl OnsetDetector {
    pub fn initialize(&mut self, sample_rate: f32) {
        self.times = Times {
            fast_attack: time_coeff(FAST_ATTACK_MS, sample_rate),
            fast_release: time_coeff(FAST_RELEASE_MS, sample_rate),
            slow_attack: time_coeff(SLOW_ATTACK_MS, sample_rate),
            slow_release: time_coeff(SLOW_RELEASE_MS, sample_rate),
        };
        self.full.floor = db_to_gain(FLOOR_DB);
        self.high.floor = db_to_gain(HIGH_FLOOR_DB);
        let coeffs = Coeffs::highpass(HIGH_HZ, FRAC_1_SQRT_2, sample_rate);
        for filter in self.highpass.iter_mut().flatten() {
            filter.coeffs = coeffs;
        }
        self.spacing = ms_to_samples(SPACING_MS, sample_rate);
        self.join_len = ms_to_samples(JOIN_MS, sample_rate);
        self.reset();
    }

    pub fn reset(&mut self) {
        self.full.reset();
        self.high.reset();
        for filter in self.highpass.iter_mut().flatten() {
            filter.reset();
        }
        self.hold = 0;
        self.joining = 0;
    }

    /// Starts in mid-signal: what already sounds is not a hit.
    pub fn join(&mut self) {
        self.reset();
        self.joining = self.join_len;
    }

    /// Runs over one block and returns where in it new chords start.
    pub fn process(&mut self, left: &[f32], right: &[f32]) -> ChordCues {
        let mut cues = ChordCues::NONE;
        let [high_left, high_right] = &mut self.highpass;
        for (at, (&l, &r)) in left.iter().zip(right).enumerate() {
            let l = sanitize(l, INPUT_LIMIT);
            let r = sanitize(r, INPUT_LIMIT);
            let high = steep(high_left, l).abs().max(steep(high_right, r).abs());
            // Both bands run on every sample, whichever of them jumps.
            let full_jumps = self.full.jumps(l.abs().max(r.abs()), &self.times);
            let high_jumps = self.high.jumps(high, &self.times);

            if self.joining > 0 {
                self.joining -= 1;
                self.full.settle();
                self.high.settle();
                continue;
            }
            self.hold = self.hold.saturating_sub(1);
            if self.hold == 0 && (full_jumps || high_jumps) {
                cues.push(at);
                // Both bands wait for their level to settle before they
                // listen again; `hold` alone sets the closest spacing.
                self.full.armed = false;
                self.high.armed = false;
                self.hold = self.spacing;
            }
        }
        cues
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{sine, Noise, SR};
    use std::f32::consts::TAU;

    const RATES: [f32; 3] = [44_100.0, SR, 96_000.0];

    fn samples_at(ms: f32, sr: f32) -> usize {
        ms_to_samples(ms, sr) as usize
    }

    fn samples(ms: f32) -> usize {
        samples_at(ms, SR)
    }

    fn detector_at(sr: f32) -> OnsetDetector {
        let mut d = OnsetDetector::default();
        d.initialize(sr);
        d
    }

    fn detector() -> OnsetDetector {
        detector_at(SR)
    }

    /// Absolute cue positions when `left`/`right` arrive in blocks of `block`.
    fn detect(d: &mut OnsetDetector, left: &[f32], right: &[f32], block: usize) -> Vec<usize> {
        let mut out = Vec::new();
        for (b, (l, r)) in left.chunks(block).zip(right.chunks(block)).enumerate() {
            out.extend(d.process(l, r).iter().map(|at| b * block + at));
        }
        out
    }

    fn cues(signal: &[f32]) -> Vec<usize> {
        detect(&mut detector(), signal, signal, 256)
    }

    const PLUCK_STARTS_MS: [f32; 4] = [100.0, 600.0, 1100.0, 1600.0];

    /// Four 220 Hz plucks, each ringing into the next; the second is 6 dB down.
    fn plucks(sr: f32) -> Vec<f32> {
        let mut out = vec![0.0; samples_at(2100.0, sr)];
        for (start, amp) in PLUCK_STARTS_MS.into_iter().zip([0.5, 0.25, 0.5, 0.5]) {
            let start = samples_at(start, sr);
            for (i, x) in out[start..].iter_mut().enumerate() {
                let t = i as f32 / sr;
                *x += amp * (-t / 0.25).exp() * (TAU * 220.0 * t).sin();
            }
        }
        out
    }

    const STRUMS: usize = 6;

    fn strum_start(i: usize, sr: f32) -> usize {
        samples_at(100.0 + 1000.0 * i as f32, sr)
    }

    /// Guitar-like strums 1 s apart, every other one 6 dB down: four notes
    /// spread over `spread_ms`, each with `pick` noise at its start, upper
    /// harmonics that die fast and a body (time constant 2 s) that rings into
    /// the next.
    fn strums(spread_ms: f32, pick: f32, sr: f32) -> Vec<f32> {
        const CHORDS: [[f32; 4]; 2] = [
            [110.0, 164.81, 220.0, 277.18],
            [98.0, 146.83, 196.0, 246.94],
        ];
        let mut out = vec![0.0; strum_start(STRUMS, sr)];
        let mut noise = Noise::new(11);
        for i in 0..STRUMS {
            let level = if i % 2 == 0 { 0.08 } else { 0.04 };
            for (n, f) in CHORDS[i % 2].into_iter().enumerate() {
                let start = strum_start(i, sr) + samples_at(spread_ms * n as f32 / 3.0, sr);
                let mut last = 0.0;
                for (j, x) in out[start..].iter_mut().enumerate() {
                    let t = j as f32 / sr;
                    let body = (-t / 2.0).exp();
                    let (upper, top) = ((-t / 0.2).exp(), (-t / 0.1).exp());
                    let mut note = 0.0;
                    for k in 1..=20 {
                        let decay = match k {
                            1..=4 => body,
                            5..=8 => upper,
                            _ => top,
                        };
                        note += decay * (TAU * f * k as f32 * t).sin() / k as f32;
                    }
                    if t < 0.02 {
                        let white = noise.next();
                        note += pick * (white - last) * (-t / 0.004).exp();
                        last = white;
                    }
                    *x += level * note;
                }
            }
        }
        out
    }

    fn assert_one_cue_per_strum(spread_ms: f32, pick: f32) {
        for sr in RATES {
            let signal = strums(spread_ms, pick, sr);
            let found = detect(&mut detector_at(sr), &signal, &signal, 256);
            assert_eq!(found.len(), STRUMS, "{sr} Hz: {found:?}");
            for (i, at) in found.into_iter().enumerate() {
                let start = strum_start(i, sr);
                assert!(
                    (start..=start + samples_at(15.0, sr)).contains(&at),
                    "{sr} Hz: cue at {at}, strum at {start}"
                );
            }
        }
    }

    /// Naive saws, two per note slightly detuned, with 5 Hz vibrato of
    /// `depth` (fraction of the pitch).
    fn saw_chord(n: usize, detune: f32, depth: f32) -> Vec<f32> {
        let mut out = vec![0.0; n];
        for f in [130.81, 164.81, 196.0, 246.94] {
            for f in [f, f * (1.0 + detune)] {
                let mut phase = 0.0_f32;
                for (i, x) in out.iter_mut().enumerate() {
                    let lfo = (TAU * 5.0 * i as f32 / SR).sin();
                    phase = (phase + f * (1.0 + depth * lfo) / SR).fract();
                    *x += 0.08 * (2.0 * phase - 1.0);
                }
            }
        }
        out
    }

    #[test]
    fn strums_over_a_long_ringing_tail_each_cue_once() {
        assert_one_cue_per_strum(0.0, 1.0);
    }

    #[test]
    fn a_spread_strum_is_one_cue() {
        assert_one_cue_per_strum(40.0, 1.0);
    }

    /// The upper harmonics alone give a soft attack away, so the ringing body
    /// must stay out of the high band.
    #[test]
    fn a_strum_without_pick_noise_still_cues() {
        assert_one_cue_per_strum(40.0, 0.0);
    }

    #[test]
    fn bright_steady_material_does_not_cue() {
        let n = samples(5000.0);
        for (name, signal) in [
            ("detuned saws", saw_chord(n, 0.004, 0.0)),
            ("wider detune", saw_chord(n, 0.012, 0.0)),
            ("vibrato", saw_chord(n, 0.0, 0.01)),
            ("deep vibrato", saw_chord(n, 0.004, 0.03)),
            ("hiss", Noise::new(5).block(n, 0.05)),
            ("faint hiss", Noise::new(9).block(n, 0.006)),
        ] {
            let found = cues(&signal);
            assert!(found.len() <= 1, "{name}: {found:?}");
        }
    }

    #[test]
    fn strummed_notes_are_one_cue() {
        let mut gate = CueGate::default();
        gate.initialize(SR);
        assert!(gate.accept());
        gate.advance(samples(50.0));
        assert!(!gate.accept());
        gate.advance(samples(99.0));
        assert!(!gate.accept());
        // 151 ms after the accepted cue; the rejected notes do not extend it.
        gate.advance(samples(2.0));
        assert!(gate.accept());
        assert!(!gate.accept());
        gate.reset();
        assert!(gate.accept());
        gate.advance(usize::MAX);
        gate.advance(usize::MAX);
        assert!(gate.accept());
    }

    #[test]
    fn cues_are_ordered_and_bounded() {
        let mut c = ChordCues::default();
        assert_eq!(c, ChordCues::NONE);
        assert!(c.is_empty());
        assert_eq!(c.iter().next(), None);
        for at in [3, 3, 40, 500, 6000, 70000] {
            c.push(at);
        }
        assert!(!c.is_empty());
        assert_eq!(c.iter().collect::<Vec<_>>(), vec![3, 3, 40, 500]);
    }

    #[test]
    fn plucks_over_a_ringing_tail_each_cue_once() {
        for sr in RATES {
            let signal = plucks(sr);
            let found = detect(&mut detector_at(sr), &signal, &signal, 256);
            assert_eq!(found.len(), 4, "{sr} Hz: {found:?}");
            for (at, start) in found.into_iter().zip(PLUCK_STARTS_MS) {
                let start = samples_at(start, sr);
                assert!(
                    (start..=start + samples_at(15.0, sr)).contains(&at),
                    "{sr} Hz: cue at {at}, pluck at {start}"
                );
            }
        }
    }

    #[test]
    fn either_channel_can_cue() {
        let signal = plucks(SR);
        let silent = vec![0.0; signal.len()];
        let both = cues(&signal);
        assert_eq!(detect(&mut detector(), &signal, &silent, 256), both);
        assert_eq!(detect(&mut detector(), &silent, &signal, 256), both);
    }

    #[test]
    fn steady_tone_hum_and_noise_cue_at_most_once() {
        let n = samples(5000.0);
        let tremolo: Vec<f32> = sine(220.0, 0.25, n)
            .into_iter()
            .zip(sine(5.0, 3.0, n))
            .map(|(x, db)| x * db_to_gain(db))
            .collect();
        // Close notes beat against each other; the swell is not a new chord.
        let chord = |freqs: &[f32]| -> Vec<f32> {
            let mut out = vec![0.0; n];
            for &f in freqs {
                for (o, x) in out.iter_mut().zip(sine(f, 0.15, n)) {
                    *o += x;
                }
            }
            out
        };
        for (name, signal) in [
            ("tone", sine(220.0, 0.25, n)),
            ("low tone", sine(30.0, 0.3, n)),
            ("hum", sine(50.0, 0.25, n)),
            ("noise", Noise::new(7).block(n, 0.25)),
            ("tremolo", tremolo),
            ("beating pair", chord(&[220.0, 222.0])),
            ("chord", chord(&[220.0, 277.18, 329.63])),
            ("low chord", chord(&[55.0, 69.3, 82.4])),
        ] {
            let found = cues(&signal);
            assert!(found.len() <= 1, "{name}: {found:?}");
        }
    }

    #[test]
    fn silence_and_noise_floor_never_cue() {
        let n = samples(5000.0);
        assert_eq!(cues(&vec![0.0; n]), Vec::<usize>::new());
        let floor = Noise::new(3).block(n, db_to_gain(-60.0));
        assert_eq!(cues(&floor), Vec::<usize>::new());
    }

    /// Cues for 10 ms bursts at these times (ms); the detector has re-armed
    /// well before each next one.
    fn burst_cues(starts: &[f32]) -> Vec<usize> {
        let mut signal = vec![0.0; samples(1000.0)];
        for start in starts {
            let at = samples(*start);
            signal[at..at + samples(10.0)].fill(0.5);
        }
        cues(&signal)
    }

    /// 250 ms apart: two chords. Well inside that: one. Just inside it (a
    /// player's 250 ms are never exact) the second still counts, as soon as
    /// the spacing allows.
    #[test]
    fn hits_closer_than_the_spacing_share_a_cue() {
        assert_eq!(burst_cues(&[0.0, 120.0]), [0]);
        assert_eq!(burst_cues(&[0.0, 200.0]), [0]);
        assert_eq!(burst_cues(&[0.0, 242.0]), [0, samples(250.0)]);
        for gap in [251.0, 260.0, 400.0] {
            let found = burst_cues(&[0.0, gap]);
            assert_eq!(found.len(), 2, "{gap} ms: {found:?}");
            assert!(
                found[1].abs_diff(samples(gap)) < samples(1.0),
                "{gap} ms: {found:?}"
            );
        }
    }

    /// Switched on while a chord rings: that chord is no cue, the next hit is,
    /// however soon it comes.
    #[test]
    fn joining_a_sounding_signal_cues_only_the_next_hit() {
        for sr in RATES {
            for (name, freq) in [("chord", 220.0), ("bass", 41.2)] {
                for hit_ms in [30.0, 100.0, 180.0] {
                    let hit = samples_at(hit_ms, sr);
                    let signal: Vec<f32> = (0..samples_at(1000.0, sr))
                        .map(|i| {
                            let t = i as f32 / sr;
                            let mut x = 0.1 * (TAU * freq * t + 1.0).sin();
                            if i >= hit {
                                x += 0.5 * (TAU * 330.0 * (t - hit as f32 / sr)).sin();
                            }
                            x
                        })
                        .collect();
                    let mut d = detector_at(sr);
                    d.join();
                    let ringing = detect(&mut d, &signal[..hit], &signal[..hit], 64);
                    assert_eq!(ringing, [], "{name}, {sr} Hz");
                    let found = detect(&mut d, &signal[hit..], &signal[hit..], 64);
                    assert_eq!(found.len(), 1, "{name}, {hit_ms} ms, {sr} Hz: {found:?}");
                    assert!(found[0] < samples_at(15.0, sr), "{found:?}");
                }
            }
        }
    }

    #[test]
    fn onsets_do_not_depend_on_block_size() {
        let signal = plucks(SR);
        let reference = cues(&signal);
        assert_eq!(reference.len(), 4);
        let long = strums(40.0, 1.0, SR);
        let long_reference = cues(&long);
        for block in [1, 64, 4096] {
            let found = detect(&mut detector(), &long, &long, block);
            assert_eq!(found, long_reference, "strums, block {block}");
        }
        for block in [1, 64, 4096, signal.len()] {
            let found = detect(&mut detector(), &signal, &signal, block);
            assert_eq!(found, reference, "block {block}");
        }
    }

    #[test]
    fn reset_equals_fresh() {
        let signal = plucks(SR);
        let mut d = detector();
        let first = detect(&mut d, &signal, &signal, 256);
        d.reset();
        assert_eq!(detect(&mut d, &signal, &signal, 256), first);
    }

    #[test]
    fn nan_and_inf_do_not_stick() {
        let mut d = detector();
        let bad = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        assert!(d.process(&bad, &bad).is_empty());
        d.process(&[1.0e30], &[-1.0e30]);
        let silence = vec![0.0; samples(1000.0)];
        assert!(d.process(&silence, &silence).is_empty());
        let signal = plucks(SR);
        assert_eq!(detect(&mut d, &signal, &signal, 256), cues(&signal));
    }
}
