//! The egui editor shared by both plugins.
//!
//! - [`theme`]: palette and global style
//! - [`widgets`]: knob, segmented switch, toggle, buttons, GR meter
//! - [`texture`]: procedural chroma-noise grain
//! - [`scope`]: the RGB-dither waveform scope
//! - [`chop`]: the 16-step sequencer: brush, levels, step editor, playhead
//! - [`curves`]: EQ response and reverb decay maths for the displays
//! - [`scale`]: window scale (75–200 %) and fitting the content
//! - [`status`]: Freeze armed / frozen from the audio thread
//! - [`nudge`]: marking the project changed after non-param edits
//! - [`editor`]: the fixed single-screen layout ([`draw`], [`build`])
//! - `preset_menu`: factory presets and the user's own
//! - [`store`]: [`GuiParamStore`], host-visible param writes for A/B and Mutate
//! - [`testing`]: headless harness (recording `GuiContext`, synthetic input)

pub mod chop;
pub mod curves;
pub mod editor;
pub mod nudge;
mod preset_menu;
pub mod scale;
pub mod scope;
pub mod status;
pub mod store;
#[doc(hidden)]
pub mod testing;
pub mod texture;
pub mod theme;
pub mod widgets;

pub use editor::{
    build, draw, window_size, EditorLayout, EditorSpec, EditorState, FX_SOURCE_W, SYNTH_SOURCE_W,
};
pub use scale::{ScaledEditor, UiScale};
pub use status::EngineStatus;
pub use store::GuiParamStore;
