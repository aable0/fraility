//! nih-plug glue shared by Fraility Synth and Fraility FX.
//!
//! - [`wall::WallParams`]: host parameters for the shared Wall Engine
//!   (Stages 2–8), the persisted pattern bank and the A/B slots
//! - [`patterns::PatternBank`]: the four Chop patterns, lock-free
//! - [`ab`]: A/B State Compare
//! - [`mutate`]: constrained randomization
//! - [`migrate`]: loading state saved by older versions
//! - [`gui`]: the shared *Frailty* egui editor, widgets and param store
//!
//! The DSP itself lives in the dependency-free `fraility_dsp` crate.

pub mod ab;
pub mod formatters;
pub mod gui;
pub mod migrate;
pub mod mutate;
pub mod patterns;
pub mod wall;

pub use fraility_dsp::feed::{FeedWriter, UiFeed};
pub use wall::WallParams;

use nih_plug::prelude::ProcessStatus;

/// Both plugins keep running on silent input: the reverb tail can last a
/// minute, a frozen wall forever, and the Chop clock keeps stepping. Maps
/// to VST3 `kInfiniteTail` and CLAP `CLAP_PROCESS_CONTINUE`.
pub const PROCESS_STATUS: ProcessStatus = ProcessStatus::KeepAlive;

/// Converts the host transport into the engine's transport snapshot.
pub fn host_transport(t: &nih_plug::prelude::Transport) -> fraility_dsp::Transport {
    fraility_dsp::Transport {
        playing: t.playing,
        tempo_bpm: t.tempo,
        pos_beats: t.pos_beats(),
    }
}
