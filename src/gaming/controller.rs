//! Deterministic controller. Times are monotonic milliseconds relative to acceptance.
use std::collections::VecDeque;

#[derive(Default, Clone, Copy)]
pub struct Sample {
    pub ms: u32,
    pub frames: u32,
    pub queue: u32,
    pub blocked: u32,
    pub rtt: Option<u32>,
    pub peak: u32,
    pub overflow: bool,
    pub local: bool,
    pub delivered: u32,
    pub sent: u64,
}
pub struct Controller {
    pub rate: u32,
    pub fps: u32,
    pub reason: u32,
    pub cap: u32,
    reference: u32,
    startup: bool,
    prev: Sample,
    last_cut: Option<u64>,
    last_raise: u64,
    next_up: u64,
    last_motion: u64,
    healthy: u32,
    low: u32,
    decode_hold: u64,
    ceiling: Option<(u32, u64)>,
    urgent: Option<u64>,
    baseline: VecDeque<(u64, u32)>,
    flow: VecDeque<(u64, u64, u32)>,
    constrained: bool,
}
impl Controller {
    pub fn new(limit: u32, hevc: bool, large: bool) -> Self {
        let (target, reference) = match (hevc, large) {
            (true, false) => (15000, 6000),
            (false, false) => (20000, 8000),
            (true, true) => (25000, 10000),
            _ => (32000, 13000),
        };
        let cap = target.min(if limit == 0 {
            100000
        } else {
            limit.clamp(1000, 100000)
        });
        Self {
            rate: (cap / 2).max(1000),
            cap,
            reference,
            fps: 15,
            reason: 0,
            startup: true,
            prev: Sample::default(),
            last_cut: None,
            last_raise: 0,
            next_up: 1000,
            last_motion: 0,
            healthy: 0,
            low: 0,
            decode_hold: 0,
            ceiling: None,
            urgent: None,
            baseline: Default::default(),
            flow: Default::default(),
            constrained: false,
        }
    }
    pub fn reroute(&mut self, now: u64) {
        self.last_cut = None;
        self.last_raise = 0;
        self.decode_hold = 0;
        self.constrained = false;
        self.reason = 0;
        self.baseline.clear();
        self.flow.clear();
        self.ceiling = None;
        self.urgent = None;
        self.healthy = 0;
        self.prev = Sample::default();
        self.rate = self.rate.min((self.cap / 2).max(1000));
        self.next_up = now + 1000;
        self.startup = true;
        self.low = 0;
    }
    fn cut(&mut self, now: u64, pct: u32) {
        self.healthy = 0;
        if self.last_cut.is_some_and(|t| now < t + 250) {
            return;
        }
        self.next_up = now
            + if !self.startup && self.last_raise != 0 && now < self.last_raise + 1000 {
                10000
            } else {
                1000
            };
        self.ceiling = Some((self.rate * 9 / 10, now));
        self.last_cut = Some(now);
        self.startup = false;
        self.rate = (self.rate * pct / 100).max(1000);
        self.reason = 1;
    }
    pub fn pressure(&mut self, now: u64, age: u32, key: bool, serial: u64) -> bool {
        let slot = 1000 / self.fps;
        if age >= 50 + if key { slot } else { 0 } && self.urgent != Some(serial) {
            self.cut(now, 65);
            self.urgent = Some(serial);
        }
        if age == 0 {
            self.urgent = None;
        }
        age > slot
    }
    fn slower(&mut self) {
        self.fps = match self.fps {
            60 => 45,
            45 => 30,
            _ => self.fps,
        };
    }
    pub fn update(&mut self, now: u64, s: Sample) {
        if s.blocked >= 50 && self.urgent.is_none() {
            self.cut(now, 65);
        }
        if !(150..=500).contains(&s.ms) || s.frames < 3 {
            self.healthy = 0;
            self.prev = Sample::default();
            self.flow.clear();
            if now > self.last_motion + 5000 {
                self.rate = self.rate.min((self.cap / 2).max(1000));
            }
            return;
        }
        self.last_motion = now;
        let old = std::mem::replace(&mut self.prev, s);
        self.baseline.retain(|(t, _)| now <= *t + 30000);
        let mut delta = 0;
        if let Some(r) = s.rtt.filter(|r| (1..=3000).contains(r)) {
            if self.baseline.len() == 200 {
                self.baseline.pop_front();
            }
            self.baseline.push_back((now, r));
            if self.baseline.len() >= 4 {
                delta = r.saturating_sub(self.baseline.iter().map(|p| p.1).min().unwrap_or(r));
            }
        }
        self.flow.retain(|f| now < f.0 + 1000);
        if self.flow.len() >= 8 {
            self.flow.pop_front();
        }
        self.flow
            .push_back((now, s.sent.min(100_000_000), s.delivered));
        let starved = self.flow.front().is_some_and(|f| now - f.0 >= 700)
            && self.flow.iter().map(|x| x.2 as u64).sum::<u64>() * 100
                < self.flow.iter().map(|x| x.1).sum::<u64>() * 85;
        let decoder = s.overflow || (old.peak > 1 && s.peak > old.peak);
        let pressure = s.queue > 12
            && old.queue > 12
            && (s.queue > old.queue || delta > 20 || (starved && s.queue >= old.queue));
        if pressure && !decoder && !s.local && s.blocked < 50 {
            self.cut(now, 85);
        }
        // A single expensive intra frame should hold upward probes, not
        // halve the frame rate for the next several seconds.
        if s.local && !old.local && !decoder {
            self.healthy = 0;
            return;
        }
        if decoder || s.local {
            self.reason = if decoder { 2 } else { 3 };
            self.healthy = 0;
            if s.overflow || now >= self.decode_hold || (decoder && self.fps > 30) {
                self.slower();
                self.decode_hold = now + 1500;
            }
            return;
        }
        if self.rate < self.reference
            && (pressure
                || s.blocked >= 50
                || self.cap < self.reference
                || self.last_cut.is_some_and(|t| now < t + 1500))
        {
            self.low += s.ms;
            if self.low >= 1000 {
                self.slower();
                self.low = 0;
                self.constrained = true;
                self.reason = 4;
            }
        } else {
            self.low = 0;
        }
        if pressure
            || s.queue >= 5
            || s.blocked >= 5
            || s.peak > 1
            || delta >= 10
            || s.overflow
            || starved
            || s.sent == 0
        {
            self.healthy = 0;
            return;
        }
        self.healthy = self.healthy.saturating_add(s.ms);
        if self
            .ceiling
            .is_some_and(|(_, at)| now >= at + 15000 || self.healthy >= 5000)
        {
            self.ceiling = None;
        }
        if now < self.next_up || self.healthy < if self.startup { 500 } else { 1000 } {
            return;
        }
        let step = if self.startup { 500 } else { 1000 };
        // Recover one rung even before the previous bitrate ceiling is
        // reached, provided the path has had sustained healthy delivery.
        let quiet = self.healthy >= 3000 && self.cap >= self.reference
            && self.last_cut.is_none_or(|t| now >= t + 3000);
        if self.fps < 60 && (self.fps == 15 || !self.constrained || self.rate >= self.reference || quiet) {
            if now < self.decode_hold {
                return;
            }
            self.fps = match self.fps {
                15 => 30,
                30 if !self.startup => 45,
                _ => 60,
            };
            self.next_up = now + step;
            self.reason = 0;
            self.healthy = 0;
            return;
        }
        if self.fps < 60 && self.cap < self.reference {
            return;
        }
        let add = if self.startup {
            self.rate * 15 / 100
        } else {
            (self.rate * 8 / 100).clamp(250, 1500)
        };
        let limit = self.ceiling.map(|x| x.0).unwrap_or(self.cap).min(self.cap);
        if self.rate < limit {
            self.rate = (self.rate + add).min(limit);
            self.last_raise = now;
            self.next_up = now + step;
            self.reason = 0;
        }
        if self.rate == self.cap {
            self.startup = false;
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
    fn ok() -> Sample {
        Sample {
            ms: 250,
            frames: 12,
            sent: 300000,
            delivered: 300000,
            ..Default::default()
        }
    }
    fn active() -> Controller {
        let mut c = Controller::new(0, true, false);
        for i in 1..=20 {
            c.update(i * 250, ok())
        }
        assert_eq!((c.fps, c.rate), (60, 15000));
        c
    }
    #[test]
    fn mp62_pressure() {
        let mut c = active();
        assert!(c.pressure(5010, 50, true, 1));
        assert_eq!(c.rate, 15000);
        c.pressure(5040, 80, true, 1);
        assert_eq!(c.rate, 9750);
        c.update(
            5250,
            Sample {
                blocked: 60,
                ..ok()
            },
        );
        c.pressure(5420, 200, false, 1);
        assert_eq!(c.rate, 9750);
        c.pressure(5500, 52, false, 2);
        assert_eq!(c.rate, 6337);
        c.reroute(5600);
        assert!(c.baseline.is_empty() && c.ceiling.is_none());
        assert!(c.rate <= 7500);
    }
    #[test]
    fn mp62_windows() {
        let mut c = active();
        c.update(5250, Sample { queue: 13, ..ok() });
        c.update(5500, Sample { queue: 16, ..ok() });
        assert_eq!(c.rate, 12750);
        for i in 1..=24 {
            c.update(5500 + i * 250, Sample::default());
        }
        assert_eq!(c.rate, 7500);
        let mut c = active();
        for i in 1..=8 {
            c.update(
                5000 + i * 250,
                Sample {
                    peak: i as u32,
                    rtt: Some(i as u32 * 12),
                    ..ok()
                },
            );
        }
        assert_eq!(c.rate, 15000);
        assert_eq!(c.fps, 30);
        for i in 1..=32 {
            c.update(7000 + i * 250, ok());
        }
        assert_eq!(c.fps, 60);
        let mut c = Controller::new(1800, false, false);
        for i in 1..=500 {
            c.update(i * 250, ok());
            assert!(c.rate <= 1800 && c.fps <= 30);
        }
    }
    #[test]
    fn mp65_isolated_local_stall_does_not_throttle_motion() {
        let mut c = active();
        let rate = c.rate;
        c.update(5250, Sample {local:true, ..ok()});
        assert_eq!(c.fps, 60);
        c.update(5500, Sample {local:true, ..ok()});
        assert_eq!(c.fps, 45);
        c.update(5750, Sample {local:true, ..ok()});
        assert_eq!((c.fps,c.rate), (45,rate));
        for i in 1..=20 { c.update(5750+i*250, ok()); }
        assert_eq!(c.fps, 60);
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
        for fps in [30, 60, 90, 120] {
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
