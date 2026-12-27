//! A single reciprocal first contact for predictable, destination-dependent IPv4 NAT.
//! Shared arithmetic with the signed KCP opening. No peer-selected port list.
use super::probe::{self, Candidate};
use hbb_common::{
    bytes::Bytes,
    sodiumoxide::crypto::{hash::sha256, sign},
    tokio::time::{timeout, Duration},
};
use std::net::SocketAddr;

#[derive(Clone, Copy, Default)]
pub(super) enum Opening {
    #[default]
    Normal,
    First(SocketAddr),
    Stagger,
}

pub(super) fn next(a: SocketAddr, b: SocketAddr, c: SocketAddr) -> Option<SocketAddr> {
    if !a.is_ipv4() || a.ip() != b.ip() || a.ip() != c.ip() || a.port() < 32768 {
        return None;
    }
    let step = b.port().checked_sub(a.port())?;
    if !matches!(step, 1 | 2) || b.port().checked_add(step)? != c.port() {
        return None;
    }
    Some(SocketAddr::new(a.ip(), c.port().checked_add(step)?))
}

// The third sample is useful only with these two normal proofs in this order.
// It must not be usable as a regular candidate or in the opposite direction.
fn challenge(token: &[u8; 32], a: &Bytes, b: &Bytes) -> [u8; 32] {
    sha256::hash(&[b"rdmp3-final".as_slice(), token, a, b].concat()).0
}

pub(super) async fn sample(
    local: &mut Vec<Candidate>,
    observers: (SocketAddr, SocketAddr),
    pk: sign::PublicKey,
    token: [u8; 32],
) -> Option<Bytes> {
    let (first, other) = observers;
    if first == other
        || !first.is_ipv4()
        || !other.is_ipv4()
        || local.iter().filter(|c| c.address.is_ipv4()).count() > super::discovery::IPV4_LIMIT - 2
    {
        return None;
    }
    // Finish concurrent observations before probing serially. Reuse B for the
    // last observation and the first outgoing packet to the authenticated peer.
    timeout(Duration::from_millis(850), async {
        let a = probe::observe(first, pk, token).await.ok()??;
        let b = probe::observe(first, pk, token).await.ok()??;
        if a.address.ip() != b.address.ip()
            || a.address.port() < 32768
            || !matches!(b.address.port().checked_sub(a.address.port()), Some(1 | 2))
            || local
                .iter()
                .any(|c| c.address == a.address || c.address == b.address)
        {
            return None;
        }
        let proof_token = challenge(&token, &a.proof, &b.proof);
        let (last, proof) = probe::sample(&b.socket, other, pk, proof_token, &[160, 240])
            .await
            .ok()??;
        let predicted = next(a.address, b.address, last)?;
        if local
            .iter()
            .any(|c| c.address == predicted || c.address == last)
        {
            return None;
        }
        let position = local.iter().take_while(|c| c.address.is_ipv6()).count();
        local.insert(position, a);
        local.insert(position, b);
        Some(proof)
    })
    .await
    .ok()
    .flatten()
}

pub(super) fn verify(
    pk: &sign::PublicKey,
    token: [u8; 32],
    proofs: &[Bytes],
    final_proof: &[u8],
) -> Option<SocketAddr> {
    if final_proof.len() != 122 {
        return None;
    }
    let mut ipv4 = proofs.iter().filter_map(|p| {
        probe::verify(pk, &token, p)
            .filter(SocketAddr::is_ipv4)
            .map(|v| (v, p))
    });
    let (b, proof_b) = ipv4.next()?;
    let (a, proof_a) = ipv4.next()?;
    let c = probe::verify(pk, &challenge(&token, proof_a, proof_b), final_proof)?;
    let target = next(a, b, c)?;
    (!ipv4.any(|(addr, _)| addr == target || addr == c)).then_some(target)
}

pub(super) fn prioritize(
    local: &mut [Candidate],
    remote: &[SocketAddr],
    own_prediction: bool,
    peer_prediction: Option<SocketAddr>,
) {
    if !own_prediction && peer_prediction.is_none() {
        return;
    }
    let Some(first) = remote.iter().find(|a| a.is_ipv4()) else {
        return;
    };
    let target = peer_prediction.unwrap_or(*first);
    if target.ip() != first.ip() {
        return;
    }
    let mut opening = Opening::First(target);
    for c in local.iter_mut().filter(|c| c.address.is_ipv4()) {
        c.opening = opening;
        opening = Opening::Stagger;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_prediction_only_for_consistent_signed_public_endpoints() {
        let (pk, sk) = sign::gen_keypair();
        let make = |token: [u8; 32], ip: [u8; 4], port: u16| {
            let mut body = Vec::from(b"\0RDMP01+".as_slice());
            body.extend_from_slice(&token);
            body.extend_from_slice(&std::net::Ipv4Addr::from(ip).to_ipv6_mapped().octets());
            body.extend_from_slice(&port.to_be_bytes());
            Bytes::from(sign::sign(&body, &sk))
        };
        let ip = [192, 88, 99, 1];
        let token = [7; 32];
        let a = make(token, ip, 44000);
        let b = make(token, ip, 44002);
        let t = challenge(&token, &a, &b);
        let c = make(t, ip, 44004);
        let pair = [b, a];
        assert_eq!(verify(&pk, token, &pair, &c).unwrap().port(), 44006);
        assert!(verify(&pk, [8; 32], &pair, &c).is_none());
        assert!(verify(&pk, token, &pair, &make(t, ip, 44003)).is_none());
        assert!(verify(&pk, token, &pair, &make(t, [192, 88, 99, 2], 44004)).is_none());
        let addr = |p| SocketAddr::from((ip, p));
        assert!(next(addr(65533), addr(65534), addr(65535)).is_none());
        assert!(next(addr(1023), addr(1024), addr(1025)).is_none());
        assert!(next(addr(43000), addr(43003), addr(43006)).is_none());
    }
}
