//! Lock-free audio → GUI feed: scope columns, Chop playhead, limiter gain
//! reduction and output peaks.
//!
//! The audio thread owns a [`FeedWriter`] and publishes into a shared
//! [`UiFeed`] made only of atomics: no locks, no allocation, no panics. The
//! GUI reads the feed whenever it repaints. A column that is half-updated
//! while the GUI reads it is visually harmless, so data stores are `Relaxed`
//! and only the column counter uses `Release`/`Acquire`.

use crate::{EngineReport, StepMode};
use std::sync::atomic::{AtomicU32, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;

/// Scope columns kept in the ring.
pub const RING: usize = 1024;
/// Columns per second (each column is a min/max over `sr / COLUMN_RATE`
/// samples), so the ring holds about half a second.
pub const COLUMN_RATE: f32 = 2000.0;
/// Highest clip intensity stored in a column tag (6 bits).
pub const CLIP_MAX: u8 = 63;
/// Limiter gain reduction that maps to full clip intensity.
const CLIP_FULL_DB: f32 = 9.0;
/// Gain reduction below this is normal loudness, not "heavy clipping".
const CLIP_START_DB: f32 = 1.5;

/// Packs a column tag: step mode in bits 0–1, clip intensity in bits 2–7.
#[inline]
pub fn pack_tag(mode: StepMode, clip: u8) -> u8 {
    (mode.code() as u8) | (clip.min(CLIP_MAX) << 2)
}

/// Inverse of [`pack_tag`].
#[inline]
pub fn unpack_tag(tag: u8) -> (StepMode, u8) {
    (StepMode::from_code(u32::from(tag)), tag >> 2)
}

/// Clip intensity (0..=63) for a block from the safety limiter's gain
/// reduction: 0 up to 1.5 dB (a loud wall riding the ceiling is normal),
/// full at 9 dB. Output peaks are not used: after the limiter, any loud
/// signal peaks near the ceiling.
#[inline]
pub fn clip_intensity(gain_reduction_db: f32) -> u8 {
    let gr = if gain_reduction_db.is_finite() {
        gain_reduction_db
    } else {
        0.0
    };
    let t = ((gr - CLIP_START_DB) / (CLIP_FULL_DB - CLIP_START_DB)).clamp(0.0, 1.0);
    (t * f32::from(CLIP_MAX)).round() as u8
}

/// One scope column as the GUI sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Column {
    pub min: [f32; 2],
    pub max: [f32; 2],
    pub mode: StepMode,
    pub clip: u8,
}

impl Default for Column {
    fn default() -> Self {
        Self {
            min: [0.0; 2],
            max: [0.0; 2],
            mode: StepMode::FullWall,
            clip: 0,
        }
    }
}

/// The shared side of the feed. Create it once (in the plugin's `Default`)
/// and hand an `Arc` to both the [`FeedWriter`] and the editor.
#[derive(Debug)]
pub struct UiFeed {
    min: [[AtomicU32; RING]; 2],
    max: [[AtomicU32; RING]; 2],
    tag: [AtomicU8; RING],
    /// Columns written so far (wrapping).
    written: AtomicUsize,
    step: AtomicU8,
    step_mode: AtomicU8,
    gain_reduction_db: AtomicU32,
    /// Held peaks (non-negative f32 bits, so integer max is float max).
    peak: [AtomicU32; 2],
    /// Bumped once per published block.
    heartbeat: AtomicU32,
}

impl Default for UiFeed {
    fn default() -> Self {
        Self {
            min: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(0))),
            max: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(0))),
            tag: std::array::from_fn(|_| AtomicU8::new(0)),
            written: AtomicUsize::new(0),
            step: AtomicU8::new(0),
            step_mode: AtomicU8::new(0),
            gain_reduction_db: AtomicU32::new(0),
            peak: std::array::from_fn(|_| AtomicU32::new(0)),
            heartbeat: AtomicU32::new(0),
        }
    }
}

fn load_f32(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

impl UiFeed {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Fills `out` with the newest `out.len()` columns, oldest first (the
    /// newest column ends up last). Slots older than anything written stay
    /// silent. Returns how many columns hold real data. GUI thread.
    pub fn columns_into(&self, out: &mut [Column]) -> usize {
        let written = self.written.load(Ordering::Acquire);
        let n = out.len();
        let valid = n.min(written).min(RING);
        for (k, col) in out.iter_mut().enumerate() {
            let age = n - k; // 1 = newest
            if age > valid {
                *col = Column::default();
                continue;
            }
            let i = written.wrapping_sub(age) % RING;
            let (mode, clip) = unpack_tag(self.tag[i].load(Ordering::Relaxed));
            *col = Column {
                min: [load_f32(&self.min[0][i]), load_f32(&self.min[1][i])],
                max: [load_f32(&self.max[0][i]), load_f32(&self.max[1][i])],
                mode,
                clip,
            };
        }
        valid
    }

    /// The Chop step and its mode at the end of the last published block.
    pub fn step(&self) -> (usize, StepMode) {
        (
            usize::from(self.step.load(Ordering::Relaxed)),
            StepMode::from_code(u32::from(self.step_mode.load(Ordering::Relaxed))),
        )
    }

    /// Safety limiter gain reduction (positive dB) at the last block.
    pub fn gain_reduction_db(&self) -> f32 {
        load_f32(&self.gain_reduction_db)
    }

    /// Output peaks held since the last call, then cleared. GUI thread.
    pub fn take_peaks(&self) -> [f32; 2] {
        [0, 1].map(|c| f32::from_bits(self.peak[c].swap(0, Ordering::Relaxed)))
    }

    /// Changes whenever the audio thread publishes a block.
    pub fn heartbeat(&self) -> u32 {
        self.heartbeat.load(Ordering::Relaxed)
    }
}

/// The audio-thread side: accumulates min/max columns and publishes them.
#[derive(Debug)]
pub struct FeedWriter {
    feed: Arc<UiFeed>,
    samples_per_column: usize,
    count: usize,
    min: [f32; 2],
    max: [f32; 2],
    clip: u8,
}

impl FeedWriter {
    pub fn new(feed: Arc<UiFeed>) -> Self {
        let mut w = Self {
            feed,
            samples_per_column: 24,
            count: 0,
            min: [0.0; 2],
            max: [0.0; 2],
            clip: 0,
        };
        w.initialize(48_000.0);
        w
    }

    /// The shared feed (for the editor).
    pub fn feed(&self) -> &Arc<UiFeed> {
        &self.feed
    }

    /// Sets the column length from the sample rate. Call from `initialize()`.
    pub fn initialize(&mut self, sample_rate: f32) {
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            48_000.0
        };
        self.samples_per_column = ((sr / COLUMN_RATE).round() as usize).clamp(1, 4096);
        self.reset_column();
    }

    fn reset_column(&mut self) {
        self.count = 0;
        self.min = [f32::INFINITY; 2];
        self.max = [f32::NEG_INFINITY; 2];
        self.clip = 0;
    }

    /// Publishes one processed block. Real-time safe: atomics only.
    pub fn push(&mut self, left: &[f32], right: &[f32], report: &EngineReport) {
        let feed = &*self.feed;
        let block_clip = clip_intensity(report.gain_reduction_db);
        let mode = report.step_mode;
        for (&l, &r) in left.iter().zip(right) {
            for ((lo, hi), x) in self.min.iter_mut().zip(self.max.iter_mut()).zip([l, r]) {
                let x = if x.is_finite() {
                    x.clamp(-2.0, 2.0)
                } else {
                    0.0
                };
                *lo = lo.min(x);
                *hi = hi.max(x);
            }
            self.clip = self.clip.max(block_clip);
            self.count += 1;
            if self.count >= self.samples_per_column {
                let written = feed.written.load(Ordering::Relaxed);
                let i = written % RING;
                let rings = feed.min.iter().zip(&feed.max);
                for ((lo_ring, hi_ring), (lo, hi)) in rings.zip(self.min.into_iter().zip(self.max))
                {
                    if let (Some(a), Some(b)) = (lo_ring.get(i), hi_ring.get(i)) {
                        a.store(lo.to_bits(), Ordering::Relaxed);
                        b.store(hi.to_bits(), Ordering::Relaxed);
                    }
                }
                if let Some(t) = feed.tag.get(i) {
                    t.store(pack_tag(mode, self.clip), Ordering::Relaxed);
                }
                feed.written
                    .store(written.wrapping_add(1), Ordering::Release);
                // Inline `reset_column` (`feed` borrows `self.feed`).
                self.count = 0;
                self.min = [f32::INFINITY; 2];
                self.max = [f32::NEG_INFINITY; 2];
                self.clip = 0;
            }
        }

        feed.step.store(report.step, Ordering::Relaxed);
        feed.step_mode.store(mode.code() as u8, Ordering::Relaxed);
        let gr = if report.gain_reduction_db.is_finite() {
            report.gain_reduction_db.max(0.0)
        } else {
            0.0
        };
        feed.gain_reduction_db
            .store(gr.to_bits(), Ordering::Relaxed);
        for (slot, p) in feed.peak.iter().zip(report.peak) {
            let p = if p.is_finite() { p.abs() } else { 0.0 };
            slot.fetch_max(p.to_bits(), Ordering::Relaxed);
        }
        feed.heartbeat.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(mode: StepMode, gr: f32, peak: f32) -> EngineReport {
        EngineReport {
            step: 5,
            step_mode: mode,
            gain_reduction_db: gr,
            peak: [peak, peak * 0.5],
            ..Default::default()
        }
    }

    #[test]
    fn tags_round_trip() {
        for mode in StepMode::ALL {
            for clip in [0, 1, 17, 63, 200] {
                assert_eq!(unpack_tag(pack_tag(mode, clip)), (mode, clip.min(CLIP_MAX)));
            }
        }
        assert_eq!(clip_intensity(0.0), 0);
        assert_eq!(clip_intensity(1.5), 0);
        assert!(clip_intensity(3.0) > 0 && clip_intensity(3.0) < CLIP_MAX / 2);
        assert_eq!(clip_intensity(9.0), CLIP_MAX);
        assert_eq!(clip_intensity(40.0), CLIP_MAX);
        assert_eq!(clip_intensity(f32::NAN), 0);
        assert_eq!(clip_intensity(-3.0), 0);
    }

    #[test]
    fn columns_come_out_in_order_and_wrap() {
        let feed = UiFeed::new();
        let mut w = FeedWriter::new(feed.clone());
        w.initialize(COLUMN_RATE); // one sample per column
        let total = RING + 37;
        let ramp: Vec<f32> = (0..total).map(|i| i as f32 / total as f32).collect();
        w.push(&ramp, &ramp, &report(StepMode::Stutter, 0.0, 0.1));

        let mut out = vec![Column::default(); 8];
        assert_eq!(feed.columns_into(&mut out), 8);
        for (k, col) in out.iter().enumerate() {
            let expect = ramp[total - 8 + k];
            assert_eq!(col.max[0], expect);
            assert_eq!(col.min[1], expect);
            assert_eq!(col.mode, StepMode::Stutter);
        }

        // Asking for more than the ring only yields RING real columns.
        let mut big = vec![Column::default(); RING + 10];
        assert_eq!(feed.columns_into(&mut big), RING);
        assert_eq!(big[9], Column::default());
        assert_eq!(big[RING + 9].max[0], ramp[total - 1]);
    }

    #[test]
    fn partial_history_is_left_silent() {
        let feed = UiFeed::new();
        let mut w = FeedWriter::new(feed.clone());
        w.initialize(COLUMN_RATE * 4.0); // four samples per column
        w.push(&[0.5; 10], &[-0.25; 10], &report(StepMode::Drop, 9.0, 0.5));
        let mut out = vec![Column::default(); 4];
        assert_eq!(feed.columns_into(&mut out), 2);
        assert_eq!(out[0], Column::default());
        assert_eq!(out[3].max[0], 0.5);
        assert_eq!(out[3].min[1], -0.25);
        assert_eq!(out[3].clip, CLIP_MAX);
        assert_eq!(out[3].mode, StepMode::Drop);
    }

    #[test]
    fn peaks_hold_until_taken_and_reports_publish() {
        let feed = UiFeed::new();
        let mut w = FeedWriter::new(feed.clone());
        let beat = feed.heartbeat();
        w.push(
            &[0.0; 4],
            &[0.0; 4],
            &report(StepMode::DeadSilence, 2.5, 0.8),
        );
        w.push(
            &[0.0; 4],
            &[0.0; 4],
            &report(StepMode::DeadSilence, 1.0, 0.3),
        );
        assert_eq!(feed.take_peaks(), [0.8, 0.4]);
        assert_eq!(feed.take_peaks(), [0.0, 0.0]);
        assert_eq!(feed.step(), (5, StepMode::DeadSilence));
        assert_eq!(feed.gain_reduction_db(), 1.0);
        assert_eq!(feed.heartbeat(), beat.wrapping_add(2));
    }

    #[test]
    fn garbage_input_is_sanitized() {
        let feed = UiFeed::new();
        let mut w = FeedWriter::new(feed.clone());
        w.initialize(COLUMN_RATE);
        w.push(
            &[f32::NAN, f32::INFINITY, -1e9],
            &[0.0; 3],
            &report(StepMode::FullWall, f32::NAN, f32::INFINITY),
        );
        let mut out = vec![Column::default(); 3];
        feed.columns_into(&mut out);
        assert_eq!(out[0].max[0], 0.0);
        assert_eq!(out[1].max[0], 0.0);
        assert_eq!(out[2].min[0], -2.0);
        assert_eq!(feed.take_peaks(), [0.0, 0.0]);
        assert_eq!(feed.gain_reduction_db(), 0.0);
    }
}
