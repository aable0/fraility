//! Value <-> string formatters for parameters nih-plug has no formatter for.
//! These run on the GUI/host thread only.

use fraility_dsp::reverb::{melt_seconds, rt60_for_size, size_for_rt60};
use nih_plug::prelude::formatters;
use std::sync::Arc;

type V2s<T> = Arc<dyn Fn(T) -> String + Send + Sync>;
type S2v<T> = Arc<dyn Fn(&str) -> Option<T> + Send + Sync>;

/// Refuses what is not a finite number. `"nan"` parses as a float, a param's
/// range passes NaN on, and a saved project cannot hold it. Every float
/// param's parser goes through this.
fn finite(parse: S2v<f32>) -> S2v<f32> {
    Arc::new(move |s| parse(s).filter(|v| v.is_finite()))
}

/// A number with an optional `unit`, for params with no parser of their own.
pub fn s2v_number(unit: &'static str) -> S2v<f32> {
    finite(Arc::new(move |s| {
        s.trim().trim_end_matches(unit).parse().ok()
    }))
}

pub fn s2v_percentage() -> S2v<f32> {
    finite(formatters::s2v_f32_percentage())
}

pub fn s2v_gain_db() -> S2v<f32> {
    finite(formatters::s2v_f32_gain_to_db())
}

/// Hz, kHz or a note name. Only ASCII: nih-plug's note parser slices bytes
/// and panics on anything wider.
pub fn s2v_hz() -> S2v<f32> {
    let parse = formatters::s2v_f32_hz_then_khz();
    finite(Arc::new(move |s| s.is_ascii().then(|| parse(s)).flatten()))
}

/// Reverb Size shown as its RT60 decay time.
pub fn v2s_reverb_size() -> V2s<f32> {
    Arc::new(|size| {
        let rt = rt60_for_size(size);
        if rt < 10.0 {
            format!("{rt:.2} s")
        } else {
            format!("{rt:.1} s")
        }
    })
}

pub fn s2v_reverb_size() -> S2v<f32> {
    Arc::new(|s| {
        s.trim()
            .trim_end_matches(['s', ' '])
            .parse::<f32>()
            .ok()
            .filter(|rt60| rt60.is_finite())
            .map(size_for_rt60)
    })
}

pub fn v2s_active_bypass() -> V2s<bool> {
    Arc::new(|on| if on { "Active" } else { "Bypass" }.to_string())
}

pub fn s2v_active_bypass() -> S2v<bool> {
    Arc::new(|s| match s.trim().to_ascii_lowercase().as_str() {
        "active" | "on" | "1" => Some(true),
        "bypass" | "bypassed" | "off" | "0" => Some(false),
        _ => None,
    })
}

/// Milliseconds below one second, seconds above (includes the unit).
pub fn v2s_ms_then_s() -> V2s<f32> {
    Arc::new(|ms| {
        if ms < 10.0 {
            format!("{ms:.1} ms")
        } else if ms < 1_000.0 {
            format!("{ms:.0} ms")
        } else {
            format!("{:.2} s", ms / 1_000.0)
        }
    })
}

/// Parses `"250"`, `"250 ms"` or `"1.5 s"` into milliseconds.
pub fn s2v_ms_then_s() -> S2v<f32> {
    finite(Arc::new(|s| {
        let s = s.trim().to_ascii_lowercase();
        if let Some(ms) = s.strip_suffix("ms") {
            ms.trim().parse().ok()
        } else if let Some(sec) = s.strip_suffix('s') {
            sec.trim().parse::<f32>().ok().map(|v| v * 1_000.0)
        } else {
            s.parse().ok()
        }
    }))
}

/// Melt (`0..=1`) shown as the time a chord change takes.
pub fn v2s_melt() -> V2s<f32> {
    let time = v2s_ms_then_s();
    Arc::new(move |melt| time(melt_seconds(melt) * 1_000.0))
}

pub fn s2v_melt() -> S2v<f32> {
    let time = s2v_ms_then_s();
    // The inverse of `melt_seconds`, which is exponential.
    let (lo, hi) = (melt_seconds(0.0), melt_seconds(1.0));
    Arc::new(move |s| {
        // A negative time has no logarithm.
        let ms = time(s)?.max(0.0);
        Some(((ms / 1_000.0 / lo).ln() / (hi / lo).ln()).clamp(0.0, 1.0))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_formatting_round_trips() {
        let (v2s, s2v) = (v2s_ms_then_s(), s2v_ms_then_s());
        assert_eq!(v2s(0.5), "0.5 ms");
        assert_eq!(v2s(250.0), "250 ms");
        assert_eq!(v2s(1_500.0), "1.50 s");
        assert_eq!(s2v("1.5 s"), Some(1_500.0));
        assert_eq!(s2v("250 ms"), Some(250.0));
        assert_eq!(s2v("80"), Some(80.0));
        assert_eq!(s2v("nope"), None);
    }

    /// A negative time is the shortest one; what is not a number is refused.
    #[test]
    fn typed_melt_times_stay_in_range() {
        let s2v = s2v_melt();
        assert_eq!(s2v("-1"), Some(0.0));
        assert_eq!(s2v("-1 s"), Some(0.0));
        assert_eq!(s2v("0"), Some(0.0));
        assert_eq!(s2v("1e30 s"), Some(1.0));
        for text in ["nan", "inf", "-inf", "1e39", ""] {
            assert_eq!(s2v(text), None, "{text:?}");
        }
    }

    #[test]
    fn reverb_size_round_trips() {
        let (v2s, s2v) = (v2s_reverb_size(), s2v_reverb_size());
        assert_eq!(v2s(0.0), "0.25 s");
        let size = s2v("4 s").unwrap();
        assert!((rt60_for_size(size) - 4.0).abs() < 1e-3);
        assert_eq!(s2v("999 s"), Some(1.0));
    }
}
