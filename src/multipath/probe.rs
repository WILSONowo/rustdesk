//! Gather return-routable endpoints, then punch from the exact sockets that QUIC will use.
use super::{Role, Session};
use hbb_common::{
    bytes::Bytes,
    sodiumoxide::crypto::{hash::sha256, sign},
    tokio::{
        self,
        net::{lookup_host, UdpSocket},
        sync::{Semaphore, SemaphorePermit},
        task::JoinSet,
        time::{timeout, Duration},
    },
    ResultType,
};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

pub(super) const V4: u32 = 1;
pub(super) const V6: u32 = 2;
const MAGIC: &[u8; 8] = b"\0RDMP01?";
const COOKIE: &[u8; 8] = b"\0RDMP01!";
const PROOF: &[u8; 8] = b"\0RDMP01+";

// Stop a burst of sessions from multiplying concurrent UDP socket allocation.
// The guard stays on the socket through nomination and QUIC establishment.
static SOCKETS: Semaphore = Semaphore::const_new(48);

pub(super) struct Candidate {
    pub physical: bool,
    pub observer: SocketAddr,
    pub ordinal: usize,
    pub width: usize,
    pub opening: super::predict::Opening,
    _slot: SemaphorePermit<'static>,
    pub socket: UdpSocket,
    pub proof: Bytes,
    pub address: SocketAddr,
}

pub(super) fn routable(ip: IpAddr) -> bool {
    #[cfg(test)]
    if ip.is_loopback() {
        return true;
    }
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_documentation()
                && a != 0
                && a < 224
                && !(a == 100 && (64..=127).contains(&b))
                && !(a == 198 && (18..=19).contains(&b))
                && !(a == 192 && b == 0 && c == 0)
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            (s[0] & 0xe000) == 0x2000
                && !(s[0] == 0x2001 && (s[1] == 0xdb8 || s[1] < 0x200))
                && s[0] != 0x2002
                && !(s[0] == 0x3fff && s[1] < 0x1000)
        }
    }
}

pub(super) fn verify(pk: &sign::PublicKey, token: &[u8; 32], proof: &[u8]) -> Option<SocketAddr> {
    if proof.len() != 122 {
        return None;
    }
    let msg = sign::verify(proof, pk).ok()?;
    if &msg[..8] != PROOF || &msg[8..40] != token {
        return None;
    }
    let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&msg[40..56]).ok()?);
    let ip = ip
        .to_ipv4_mapped()
        .map(IpAddr::V4)
        .unwrap_or(IpAddr::V6(ip));
    let port = u16::from_be_bytes([msg[56], msg[57]]);
    (port >= 1024 && routable(ip)).then(|| SocketAddr::new(ip, port))
}

pub(super) async fn observe(
    hbbs: SocketAddr,
    pk: sign::PublicKey,
    token: [u8; 32],
) -> ResultType<Option<Candidate>> {
    observe_on(hbbs,pk,token,false).await
}

// Race signed observations. Only the validated socket is retained. Losing
// probes share the global permit budget and are dropped on cancellation.
pub(super) async fn observe_best(hbbs: SocketAddr, pk: sign::PublicKey, token: [u8;32]) -> ResultType<Option<Candidate>> {
    #[cfg(windows)]
    if super::physical::allowed() && routable(hbbs.ip()) && hbbs.port() >= 1024 {
        let system=observe(hbbs,pk,token);
        let hardware=observe_on(hbbs,pk,token,true);
        tokio::pin!(system,hardware);
        return tokio::select! {
            biased;
            result=&mut hardware => match result {
                Ok(Some(c)) if super::physical::allowed()=>Ok(Some(c)),
                _=>system.await,
            },
            result=&mut system => match result {
                Ok(Some(c)) => match timeout(Duration::from_millis(35), &mut hardware).await {
                    Ok(Ok(Some(other))) if super::physical::allowed()=>Ok(Some(other)),
                    _=>Ok(Some(c)),
                },
                _=>hardware.await,
            }
        }
    }
    observe(hbbs,pk,token).await
}

async fn observe_on(hbbs: SocketAddr,pk:sign::PublicKey,token:[u8;32],physical:bool)->ResultType<Option<Candidate>> {
    let slot = SOCKETS.try_acquire()?;
    let socket = UdpSocket::bind(if hbbs.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .await?;
    #[cfg(windows)]
    let socket = if physical {
        let selected = tokio::task::spawn_blocking(move || {
            super::physical::bind(&socket,hbbs.is_ipv6()).then_some(socket)
        }).await?;
        let Some(selected) = selected else { return Ok(None) };
        if !super::physical::allowed() { return Ok(None); }
        selected
    } else {socket};
    let result = sample(&socket, hbbs, pk, token, &[230, 400, 650]).await?;
    Ok(result.map(|(address, proof)| Candidate {
        physical,
        observer: hbbs,
        ordinal: 0,
        width: 0,
        opening: Default::default(),
        _slot: slot,
        socket,
        proof,
        address,
    }))
}

pub(super) async fn sample(
    socket: &UdpSocket,
    hbbs: SocketAddr,
    pk: sign::PublicKey,
    token: [u8; 32],
    delays: &[u64],
) -> ResultType<Option<(SocketAddr, Bytes)>> {
    let mut request = [0u8; 128];
    request[..8].copy_from_slice(MAGIC);
    request[8..40].copy_from_slice(&token);
    let mut reply = [0u8; 256];
    for &delay in delays {
        // A lost reply or a mapping change invalidates the previous cookie.
        request[40..72].fill(0);
        let mut answered = false;
        socket.send_to(&request, hbbs).await?;
        let result = timeout(Duration::from_millis(delay), async {
            // Cap work per retry even if this port receives unsolicited traffic.
            for _ in 0..12 {
                let (n, source) = socket.recv_from(&mut reply).await?;
                if source != hbbs {
                    continue;
                }
                if n == 72 && !answered && &reply[..8] == COOKIE && reply[8..40] == token {
                    answered = true;
                    request[40..72].copy_from_slice(&reply[40..72]);
                    socket.send_to(&request, hbbs).await?;
                } else if let Some(addr) = verify(&pk, &token, &reply[..n]) {
                    if addr.is_ipv4() == hbbs.is_ipv4() {
                        return Ok::<_, std::io::Error>(Some((
                            addr,
                            Bytes::copy_from_slice(&reply[..n]),
                        )));
                    }
                }
            }
            Ok(None)
        })
        .await;
        if let Ok(result) = result {
            if let Some((address, proof)) = result? {
                return Ok(Some((address, proof)));
            }
        }
    }
    Ok(None)
}

pub(super) async fn gather(
    server: &str,
    pk: sign::PublicKey,
    token: [u8; 32],
    families: u32,
    extra: bool,
) -> ResultType<(Vec<Candidate>, Vec<SocketAddr>)> {
    if families == 0 {
        return Ok(Default::default());
    }
    let addresses: Vec<_> = timeout(Duration::from_secs(2), lookup_host(server))
        .await??
        .take(16)
        .collect();
    let mut jobs = JoinSet::new();
    for family in [V6, V4] {
        if families & family == 0 {
            continue;
        }
        let mut usable = addresses
            .iter()
            .copied()
            .filter(|a| a.is_ipv6() == (family == V6) && routable(a.ip()) && a.port() != 0);
        let Some(first) = usable.next() else { continue };
        jobs.spawn(observe_best(first, pk, token));
        if extra {
            // One additional binding per family, preferring a distinct signed observer.
            // Separate ephemeral ports can receive different mappings on a CGNAT.
            let second = usable.find(|addr| *addr != first).unwrap_or(first);
            jobs.spawn(observe(second, pk, token));
        }
    }
    let mut candidates = Vec::with_capacity(4);
    while let Some(result) = jobs.join_next().await {
        match result {
            Ok(Ok(Some(c)))
                if !candidates
                    .iter()
                    .any(|p: &Candidate| p.address == c.address) =>
            {
                candidates.push(c)
            }
            Ok(Ok(_)) => {}
            _ => hbb_common::log::trace!("media: observation unavailable"),
        }
    }
    candidates.sort_by_key(|c| c.address.is_ipv4());
    Ok((candidates, addresses))
}

// Rank both ends identically using the order sent on the encrypted control channel.
// Retry with the cross-pair when a mapping is asymmetric. Prediction, if authorized separately, stays outside this list.
pub(super) fn pairs(
    locals: Vec<Candidate>,
    remotes: &[SocketAddr],
) -> Vec<(Candidate, Vec<SocketAddr>)> {
    let mut indexes = [0usize; 2];
    let mut pairs = Vec::with_capacity(locals.len());
    for local in locals {
        let ipv6 = local.address.is_ipv6();
        let mut targets: Vec<_> = remotes
            .iter()
            .copied()
            .filter(|a| a.is_ipv6() == ipv6)
            .take(if local.width > 0 { local.width } else { 2 })
            .collect();
        if targets.is_empty() {
            continue;
        }
        if local.width > 0 {
            pairs.push((local, targets));
            continue;
        }
        let index = &mut indexes[usize::from(ipv6)];
        let first = *index % targets.len();
        targets.rotate_left(first);
        *index += 1;
        pairs.push((local, targets));
    }
    pairs
}

struct Target {
    addr: SocketAddr,
    send: [u8; 40],
    receive: [u8; 40],
}

fn packet(session: Session, role: Role, from: SocketAddr, to: SocketAddr) -> [u8; 40] {
    tag(session, role, from, to, b"")
}

pub(super) fn tag(
    session: Session,
    role: Role,
    from: SocketAddr,
    to: SocketAddr,
    domain: &[u8],
) -> [u8; 40] {
    // Bind the proof to the specific socket pair. A NAT-rewritten source port may
    // then be learned without confusing a simultaneous probe from another socket.
    let endpoint = |addr: SocketAddr| {
        let mut out = [0u8; 18];
        let ip = match addr.ip() {
            IpAddr::V4(ip) => ip.to_ipv6_mapped(),
            IpAddr::V6(ip) => ip,
        };
        out[..16].copy_from_slice(&ip.octets());
        out[16..].copy_from_slice(&addr.port().to_be_bytes());
        out
    };
    let mut packet = [0u8; 40];
    packet[..8].copy_from_slice(b"\0RDMP01P");
    let tag = sha256::hash(
        &[
            session.token(role, true).as_slice(),
            &endpoint(from),
            &endpoint(to),
            domain,
        ]
        .concat(),
    );
    packet[8..].copy_from_slice(&tag.0);
    packet
}

pub(super) async fn punch(
    local: &Candidate,
    remotes: &[SocketAddr],
    session: Session,
    role: Role,
) -> ResultType<Option<SocketAddr>> {
    if local.width > 0 {
        return super::nominate::punch(local, remotes, session, role).await;
    }
    let targets: Vec<_> = remotes
        .iter()
        .copied()
        .take(2)
        .map(|addr| Target {
            addr,
            send: packet(session, role, local.address, addr),
            receive: packet(session, role.peer(), addr, local.address),
        })
        .collect();
    let mut buf = [0u8; 128];
    for (round, delay) in [35, 55, 90, 145, 235, 380, 615, 850]
        .into_iter()
        .enumerate()
    {
        let count = if round < 3 { 1 } else { 2 };
        for target in targets.iter().take(count) {
            // A per-family route can disappear mid-race. Do not flood logs on network loss.
            if local.socket.send_to(&target.send, target.addr).await.is_ok() {
                crate::diagnostics::probe(false);
            }
        }
        let found = timeout(Duration::from_millis(delay), async {
            for _ in 0..32 {
                let (n, from) = local.socket.recv_from(&mut buf).await?;
                if n != 40 || from.port() < 1024 {
                    continue;
                }
                if let Some(target) = targets
                    .iter()
                    .find(|t| t.addr.ip() == from.ip() && t.receive == buf[..40])
                {
                    return Ok::<_, std::io::Error>(Some((from, target.send)));
                }
            }
            Ok(None)
        })
        .await;
        if let Ok(result) = found {
            if let Some((from, response)) = result? {
                crate::diagnostics::probe(true);
                for _ in 0..3 {
                    local.socket.send_to(&response, from).await?;
                    tokio::task::yield_now().await;
                }
                return Ok(Some(from));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::multipath) async fn candidate() -> Candidate {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        Candidate {
            physical:false,
            observer: socket.local_addr().unwrap(),
            ordinal: 0,
            width: 0,
            opening: Default::default(),
            _slot: SOCKETS.try_acquire().unwrap(),
            address: socket.local_addr().unwrap(),
            socket,
            proof: Bytes::new(),
        }
    }

    #[tokio::test]
    async fn probes_cross_only_signed_pairs_and_learn_remapped_source_ports() {
        let session = Session {
            viewer: [3; 32],
            host: [4; 32],
        };
        let viewer = candidate().await;
        let mut host = candidate().await;
        let unused = candidate().await;
        let before_nat = candidate().await;
        let actual = host.address;
        host.address = before_nat.address;
        let remote = [unused.address, host.address];
        let local = [viewer.address];
        let a = punch(&viewer, &remote, session, Role::Viewer);
        let b = async {
            // Emulate a mapping whose return traffic only becomes available on retry.
            tokio::time::sleep(Duration::from_millis(195)).await;
            punch(&host, &local, session, Role::Host).await
        };
        let (a, b) = tokio::join!(a, b);
        assert_eq!(a.unwrap(), Some(actual));
        assert_eq!(b.unwrap(), Some(viewer.address));
        assert_ne!(
            packet(session, Role::Viewer, viewer.address, unused.address),
            packet(session, Role::Viewer, viewer.address, host.address)
        );
    }

    #[tokio::test]
    async fn socket_pairs_are_bounded_and_start_with_distinct_targets() {
        let a = candidate().await;
        let b = candidate().await;
        let c = candidate().await;
        let targets = [
            a.address,
            b.address,
            c.address,
            "[::1]:32000".parse().unwrap(),
        ];
        let sockets = pairs(vec![candidate().await, candidate().await], &targets);
        assert_eq!(sockets.len(), 2);
        assert_eq!(sockets[0].1, [a.address, b.address]);
        assert_eq!(sockets[1].1, [b.address, a.address]);
    }

    #[tokio::test]
    async fn nomination_finds_a_remapped_cross_pair_past_the_v1_limit() {
        let session = Session {
            viewer: [1; 32],
            host: [8; 32],
        };
        let mut viewer = candidate().await;
        let mut host = candidate().await;
        let unused = candidate().await;
        let before = candidate().await;
        let actual = host.address;
        host.address = before.address;
        host.width = 6;
        host.ordinal = 5;
        viewer.width = 6;
        let mut targets = [unused.address; 6];
        targets[5] = host.address;
        let back = [viewer.address];
        let (v, h) = tokio::join!(
            punch(&viewer, &targets, session, Role::Viewer),
            punch(&host, &back, session, Role::Host),
        );
        assert_eq!(v.unwrap(), Some(actual));
        assert_eq!(h.unwrap(), Some(viewer.address));
    }

    #[tokio::test]
    async fn stale_acks_and_picks_without_a_return_path_cannot_win() {
        let session = Session {
            viewer: [1; 32],
            host: [2; 32],
        };
        let stale = Session {
            viewer: [1; 32],
            host: [3; 32],
        };
        let mut host = candidate().await;
        host.width = 1;
        let viewer = candidate().await;
        let send = |s, kind| tag(s, Role::Viewer, viewer.address, host.address, kind);
        for packet in [send(stale, b"mp2-check"), send(session, b"mp2-pick")] {
            viewer.socket.send_to(&packet, host.address).await.unwrap();
        }
        let back = [viewer.address];
        assert!(timeout(
            Duration::from_millis(85),
            punch(&host, &back, session, Role::Host)
        )
        .await
        .is_err());
        let mut buf = [0; 64];
        while let Ok((n, _)) = viewer.socket.try_recv_from(&mut buf) {
            assert_eq!(
                buf[..n],
                tag(
                    session,
                    Role::Host,
                    host.address,
                    viewer.address,
                    b"mp2-check"
                )
            );
        }
    }

    #[test]
    fn proof_is_session_bound_and_rejects_private_fake_and_special_addresses() {
        let (pk, sk) = sign::gen_keypair();
        let mut msg = [0u8; 58];
        msg[..8].copy_from_slice(PROOF);
        msg[8..40].fill(1);
        msg[56..].copy_from_slice(&23000u16.to_be_bytes());
        for ip in [
            "1.1.1.1",
            "2606:4700:4700::1111",
            "10.0.0.1",
            "100.64.0.1",
            "198.18.1.1",
            "fc00::1",
            "fe80::1",
            "ff02::1",
            "192.0.2.1",
        ] {
            let addr: IpAddr = ip.parse().unwrap();
            let full = match addr {
                IpAddr::V4(v) => v.to_ipv6_mapped(),
                IpAddr::V6(v) => v,
            };
            msg[40..56].copy_from_slice(&full.octets());
            let proof = sign::sign(&msg, &sk);
            assert_eq!(
                verify(&pk, &[1; 32], &proof).is_some(),
                ip == "1.1.1.1" || ip.ends_with("::1111")
            );
            assert!(verify(&pk, &[2; 32], &proof).is_none());
        }
    }
}
