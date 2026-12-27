//! First connection, before desktop authentication. This can only select the
//! remote port of the normal KCP socket. No session data crosses this protocol.
use super::{predict, probe};
use base::config::keys;
use hbb_common::{
    bytes::Bytes,
    config::{self, Config},
    initial_probe as wire, log,
    sodiumoxide::{
        crypto::{hash::sha256, sign},
        randombytes::randombytes_into,
    },
    tokio::{
        net::UdpSocket,
        sync::Semaphore,
        time::{timeout, Duration, Instant},
    },
};
use std::{
    net::SocketAddr,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

static WORK: Semaphore = Semaphore::const_new(8);
static SEEN: Mutex<Vec<([u8; 32], Instant)>> = Mutex::new(Vec::new());
pub(crate) const MAGIC: &[u8; 8] = b"\0RDMP04?";

fn key() -> Option<sign::PublicKey> {
    if config::use_ws()
        || Config::is_proxy()
        || crate::is_udp_disabled()
        || !crate::get_udp_punch_enabled()
    {
        return None;
    }
    let server = Config::get_rendezvous_server();
    let key = Config::get_option(keys::OPTION_KEY);
    if server.is_empty() || crate::common::is_public(&server) || key.is_empty() {
        return None;
    }
    crate::common::get_rs_pk(&key)
}

fn challenge(parent: &[u8], partial: &[u8]) -> [u8; 32] {
    sha256::hash(&[b"rdmp4-mapping".as_slice(), parent, partial].concat()).0
}

// A and B are measured on the actual KCP socket against two hbbs ports.
// Only a change of +1 or +2 at high ports justifies the third, fresh socket.
async fn measure(
    socket: &UdpSocket,
    main: SocketAddr,
    pk: sign::PublicKey,
    parent: &[u8],
) -> Option<Bytes> {
    if !main.is_ipv4() || main.port() <= 1024 {
        return None;
    }
    let _slot = WORK.try_acquire().ok()?;
    timeout(Duration::from_millis(720), async {
        let mut out = vec![0; 32];
        randombytes_into(&mut out);
        let second = SocketAddr::new(main.ip(), main.port() - 1);
        let mut first: Option<SocketAddr> = None;
        for addr in [main, second] {
            let (observed, proof) =
                probe::sample(socket, addr, pk, challenge(parent, &out), &[250, 360])
                    .await
                    .ok()??;
            out.extend_from_slice(&proof);
            if let Some(a) = first {
                if a == observed {
                    out.resize(wire::BUNDLE, 0);
                } else {
                    if a.ip() != observed.ip()
                        || a.port() < 32768
                        || !matches!(observed.port().checked_sub(a.port()), Some(1 | 2))
                    {
                        return None;
                    }
                    let c = probe::observe(main, pk, challenge(parent, &out))
                        .await
                        .ok()??;
                    predict::next(a, observed, c.address)?;
                    out.extend_from_slice(&c.proof);
                }
            }
            first = Some(observed);
        }
        Some(Bytes::from(out))
    })
    .await
    .ok()
    .flatten()
}

#[derive(Debug, PartialEq)]
struct Mapping {
    observed: SocketAddr,
    target: SocketAddr,
}

fn mapping(pk: &sign::PublicKey, parent: &[u8], raw: &[u8]) -> Option<Mapping> {
    if raw.len() != wire::BUNDLE {
        return None;
    }
    let read = |i| {
        let start = 32 + i * wire::SAMPLE;
        probe::verify(
            pk,
            &challenge(parent, &raw[..start]),
            &raw[start..start + wire::SAMPLE],
        )
    };
    let observed = read(0usize)?;
    if !observed.is_ipv4() {
        return None;
    }
    let b = read(1)?;
    let target = if observed == b {
        if raw[wire::BUNDLE - wire::SAMPLE..].iter().any(|v| *v != 0) {
            return None;
        }
        observed
    } else {
        predict::next(observed, b, read(2)?)?
    };
    Some(Mapping { observed, target })
}

pub(crate) async fn request(
    socket: &UdpSocket,
    main: SocketAddr,
    licence: &str,
    port: u16,
) -> Option<Bytes> {
    if licence.is_empty() || licence != Config::get_option(keys::OPTION_KEY) {
        return None;
    }
    let pk = key()?;
    let raw = measure(socket, main, pk, &[]).await?;
    (mapping(&pk, &[], &raw)?.observed.port() == port).then_some(raw)
}

pub(crate) struct Invitation {
    pk: sign::PublicKey,
    viewer: Bytes,
    remote: Mapping,
}

fn remember(cache: &mut Vec<([u8; 32], Instant)>, hash: [u8; 32], now: Instant) -> bool {
    cache.retain(|(_, at)| now.saturating_duration_since(*at) < Duration::from_secs(32));
    if cache.len() >= 256 || cache.iter().any(|(h, _)| *h == hash) {
        return false;
    }
    cache.push((hash, now));
    true
}

pub(crate) fn accept(raw: &[u8], route: &[u8], peer: SocketAddr) -> Option<Invitation> {
    if raw.len() != wire::OFFER || !peer.is_ipv4() {
        return None;
    }
    let pk = key()?;
    let time = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let viewer = wire::verify(&pk, time, &Config::get_id(), route, peer.port(), raw)?;
    let remote = mapping(&pk, &[], viewer)?;
    if remote.observed != peer
        || !remember(
            &mut *SEEN.lock().ok()?,
            sha256::hash(viewer).0,
            Instant::now(),
        )
    {
        return None;
    }
    Some(Invitation {
        pk,
        viewer: Bytes::copy_from_slice(viewer),
        remote,
    })
}

impl Invitation {
    pub(crate) async fn answer(
        self,
        socket: &UdpSocket,
        addr: SocketAddr,
    ) -> Option<(Bytes, Plan)> {
        let host = measure(socket, addr, self.pk, &self.viewer).await?;
        let local = mapping(&self.pk, &self.viewer, &host)?;
        let plan = Plan::new(&self.viewer, &host, self.remote, local, false);
        Some((host, plan))
    }
}

pub(crate) struct Plan {
    remote: Mapping,
    changed: bool,
    send: [u8; 40],
    expect: [u8; 40],
}

impl Plan {
    pub(crate) fn received(viewer: &[u8], host: &[u8], peer: SocketAddr) -> Option<Self> {
        if viewer.len() != wire::BUNDLE || host.len() != wire::BUNDLE {
            return None;
        }
        let pk = key()?;
        let remote = mapping(&pk, viewer, host)?;
        if remote.observed != peer {
            return None;
        }
        let local = mapping(&pk, &[], viewer)?;
        Some(Self::new(viewer, host, remote, local, true))
    }

    fn new(viewer: &[u8], host: &[u8], remote: Mapping, local: Mapping, caller: bool) -> Self {
        let marker = |role: bool| {
            let mut packet = [0; 40];
            packet[..8].copy_from_slice(MAGIC);
            packet[8..].copy_from_slice(
                &sha256::hash(&[MAGIC.as_slice(), viewer, host, &[role as u8]].concat()).0,
            );
            packet
        };
        Self {
            changed: remote.observed != remote.target || local.observed != local.target,
            remote,
            send: marker(caller),
            expect: marker(!caller),
        }
    }

    // Never send native KCP to a prediction without a matching return packet.
    // The exact IP, port, direction and both fresh proof bundles must agree.
    pub(crate) async fn open(self, socket: &UdpSocket) -> SocketAddr {
        if !self.changed {
            return self.remote.observed;
        }
        let mut buf = [0; 41];
        for ms in [55, 90, 145, 210] {
            if socket.send_to(&self.send, self.remote.target).await.is_ok() {
                crate::diagnostics::probe(false);
            }
            let result = timeout(Duration::from_millis(ms), async {
                for _ in 0..16 {
                    let Ok((n, from)) = socket.recv_from(&mut buf).await else {
                        continue;
                    };
                    if from == self.remote.target && buf[..n] == self.expect {
                        return true;
                    }
                }
                false
            })
            .await;
            if matches!(result, Ok(true)) {
                let _ = socket.send_to(&self.send, self.remote.target).await;
                crate::diagnostics::probe(true);
                log::debug!("MP4 initial mapping confirmed");
                return self.remote.target;
            }
        }
        self.remote.observed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hbb_common::tokio;

    fn signed(sk: &sign::SecretKey, parent: &[u8], ports: &[u16]) -> Vec<u8> {
        let mut raw = vec![9; 32];
        for port in ports {
            let mut msg = b"\0RDMP01+".to_vec();
            msg.extend_from_slice(&challenge(parent, &raw));
            msg.extend_from_slice(
                &std::net::Ipv4Addr::new(192, 88, 99, 243)
                    .to_ipv6_mapped()
                    .octets(),
            );
            msg.extend_from_slice(&port.to_be_bytes());
            raw.extend_from_slice(&sign::sign(&msg, sk));
        }
        raw.resize(wire::BUNDLE, 0);
        raw
    }

    #[test]
    fn bound_evidence_rejects_substitution_overflow_and_arbitrary_targets() {
        let (pk, sk) = sign::gen_keypair();
        let raw = signed(&sk, b"peer", &[40100, 40102, 40104]);
        assert_eq!(mapping(&pk, b"peer", &raw).unwrap().target.port(), 40106);
        assert!(mapping(&pk, b"other", &raw).is_none());
        for n in 0..raw.len() {
            assert!(mapping(&pk, b"peer", &raw[..n]).is_none());
        }
        for ports in [
            [3000, 3001, 3002],
            [40000, 40001, 40004],
            [41000, 41004, 41008],
            [65533, 65534, 65535],
            [40000, 40000, 40002],
        ] {
            assert!(mapping(&pk, &[], &signed(&sk, &[], &ports)).is_none());
        }
        let stable = signed(&sk, &[], &[40000, 40000]);
        assert_eq!(mapping(&pk, &[], &stable).unwrap().target.port(), 40000);
        let mut different = raw;
        different[55] ^= 1;
        assert!(mapping(&pk, b"peer", &different).is_none());
    }

    #[test]
    fn replay_cache_does_not_evict_fresh_entries() {
        let now = Instant::now();
        let mut cache = Vec::new();
        for n in 0..=255u8 {
            assert!(remember(&mut cache, [n; 32], now));
        }
        assert!(!remember(&mut cache, [9; 32], now));
        assert!(!remember(&mut cache, sha256::hash(b"overflow").0, now));
        assert!(remember(&mut cache, [9; 32], now + Duration::from_secs(33)));
        assert_eq!(cache.len(), 1);
    }

    #[tokio::test]
    async fn reciprocal_port_check_cannot_be_reflected_or_replayed() {
        let a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let pair = |s: &UdpSocket| Mapping {
            observed: "127.0.0.1:1".parse().unwrap(),
            target: s.local_addr().unwrap(),
        };
        let viewer = || Plan::new(b"v", b"h", pair(&b), pair(&a), true);
        let host = Plan::new(b"v", b"h", pair(&a), pair(&b), false);
        let (x, y) = hbb_common::tokio::join!(viewer().open(&a), host.open(&b));
        assert_eq!((x, y), (b.local_addr().unwrap(), a.local_addr().unwrap()));
        let changed = Plan::new(b"new", b"h", pair(&b), pair(&a), true);
        b.send_to(&changed.send, a.local_addr().unwrap())
            .await
            .unwrap();
        assert_eq!(changed.open(&a).await.port(), 1);
    }
}
