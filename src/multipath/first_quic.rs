//! First desktop stream. Signed address proofs authorize only a bounded probe.
//! Login, admission, permissions and session encryption stay on the normal path.
use super::{initial_v6, probe, transport, Role, Session};
use base::config::keys;
use hbb_common::{
    anyhow::{anyhow, ensure},
    bytes::Bytes,
    config::Config,
    sodiumoxide::crypto::{hash::sha256, sign},
    tcp::FramedStream,
    tokio::{
        self,
        io::{AsyncRead, AsyncWrite, ReadBuf},
        sync::Semaphore,
        time::timeout,
    },
    ResultType, Stream,
};
use std::{
    collections::VecDeque,
    io,
    net::{SocketAddr, ToSocketAddrs},
    pin::Pin,
    sync::Mutex,
    task::{Context, Poll},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) const NAME: &str = "QUIC/IPv6";
const DISCOVERY: Duration = Duration::from_millis(520);
const SKEW: u64 = 60;
static OBSERVATIONS: Semaphore = Semaphore::const_new(8);
static SEEN: Mutex<VecDeque<(Instant, [u8; 32])>> = Mutex::new(VecDeque::new());

fn now() -> Option<u64> {
    Some(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs())
}

// Hash a fresh certificate, the target ID, direction and (for replies) the
// whole offer into the nonce covered by the existing hbbs observation.
fn nonce(id: &str, role: Role, at: u64, cert: &[u8], offer: &[u8]) -> [u8; 32] {
    let mut data = b"rd-first-quic-v1".to_vec();
    data.push(role as u8);
    data.extend(at.to_be_bytes());
    data.extend(sha256::hash(id.as_bytes()).0);
    data.extend(sha256::hash(offer).0);
    data.extend(cert);
    let mut token = sha256::hash(&data).0;
    token[..8].copy_from_slice(b"RDMP41V6");
    token
}

struct Remote {
    addr: SocketAddr,
    cert: Bytes,
    digest: [u8; 32],
}

fn verify(
    pk: &sign::PublicKey,
    id: &str,
    role: Role,
    wire: &Bytes,
    offer: &[u8],
) -> Option<Remote> {
    if !(258..=640).contains(&wire.len()) {
        return None;
    }
    let at = u64::from_be_bytes(wire[..8].try_into().ok()?);
    if at.abs_diff(now()?) > SKEW {
        return None;
    }
    let cert = wire.slice(130..);
    let token = nonce(id, role, at, &cert, offer);
    let addr = probe::verify(pk, &token, &wire[8..130])?;
    initial_v6::eligible(addr).then(|| Remote {
        addr,
        cert,
        digest: sha256::hash(wire).0,
    })
}

fn fresh(digest: [u8; 32]) -> bool {
    let mut seen = SEEN.lock().unwrap();
    while seen
        .front()
        .is_some_and(|(t, _)| t.elapsed().as_secs() > 2 * SKEW)
    {
        seen.pop_front();
    }
    if seen.len() >= 512 || seen.iter().any(|(_, d)| *d == digest) {
        return false;
    }
    seen.push_back((Instant::now(), digest));
    true
}

pub(crate) struct Local {
    identity: transport::Identity,
    candidate: probe::Candidate,
    pub wire: Bytes,
    server: String,
    key: String,
}

async fn prepare(server: String, key: String, id: &str, role: Role, offer: &[u8]) -> Option<Local> {
    if !initial_v6::allowed(&server, &key) {
        return None;
    }
    let pk = crate::common::get_rs_pk(&key)?;
    let slot = OBSERVATIONS.try_acquire().ok()?;
    timeout(DISCOVERY, async {
        let name = server.clone();
        let (_slot, observer) = tokio::task::spawn_blocking(move || {
            let addr = name
                .to_socket_addrs()
                .ok()?
                .take(16)
                .find(|a| initial_v6::eligible(*a))?;
            Some((slot, addr))
        })
        .await
        .ok()??;
        if !initial_v6::allowed(&server, &key) {
            return None;
        }
        let identity = transport::Identity::new().ok()?;
        let cert = identity.certificate();
        let at = now()?;
        let token = nonce(id, role, at, &cert, offer);
        let candidate = probe::observe_best(observer, pk, token).await.ok()??;
        let mut wire = at.to_be_bytes().to_vec();
        wire.extend_from_slice(&candidate.proof);
        wire.extend_from_slice(&cert);
        if wire.len() > 640 || !initial_v6::allowed(&server, &key) {
            return None;
        }
        Some(Local {
            identity,
            candidate,
            wire: wire.into(),
            server,
            key,
        })
    })
    .await
    .ok()
    .flatten()
}

pub(crate) async fn offer(server: String, key: String, id: String) -> Option<Local> {
    prepare(server, key, &id, Role::Viewer, &[]).await
}

pub(crate) struct Attempt {
    local: Local,
    peer: Remote,
    role: Role,
}

impl Local {
    pub(crate) fn accept(self, id: &str, wire: &Bytes) -> Option<Attempt> {
        let pk = crate::common::get_rs_pk(&self.key)?;
        let peer = verify(&pk, id, Role::Host, wire, &self.wire)?;
        crate::diagnostics::quic_answer();
        Some(Attempt {
            local: self,
            peer,
            role: Role::Viewer,
        })
    }
}

pub(crate) async fn answer(offer: &Bytes) -> Option<(Bytes, Attempt)> {
    let server = Config::get_rendezvous_server();
    let key = Config::get_option(keys::OPTION_KEY);
    if !initial_v6::allowed(&server, &key) {
        return None;
    }
    let id = Config::get_id();
    let pk = crate::common::get_rs_pk(&key)?;
    let peer = verify(&pk, &id, Role::Viewer, offer, &[])?;
    if !fresh(peer.digest) {
        return None;
    }
    let local = prepare(server, key, &id, Role::Host, offer).await?;
    Some((
        local.wire.clone(),
        Attempt {
            local,
            peer,
            role: Role::Host,
        },
    ))
}

impl Attempt {
    pub(crate) async fn open(self) -> ResultType<Stream> {
        let Self { local, peer, role } = self;
        ensure!(
            initial_v6::allowed(&local.server, &local.key),
            "QUIC policy changed"
        );
        let own = sha256::hash(&local.wire).0;
        let session = match role {
            Role::Viewer => Session {
                viewer: own,
                host: peer.digest,
            },
            Role::Host => Session {
                viewer: peer.digest,
                host: own,
            },
        };
        if local.candidate.physical {
            ensure!(super::physical::allowed(),"physical path disabled");
            crate::diagnostics::physical();
        }
        let addr = local.candidate.socket.local_addr()?;
        let link = timeout(
            Duration::from_millis(2500),
            transport::primary(
                local.candidate,
                peer.addr,
                session,
                role,
                local.identity,
                peer.cert,
            ),
        )
        .await
        .map_err(|_| anyhow!("initial QUIC timed out"))??;
        ensure!(
            initial_v6::allowed(&local.server, &local.key),
            "QUIC policy changed"
        );
        link.tx.set_priority(8)?;
        Ok(Stream::Tcp(FramedStream::from(Primary(link), addr)))
    }
}

// No copy task or unbounded queue. Dropping a losing race also drops Quinn's endpoint.
struct Primary(transport::Direct);

pub(crate) fn connection(stream: &Stream) -> Option<quinn::Connection> {
    let Stream::Tcp(tcp) = stream else { return None };
    if !stream.is_secured() {
        return None;
    }
    let inner: &dyn std::any::Any = tcp.0.get_ref().0.as_ref();
    Some(inner.downcast_ref::<Primary>()?.0.conn.clone())
}

impl AsyncRead for Primary {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.0.rx), cx, buf)
    }
}

impl AsyncWrite for Primary {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.0.tx), cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.0.tx), cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.0.tx), cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn split_requires_login_channel_binding_and_falls_back_at_a_keyframe() {
        use super::super::Route;
        use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames, Message, VideoFrame};
        let a = probe::tests::candidate().await;
        let b = probe::tests::candidate().await;
        let (aa, ba) = (a.address, b.address);
        let viewer = transport::Identity::new().unwrap();
        let host = transport::Identity::new().unwrap();
        let cert = viewer.certificate();
        let session = Session { viewer: [1; 32], host: [2; 32] };
        let (left, right) = tokio::join!(
            transport::primary(a, ba, session, Role::Viewer, viewer, host.certificate()),
            transport::primary(b, aa, session, Role::Host, host, cert),
        );
        let mut left = Stream::Tcp(FramedStream::from(Primary(left.unwrap()), aa));
        let mut right = Stream::Tcp(FramedStream::from(Primary(right.unwrap()), ba));
        let mut rx = Route::viewer(false, "");
        let mut tx = Route::host(false, None);
        assert!(rx.request_frames(&left).is_none());
        assert!(!tx.bind_primary(&right));
        let key = hbb_common::sodiumoxide::crypto::secretbox::gen_key();
        left.set_key(key.clone());
        right.set_key(key);
        assert!(tx.bind_primary(&right));
        let offer = rx.request_frames(&left).unwrap().take_media_route();
        let mut tampered = offer.clone();
        tampered.nonce = vec![0; 32].into();
        tx.receive(tampered);
        rx.receive(offer.clone());
        assert!(!rx.active() && !tx.active());
        tx.receive(offer.clone());
        let super::super::Event::Send(mut ack) = tx.next().await else { panic!() };
        rx.receive(ack.take_media_route());
        assert!(rx.active() && tx.active());
        let mut vf = VideoFrame::new();
        vf.set_vp9s(EncodedVideoFrames {
            frames: vec![EncodedVideoFrame {
                pts: 42, data: vec![5; 32768].into(), ..Default::default()
            }], ..Default::default()
        });
        let mut msg = Message::new();
        msg.set_video_frame(vf);
        assert!(tx.enqueue(&std::sync::Arc::new(msg)));
        let super::super::Event::Frame(frame, _) =
            timeout(Duration::from_secs(3), rx.next()).await.unwrap() else { panic!() };
        assert_eq!(frame.vp9s().frames[0].pts, 42);
        assert!(rx.accepts(0, true, false));
        assert!(!rx.accepts(0, false, true));
        assert!(tx.receive(rx.abort().take_media_route()));
        tx.receive(offer);
        assert!(!tx.active());
        assert!(!rx.accepts(0, false, false));
        assert!(rx.accepts(0, false, true));
        assert!(!rx.accepts(1, false, false));
        let super::super::Event::Send(mut retry) =
            timeout(Duration::from_secs(3), rx.next()).await.unwrap() else { panic!() };
        assert_eq!(retry.media_route().sequence, 2);
        assert!(tx.receive(retry.take_media_route()));
        let super::super::Event::Send(mut marker) = tx.next().await else { panic!() };
        let mut old = marker.media_route().clone();
        old.sequence = 1;
        rx.receive(old);
        assert!(!rx.active());
        rx.receive(marker.take_media_route());
        assert!(rx.active() && !rx.accepts(0, true, false));
        let mut frame = frame;
        frame.mut_vp9s().frames[0].key = true;
        let mut m = Message::new();
        m.set_video_frame(frame);
        assert!(tx.enqueue(&std::sync::Arc::new(m)));
        let super::super::Event::Frame(frame, _) =
            timeout(Duration::from_secs(3), rx.next()).await.unwrap() else { panic!() };
        assert_eq!(frame.split_epoch, 2);
        assert!(rx.accepts(0, true, true));
    }

    // Opt in because these inject actual transport deadlines (about 30 s).
    #[tokio::test]
    #[ignore]
    async fn mp76_quic_deadlines_keep_control() {
        use super::super::frames;
        use base::message_proto::{EncodedVideoFrames, EncodedVideoFrame, VideoFrame, Message};
        use hbb_common::{protobuf::Message as _, tokio::sync::mpsc};
        let a = probe::tests::candidate().await;
        let b = probe::tests::candidate().await;
        let (aa, ba) = (a.address, b.address);
        let viewer = transport::Identity::new().unwrap();
        let host = transport::Identity::new().unwrap();
        let cert = viewer.certificate();
        let session = Session { viewer: [1; 32], host: [2; 32] };
        let (left, right) = tokio::join!(
            transport::primary(a, ba, session, Role::Viewer, viewer, host.certificate()),
            transport::primary(b, aa, session, Role::Host, host, cert),
        );
        let mut left = Stream::Tcp(FramedStream::from(Primary(left.unwrap()), aa));
        let mut right = Stream::Tcp(FramedStream::from(Primary(right.unwrap()), ba));
        let key = hbb_common::sodiumoxide::crypto::secretbox::gen_key();
        left.set_key(key.clone());
        right.set_key(key);
        let rx = connection(&left).unwrap();
        let tx = connection(&right).unwrap();
        for read in [false, true] {
            if read { rx.set_max_concurrent_uni_streams(32u32.into()); }
            let mut times = vec![];
            for seq in 1..=20 {
                let mut vf = VideoFrame::new();
                vf.set_vp9s(EncodedVideoFrames {
                    frames: vec![EncodedVideoFrame { key:true, pts:seq, data:vec![5;32768].into(),..Default::default() }],
                    ..Default::default()
                });
                let mut m = Message::new();
                m.set_video_frame(vf);
                let start = std::time::Instant::now();
                if read {
                    let mut incomplete = tx.open_uni().await.unwrap();
                    incomplete.write_all(&[0,0]).await.unwrap();
                    let (output,_keep) = mpsc::channel(1);
                    let err = frames::receive(&rx, output, Default::default()).await.unwrap_err();
                    assert!(err.is::<tokio::time::error::Elapsed>());
                } else {
                    let (upload, input) = mpsc::channel(1);
                    upload.try_send((std::sync::Arc::new(m.clone()),None)).unwrap();
                    drop(upload);
                    let err = frames::send(&tx, input, Default::default()).await.unwrap_err();
                    assert!(err.to_string().contains("open deadline"));
                }
                let fallback = std::time::Instant::now();
                right.send(&m).await.unwrap();
                let data = timeout(Duration::from_secs(2),left.next()).await.unwrap().unwrap().unwrap();
                let got = Message::parse_from_bytes(&data).unwrap();
                assert_eq!(got.video_frame().vp9s().frames[0].pts,seq);
                times.push((fallback.elapsed().as_micros(),start.elapsed().as_millis()));
            }
            times.sort_unstable();
            eprintln!("read={read} recovery_us_p95={} max_gap_ms={}",times[18].0,times.iter().map(|t|t.1).max().unwrap());
        }
    }

    #[test]
    fn signed_offer_is_short_lived_specific_to_the_device_and_single_use() {
        let (pk, sk) = sign::gen_keypair();
        let cert = transport::Identity::new().unwrap().certificate();
        let make = |at, role, offer: &[u8], ip: &str| {
            let mut msg = b"\0RDMP01+".to_vec();
            msg.extend(nonce("test", role, at, &cert, offer));
            msg.extend(ip.parse::<std::net::Ipv6Addr>().unwrap().octets());
            msg.extend(4242u16.to_be_bytes());
            let mut data = at.to_be_bytes().to_vec();
            data.extend(sign::sign(&msg, &sk));
            data.extend_from_slice(&cert);
            Bytes::from(data)
        };
        let t = now().unwrap();
        let ip = "2606:4700:4700::1111";
        let wire = make(t, Role::Viewer, &[], ip);
        let peer = verify(&pk, "test", Role::Viewer, &wire, &[]).unwrap();
        assert!(fresh(peer.digest));
        assert!(!fresh(peer.digest));
        assert!(verify(&pk, "other", Role::Viewer, &wire, &[]).is_none());
        let answer = make(t, Role::Host, &wire, ip);
        assert!(verify(&pk, "test", Role::Host, &answer, &wire).is_some());
        assert!(verify(&pk, "test", Role::Host, &answer, b"other").is_none());
        let mut altered = wire.to_vec();
        altered[130] ^= 1;
        for bad in [
            altered.into(),
            wire.slice(..257),
            Bytes::from(vec![0; 641]),
            make(t - SKEW - 2, Role::Viewer, &[], ip),
            make(t, Role::Viewer, &[], "fdfe::123"),
            make(t, Role::Viewer, &[], "::ffff:198.18.0.1"),
            answer,
        ] {
            assert!(verify(&pk, "test", Role::Viewer, &bad, &[]).is_none());
        }
    }
}
