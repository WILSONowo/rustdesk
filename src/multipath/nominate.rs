//! Reciprocal, paced matching of signed endpoints. A host responds on its socket
//! until a viewer nominates that exact pair. Two crossed initial packets must not
//! cause opposite sides to commit to unrelated sockets.
use super::{
    discovery,
    predict::Opening,
    probe::{tag, Candidate},
    Role, Session,
};
use hbb_common::{
    anyhow::ensure,
    tokio::{
        self,
        time::{timeout, Duration},
    },
    ResultType,
};
use std::net::SocketAddr;

const DELAYS: [u64; 11] = [40, 60, 80, 100, 120, 160, 200, 260, 320, 420, 550];
const QUERY: &[u8] = b"mp2-check";
const ACK: &[u8] = b"mp2-ack";
const PICK: &[u8] = b"mp2-pick";

struct Pair {
    address: SocketAddr,
    query: [u8; 40],
    expected: [u8; 40],
    response: [u8; 40],
    confirmation: [u8; 40],
    replied: Option<SocketAddr>,
}

// Reciprocal diagonals cover a rectangular array in max(rows, columns) steps.
// Repeat the diagonal as a second choice so that lost or skewed bursts can recover.
fn targets(role: Role, index: usize, width: usize, round: usize) -> [usize; 2] {
    let shift = round % width;
    let offset = if role == Role::Viewer {
        shift
    } else {
        width - shift
    };
    // Eleven rounds cover the six-wide array only once at shift five.
    // Spend the final repeated diagonal on that pair. Preserve both the
    // packet budget and the original retry deadlines for every width.
    let fallback = if width == discovery::IPV4_LIMIT && round + 1 == DELAYS.len() {
        match role {
            Role::Viewer => (index + width - 1) % width,
            Role::Host => (index + 1) % width,
        }
    } else {
        index
    };
    [(index + offset) % width, fallback]
}

pub(super) async fn punch(
    local: &Candidate,
    remotes: &[SocketAddr],
    session: Session,
    role: Role,
) -> ResultType<Option<SocketAddr>> {
    ensure!(
        (1..=discovery::IPV4_LIMIT).contains(&local.width)
            && local.ordinal < local.width
            && !remotes.is_empty()
            && remotes.len() <= local.width,
        "invalid probe dimensions"
    );
    let viewer = role == Role::Viewer;
    let mut pairs: Vec<_> = remotes
        .iter()
        .copied()
        .map(|address| {
            let send = |purpose| tag(session, role, local.address, address, purpose);
            let receive = |purpose| tag(session, role.peer(), address, local.address, purpose);
            Pair {
                address,
                query: send(QUERY),
                expected: receive(QUERY),
                response: send(if viewer { PICK } else { ACK }),
                confirmation: receive(if viewer { ACK } else { PICK }),
                replied: None,
            }
        })
        .collect();
    let mut buf = [0u8; 64];
    // Only the leading binding can consume the predicted mapping. Give that
    // pair a head start before allowing the rest of the IPv4 array to transmit.
    let first = match local.opening {
        Opening::First(addr) if addr.ip() == pairs[0].address.ip() => Some(addr),
        Opening::Stagger => {
            tokio::time::sleep(Duration::from_millis(160)).await;
            None
        }
        _ => None,
    };
    let early = [55, 85, 110];
    let prefix = if first.is_some() { early.len() } else { 0 };
    for (i, delay) in early[..prefix].iter().chain(&DELAYS).copied().enumerate() {
        let [chosen, backup] = if i < prefix {
            [0, 0]
        } else {
            targets(role, local.ordinal, local.width, i - prefix)
        };
        for idx in [chosen, backup]
            .into_iter()
            .take(if chosen == backup { 1 } else { 2 })
        {
            if let Some(pair) = pairs.get(idx) {
                let target = first.filter(|_| i < prefix).unwrap_or(pair.address);
                if let Err(e) = local.socket.send_to(&pair.query, target).await {
                    hbb_common::log::trace!("MP2 candidate unavailable: {e}");
                }
            }
        }
        let receive = async {
            let mut replies = 0u8;
            for _ in 0..32 {
                let (n, from) = local.socket.recv_from(&mut buf).await?;
                if n != 40 || from.port() < 1024 {
                    continue;
                }
                for (i, pair) in pairs.iter_mut().enumerate() {
                    // The observed source port may change. The signed IP, exact pair,
                    // role, phase and per-attempt secret must still match.
                    if pair.address.ip() != from.ip() {
                        continue;
                    }
                    if pair.confirmation == buf[..40] {
                        if viewer {
                            for _ in 0..3 {
                                local.socket.send_to(&pair.response, from).await?;
                                tokio::task::yield_now().await;
                            }
                        } else if pair.replied != Some(from) {
                            continue;
                        }
                        return Ok::<_, std::io::Error>(Some(from));
                    }
                    if pair.expected == buf[..40]
                        && replies & (1 << i) == 0
                        && replies.count_ones() < 2
                    {
                        // A host check exposes an outbound mapping. Return a real
                        // viewer check there and wait for the matching acknowledgement.
                        let reply = if viewer { &pair.query } else { &pair.response };
                        local.socket.send_to(reply, from).await?;
                        pair.replied = Some(from);
                        replies |= 1 << i;
                        break;
                    }
                }
            }
            Ok(None)
        };
        if let Ok(result) = timeout(Duration::from_millis(delay), receive).await {
            if let Some(addr) = result? {
                return Ok(Some(addr));
            }
            // Unrelated input never accelerates the transmit schedule.
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pair_has_a_reciprocal_retry_without_extra_packets() {
        for width in 1..=discovery::IPV4_LIMIT {
            for i in 0..width {
                for j in 0..width {
                    let count = (0..DELAYS.len())
                        .filter(|&round| {
                            targets(Role::Viewer, i, width, round).contains(&j)
                                && targets(Role::Host, j, width, round).contains(&i)
                        })
                        .count();
                    assert!(count >= 2, "width={width} i={i} j={j}");
                }
                for role in [Role::Viewer, Role::Host] {
                    for round in 0..DELAYS.len() {
                        let [a, b] = targets(role, i, width, round);
                        assert_eq!(a == b, round % width == 0);
                    }
                }
            }
        }
    }

    #[test]
    fn all_signed_pairs_have_a_reciprocal_round_even_for_unequal_arrays() {
        for rows in 1..=6 {
            for cols in 1..=6 {
                let width = rows.max(cols);
                for i in 0..rows {
                    for j in 0..cols {
                        assert!((0..width).any(|r| {
                            targets(Role::Viewer, i, width, r)[0] == j
                                && targets(Role::Host, j, width, r)[0] == i
                        }));
                    }
                }
            }
        }
    }
}
