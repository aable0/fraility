//! Engine state the editor shows that is not in the scope feed: Freeze
//! armed / frozen. The audio thread stores it after each block (one relaxed
//! atomic store, real-time safe); the editor reads it.

use fraility_dsp::EngineReport;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreezeState {
    Off,
    /// Freeze is on over an empty tank: the next sound fills it, then locks.
    Armed,
    Frozen,
}

#[derive(Debug, Default)]
pub struct EngineStatus {
    freeze: AtomicU8,
}

impl EngineStatus {
    /// Audio thread, after `process_block`.
    #[inline]
    pub fn publish(&self, report: &EngineReport) {
        let v = if report.frozen {
            2
        } else if report.freeze_armed {
            1
        } else {
            0
        };
        self.freeze.store(v, Ordering::Relaxed);
    }

    pub fn freeze(&self) -> FreezeState {
        match self.freeze.load(Ordering::Relaxed) {
            2 => FreezeState::Frozen,
            1 => FreezeState::Armed,
            _ => FreezeState::Off,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freeze_state_round_trips() {
        let s = EngineStatus::default();
        assert_eq!(s.freeze(), FreezeState::Off);
        s.publish(&EngineReport {
            freeze_armed: true,
            ..Default::default()
        });
        assert_eq!(s.freeze(), FreezeState::Armed);
        s.publish(&EngineReport {
            frozen: true,
            ..Default::default()
        });
        assert_eq!(s.freeze(), FreezeState::Frozen);
    }
}
