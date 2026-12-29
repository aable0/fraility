//! Loading state saved by older versions (`Plugin::filter_state`).
//!
//! nih-plug only restores the parameters a state contains; the rest keep
//! whatever the instance had (the new-instance defaults). An old project
//! must instead sound as it did, so [`migrate_state`]:
//! - gives every parameter in [`LEGACY_PARAMS`] that the state lacks its
//!   legacy value (the value that reproduces the old behaviour)
//! - converts the 0.1.0 `patterns` field (2 bits per step) to `steps`, or,
//!   if the state has neither, loads the 0.1.0 factory patterns
//! - converts A/B snapshots older than [`SNAPSHOT_VERSION`]: legacy values
//!   for missing params (normalized), re-normalized indices for enums with
//!   appended variants ([`APPENDED_ENUMS`]), and packed steps
//!
//! New state passes through unchanged. To add a parameter in a later
//! version: put its id and legacy value in [`LEGACY_PARAMS`]; if you append
//! variants to an existing enum param, add its id and *old* variant count to
//! [`APPENDED_ENUMS`] and bump [`SNAPSHOT_VERSION`] (rows apply to snapshots
//! older than the version that introduced them, see [`AppendedEnum`]).

use crate::ab::SNAPSHOT_VERSION;
use crate::wall::ids;
use fraility_dsp::{pack_pattern, pattern_from_v1, PatternBits, LEGACY_PATTERNS, PATTERN_SLOTS};
use nih_plug::prelude::{Param, ParamPtr, Params, PluginState};
use nih_plug::wrapper::state::ParamValue;
use serde_json::Value;
use std::collections::BTreeMap;

/// The value a parameter takes in a state saved before it existed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Legacy {
    Float(f32),
    Bool(bool),
    /// An enum variant by its stable `#[id]`.
    Enum(&'static str),
}

/// Parameter id -> legacy value.
pub const LEGACY_PARAMS: &[(&str, Legacy)] = &[
    // 0.2.0: motion sequencer.
    (ids::CH_GLIDE, Legacy::Float(0.0)),
    (ids::CH_DEPTH, Legacy::Float(1.0)),
    (ids::CH_SWING, Legacy::Float(0.0)),
    (ids::CH_TAIL, Legacy::Enum("cut")),
    // 0.2.0: Texture stage (snapshot version 2). Off; the secondary values
    // are the new-instance defaults (inaudible while the amounts are 0).
    (ids::TX_GRAIN, Legacy::Float(0.0)),
    (ids::TX_GSIZE, Legacy::Float(126.491_1)),
    (ids::TX_GDENS, Legacy::Float(0.6)),
    (ids::TX_GPITCH, Legacy::Float(0.3)),
    (ids::TX_GREV, Legacy::Float(0.25)),
    (ids::TX_GSPREAD, Legacy::Float(0.7)),
    (ids::TX_WOW, Legacy::Float(0.0)),
    (ids::TX_AGE, Legacy::Float(0.0)),
    (ids::TX_BLUR, Legacy::Float(0.0)),
    (ids::TX_NOISE, Legacy::Float(0.0)),
    (ids::TX_BED, Legacy::Enum("vinyl")),
    (ids::DRIFT_AMT, Legacy::Float(0.0)),
    (ids::DRIFT_RATE, Legacy::Float(0.5)),
    // 0.2.0: reverb Shimmer and Play Over (snapshot version 3).
    (ids::RV_SHIMMER, Legacy::Float(0.0)),
    (ids::RV_PLAY_OVER, Legacy::Bool(false)),
    // 0.2.0: the synth's sub (Fraility Synth only; skipped where absent).
    ("sub_lvl", Legacy::Float(0.0)),
    // 0.2.0: Drop Trim (both plugins).
    (ids::DROP_TRIM, Legacy::Float(0.0)),
    // 0.2.0: the sidechain pocket (Fraility FX only; skipped where absent).
    (ids::SC_AMOUNT, Legacy::Float(0.0)),
    // Follow (snapshot version 4). Off; Melt is the new-instance default.
    (ids::RV_FOLLOW, Legacy::Bool(false)),
    (ids::RV_MELT, Legacy::Float(0.6)),
];

/// An enum param whose variants were appended in some version.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppendedEnum {
    pub id: &'static str,
    /// Variant count before the append.
    pub old_variants: usize,
    /// Snapshots with a version below this were saved with `old_variants`.
    pub before_snapshot: u32,
}

pub const APPENDED_ENUMS: &[AppendedEnum] = &[
    AppendedEnum {
        id: ids::CH_RATE,
        old_variants: 3,
        before_snapshot: 1,
    },
    // Wavefold and Octave Fuzz (snapshot version 3).
    AppendedEnum {
        id: ids::D1_ANALOG,
        old_variants: 3,
        before_snapshot: 3,
    },
    AppendedEnum {
        id: ids::D2_ANALOG,
        old_variants: 3,
        before_snapshot: 3,
    },
];

/// The persisted key of the step bank, and the 0.1.0 key it replaces.
pub const STEPS_KEY: &str = "steps";
pub const V1_PATTERNS_KEY: &str = "patterns";
const AB_KEY: &str = "ab";

/// Upgrades `state` in place. `scratch` is a default instance of the
/// plugin's params, used to look up parameters and normalize legacy values;
/// it may be modified.
pub fn migrate_state(state: &mut PluginState, scratch: &dyn Params) {
    let map: BTreeMap<String, ParamPtr> = scratch
        .param_map()
        .into_iter()
        .map(|(id, ptr, _)| (id, ptr))
        .collect();

    for (id, legacy) in LEGACY_PARAMS {
        if map.contains_key(*id) && !state.params.contains_key(*id) {
            let value = match *legacy {
                Legacy::Float(v) => ParamValue::F32(v),
                Legacy::Bool(b) => ParamValue::Bool(b),
                Legacy::Enum(e) => ParamValue::String(e.to_owned()),
            };
            state.params.insert((*id).to_owned(), value);
        }
    }

    let fields = &mut state.fields;
    if !fields.contains_key(STEPS_KEY) {
        let old = fields
            .get(V1_PATTERNS_KEY)
            .and_then(|s| serde_json::from_str::<[u32; PATTERN_SLOTS]>(s).ok());
        let steps = match old {
            Some(bits) => convert_v1(bits),
            None => LEGACY_PATTERNS.map(|p| pack_pattern(&p)),
        };
        if let Ok(json) = serde_json::to_string(&steps) {
            fields.insert(STEPS_KEY.to_owned(), json);
        }
    }
    fields.remove(V1_PATTERNS_KEY);

    let migrated = fields
        .get(AB_KEY)
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|mut ab| {
            let changed = migrate_ab(&mut ab, &map);
            changed.then(|| serde_json::to_string(&ab).ok()).flatten()
        });
    if let Some(json) = migrated {
        fields.insert(AB_KEY.to_owned(), json);
    }
}

/// Converts one serialized [`Snapshot`](crate::ab::Snapshot), as
/// [`migrate_state`] does the A/B slots. A current one passes through.
pub(crate) fn migrate_snapshot(snapshot: Value, scratch: &dyn Params) -> Value {
    let map = scratch
        .param_map()
        .into_iter()
        .map(|(id, ptr, _)| (id, ptr))
        .collect();
    let mut ab = serde_json::json!({ "stored": [snapshot] });
    migrate_ab(&mut ab, &map);
    ab["stored"][0].take()
}

fn convert_v1(bits: [u32; PATTERN_SLOTS]) -> PatternBits {
    bits.map(|b| pack_pattern(&pattern_from_v1(b)))
}

/// Normalized value of `legacy` for the param behind `ptr`.
fn normalized(ptr: &ParamPtr, legacy: Legacy) -> Option<f32> {
    // SAFETY: the pointers come from `scratch`, which outlives this call.
    unsafe {
        match (ptr, legacy) {
            (ParamPtr::FloatParam(p), Legacy::Float(v)) => Some((**p).preview_normalized(v)),
            (ParamPtr::BoolParam(p), Legacy::Bool(b)) => Some((**p).preview_normalized(b)),
            (ParamPtr::EnumParam(p), Legacy::Enum(id)) => (**p)
                .set_from_id(id)
                .then(|| ptr.unmodulated_normalized_value()),
            _ => None,
        }
    }
}

/// Converts old snapshots inside the serialized `AbSlots`. Returns whether
/// anything changed.
fn migrate_ab(ab: &mut Value, map: &BTreeMap<String, ParamPtr>) -> bool {
    let Some(stored) = ab.get_mut("stored").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for snap in stored.iter_mut().filter_map(Value::as_object_mut) {
        let version = snap.get("version").and_then(Value::as_u64).unwrap_or(0) as u32;
        if version >= SNAPSHOT_VERSION {
            continue;
        }
        changed = true;
        if let Some(params) = snap.get_mut("params").and_then(Value::as_object_mut) {
            for e in APPENDED_ENUMS
                .iter()
                .filter(|e| version < e.before_snapshot)
            {
                let (Some(ptr), Some(v)) =
                    (map.get(e.id), params.get(e.id).and_then(Value::as_f64))
                else {
                    continue;
                };
                // SAFETY: see `normalized`.
                let new_steps = unsafe { ptr.step_count() }.unwrap_or(1).max(1);
                let old_steps = e.old_variants.saturating_sub(1).max(1);
                let index = (v.clamp(0.0, 1.0) * old_steps as f64).round();
                params.insert(e.id.to_owned(), Value::from(index / new_steps as f64));
            }
            for (id, legacy) in LEGACY_PARAMS {
                if params.contains_key(*id) {
                    continue;
                }
                if let Some(n) = map.get(*id).and_then(|p| normalized(p, *legacy)) {
                    params.insert((*id).to_owned(), Value::from(n));
                }
            }
        }
        if !snap.contains_key(STEPS_KEY) {
            let old = snap
                .get(V1_PATTERNS_KEY)
                .and_then(|v| serde_json::from_value::<[u32; PATTERN_SLOTS]>(v.clone()).ok());
            let steps = match old {
                Some(bits) => convert_v1(bits),
                None => LEGACY_PATTERNS.map(|p| pack_pattern(&p)),
            };
            if let Ok(v) = serde_json::to_value(steps) {
                snap.insert(STEPS_KEY.to_owned(), v);
            }
        }
        snap.remove(V1_PATTERNS_KEY);
        snap.insert("version".to_owned(), Value::from(SNAPSHOT_VERSION));
    }
    changed
}

/// A 0.1.0 state for tests (params trimmed): Rate 1/8 live; A/B with B
/// active and the stored A snapshot at Rate 1/32 (normalized 1.0 of 3
/// variants); pattern C step 9 set to Stutter. Hand-edited from a capture of
/// the 0.1.0 `WallParams` state shape.
#[doc(hidden)]
pub const STATE_010: &str = r#"{"fields":{"ab":"{\"active\":\"B\",\"stored\":[{\"params\":{\"ch_rate\":1.0,\"ch_slot\":0.0,\"ch_smooth\":0.5,\"d1_drive\":0.3,\"rv_mix\":0.4},\"patterns\":[0,1343229968,2852651008,4109431024]},{\"params\":{\"ch_rate\":0.5,\"ch_slot\":0.0,\"ch_smooth\":0.5,\"d1_drive\":0.3,\"rv_mix\":0.4},\"patterns\":[0,1343229968,2852651008,4109431024]}]}","patterns":"[0,1343229968,2852651008,4109431024]"},"params":{"ch_rate":{"string":"8th"},"ch_slot":{"string":"a"},"ch_smooth":{"f32":0.5},"d1_drive":{"f32":0.30000001192092896},"rv_freeze":{"bool":false},"rv_mix":{"f32":0.4000000059604645}},"version":"0.1.0"}"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ab::{AbSlot, AbSlots};
    use crate::wall::{AnalogChoice, BedChoice, RateChoice, TailChoice, WallParams};
    use fraility_dsp::{PatternSlot, Step, StepMode};

    /// Restores the persisted fields (plain params are checked in the state).
    fn load(state: &PluginState) -> WallParams {
        let w = WallParams::default();
        w.deserialize_fields(&state.fields);
        w
    }

    fn plain(state: &PluginState, id: &str) -> String {
        format!("{:?}", state.params[id])
    }

    fn migrated() -> PluginState {
        let mut state: PluginState = serde_json::from_str(STATE_010).unwrap();
        migrate_state(&mut state, &WallParams::default());
        state
    }

    #[test]
    fn old_state_loads_with_legacy_values_and_old_patterns() {
        let state = migrated();
        assert_eq!(plain(&state, ids::CH_GLIDE), "F32(0.0)");
        assert_eq!(plain(&state, ids::CH_DEPTH), "F32(1.0)");
        assert_eq!(plain(&state, ids::CH_SWING), "F32(0.0)");
        assert_eq!(plain(&state, ids::CH_TAIL), r#"String("cut")"#);
        assert_eq!(plain(&state, ids::CH_RATE), r#"String("8th")"#);
        // Textures off.
        for id in [
            ids::TX_GRAIN,
            ids::TX_WOW,
            ids::TX_AGE,
            ids::TX_BLUR,
            ids::TX_NOISE,
            ids::DRIFT_AMT,
        ] {
            assert_eq!(plain(&state, id), "F32(0.0)", "{id}");
        }
        assert_eq!(plain(&state, ids::TX_BED), r#"String("vinyl")"#);
        assert!(!state.fields.contains_key(V1_PATTERNS_KEY));
        let w = load(&state);
        let mut want = LEGACY_PATTERNS;
        want[2][9] = Step::of(StepMode::Stutter);
        assert_eq!(w.patterns.load(), want);
        // A new instance has the musical defaults instead.
        let fresh = WallParams::default();
        assert!(fresh.chop_glide.value() > 0.3);
        assert_eq!(fresh.chop_tail.value(), TailChoice::Ring);
        assert_ne!(fresh.patterns.load(), LEGACY_PATTERNS);
    }

    #[test]
    fn old_ab_snapshots_are_converted() {
        let w = load(&migrated());
        let slots: AbSlots = w.ab.slots();
        assert_eq!(slots.active, AbSlot::B);
        let a = slots.stored[0].clone().unwrap();
        assert_eq!(a.version, SNAPSHOT_VERSION);
        // 1/32 stays 1/32 although the enum grew from 3 to 7 variants.
        let rate = a.params["ch_rate"];
        assert_eq!(
            w.chop_rate.preview_plain(rate),
            RateChoice::ThirtySecond,
            "{rate}"
        );
        let b = slots.stored[1].clone().unwrap();
        assert_eq!(
            w.chop_rate.preview_plain(b.params["ch_rate"]),
            RateChoice::Sixteenth
        );
        // Missing params get the legacy values, normalized like the real params.
        let map: BTreeMap<String, ParamPtr> = w
            .param_map()
            .into_iter()
            .map(|(id, ptr, _)| (id, ptr))
            .collect();
        // (Rows for one plugin's own params are skipped by the other.)
        for (id, legacy) in LEGACY_PARAMS.iter().filter(|(id, _)| map.contains_key(*id)) {
            let n = a.params[*id];
            let want = normalized(&map[*id], *legacy).unwrap();
            assert_eq!(n, want, "{id}");
        }
        assert_eq!(
            a.params[ids::CH_TAIL],
            w.chop_tail.preview_normalized(TailChoice::Cut)
        );
        assert_eq!(a.params[ids::TX_GRAIN], 0.0);
        assert_eq!(
            a.params[ids::TX_BED],
            w.noise_bed.preview_normalized(BedChoice::Vinyl)
        );
        let size = w.grain_size.preview_plain(a.params[ids::TX_GSIZE]);
        assert!(
            (size - w.grain_size.default_plain_value()).abs() < 0.01,
            "{size}"
        );
        let mut want = LEGACY_PATTERNS.map(|p| pack_pattern(&p));
        want[2][9] = Step::of(StepMode::Stutter).pack();
        assert_eq!(a.steps, want);
        assert_eq!(b.steps, want);
    }

    /// A snapshot saved by the 0.2.0 motion-sequencer build (version 1, no
    /// Texture params) keeps its values and gets the Texture legacy rows.
    #[test]
    fn version_1_snapshots_get_the_texture_rows() {
        use crate::ab::Snapshot;
        let w = WallParams::default();
        let rate = w.chop_rate.preview_normalized(RateChoice::Quarter);
        let snap = Snapshot {
            version: 1,
            params: [
                (ids::CH_RATE.to_owned(), rate),
                (ids::CH_GLIDE.to_owned(), 0.4),
            ]
            .into_iter()
            .collect(),
            steps: Default::default(),
        };
        let slots = AbSlots {
            active: AbSlot::B,
            stored: [Some(snap), None],
        };
        let mut state: PluginState = serde_json::from_str(STATE_010).unwrap();
        state.version = "0.2.0".into();
        state.fields = w.serialize_fields();
        state
            .fields
            .insert(AB_KEY.into(), serde_json::to_string(&slots).unwrap());
        migrate_state(&mut state, &WallParams::default());
        let a = load(&state).ab.slots().stored[0].clone().unwrap();
        assert_eq!(a.version, SNAPSHOT_VERSION);
        assert_eq!(a.params[ids::CH_RATE], rate);
        assert_eq!(a.params[ids::CH_GLIDE], 0.4);
        assert_eq!(a.params[ids::TX_GRAIN], 0.0);
        assert_eq!(a.params[ids::DRIFT_AMT], 0.0);
        assert!(a.params.contains_key(ids::TX_GSIZE) && a.params.contains_key(ids::TX_BED));
    }

    /// A version 2 snapshot (three analog circuits) keeps its circuit:
    /// Fuzz was 0.5 and Sag 1.0 of three variants, now 0.25 and 0.5 of five.
    #[test]
    fn version_2_snapshots_keep_their_circuits() {
        use crate::ab::Snapshot;
        let w = WallParams::default();
        let snap = Snapshot {
            version: 2,
            params: [
                (ids::D1_ANALOG.to_owned(), 1.0),
                (ids::D2_ANALOG.to_owned(), 0.5),
                (ids::TX_GRAIN.to_owned(), 0.3),
            ]
            .into_iter()
            .collect(),
            steps: Default::default(),
        };
        let slots = AbSlots {
            active: AbSlot::B,
            stored: [Some(snap), None],
        };
        let mut state: PluginState = serde_json::from_str(STATE_010).unwrap();
        state.version = "0.2.0".into();
        state.fields = w.serialize_fields();
        state
            .fields
            .insert(AB_KEY.into(), serde_json::to_string(&slots).unwrap());
        migrate_state(&mut state, &WallParams::default());
        let a = load(&state).ab.slots().stored[0].clone().unwrap();
        assert_eq!(a.version, SNAPSHOT_VERSION);
        let n = |c: AnalogChoice| w.dirt1.analog.preview_normalized(c);
        assert_eq!(a.params[ids::D1_ANALOG], n(AnalogChoice::AmpSag));
        assert_eq!(a.params[ids::D2_ANALOG], n(AnalogChoice::ShoegazeFuzz));
        assert_eq!(a.params[ids::TX_GRAIN], 0.3);
    }

    /// A version 3 snapshot (no Follow yet) loads with Follow off and the
    /// default Melt.
    #[test]
    fn version_3_snapshots_load_with_follow_off() {
        use crate::ab::Snapshot;
        let w = WallParams::default();
        let snap = Snapshot {
            version: 3,
            params: [(ids::D1_ANALOG.to_owned(), 1.0)].into_iter().collect(),
            steps: Default::default(),
        };
        let slots = AbSlots {
            active: AbSlot::B,
            stored: [Some(snap), None],
        };
        let mut state: PluginState = serde_json::from_str(STATE_010).unwrap();
        state.version = "0.2.0".into();
        state.fields = w.serialize_fields();
        state
            .fields
            .insert(AB_KEY.into(), serde_json::to_string(&slots).unwrap());
        migrate_state(&mut state, &WallParams::default());
        let a = load(&state).ab.slots().stored[0].clone().unwrap();
        assert_eq!(a.version, 4);
        assert_eq!(a.params[ids::RV_FOLLOW], 0.0);
        assert_eq!(a.params[ids::RV_MELT], 0.6);
        // Nothing else is re-converted.
        assert_eq!(a.params[ids::D1_ANALOG], 1.0);
        assert_eq!(plain(&state, ids::RV_FOLLOW), "Bool(false)");
        assert_eq!(plain(&state, ids::RV_MELT), "F32(0.6)");
    }

    /// What a project of today says about Follow is not overwritten.
    #[test]
    fn follow_settings_and_current_snapshots_are_kept() {
        use crate::ab::Snapshot;
        let w = WallParams::default();
        let snap = Snapshot {
            version: 4,
            params: [
                (ids::RV_FOLLOW.to_owned(), 1.0),
                (ids::RV_MELT.to_owned(), 0.2),
            ]
            .into_iter()
            .collect(),
            steps: Default::default(),
        };
        let slots = AbSlots {
            active: AbSlot::B,
            stored: [Some(snap), None],
        };
        let mut state: PluginState = serde_json::from_str(STATE_010).unwrap();
        state.version = "0.2.0".into();
        state.fields = w.serialize_fields();
        let ab = serde_json::to_string(&slots).unwrap();
        state.fields.insert(AB_KEY.into(), ab.clone());
        state
            .params
            .insert(ids::RV_FOLLOW.into(), ParamValue::Bool(true));
        state
            .params
            .insert(ids::RV_MELT.into(), ParamValue::F32(0.2));
        migrate_state(&mut state, &WallParams::default());
        assert_eq!(plain(&state, ids::RV_FOLLOW), "Bool(true)");
        assert_eq!(plain(&state, ids::RV_MELT), "F32(0.2)");
        assert_eq!(state.fields[AB_KEY], ab);
    }

    #[test]
    fn new_state_is_left_unchanged() {
        let w = WallParams::default();
        w.patterns
            .set_step(PatternSlot::B, 3, Step::at(StepMode::Smear, 30));
        let mut state: PluginState = serde_json::from_str(STATE_010).unwrap();
        state.version = "0.2.0".into();
        state.fields = w.serialize_fields();
        state
            .params
            .insert(ids::CH_GLIDE.into(), ParamValue::F32(0.8));
        state
            .params
            .insert(ids::CH_TAIL.into(), ParamValue::String("ring".into()));
        for (id, _) in LEGACY_PARAMS {
            state
                .params
                .entry((*id).into())
                .or_insert(ParamValue::F32(0.5));
        }
        let before = serde_json::to_string(&state).unwrap();
        migrate_state(&mut state, &WallParams::default());
        assert_eq!(serde_json::to_string(&state).unwrap(), before);
        // Running the migration twice is the same as once.
        let mut once = migrated();
        let snapshot = serde_json::to_string(&once).unwrap();
        migrate_state(&mut once, &WallParams::default());
        assert_eq!(serde_json::to_string(&once).unwrap(), snapshot);
    }

    #[test]
    fn state_without_patterns_gets_the_old_factory_bank() {
        let mut state: PluginState = serde_json::from_str(STATE_010).unwrap();
        state.fields.clear();
        migrate_state(&mut state, &WallParams::default());
        assert_eq!(load(&state).patterns.load(), LEGACY_PATTERNS);
    }
}
