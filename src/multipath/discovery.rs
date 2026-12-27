//! Signed mapping samples and a bounded socket array for an already authorized peer.
//! Never probe a third-party STUN server, infer a filter from a mapping, or enumerate
//! guessed ports. Keep the successful binding and let the OS select its interface.
use super::probe::{self, Candidate, V4, V6};
use hbb_common::{
    log,
    sodiumoxide::{crypto::sign, randombytes},
    tokio::{
        task::JoinSet,
        time::{timeout, Duration, Instant},
    },
};
use std::net::SocketAddr;

pub(super) const IPV4_LIMIT: usize = 6;
pub(super) const IPV6_LIMIT: usize = 2;
pub(super) const LIMIT: usize = IPV4_LIMIT + IPV6_LIMIT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mapping {
    Unknown,
    Same,
    PortChanged,
    ExitChanged,
}

fn compare(first: SocketAddr, sample: Option<SocketAddr>) -> Mapping {
    match sample {
        None => Mapping::Unknown,
        Some(second) if first.ip() != second.ip() => Mapping::ExitChanged,
        Some(second) if first.port() != second.port() => Mapping::PortChanged,
        Some(_) => Mapping::Same,
    }
}

fn width(mapping: Mapping, attempt: u64) -> usize {
    match (mapping, attempt) {
        (_, 3) => IPV4_LIMIT,
        (Mapping::Same, 4..) => 1,
        (Mapping::PortChanged | Mapping::ExitChanged, 4..) => 3,
        (_, 4..) => 2,
        (Mapping::ExitChanged | Mapping::PortChanged, _) => 4,
        (_, 2) => 3,
        (Mapping::Same, _) => 1,
        _ => 2,
    }
}

// Prefer an independent address from the configured hbbs DNS answer. With just one
// address use the *locally derived* test port, only if encrypted hbbs advertised it.
fn other(first: SocketAddr, addresses: &[SocketAddr], secondary: bool) -> Option<SocketAddr> {
    addresses
        .iter()
        .copied()
        .find(|a| {
            a.is_ipv4()
                && a.ip() != first.ip()
                && a.port() == first.port()
                && probe::routable(a.ip())
        })
        .or_else(|| {
            (secondary && first.port() > 1024)
                .then(|| SocketAddr::new(first.ip(), first.port() - 1))
        })
}

async fn classify(candidate: &Candidate, other: SocketAddr, pk: sign::PublicKey) -> Mapping {
    // The independent challenge cannot be replayed as a session candidate.
    let mut token = [0; 32];
    randombytes::randombytes_into(&mut token);
    let sample = probe::sample(&candidate.socket, other, pk, token, &[150, 240])
        .await
        .ok()
        .flatten()
        .map(|(addr, _)| addr);
    compare(candidate.address, sample)
}

pub(super) async fn expand(
    local: &mut Vec<Candidate>,
    addresses: &[SocketAddr],
    secondary: bool,
    pk: sign::PublicKey,
    token: [u8; 32],
    families: u32,
    attempt: u64,
    background: bool,
) -> Option<(SocketAddr, SocketAddr)> {
    let start = Instant::now();
    let mut mapping = Mapping::Unknown;
    let mut changed = None;
    let mut jobs = JoinSet::new();
    if families & V4 != 0 {
        let first = local.iter().find(|c| c.address.is_ipv4());
        let count = local.iter().filter(|c| c.address.is_ipv4()).count();
        if let Some(primary) = first {
            let alternate = other(primary.observer, addresses, secondary);
            if let Some(other) = alternate {
                mapping = classify(primary, other, pk).await;
                if mapping == Mapping::PortChanged {
                    changed = Some((primary.observer, other));
                }
            }
            let budget = width(mapping, if background { attempt.max(4) } else { attempt });
            for i in count..budget {
                let observer = if i % 2 == 1 && mapping != Mapping::Unknown {
                    alternate.unwrap_or(primary.observer)
                } else {
                    primary.observer
                };
                jobs.spawn(probe::observe(observer, pk, token));
            }
        }
    }
    // DNS may include more than one address. A blocked primary must not suppress
    // the family when the second signed listener is still reachable.
    for family in [V6, V4] {
        if families & family == 0 || local.iter().any(|c| c.address.is_ipv6() == (family == V6)) {
            continue;
        }
        let mut usable = addresses.iter().copied().filter(|addr| {
            addr.is_ipv6() == (family == V6) && probe::routable(addr.ip()) && addr.port() >= 1024
        });
        if let Some(first) = usable.next() {
            if let Some(next) = usable.find(|addr| addr.ip() != first.ip()) {
                jobs.spawn(probe::observe(next, pk, token));
            }
            if secondary && first.port() > 1024 {
                jobs.spawn(probe::observe(
                    SocketAddr::new(first.ip(), first.port() - 1),
                    pk,
                    token,
                ));
            }
        }
    }
    // Losing secondary probes cannot stall the primary session or discard good sockets.
    let _ = timeout(Duration::from_millis(520), async {
        while let Some(result) = jobs.join_next().await {
            if let Ok(Ok(Some(c))) = result {
                if !local.iter().any(|p| p.address == c.address) {
                    local.push(c);
                }
            }
        }
    })
    .await;
    drop(jobs);
    local.sort_by_key(|c| c.address.is_ipv4());
    // Prefer distinct observed egress IPs over additional ports on a single CGNAT.
    if let Some(i) = local.iter().position(|c| c.address.is_ipv4()) {
        if let Some(j) = local
            .iter()
            .position(|c| c.address.is_ipv4() && c.address.ip() != local[i].address.ip())
        {
            local.swap(i + 1, j);
        }
    }
    let v4 = local.iter().filter(|c| c.address.is_ipv4()).count();
    log::debug!(
        "media: MP2 attempt={attempt} mapping={mapping:?} v4={v4} v6={} background={background} expansion_ms={}",
        local.len() - v4,
        start.elapsed().as_millis()
    );
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_change_expands_first_and_never_exceeds_the_wire_budget() {
        let observed = "192.0.2.2:62000".parse().unwrap();
        for (other, expected, n) in [
            (None, Mapping::Unknown, 2),
            (Some(observed), Mapping::Same, 1),
            (
                Some("192.0.2.2:62001".parse().unwrap()),
                Mapping::PortChanged,
                4,
            ),
            (
                Some("192.0.2.3:62000".parse().unwrap()),
                Mapping::ExitChanged,
                4,
            ),
        ] {
            assert_eq!(compare(observed, other), expected);
            assert_eq!(width(expected, 1), n);
            assert!(width(expected, 2) >= n);
            assert_eq!(width(expected, 3), IPV4_LIMIT);
            assert!(width(expected, 4) <= 3);
            assert!(width(expected, u64::MAX) <= 3);
        }
    }

    #[test]
    fn observer_is_configured_or_authenticated_and_never_a_privileged_port() {
        let id = "127.0.0.1:22116".parse().unwrap();
        assert_eq!(other(id, &[id], false), None);
        assert_eq!(
            other(id, &["10.10.0.1:22116".parse().unwrap()], true),
            Some("127.0.0.1:22115".parse().unwrap())
        );
        assert_eq!(other("127.0.0.1:1024".parse().unwrap(), &[], true), None);
        let alternate = "127.0.0.2:22116".parse().unwrap();
        assert_eq!(other(id, &[id, alternate], false), Some(alternate));
    }
}
