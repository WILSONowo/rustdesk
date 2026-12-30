//! Compare paired RTT samples from the same session. Do not keep switching on jitter.
use super::{relay::ALTERNATE, Role};
use base::message_proto::{media_route::Kind, MediaRoute};
use hbb_common::{
    anyhow::{anyhow, bail, ensure},
    bytes::Bytes,
    tokio::{
        self,
        sync::mpsc,
        time::{interval, Duration, Instant, MissedTickBehavior},
    },
    ResultType,
};

const PERIOD: Duration = Duration::from_millis(400);
const DEAD: Duration = Duration::from_millis(1500);

// Network jitter can deliver consecutive authenticated pings together.
// Ignore duplicates and bursts without extending the liveness deadline.
// A late echo from one of the last two rounds proves life, but is
// neither a fresh RTT sample nor grounds to promote this path.
fn live_echo(id: u32, round: u32, last: u32) -> bool {
    id > last && id <= round && round - id <= 2
}

#[test]
fn mp74_late_echo_is_bounded_and_monotonic() {
    assert!(live_echo(8, 10, 7));
    assert!(!live_echo(8, 10, 8));
    assert!(!live_echo(8, 11, 7));
    assert!(!live_echo(11, 10, 7));
}

fn accept_ping(id: u32, round: u32, gap: Duration) -> bool {
    id > round && (round == 0 || gap >= Duration::from_millis(50))
}

#[derive(Default)]
struct Choice {
    better: u8,
    worse: u8,
    selected: bool,
    previous_pair: Option<(Duration,Duration)>,
    alternate: bool,
    quic_relay: bool,
}

#[derive(Debug, PartialEq)]
enum Action {
    Wait,
    Promote,
    Retire,
}

impl Choice {
    fn sample(&mut self, direct: Option<Duration>, relay: Option<Duration>) -> Action {
        let Some(direct) = direct else {
            self.better = 0;
            self.worse = self.worse.saturating_add(2);
            return if self.worse >= 6 {
                Action::Retire
            } else {
                Action::Wait
            };
        };
        let Some(relay) = relay else {
            self.better = 0;
            return Action::Wait;
        };
        // An isolated jump on the control path or a delayed batch on
        // the candidate should not win the third deciding probe.
        let spike = self.previous_pair.replace((direct,relay)).is_some_and(|(d,r)| {
            direct > d.saturating_mul(2) + Duration::from_millis(12)
            || relay > r.saturating_mul(2) + Duration::from_millis(12)
        });
        if !self.selected && spike {
            self.better=0;
            return Action::Wait;
        }
        if self.selected {
            if direct > relay + (relay / 6).max(Duration::from_millis(6)) {
                self.worse = self.worse.saturating_add(1);
            } else {
                self.worse = self.worse.saturating_sub(2);
            }
            if self.worse >= 6 {
                return Action::Retire;
            }
        } else {
            self.worse = 0;
            let faster = if self.alternate {
                direct + (relay / 10).max(Duration::from_millis(5)) < relay
            } else if self.quic_relay {
                // On the same node, independent QUIC streams can avoid TCP
                // head-of-line blocking even at essentially the same RTT.
                direct <= relay + Duration::from_millis(5)
            } else {
                direct <= relay + Duration::from_millis(2)
            };
            if faster {
                self.better += 1;
                if self.better >= 3 {
                    self.selected = true;
                    return Action::Promote;
                }
            } else {
                self.better = 0;
            }
        }
        Action::Wait
    }
}

// Only shorten completed, paired startup rounds. An unanswered ping still
// gets the full period, including on a high latency or asymmetric path.
fn early_check(family: u32, round: u32, direct: Option<Duration>, primary: Option<Duration>) -> bool {
    matches!(family, 4 | 6)
        && (1..=3).contains(&round)
        && matches!((direct, primary), (Some(d), Some(p))
            if d.max(p) <= Duration::from_millis(150) && d <= p + Duration::from_millis(2))
}

pub(super) fn signal(kind: Kind, attempt: u64, value: u32) -> MediaRoute {
    MediaRoute {
        kind: kind.into(),
        sequence: attempt,
        families: if matches!(kind, Kind::READY | Kind::PREPARE) {
            value
        } else {
            0
        },
        sample: if matches!(kind, Kind::PING | Kind::PONG) {
            value
        } else {
            0
        },
        ..Default::default()
    }
}

pub(super) enum Pulse<'a> {
    Datagram(&'a quinn::Connection),
    Stream(mpsc::Sender<u32>, mpsc::Receiver<u32>),
}

impl Pulse<'_> {
    fn send(&self, id: u32) -> ResultType<()> {
        ensure!(id > 0 && id < (1 << 31), "invalid pulse");
        match self {
            Self::Datagram(conn) => {
                conn.send_datagram(Bytes::copy_from_slice(&id.to_be_bytes()))?
            }
            Self::Stream(tx, _) => tx.try_send(id)?,
        }
        Ok(())
    }

    async fn receive(&mut self) -> ResultType<u32> {
        match self {
            Self::Datagram(conn) => {
                let bytes = conn.read_datagram().await?;
                Ok(u32::from_be_bytes(bytes.as_ref().try_into()?))
            }
            Self::Stream(_, rx) => rx.recv().await.ok_or_else(|| anyhow!("relay closed")),
        }
    }
}

type Proof<'a> = (&'a mut quinn::SendStream, &'a mut quinn::RecvStream);

// The preface stream is idle only when both peers use independent video
// streams. read() is cancel safe. Keep partial tokens across select turns.
async fn read_proof(proof: &mut Option<Proof<'_>>, token: &mut [u8; 4], used: &mut usize) -> ResultType<u32> {
    let Some((_, rx)) = proof else { return std::future::pending().await };
    while *used < token.len() {
        *used += rx.read(&mut token[*used..]).await?.ok_or_else(|| anyhow!("proof closed"))?;
    }
    *used = 0;
    Ok(u32::from_be_bytes(*token))
}

async fn send_proof(proof: &mut Option<Proof<'_>>, round: u32) -> ResultType<()> {
    if let Some((tx, _)) = proof {
        tokio::time::timeout(Duration::from_millis(100), tx.write_all(&round.to_be_bytes())).await.map_err(|_| anyhow!("proof write deadline"))??;
    }
    Ok(())
}

#[derive(Default)]
struct Recheck {
    since: Option<Instant>,
    good: u8,
    missing: u8,
}

impl Recheck {
    fn sample(&mut self, direct: Option<Duration>, primary: Option<Duration>, silence: Duration) -> Option<Kind> {
        if let Some(start) = self.since {
            let stable = matches!((direct, primary), (Some(d), Some(p))
                if d <= p + (p / 6).max(Duration::from_millis(6)));
            self.good = if stable { self.good + 1 } else { 0 };
            if self.good >= 2 && start.elapsed() >= PERIOD * 2 {
                *self = Self::default();
                return Some(Kind::PREPARE);
            }
        } else {
            self.missing = if direct.is_none() { self.missing.saturating_add(1) } else { 0 };
            if self.missing >= 3 && silence >= Duration::from_millis(950) && primary.is_some() {
                self.since = Some(Instant::now());
                return Some(Kind::RESCUE);
            }
        }
        None
    }
}

pub(super) async fn monitor(
    mut pulse: Pulse<'_>,
    check: &super::reseek::Check,
    family: u32,
    role: Role,
    attempt: u64,
    rx: &mut mpsc::Receiver<MediaRoute>,
    tx: &mpsc::Sender<MediaRoute>,
    mut proof: Option<Proof<'_>>,
) -> ResultType<()> {
    let mut timer = interval(PERIOD);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut decision = Choice {
        alternate: family == ALTERNATE,
        quic_relay: family == super::quic_relay::FAMILY,
        ..Default::default()
    };
    let mut round = 0u32;
    let mut sent = Instant::now();
    let mut last_direct = sent;
    let mut relay = None;
    let mut direct = None;
    let mut prepared = None;
    let mut ready = false;
    let mut last_relay_ping = 0;
    let mut accelerated = 0;
    let capable = proof.is_some();
    let mut token = [0; 4];
    let mut used = 0;
    let mut outstanding = None;
    let mut last_echo = 0;
    let mut last_pong = 0;
    let mut last_ping = sent;
    let mut recheck = Recheck::default();
    let mut tick = sent;
    let mut grace = false;
    let mut activated = false;
    loop {
        tokio::select! {
            _ = timer.tick() => {
                let rescuable = capable && activated;
                let late = tick.elapsed() > PERIOD * 2;
                if late && rescuable {
                    check.mark(attempt, family, "scheduler", tick.elapsed());
                }
                tick = Instant::now();
                // Allow the receive branches one turn to drain a scheduler stall.
                let expired = last_direct.elapsed() >= if rescuable { DEAD * 2 } else { DEAD };
                ensure!(!expired || (rescuable && late && !grace), "media liveness expired");
                grace = expired;
                if grace { continue; }
                if role == Role::Viewer {
                    continue;
                }
                if let Some(start) = prepared {
                    ensure!(ready || Instant::now() - start < Duration::from_secs(3), "media switch not confirmed");
                }
                if let Pulse::Datagram(conn) = &pulse {
                    conn.set_send_window(super::transport::send_window(conn.stats().path.cwnd));
                }
                if round != 0 {
                    // A relay pong still missing at the next tick already took at
                    // least this long. Otherwise RTTs above PERIOD never qualify,
                    // even when QUIC is fast. PREPARE/READY still need the primary.
                    let primary = relay.take().or_else(|| (!decision.selected).then(|| sent.elapsed()));
                    check.record(direct);
                    let mut baseline = check.baseline(primary, decision.selected);
                    let pressure = check.pressured();
                    if decision.selected {
                        if check.primary_lost.load(std::sync::atomic::Ordering::Acquire) {
                            baseline = None;
                        } else if !pressure {
                            // A few ms of extra RTT need not interrupt a healthy picture.
                            baseline = baseline.map(|rtt| rtt + Duration::from_millis(16));
                        }
                    }
                    let sample = direct.take();
                    if rescuable && (ready || recheck.since.is_some()) {
                        ensure!(recheck.since.is_none_or(|t| t.elapsed() < DEAD * 2), "recheck expired");
                        if sample.is_none() && outstanding.is_none_or(|(_, t): (u32, Instant)| t.elapsed() >= PERIOD * 2) {
                            send_proof(&mut proof, round).await?;
                            outstanding = Some((round, Instant::now()));
                        }
                        let available = !check.primary_lost.load(std::sync::atomic::Ordering::Acquire);
                        if let Some(kind) = recheck.sample(sample, primary.filter(|_| available || recheck.since.is_some()), last_direct.elapsed()) {
                            ready = false;
                            prepared = (kind == Kind::PREPARE).then(Instant::now);
                            decision.worse = 0;
                            tx.try_send(signal(kind, attempt, family))?;
                        }
                    }
                    if !rescuable || (ready && sample.is_some()) {
                        match decision.sample(sample, baseline) {
                            Action::Promote => {
                                prepared = Some(Instant::now());
                                tx.try_send(signal(Kind::PREPARE, attempt, family))?;
                            }
                            Action::Retire => {
                                if sample.is_some() {
                                    check.degraded.store(true, std::sync::atomic::Ordering::Release);
                                }
                                bail!("media path degraded")
                            },
                            Action::Wait => {}
                        }
                    }
                }
                // Idle connections should not keep a second path alive indefinitely.
                ensure!(round < 30 || decision.selected, "relay remained preferable");
                round = round.checked_add(1).ok_or_else(|| anyhow!("end of media round counter"))?;
                sent = Instant::now();
                pulse.send(round)?;
                // Comparison samples can expire while TCP drains. Do not tear
                // down an authenticated media path merely because this queue is full.
                if let Err(mpsc::error::TrySendError::Closed(_)) = tx.try_send(signal(Kind::PING, attempt, round)) {
                    bail!("control closed");
                }
            }
            echo = read_proof(&mut proof, &mut token, &mut used) => {
                let id = echo?;
                if role == Role::Host {
                    if let Some((_, start)) = outstanding.filter(|(n, _)| *n == id) {
                        outstanding = None;
                        if start.elapsed() < PERIOD * 2 && last_direct <= start {
                            check.mark(attempt, family, "proof", last_direct.elapsed());
                            last_direct = Instant::now();
                        }
                    }
                } else if id > last_echo && id < (1 << 31) {
                    last_echo = id;
                    send_proof(&mut proof, id).await?;
                    last_direct = Instant::now();
                }
            }
            packet = pulse.receive() => {
                let id = packet?;
                if role == Role::Host {
                    if live_echo(id, round, last_pong) {
                        last_pong = id;
                        last_direct = Instant::now();
                        if id == round { direct = Some(sent.elapsed()); }
                    }
                } else if accept_ping(id, round, last_ping.elapsed()) {
                    last_ping = Instant::now();
                    round = id;
                    last_direct = Instant::now();
                    pulse.send(id)?;
                }
            }
            signal_in = rx.recv() => {
                let msg = signal_in.ok_or_else(|| anyhow!("primary closed"))?;
                if msg.sequence != attempt {
                    continue;
                }
                match (role, msg.kind.enum_value()) {
                    (Role::Viewer, Ok(Kind::PING)) if msg.sample > last_relay_ping => {
                        last_relay_ping = msg.sample;
                        if let Err(mpsc::error::TrySendError::Closed(_)) =
                            tx.try_send(signal(Kind::PONG, attempt, last_relay_ping)) {
                            bail!("control closed");
                        }
                    }
                    (Role::Viewer, Ok(Kind::RESCUE)) if capable && ready => ready = false,
                    (Role::Viewer, Ok(Kind::PREPARE)) if !ready => {
                        ensure!(family == msg.families, "media address family mismatch");
                        ready = true;
                        tx.try_send(signal(Kind::READY, attempt, family))?;
                    }
                    (Role::Host, Ok(Kind::PONG)) if msg.sample == round && relay.is_none() => {
                        relay = Some(sent.elapsed());
                    }
                    (Role::Host, Ok(Kind::READY)) if prepared.is_some() && !ready && msg.families == family => ready = true,
                    (Role::Host, Ok(Kind::PONG)) => {}
                    _ => bail!("unexpected media signal"),
                }
            }
        }
        activated |= ready;
        if role == Role::Host && round != accelerated && !decision.selected
            && early_check(family, round, direct, relay)
        {
            accelerated = round;
            timer.reset_at(sent + Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real local QUIC, with a scripted viewer suppressing replies in stages.
    #[tokio::test]
    async fn mp71_echo_hold_resume_and_expire() {
        use super::super::{probe, reseek, transport, Session};
        let a = probe::tests::candidate().await;
        let b = probe::tests::candidate().await;
        let (aa, ba) = (a.address, b.address);
        let viewer = transport::Identity::new().unwrap();
        let host = transport::Identity::new().unwrap();
        let cert = viewer.certificate();
        let session = Session { viewer: [1; 32], host: [2; 32] };
        let (left, right) = tokio::join!(
            transport::primary(a, ba, session, Role::Viewer, viewer, host.certificate()),
            transport::primary(b, aa, session, Role::Host, host, cert),
        );
        let (mut viewer, mut host) = (left.unwrap(), right.unwrap());
        let (send, mut rx) = mpsc::channel(8);
        let (tx, mut receive) = mpsc::channel(8);
        let check = reseek::Check::default();
        let watch = monitor(Pulse::Datagram(&host.conn), &check, 4, Role::Host, 1,
            &mut rx, &tx, Some((&mut host.tx, &mut host.rx)));
        let mut promotions = 0;
        let mut rescues = 0;
        let peer = async {
            let mut echoes = 0;
            let mut proof = Some((&mut viewer.tx, &mut viewer.rx));
            let mut buf = [0; 4];
            let mut used = 0;
            loop {
                tokio::select! {
                    id = read_proof(&mut proof, &mut buf, &mut used) => {
                        let id = id.unwrap();
                        if echoes < 2 {
                            send_proof(&mut proof, id).await.unwrap();
                            echoes += 1;
                        }
                    }
                    packet = viewer.conn.read_datagram() => {
                        let packet = packet.unwrap();
                        if promotions == 0 || (rescues == 1 && promotions == 1) {
                            viewer.conn.send_datagram(packet).unwrap();
                        }
                    }
                    Some(msg) = receive.recv() => match msg.kind.enum_value().unwrap() {
                        Kind::PREPARE => {
                            promotions += 1;
                            send.send(signal(Kind::READY, 1, 4)).await.unwrap();
                        }
                        Kind::RESCUE => {
                            assert_eq!(echoes, 2);
                            rescues += 1;
                        }
                        Kind::PING => {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            send.send(signal(Kind::PONG, 1, msg.sample)).await.unwrap();
                        }
                        _ => panic!("unexpected control"),
                    }
                }
            }
        };
        let result = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::select! { result = watch => result, _ = peer => panic!("peer stopped") }
        }).await.unwrap();
        assert_eq!(result.unwrap_err().to_string(), "media liveness expired");
        assert_eq!((promotions, rescues), (2, 2));
    }

    #[test]
    fn mp71_missing_pulses_rescue_once_then_reuse_after_two_pairs() {
        let mut state = Recheck::default();
        let good = Some(Duration::from_millis(30));
        for _ in 0..4 {
            assert_eq!(state.sample(None, good, PERIOD), None); // recent reliable proof
        }
        assert_eq!(state.sample(None, good, PERIOD * 3), Some(Kind::RESCUE));
        state.since = Some(Instant::now() - PERIOD * 3);
        assert_eq!(state.sample(good, good, PERIOD), None);
        assert_eq!(state.sample(None, good, PERIOD), None);
        assert_eq!(state.sample(good, good, PERIOD), None);
        assert_eq!(state.sample(good, good, PERIOD), Some(Kind::PREPARE));
    }

    #[test]
    fn mp65_pair_can_accelerate_only_authenticated_direct_startup() {
        let ms = |n| Some(Duration::from_millis(n));
        let mut choice = Choice::default();
        for round in 1..=3 {
            assert!(early_check(6, round, ms(42), ms(40)));
            assert_eq!(choice.sample(ms(42), ms(40)),
                if round == 3 { Action::Promote } else { Action::Wait });
        }
        assert!(!early_check(4, 4, ms(10), ms(10)));
        assert!(!early_check(ALTERNATE, 1, ms(10), ms(40)));
        assert!(!early_check(4, 1, ms(10), None));
        assert!(!early_check(6, 2, ms(151), ms(151)));
        assert!(!early_check(6, 2, ms(80), ms(40)));
    }

    #[test]
    fn send_window_tracks_congestion_with_hard_bounds() {
        let window = super::super::transport::send_window;
        assert_eq!(window(0), 96 * 1024);
        assert_eq!(window(65_536), 196_608);
        assert_eq!(window(u64::MAX), 2 * 1024 * 1024);
    }

    #[test]
    fn sustained_improvement_then_tolerate_jitter_and_restore_relay() {
        let mut choice = Choice::default();
        let ms = |value| Some(Duration::from_millis(value));
        for direct in [40, 10, 40, 12, 14] {
            assert_eq!(choice.sample(ms(direct), ms(20)), Action::Wait);
        }
        assert_eq!(choice.sample(ms(10), ms(20)), Action::Promote);
        for direct in [60, 10, 40, 10, 35, 45, 35, 40, 60] {
            assert_eq!(choice.sample(ms(direct), ms(20)), Action::Wait);
        }
        assert_eq!(choice.sample(ms(40), ms(20)), Action::Retire);
    }

    #[test]
    fn mp6_spike_cannot_decide_a_switch() {
        let mut choice=Choice::default();
        let ms=|v| Some(Duration::from_millis(v));
        for reference in [30,30,250,30,30] {
            assert_eq!(choice.sample(ms(20),ms(reference)),Action::Wait);
        }
        assert_eq!(choice.sample(ms(20),ms(30)),Action::Promote);
    }

    #[test]
    fn a_second_relay_must_be_meaningfully_faster() {
        let mut choice = Choice {
            alternate: true,
            ..Default::default()
        };
        let ms = |v| Some(Duration::from_millis(v));
        for _ in 0..6 {
            assert_eq!(choice.sample(ms(28), ms(30)), Action::Wait);
        }
        for _ in 0..2 {
            assert_eq!(choice.sample(ms(20), ms(30)), Action::Wait);
        }
        assert_eq!(choice.sample(ms(20), ms(30)), Action::Promote);
    }

    #[test]
    fn jitter_burst_does_not_reset_the_session_or_amplify_pings() {
        assert!(accept_ping(1, 0, Duration::ZERO));
        assert!(!accept_ping(2, 1, Duration::from_millis(15)));
        assert!(!accept_ping(1, 1, PERIOD));
        assert!(accept_ping(3, 1, PERIOD));
    }

    #[test]
    fn dead_udp_retires_even_if_primary_samples_are_missing() {
        let mut choice = Choice::default();
        for _ in 0..2 {
            assert_eq!(choice.sample(None, None), Action::Wait);
        }
        assert_eq!(choice.sample(None, None), Action::Retire);
    }
}
