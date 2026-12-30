use super::{discovery, predict, probe, quic_relay, relay, transport, Role, Session};
use base::message_proto::{media_route::Kind, MediaCandidates, MediaRoute};
use hbb_common::{
    anyhow::{anyhow, ensure},
    protobuf::Message as _,
    sodiumoxide::{crypto::sign, randombytes},
    tokio::{
        self,
        sync::mpsc,
        time::{timeout, Duration},
    },
    ResultType,
};

#[derive(Clone)]
pub(super) struct Policy {
    pub server: String,
    pub pk: sign::PublicKey,
    pub families: u32,
    pub quic: bool,
    pub backup: bool,
    pub primary: Option<String>,
    pub fixed_relay: String,
}

impl Policy {
    pub async fn establish(
        &self,
        offer: Option<MediaRoute>,
        attempt: u64,
        check: &super::reseek::Check,
        incoming: &mut mpsc::Receiver<MediaRoute>,
        outgoing: &mpsc::Sender<MediaRoute>,
    ) -> ResultType<(transport::Link, bool)> {
        let identity = transport::Identity::new()?;
        let relay_identity = quic_relay::Identity::new();
        let mut nonce = [0u8; 32];
        randombytes::randombytes_into(&mut nonce);
        let role = if offer.is_none() {
            Role::Viewer
        } else {
            Role::Host
        };
        let background = check.previous != 0;
        let hello = |kind: Kind, families: u32| MediaRoute {
            kind: kind.into(),
            nonce: nonce.to_vec().into(),
            certificate: identity.certificate(),
            families,
            adaptive_probe: true,
            mp3: true,
            recovery: true,
            quic_key: if self.quic && !background {
                relay_identity.public()
            } else {
                Default::default()
            },
            previous: check.previous,
            sequence: attempt,
            ..Default::default()
        };
        let peer = if let Some(offer) = offer {
            ensure!(offer.kind.enum_value() == Ok(Kind::OFFER), "expected offer");
            offer
        } else {
            outgoing.send(hello(Kind::OFFER, self.families)).await?;
            receive(incoming, Kind::ANSWER, attempt).await?
        };
        ensure!(
            peer.sequence == attempt
                && peer.previous == check.previous
                && peer.candidates.is_empty()
                && (peer.families != 0
                    || (peer.mp3 && peer.adaptive_probe && peer.quic_key.len() == 32))
                && matches!(peer.quic_key.len(), 0 | 32)
                && peer.families & !(probe::V4 | probe::V6) == 0
                && (128..=1024).contains(&peer.certificate.len()),
            "invalid hello"
        );
        let families = peer.families & self.families;
        let adaptive = peer.adaptive_probe;
        let mp3 = adaptive && peer.mp3;
        ensure!(!background || mp3, "unexpected background offer");
        let binding = relay_identity
            .binding(&peer.quic_key)
            .filter(|_| self.quic && !background && mp3 && self.fixed_relay.is_empty());
        // Different IP families can meet at one dual-stack UDP relay. Never
        // widen the intersection used for direct punches.
        ensure!(
            families != 0 || binding.is_some(),
            "no common address family"
        );
        let remote: [u8; 32] = (&peer.nonce[..]).try_into()?;
        ensure!(nonce != remote, "reflected hello");
        let session = match role {
            Role::Host => {
                outgoing
                    .send(hello(
                        Kind::ANSWER,
                        if mp3 { self.families } else { families },
                    ))
                    .await?;
                Session {
                    viewer: remote,
                    host: nonce,
                }
            }
            Role::Viewer => Session {
                viewer: nonce,
                host: remote,
            },
        };
        let (observed, directory) = tokio::join!(
            probe::gather(
                &self.server,
                self.pk,
                session.token(role, false),
                families,
                !background && matches!(attempt, 2 | 3),
            ),
            relay::directory(self, binding.as_ref())
        );
        let (mut local, addresses) = observed.unwrap_or_default();
        let relay::Directory {
            nodes,
            backup_control,
            secondary_probe,
            predictable_nat,
            bbr,
            frame_streams,
            reseek,
            mut quic,
        } = directory;
        let consent = mp3 && reseek && families != 0;
        ensure!(!background || consent, "background search disabled");
        let predict_allowed = mp3 && predictable_nat && attempt == 2 && families & probe::V4 != 0;
        let mut observation = None;
        if adaptive {
            let changed = discovery::expand(
                &mut local,
                &addresses,
                secondary_probe,
                self.pk,
                session.token(role, false),
                families,
                attempt,
                background,
            )
            .await;
            // With rechecks a working relay can carry the session during
            // the predictive second attempt. Without them reserve this one
            // opportunity for direct access before adding the UDP relay.
            if changed.is_some() && attempt == 1 && mp3 && predictable_nat && !consent {
                quic = Default::default();
            }
            if let Some(observers) = changed.filter(|_| predict_allowed) {
                observation =
                    predict::sample(&mut local, observers, self.pk, session.token(role, false))
                        .await;
            }
        }
        let have_prediction = observation.is_some();
        let quic_ids = quic.ids();
        let candidates = MediaRoute {
            kind: Kind::CANDIDATES.into(),
            candidates: encode_candidates(
                MediaCandidates {
                    reseek: consent,
                    relays: if !background && families != 0 {
                        nodes.clone()
                    } else {
                        vec![]
                    },
                    quic_ids,
                    frame_streams: frame_streams && mp3,
                    predictable_nat: predict_allowed,
                    final_observation: observation.unwrap_or_default(),
                    proofs: local.iter().map(|p| p.proof.clone()).collect(),
                    ..Default::default()
                },
                adaptive,
            )?,
            backup_control: self.backup && backup_control,
            sequence: attempt,
            ..Default::default()
        };
        outgoing.send(candidates).await?;
        let message = receive(incoming, Kind::CANDIDATES, attempt).await?;
        let candidates = decode_candidates(&message, adaptive)?;
        let alternates = if !background && families != 0 {
            relay::common(nodes, &candidates.relays)
        } else {
            vec![]
        };
        let udp = quic.select(
            &candidates.quic_ids,
            relay_identity,
            attempt,
            probe::V4 | probe::V6,
        );
        let mut remotes = Vec::with_capacity(candidates.proofs.len());
        for proof in &candidates.proofs {
            let address = probe::verify(&self.pk, &session.token(role.peer(), false), proof)
                .ok_or_else(|| anyhow!("invalid media proof"))?;
            if !remotes.contains(&address) {
                remotes.push(address);
            }
        }
        if adaptive {
            let mut widths = [0; 2];
            for address in &remotes {
                let family = usize::from(address.is_ipv6());
                ensure!(families & (1 << family) != 0, "unnegotiated family");
                widths[family] += 1;
            }
            ensure!(
                widths[0] <= discovery::IPV4_LIMIT && widths[1] <= discovery::IPV6_LIMIT,
                "too many candidates per family"
            );
            // Use the exact order announced to the peer. Only mutually negotiated
            // candidates carry a width. The v1 probe stays unchanged for old peers.
            let mut ordinal = [0; 2];
            for c in &local {
                let family = usize::from(c.address.is_ipv6());
                ordinal[family] += 1;
                widths[family] = widths[family].max(ordinal[family]);
            }
            ordinal.fill(0);
            for c in &mut local {
                let family = usize::from(c.address.is_ipv6());
                c.width = widths[family];
                c.ordinal = ordinal[family];
                ordinal[family] += 1;
            }
        }
        // An empty but well-formed proposal is useful when UDP is temporarily
        // blocked. Malformed proofs must never extend the retry budget.
        check.authorize(consent && candidates.reseek);
        ensure!(
            !background || check.allowed(),
            "peer declined background search"
        );
        ensure!(
            !local.is_empty() || !alternates.is_empty() || udp.is_some(),
            "no local media candidate"
        );
        if predict_allowed && candidates.predictable_nat {
            let tip = predict::verify(
                &self.pk,
                session.token(role.peer(), false),
                &candidates.proofs,
                &candidates.final_observation,
            );
            predict::prioritize(&mut local, &remotes, have_prediction, tip);
        }
        let slot = udp.as_ref().map(|p| p.slot);
        let mut link = transport::race(
            local,
            remotes,
            session,
            role,
            identity,
            peer.certificate,
            transport::Options {
                alternates,
                bbr: bbr && mp3,
                udp,
            },
            self.pk,
        )
        .await?;
        if link.family() == quic_relay::FAMILY {
            if let (Some(t), Some(slot)) = (&check.timing, slot) {
                t.media_mark(attempt, link.family(), "relay_slot", slot);
            }
        }
        if mp3 && frame_streams && candidates.frame_streams {
            if let transport::Link::Direct(link) = &mut link {
                if role == Role::Viewer {
                    link.conn
                        .set_max_concurrent_uni_streams(super::frames::LIMIT.into());
                }
                link.frame_streams = true;
                check.enable_recovery(peer.recovery);
                hbb_common::log::debug!("media: negotiated independent video streams");
            }
        }
        Ok((
            link,
            self.backup && backup_control && message.backup_control,
        ))
    }
}

fn encode_candidates(
    mut set: MediaCandidates,
    adaptive: bool,
) -> ResultType<hbb_common::bytes::Bytes> {
    // Keep the MP2 wire limit even for three maximum-length relay names.
    let limit = if adaptive { 1856 } else { 1536 };
    while set.compute_size() > limit {
        ensure!(set.relays.pop().is_some(), "candidate message too large");
    }
    Ok(set.write_to_bytes()?.into())
}

fn decode_candidates(message: &MediaRoute, adaptive: bool) -> ResultType<MediaCandidates> {
    // The length check runs before protobuf can allocate a repeated element per empty field.
    let (bytes, proofs) = if adaptive {
        (1856, discovery::LIMIT)
    } else {
        (1536, 4)
    };
    ensure!(
        message.candidates.len() <= bytes,
        "candidate list too large"
    );
    let set = MediaCandidates::parse_from_tokio_bytes(&message.candidates)?;
    ensure!(
        set.proofs.len() <= proofs
            && set.relays.len() <= relay::LIMIT
            && set.quic_ids.len() <= relay::LIMIT
            && set.quic_ids.iter().all(|id| id.len() == 16)
            && matches!(set.final_observation.len(), 0 | 122),
        "too many peer candidates"
    );
    Ok(set)
}

async fn receive(
    rx: &mut mpsc::Receiver<MediaRoute>,
    kind: Kind,
    attempt: u64,
) -> ResultType<MediaRoute> {
    let msg = timeout(Duration::from_secs(5), rx.recv())
        .await?
        .ok_or_else(|| anyhow!("primary connection closed"))?;
    ensure!(
        msg.kind.enum_value() == Ok(kind) && msg.sequence == attempt,
        "out of order media negotiation"
    );
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_list_limits_bytes_and_cardinality_before_dialing() {
        let mut msg = MediaRoute::default();
        msg.candidates = vec![0; 1537].into();
        assert!(decode_candidates(&msg, false).is_err());
        msg.candidates = vec![0; 1857].into();
        assert!(decode_candidates(&msg, true).is_err());
        for (proofs, relays) in [(5, 0), (0, 4), (4, 3), (8, 3), (9, 0)] {
            msg.candidates = MediaCandidates {
                proofs: vec![vec![1; 122].into(); proofs],
                relays: vec!["a".repeat(255); relays],
                ..Default::default()
            }
            .write_to_bytes()
            .unwrap()
            .into();
            assert_eq!(
                decode_candidates(&msg, false).is_ok(),
                proofs <= 4 && relays <= 3
            );
            assert_eq!(
                decode_candidates(&msg, true).is_ok(),
                proofs <= 8 && relays <= 3
            );
        }
    }

    #[test]
    fn cap_optional_names_without_removing_signed_mappings() {
        let set = MediaCandidates {
            proofs: vec![vec![1; 122].into(); 8],
            relays: vec!["x".repeat(255); 3],
            predictable_nat: true,
            final_observation: vec![3; 122].into(),
            ..Default::default()
        };
        let bytes = encode_candidates(set, true).unwrap();
        assert!(bytes.len() <= 1856);
        let check = MediaCandidates::parse_from_tokio_bytes(&bytes).unwrap();
        assert_eq!(check.proofs.len(), 8);
        assert_eq!(check.final_observation.len(), 122);
        assert_eq!(check.relays.len(), 2);
    }

    async fn pair(policy: &Policy, attempt: u64) -> (transport::Link, transport::Link) {
        let (v, mut host) = mpsc::channel(4);
        let (h, mut viewer) = mpsc::channel(4);
        let checks = [super::super::reseek::Check::default(), Default::default()];
        let (client, server) = tokio::join!(
            policy.establish(None, attempt, &checks[0], &mut viewer, &v),
            async {
                let request = host.recv().await.unwrap();
                policy
                    .establish(Some(request), attempt, &checks[1], &mut host, &h)
                    .await
            }
        );
        (client.unwrap().0, server.unwrap().0)
    }

    // The fixture exercises the real authenticated QUIC transport, including
    // resetting a partially sent record and preserving a second display.
    #[tokio::test]
    #[ignore = "requires a disposable local hbbs with MP_FRAME_STREAMS enabled"]
    async fn reset_replaces_only_the_stale_display_and_malformed_frames_retire() {
        use super::super::frames;
        use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames, VideoFrame};
        let policy = super::super::test_policy("127.0.0.1", probe::V4);
        let (transport::Link::Direct(viewer), transport::Link::Direct(host)) =
            pair(&policy, 1).await
        else {
            panic!()
        };
        assert!(viewer.frame_streams && host.frame_streams);
        let (tx, mut rx) = mpsc::channel(4);
        let read = frames::receive(&viewer.conn, tx, Default::default());
        let send = async {
            let mut old = host.conn.open_uni().await.unwrap();
            old.write_all(&1024_u32.to_be_bytes()).await.unwrap();
            old.write_all(&[0x33; 21]).await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            old.reset(frames::SUPERSEDED.into()).unwrap();
            for (display, key, pts) in [(0, false, 1), (1, true, 2), (0, true, 3), (0, false, 4)] {
                let mut vf = VideoFrame {
                    display,
                    ..Default::default()
                };
                vf.set_vp9s(EncodedVideoFrames {
                    frames: vec![EncodedVideoFrame {
                        key,
                        pts,
                        data: vec![7; 99].into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                });
                let bytes = vf.write_to_bytes().unwrap();
                let mut stream = host.conn.open_uni().await.unwrap();
                stream
                    .write_all(&(bytes.len() as u32).to_be_bytes())
                    .await
                    .unwrap();
                stream.write_all(&bytes).await.unwrap();
                stream.finish().unwrap();
            }
            for pts in [2, 3, 4] {
                let (vf, _, _) = rx.recv().await.unwrap();
                assert_eq!(vf.vp9s().frames[0].pts, pts);
            }
            let mut invalid = host.conn.open_uni().await.unwrap();
            invalid.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
            invalid.finish().unwrap();
        };
        let (received, ()) = timeout(Duration::from_secs(4), async { tokio::join!(read, send) })
            .await
            .unwrap();
        assert!(received
            .unwrap_err()
            .to_string()
            .contains("invalid video length"));
    }

    #[tokio::test]
    #[ignore = "requires a disposable local hbbs, see the MP testing guide"]
    async fn signed_hbbs_dual_stack_and_single_families() {
        for (name, families, attempt) in [("127.0.0.1", 1, 1), ("[::1]", 2, 1), ("localhost", 3, 2)]
        {
            let policy = super::super::test_policy(name, families);
            let (transport::Link::Direct(mut viewer), transport::Link::Direct(mut host)) =
                pair(&policy, attempt).await
            else {
                panic!("expected a direct connection")
            };
            assert_eq!(
                viewer.conn.remote_address().is_ipv4(),
                host.conn.remote_address().is_ipv4()
            );
            host.tx.write_all(b"frame").await.unwrap();
            let mut buf = [0; 5];
            viewer.rx.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"frame");
        }
    }
}
