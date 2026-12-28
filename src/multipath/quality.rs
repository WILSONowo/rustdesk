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

pub(super) async fn monitor(
    mut pulse: Pulse<'_>,
    check: &super::reseek::Check,
    family: u32,
    role: Role,
    attempt: u64,
    rx: &mut mpsc::Receiver<MediaRoute>,
    tx: &mpsc::Sender<MediaRoute>,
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
    loop {
        tokio::select! {
            _ = timer.tick() => {
                ensure!(last_direct.elapsed() < DEAD, "media liveness expired");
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
                    let baseline = check.baseline(primary, decision.selected);
                    match decision.sample(direct.take(), baseline) {
                        Action::Promote => {
                            prepared = Some(Instant::now());
                            tx.try_send(signal(Kind::PREPARE, attempt, family))?;
                        }
                        Action::Retire => bail!("media path degraded"),
                        Action::Wait => {}
                    }
                }
                // Idle connections should not keep a second path alive indefinitely.
                ensure!(round < 30 || decision.selected, "relay remained preferable");
                round = round.checked_add(1).ok_or_else(|| anyhow!("end of media round counter"))?;
                sent = Instant::now();
                pulse.send(round)?;
                tx.try_send(signal(Kind::PING, attempt, round))?;
            }
            packet = pulse.receive() => {
                let id = packet?;
                if role == Role::Host {
                    if id == round && direct.is_none() {
                        direct = Some(sent.elapsed());
                        last_direct = Instant::now();
                    }
                } else if accept_ping(id, round, last_direct.elapsed()) {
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
                        tx.try_send(signal(Kind::PONG, attempt, last_relay_ping))?;
                    }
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
