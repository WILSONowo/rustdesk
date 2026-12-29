//! Local clocks only. No pixels, input, peer identifiers or wall-clock samples.
pub mod controller;
pub mod protocol;
use base::message_proto::{video_frame::Union, VideoFrame};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

pub type Upload = (Arc<base::message_proto::Message>, Option<Ticket>);
pub fn payload(v: &VideoFrame) -> (u32, bool) {
    match v.union.as_ref() {
        Some(
            Union::Vp8s(f) | Union::Vp9s(f) | Union::Av1s(f) | Union::H264s(f) | Union::H265s(f),
        ) => f.frames.iter().fold((0u32, false), |(n, k), item| {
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
pub struct SendWindow {
    pub queue: Histogram,
    pub write: Histogram,
    pub bytes: u64,
    pub frames: u32,
    pub peak_bytes: u32,
    pub key_bytes: u32,
    pub blocked: u32,
    pub media_rtt: Option<u32>,
    pub path: u32,
    pub progress: u64,
}
#[derive(Default)]
struct Outbox {
    pending: std::collections::VecDeque<(Instant, u32, bool, i32)>,
    window: SendWindow,
    serial: u64,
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
        let backlog = b.pending.iter().fold(0u32, |a, x| a.saturating_add(x.1));
        b.window.peak_bytes = b.window.peak_bytes.max(backlog);
    }
    pub fn ticket(&self, at: Instant) -> Ticket {
        Ticket {
            tx: self.clone(),
            at,
            started: None,
            success: false,
            detached: false,
        }
    }
    // Keep the dependency chain intact: pause before capture, never drop a queued delta.
    pub fn backlogged(&self, display: usize, period: std::time::Duration) -> bool {
        let b = self.0.lock().unwrap();
        let mut pending = b.pending.iter().filter(|frame| frame.3 as usize == display);
        let Some(first) = pending.next() else { return false; };
        let budget = (period * 2).clamp(std::time::Duration::from_millis(32), std::time::Duration::from_millis(100));
        pending.next().is_some() || first.0.elapsed() >= budget
    }
    pub fn observed_delays(&self) -> (Option<u32>, Option<u32>, Option<u32>) {
        let mut b = self.0.lock().unwrap();
        let pending = b.pending.front().map(|p| p.0.elapsed().as_millis().min(60000) as u32);
        (b.dequeue_peak.take(), b.write_peak.take(), pending)
    }
    pub fn oldest(&self) -> (u32, bool, u64) {
        let b = self.0.lock().unwrap();
        b.pending
            .front()
            .map(|(at, _, key, _)| (at.elapsed().as_millis().min(3000) as u32, *key, b.serial))
            .unwrap_or((0, false, b.serial))
    }
    pub fn take(&self) -> SendWindow {
        std::mem::take(&mut self.0.lock().unwrap().window)
    }
    pub fn reset(&self) {
        *self.0.lock().unwrap() = Outbox::default();
    }
}
pub struct Ticket {
    tx: Tx,
    at: Instant,
    started: Option<Instant>,
    success: bool,
    detached: bool,
}
impl Ticket {
    pub fn start(&mut self, path: u32, media_rtt: Option<u32>) {
        let mut b = self.tx.0.lock().unwrap();
        self.started = Some(Instant::now());
        let delay = self.at.elapsed().as_millis().min(60000) as u32;
        b.dequeue_peak = Some(b.dequeue_peak.unwrap_or(0).max(delay));
        b.window.path = path;
        b.window.media_rtt = media_rtt;
        b.window
            .queue
            .add(self.at.elapsed().as_millis().min(3000) as u32);
    }
    pub fn detach(&mut self) {
        self.detached = true;
    }
    pub fn sent(&mut self) {
        self.success = true;
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        if self.detached {
            return;
        }
        let mut b = self.tx.0.lock().unwrap();
        if let Some(i) = b.pending.iter().position(|x| x.0 == self.at) {
            if let Some((_, n, key, _)) = b.pending.remove(i) {
                if let Some(start) = self.started {
                    let ms = start.elapsed().as_millis().min(3000) as u32;
                    b.window.write.add(ms);
                    let delay = start.elapsed().as_millis().min(60000) as u32;
                    b.write_peak = Some(b.write_peak.unwrap_or(0).max(delay));
                    if !key {
                        b.window.blocked = b.window.blocked.max(ms);
                    }
                }
                if self.success {
                    b.serial = b.serial.wrapping_add(1);
                    b.window.progress = b.serial;
                    b.window.bytes = b.window.bytes.saturating_add(n as u64);
                    b.window.frames = b.window.frames.saturating_add(1);
                    if key {
                        b.window.key_bytes = b.window.key_bytes.max(n);
                    }
                }
            }
        }
    }
}
#[derive(Default)]
pub struct Receive {
    pub bytes: u32,
    pub decoded: u32,
    pub submitted: u32,
    pub peak: u32,
    pub overflow: u32,
    pub gaps: Histogram,
    pub last: Option<Instant>,
    pub over50: u32,
    pub over100: u32,
    pub longest: u32,
}
impl Receive {
    pub fn submit(&mut self) {
        self.submitted = self.submitted.saturating_add(1);
        if let Some(last) = self.last.replace(Instant::now()) {
            let gap = last.elapsed().as_millis().min(60000) as u32;
            self.gaps.add(gap);
            self.longest = self.longest.max(gap);
            self.over50 += u32::from(gap > 50);
            self.over100 += u32::from(gap > 100);
        }
    }
    pub fn take(&mut self) -> Self {
        let r = std::mem::take(self);
        self.last = r.last;
        r
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mp62_ticket_cleanup() {
        let tx = Tx::default();
        let at = Instant::now() - std::time::Duration::from_millis(100);
        tx.push(at, &Default::default());
        assert!(tx.oldest().0 >= 100);
        drop(tx.ticket(at));
        assert_eq!(tx.oldest().0, 0);
        for i in 0..100 {
            let tm = at + std::time::Duration::from_millis(i);
            tx.push(tm, &Default::default());
            let mut t = tx.ticket(tm);
            t.start(1, None);
            t.sent();
        }
        let w = tx.take();
        assert_eq!(w.frames, 100);
        assert!(w.queue.percentile(95)>=100);
        assert_eq!(tx.take().frames, 0);
    }
}

// Pacing is portable. Encoder-specific bitrate changes remain separately gated.
pub fn host_enabled() -> bool {
    cfg!(any(windows, target_os = "linux", target_os = "android"))
}

pub const PACED_HARDWARE: u32 = 9;
pub const PACED_SOFTWARE: u32 = 10;

pub fn profile(backend:u32, trial:bool, hardware:bool) -> u32 {
    if encoder_enabled(backend,trial) { backend }
    else if hardware { PACED_HARDWARE } else { PACED_SOFTWARE }
}

pub fn encoder_enabled(backend: u32, trial: bool) -> bool {
    matches!(backend, 1 | 2) || (trial && matches!(backend, 3..=8))
}

#[test]
fn mp63_hardware_gate() {
    for b in 0..=10 {
        assert_eq!(encoder_enabled(b, false), b == 1 || b == 2);
        assert_eq!(encoder_enabled(b, true), (1..=8).contains(&b));
    }
}

#[test]
fn mp66_backpressure_is_per_screen_and_releases_on_cancel() {
    use std::time::Duration;
    let tx = Tx::default();
    let period = Duration::from_millis(16);
    let start = Instant::now();
    let vf = VideoFrame::default();
    tx.push(start, &vf);
    tx.push(start + Duration::from_micros(1), &vf);
    assert!(tx.backlogged(0, period));
    assert!(!tx.backlogged(1, period));
    drop(tx.ticket(start));
    drop(tx.ticket(start + Duration::from_micros(1)));
    assert!(!tx.backlogged(0, period));
    let old = start - Duration::from_millis(110);
    tx.push(old, &vf);
    assert!(tx.backlogged(0, period));
    drop(tx.ticket(old));
    assert!(!tx.backlogged(0, period));
}
