//! nih-plug glue shared by Fraility Synth and Fraility FX.
//!
//! - [`wall::WallParams`]: host parameters for the shared Wall Engine
//!   (Stages 2–8), the persisted pattern bank and the A/B slots
//! - [`patterns::PatternBank`]: the four Chop patterns, lock-free
//! - [`ab`]: A/B State Compare
//! - [`mutate`]: constrained randomization
//! - [`migrate`]: loading state saved by older versions
//! - [`user_presets`]: the user's own preset files
//! - [`gui`]: the shared egui editor, widgets and param store
//!
//! The DSP itself lives in the dependency-free `fraility_dsp` crate.

pub mod ab;
pub mod audible;
pub mod formatters;
pub mod gui;
pub mod history;
pub mod migrate;
pub mod mutate;
pub mod patterns;
pub mod presets;
pub mod user_presets;
pub mod wall;

pub use fraility_dsp::feed::{FeedWriter, UiFeed};
pub use wall::WallParams;

use nih_plug::prelude::ProcessStatus;

/// Both plugins keep running on silent input: the reverb tail can last a
/// minute, a frozen wall forever, and the Chop clock keeps stepping. Maps
/// to VST3 `kInfiniteTail` and CLAP `CLAP_PROCESS_CONTINUE`.
pub const PROCESS_STATUS: ProcessStatus = ProcessStatus::KeepAlive;

/// The sidechain aux port: stereo, named for the host's routing menus.
pub const SIDECHAIN_PORTS: &[std::num::NonZeroU32] = &[nih_plug::prelude::new_nonzero_u32(2)];
pub const SIDECHAIN_NAMES: &[&str] = &["Sidechain"];

/// The sidechain as a stereo pair, `None` without one. Unconnected ports
/// arrive zero-filled (nih-plug), which the engine treats as no effect; a
/// mono sidechain feeds both sides, a missing or empty one is `None`.
/// (VST3: nih-plug never validates the aux's own channel count.)
pub fn sidechain<'a>(
    aux: &'a mut nih_plug::prelude::AuxiliaryBuffers,
) -> Option<(&'a [f32], &'a [f32])> {
    match aux.inputs.first_mut()?.as_slice_immutable() {
        [l, r, ..] => Some((l, r)),
        [m] => Some((m, m)),
        [] => None,
    }
}

/// Converts the host transport into the engine's transport snapshot.
pub fn host_transport(t: &nih_plug::prelude::Transport) -> fraility_dsp::Transport {
    fraility_dsp::Transport {
        playing: t.playing,
        tempo_bpm: t.tempo,
        pos_beats: t.pos_beats(),
    }
}
