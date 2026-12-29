//! A partial record is fatal to this path. Never dispatch control bytes as video.
use super::{control, frames, quality, transport::Link, Role};
use base::message_proto::{message, video_frame, MediaRoute, Message, VideoFrame};
use hbb_common::{
    anyhow::{bail, ensure},
    bytes::Bytes,
    protobuf::Message as _,
    tcp::backup::{Port, Record, Sender},
    tokio::{
        self,
        io::{self, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
        sync::mpsc,
        time::{timeout, Duration},
    },
    ResultType,
};
use std::sync::Arc;

pub(super) const MAX_FRAME: usize = 8 * 1024 * 1024;
pub(super) const MAX_DISPLAYS: usize = 64;
pub(super) const STALL: Duration = Duration::from_millis(900);

pub(super) type Frame = (VideoFrame, usize, u64);

pub(super) async fn serve(
    link: Link,
    role: Role,
    attempt: u64,
    incoming: &mut mpsc::Receiver<MediaRoute>,
    outgoing: &mpsc::Sender<MediaRoute>,
    upload: mpsc::Receiver<crate::video_timing::Upload>,
    download: mpsc::Sender<Frame>,
    backup: Option<Port>,
    refresh: frames::Refresh,
    check: &super::reseek::Check,
) -> ResultType<()> {
    let family = link.family();
    // No read_exact is cancelled unless the entire path is being discarded.
    match link {
        Link::Direct(mut link) => {
            let pulse = quality::Pulse::Datagram(&link.conn);
            if check.recovery() {
                link.tx.set_priority(6)?;
                let proof = Some((&mut link.tx, &mut link.rx));
                return tokio::select! {
                    result = control::run(&link.conn, role, backup) => result,
                    result = quality::monitor(pulse, check, family, role, attempt, incoming, outgoing, proof) => result,
                    result = async {
                        match role {
                            Role::Host => frames::send(&link.conn, upload, refresh).await,
                            Role::Viewer => frames::receive(&link.conn, download, refresh).await,
                        }
                    } => result,
                };
            }
            tokio::select! {
                result = control::run(&link.conn,role,backup) => result,
                result = quality::monitor(pulse, check, family, role, attempt, incoming, outgoing, None) => result,
                result = async {
                    match role {
                        Role::Host if link.frame_streams => frames::send(&link.conn, upload, refresh).await,
                        Role::Viewer if link.frame_streams => frames::receive(&link.conn, download, refresh).await,
                        Role::Host => send_frames(&mut link.tx, upload, None, None).await,
                        Role::Viewer => read_frames(&mut link.rx, Some(download), None,None).await,
                    }
                } => result,
            }
        }
        Link::Relay(stream) => {
            let (mut reader, mut writer) = io::split(*stream);
            let (copy_in, copy_out) = match backup {
                Some(port) => {
                    let (tx, rx) = port.split();
                    (Some(tx), Some(rx))
                }
                None => (None, None),
            };
            let (send, outbound) = mpsc::channel(4);
            let (inbound, recv) = mpsc::channel(4);
            let pulse = quality::Pulse::Stream(send, recv);
            tokio::select! {
                result = quality::monitor(pulse, check, family, role, attempt, incoming, outgoing, None) => result,
                result = send_frames(&mut writer, upload, Some(outbound),copy_out) => result,
                result = read_frames(&mut reader, (role == Role::Viewer).then_some(download), Some(inbound),copy_in) => result,
            }
        }
    }
}

const HEARTBEAT: u32 = 1 << 31;

async fn send_frames(
    tx: &mut (impl AsyncWrite + Unpin),
    mut upload: mpsc::Receiver<crate::video_timing::Upload>,
    mut heartbeat: Option<mpsc::Receiver<u32>>,
    mut control: Option<mpsc::Receiver<Record>>,
) -> ResultType<()> {
    loop {
        let (msg,mut ticket) = tokio::select! {
            result = upload.recv() => match result { Some(msg) => msg, None => return Ok(()) },
            copy = async {
                match &mut control {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                let Some(record) = copy else { bail!("control closed") };
                control::write(tx,record).await?;
                continue;
            }
            Some(id) = async {
                match &mut heartbeat {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                timeout(STALL, async {
                    tx.write_all(&(HEARTBEAT | id).to_be_bytes()).await?;
                    tx.flush().await
                }).await??;
                continue;
            }
        };
        let Some(message::Union::VideoFrame(vf)) = &msg.union else {
            bail!("unexpected media type");
        };
        ensure!(
            vf.compute_size() <= MAX_FRAME as u64,
            "video frame too large"
        );
        let data = vf.write_to_bytes()?;
        if let Some(t)=ticket.as_mut(){t.start(2);}
        timeout(STALL, async {
            tx.write_all(&(data.len() as u32).to_be_bytes()).await?;
            tx.write_all(&data).await?;
            tx.flush().await
        })
        .await??;
        drop(ticket);
    }
}

pub(super) fn decode(bytes: Bytes) -> ResultType<VideoFrame> {
    ensure!(
        super::bounds::video(&bytes).is_some(),
        "invalid video envelope"
    );
    let frame = VideoFrame::parse_from_tokio_bytes(&bytes)?;
    ensure!(
        (frame.display as usize) < MAX_DISPLAYS,
        "invalid media display"
    );
    use video_frame::Union::*;
    match &frame.union {
        Some(Vp8s(f) | Vp9s(f) | Av1s(f) | H264s(f) | H265s(f)) => {
            ensure!(
                (1..=64).contains(&f.frames.len()),
                "invalid encoded frame count"
            );
        }
        _ => bail!("unsupported media format"),
    }
    Ok(frame)
}

async fn read_frames(
    rx: &mut (impl AsyncRead + Unpin),
    download: Option<mpsc::Sender<Frame>>,
    heartbeat: Option<mpsc::Sender<u32>>,
    control: Option<Sender>,
) -> ResultType<()> {
    let mut header = [0; 4];
    loop {
        // It is valid for a static desktop to go quiet. Once a record starts it must finish.
        rx.read_exact(&mut header[..1]).await?;
        timeout(STALL, rx.read_exact(&mut header[1..])).await??;
        let tag = u32::from_be_bytes(header);
        if tag & HEARTBEAT != 0 {
            let Some(tx) = &heartbeat else {
                bail!("unexpected pulse")
            };
            tx.try_send(tag & !HEARTBEAT)?;
            continue;
        }
        if tag & control::TAG != 0 {
            let Some(port) = &control else {
                bail!("unexpected encrypted copy")
            };
            control::read(rx, tag, port).await?;
            continue;
        }
        let Some(download) = &download else {
            bail!("unexpected reverse media")
        };
        let frame = timeout(STALL, async {
            let size = tag as usize;
            ensure!((1..=MAX_FRAME).contains(&size), "invalid video length");
            let mut body = vec![0; size];
            rx.read_exact(&mut body).await?;
            Ok::<_, hbb_common::anyhow::Error>((decode(body.into())?, size, 0))
        })
        .await??;
        // A retransmission may unblock several complete frames together.
        // Keep the channel bounded and retire the path if playback stalls.
        download
            .send_timeout(frame, Duration::from_millis(120))
            .await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_burst_waits_for_a_free_slot_and_keeps_order() {
        use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames};
        let (mut tx, mut rx) = io::duplex(1024);
        let (send, mut recv) = mpsc::channel(1);
        for pts in 1..=4 {
            let mut vf = VideoFrame::new();
            vf.set_vp9s(EncodedVideoFrames {
                frames: vec![EncodedVideoFrame {
                    pts,
                    key: true,
                    data: vec![1; 8].into(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            let data = vf.write_to_bytes().unwrap();
            tx.write_u32(data.len() as u32).await.unwrap();
            tx.write_all(&data).await.unwrap();
        }
        let task = tokio::spawn(async move { read_frames(&mut rx, Some(send), None, None).await });
        for pts in 1..=4 {
            tokio::task::yield_now().await;
            let (frame, _, _) = timeout(Duration::from_secs(1), recv.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(frame.vp9s().frames[0].pts, pts);
        }
        drop(tx);
        assert!(task.await.unwrap().is_err());
    }

    #[test]
    fn direct_transport_has_no_control_message_dispatch() {
        let mut msg = Message::new();
        msg.set_mouse_event(Default::default());
        assert!(decode(msg.write_to_bytes().unwrap().into()).is_err());
        assert!(decode(Bytes::new()).is_err());
    }
}
