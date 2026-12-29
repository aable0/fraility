//! Which wall params can be heard in the current state.
//!
//! One predicate serves both the GUI (controls that do nothing right now are
//! drawn dimmed, but stay usable) and Mutate (which skips changes nobody
//! could hear, such as a crush mode while Crush is 0).

use fraility_dsp::{EngineParams, StepMode};

/// Whether moving the wall param `id` changes the sound in state `e`.
/// Unknown IDs (plugin params) count as audible.
pub fn audible(id: &str, e: &EngineParams) -> bool {
    let dirt = |slot: &str| if slot == "d1" { &e.dirt1 } else { &e.dirt2 };
    if let Some((slot @ ("d1" | "d2"), field)) = id.split_once('_') {
        let d = dirt(slot);
        let on = d.mix > 0.0;
        return match field {
            "analog" => on && d.drive > 0.0,
            "digital" => on && d.crush > 0.0,
            "offset" => on && (d.drive > 0.0 || d.crush > 0.0),
            _ => on,
        };
    }
    let rv = &e.reverb;
    let tx = &e.texture;
    let chop_on = e.chop.depth > 0.0;
    let pattern = e
        .chop
        .patterns
        .get(e.chop.slot.index())
        .copied()
        .unwrap_or_default();
    match id {
        // A locked tank ignores its size and damping; with Follow they shape
        // the next chord.
        "rv_size" | "rv_tone" => rv.mix > 0.0 && (!rv.freeze || rv.follow),
        "rv_sway" | "rv_shimmer" => rv.mix > 0.0,
        "rv_play_over" => rv.freeze && rv.mix > 0.0 && !rv.follow,
        "rv_melt" => rv.follow && rv.freeze && rv.mix > 0.0,
        "tx_gsize" | "tx_gdens" | "tx_gpitch" | "tx_grev" | "tx_gspread" => tx.grain > 0.0,
        "tx_bed" => tx.noise > 0.0,
        "drift_rate" => tx.drift > 0.0,
        "eq_mid" => e.sculpt.mid_gain_db > 0.0,
        "ch_rate" | "ch_smooth" | "ch_glide" | "ch_swing" | "ch_tail" => chop_on,
        "mp_scoop" | "mp_width" => e.pocket.active,
        "drop_trim" | "drop_src" => chop_on && pattern.iter().any(|s| s.mode == StepMode::Drop),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fraility_dsp::{PatternSlot, Step};

    #[test]
    fn dead_controls_are_inaudible() {
        let mut e = EngineParams::default();
        e.dirt1.crush = 0.0;
        assert!(!audible("d1_digital", &e));
        e.dirt1.crush = 0.4;
        assert!(audible("d1_digital", &e));
        e.dirt1.mix = 0.0;
        assert!(!audible("d1_digital", &e) && !audible("d1_drive", &e));

        assert!(audible("rv_size", &e));
        e.reverb.follow = true;
        assert!(!audible("rv_melt", &e), "Melt without Freeze");
        e.reverb.follow = false;
        e.reverb.freeze = true;
        assert!(!audible("rv_size", &e) && audible("rv_play_over", &e));

        assert!(!audible("rv_melt", &e), "Melt without Follow");
        assert!(audible("rv_follow", &e));
        e.reverb.follow = true;
        assert!(audible("rv_melt", &e));
        assert!(
            audible("rv_size", &e) && audible("rv_tone", &e),
            "they shape the next chord"
        );
        assert!(
            !audible("rv_play_over", &e),
            "Follow takes Play Over's place"
        );
        e.reverb.mix = 0.0;
        assert!(!audible("rv_melt", &e), "nothing of the reverb is heard");
        e.reverb.mix = 0.5;
        e.reverb.follow = false;

        assert!(!audible("tx_gsize", &e), "grain details at Grain 0");
        e.texture.grain = 0.3;
        assert!(audible("tx_gsize", &e));
        assert!(!audible("tx_bed", &e) && !audible("drift_rate", &e));
        assert!(!audible("eq_mid", &e), "default Mid Boost is 0 dB");

        assert!(!audible("drop_trim", &e), "no Drop step in slot A");
        e.chop.slot = PatternSlot::A;
        e.chop.patterns[0][3] = Step::of(StepMode::Drop);
        assert!(audible("drop_trim", &e));
        e.chop.depth = 0.0;
        assert!(!audible("drop_trim", &e) && !audible("ch_rate", &e));
        assert!(audible("in_gain", &e), "unknown IDs count as audible");
    }
}
