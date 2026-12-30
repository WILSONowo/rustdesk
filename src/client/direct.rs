//! Direct TCP uses the existing signed session handshake. The address is a
//! locator, not an identity. Only an authorized login may create a local pin.
use super::*;

pub(crate) const HELLO: &[u8] = b"\0Rev/1/connect";
pub(crate) const STATUS: &[u8] = b"\0Rev/1/status";
const PREFIX: &[u8] = b"\0Rev/1/key:";
const PIN: &str = "rev-direct-host-key";
const CHANGED: &str = "Direct device identity mismatch";

pub(crate) fn identity(pk: &[u8]) -> Vec<u8> {
    [PREFIX, pk].concat()
}

fn host_key(bytes: &[u8], pin: &str) -> ResultType<Option<sign::PublicKey>> {
    if let Some(raw) = bytes.strip_prefix(PREFIX) {
        let key =
            sign::PublicKey::from_slice(raw).ok_or_else(|| anyhow!("Invalid direct handshake"))?;
        if !pin.is_empty() && crate::encode64(raw) != pin {
            bail!(CHANGED);
        }
        return Ok(Some(key));
    }
    if !pin.is_empty() {
        bail!(CHANGED);
    }
    // Older servers speak first. Only their actual login challenge can
    // select the legacy path, never a timeout, bad signature or reset.
    if matches!(Message::parse_from_bytes(bytes).ok().and_then(|m| m.union),
        Some(message::Union::Hash(h)) if !h.challenge.is_empty() && !h.salt.is_empty())
    {
        return Ok(None);
    }
    bail!("Invalid direct handshake")
}

async fn open(peer: &str) -> ResultType<Stream> {
    connect_tcp_local(check_port(peer, RELAY_PORT + 1), None, CONNECT_TIMEOUT).await
}

async fn hello(
    conn: &mut Stream,
    request: &[u8],
    pin: &str,
) -> ResultType<Option<sign::PublicKey>> {
    conn.set_max_packet_length(4096);
    conn.send_raw(request.to_vec()).await?;
    let reply = conn
        .next()
        .await
        .ok_or_else(|| anyhow!("Connection reset"))??;
    host_key(&reply, pin)
}

async fn establish(conn: &mut Stream, pin: &str) -> ResultType<Option<Vec<u8>>> {
    let Some(pk) = hello(conn, HELLO, pin).await? else {
        return Ok(None);
    };
    let bytes = conn
        .next()
        .await
        .ok_or_else(|| anyhow!("Connection reset"))??;
    let Some(message::Union::SignedId(signed)) = Message::parse_from_bytes(&bytes)?.union else {
        bail!("Missing direct handshake signature");
    };
    let (_, ephemeral, _, version) = decode_id_pk_dtls(&signed.id, &pk)?;
    Client::finish_kx(conn, ephemeral, version).await?;
    if !conn.is_secured() {
        bail!("Direct handshake failed");
    }
    conn.set_max_packet_length(usize::MAX);
    Ok(Some(pk.0.to_vec()))
}

pub(super) async fn connect(peer: &str) -> ResultType<(Stream, Option<Vec<u8>>)> {
    let config = PeerConfig::load(peer);
    let pin = config
        .options
        .get(PIN)
        .map(String::as_str)
        .unwrap_or_default();
    let mut conn = open(peer).await?;
    crate::diagnostics::transport();
    let pk = timeout(CONNECT_TIMEOUT, establish(&mut conn, pin)).await??;
    if pk.is_none() {
        // Reopen so the normal login loop receives the legacy Hash. Recovery
        // requires the original authenticated key before any login is sent.
        drop(conn);
        conn = open(peer).await?;
    }
    Ok((conn, pk))
}

pub(super) fn remember(login: &mut LoginConfigHandler, pk: &[u8]) -> ResultType<()> {
    static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITE.lock().unwrap();
    let mut config = login.load_config();
    let key = crate::encode64(pk);
    if let Some(old) = config.options.get(PIN) {
        if old != &key {
            bail!(CHANGED);
        }
    } else {
        config.options.insert(PIN.into(), key);
        login.save_config(config);
    }
    Ok(())
}

pub(super) async fn online(peer: &str) -> bool {
    // A server-supplied address book alone must never initiate local probes.
    if !PeerConfig::exists(peer) {
        return false;
    }
    let cfg = PeerConfig::load(peer);
    let pin = cfg.options.get(PIN).map(String::as_str).unwrap_or_default();
    let query = async {
        let mut conn = open(peer).await?;
        hello(&mut conn, STATUS, pin).await
    };
    // Service reachability only. Login still verifies the signed session key.
    matches!(timeout(1500, query).await, Ok(Ok(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hbb_common::sodiumoxide::crypto::box_;

    #[test]
    fn rejects_replaced_or_downgraded_hosts() {
        let pin = crate::encode64([7; 32]);
        assert!(host_key(&identity(&[7; 32]), &pin).is_ok());
        assert!(host_key(&identity(&[8; 32]), &pin).is_err());
        assert!(host_key(&identity(&[7; 31]), "").is_err());
        let mut legacy = Message::new();
        legacy.set_hash(base::message_proto::Hash {
            salt: "salt".into(),
            challenge: "challenge".into(),
            ..Default::default()
        });
        let bytes = legacy.write_to_bytes().unwrap();
        assert!(host_key(&bytes, "").unwrap().is_none());
        assert!(host_key(&bytes, &pin).is_err());
        assert!(host_key(b"HTTP/1.1 200", "").is_err());
    }

    #[tokio::test]
    async fn direct_loopback_requires_signed_session_and_encrypted_data() {
        let listener = hbb_common::tcp::new_listener("127.0.0.1:0", false)
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let (pk, sk) = sign::gen_keypair();
        for valid in [true, false] {
            let mut viewer =
                Stream::from(tokio::net::TcpStream::connect(addr).await.unwrap(), addr);
            let (socket, remote) = listener.accept().await.unwrap();
            let mut host = Stream::from(socket, remote);
            let serve = async {
                assert_eq!(&host.next().await.unwrap().unwrap()[..], HELLO);
                host.send_raw(identity(&pk.0)).await.unwrap();
                let (ephemeral, secret) = box_::gen_keypair();
                let mut signed = sign::sign(
                    &IdPk {
                        id: "test".into(),
                        pk: ephemeral.0.to_vec().into(),
                        kx_version: hbb_common::tcp::KX_VERSION_LATEST,
                        ..Default::default()
                    }
                    .write_to_bytes()
                    .unwrap(),
                    &sk,
                );
                if !valid {
                    signed[0] ^= 1;
                }
                let mut msg = Message::new();
                msg.set_signed_id(SignedId {
                    id: signed.into(),
                    ..Default::default()
                });
                host.send(&msg).await.unwrap();
                if !valid {
                    return;
                }
                let bytes = host.next().await.unwrap().unwrap();
                let Some(message::Union::PublicKey(k)) =
                    Message::parse_from_bytes(&bytes).unwrap().union
                else {
                    panic!()
                };
                let key = hbb_common::tcp::Encrypt::decode(
                    &k.symmetric_value,
                    &k.asymmetric_value,
                    &secret,
                )
                .unwrap();
                host.set_negotiated_key(
                    key,
                    false,
                    &hbb_common::tcp::KxTranscript {
                        initiator_pk: &k.asymmetric_value,
                        responder_pk: &ephemeral.0,
                        advertised: hbb_common::tcp::KX_VERSION_LATEST,
                        picked: k.kx_version,
                    },
                )
                .unwrap();
                host.send_raw(vec![9; 8192]).await.unwrap();
            };
            let receive = async {
                let result = establish(&mut viewer, &crate::encode64(pk.0)).await;
                if valid {
                    assert_eq!(result.unwrap(), Some(pk.0.to_vec()));
                    assert_eq!(viewer.next().await.unwrap().unwrap().len(), 8192);
                } else {
                    assert!(result.is_err());
                }
            };
            timeout(3000, async {
                tokio::join!(serve, receive);
            })
            .await
            .unwrap();
        }
    }
}
