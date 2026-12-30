//! Local clocks only. No pixels, input, peer identifiers or wall-clock samples.
use base::message_proto::{video_frame::Union, VideoFrame};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

pub type Upload = (Arc<base::message_proto::Message>, Option<Ticket>);
pub(crate) fn starts_group(vf: &VideoFrame) -> bool {
    use base::message_proto::video_frame::Union::*;
    match &vf.union {
        Some(Vp8s(f) | Vp9s(f) | Av1s(f) | H264s(f) | H265s(f)) => {
            f.frames.first().is_some_and(|f| f.key)
        }
        _ => false,
    }
}

pub fn payload(v: &VideoFrame) -> (u32, bool) {
    match v.union.as_ref() {
        Some(
            Union::Vp8s(f) | Union::Vp9s(f) | Union::Av1s(f) | Union::H264s(f) | Union::H265s(f),
        ) => f.frames.iter().fold((f.avc444v2.len() as u32, false), |(n, k), item| {
            (n.saturating_add(item.data.len() as u32), k || item.key)
        }),
        _ => (0, false),
    }
}
#[derive(Default, Clone)]
pub struct Histogram {
    bins: [u32; 20],
}
const EDGES: [u32; 20] = [
    0, 1, 2, 3, 4, 5, 6, 8, 10, 12, 16, 20, 25, 33, 40, 50, 80, 100, 250, 3000,
];
impl Histogram {
    pub fn add(&mut self, ms: u32) {
        let i = EDGES.partition_point(|x| *x < ms).min(19);
        self.bins[i] = self.bins[i].saturating_add(1);
    }
    pub fn percentile(&self, p: u32) -> u32 {
        let total = self.bins.iter().map(|x| *x as u64).sum::<u64>();
        let mut n = (total * p as u64).div_ceil(100);
        for (i, v) in self.bins.iter().enumerate() {
            n = n.saturating_sub(*v as u64);
            if n == 0 {
                return EDGES[i];
            }
        }
        0
    }
}
#[derive(Default)]
struct Outbox {
    pending: std::collections::VecDeque<(Instant, u32, bool, i32)>,
    dequeue_peak: Option<u32>,
    write_peak: Option<u32>,
}
#[derive(Default, Clone)]
pub struct Tx(Arc<Mutex<Outbox>>);
impl Tx {
    pub fn push(&self, at: Instant, v: &VideoFrame) {
        let (size, key) = payload(v);
        let mut b = self.0.lock().unwrap();
        if b.pending.len() >= 64 {
            b.pending.pop_front();
        }
        b.pending.push_back((at, size, key, v.display));
    }
    pub fn ticket(&self, at: Instant) -> Ticket {
        Ticket {
            tx: self.clone(),
            at,
            started: None,
            path: 0,
        }
    }
    // Keep the dependency chain intact: pause before capture, never drop a queued delta.
    pub fn backlogged(&self, display: usize, period: std::time::Duration, kbps: u32) -> bool {
        let b = self.0.lock().unwrap();
        let mut pending = b.pending.iter().filter(|frame| frame.3 as usize == display);
        let Some(first) = pending.next() else { return false; };
        let budget = (period * 2).clamp(std::time::Duration::from_millis(32), std::time::Duration::from_millis(100));
        let age = first.0.elapsed();
        if pending.next().is_some() || age >= budget { return true; }
        // A large picture still being written after a frame period has
        // already consumed the next slot. Do not produce another burst.
        let bytes = u64::from(kbps) * budget.as_millis() as u64 / 8;
        kbps > 0 && age >= period && u64::from(first.1) > bytes
    }
    pub fn observed_delays(&self) -> (Option<u32>, Option<u32>, Option<u32>) {
        let mut b = self.0.lock().unwrap();
        let pending = b.pending.front().map(|p| p.0.elapsed().as_millis().min(60000) as u32);
        (b.dequeue_peak.take(), b.write_peak.take(), pending)
    }
}
pub struct Ticket {
    tx: Tx,
    at: Instant,
    started: Option<Instant>,
    path: u32,
}
impl Ticket {
    // Opening and writing one independently cancellable stream share the
    // remaining frame budget. Never apply this deadline to encrypted TCP.
    pub(crate) fn remaining(&self, limit: std::time::Duration) -> std::time::Duration {
        limit.saturating_sub(self.at.elapsed())
    }

    pub(crate) fn stale(&self) -> bool {
        self.at.elapsed() >= std::time::Duration::from_millis(120)
    }

    pub fn start(&mut self, path: u32) {
        self.path = path;
        let mut b = self.tx.0.lock().unwrap();
        self.started = Some(Instant::now());
        let delay = self.at.elapsed().as_millis().min(60000) as u32;
        b.dequeue_peak = Some(b.dequeue_peak.unwrap_or(0).max(delay));
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        let write = self.started.map(|start| start.elapsed().as_millis().min(60000) as u32);
        if let Some(delay) = write.filter(|&ms| ms >= 250) {
            hbb_common::throttled_log!(std::time::Duration::from_secs(10), debug,
                "Video write stalled path={} write_ms={}", self.path, delay);
        }
        let mut b = self.tx.0.lock().unwrap();
        if let Some(i) = b.pending.iter().position(|x| x.0 == self.at) {
            b.pending.remove(i);
            if let Some(delay) = write {
                b.write_peak = Some(b.write_peak.unwrap_or(0).max(delay));
            }
        }
    }
}
/// Absolute slots avoid drift. An expired slot is never replayed.
#[derive(Default)]
pub struct Pacer {
    base: u64,
    idx: u64,
    fps: u32,
}
impl Pacer {
    pub fn next(&mut self, start: u64, end: u64, fps: u32) -> u64 {
        if self.fps != fps {
            self.fps = fps;
            self.base = start;
            self.idx = 0;
        }
        let f = fps.max(1) as u64;
        self.idx += 1;
        let next = self.base + (self.idx * 1_000_000_000).div_ceil(f);
        // A frame taking 17 ms at 60 Hz used to sleep until 33.3 ms.
        // Start the next capture now, without carrying debt into later slots.
        if next <= end {
            self.base = end;
            self.idx = 0;
            return end;
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mp76_backlog_spends_the_same_budget_as_the_writer() {
        use std::time::Duration;
        let tx = Tx::default();
        for age in [2951, 3188, 6226] {
            let at = Instant::now() - Duration::from_millis(age);
            let ticket = tx.ticket(at);
            assert!(ticket.remaining(Duration::from_millis(900)).is_zero());
        }
    }
    #[test]
    fn mp62_ticket_cleanup() {
        let tx = Tx::default();
        let at = Instant::now() - std::time::Duration::from_millis(100);
        tx.push(at, &Default::default());
        let period = std::time::Duration::from_millis(16);
        assert!(tx.backlogged(0, period, 6000));
        drop(tx.ticket(at));
        assert!(!tx.backlogged(0, period, 6000));
    }
    #[test]
    fn mp62_rational() {
        let mut p = Pacer::default();
        let mut at = 0;
        for _ in 0..60000 {
            at = p.next(at, at + 1, 60);
        }
        assert_eq!(at, 1000000000000);
        let next = p.next(at, at + 90000000, 60);
        assert_eq!(next - at, 90000000);
    }

    #[test]
    fn mp65_late_capture_does_not_halve_throughput_or_burst() {
        for fps in [30, 60, 90, 120, 144] {
            let period = 1_000_000_000_u64.div_ceil(fps as u64);
            let mut p = Pacer::default();
            let mut at = 0;
            for _ in 0..1000 {
                let end = at + period + 300_000;
                at = p.next(at, end, fps);
                assert_eq!(at, end);
            }
            assert_eq!(p.next(at, at + 1, fps), at + period);
            assert_eq!(p.next(at + period, at + period + 1, 15), at + period + 66_666_667);
        }
    }
}
