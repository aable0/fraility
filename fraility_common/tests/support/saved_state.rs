//! Loading and checking saved-project fixtures. Shared by
//! `fraility_synth/tests/saved_state.rs` and `fraility_fx/tests/saved_state.rs`
//! (each includes this file with `#[path]`; it is not a test of this crate).
//! See `fraility_synth/tests/fixtures/README.md`.
//!
//! nih-plug's own load routine (`wrapper::state::deserialize_object`) and the
//! setters it uses for float, int and bool params are crate-private, so
//! [`load`] repeats it with the public API: parse the JSON, run the plugin's
//! `filter_state`, match every saved param to a live one (failing where
//! nih-plug would only log and skip), set enums by their stable id, and
//! restore the persisted fields. Float, int and bool values are checked for
//! fit instead of being assigned.

#![allow(dead_code)]

use fraility_common::ab::{AbSlot, ParamStore, SNAPSHOT_VERSION};
use fraility_common::gui::scale::UiScale;
use fraility_common::migrate::{Legacy, LEGACY_PARAMS};
use fraility_common::patterns::PatternBank;
use fraility_common::wall::{
    AnalogChoice, BedChoice, DigitalChoice, RateChoice, SlotChoice, TailChoice, WallParams,
};
use fraility_dsp::{
    pack_pattern, unpack_pattern, PatternBits, Step, StepMode, PATTERN_SLOTS, STEPS,
    STUTTER_DIVISORS,
};
use nih_plug::prelude::{Enum, ParamPtr, Params, PluginState};
use nih_plug::wrapper::state::ParamValue;
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// One plugin's params, as a host holds them.
pub struct Target<'a> {
    pub params: &'a dyn Params,
    pub wall: &'a WallParams,
    pub ui_scale: &'a UiScale,
}

const SLOT_NAMES: [&str; PATTERN_SLOTS] = ["A", "B", "C", "D"];

fn param_map(params: &dyn Params) -> BTreeMap<String, ParamPtr> {
    params
        .param_map()
        .into_iter()
        .map(|(id, ptr, _)| (id, ptr))
        .collect()
}

/// Equal up to float rounding (skewed ranges go through `powf`, which can
/// differ in the last bits between platforms).
fn close(got: f32, want: f32) -> bool {
    (got - want).abs() <= 1e-4 * want.abs() + 1e-7
}

/// Whether `plain` survives the param's current range unchanged.
///
/// SAFETY: `ptr` must point into a live `Params` object.
unsafe fn fits(ptr: &ParamPtr, plain: f32) -> bool {
    close(ptr.preview_plain(ptr.preview_normalized(plain)), plain)
}

/// Loads `json` into `target` the way a host load does (see the module
/// docs) and returns the state after `filter_state`. Panics on any saved
/// param that no longer exists or no longer fits.
pub fn load(json: &str, filter_state: fn(&mut PluginState), target: &Target) -> PluginState {
    let mut state: PluginState = serde_json::from_str(json).expect("not a nih-plug state");
    filter_state(&mut state);
    let map = param_map(target.params);
    let mut errors = Vec::new();
    for (id, value) in &state.params {
        let Some(ptr) = map.get(id) else {
            errors.push(format!("{id}: saved parameter no longer exists"));
            continue;
        };
        // SAFETY: the pointers come from `target.params`, which is alive.
        let ok = unsafe {
            match (ptr, value) {
                (ParamPtr::FloatParam(_), ParamValue::F32(v)) => fits(ptr, *v),
                (ParamPtr::IntParam(_), ParamValue::I32(v)) => fits(ptr, *v as f32),
                (ParamPtr::BoolParam(_), ParamValue::Bool(_)) => true,
                (ParamPtr::EnumParam(e), ParamValue::String(s)) => (**e).set_from_id(s),
                _ => false,
            }
        };
        if !ok {
            errors.push(format!(
                "{id}: saved value {value:?} no longer fits {ptr:?}"
            ));
        }
    }
    target.params.deserialize_fields(&state.fields);
    assert!(
        errors.is_empty(),
        "the saved state does not load:\n{}",
        errors.join("\n")
    );
    state
}

/// Checks the loaded `target` against `expected` (see `expected-*.json`).
/// `scratch` is a second default instance, used to read snapshot values.
pub fn check(state: &PluginState, target: &Target, scratch: &dyn Params, expected: &Value) {
    let mut errors = Vec::new();

    for (id, want) in object(&expected["params"]) {
        match state.params.get(id) {
            None => errors.push(format!("{id}: missing from the loaded state")),
            Some(got) if !same_plain(got, want) => {
                errors.push(format!("{id}: loaded {got:?}, expected {want}"))
            }
            Some(_) => {}
        }
    }
    // Params added since the fixture load at the value that keeps its sound.
    let map = param_map(scratch);
    for (id, ptr) in &map {
        if !object(&expected["params"]).contains_key(id) {
            let want = legacy(id, ptr);
            let got = state.params.get(id).map(|v| same_plain(v, &want));
            if got != Some(true) {
                errors.push(format!("{id}: added since, not loaded as {want}"));
            }
        }
    }
    check_steps(
        "live",
        &target.wall.patterns.bits(),
        &expected["steps"],
        &mut errors,
    );

    if Some(u64::from(target.ui_scale.percent())) != expected["ui-scale"].as_u64() {
        errors.push(format!(
            "ui-scale: loaded {}, expected {}",
            target.ui_scale.percent(),
            expected["ui-scale"]
        ));
    }
    let resaved = target.params.serialize_fields();
    if resaved.get("editor-state") != state.fields.get("editor-state") {
        errors.push("editor-state: does not survive load and save".to_owned());
    }

    // Every enum variant keeps its id and its position (A/B snapshots and
    // host automation store the position). Appending variants is allowed.
    for (id, variants) in object(&expected["enum-variants"]) {
        let Some(ptr @ ParamPtr::EnumParam(e)) = map.get(id) else {
            errors.push(format!("{id}: no longer an enum param"));
            continue;
        };
        for (k, variant) in variants.as_array().into_iter().flatten().enumerate() {
            let variant = variant.as_str().unwrap_or_default();
            // SAFETY: the pointers come from `scratch`, which is alive.
            let index = unsafe {
                (**e)
                    .set_from_id(variant)
                    .then(|| ptr.preview_plain(ptr.unmodulated_normalized_value()))
            };
            if index != Some(k as f32) {
                errors.push(format!(
                    "{id}: variant {variant:?} is at {index:?}, expected {k}"
                ));
            }
        }
    }

    let slots = target.wall.ab.slots();
    let want_ab = &expected["ab"];
    if Some(format!("{:?}", slots.active).as_str()) != want_ab["active"].as_str() {
        errors.push(format!(
            "A/B active: loaded {:?}, expected {}",
            slots.active, want_ab["active"]
        ));
    }
    for (stored, name) in slots.stored.iter().zip(["A", "B"]) {
        let want = &want_ab[name];
        let Some(snap) = stored else {
            errors.push(format!("A/B {name}: slot is empty"));
            continue;
        };
        if snap.version != SNAPSHOT_VERSION {
            errors.push(format!("A/B {name}: version {} not migrated", snap.version));
        }
        for (id, want) in object(&want["params"]) {
            let (Some(n), Some(ptr)) = (snap.params.get(id), map.get(id)) else {
                errors.push(format!("A/B {name} {id}: missing"));
                continue;
            };
            // SAFETY: the pointers come from `scratch`, which is alive.
            if !unsafe { snapshot_means(ptr, *n, want) } {
                let got = unsafe { ptr.normalized_value_to_string(*n, true) };
                errors.push(format!(
                    "A/B {name} {id}: stored {n} now means {got:?}, expected {want}"
                ));
            }
        }
        for (id, ptr) in &map {
            if object(&want["params"]).contains_key(id) {
                continue;
            }
            let value = legacy(id, ptr);
            // SAFETY: the pointers come from `scratch`, which is alive.
            let ok = snap
                .params
                .get(id)
                .is_some_and(|n| unsafe { snapshot_means(ptr, *n, &value) });
            if !ok {
                errors.push(format!("A/B {name} {id}: added since, not {value}"));
            }
        }
        check_steps(
            &format!("A/B {name}"),
            &snap.steps,
            &want["steps"],
            &mut errors,
        );
    }

    assert!(
        errors.is_empty(),
        "{} differences from the saved project:\n{}",
        errors.len(),
        errors.join("\n")
    );
}

fn object(v: &Value) -> &Map<String, Value> {
    v.as_object().expect("expected a JSON object")
}

fn same_plain(got: &ParamValue, want: &Value) -> bool {
    match got {
        ParamValue::F32(v) => want.as_f64().is_some_and(|w| close(*v, w as f32)),
        ParamValue::I32(v) => want.as_i64() == Some(i64::from(*v)),
        ParamValue::Bool(b) => want.as_bool() == Some(*b),
        ParamValue::String(s) => want.as_str() == Some(s.as_str()),
    }
}

/// The value a param added after a fixture takes in it: its row in
/// `LEGACY_PARAMS`, which it must have.
fn legacy(id: &str, ptr: &ParamPtr) -> Value {
    let row = LEGACY_PARAMS.iter().find(|(i, _)| *i == id);
    let Some((_, value)) = row else {
        // SAFETY: the callers' pointers come from a live `Params` object.
        panic!("{id} ({}) has no legacy value", unsafe { ptr.name() });
    };
    match *value {
        Legacy::Float(v) => json!(v),
        Legacy::Bool(b) => json!(b),
        Legacy::Enum(e) => json!(e),
    }
}

/// Whether the normalized snapshot value `n` means the plain value `want`
/// (an enum variant by its stable id) under the current params.
///
/// SAFETY: `ptr` must point into a live `Params` object.
unsafe fn snapshot_means(ptr: &ParamPtr, n: f32, want: &Value) -> bool {
    match ptr {
        ParamPtr::FloatParam(_) => want
            .as_f64()
            .is_some_and(|w| close(ptr.preview_plain(n), w as f32)),
        ParamPtr::IntParam(_) => want.as_i64() == Some(ptr.preview_plain(n) as i64),
        ParamPtr::BoolParam(_) => want.as_bool() == Some(n > 0.5),
        ParamPtr::EnumParam(e) => want.as_str().is_some_and(|id| {
            (**e).set_from_id(id)
                && ptr.preview_plain(n) == ptr.preview_plain(ptr.unmodulated_normalized_value())
        }),
    }
}

fn describe(s: &Step) -> String {
    let slice = STUTTER_DIVISORS
        .get(usize::from(s.division))
        .map_or("?".to_owned(), |d| format!("1/{d}"));
    format!(
        "{:?} level={} slice={slice} ratchet={} chance={}",
        s.mode, s.level, s.ratchet, s.chance
    )
}

fn check_steps(label: &str, bits: &PatternBits, want: &Value, errors: &mut Vec<String>) {
    for (slot, name) in SLOT_NAMES.iter().enumerate() {
        let got = unpack_pattern(&bits[slot]);
        for (i, step) in got.iter().enumerate() {
            let got = describe(step);
            let want = want[name][i].as_str().unwrap_or("<missing>");
            if got != want {
                errors.push(format!(
                    "{label} pattern {name} step {}: loaded {got:?}, expected {want:?}",
                    i + 1
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// One-time fixture generator. Used once per release, from an `#[ignore]`d
// test; it refuses to overwrite existing files.
// ---------------------------------------------------------------------------

/// Stable variant ids of the Wall Engine's enum params, by param id.
pub fn wall_enum_ids(id: &str) -> Option<&'static [&'static str]> {
    match id {
        "d1_analog" | "d2_analog" => AnalogChoice::ids(),
        "d1_digital" | "d2_digital" => DigitalChoice::ids(),
        "tx_bed" => BedChoice::ids(),
        "ch_rate" => RateChoice::ids(),
        "ch_slot" => SlotChoice::ids(),
        "ch_tail" => TailChoice::ids(),
        _ => None,
    }
}

/// Four patterns whose 64 steps between them use every mode, slice and
/// ratchet and a spread of levels and chances. `seed` shifts the sequence.
fn pattern_steps(seed: usize) -> [[Step; STEPS]; PATTERN_SLOTS] {
    const LEVELS: [u8; 8] = [100, 0, 35, 80, 55, 12, 100, 67];
    const CHANCES: [u8; 8] = [100, 50, 0, 25, 75, 90, 10, 100];
    std::array::from_fn(|slot| {
        std::array::from_fn(|step| {
            let i = slot * STEPS + step + seed * 5;
            Step {
                mode: StepMode::ALL[i % 8],
                level: LEVELS[(i / 3) % 8],
                division: ((i / 8) % 8) as u8,
                ratchet: (1 + (i / 2) % 4) as u8,
                chance: CHANCES[(i / 5) % 8],
            }
        })
    })
}

fn steps_json(steps: &[[Step; STEPS]; PATTERN_SLOTS]) -> Value {
    let mut out = Map::new();
    for (name, pattern) in SLOT_NAMES.iter().zip(steps) {
        out.insert(
            (*name).to_owned(),
            pattern.iter().map(|s| json!(describe(s))).collect(),
        );
    }
    Value::Object(out)
}

/// One sound: every param's saved value, its normalized value, and the
/// expected plain value.
struct Sound {
    saved: BTreeMap<String, ParamValue>,
    normalized: BTreeMap<String, f32>,
    expected: Map<String, Value>,
}

/// Distinctive values for every param, away from the normalized ends;
/// with `seed` 0 none is at its default.
///
/// SAFETY: the pointers in `map` must point into a live `Params` object.
unsafe fn sound(
    map: &BTreeMap<String, ParamPtr>,
    seed: usize,
    enum_ids: &dyn Fn(&str) -> Option<&'static [&'static str]>,
) -> Sound {
    let mut out = Sound {
        saved: BTreeMap::new(),
        normalized: BTreeMap::new(),
        expected: Map::new(),
    };
    for (i, (id, ptr)) in map.iter().enumerate() {
        let (saved, expected) = match ptr {
            ParamPtr::FloatParam(_) => {
                let x = (0.137 + 0.618_034 * (i + 23 * seed) as f32).fract();
                let mut n = 0.08 + 0.84 * x;
                if (n - ptr.default_normalized_value()).abs() < 0.05 {
                    n += if n > 0.5 { -0.3 } else { 0.3 };
                }
                let plain = ptr.preview_plain(n);
                (ParamValue::F32(plain), json!(plain))
            }
            ParamPtr::IntParam(_) => {
                let steps = ptr.step_count().expect("int param has steps");
                let default = ptr.default_plain_value();
                let mut k = (i + seed) % (steps + 1);
                let mut plain = ptr.preview_plain(k as f32 / steps as f32);
                if seed == 0 && plain == default {
                    k = (k + 1) % (steps + 1);
                    plain = ptr.preview_plain(k as f32 / steps as f32);
                }
                (ParamValue::I32(plain as i32), json!(plain as i32))
            }
            ParamPtr::BoolParam(_) => {
                let default = ptr.default_normalized_value() > 0.5;
                let b = match seed {
                    0 => !default,
                    _ => (i + seed).is_multiple_of(2),
                };
                (ParamValue::Bool(b), json!(b))
            }
            ParamPtr::EnumParam(e) => {
                let ids = enum_ids(id).unwrap_or_else(|| panic!("no variant ids for {id}"));
                let steps = ptr.step_count().expect("enum param has steps");
                assert_eq!(ids.len(), steps + 1, "{id}: variant id table is wrong");
                let mut k = (i + seed) % ids.len();
                if seed == 0 && k as f32 == ptr.default_plain_value() {
                    k = (k + 1) % ids.len();
                }
                // Sanity check of the table against the param itself.
                assert!((**e).set_from_id(ids[k]), "{id}: unknown variant");
                assert_eq!(
                    ptr.preview_plain(ptr.unmodulated_normalized_value()),
                    k as f32,
                    "{id}: variant id table is out of order"
                );
                (ParamValue::String(ids[k].to_owned()), json!(ids[k]))
            }
        };
        let plain = match &saved {
            ParamValue::F32(v) => *v,
            ParamValue::I32(v) => *v as f32,
            ParamValue::Bool(b) => f32::from(u8::from(*b)),
            ParamValue::String(_) => ptr.preview_plain(ptr.unmodulated_normalized_value()),
        };
        out.normalized
            .insert(id.clone(), ptr.preview_normalized(plain));
        out.saved.insert(id.clone(), saved);
        out.expected.insert(id.clone(), expected);
    }
    out
}

/// Stands in for the editor's param store while the A/B slots are filled.
struct FakeStore<'a> {
    params: RefCell<BTreeMap<String, f32>>,
    bank: &'a PatternBank,
}

impl ParamStore for FakeStore<'_> {
    fn read_params(&self) -> BTreeMap<String, f32> {
        self.params.borrow().clone()
    }
    fn write_param(&self, id: &str, normalized: f32) {
        self.params.borrow_mut().insert(id.to_owned(), normalized);
    }
    fn patterns(&self) -> &PatternBank {
        self.bank
    }
}

/// Writes `state-<version>.json` (exactly what a host saves) and
/// `expected-<version>.json` into `dir`. `target` must be a fresh default
/// instance. Refuses to overwrite either file.
pub fn generate(
    dir: &Path,
    version: &str,
    target: &Target,
    enum_ids: &dyn Fn(&str) -> Option<&'static [&'static str]>,
) {
    let state_path = dir.join(format!("state-{version}.json"));
    let expected_path = dir.join(format!("expected-{version}.json"));
    for path in [&state_path, &expected_path] {
        assert!(
            !path.exists(),
            "{} exists; fixtures are never regenerated",
            path.display()
        );
    }

    let map = param_map(target.params);
    // SAFETY: the pointers come from `target.params`, which is alive.
    let [live, a, b] = [0, 1, 2].map(|seed| unsafe { sound(&map, seed, enum_ids) });
    // Check this table against the enum definitions by hand before
    // committing: it is the reference for variant order from then on.
    let variants: Map<String, Value> = map
        .iter()
        .filter(|(_, ptr)| matches!(ptr, ParamPtr::EnumParam(_)))
        .filter_map(|(id, _)| Some((id.clone(), json!(enum_ids(id)?))))
        .collect();
    let steps = [0, 1, 2].map(pattern_steps);
    let bits = |s: &[[Step; STEPS]; PATTERN_SLOTS]| -> PatternBits { s.map(|p| pack_pattern(&p)) };

    // Build sound A, switch to B and build it, then go back to A and to B
    // again, so both slots hold a snapshot; then edit the patterns live.
    let wall = target.wall;
    let store = FakeStore {
        params: RefCell::new(a.normalized.clone()),
        bank: &wall.patterns,
    };
    wall.patterns.set_bits(bits(&steps[1]));
    wall.ab.switch_to(AbSlot::B, &store);
    *store.params.borrow_mut() = b.normalized.clone();
    wall.patterns.set_bits(bits(&steps[2]));
    wall.ab.switch_to(AbSlot::A, &store);
    wall.ab.switch_to(AbSlot::B, &store);
    wall.patterns.set_bits(bits(&steps[0]));
    target.ui_scale.set_percent(150);

    let state = PluginState {
        version: version.to_owned(),
        params: live.saved,
        fields: target.params.serialize_fields(),
    };
    let expected = json!({
        "params": live.expected,
        "steps": steps_json(&steps[0]),
        "ui-scale": 150,
        "enum-variants": variants,
        "ab": {
            "active": "B",
            "A": { "params": a.expected, "steps": steps_json(&steps[1]) },
            "B": { "params": b.expected, "steps": steps_json(&steps[2]) },
        },
    });

    let write = |path: &Path, bytes: Vec<u8>| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        f.write_all(&bytes).expect("write fixture");
    };
    // nih-plug saves compact JSON (`serialize_json`, no zstd feature).
    write(
        &state_path,
        serde_json::to_vec(&state).expect("serialize state"),
    );
    let mut pretty = serde_json::to_vec_pretty(&expected).expect("serialize expected");
    pretty.push(b'\n');
    write(&expected_path, pretty);
}
