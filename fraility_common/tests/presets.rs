//! Factory presets rendered through a fresh synth instance (chord held
//! 0..5.5 s, 10 s in all, 100 BPM): similar loudness, no silence, clipping
//! or NaN, audibly different from each other, and Freeze presets lock the
//! first chord from a fresh load (armed Freeze).

use fraility_common::presets::{render, FactoryPreset, Voicing, FACTORY};
use fraility_dsp::biquad::{Biquad, Coeffs};

const SR: f32 = 48_000.0;
const SECONDS: f32 = 10.0;
const CHORD_S: f32 = 5.5;

fn span(l: &[f32], from: f32, to: f32) -> &[f32] {
    &l[(from * SR) as usize..((to * SR) as usize).min(l.len())]
}

fn rms_db(l: &[f32], r: &[f32]) -> f32 {
    let ms = l.iter().chain(r).map(|v| v * v).sum::<f32>() / (2 * l.len()).max(1) as f32;
    10.0 * ms.max(1e-12).log10()
}

/// What one preset sounds like while the chord is held.
struct Features {
    /// Octave-band levels (62.5 Hz .. 8 kHz) relative to the total, dB.
    bands: [f32; 8],
    /// Spread of 50 ms frame levels, dB (motion, gating).
    swing: f32,
    /// L/R correlation.
    corr: f32,
}

fn features(l: &[f32], r: &[f32]) -> Features {
    let total = rms_db(l, r);
    let bands = std::array::from_fn(|b| {
        let f = 62.5 * 2f32.powi(b as i32);
        let mut fl = Biquad::new();
        fl.coeffs = Coeffs::bandpass(f, 1.4, SR);
        let mut fr = Biquad::new();
        fr.coeffs = fl.coeffs;
        let bl: Vec<f32> = l.iter().map(|x| fl.process(*x)).collect();
        let br: Vec<f32> = r.iter().map(|x| fr.process(*x)).collect();
        rms_db(&bl, &br) - total
    });
    let frames: Vec<f32> = l
        .chunks(2400)
        .zip(r.chunks(2400))
        .map(|(a, b)| rms_db(a, b))
        .collect();
    let mean = frames.iter().sum::<f32>() / frames.len() as f32;
    let swing =
        (frames.iter().map(|f| (f - mean).powi(2)).sum::<f32>() / frames.len() as f32).sqrt();
    let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
    let corr = dot(l, r) / (dot(l, l) * dot(r, r)).sqrt().max(1e-12);
    Features { bands, swing, corr }
}

fn distance(a: &Features, b: &Features) -> f32 {
    let spectrum = a
        .bands
        .iter()
        .zip(&b.bands)
        .map(|(x, y)| (x - y).abs())
        .sum::<f32>()
        / 8.0;
    spectrum + 0.5 * (a.swing - b.swing).abs() + 10.0 * (a.corr - b.corr).abs()
}

fn renders() -> Vec<(&'static FactoryPreset, Voicing, Vec<f32>, Vec<f32>)> {
    FACTORY
        .iter()
        .map(|p| {
            let v = (p.voicing)();
            let (l, r) = render(&v, SECONDS, CHORD_S, SR);
            (p, v, l, r)
        })
        .collect()
}

#[test]
fn factory_presets_are_alike_in_level_clean_distinct_and_freeze_from_a_fresh_load() {
    let all = renders();
    assert_eq!(all.len(), 18);
    for g in fraility_common::presets::PresetGroup::ALL {
        assert_eq!(all.iter().filter(|(p, ..)| p.group == g).count(), 6);
    }

    // Clean: finite, under the limiter ceiling, never silent while held.
    let mut levels = Vec::new();
    for (p, _, l, r) in &all {
        assert!(l.iter().chain(r).all(|x| x.is_finite()), "{}: NaN", p.name);
        let peak = l.iter().chain(r).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 0.99, "{}: peak {peak}", p.name);
        let mut t = 0.5;
        while t + 0.5 <= CHORD_S {
            let db = rms_db(span(l, t, t + 0.5), span(r, t, t + 0.5));
            assert!(db > -40.0, "{}: silent at {t} s ({db:.1} dB)", p.name);
            t += 0.5;
        }
        levels.push(rms_db(span(l, 1.5, CHORD_S), span(r, 1.5, CHORD_S)));
    }

    // Loudness: every preset within 1.75 dB of the median (a 3.5 dB window).
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[sorted.len() / 2];
    for ((p, ..), db) in all.iter().zip(&levels) {
        println!("{:22} {db:6.1} dB", p.name);
        assert!(
            (db - median).abs() <= 1.75,
            "{}: {db:.1} dB vs median {median:.1}",
            p.name
        );
    }

    // Distinct: every pair differs in spectrum, motion or width.
    let feats: Vec<Features> = all
        .iter()
        .map(|(_, _, l, r)| features(span(l, 1.5, CHORD_S), span(r, 1.5, CHORD_S)))
        .collect();
    let mut pairs = Vec::new();
    for i in 0..all.len() {
        for j in i + 1..all.len() {
            pairs.push((distance(&feats[i], &feats[j]), all[i].0.name, all[j].0.name));
        }
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    println!("closest pairs: {:?}", &pairs[..4]);
    assert!(pairs[0].0 > 1.0, "too alike: {:?}", pairs[0]);

    // Armed Freeze: the first chord locks from a fresh load, so 4 s after
    // the chord ends the wall is still there, far louder than unfrozen.
    // (The sequencer is set to depth 0 here, so its troughs do not count.)
    for (p, v, ..) in all.iter().filter(|(_, v, ..)| v.engine.reverb.freeze) {
        let mut still = *v;
        still.engine.chop.depth = 0.0;
        let (l, r) = render(&still, SECONDS, CHORD_S, SR);
        let held = rms_db(span(&l, 1.5, CHORD_S), span(&r, 1.5, CHORD_S));
        let tail = rms_db(span(&l, 9.0, SECONDS), span(&r, 9.0, SECONDS));
        still.engine.reverb.freeze = false;
        let (tl, tr) = render(&still, SECONDS, CHORD_S, SR);
        let decayed = rms_db(span(&tl, 9.0, SECONDS), span(&tr, 9.0, SECONDS));
        println!(
            "{:22} held {held:.1} frozen tail {tail:.1} unfrozen {decayed:.1}",
            p.name
        );
        assert!(
            tail > held - 12.0,
            "{}: frozen tail {tail:.1} vs held {held:.1}",
            p.name
        );
        assert!(
            tail > decayed + 6.0,
            "{}: {tail:.1} vs unfrozen {decayed:.1}",
            p.name
        );
    }
}
