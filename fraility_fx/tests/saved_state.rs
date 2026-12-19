//! Projects saved with a released Fraility FX must load the same in every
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

use fraility_fx::{FrailityFx, FrailityFxParams};
use nih_plug::prelude::Plugin;
use saved_state::Target;
use std::path::PathBuf;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn read(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(name)).expect("fixture missing")
}

fn target(p: &FrailityFxParams) -> Target<'_> {
    Target {
        params: p,
        wall: &p.wall,
        ui_scale: &p.ui_scale,
    }
}

#[test]
fn project_saved_with_0_2_0_loads_unchanged() {
    let params = FrailityFxParams::default();
    let state = saved_state::load(
        &read("state-0.2.0.json"),
        <FrailityFx as Plugin>::filter_state,
        &target(&params),
    );
    let expected = serde_json::from_str(&read("expected-0.2.0.json")).unwrap();
    saved_state::check(
        &state,
        &target(&params),
        &FrailityFxParams::default(),
        &expected,
    );
}

/// Run once per release (`cargo test -p fraility_fx --test saved_state --
/// --ignored`) to add that version's fixtures. Refuses to overwrite.
#[test]
#[ignore = "one-time fixture generator; refuses to overwrite existing fixtures"]
fn generate_fixture_once_for_a_new_release() {
    let params = FrailityFxParams::default();
    saved_state::generate(
        &fixtures(),
        env!("CARGO_PKG_VERSION"),
        &target(&params),
        &saved_state::wall_enum_ids,
    );
}
