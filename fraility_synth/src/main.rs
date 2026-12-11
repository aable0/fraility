//! Dev-only standalone preview (`--features standalone`).

use nih_plug::prelude::*;

fn main() {
    nih_export_standalone::<fraility_synth::FrailitySynth>();
}
