//! An authenticated connection per session. Control copies retain their original RustDesk encryption.
use super::{probe, quic_relay, relay, Role, Session};
use hbb_common::{
    anyhow::{anyhow, ensure},
    bytes::Bytes,
    sodiumoxide::crypto::sign,
    tokio::{
        self,
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
        task::JoinSet,
        time::{timeout, Duration},
    },
    ResultType,
};
use quinn::{
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    Connection, Endpoint, RecvStream, SendStream, TransportConfig,
};
use rustls::{
    crypto::ring,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    server::WebPkiClientVerifier,
    RootCertStore,
};
use std::{net::SocketAddr, sync::Arc};
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};

const NAME: &str = "media.rustdesk.invalid";
const ALPN: &[u8] = b"rd-video-v1";
const PREFACE: &[u8; 8] = b"RDVIDEO1";
const MAX_CERT: usize = 1024;
const MAX_BUFFERED: u64 = 2 * 1024 * 1024;

// Bound unsent video as the congestion window contracts. Quinn still controls
// pacing and the bytes actually in flight. Allow headroom for intra frames.
pub(super) fn send_window(cwnd: u64) -> u64 {
    cwnd.saturating_mul(3).clamp(96 * 1024, MAX_BUFFERED)
}

pub(super) struct Identity(rcgen::CertifiedKey);

impl Identity {
    pub fn new() -> ResultType<Self> {
        Ok(Self(rcgen::generate_simple_self_signed(vec![
            NAME.to_owned()
        ])?))
    }

    pub fn certificate(&self) -> Bytes {
        Bytes::copy_from_slice(self.0.cert.der())
    }

    fn config(&self, role: Role, peer: &Bytes, bbr: bool, relayed: bool, primary: bool) -> ResultType<Settings> {
        let alpn: &[u8] = if primary { b"rd-initial-v1" } else { ALPN };
        ensure!(
            (128..=MAX_CERT).contains(&peer.len()),
            "invalid media certificate size"
        );
        let provider = Arc::new(ring::default_provider());
        let certs = vec![self.0.cert.der().clone()];
        let key = PrivatePkcs8KeyDer::from(self.0.key_pair.serialize_der());
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(peer.to_vec()))?;
        let mut transport = TransportConfig::default();
        if primary || relayed {
            transport.keep_alive_interval(Some(Duration::from_secs(2)));
        }
        if relayed {
            // Both relay legs must carry a full QUIC Initial. Keep payloads
            // at the protocol minimum instead of probing the two-hop PMTU.
            transport.mtu_discovery_config(None);
        }
        if bbr {
            // Retain Quinn pacing, loss detection, path MTU and send limits.
            transport
                .congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
        }
        hbb_common::log::debug!(
            "media: QUIC congestion={}",
            if bbr { "bbr" } else { "cubic" }
        );
        transport
            .max_concurrent_uni_streams(0u32.into())
            .max_concurrent_bidi_streams((2 * u32::from(role == Role::Host)).into())
            .max_idle_timeout(Some(Duration::from_secs(6).try_into()?))
            .receive_window(4_194_304u32.into())
            .stream_receive_window(4_194_304u32.into())
            .send_window(MAX_BUFFERED)
            .datagram_receive_buffer_size(Some(4096))
            .datagram_send_buffer_size(4096);
        if role == Role::Host {
            // Video bursts reorder on jittery links. Keep the viewer's sparse
            // input stream on the default loss detection thresholds.
            transport.packet_threshold(12).time_threshold(1.25);
        }
        let transport = Arc::new(transport);
        match role {
            Role::Viewer => {
                let mut tls = rustls::ClientConfig::builder_with_provider(provider)
                    .with_protocol_versions(&[&rustls::version::TLS13])?
                    .with_root_certificates(roots)
                    .with_client_auth_cert(certs, key.into())?;
                tls.alpn_protocols = vec![alpn.to_vec()];
                tls.resumption = rustls::client::Resumption::disabled();
                let mut cfg =
                    quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls.clone())?));
                cfg.transport_config(transport);
                Ok(Settings::Client(cfg, Arc::new(tls)))
            }
            Role::Host => {
                let verifier =
                    WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                        .build()?;
                let mut tls = rustls::ServerConfig::builder_with_provider(provider)
                    .with_protocol_versions(&[&rustls::version::TLS13])?
                    .with_client_cert_verifier(verifier)
                    .with_single_cert(certs, key.into())?;
                tls.alpn_protocols = vec![alpn.to_vec()];
                tls.send_tls13_tickets = 0;
                let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(
                    QuicServerConfig::try_from(tls.clone())?,
                ));
                cfg.transport_config(transport)
                    .migration(false)
                    .max_incoming(2);
                Ok(Settings::Server(cfg, Arc::new(tls)))
            }
        }
    }
}

#[derive(Clone)]
enum Settings {
    Client(quinn::ClientConfig, Arc<rustls::ClientConfig>),
    Server(quinn::ServerConfig, Arc<rustls::ServerConfig>),
}

pub(super) enum Link {
    Direct(Direct),
    Relay(Box<TlsStream<TcpStream>>),
}

impl Link {
    pub fn family(&self) -> u32 {
        match self {
            Self::Direct(link) if link.relayed => quic_relay::FAMILY,
            Self::Direct(link) => {
                if link.conn.remote_address().is_ipv6() {
                    6
                } else {
                    4
                }
            }
            Self::Relay(_) => relay::ALTERNATE,
        }
    }

    async fn select(&mut self) -> ResultType<()> {
        match self {
            Self::Direct(link) => link.tx.write_all(PREFACE).await?,
            Self::Relay(stream) => {
                stream.write_all(PREFACE).await?;
                stream.flush().await?;
            }
        }
        Ok(())
    }
}

pub(super) fn label(family: u32) -> &'static str {
    match family {
        4 => "QUIC/IPv4",
        6 => "QUIC/IPv6",
        relay::ALTERNATE => "alternative TLS relay",
        quic_relay::FAMILY => "QUIC relay",
        _ => "unknown",
    }
}

pub(super) struct Direct {
    // Keep the endpoint alive until all users of the stream have gone away.
    _endpoint: Endpoint,
    relayed: bool,
    pub frame_streams: bool,
    pub conn: Connection,
    pub tx: SendStream,
    pub rx: RecvStream,
}

impl Drop for Direct {
    fn drop(&mut self) {
        self.conn.close(0u32.into(), b"end");
    }
}

fn check_pin(connection: &Connection, peer: &Bytes) -> ResultType<()> {
    let chain = connection
        .peer_identity()
        .and_then(|id| id.downcast::<Vec<CertificateDer<'static>>>().ok())
        .ok_or_else(|| anyhow!("no media certificate"))?;
    pin(&chain, peer)
}

fn pin(chain: &[CertificateDer<'_>], peer: &Bytes) -> ResultType<()> {
    ensure!(
        chain.len() == 1 && chain[0].as_ref() == peer.as_ref(),
        "unrecognized media peer"
    );
    Ok(())
}

pub(super) async fn primary(
    local: probe::Candidate,
    remote: SocketAddr,
    session: Session,
    role: Role,
    identity: Identity,
    peer: Bytes,
) -> ResultType<Direct> {
    let settings = identity.config(role, &peer, true, false, true)?;
    let mut link = connect(local, vec![remote], session, role, settings, peer).await?;
    if role == Role::Viewer {
        link.select().await?;
    }
    match link {
        Link::Direct(direct) => Ok(direct),
        _ => Err(anyhow!("expected QUIC direct transport")),
    }
}

async fn connect(
    local: probe::Candidate,
    remotes: Vec<SocketAddr>,
    session: Session,
    role: Role,
    cfg: Settings,
    peer: Bytes,
) -> ResultType<Link> {
    let addr = probe::punch(&local, &remotes, session, role)
        .await?
        .ok_or_else(|| anyhow!("peer probe timed out"))?;
    handshake(local.socket, addr, role, cfg, peer, false).await
}

async fn handshake(
    socket: tokio::net::UdpSocket,
    addr: SocketAddr,
    role: Role,
    cfg: Settings,
    peer: Bytes,
    relayed: bool,
) -> ResultType<Link> {
    let socket = socket.into_std()?;
    let mut endpoint_cfg = quinn::EndpointConfig::default();
    if relayed {
        endpoint_cfg.grease_quic_bit(false);
    }
    let runtime = Arc::new(quinn::TokioRuntime);
    let (endpoint, conn) = match cfg {
        Settings::Client(cfg, _) => {
            let endpoint = Endpoint::new(endpoint_cfg, None, socket, runtime)?;
            let conn = endpoint.connect_with(cfg, addr, NAME)?.await?;
            (endpoint, conn)
        }
        Settings::Server(cfg, _) => {
            let endpoint = Endpoint::new(endpoint_cfg, Some(cfg), socket, runtime)?;
            let mut skipped = 0;
            let incoming = loop {
                let incoming = endpoint
                    .accept()
                    .await
                    .ok_or_else(|| anyhow!("endpoint closed"))?;
                if incoming.remote_address() == addr {
                    break incoming;
                }
                incoming.ignore();
                skipped += 1;
                ensure!(skipped < 8, "unexpected media sources");
            };
            let conn = incoming.await?;
            (endpoint, conn)
        }
    };
    check_pin(&conn, &peer)?;
    // Only the viewer opens a stream. The host must not choose a different winning socket.
    let (tx, rx) = if role == Role::Viewer {
        conn.open_bi().await?
    } else {
        let (tx, mut rx) = conn.accept_bi().await?;
        let mut marker = [0u8; 8];
        rx.read_exact(&mut marker).await?;
        ensure!(&marker == PREFACE, "invalid media preface");
        (tx, rx)
    };
    Ok(Link::Direct(Direct {
        _endpoint: endpoint,
        relayed,
        frame_streams: false,
        conn,
        tx,
        rx,
    }))
}

async fn alternate(
    node: String,
    pk: sign::PublicKey,
    session: Session,
    cfg: Settings,
    peer: Bytes,
    delay_ms: u64,
) -> ResultType<Link> {
    if delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }
    let socket = relay::dial(&node, pk, session).await?;
    let mut stream = match cfg {
        Settings::Client(_, tls) => TlsStream::Client(
            TlsConnector::from(tls)
                .connect(NAME.try_into()?, socket)
                .await?,
        ),
        Settings::Server(_, tls) => TlsStream::Server(TlsAcceptor::from(tls).accept(socket).await?),
    };
    let state = stream.get_ref().1;
    ensure!(state.alpn_protocol() == Some(ALPN), "media ALPN mismatch");
    pin(
        state
            .peer_certificates()
            .ok_or_else(|| anyhow!("missing peer identity"))?,
        &peer,
    )?;
    if matches!(&stream, TlsStream::Server(_)) {
        let mut marker = [0; 8];
        stream.read_exact(&mut marker).await?;
        ensure!(&marker == PREFACE, "invalid relay preface");
    }
    Ok(Link::Relay(Box::new(stream)))
}

#[derive(Default)]
pub(super) struct Options {
    pub alternates: Vec<String>,
    pub bbr: bool,
    pub udp: Option<quic_relay::Path>,
}

pub(super) async fn race(
    candidates: Vec<probe::Candidate>,
    remotes: Vec<SocketAddr>,
    session: Session,
    role: Role,
    identity: Identity,
    peer: Bytes,
    options: Options,
    pk: sign::PublicKey,
) -> ResultType<Link> {
    let settings = identity.config(role, &peer, options.bbr, false, false)?;
    let mut jobs = JoinSet::new();
    for (local, targets) in probe::pairs(candidates, &remotes) {
        jobs.spawn(connect(
            local,
            targets,
            session,
            role,
            settings.clone(),
            peer.clone(),
        ));
    }
    let direct = !jobs.is_empty();
    let mut delay_ms = if direct { 650 } else { 0 };
    if let Some(path) = options.udp {
        let relayed = identity.config(role, &peer, options.bbr, true, false)?;
        let cert = peer.clone();
        jobs.spawn(async move {
            if direct {
                tokio::time::sleep(Duration::from_millis(850)).await;
            }
            let (socket, addr) = path.pair().await?;
            handshake(socket, addr, role, relayed, cert, true).await
        });
        delay_ms = if direct { 1450 } else { 600 };
    }
    for node in options.alternates {
        jobs.spawn(alternate(
            node,
            pk,
            session,
            settings.clone(),
            peer.clone(),
            delay_ms,
        ));
    }
    timeout(Duration::from_secs(5), async {
        while let Some(result) = jobs.join_next().await {
            if let Ok(Ok(mut link)) = result {
                if role == Role::Viewer {
                    link.select().await?;
                }
                return Ok(link);
            }
        }
        Err(anyhow!("no authenticated media connection"))
    })
    .await?
}
