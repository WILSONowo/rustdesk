//! Pair a single UDP socket with a trusted directory node. The relay has
//! no QUIC key material; the normal end-to-end certificate pins still apply.
use super::{probe, relay};
use hbb_common::{
    anyhow::{anyhow, bail, ensure},
    bytes::Bytes,
    quic_relay as wire,
    sodiumoxide::crypto::{hash::sha256, sign},
    tokio::{
        net::{lookup_host, UdpSocket},
        sync::Semaphore,
        time::{timeout, Duration},
    },
    ResultType,
};
use std::net::SocketAddr;

static OPENING: Semaphore = Semaphore::const_new(16);
pub(super) const FAMILY: u32 = 11;

pub(super) struct Identity(sign::PublicKey, sign::SecretKey);

impl Identity {
    pub fn new() -> Self {
        let (pk, sk) = sign::gen_keypair();
        Self(pk, sk)
    }

    pub fn public(&self) -> Bytes {
        Bytes::copy_from_slice(&self.0 .0)
    }

    pub fn binding(&self, peer: &[u8]) -> Option<wire::Pair> {
        if peer.len() != 32 {
            return None;
        }
        let mut pair = [0; 64];
        pair[..32].copy_from_slice(&self.0 .0);
        pair[32..].copy_from_slice(peer);
        wire::pair(&pair)
    }
}

fn node_id(node: &str) -> Bytes {
    Bytes::copy_from_slice(&sha256::hash(node.as_bytes()).0[..16])
}

#[derive(Default)]
pub(super) struct Offer {
    ticket: Bytes,
    nodes: Vec<String>,
}

impl Offer {
    pub fn verified(
        nodes: &[String],
        ticket: &Bytes,
        pair: Option<&wire::Pair>,
        pk: &sign::PublicKey,
    ) -> Option<Self> {
        let pair = pair?;
        if nodes.len() > relay::LIMIT || wire::open(ticket, pk)?.1 != *pair {
            return None;
        }
        let mut nodes: Vec<_> = nodes.iter().filter_map(|s| relay::normalize(s)).collect();
        nodes.sort_unstable();
        nodes.dedup();
        Some(Self {
            ticket: ticket.clone(),
            nodes,
        })
    }

    pub fn ids(&self) -> Vec<Bytes> {
        self.nodes.iter().map(|s| node_id(s)).collect()
    }

    pub fn select(self, peer: &[Bytes], id: Identity, attempt: u64, families: u32) -> Option<Path> {
        let nodes: Vec<_> = self
            .nodes
            .into_iter()
            .filter(|n| peer.contains(&node_id(n)))
            .collect();
        if nodes.is_empty() {
            return None;
        }
        let index = (attempt.saturating_sub(1) % nodes.len() as u64) as usize;
        Some(Path {
            slot: (index + 1).min(255) as u32,
            node: nodes.get(index)?.clone(),
            ticket: self.ticket,
            id,
            families,
        })
    }
}

pub(super) struct Path {
    pub slot: u32,
    node: String,
    ticket: Bytes,
    id: Identity,
    families: u32,
}

fn permitted(addr: SocketAddr, families: u32) -> bool {
    let family = if addr.is_ipv4() { probe::V4 } else { probe::V6 };
    families & family != 0 && addr.port() >= 1024 && probe::routable(addr.ip())
}

impl Path {
    pub async fn pair(self) -> ResultType<(UdpSocket, SocketAddr)> {
        let _slot = OPENING.try_acquire()?;
        ensure!(
            self.ticket.len() == wire::TICKET_LEN,
            "invalid relay ticket"
        );
        let digest = sha256::hash(&self.ticket).0;
        let mut hello = [0; wire::JOIN_LEN];
        hello[..8].copy_from_slice(wire::JOIN);
        hello[8..wire::COOKIE_OFFSET].copy_from_slice(&self.ticket);
        let mut targets = Vec::with_capacity(2);
        // Use at most one address of each permitted family. Only commit a
        // signed response to one of them, avoiding ambiguous double pairing.
        for addr in lookup_host(&self.node).await?.take(16) {
            if permitted(addr, self.families)
                && !targets
                    .iter()
                    .any(|other: &SocketAddr| other.is_ipv4() == addr.is_ipv4())
            {
                targets.push(addr);
            }
        }
        for addr in targets {
            // Only repeat cookie probes. Never sign a JOIN on two different paths.
            for physical in [true,false] {
                if physical && !super::physical::allowed() {continue}
                let Ok(socket) = UdpSocket::bind(if addr.is_ipv4() {
                    "0.0.0.0:0"
                } else {
                    "[::]:0"
                })
                .await
                else {
                    continue;
                };
                let socket = if physical {
                    let Ok(Some(s)) = hbb_common::tokio::task::spawn_blocking(move ||
                        super::physical::bind(&socket,addr.is_ipv6()).then_some(socket)).await else {continue};
                    if !super::physical::allowed() {continue}
                    s
                } else { socket };
                let mut reply = [0; 128];
                for &delay in if physical { &[140u64][..] } else { &[240,380][..] } {
                    if socket.send_to(&hello, addr).await.is_err() {
                        break;
                    }
                    let Ok(Ok(cookie)) = timeout(
                        Duration::from_millis(delay),
                        receive(&socket, addr, wire::COOKIE, &digest, &mut reply),
                    )
                    .await
                    else {
                        continue;
                    };
                    if physical && !super::physical::allowed(){break}
                    hello[wire::COOKIE_OFFSET..wire::SIG_OFFSET].copy_from_slice(cookie);
                    let proof = sign::sign_detached(&hello[..wire::SIG_OFFSET], &self.id.1);
                    hello[wire::SIG_OFFSET..].copy_from_slice(&proof.to_bytes());
                    for wait in [180, 230, 310, 440, 650, 850] {
                        socket.send_to(&hello, addr).await?;
                        if let Ok(Ok(_)) = timeout(
                            Duration::from_millis(wait),
                            receive(&socket, addr, wire::READY, &digest, &mut reply),
                        )
                        .await
                        {
                            return Ok((socket, addr));
                        }
                    }
                    bail!("QUIC relay partner unavailable");
                }
            }
        }
        Err(anyhow!("QUIC relay unreachable"))
    }
}

async fn receive<'a>(
    socket: &UdpSocket,
    addr: SocketAddr,
    kind: &[u8; 8],
    digest: &[u8; 32],
    buf: &'a mut [u8],
) -> ResultType<&'a [u8]> {
    let size = if kind == wire::READY { 40 } else { 72 };
    for _ in 0..16 {
        let (len, src) = socket.recv_from(buf).await?;
        if src == addr && len == size && buf.starts_with(kind) && &buf[8..40] == digest {
            return Ok(&buf[40..len]);
        }
    }
    bail!("unrelated relay datagrams")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_is_local_and_bound_to_both_ephemeral_keys() {
        let id = Identity::new();
        assert!(id.binding(&id.public()).is_none());
        assert!(id.binding(&[0; 32]).is_none());
        let peer = Identity::new();
        let keys = id.binding(&peer.public()).unwrap();
        let (pk, sk) = sign::gen_keypair();
        let body = [wire::TICKET.as_slice(), &[0; 8], &keys].concat();
        let ticket = Bytes::from(sign::sign(&body, &sk));
        let nodes = vec!["safe.example:22117".to_owned(), "10.0.0.2:443".to_owned()];
        assert!(
            Offer::verified(&nodes, &ticket, peer.binding(&id.public()).as_ref(), &pk).is_none()
        );
        let offer = Offer::verified(&nodes, &ticket, Some(&keys), &pk).unwrap();
        assert_eq!(offer.ids(), vec![node_id("safe.example:22117")]);
        assert!(offer
            .select(&[node_id("elsewhere.example:22117")], id, 1, probe::V4)
            .is_none());
        let target = "192.88.99.1:22117".parse().unwrap();
        assert!(!permitted(target, probe::V6));
        assert!(permitted(target, probe::V4));
        assert!(!permitted("10.10.0.1:22117".parse().unwrap(), probe::V4));
        assert!(!permitted("192.88.99.1:22".parse().unwrap(), probe::V4));
    }
}
