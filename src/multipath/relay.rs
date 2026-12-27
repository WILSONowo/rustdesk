//! A second, media-only hbbr pair. Never resolve, dial or trust an address supplied
//! by a peer. Only the intersection of two authenticated directories is eligible.
use super::{negotiate::Policy, probe, quic_relay, Session};
use hbb_common::{
    anyhow::{anyhow, ensure},
    bytes::Bytes,
    bytes_codec::BytesCodec,
    config::RELAY_PORT,
    futures::SinkExt,
    protobuf::Message as _,
    rendezvous_proto::{MediaRelays, RendezvousMessage, RequestRelay},
    socket_client::check_port,
    sodiumoxide::crypto::{hash::sha256, sign},
    tokio::{
        net::{lookup_host, TcpStream},
        time::{timeout, Duration},
    },
    tokio_util::codec::Framed,
    uuid::Uuid,
    ResultType, Stream,
};
use std::net::SocketAddr;

pub(super) const ALTERNATE: u32 = 10;
pub(super) const LIMIT: usize = 3;

pub(super) fn normalize(node: &str) -> Option<String> {
    if node.is_empty() || node.len() > 255 || !node.is_ascii() {
        return None;
    }
    let target = check_port(node.to_ascii_lowercase(), RELAY_PORT);
    if let Ok(addr) = target.parse::<SocketAddr>() {
        return (addr.port() >= 1024 && probe::routable(addr.ip()) && !target.contains('%'))
            .then(|| addr.to_string());
    }
    let (host, port) = target.rsplit_once(':')?;
    let port: u16 = port.parse().ok()?;
    if port < 1024
        || host.len() > 253
        || !host.contains('.')
        || !host.bytes().any(|b| b.is_ascii_alphabetic())
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    Some(format!("{host}:{port}"))
}

#[derive(Default)]
pub(super) struct Directory {
    pub nodes: Vec<String>,
    pub backup_control: bool,
    pub secondary_probe: bool,
    pub predictable_nat: bool,
    pub bbr: bool,
    pub frame_streams: bool,
    pub reseek: bool,
    pub quic: quic_relay::Offer,
}

async fn query(policy: &Policy, pair: Option<&[u8; 64]>) -> ResultType<Directory> {
    let socket = TcpStream::connect(&policy.server).await?;
    socket.set_nodelay(true)?;
    let addr = socket.local_addr()?;
    let mut stream = Stream::from(socket, addr);
    stream.set_max_packet_length(4096);
    crate::common::secure_tcp_required(&mut stream, &crate::common::encode64(policy.pk.0)).await?;
    ensure!(stream.is_secured(), "no directory security");
    let mut request = RendezvousMessage::new();
    request.set_media_relays(MediaRelays {
        version: 1,
        quic_pair: pair
            .map(|keys| Bytes::copy_from_slice(keys))
            .unwrap_or_default(),
        ..Default::default()
    });
    stream.send(&request).await?;
    let bytes = stream
        .next()
        .await
        .ok_or_else(|| anyhow!("no directory reply"))??;
    let reply = RendezvousMessage::parse_from_bytes(&bytes)?.take_media_relays();
    ensure!(
        reply.version == 1 && reply.nodes.len() <= LIMIT,
        "invalid relay directory"
    );
    let mut directory = Directory {
        nodes: Vec::with_capacity(LIMIT),
        quic: Default::default(),
        backup_control: reply.backup_control,
        secondary_probe: reply.secondary_probe,
        bbr: reply.bbr,
        frame_streams: reply.frame_streams,
        reseek: reply.reseek,
        predictable_nat: reply.secondary_probe && reply.predictable_nat,
    };
    // An explicit relay address takes precedence over dynamic relay choices.
    if !policy.fixed_relay.is_empty()
        || !hbb_common::config::Config::get_option("relay-server").is_empty()
    {
        return Ok(directory);
    }
    directory.quic =
        quic_relay::Offer::verified(&reply.quic_nodes, &reply.quic_ticket, pair, &policy.pk)
            .unwrap_or_default();
    let primary = policy.primary.as_deref().and_then(normalize);
    let nodes = &mut directory.nodes;
    for name in reply.nodes.iter().filter_map(|s| normalize(s)) {
        if Some(&name) != primary.as_ref() && !nodes.contains(&name) {
            nodes.push(name);
        }
    }
    Ok(directory)
}

pub(super) async fn directory(policy: &Policy, pair: Option<&[u8; 64]>) -> Directory {
    match timeout(Duration::from_millis(1500), query(policy, pair)).await {
        Ok(Ok(nodes)) => nodes,
        _ => Directory::default(),
    }
}

pub(super) fn common(mut local: Vec<String>, remote: &[String]) -> Vec<String> {
    local.retain(|s| remote.contains(s));
    local.sort_unstable();
    local.dedup();
    local.truncate(2);
    local
}

fn pairing(session: Session, node: &str) -> String {
    // Never reuse the primary UUID, even when names alias the same listener.
    let digest = sha256::hash(
        &[
            b"rd-mp-v1-relay".as_slice(),
            &session.viewer,
            &session.host,
            node.as_bytes(),
        ]
        .concat(),
    );
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest.0[..16]);
    Uuid::from_bytes(bytes).to_string()
}

pub(super) async fn dial(
    node: &str,
    pk: sign::PublicKey,
    session: Session,
) -> ResultType<TcpStream> {
    // Pin the resolved socket address used by connect, including after a DNS change.
    // One connection per node and peer, so parallel address races cannot self-pair.
    let targets: Vec<_> = lookup_host(node)
        .await?
        .filter(|addr| addr.port() >= 1024 && probe::routable(addr.ip()))
        .take(4)
        .collect();
    let mut connected = None;
    for target in targets {
        if let Ok(Ok(socket)) =
            timeout(Duration::from_millis(800), TcpStream::connect(target)).await
        {
            connected = Some(socket);
            break;
        }
    }
    let socket = connected.ok_or_else(|| anyhow!("no available media relay"))?;
    socket.set_nodelay(true)?;
    let mut request = RendezvousMessage::new();
    request.set_request_relay(RequestRelay {
        uuid: pairing(session, node),
        licence_key: crate::common::encode64(pk.0),
        ..Default::default()
    });
    let mut stream = Framed::new(socket, BytesCodec::new());
    stream.send(Bytes::from(request.write_to_bytes()?)).await?;
    Ok(stream.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hbb_common::tokio;

    #[test]
    fn peer_cannot_redirect_or_reuse_primary_pair() {
        for bad in [
            "user@node.example",
            "10.2.0.1",
            "localhost",
            "198.18.0.1:21117",
            "::ffff:192.168.0.1",
            "relay.example:22",
            "server.example/pair",
            "foo.example:1234\n",
            "test..example",
            "1.2.3.4:99999",
            "[fe80::1%2]:21117",
        ] {
            assert!(normalize(bad).is_none(), "{bad:?}");
        }
        assert_eq!(
            normalize("Relay.EXAMPLE").as_deref(),
            Some("relay.example:21117")
        );
        let nodes = common(
            vec!["one".into(), "two".into()],
            &["one".into(), "untrusted".into()],
        );
        assert_eq!(nodes, ["one"]);
        let mut session = Session {
            viewer: [1; 32],
            host: [2; 32],
        };
        let tag = pairing(session, "one");
        assert_ne!(tag, pairing(session, "two"));
        session.host[1] = 3;
        assert_ne!(tag, pairing(session, "one"));
    }

    #[tokio::test]
    #[ignore = "requires hbbs with the local QA directory enabled"]
    async fn encrypted_directory_excludes_primary() {
        let mut policy = super::super::test_policy("127.0.0.1", 3);
        policy.primary = Some("127.0.0.1:26327".into());
        let reply = query(&policy, None).await.unwrap();
        assert_eq!(reply.nodes, ["127.0.0.1:26337"]);
        if std::env::var("RDMP_SECONDARY_TEST").is_ok() {
            assert!(reply.secondary_probe);
            assert!(reply.predictable_nat);
            assert!(reply.bbr);
            assert!(reply.frame_streams);
            assert!(reply.reseek);
        }
    }
}
