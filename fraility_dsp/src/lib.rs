//! Shared "Wall Engine" DSP core for Fraility Synth and Fraility FX.
//!
//! Fixed chain: `Dirt 1 -> Lush Reverb -> Texture -> Sculpt EQ -> Dirt 2 -> Chop
//! Sequencer -> Mix Pocket` (see `SPEC.md` §3). The crate is host-agnostic: plugins map
//! their parameters onto [`EngineParams`] and their host transport onto
//! [`Transport`] once per block.
//!
//! Real-time contract: all memory is allocated in `initialize()`. Everything
//! reachable from `process_block()` is allocation-free, lock-free and
//! panic-free, and every feedback path is guarded against NaN, infinities and
//! denormals.

pub mod biquad;
pub mod chop;
pub mod dirt;
pub mod engine;
pub mod feed;
pub mod oversample;
pub mod params;
pub mod pocket;
pub mod presets;
pub mod reverb;
pub mod sculpt;
pub mod synth;
pub mod texture;
pub mod util;

#[cfg(test)]
pub(crate) mod test_util;

pub use engine::{BlockInputs, EngineReport, WallEngine};
pub use params::*;
pub use presets::{PatternPreset, DEFAULT_PATTERNS, PATTERN_PRESETS};
