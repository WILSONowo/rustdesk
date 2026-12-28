//! Game-stream negotiation is scoped to one authenticated remote desktop.
//! Neither a peer identifier nor a transport capability grants access.
use super::{
    controller::{Controller, Sample},
    Receive, Tx,
};
use base::message_proto::{
    game_stream::Union, GameFeedback, GameRequest, GameStatus, GameStream, Message,
};
use hbb_common::protobuf::Message as Proto;
use std::collections::VecDeque;
use std::time::Instant;

fn clean<T: Proto>(m: &T) -> bool {
    m.compute_size() <= 256 && m.unknown_fields().iter().next().is_none()
}
fn wrap(u: Union) -> Message {
    let mut m = Message::new();
    m.set_game_stream(GameStream {
        union: Some(u),
        ..Default::default()
    });
    m
}
#[derive(Default)]
struct Limit(VecDeque<Instant>);
impl Limit {
    fn allow(&mut self, n: usize) -> bool {
        self.0.retain(|t| t.elapsed().as_millis() < 1000);
        if self.0.len() >= n {
            return false;
        }
        self.0.push_back(Instant::now());
        true
    }
}
#[derive(Default)]
pub struct Guard {
    last: u64,
    requests: Limit,
    feedback: Limit,
    last_response: Option<Instant>,
    active: bool,
}
#[derive(Clone, Copy, Default)]
pub struct Offer {
    pub display: usize,
    pub backend: u32,
    pub large: bool,
    pub hevc: bool,
}
#[derive(Default)]
pub struct Host {
    pub offer: Option<Offer>,
    pub unavailable: u32,
    pub active: Option<Active>,
    pub reason: u32,
}
pub struct Active {
    pub backend: u32,
    pub id: i32,
    pub display: usize,
    pub gen: u64,
    pub request: u64,
    pub control: Controller,
    pub tx: Tx,
    pub accepted: Instant,
    pub last: Instant,
    pub applied: u32,
    pub local: bool,
    pub last_seq: u64,
    pub path: u32,
    pub peak_bytes: u32,
    pub key_bytes: u32,
    pub drops: u32,
    pub received: u32,
    pub decoded: u32,
    pub submitted: u32,
    pub gap: u32,
    pub queue: u32,
    pub write: u32,
    pub output: u32,
    pub overshoot: u32,
}
fn next_gen() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static GEN: AtomicU64 = AtomicU64::new(1);
    GEN.fetch_add(1, Ordering::Relaxed)
}
impl Host {
    pub fn revoke(&mut self, reason: u32) {
        if self.active.take().is_some() {
            self.reason = reason;
        }
    }
    pub fn invalidate(&mut self) {
        self.offer = None;
        self.revoke(6);
    }
}
impl Active {
    pub fn now(&self) -> u64 {
        self.accepted.elapsed().as_millis() as u64
    }
    pub fn expired(&self) -> bool {
        self.last.elapsed().as_millis() >= 3000
    }
    fn feedback(&mut self, f: GameFeedback) -> bool {
        if self.expired()
            || f.generation != self.gen
            || f.seq <= self.last_seq
            || f.display as usize != self.display
            || !valid(&f)
        {
            return false;
        }
        let now = self.now();
        let elapsed = self.last.elapsed().as_millis();
        if elapsed < 100 {
            return false;
        }
        self.last = Instant::now();
        self.last_seq = f.seq;
        let w = self.tx.take();
        if w.path != 0 && self.path != 0 && w.path != self.path {
            self.control.reroute(now);
            self.gen = next_gen();
            self.path = w.path;
            self.last_seq = 0;
            self.tx.reset();
            self.overshoot = 0;
            return true;
        }
        if w.path != 0 {
            self.path = w.path;
        }
        self.peak_bytes = w.peak_bytes;
        self.key_bytes = w.key_bytes;
        self.queue = w.queue.percentile(95);
        self.write = w.write.percentile(95);
        self.gap = f.gap95;
        let rate = |v: u64| (v.saturating_mul(8) / elapsed.max(1) as u64).min(1_000_000) as u32;
        self.output = rate(w.bytes);
        self.received = rate(f.received as u64);
        self.decoded = f.decoded * 1000 / f.ms;
        self.submitted = f.submitted * 1000 / f.ms;
        if elapsed <= 600
            && w.key_bytes == 0
            && w.frames >= 3
            && self.applied > 0
            && self.output > self.applied * 12 / 10
            && (self.backend > 2 || self.queue > 12 || w.blocked >= 50)
        {
            self.overshoot = self.overshoot.saturating_add(elapsed as u32);
        } else {
            self.overshoot = 0;
        }
        let ms = if (150..=500).contains(&elapsed) {
            f.ms
        } else {
            0
        };
        self.control.update(
            now,
            Sample {
                ms,
                frames: w.frames,
                queue: self.queue,
                blocked: w.blocked,
                rtt: w.media_rtt,
                peak: f.peak,
                overflow: f.overflow != 0,
                local: std::mem::take(&mut self.local),
                sent: w.bytes,
                delivered: f.received,
            },
        );
        true
    }
    fn status(&self) -> GameStatus {
        GameStatus {
            seq: self.request,
            generation: self.gen,
            reason: match self.backend {
                super::PACED_HARDWARE => 8,
                super::PACED_SOFTWARE => 9,
                _ => self.control.reason,
            },
            fps: if self.backend == super::PACED_SOFTWARE {
                self.control.fps.min(30)
            } else {
                self.control.fps
            },
            budget: self.control.rate,
            applied: self.applied,
            ttl_ms: 3000,
            ..Default::default()
        }
    }
}
fn valid(f: &GameFeedback) -> bool {
    clean(f)
        && (150..=500).contains(&f.ms)
        && f.received <= 64 * 1024 * 1024
        && f.decoded <= 240
        && f.submitted <= f.decoded
        && f.peak <= 256
        && f.overflow <= 240
        && f.gap95 <= 3000
}
impl Guard {
    pub fn handle(
        &mut self,
        host: &mut Host,
        allowed: bool,
        id: i32,
        display: usize,
        tx: &Tx,
        m: GameStream,
    ) -> Option<Message> {
        if !clean(&m) {
            return None;
        }
        let mut reply = GameStatus::default();
        match m.union? {
            Union::Request(r) => {
                if !clean(&r) || r.seq <= self.last {
                    return None;
                }
                if !r.enable {
                    if host.active.as_ref().is_some_and(|a| a.id == id) {
                        host.revoke(5);
                    }
                    self.active = false;
                    self.last = r.seq;
                    return None;
                }
                if !self.requests.allow(2)
                    || r.display as usize != display
                    || r.fps != 60
                    || !(r.cap == 0 || (1000..=100000).contains(&r.cap))
                {
                    return None;
                }
                self.last = r.seq;
                if host.active.as_ref().is_some_and(|a| a.id == id) {
                    host.revoke(5);
                }
                self.active = false;
                reply.seq = r.seq;
                reply.reason = 6;
                if allowed && host.active.is_none() {
                    reply.reason = match host.unavailable { 6 => 6, 9 => 9, _ => 7 };
                    if let Some(o) = host
                        .offer
                        .filter(|o| o.display == display && o.backend != 0)
                    {
                        // A pacing-only path cannot enforce an explicit user bitrate limit.
                        if o.backend >= super::PACED_HARDWARE && r.cap != 0 {
                            reply.reason = 4;
                            return Some(wrap(Union::Status(reply)));
                        }
                        tx.reset();
                        let a = Active {
                            backend: o.backend,
                            id,
                            display,
                            gen: next_gen(),
                            request: r.seq,
                            control: Controller::new(r.cap, o.hevc, o.large),
                            tx: tx.clone(),
                            accepted: Instant::now(),
                            last: Instant::now(),
                            applied: 0,
                            local: false,
                            last_seq: 0,
                            path: 0,
                            peak_bytes: 0,
                            key_bytes: 0,
                            drops: 0,
                            received: 0,
                            decoded: 0,
                            submitted: 0,
                            gap: 0,
                            queue: 0,
                            write: 0,
                            output: 0,
                            overshoot: 0,
                        };
                        reply = a.status();
                        host.active = Some(a);
                        self.active = true;
                    }
                }
            }
            Union::Feedback(f) => {
                if !self.active || !self.feedback.allow(8) {
                    return None;
                }
                reply.seq = self.last;
                match host
                    .active
                    .as_mut()
                    .filter(|a| a.id == id && a.display == display)
                {
                    Some(a) if allowed && !a.expired() => {
                        let gen = a.gen;
                        if !a.feedback(f) {
                            return None;
                        }
                        if a.gen == gen
                            && self
                                .last_response
                                .is_some_and(|t| t.elapsed().as_millis() < 1000)
                        {
                            return None;
                        }
                        reply = a.status();
                    }
                    _ => {
                        if host.active.as_ref().is_some_and(|a| a.id == id) {
                            host.revoke(6);
                        }
                        self.active = false;
                        reply.reason = host.reason.max(5);
                    }
                }
            }
            _ => return None,
        }
        self.last_response = Some(Instant::now());
        Some(wrap(Union::Status(reply)))
    }
}
#[derive(Default)]
pub struct Viewer {
    pub capable: bool,
    pub gen: u64,
    pub label: String,
    selected: Option<(usize, u32)>,
    seq: u64,
    feedback: u64,
    waiting: Option<Instant>,
    last: Option<Instant>,
    window: Option<Instant>,
    resume_after: Option<Instant>,
    resumes: u8,
}
impl Viewer {
    // Retry only a completed rejection. Never restart an active or pending request.
    pub fn retry(&mut self) {
        if self.gen == 0 && self.waiting.is_none() {
            self.selected = None;
        }
    }

    fn stop(&mut self) -> Option<Message> {
        self.gen = 0;
        self.waiting = None;
        self.last = None;
        self.seq = self.seq.checked_add(1)?;
        Some(wrap(Union::Request(GameRequest {
            seq: self.seq,
            ..Default::default()
        })))
    }
    pub fn status(&mut self, m: GameStream) -> Option<Message> {
        if !self.capable || !clean(&m) {
            return None;
        }
        let Union::Status(s) = m.union? else {
            return None;
        };
        if !clean(&s) || s.seq != self.seq || s.reason > 9 || self.selected.is_none() {
            return None;
        }
        if self.waiting.is_some_and(|t| t.elapsed().as_secs() >= 2) {
            self.label = "timeout".into();
            return self.stop();
        }
        if self.waiting.is_none() && self.gen == 0 {
            return None;
        }
        if s.generation == 0 {
            // A display refresh tears down the capture service, including its grant.
            // Ask again with a new sequence only while the same preference is selected.
            // Never resume frames under the old grant or bypass a host rejection.
            self.resume_after = None;
            self.last = None;
            if s.reason == 6 && self.resumes < 2 {
                self.resumes += 1;
                self.resume_after = Some(Instant::now() + std::time::Duration::from_millis(
                    1200 * u64::from(self.resumes),
                ));
                self.label = "pending".into();
            } else {
                self.label = format!("off-{}", s.reason);
            }
            self.gen = 0;
            self.waiting = None;
            return None;
        }
        if s.generation < self.gen
            || !matches!(s.fps, 15 | 30 | 45 | 60)
            || s.ttl_ms != 3000
            || !(1000..=32000).contains(&s.budget)
            || s.applied > 32000
        {
            return None;
        }
        if self.gen != s.generation {
            self.window = Some(Instant::now());
            self.feedback = 0;
        }
        self.gen = s.generation;
        self.waiting = None;
        self.last = Some(Instant::now());
        self.label = match s.reason {
            8 => format!("{} FPS · HW", s.fps),
            9 => format!("{} FPS · SW", s.fps),
            _ => format!("{} FPS · {} kbps", s.fps, s.budget),
        };
        None
    }
    pub fn tick(
        &mut self,
        want: Option<(usize, u32)>,
        stats: Option<&mut Receive>,
    ) -> Option<Message> {
        if !self.capable {
            self.label = if want.is_some() {
                "unsupported".into()
            } else {
                String::new()
            };
            return None;
        }
        let changed = want != self.selected;
        if changed {
            self.resumes = 0;
            self.resume_after = None;
        }
        if changed || (want.is_some() && self.resume_after.is_some_and(|at| Instant::now() >= at)) {
            self.resume_after = None;
            self.selected = want;
            if let Some((display, cap)) = want {
                self.seq = self.seq.checked_add(1)?;
                self.gen = 0;
                self.waiting = Some(Instant::now());
                self.last = None;
                self.label = "pending".into();
                if let Some(r) = stats {
                    r.take();
                }
                return Some(wrap(Union::Request(GameRequest {
                    seq: self.seq,
                    display: display as u32,
                    enable: true,
                    fps: 60,
                    cap,
                    ..Default::default()
                })));
            }
            self.label.clear();
            return self.stop();
        }
        let (display, _) = want?;
        if self.waiting.is_some_and(|t| t.elapsed().as_secs() >= 2)
            || self.last.is_some_and(|t| t.elapsed().as_secs() >= 3)
        {
            self.label = "timeout".into();
            return self.stop();
        }
        if self.gen == 0 {
            return None;
        }
        let ms = self.window?.elapsed().as_millis();
        if ms < 150 {
            return None;
        }
        self.window = Some(Instant::now());
        let s = stats?.take();
        if ms > 500 {
            return None;
        }
        self.feedback = self.feedback.checked_add(1)?;
        Some(wrap(Union::Feedback(GameFeedback {
            seq: self.feedback,
            generation: self.gen,
            ms: ms as u32,
            display: display as u32,
            received: s.bytes,
            decoded: s.decoded,
            submitted: s.submitted,
            peak: s.peak,
            overflow: s.overflow,
            gap95: s.gaps.percentile(95),
            ..Default::default()
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn get(m: Message) -> GameStream {
        m.game_stream().clone()
    }
    #[test]
    fn mp64_paced_paths_keep_user_limit_and_reason() {
        for (hw, suffix) in [(true, "HW"), (false, "SW")] {
            let mut h=Host::default();
            let mut g=Guard::default();
            let mut v=Viewer::default();
            v.capable=true;
            let tx=Tx::default();
            h.offer=Some(Offer{ backend:crate::gaming::profile(0,false,hw),large:true,..Default::default() });
            let r=get(v.tick(Some((0,4000)),None).unwrap());
            v.status(get(g.handle(&mut h,true,1,0,&tx,r).unwrap()));
            assert_eq!(v.label,"off-4");
            assert!(h.active.is_none());
            let r=get(v.tick(Some((0,0)),None).unwrap());
            v.status(get(g.handle(&mut h,true,1,0,&tx,r).unwrap()));
            assert!(v.label.ends_with(suffix));
            assert!(h.active.is_some());
        }
    }

    #[test]
    fn mp62_scope_and_timeout() {
        let mut v = Viewer::default();
        let mut g = Guard::default();
        let mut h = Host::default();
        let tx = Tx::default();
        assert!(v.tick(Some((0, 0)), None).is_none());
        v.capable = true;
        h.offer = Some(Offer {
            backend: 1,
            ..Default::default()
        });
        let r = get(v.tick(Some((0, 0)), None).unwrap());
        let rejected = g.handle(&mut h, false, 1, 0, &tx, r.clone()).unwrap();
        assert!(h.active.is_none());
        v.status(get(rejected));
        assert_eq!(v.gen, 0);
        assert!(g.handle(&mut h, true, 1, 0, &tx, r).is_none());
        v.tick(None, None);
        let r = get(v.tick(Some((0, 5000)), None).unwrap());
        let accepted = g.handle(&mut h, true, 1, 0, &tx, r).unwrap();
        v.waiting = Some(Instant::now() - std::time::Duration::from_secs(3));
        let stop = v.status(get(accepted)).unwrap();
        g.handle(&mut h, true, 1, 0, &tx, get(stop));
        assert!(h.active.is_none());
    }
    #[test]
    fn mp63_retry_preserves_generation_and_rejects_stale_reply() {
        let mut v = Viewer::default();
        v.capable = true;
        let want = Some((0, 0));
        let request = get(v.tick(want, None).unwrap());
        v.retry();
        assert!(v.tick(want, None).is_none());
        let mut h = Host::default();
        let stale = Guard::default().handle(&mut h,false,1,0,&Tx::default(),request).unwrap();
        v.status(get(stale.clone()));
        assert!(v.tick(want,None).is_none());
        v.retry();
        assert!(v.tick(want,None).is_some());
        v.status(get(stale));
        assert_eq!(v.label,"pending");
        assert!(v.tick(None,None).is_some());
        assert!(v.label.is_empty());
    }

    #[test]
    fn mp64_refresh_rechecks_permission_without_replaying_a_grant() {
        let mut v = Viewer { capable: true, ..Default::default() };
        let want = Some((0, 0));
        let mut guard = Guard::default();
        let mut host = Host::default();
        host.offer = Some(Offer { backend: crate::gaming::PACED_SOFTWARE, ..Default::default() });
        let request = get(v.tick(want, None).unwrap());
        let granted = get(guard.handle(&mut host, true, 1, 0, &Tx::default(), request).unwrap());
        v.status(granted.clone());
        assert!(v.gen > 0);
        assert!(v.label.ends_with(" FPS · SW"));
        host.invalidate();
        for n in 0..=2 {
            let lost = GameStatus { seq: v.seq, reason: 6, ..Default::default() };
            v.status(get(wrap(Union::Status(lost))));
            assert_eq!(v.gen, 0);
            assert!(v.tick(want, None).is_none());
            if n == 2 { break; }
            assert!(v.resume_after.is_some());
            v.resume_after = Some(Instant::now());
            let request = get(v.tick(want, None).unwrap());
            v.status(granted.clone());
            assert_eq!(v.gen, 0);
            guard.requests = Limit::default();
            let denied = guard.handle(&mut host, false, 1, 0, &Tx::default(), request).unwrap();
            v.status(get(denied));
            assert!(host.active.is_none());
        }
        assert!(v.resume_after.is_none());
        assert_eq!(v.label, "off-6");
        v.retry();
        assert!(v.tick(want, None).is_some());
        v.status(get(wrap(Union::Status(GameStatus { seq: v.seq, reason: 6, ..Default::default() }))));
        assert!(v.tick(None, None).is_some());
        assert!(v.resume_after.is_none());
        assert!(v.tick(None, None).is_none());
    }

    #[test]
    fn mp62_feedback_bounds() {
        let mut f = GameFeedback {
            ms: 250,
            ..Default::default()
        };
        assert!(valid(&f));
        f.received = u32::MAX;
        assert!(!valid(&f));
        f.received = 0;
        f.submitted = 100;
        assert!(!valid(&f));
        f.submitted = 0;
        f.mut_unknown_fields().add_varint(222, 1);
        assert!(!valid(&f));
        let mut limit = Limit::default();
        for _ in 0..8 {
            assert!(limit.allow(8));
        }
        assert!(!limit.allow(8));
    }
    #[test]
    fn mp62_replay_and_revoke() {
        let mut v = Viewer::default();
        v.capable = true;
        let mut g = Guard::default();
        let mut h = Host::default();
        let tx = Tx::default();
        h.offer = Some(Offer {
            backend: 2,
            ..Default::default()
        });
        let request = get(v.tick(Some((0, 0)), None).unwrap());
        let accepted = g.handle(&mut h, true, 71, 0, &tx, request).unwrap();
        v.status(get(accepted));
        assert_ne!(v.gen, 0);
        let gen = v.gen;
        let f = GameFeedback {
            seq: 1,
            generation: gen,
            ms: 250,
            ..Default::default()
        };
        let a = h.active.as_mut().unwrap();
        a.last = Instant::now() - std::time::Duration::from_millis(250);
        assert!(!a.feedback(GameFeedback {
            generation: gen + 1,
            ..f.clone()
        }));
        assert!(!a.feedback(GameFeedback {
            display: 1,
            ..f.clone()
        }));
        assert!(a.feedback(f.clone()));
        a.last = Instant::now() - std::time::Duration::from_millis(250);
        assert!(!a.feedback(f.clone()));
        a.last = Instant::now() - std::time::Duration::from_secs(3);
        assert!(!a.feedback(GameFeedback {
            seq: 2,
            ..f.clone()
        }));
        h.invalidate();
        assert!(h.active.is_none() && h.offer.is_none());
        let wire = wrap(Union::Feedback(f));
        assert!(wire.compute_size() <= 256);
        let mut legacy = Viewer::default();
        assert!(legacy.tick(Some((1, 0)), None).is_none());
    }
}
