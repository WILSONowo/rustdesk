//! Scheduling for an authenticated desktop. Revalidate the configuration
//! before every attempt; only the viewer ever schedules work.
use hbb_common::tokio::time::Duration;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Arc,
};

#[derive(Default, Clone)]
pub(super) struct Check {
    pub previous: u64,
    pub rtt_ms: Arc<AtomicU32>,
    pub reference: Option<Arc<AtomicU32>>,
    permitted: Arc<AtomicBool>,
    recovery: Arc<AtomicBool>,
    pub degraded: Arc<AtomicBool>,
    pressure: Arc<AtomicU32>,
    pub primary_lost: Arc<AtomicBool>,
    pub timing: Option<Arc<crate::diagnostics::Frame>>,
}

impl Check {
    pub fn background(&self, generation: u64) -> Self {
        Self {
            previous: generation,
            reference: Some(self.rtt_ms.clone()),
            ..Default::default()
        }
    }

    pub fn frame_pressure(&self, full: bool, stale: bool) {
        if full || stale {
            self.pressure.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn pressured(&self) -> bool {
        self.pressure.swap(0, Ordering::Relaxed) >= 2
    }

    pub fn enable_recovery(&self, yes: bool) {
        self.recovery.store(yes, Ordering::Release);
    }

    pub fn recovery(&self) -> bool {
        self.recovery.load(Ordering::Acquire)
    }

    pub fn mark(&self, attempt: u64, family: u32, stage: &'static str, age: Duration) {
        if let Some(t) = &self.timing {
            t.media_mark(attempt, family, stage, age.as_millis().min(60000) as u32);
        }
    }

    pub fn authorize(&self, yes: bool) {
        self.permitted.store(yes, Ordering::Release);
    }

    pub fn allowed(&self) -> bool {
        self.permitted.load(Ordering::Acquire)
    }

    pub fn record(&self, sample: Option<Duration>) {
        if let Some(value) = sample {
            let ms = value.as_millis().clamp(1, 60_000) as u32;
            let old = self.rtt_ms.load(Ordering::Relaxed);
            self.rtt_ms.store(
                if old == 0 { ms } else { (3 * old + ms + 2) / 4 },
                Ordering::Relaxed,
            );
        }
    }

    // A background candidate must beat the active relay, even when the
    // primary TCP path is slower. After promotion only compare to TCP.
    pub fn baseline(&self, primary: Option<Duration>, selected: bool) -> Option<Duration> {
        if selected {
            return primary;
        }
        let Some(previous) = self.reference.as_ref() else {
            return primary;
        };
        let ms = previous.load(Ordering::Relaxed);
        if ms == 0 {
            return None;
        }
        primary.map(|rtt| rtt.min(Duration::from_millis(ms.into())))
    }
}

pub(super) fn retry(step: u8, background: bool) -> Duration {
    let secs = if background {
        match step {
            0 => 30,
            1 => 60,
            2 => 120,
            _ => 300,
        }
    } else {
        match step {
            0 | 1 => 10,
            2 => 30,
            3 => 60,
            4 => 120,
            _ => 300,
        }
    };
    Duration::from_secs(secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_spurious_promotions_over_a_better_active_relay() {
        let current = Check::default();
        let trial = current.background(15);
        let tcp = Some(Duration::from_millis(200));
        assert_eq!(trial.baseline(tcp, false), None);
        current.record(Some(Duration::from_millis(45)));
        current.record(Some(Duration::from_millis(65)));
        assert_eq!(trial.baseline(tcp, false), Some(Duration::from_millis(50)));
        assert_eq!(trial.baseline(tcp, true), tcp);
        assert_eq!(trial.baseline(None, false), None);
        current.authorize(true);
        assert!(!trial.allowed());
        for i in 1..=255 {
            assert!(retry(i, false) >= retry(i - 1, false));
            assert!(retry(i, true) >= retry(i - 1, true));
        }
        assert_eq!(retry(255, false), Duration::from_secs(300));
    }
}
