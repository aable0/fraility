//! The *Frailty* egui editor shared by both plugins (SPEC §5).
//!
//! - [`theme`]: palette and global style
//! - [`widgets`]: knob, segmented switch, toggle, buttons, GR meter
//! - [`texture`]: procedural chroma-noise grain
//! - [`scope`]: the RGB-dither waveform scope
//! - [`chop`]: the 16-step Chop strip with painting and playhead
//! - [`editor`]: the fixed single-screen layout ([`draw`], [`build`])
//! - [`store`]: [`GuiParamStore`], host-visible param writes for A/B and Mutate
//! - [`testing`]: headless harness (recording `GuiContext`, synthetic input)

pub mod chop;
pub mod editor;
pub mod scope;
pub mod store;
#[doc(hidden)]
pub mod testing;
pub mod texture;
pub mod theme;
pub mod widgets;

pub use editor::{
    build, draw, window_size, EditorLayout, EditorSpec, EditorState, FX_SOURCE_W, SYNTH_SOURCE_W,
};
pub use store::GuiParamStore;
