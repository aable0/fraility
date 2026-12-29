//! Chord cues: "a new chord starts here", sample-accurate, for Follow.
//!
//! The synth passes its note-ons through a [`CueGate`]; the FX finds hits in
//! its input with an [`OnsetDetector`]. Neither allocates.

use crate::util::{db_to_gain, flush_denormal, ms_to_samples, sanitize, time_coeff};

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

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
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
// trails it (the level just before). A hit makes the first jump ahead.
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
/// The detector listens again once fast is back within this ratio of slow.
const REARM_RATIO: f32 = 1.2;
/// Quieter than this is noise floor, never a chord.
const FLOOR_DB: f32 = -50.0;
/// Closest two cues can be.
const SPACING_MS: f32 = 250.0;
/// Input clamp, so a wild sample cannot park the envelopes up high.
const INPUT_LIMIT: f32 = 64.0;

/// Finds new hits in a stereo signal.
#[derive(Debug, Clone, Copy, Default)]
pub struct OnsetDetector {
    fast_attack: f32,
    fast_release: f32,
    slow_attack: f32,
    slow_release: f32,
    floor: f32,
    spacing: u32,
    fast: f32,
    slow: f32,
    armed: bool,
    /// Samples left before another cue is allowed.
    hold: u32,
}

impl OnsetDetector {
    pub fn initialize(&mut self, sample_rate: f32) {
        self.fast_attack = time_coeff(FAST_ATTACK_MS, sample_rate);
        self.fast_release = time_coeff(FAST_RELEASE_MS, sample_rate);
        self.slow_attack = time_coeff(SLOW_ATTACK_MS, sample_rate);
        self.slow_release = time_coeff(SLOW_RELEASE_MS, sample_rate);
        self.floor = db_to_gain(FLOOR_DB);
        self.spacing = ms_to_samples(SPACING_MS, sample_rate);
        self.reset();
    }

    pub fn reset(&mut self) {
        self.fast = 0.0;
        self.slow = 0.0;
        self.armed = true;
        self.hold = 0;
    }

    /// Runs over one block and returns where in it new chords start.
    pub fn process(&mut self, left: &[f32], right: &[f32]) -> ChordCues {
        let mut cues = ChordCues::NONE;
        for (at, (&l, &r)) in left.iter().zip(right).enumerate() {
            let x = sanitize(l, INPUT_LIMIT)
                .abs()
                .max(sanitize(r, INPUT_LIMIT).abs());
            let fast = if x > self.fast {
                self.fast_attack
            } else {
                self.fast_release
            };
            self.fast = flush_denormal(x + fast * (self.fast - x));
            let slow = if self.fast > self.slow {
                self.slow_attack
            } else {
                self.slow_release
            };
            self.slow = flush_denormal(self.fast + slow * (self.slow - self.fast));

            self.hold = self.hold.saturating_sub(1);
            self.armed |= self.fast < self.slow * REARM_RATIO;
            if self.armed
                && self.hold == 0
                && self.fast > self.floor
                && self.fast > self.slow * ONSET_RATIO
            {
                cues.push(at);
                self.armed = false;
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

    fn samples(ms: f32) -> usize {
        ms_to_samples(ms, SR) as usize
    }

    fn detector() -> OnsetDetector {
        let mut d = OnsetDetector::default();
        d.initialize(SR);
        d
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
    fn plucks() -> Vec<f32> {
        let mut out = vec![0.0; samples(2100.0)];
        for (start, amp) in PLUCK_STARTS_MS.into_iter().zip([0.5, 0.25, 0.5, 0.5]) {
            let start = samples(start);
            for (i, x) in out[start..].iter_mut().enumerate() {
                let t = i as f32 / SR;
                *x += amp * (-t / 0.25).exp() * (TAU * 220.0 * t).sin();
            }
        }
        out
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
        let found = cues(&plucks());
        assert_eq!(found.len(), 4, "{found:?}");
        for (at, start) in found.into_iter().zip(PLUCK_STARTS_MS) {
            let start = samples(start);
            assert!(
                (start..=start + samples(15.0)).contains(&at),
                "cue at {at}, pluck at {start}"
            );
        }
    }

    #[test]
    fn either_channel_can_cue() {
        let signal = plucks();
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

    #[test]
    fn hits_closer_than_the_spacing_share_a_cue() {
        let mut signal = vec![0.0; samples(1000.0)];
        // Short bursts: the detector has re-armed well before the next one.
        for start in [0.0, 120.0, 400.0] {
            let at = samples(start);
            signal[at..at + samples(10.0)].fill(0.5);
        }
        let found = cues(&signal);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0], 0);
        assert!(
            found[1].abs_diff(samples(400.0)) < samples(1.0),
            "{found:?}"
        );
    }

    #[test]
    fn onsets_do_not_depend_on_block_size() {
        let signal = plucks();
        let reference = cues(&signal);
        assert_eq!(reference.len(), 4);
        for block in [1, 64, 4096, signal.len()] {
            let found = detect(&mut detector(), &signal, &signal, block);
            assert_eq!(found, reference, "block {block}");
        }
    }

    #[test]
    fn reset_equals_fresh() {
        let signal = plucks();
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
        let signal = plucks();
        assert_eq!(detect(&mut d, &signal, &signal, 256), cues(&signal));
    }
}
