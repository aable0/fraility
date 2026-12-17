use super::*;
use crate::params::NoiseBed;
use crate::test_util::SR;

/// A static chord (A minor, four bright partial-rich notes), like a frozen
/// reverb tank.
pub(crate) fn chord(n: usize, amp: f32) -> (Vec<f32>, Vec<f32>) {
    let notes = [220.0_f32, 261.63, 329.63, 440.0];
    let mut l = vec![0.0; n];
    let mut r = vec![0.0; n];
    for (k, f) in notes.iter().enumerate() {
        for h in 1..=8 {
            let a = amp / h as f32 / 4.0;
            let w = std::f32::consts::TAU * f * h as f32 / SR;
            let ph = (k * 7 + h * 3) as f32;
            for i in 0..n {
                let x = a * (w * i as f32 + ph).sin();
                l[i] += x;
                r[i] += x * if h % 2 == 0 { 0.9 } else { 1.0 };
            }
        }
    }
    (l, r)
}

/// The chord played as 4 strummed hits per second (sharp onsets, decays).
pub(crate) fn played(n: usize, amp: f32) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = chord(n, amp);
    let hit = (SR / 2.0) as usize;
    for i in 0..n {
        let t = (i % hit) as f32 / SR;
        let e = (-t * 9.0).exp();
        l[i] *= e;
        r[i] *= e;
    }
    (l, r)
}

pub(crate) fn render(
    p: &TextureParams,
    notes: &HeldNotes,
    src: &(Vec<f32>, Vec<f32>),
    block: usize,
) -> (Vec<f32>, Vec<f32>) {
    let mut t = TextureStage::new();
    t.initialize(SR);
    let (mut l, mut r) = src.clone();
    let n = l.len();
    let mut pos = 0;
    while pos < n {
        let len = block.min(n - pos);
        t.set_params(p);
        t.set_notes(notes);
        t.process_block(&mut l[pos..pos + len], &mut r[pos..pos + len]);
        pos += len;
    }
    (l, r)
}

fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let w = -std::f32::consts::TAU / len as f32;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (s, c) = (w * k as f32).sin_cos();
                let (a, b) = (start + k, start + k + len / 2);
                let tr = re[b] * c - im[b] * s;
                let ti = re[b] * s + im[b] * c;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len <<= 1;
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Metrics {
    /// RMS relative to the input, dB.
    pub level_db: f32,
    /// Spectral centroid, Hz.
    pub centroid: f32,
    /// Spectral flatness (geometric / arithmetic mean of power), 0..1.
    pub flatness: f32,
    /// Mean frame-to-frame spectral change (normalised), "aliveness".
    pub flux: f32,
    /// Std of 10 ms frame levels, dB (amplitude movement).
    pub env_std: f32,
    /// Level jumps of > 4 dB within 10 ms, per second.
    pub onsets: f32,
    /// L/R correlation.
    pub corr: f32,
    /// Std over frames of the share of energy above 1.5 kHz, dB (colour
    /// movement).
    pub wander: f32,
    /// Energy above 2 kHz relative to the input's, dB.
    pub hf_db: f32,
    /// Skewness of the 10 ms level steps: > 0 sharp rises and slow falls
    /// (played hits), < 0 slow swells cut off (reversed).
    pub skew: f32,
    /// Share of output power in bins where the input is 30 dB below its
    /// peak (new pitches).
    pub inharm: f32,
}

/// Mean power spectrum (8192-point frames) of the mid signal.
fn power(l: &[f32], r: &[f32]) -> Vec<f32> {
    const N: usize = 8192;
    let mut acc = vec![0.0_f32; N / 2];
    let mut pos = 0;
    while pos + N <= l.len() {
        let mut re: Vec<f32> = (0..N)
            .map(|i| {
                let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos();
                0.5 * (l[pos + i] + r[pos + i]) * w
            })
            .collect();
        let mut im = vec![0.0; N];
        fft(&mut re, &mut im);
        for (k, a) in acc.iter_mut().enumerate() {
            *a += re[k] * re[k] + im[k] * im[k];
        }
        pos += N;
    }
    acc
}

pub(crate) fn metrics(
    input: &(Vec<f32>, Vec<f32>),
    out: &(Vec<f32>, Vec<f32>),
    skip: usize,
) -> Metrics {
    let (l, r) = (&out.0[skip..], &out.1[skip..]);
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    let level_db =
        20.0 * ((rms(l) + rms(r)) / (rms(&input.0[skip..]) + rms(&input.1[skip..]))).log10();
    const N: usize = 2048;
    let mut acc = vec![0.0_f32; N / 2];
    let mut cents = Vec::new();
    let mut prev: Option<Vec<f32>> = None;
    let (mut flux, mut frames) = (0.0, 0);
    let mut pos = 0;
    while pos + N <= l.len() {
        let mut re: Vec<f32> = (0..N)
            .map(|i| {
                let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos();
                0.5 * (l[pos + i] + r[pos + i]) * w
            })
            .collect();
        let mut im = vec![0.0; N];
        fft(&mut re, &mut im);
        let mag: Vec<f32> = (0..N / 2)
            .map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt())
            .collect();
        for (a, m) in acc.iter_mut().zip(&mag) {
            *a += m * m;
        }
        let e: f32 = mag.iter().map(|m| m * m).sum::<f32>() + 1e-20;
        let hi: f32 = mag
            .iter()
            .skip((1_500.0 * N as f32 / SR) as usize)
            .map(|m| m * m)
            .sum();
        cents.push(10.0 * (hi / e + 1e-9).log10());
        if let Some(p) = &prev {
            let num: f32 = mag.iter().zip(p).map(|(a, b)| (a - b).abs()).sum();
            let den: f32 = mag.iter().zip(p).map(|(a, b)| a + b).sum::<f32>() + 1e-12;
            flux += num / den;
            frames += 1;
        }
        prev = Some(mag);
        pos += N / 2;
    }
    let bin = SR / N as f32;
    let tot: f32 = acc.iter().sum::<f32>() + 1e-20;
    let centroid = acc
        .iter()
        .enumerate()
        .map(|(k, p)| k as f32 * bin * p)
        .sum::<f32>()
        / tot;
    // Flatness over 50 Hz..12 kHz.
    let band: Vec<f32> = acc[(50.0 / bin) as usize..(12_000.0 / bin) as usize]
        .iter()
        .map(|p| p + 1e-20)
        .collect();
    let geo = (band.iter().map(|p| p.ln()).sum::<f32>() / band.len() as f32).exp();
    let flatness = geo / (band.iter().sum::<f32>() / band.len() as f32);
    let hop = (SR * 0.01) as usize;
    let lv: Vec<f32> = l
        .chunks(hop)
        .zip(r.chunks(hop))
        .map(|(a, b)| 10.0 * ((rms(a).powi(2) + rms(b).powi(2)) * 0.5 + 1e-12).log10())
        .collect();
    let mean = lv.iter().sum::<f32>() / lv.len() as f32;
    let env_std = (lv.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / lv.len() as f32).sqrt();
    let onsets = lv.windows(2).filter(|w| w[1] - w[0] > 4.0).count() as f32 / (l.len() as f32 / SR);
    let dl: Vec<f32> = lv.windows(2).map(|w| w[1] - w[0]).collect();
    let dm = dl.iter().sum::<f32>() / dl.len() as f32;
    let dv = dl.iter().map(|d| (d - dm).powi(2)).sum::<f32>() / dl.len() as f32;
    let skew =
        dl.iter().map(|d| (d - dm).powi(3)).sum::<f32>() / dl.len() as f32 / dv.powf(1.5).max(1e-9);
    let pin = power(&input.0[skip..], &input.1[skip..]);
    let pout = power(l, r);
    let peak = pin.iter().fold(0.0_f32, |m, v| m.max(*v));
    let total: f32 = pout.iter().sum::<f32>() + 1e-20;
    let inharm = pout
        .iter()
        .zip(&pin)
        .filter(|(_, i)| **i < peak * 1e-3)
        .map(|(o, _)| o)
        .sum::<f32>()
        / total;
    let (mut sxy, mut sxx, mut syy) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (a, b) in l.iter().zip(r) {
        sxy += f64::from(a * b);
        sxx += f64::from(a * a);
        syy += f64::from(b * b);
    }
    let corr = (sxy / (sxx * syy).sqrt().max(1e-20)) as f32;
    let cm = cents.iter().sum::<f32>() / cents.len().max(1) as f32;
    let wander =
        (cents.iter().map(|c| (c - cm).powi(2)).sum::<f32>() / cents.len().max(1) as f32).sqrt();
    let hf = |x: &[f32]| {
        // Energy above 2 kHz: first difference twice, a crude high-pass.
        let mut z = (0.0, 0.0);
        let c = (-std::f32::consts::TAU * 2_000.0 / SR).exp();
        x.iter()
            .map(|v| {
                z.0 = v + c * (z.0 - v);
                z.1 = z.0 + c * (z.1 - z.0);
                (v - z.1).powi(2)
            })
            .sum::<f32>()
    };
    let hf_db = 10.0
        * ((hf(l) + hf(r) + 1e-20) / (hf(&input.0[skip..]) + hf(&input.1[skip..]) + 1e-20)).log10();
    Metrics {
        level_db,
        centroid,
        flatness,
        flux: flux / frames.max(1) as f32,
        env_std,
        onsets,
        corr,
        wander,
        hf_db,
        skew,
        inharm,
    }
}

pub(crate) fn print(name: &str, m: &Metrics) {
    eprintln!(
        "{name:<16} lvl {:+5.1} cent {:5.0} wand {:4.1} hf {:+5.1} flat {:.3} flux {:.3} env {:4.1} ons {:4.1} skew {:+4.1} corr {:+.2} inh {:.3}",
        m.level_db, m.centroid, m.wander, m.hf_db, m.flatness, m.flux, m.env_std, m.onsets, m.skew, m.corr, m.inharm
    );
}

fn with(f: impl FnOnce(&mut TextureParams)) -> TextureParams {
    let mut p = TextureParams::OFF;
    f(&mut p);
    p
}

// ---------------------------------------------------------------------------
// Behaviour tests

const FROZEN_S: usize = 6;

fn frozen() -> (Vec<f32>, Vec<f32>) {
    chord(FROZEN_S * SR as usize, 0.3)
}

fn measure(p: &TextureParams, src: &(Vec<f32>, Vec<f32>)) -> Metrics {
    metrics(src, &render(p, &HeldNotes::NONE, src, 512), SR as usize)
}

#[test]
fn all_amounts_zero_is_bit_exact_with_any_secondary_values() {
    let mut z = crate::test_util::Noise::new(4);
    let n = SR as usize;
    let src = (z.block(n, 0.7), z.block(n, 0.7));
    let p = TextureParams {
        grain_size: 1.0,
        grain_density: 1.0,
        grain_pitch: 1.0,
        grain_reverse: 1.0,
        grain_spread: 0.0,
        noise_bed: NoiseBed::Tuned,
        drift_speed: 1.0,
        ..TextureParams::OFF
    };
    let notes = HeldNotes::from_notes([60, 64], 0);
    assert!(render(&p, &notes, &src, 333) == src);
    // On, then off again: once the amounts have faded out, exact again.
    let mut t = TextureStage::new();
    t.initialize(SR);
    let on = TextureParams {
        grain: 1.0,
        wow: 1.0,
        age: 1.0,
        blur: 1.0,
        noise: 1.0,
        drift: 1.0,
        ..p
    };
    let (mut l, mut r) = src.clone();
    t.set_params(&on);
    t.process_block(&mut l[..n / 2], &mut r[..n / 2]);
    t.set_params(&TextureParams::OFF);
    let (mut l, mut r) = src.clone();
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        t.set_params(&TextureParams::OFF);
        t.process_block(cl, cr);
    }
    let tail = n / 2;
    assert!(l[tail..] == src.0[tail..] && r[tail..] == src.1[tail..]);
}

/// The user's favourite: a frozen chord. Grain makes it move; every amount
/// keeps the level within 3 dB at the default secondary values.
#[test]
fn grain_turns_a_frozen_chord_into_motion_at_a_steady_level() {
    let src = frozen();
    let off = measure(&TextureParams::OFF, &src);
    for g in [0.25, 0.5, 0.75, 1.0] {
        let m = measure(&with(|p| p.grain = g), &src);
        assert!(m.level_db.abs() < 3.0, "grain {g}: {m:?}");
        assert!(
            m.flux > off.flux * (1.0 + 4.0 * g),
            "grain {g}: flux {} vs {}",
            m.flux,
            off.flux
        );
    }
    // Extremes reach other places.
    let sparse = measure(
        &with(|p| {
            p.grain = 1.0;
            p.grain_density = 0.0;
            p.grain_size = 0.15;
        }),
        &src,
    );
    let fog = measure(
        &with(|p| {
            p.grain = 1.0;
            p.grain_density = 1.0;
            p.grain_size = 1.0;
        }),
        &src,
    );
    let dflt = measure(&with(|p| p.grain = 1.0), &src);
    for (name, m) in [
        ("off", &off),
        ("grain 1", &dflt),
        ("sparse", &sparse),
        ("fog", &fog),
    ] {
        print(name, m);
    }
    assert!(
        sparse.env_std > 20.0 && sparse.onsets > 5.0,
        "sparse fragments {sparse:?}"
    );
    assert!(
        fog.env_std < dflt.env_std && fog.onsets < 2.0 && fog.level_db.abs() < 3.0,
        "fog {fog:?}"
    );
}

#[test]
fn grain_pitch_reverse_and_spread_each_do_their_own_thing() {
    let src = frozen();
    let inh = |x: f32| {
        measure(
            &with(|p| {
                p.grain = 1.0;
                p.grain_pitch = x;
            }),
            &src,
        )
        .inharm
    };
    let (p0, p5, p1) = (inh(0.0), inh(0.5), inh(1.0));
    assert!(
        p0 < 0.1 && p5 > p0 + 0.15 && p1 > p5 + 0.3,
        "pitch {p0} {p5} {p1}"
    );
    let corr = |x: f32| {
        measure(
            &with(|p| {
                p.grain = 1.0;
                p.grain_spread = x;
            }),
            &src,
        )
        .corr
    };
    let (c0, c1) = (corr(0.0), corr(1.0));
    assert!(c0 > 0.95 && c1 < 0.75, "spread {c0} {c1}");
    // Reversed grains swell up and stop: level steps skew negative on hits.
    let hits = played(FROZEN_S * SR as usize, 0.3);
    let skew = |x: f32| {
        measure(
            &with(|p| {
                p.grain = 1.0;
                p.grain_reverse = x;
                p.grain_size = 0.8;
            }),
            &hits,
        )
        .skew
    };
    let (fwd, rev) = (skew(0.0), skew(1.0));
    assert!(fwd > 0.5 && rev < -2.0, "reverse skew {fwd} {rev}");
}

/// Peak-to-peak pitch deviation of a 440 Hz sine, cents.
fn wobble_cents(p: &TextureParams) -> f32 {
    let n = 6 * SR as usize;
    let s = crate::test_util::sine(440.0, 0.3, n);
    let out = render(p, &HeldNotes::NONE, &(s.clone(), s), 512);
    let x = &out.0[SR as usize..];
    let mut crossings = Vec::new();
    for i in 1..x.len() {
        if x[i - 1] < 0.0 && x[i] >= 0.0 {
            crossings.push(i as f32 - 1.0 + x[i - 1] / (x[i - 1] - x[i]));
        }
    }
    let cents: Vec<f32> = crossings
        .windows(2)
        .map(|w| 1_200.0 * (SR / (w[1] - w[0]) / 440.0).log2())
        .collect();
    let (lo, hi) = cents
        .iter()
        .fold((f32::MAX, f32::MIN), |(a, b), c| (a.min(*c), b.max(*c)));
    hi - lo
}

#[test]
fn wow_bends_pitch_audibly_and_keeps_level() {
    let base = wobble_cents(&TextureParams::OFF);
    let w3 = wobble_cents(&with(|p| p.wow = 0.3));
    let w1 = wobble_cents(&with(|p| p.wow = 1.0));
    assert!(
        base < 1.0 && w3 > 20.0 && w1 > 1.6 * w3,
        "wow {base} {w3} {w1}"
    );
    let m = measure(&with(|p| p.wow = 1.0), &frozen());
    assert!(m.level_db.abs() < 0.5, "{m:?}");
}

#[test]
fn age_darkens_and_drops_out_at_a_steady_level() {
    let mut z = crate::test_util::Noise::new(5);
    let n = 8 * SR as usize;
    let noise = (z.block(n, 0.2), z.block(n, 0.2));
    let hf = |a: f32| measure(&with(|p| p.age = a), &noise).hf_db;
    let (a1, a2, a3) = (hf(0.25), hf(0.5), hf(1.0));
    assert!(
        a1 < -1.0 && a2 < a1 - 2.0 && a3 < a2 - 4.0,
        "age hf {a1} {a2} {a3}"
    );
    let src = frozen();
    let young = measure(&with(|p| p.age = 0.25), &src);
    let old = measure(&with(|p| p.age = 1.0), &src);
    assert!(
        old.env_std > young.env_std + 2.0,
        "dropouts {} {}",
        young.env_std,
        old.env_std
    );
    assert!(old.level_db.abs() < 3.0 && young.level_db.abs() < 3.0);
}

/// Blur smears and widens without the long tail of more reverb.
#[test]
fn blur_smears_and_widens_but_does_not_ring_on() {
    let src = frozen();
    let b5 = measure(&with(|p| p.blur = 0.5), &src);
    let b1 = measure(&with(|p| p.blur = 1.0), &src);
    assert!(b5.corr < 0.75 && b1.corr < 0.2, "{} {}", b5.corr, b1.corr);
    assert!(b1.level_db.abs() < 1.5);
    let hits = played(FROZEN_S * SR as usize, 0.3);
    let dry = measure(&TextureParams::OFF, &hits);
    let blurred = measure(&with(|p| p.blur = 1.0), &hits);
    assert!(
        blurred.env_std < dry.env_std - 4.0,
        "{} {}",
        dry.env_std,
        blurred.env_std
    );
    // Impulse: 99 % of the energy within 400 ms.
    let n = SR as usize;
    let mut imp = (vec![0.0; n], vec![0.0; n]);
    imp.0[100] = 1.0;
    imp.1[100] = 1.0;
    let out = render(&with(|p| p.blur = 1.0), &HeldNotes::NONE, &imp, 512);
    let e = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>();
    let cut = 100 + (0.4 * SR) as usize;
    let late = e(&out.0[cut..]) / e(&out.0);
    assert!(late < 0.01, "late energy {late}");
}

#[test]
fn drift_moves_the_colour_slowly_at_a_steady_level() {
    let src = chord(30 * SR as usize, 0.3);
    let off = measure(&TextureParams::OFF, &src);
    let d3 = measure(&with(|p| p.drift = 0.3), &src);
    let d1 = measure(&with(|p| p.drift = 1.0), &src);
    assert!(
        d3.wander > 2.0 * off.wander && d1.wander > 3.0 * off.wander,
        "{} {} {}",
        off.wander,
        d3.wander,
        d1.wander
    );
    assert!(d1.level_db.abs() < 3.0 && d3.level_db.abs() < 3.0);
    // Faster speed, more movement in the same time.
    let fast = measure(
        &with(|p| {
            p.drift = 1.0;
            p.drift_speed = 0.9;
        }),
        &src,
    );
    assert!(fast.wander > d1.wander, "{} {}", d1.wander, fast.wander);
}

/// Each bed alone: a level near -7 dB under the playing, and a distinct
/// signature (centroid, flatness, onsets, stereo).
#[test]
fn noise_beds_are_distinct_and_follow_the_playing() {
    let src = frozen();
    let notes = HeldNotes::from_notes([57, 60, 64, 69], 0);
    let mut sigs = Vec::new();
    for (bed, nn) in NoiseBed::ALL
        .map(|b| (b, HeldNotes::NONE))
        .into_iter()
        .chain([(NoiseBed::Tuned, notes)])
    {
        let out = render(
            &with(|p| {
                p.noise = 1.0;
                p.noise_bed = bed;
            }),
            &nn,
            &src,
            512,
        );
        let only = (
            out.0
                .iter()
                .zip(&src.0)
                .map(|(a, b)| a - b)
                .collect::<Vec<_>>(),
            out.1
                .iter()
                .zip(&src.1)
                .map(|(a, b)| a - b)
                .collect::<Vec<_>>(),
        );
        let m = metrics(&src, &only, SR as usize);
        assert!((-12.0..-4.0).contains(&m.level_db), "{bed:?}: {m:?}");
        let total = metrics(&src, &out, SR as usize);
        assert!(total.level_db < 1.5, "{bed:?} adds {} dB", total.level_db);
        print(&format!("{bed:?} bed"), &m);
        sigs.push((
            format!("{bed:?}{}", if nn.is_empty() { "" } else { "+notes" }),
            m,
        ));
    }
    for (i, (a, ma)) in sigs.iter().enumerate() {
        for (b, mb) in &sigs[i + 1..] {
            let differs = (ma.centroid / mb.centroid).log2().abs() > 0.5
                || (ma.flatness - mb.flatness).abs() > 0.15
                || (ma.onsets - mb.onsets).abs() > 8.0
                || (ma.corr - mb.corr).abs() > 0.4;
            assert!(differs, "{a} and {b} are alike: {ma:?} {mb:?}");
        }
    }
    // Held notes: the bed rings at the notes and their octaves.
    let out = render(
        &with(|p| {
            p.noise = 1.0;
            p.noise_bed = NoiseBed::Tuned;
        }),
        &notes,
        &(vec![0.2; 4 * SR as usize], vec![0.2; 4 * SR as usize]),
        512,
    );
    let bed: Vec<Vec<f32>> = [&out.0, &out.1]
        .iter()
        .map(|c| c[SR as usize..].iter().map(|v| v - 0.2).collect())
        .collect();
    let pw = power(&bed[0], &bed[1]);
    let bin = SR / 8192.0;
    let near: f32 = pw
        .iter()
        .enumerate()
        .filter(|(k, _)| {
            let f = *k as f32 * bin;
            notes
                .hz
                .iter()
                .filter(|h| **h > 0.0)
                .any(|h| ((f / h).log2().abs() < 0.03) || ((f / (2.0 * h)).log2().abs() < 0.03))
        })
        .map(|(_, p)| p)
        .sum();
    let share = near / pw.iter().sum::<f32>();
    assert!(share > 0.7, "tuned share at the notes {share}");
}

#[test]
fn tuned_follows_the_input_spectrum_without_notes() {
    let n = 4 * SR as usize;
    let mut z = crate::test_util::Noise::new(9);
    let w = z.block(n, 0.3);
    let mut dark = vec![0.0; n];
    let mut acc = 0.0;
    for (d, x) in dark.iter_mut().zip(&w) {
        acc += 0.03 * (x - acc);
        *d = acc * 4.0;
    }
    let bright: Vec<f32> = w.windows(2).map(|p| p[1] - p[0]).chain([0.0]).collect();
    let p = with(|p| {
        p.noise = 1.0;
        p.noise_bed = NoiseBed::Tuned;
    });
    let cent = |s: &Vec<f32>| {
        let src = (s.clone(), s.clone());
        let out = render(&p, &HeldNotes::NONE, &src, 512);
        let only = (
            out.0
                .iter()
                .zip(&src.0)
                .map(|(a, b)| a - b)
                .collect::<Vec<_>>(),
            out.1
                .iter()
                .zip(&src.1)
                .map(|(a, b)| a - b)
                .collect::<Vec<_>>(),
        );
        metrics(&src, &only, SR as usize).centroid
    };
    let (cd, cb) = (cent(&dark), cent(&bright));
    assert!(cb > 3.0 * cd, "dark {cd} Hz, bright {cb} Hz");
}

/// Beds fade with the playing and are exactly silent once it has gone.
#[test]
fn beds_never_hiss_on_their_own() {
    let n = 5 * SR as usize;
    let (mut l, mut r) = chord(n, 0.3);
    for i in SR as usize..n {
        l[i] = 0.0;
        r[i] = 0.0;
    }
    let notes = HeldNotes::from_notes([57, 60, 64], 0);
    for bed in NoiseBed::ALL {
        for nn in [HeldNotes::NONE, notes] {
            let out = render(
                &with(|p| {
                    p.noise = 1.0;
                    p.noise_bed = bed;
                }),
                &nn,
                &(l.clone(), r.clone()),
                512,
            );
            let tail = 4 * SR as usize;
            assert!(
                out.0[tail..]
                    .iter()
                    .chain(&out.1[tail..])
                    .all(|v| *v == 0.0),
                "{bed:?} hisses in silence"
            );
            // And it fades: the second after the playing stops is quieter
            // than the playing.
            let e = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>();
            let s = SR as usize;
            assert!(
                e(&out.0[s + s / 2..2 * s]) < 0.1 * e(&out.0[s / 2..s]),
                "{bed:?}"
            );
        }
    }
    // Silence in, silence out, with everything on.
    let z = (vec![0.0; n], vec![0.0; n]);
    let all = TextureParams {
        grain: 1.0,
        wow: 1.0,
        age: 1.0,
        blur: 1.0,
        noise: 1.0,
        drift: 1.0,
        ..TextureParams::OFF
    };
    let out = render(&all, &notes, &z, 512);
    assert!(out.0.iter().chain(&out.1).all(|v| *v == 0.0));
}

#[test]
fn all_textures_together_stay_near_the_input_level() {
    for src in [frozen(), played(FROZEN_S * SR as usize, 0.3)] {
        let half = TextureParams {
            grain: 0.5,
            wow: 0.5,
            age: 0.5,
            blur: 0.5,
            noise: 0.5,
            drift: 0.5,
            ..TextureParams::OFF
        };
        let full = TextureParams {
            grain: 1.0,
            wow: 1.0,
            age: 1.0,
            blur: 1.0,
            noise: 1.0,
            drift: 1.0,
            ..TextureParams::OFF
        };
        for p in [half, full] {
            let m = measure(&p, &src);
            assert!(m.level_db.abs() < 3.0, "{m:?}");
        }
    }
}

/// Any host block size and a second run give the same render.
#[test]
fn renders_repeat_across_block_sizes() {
    let src = played(3 * SR as usize, 0.4);
    let notes = HeldNotes::from_notes([48, 55, 64], 1);
    for bed in NoiseBed::ALL {
        let p = TextureParams {
            grain: 0.8,
            grain_density: 0.9,
            grain_pitch: 0.7,
            wow: 0.6,
            age: 0.8,
            blur: 0.6,
            noise: 0.7,
            noise_bed: bed,
            drift: 0.9,
            drift_speed: 1.0,
            ..TextureParams::OFF
        };
        let a = render(&p, &notes, &src, 512);
        let b = render(&p, &notes, &src, 37);
        assert!(a == b, "{bed:?}: block size changed the render");
        assert!(
            a == render(&p, &notes, &src, 512),
            "{bed:?}: second run differs"
        );
    }
}

#[test]
fn hostile_values_stay_finite() {
    let mut z = crate::test_util::Noise::new(2);
    let n = SR as usize;
    let src = (z.block(n, 60.0), z.block(n, 60.0));
    let p = TextureParams {
        grain: f32::NAN,
        grain_size: f32::INFINITY,
        grain_density: -3.0,
        grain_pitch: 9.0,
        grain_reverse: f32::NAN,
        grain_spread: 5.0,
        wow: 7.0,
        age: f32::INFINITY,
        blur: 2.0,
        noise: 3.0,
        noise_bed: NoiseBed::Tuned,
        drift: 4.0,
        drift_speed: f32::NAN,
    };
    let mut nn = HeldNotes::from_notes([0, 127, 60], 2);
    nn.hz[3] = f32::NAN;
    nn.hz[4] = -5.0;
    nn.hz[5] = 1.0e9;
    let out = render(&p, &nn, &src, 512);
    assert!(out
        .0
        .iter()
        .chain(&out.1)
        .all(|v| v.is_finite() && v.abs() < 1.0e4));
}

/// Largest second difference (a click shows as a spike).
fn max_d2(x: &[f32]) -> f32 {
    x.windows(3)
        .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
        .fold(0.0, f32::max)
}

/// Turning any amount up from 0 and back down in small blocks (as host
/// automation does) is as smooth as holding it.
#[test]
fn moving_amounts_do_not_click() {
    let n = 3 * SR as usize;
    let s = crate::test_util::sine(220.0, 0.4, n);
    let src = (s.clone(), s);
    let set: [fn(&mut TextureParams, f32); 5] = [
        |p, v| p.grain = v,
        |p, v| p.wow = v,
        |p, v| p.age = v,
        |p, v| p.blur = v,
        |p, v| p.drift = v,
    ];
    for (k, f) in set.iter().enumerate() {
        let held = {
            let mut p = TextureParams::OFF;
            f(&mut p, 1.0);
            p.drift_speed = 1.0;
            render(&p, &HeldNotes::NONE, &src, 64)
        };
        let mut t = TextureStage::new();
        t.initialize(SR);
        let (mut l, mut r) = src.clone();
        for (i, (cl, cr)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
            // 0 -> 1 over the first second, back to 0 over the second.
            let x = i as f32 * 64.0 / SR;
            let v = if x < 1.0 { x } else { (2.0 - x).max(0.0) };
            let mut p = TextureParams::OFF;
            f(&mut p, v);
            p.drift_speed = 1.0;
            t.set_params(&p);
            t.process_block(cl, cr);
        }
        let (moving, still) = (max_d2(&l), max_d2(&held.0[SR as usize / 2..]));
        assert!(
            moving < 1.5 * still + 2e-3,
            "amount {k}: moving {moving} vs held {still}"
        );
    }
}

/// Size and Density each change the cloud on their own.
#[test]
fn grain_size_and_density_each_change_the_cloud() {
    let src = frozen();
    let size = |x: f32| {
        measure(
            &with(|p| {
                p.grain = 1.0;
                p.grain_size = x;
            }),
            &src,
        )
    };
    let (small, large) = (size(0.1), size(1.0));
    assert!(
        small.flux > 1.5 * large.flux,
        "size flux {} {}",
        small.flux,
        large.flux
    );
    let dens = |x: f32| {
        measure(
            &with(|p| {
                p.grain = 1.0;
                p.grain_density = x;
            }),
            &src,
        )
    };
    let (thin, thick) = (dens(0.2), dens(1.0));
    assert!(
        thin.env_std > thick.env_std + 3.0,
        "density swing {} {}",
        thin.env_std,
        thick.env_std
    );
    assert!(thick.level_db.abs() < 3.0);
}

/// Share of 10 ms frames at least 3 dB under the median level (dropouts).
fn dip_share(x: &[f32]) -> f32 {
    let hop = (SR * 0.01) as usize;
    let mut lv: Vec<f32> = x
        .chunks(hop)
        .map(|c| 10.0 * (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32 + 1e-12).log10())
        .collect();
    let all = lv.clone();
    lv.sort_by(f32::total_cmp);
    let median = lv[lv.len() / 2];
    all.iter().filter(|v| **v < median - 3.0).count() as f32 / all.len() as f32
}

#[test]
fn age_is_audible_by_half_way() {
    let src = frozen();
    let dips = |a: f32| {
        dip_share(&render(&with(|p| p.age = a), &HeldNotes::NONE, &src, 512).0[SR as usize..])
    };
    let (off, half, full) = (dips(0.0), dips(0.5), dips(1.0));
    assert!(
        off == 0.0 && half > 0.02 && full > half,
        "dropout share {off} {half} {full}"
    );
}

/// A non-finite sample reaching the stage directly does not poison the
/// feedback paths (grain ring, blur allpasses, filters).
#[test]
fn a_nan_sample_does_not_stick() {
    let n = SR as usize;
    let (mut l, mut r) = chord(n, 0.3);
    l[1_000] = f32::NAN;
    r[2_000] = f32::INFINITY;
    let all = TextureParams {
        grain: 1.0,
        wow: 1.0,
        age: 1.0,
        blur: 1.0,
        noise: 1.0,
        drift: 1.0,
        ..TextureParams::OFF
    };
    let out = render(&all, &HeldNotes::NONE, &(l, r), 512);
    assert!(out.0.iter().chain(&out.1).all(|v| v.is_finite()));
}

/// Grain cloud over the frozen chord with `p`, then `q`: the level (dB) of
/// 200 ms windows over the 1.6 s after the move, relative to the 1.5 s
/// before it. Power is averaged over four move times (four grain draws).
fn level_after_move(p: &TextureParams, q: &TextureParams) -> Vec<f32> {
    let w = (0.2 * SR) as usize;
    let mut before = 0.0;
    let mut after = [0.0_f32; 8];
    for at in [2.5, 2.8, 3.1, 3.4] {
        let at = (at * SR) as usize;
        let (mut l, mut r) = chord(at + 8 * w, 0.3);
        let mut t = TextureStage::new();
        t.initialize(SR);
        for (i, (cl, cr)) in l.chunks_mut(256).zip(r.chunks_mut(256)).enumerate() {
            t.set_params(if i * 256 < at { p } else { q });
            t.process_block(cl, cr);
        }
        let pow = |a: usize, b: usize| {
            (a..b)
                .map(|i| 0.5 * (l[i] * l[i] + r[i] * r[i]))
                .sum::<f32>()
                / (b - a) as f32
        };
        before += pow(at - (1.5 * SR) as usize, at);
        for (k, a) in after.iter_mut().enumerate() {
            *a += pow(at + k * w, at + (k + 1) * w);
        }
    }
    after.iter().map(|a| 10.0 * (a / before).log10()).collect()
}

/// Fault: one global normalization, computed from the current overlap,
/// was applied to grains already sounding: lowering Density made the cloud
/// jump (+6 to +12 dB), and a Size move could dip deeply. Each grain now
/// keeps its own, and sounding grains are re-timed to a new Size.
#[test]
fn size_and_density_moves_keep_the_cloud_level() {
    let g = |size: f32, density: f32| {
        with(|p| {
            p.grain = 1.0;
            p.grain_size = size;
            p.grain_density = density;
        })
    };
    for (name, p, q) in [
        ("density 1 -> 0.5", g(0.5, 1.0), g(0.5, 0.5)),
        ("density 0.5 -> 1", g(0.5, 0.5), g(0.5, 1.0)),
        ("size 0 -> 1", g(0.0, 1.0), g(1.0, 1.0)),
        ("size 1 -> 0", g(1.0, 1.0), g(0.0, 1.0)),
        ("size 0.2 -> 0.9", g(0.2, 0.8), g(0.9, 0.8)),
    ] {
        let lv = level_after_move(&p, &q);
        eprintln!("{name}: {lv:+.1?} dB");
        assert!(lv.iter().all(|v| v.abs() < 3.0), "{name}: {lv:+.1?} dB");
    }
}

/// Output (exact silence between sparse grains) of a cloud that is moved
/// from `p` to `q` at 1.5 s, while no grain is sounding.
fn first_grain_after_move(p: &TextureParams, q: &TextureParams) -> Option<f32> {
    let src = chord(4 * SR as usize, 0.3);
    let mut t = TextureStage::new();
    t.initialize(SR);
    let (mut l, mut r) = src;
    let at = (1.5 * SR) as usize;
    for (i, (cl, cr)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
        t.set_params(if i * 64 < at { p } else { q });
        t.process_block(cl, cr);
    }
    assert!(
        l[at - 4_800..at].iter().all(|v| *v == 0.0),
        "not silent before the move"
    );
    l[at..]
        .iter()
        .position(|v| *v != 0.0)
        .map(|i| i as f32 / SR)
}

/// Fault: the spawn clock kept the interval it was set with, so raising
/// Density or shortening Size from a sparse cloud did nothing for up to
/// about 10 s. Now the next grain comes within about one new interval.
#[test]
fn density_and_size_act_within_one_new_interval() {
    // Density 0, Size 800 ms: one grain every ~6.7 s (the first at 0 s).
    let sparse = with(|p| {
        p.grain = 1.0;
        p.grain_size = 1.0;
        p.grain_density = 0.0;
    });
    let denser = TextureParams {
        grain_density: 1.0,
        ..sparse
    };
    let shorter = TextureParams {
        grain_size: 0.0,
        ..sparse
    };
    // New mean intervals: 57 ms and 167 ms (jitter up to 1.6 x).
    for (name, q, limit) in [("density", denser, 0.1), ("size", shorter, 0.3)] {
        let t = first_grain_after_move(&sparse, &q);
        eprintln!("{name}: first grain after {t:?} s");
        assert!(t.is_some_and(|t| t < limit), "{name}: {t:?}");
    }
}
