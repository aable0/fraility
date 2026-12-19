//! Projects saved with a released Fraility Synth must load the same in every
//! later version.
//!
//! `fixtures/state-<version>.json` is what a real user's project contains for
//! this plugin, and `fixtures/expected-<version>.json` is what it must load
//! as. Never regenerate or edit these files to make a test pass: a failure
//! here means a change would alter (or break) users' saved projects, so fix
//! the change or add a migration in `fraility_common/src/migrate.rs`. When a
//! new version is released, add a new fixture pair next to the old ones (run
//! the ignored generator below once) and keep the old tests.

#[path = "../../fraility_common/tests/support/saved_state.rs"]
mod saved_state;

use fraility_synth::{DropChoice, FrailitySynth, FrailitySynthParams, NoiseChoice, WaveChoice};
use nih_plug::prelude::{Enum, Plugin};
use saved_state::Target;
use std::path::PathBuf;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn read(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(name)).expect("fixture missing")
}

fn target(p: &FrailitySynthParams) -> Target<'_> {
    Target {
        params: p,
        wall: &p.wall,
        ui_scale: &p.ui_scale,
    }
}

#[test]
fn project_saved_with_0_2_0_loads_unchanged() {
    let params = FrailitySynthParams::default();
    let state = saved_state::load(
        &read("state-0.2.0.json"),
        <FrailitySynth as Plugin>::filter_state,
        &target(&params),
    );
    let expected = serde_json::from_str(&read("expected-0.2.0.json")).unwrap();
    saved_state::check(
        &state,
        &target(&params),
        &FrailitySynthParams::default(),
        &expected,
    );
}

/// Run once per release (`cargo test -p fraility_synth --test saved_state --
/// --ignored`) to add that version's fixtures. Refuses to overwrite.
#[test]
#[ignore = "one-time fixture generator; refuses to overwrite existing fixtures"]
fn generate_fixture_once_for_a_new_release() {
    let enum_ids = |id: &str| match id {
        "osc1_wave" | "osc2_wave" => WaveChoice::ids(),
        "noise_mode" => NoiseChoice::ids(),
        "drop_src" => DropChoice::ids(),
        _ => saved_state::wall_enum_ids(id),
    };
    let params = FrailitySynthParams::default();
    saved_state::generate(
        &fixtures(),
        env!("CARGO_PKG_VERSION"),
        &target(&params),
        &enum_ids,
    );
}
