//! Loopback-only A/B lab. Run via RDMP_NAT_LAB=1 tools/multipath/test-local.sh in an isolated
//! container, with the same disposable signing server as test-local.sh.
use super::{discovery, probe, test_policy, transport, Role, Session};
use hbb_common::{
    sodiumoxide::randombytes,
    tokio::{
        self,
        net::UdpSocket,
        task::JoinSet,
        time::{timeout, Duration, Instant},
    },
};
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

#[derive(Clone, Copy, Debug)]
enum Profile {
    Stable,
    Restricted,
    Remap,
    ViewerRemap,
    Cross(usize),
    Equal(usize),
    Skew(usize),
    Blocked,
    BothStrictRemap,
}

struct Mapping {
    side: usize,
    index: usize,
    internal: SocketAddr,
    public: UdpSocket,
    remapped: Option<UdpSocket>,
    destinations: Mutex<Vec<SocketAddr>>,
}

impl Mapping {
    fn outgoing(&self) -> &UdpSocket {
        self.remapped.as_ref().unwrap_or(&self.public)
    }
}

struct Lab {
    entries: Vec<Mapping>,
    profile: Profile,
    probes: AtomicUsize,
}

impl Lab {
    // The simulation can only forward datagrams between the loopback bindings
    // created by this test, with no configurable forwarding destinations.
    async fn forward(&self, to: &Mapping, socket: &UdpSocket) {
        let mut buf = [0; 4096];
        let target = socket.local_addr().unwrap();
        let mut lost_first = false;
        loop {
            let (len, source) = socket.recv_from(&mut buf).await.unwrap();
            let Some(from) = self
                .entries
                .iter()
                .find(|p| p.side != to.side && p.internal == source)
            else {
                continue;
            };
            if len == 40 && buf.starts_with(b"\0RDMP01P") {
                self.probes.fetch_add(1, Ordering::Relaxed);
            }
            let external = from.outgoing();
            let origin = external.local_addr().unwrap();
            {
                let mut sent = from.destinations.lock().unwrap();
                if !sent.contains(&target) {
                    sent.push(target);
                }
            }
            match self.profile {
                Profile::Blocked => continue,
                Profile::Restricted | Profile::BothStrictRemap
                    if !to.destinations.lock().unwrap().contains(&origin) =>
                {
                    continue
                }
                Profile::Equal(k) | Profile::Skew(k) => {
                    // Hold both algorithms at two bindings per end. Only the chosen
                    // pair can pass. Require a reciprocal mapping, then lose one
                    // eligible probe per direction and delay subsequent delivery.
                    let allowed = |m: &Mapping| m.index == if m.side == 0 { k / 2 } else { k % 2 };
                    if !allowed(from)
                        || !allowed(to)
                        || !to.destinations.lock().unwrap().contains(&origin)
                    {
                        continue;
                    }
                    if !lost_first && len == 40 && buf.starts_with(b"\0RDMP01P") {
                        lost_first = true;
                        continue;
                    }
                    tokio::time::sleep(Duration::from_millis(12)).await;
                }
                Profile::Cross(k) => {
                    // Fixed, sparse reachability masks. Sweep the position of the
                    // only usable binding at each end, never an external port.
                    let allowed = |m: &Mapping| m.index == if m.side == 0 { k / 4 } else { k % 4 };
                    if !allowed(from) || !allowed(to) {
                        continue;
                    }
                }
                _ => (),
            }
            // Old mappings to the observer cannot receive new peer traffic.
            if to.remapped.is_some() && target == to.public.local_addr().unwrap() {
                continue;
            }
            external.send_to(&buf[..len], to.internal).await.unwrap();
        }
    }
}

async fn trial(adaptive: bool, profile: Profile) -> (bool, u128, usize) {
    let policy = test_policy("127.0.0.1", probe::V4);
    let mut session = Session {
        viewer: [0; 32],
        host: [0; 32],
    };
    randombytes::randombytes_into(&mut session.viewer);
    randombytes::randombytes_into(&mut session.host);
    let mut lab = Lab {
        entries: Vec::new(),
        profile,
        probes: AtomicUsize::new(0),
    };
    let mut sockets = [Vec::new(), Vec::new()];
    let mut addresses = [Vec::new(), Vec::new()];
    for (side, role) in [Role::Viewer, Role::Host].into_iter().enumerate() {
        let token = session.token(role, false);
        // Same one-second admission window and signed hbbs as a normal retry.
        let (mut bindings, sources) =
            probe::gather(&policy.server, policy.pk, token, probe::V4, true)
                .await
                .unwrap();
        let expanded = adaptive && !matches!(profile, Profile::Equal(_) | Profile::Skew(_));
        if expanded {
            let _ = discovery::expand(
                &mut bindings,
                &sources,
                true,
                policy.pk,
                token,
                probe::V4,
                3,
                false,
            )
            .await;
        }
        let width = if expanded { discovery::IPV4_LIMIT } else { 2 };
        assert_eq!(bindings.len(), width, "incomplete lab observations");
        for (index, mut candidate) in bindings.into_iter().enumerate() {
            let verified = probe::verify(&policy.pk, &token, &candidate.proof).unwrap();
            assert_eq!(verified, candidate.address);
            assert!(verified.ip().is_loopback());
            addresses[side].push(verified);
            let local = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let remap = matches!(profile, Profile::BothStrictRemap)
                || (matches!(profile, Profile::Remap) && side == 1)
                || (matches!(profile, Profile::ViewerRemap) && side == 0);
            lab.entries.push(Mapping {
                side,
                index,
                internal: local.local_addr().unwrap(),
                public: std::mem::replace(&mut candidate.socket, local),
                remapped: if remap {
                    Some(UdpSocket::bind("127.0.0.1:0").await.unwrap())
                } else {
                    None
                },
                destinations: Mutex::new(Vec::new()),
            });
            if adaptive {
                candidate.width = width;
                candidate.ordinal = index;
            }
            sockets[side].push(candidate);
        }
    }
    execute(lab, sockets, addresses, session, policy.pk).await
}

async fn execute(
    lab: Lab,
    sockets: [Vec<probe::Candidate>; 2],
    addresses: [Vec<SocketAddr>; 2],
    session: Session,
    pk: hbb_common::sodiumoxide::crypto::sign::PublicKey,
) -> (bool, u128, usize) {
    let profile = lab.profile;
    let lab = Arc::new(lab);
    let mut tasks = JoinSet::new();
    for i in 0..lab.entries.len() {
        let state = lab.clone();
        tasks.spawn(async move {
            let m = &state.entries[i];
            if let Some(alt) = &m.remapped {
                tokio::join!(state.forward(m, &m.public), state.forward(m, alt));
            } else {
                state.forward(m, &m.public).await;
            }
        });
    }
    let [v, h] = sockets;
    let [va, ha] = addresses;
    let vk = transport::Identity::new().unwrap();
    let hk = transport::Identity::new().unwrap();
    let (vc, hc) = (vk.certificate(), hk.certificate());
    let start = Instant::now();
    let viewer = transport::race(v, ha, session, Role::Viewer, vk, hc, Default::default(), pk);
    let host = transport::race(h, va, session, Role::Host, hk, vc, Default::default(), pk);
    let delayed_host = async {
        if matches!(profile, Profile::Skew(_)) {
            tokio::time::sleep(Duration::from_millis(170)).await;
        }
        host.await
    };
    let result = tokio::join!(viewer, delayed_host);
    let mut success = false;
    if let (Ok(transport::Link::Direct(mut v)), Ok(transport::Link::Direct(mut h))) = result {
        timeout(Duration::from_secs(2), async {
            h.tx.write_all(b"frame").await.unwrap();
            let mut buf = [0; 5];
            v.rx.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"frame");
            v.tx.write_all(b"input").await.unwrap();
            h.rx.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"input");
        })
        .await
        .unwrap();
        success = true;
    }
    let count = lab.probes.load(Ordering::Relaxed);
    // Two directions, six sockets, eleven rounds, two scheduled packets and
    // two replies per round plus three nominations. QUIC is excluded.
    assert!(count <= 2 * 6 * (11 * 4 + 3));
    (success, start.elapsed().as_millis(), count)
}

#[tokio::test]
#[ignore = "loopback-only signed NAT comparison, use RDMP_NAT_LAB=1 with test-local.sh"]
async fn mapping_lab() {
    if std::env::var("RDMP_NAT_LAB").as_deref() != Ok("1") {
        return;
    }
    use Profile::*;
    let profiles = [
        Stable,
        Restricted,
        Remap,
        ViewerRemap,
        Blocked,
        BothStrictRemap,
    ]
    .into_iter()
    .chain((0..16).map(Cross))
    .chain((0..4).map(Equal))
    .chain((0..4).map(Skew));
    for profile in profiles {
        let started = Instant::now();
        for adaptive in [false, true] {
            let (connected, ms, probes) = trial(adaptive, profile).await;
            println!(
                "LAB {profile:?} mp2={adaptive} connected={connected} ms={ms} probes={probes}"
            );
            let expected = match profile {
                Blocked | BothStrictRemap => false,
                Cross(k) => adaptive || (k / 4 < 2 && k % 4 < 2),
                _ => true,
            };
            assert_eq!(connected, expected, "{profile:?} adaptive={adaptive}");
        }
        // Do not influence a run by exhausting the observer's per-IP quota.
        tokio::time::sleep(Duration::from_millis(640).saturating_sub(started.elapsed())).await;
    }
}

// Replay a monotonic allocator on two privately owned sets of loopback sockets.
// Only the server and endpoints created here can receive test traffic.
async fn consecutive(step: u16) -> [UdpSocket; 5] {
    for _ in 0..32 {
        let first = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let base = first.local_addr().unwrap().port();
        if base < 32768 || base > 65535 - 4 * step {
            continue;
        }
        let mut set = vec![first];
        for i in 1..=4 {
            if let Ok(socket) = UdpSocket::bind(("127.0.0.1", base + i * step)).await {
                set.push(socket);
            }
        }
        if let Ok(sockets) = set.try_into() {
            return sockets;
        }
    }
    panic!("could not reserve five consecutive test sockets");
}

async fn map_observation(monitor: &UdpSocket, public: &UdpSocket, hbbs: SocketAddr) -> SocketAddr {
    let mut buf = [0; 256];
    let mut bound = None;
    for _ in 0..2 {
        let (size, src) = monitor.recv_from(&mut buf).await.unwrap();
        assert_eq!(bound.get_or_insert(src), &src);
        assert!(src.ip().is_loopback() && hbbs.ip().is_loopback());
        public.send_to(&buf[..size], hbbs).await.unwrap();
        let (size, sender) = public.recv_from(&mut buf).await.unwrap();
        assert_eq!(sender, hbbs);
        monitor.send_to(&buf[..size], src).await.unwrap();
    }
    bound.unwrap()
}

async fn sequential_trial(step: u16, one_sided: bool, interrupted: bool, mp3: bool) {
    let policy = test_policy("127.0.0.1", probe::V4);
    let mut session = Session {
        viewer: [0; 32],
        host: [0; 32],
    };
    randombytes::randombytes_into(&mut session.viewer);
    randombytes::randombytes_into(&mut session.host);
    let mut lab = Lab {
        entries: Vec::new(),
        profile: Profile::BothStrictRemap,
        probes: AtomicUsize::new(0),
    };
    let hbbs: SocketAddr = policy.server.parse().unwrap();
    let secondary = SocketAddr::new(hbbs.ip(), hbbs.port() - 1);
    let mut sockets = [Vec::new(), Vec::new()];
    let mut addresses = [Vec::new(), Vec::new()];
    let mut tips = [None; 2];
    let mut guards = Vec::new();
    for (side, role) in [Role::Viewer, Role::Host].into_iter().enumerate() {
        let token = session.token(role, false);
        let [a, b, c, d, e] = consecutive(step).await;
        let primary = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let alt = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let observers = (primary.local_addr().unwrap(), alt.local_addr().unwrap());
        let mut local = Vec::new();
        let (proof, internal) = timeout(Duration::from_secs(2), async {
            tokio::join!(
                super::predict::sample(&mut local, observers, policy.pk, token),
                async {
                    map_observation(&primary, &a, hbbs).await;
                    let src = map_observation(&primary, &b, hbbs).await;
                    assert_eq!(src, map_observation(&alt, &c, secondary).await);
                    src
                }
            )
        })
        .await
        .unwrap();
        let mut candidate = local.remove(0);
        assert_eq!(candidate.address, b.local_addr().unwrap());
        let change = !one_sided || side == 1;
        if change && mp3 {
            let evidence = [candidate.proof.clone(), local[0].proof.clone()];
            tips[side] = super::predict::verify(&policy.pk, token, &evidence, &proof.unwrap());
            assert_eq!(tips[side], Some(d.local_addr().unwrap()));
        }
        guards.extend([a, c]);
        let remapped = if interrupted && side == 1 {
            guards.push(d);
            e
        } else {
            guards.push(e);
            d
        };
        lab.entries.push(Mapping {
            side,
            index: 0,
            internal,
            public: b,
            remapped: change.then_some(remapped),
            destinations: Mutex::new(Vec::new()),
        });
        candidate.width = 1;
        addresses[side].push(candidate.address);
        sockets[side].push(candidate);
    }
    for i in 0..2 {
        super::predict::prioritize(
            &mut sockets[i],
            &addresses[1 - i],
            tips[i].is_some(),
            tips[1 - i],
        );
    }
    let (connected, ms, probes) = execute(lab, sockets, addresses, session, policy.pk).await;
    println!("PREDICTION step={step} one_sided={one_sided} interrupted={interrupted} mp3={mp3} connected={connected} ms={ms} probes={probes}");
    assert_eq!(connected, mp3 && !interrupted);
    assert!(probes <= 2 * (14 * 3 + 3));
}

#[tokio::test]
#[ignore = "loopback-only signed sequential allocation comparison; RDMP_NAT_LAB=2"]
async fn predictable_lab() {
    if std::env::var("RDMP_NAT_LAB").as_deref() != Ok("2") {
        return;
    }
    for (step, single, interrupted) in [
        (1, false, false),
        (2, false, false),
        (1, true, false),
        (1, false, true),
    ] {
        for mp3 in [false, true] {
            sequential_trial(step, single, interrupted, mp3).await;
        }
    }
}
