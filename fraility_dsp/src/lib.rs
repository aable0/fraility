//! Shared "Wall Engine" DSP core for Fraility Synth and Fraility FX.
//!
//! Phase 1: a placeholder engine that passes stereo audio through unchanged.
//! The real stages (Dirt 1, Lush Reverb, Sculpt EQ, Dirt 2, Chop Sequencer,
//! Mix Pocket) arrive in Phase 2. Everything called from the audio thread here
//! must stay allocation-free and panic-free.

pub mod biquad;
pub mod chop;
pub mod dirt;
pub mod params;
pub mod pocket;
pub mod reverb;
pub mod sculpt;
pub mod util;

#[cfg(test)]
pub(crate) mod test_util;

pub use params::*;

/// The shared processing chain that both plugins feed into.
#[derive(Debug, Clone)]
pub struct WallEngine {
    sample_rate: f32,
    max_block: usize,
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
        Self {
            sample_rate: Self::DEFAULT_SAMPLE_RATE,
            max_block: Self::DEFAULT_MAX_BLOCK,
        }
    }

    /// Called from the plugin's `initialize()` (not real-time). Future stages
    /// will pre-allocate their delay lines and buffers here.
    pub fn initialize(&mut self, sample_rate: f32, max_block: usize) {
        self.sample_rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            Self::DEFAULT_SAMPLE_RATE
        };
        self.max_block = max_block.max(1);
    }

    /// Clears all internal state (tails, ring buffers, envelopes).
    pub fn reset(&mut self) {}

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn max_block(&self) -> usize {
        self.max_block
    }

    /// Processes one stereo block in place. If the slices differ in length,
    /// only the common prefix is touched.
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        let (_left, _right) = (&mut left[..n], &mut right[..n]);
        // Passthrough placeholder: stages will process `_left`/`_right` here.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_is_bit_identical() {
        let mut engine = WallEngine::new();
        engine.initialize(48_000.0, 256);
        let src_l: Vec<f32> = (0..256).map(|i| (i as f32 * 0.01).sin()).collect();
        let src_r: Vec<f32> = (0..256).map(|i| (i as f32 * 0.02).cos()).collect();
        let (mut l, mut r) = (src_l.clone(), src_r.clone());
        engine.process_stereo(&mut l, &mut r);
        assert_eq!(l, src_l);
        assert_eq!(r, src_r);
    }

    #[test]
    fn extreme_input_stays_finite() {
        let mut engine = WallEngine::new();
        let mut l = [1e30_f32, -1e30, 0.0, -0.0, f32::MIN_POSITIVE];
        let mut r = [0.0_f32, 1e30, -1e30, f32::MIN_POSITIVE, 0.0];
        engine.process_stereo(&mut l, &mut r);
        assert!(l.iter().chain(r.iter()).all(|s| s.is_finite()));
    }

    #[test]
    fn mismatched_and_empty_slices_do_not_panic() {
        let mut engine = WallEngine::new();
        let mut l = [0.5_f32; 8];
        let mut r = [0.25_f32; 3];
        engine.process_stereo(&mut l, &mut r);
        engine.process_stereo(&mut [], &mut []);
        engine.reset();
    }

    #[test]
    fn initialize_sanitizes_bad_host_values() {
        let mut engine = WallEngine::new();
        engine.initialize(f32::NAN, 0);
        assert_eq!(engine.sample_rate(), WallEngine::DEFAULT_SAMPLE_RATE);
        assert_eq!(engine.max_block(), 1);
    }
}
