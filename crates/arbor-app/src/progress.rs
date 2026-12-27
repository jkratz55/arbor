use crate::TransferProgress;
use std::time::{Duration, Instant};

/// Gate speech for one transfer. Discard this state on cancellation or completion.
pub struct ProgressAnnouncements {
    when: Instant,
    last: Option<(&'static str, u8)>,
}

impl ProgressAnnouncements {
    pub fn new(when: Instant) -> Self {
        Self { when, last: None }
    }

    pub fn advance(&mut self, now: Instant, progress: TransferProgress) -> bool {
        // Wait through short transfers and coalesce phase changes. A Git
        // subprocess reaching 100% says nothing about the verified result.
        if now.duration_since(self.when) < Duration::from_secs(5)
            || progress.percent.is_some_and(|percent| percent >= 100)
        {
            return false;
        }
        let bucket = progress.percent.unwrap_or(0) / 25;
        if self
            .last
            .is_some_and(|(phase, n)| phase == progress.phase && n >= bucket)
        {
            return false;
        }
        self.last = Some((progress.phase, bucket));
        self.when = now;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_coalesces_transfer_updates_and_reserves_completion_for_receipts() {
        let start = Instant::now();
        let mut t = ProgressAnnouncements::new(start);
        let mut advance = |elapsed, phase, percent| {
            t.advance(
                start + Duration::from_secs(elapsed),
                TransferProgress {
                    phase,
                    percent: Some(percent),
                    amount: None,
                },
            )
        };
        assert!(!advance(1, "Receiving", 30));
        assert!(advance(5, "Receiving", 43));
        assert!(!advance(10, "Receiving", 49));
        assert!(advance(11, "Receiving", 52));
        assert!(!advance(12, "Resolving", 30));
        assert!(advance(16, "Resolving", 41));
        assert!(!advance(22, "Resolving", 100));
        let local = TransferProgress {
            phase: "Checking out files",
            percent: None,
            amount: None,
        };
        assert!(t.advance(start + Duration::from_secs(23), local));
        assert!(!t.advance(start + Duration::from_secs(29), local));
    }
}
