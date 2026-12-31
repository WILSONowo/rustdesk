//! MP3 video only. One reliable stream per frame, in encoder order. A newer
//! complete intra frame may supersede late data from the same display.
//! No control messages or user-provided stream destinations are valid here.
use super::pipe::{self, Frame, MAX_DISPLAYS, MAX_FRAME, STALL};
use base::message_proto::{message, video_frame, Message, VideoFrame};
use hbb_common::{
    anyhow::{anyhow, bail, ensure},
    futures_util::FutureExt,
    protobuf::Message as _,
    tokio::{
        sync::mpsc,
        time::{timeout, timeout_at, Duration, Instant},
    },
    ResultType,
};
use quinn::{Connection, ReadError, RecvStream, SendStream, VarInt};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

pub(super) const LIMIT: u32 = 32;
pub(super) const SUPERSEDED: u32 = 0x5300;
const MAX_GAP: Duration = Duration::from_millis(1500);
const REFRESH_INTERVAL: Duration = Duration::from_secs(4);

#[derive(Clone, Default)]
pub(super) struct Refresh(Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<AtomicUsize>, pub(super) u64);

impl Refresh {
    pub fn media_rtt(&self) -> Option<u32> {
        self.2.load(Ordering::Relaxed).checked_sub(1).map(|ms|ms as u32)
    }
    // A priority control ping can bypass a full video window. Count only
    // sustained sender stalls, never an isolated large keyframe.
    fn pressure(&self, blocked: Duration, key: bool) {
        if !key && blocked >= Duration::from_millis(60) {
            self.1.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn congested(&self) -> bool {
        self.1.swap(0, Ordering::Relaxed) >= 2
    }

    fn request(&self, display: usize) {
        let _ = self
            .0
            .compare_exchange(0, display + 1, Ordering::Relaxed, Ordering::Relaxed);
    }
    pub fn take(&self) -> Option<usize> {
        self.0.swap(0, Ordering::Relaxed).checked_sub(1)
    }
}

use crate::video_timing::starts_group;

fn budget(rtt: Duration) -> Duration {
    (rtt.saturating_mul(2)
        .saturating_add(Duration::from_millis(120)))
    .clamp(Duration::from_millis(260), Duration::from_millis(550))
}

struct Sent {
    stream: SendStream,
    display: usize,
    at: Instant,
}

#[derive(Default)]
struct Flights {
    inflight: VecDeque<Sent>,
    refresh_at: Option<Instant>,
    last_skip: Option<Instant>,
}

impl Flights {
    fn before_frame(
        &mut self,
        display: usize,
        key: bool,
        refresh: &Refresh,
        now: Instant,
        rtt: Duration,
    ) -> ResultType<()> {
        // Inspect only the head until the first outstanding ACK. No task,
        // timer or stored payload for an individual frame.
        while let Some(front) = self.inflight.front() {
            let Some(acked) = front.stream.stopped().now_or_never() else {
                break;
            };
            ensure!(acked?.is_none(), "peer rejected video stream");
            self.inflight.pop_front();
        }
        let limit = budget(rtt);
        let stale = self
            .inflight
            .front()
            .is_some_and(|f| f.display == display && now.saturating_duration_since(f.at) >= limit);
        if !stale {
            return Ok(());
        }
        if key {
            // Never discard a delta on a timer or because another display
            // refreshed. The serialized replacement is already available.
            if self
                .last_skip
                .is_none_or(|t| now.saturating_duration_since(t) >= MAX_GAP)
            {
                self.inflight.retain_mut(|f| {
                    if f.display != display {
                        return true;
                    }
                    let _ = f
                        .stream
                        .reset(VarInt::from_u32(SUPERSEDED + display as u32));
                    false
                });
                self.last_skip = Some(now);
            }
        } else if self.inflight.len() >= 3 && self.refresh_at.is_none_or(|at| now >= at) {
            self.refresh_at = Some(now + REFRESH_INTERVAL);
            refresh.request(display);
        }
        Ok(())
    }
}

pub(super) async fn send(
    conn: &Connection,
    mut upload: mpsc::Receiver<crate::video_timing::Upload>,
    refresh: Refresh,
) -> ResultType<()> {
    let mut pending = Flights::default();
    let mut adjust_at = Instant::now();
    while let Some((msg,mut ticket)) = upload.recv().await {
        let Some(message::Union::VideoFrame(vf)) = &msg.union else {
            bail!("expected video")
        };
        let display = vf.display as usize;
        ensure!(
            display < MAX_DISPLAYS && (1..=MAX_FRAME as u64).contains(&vf.compute_size()),
            "invalid video record"
        );
        let bytes = if refresh.3 > 1 {
            let mut tagged = vf.clone();
            tagged.split_epoch = refresh.3;
            tagged.write_to_bytes()?
        } else { vf.write_to_bytes()? };
        let key = starts_group(vf);
        let now = Instant::now();
        if now >= adjust_at {
            conn.set_send_window(super::transport::send_window(conn.stats().path.cwnd));
            adjust_at = now + Duration::from_millis(250);
        }
        pending.before_frame(display, key, &refresh, now, conn.rtt())?;
        if let Some(t)=ticket.as_mut(){t.start(3);}
        let limit = (budget(conn.rtt()) * 2).min(STALL);
        let remaining = ticket.as_ref().map_or(limit, |t| t.remaining(limit));
        // Expiry before open_uni is sender backlog, not a stream-open failure.
        ensure!(!remaining.is_zero(), "video queue stalled");
        let deadline = Instant::now() + remaining;
        let mut stream = timeout_at(deadline, conn.open_uni()).await
            .map_err(|_| anyhow!("frame open deadline"))??;
        let result = timeout_at(deadline, async {
            // The encrypted control copy has priority 8.
            stream.set_priority(if key { 3 } else { 0 })?;
            stream
                .write_all(&(bytes.len() as u32).to_be_bytes())
                .await?;
            stream.write_all(&bytes).await?;
            stream.finish()?;
            Ok::<_, hbb_common::anyhow::Error>(())
        }).await;
        if result.is_err() {
            let _ = stream.reset(SUPERSEDED.into());
            bail!("frame write deadline");
        }
        result.unwrap()?;
        drop(ticket);
        refresh.pressure(now.elapsed(), key);
        if pending.inflight.len() == LIMIT as usize {
            // Dropping a finished handle leaves reliable delivery intact.
            pending.inflight.pop_front();
        }
        pending.inflight.push_back(Sent {
            stream,
            display,
            at: now,
        });
    }
    Ok(())
}

#[derive(Default)]
struct Gaps {
    waiting: u64,
    deadline: Option<Instant>,
    resets: u32,
}

impl Gaps {
    fn skip(&mut self, code: VarInt, now: Instant) -> ResultType<()> {
        let display = code
            .into_inner()
            .checked_sub(SUPERSEDED as u64)
            .ok_or_else(|| anyhow!("invalid video stream reset"))?;
        ensure!(
            display < MAX_DISPLAYS as u64 && self.resets < LIMIT,
            "invalid video reset"
        );
        self.resets += 1;
        self.waiting |= 1 << display;
        self.deadline.get_or_insert(now + MAX_GAP);
        Ok(())
    }

    fn accepts(&mut self, vf: &VideoFrame) -> bool {
        // Only called for a display already validated by pipe::decode.
        let bit = 1u64 << vf.display;
        if self.waiting & bit == 0 {
            return true;
        }
        if !starts_group(vf) {
            return false;
        }
        self.waiting &= !bit;
        if self.waiting == 0 {
            self.deadline = None;
            self.resets = 0;
        }
        true
    }
}

enum Delivery {
    Frame(Frame),
    Reset(VarInt),
}

async fn read(stream: &mut RecvStream) -> ResultType<Delivery> {
    // Ordered reads directly into a single size-checked buffer. Do not retain
    // a growable list of peer-controlled fragments.
    let mut header = [0; 4];
    let mut bytes = Vec::new();
    let mut index = 0;
    loop {
        let mut extra = [0; 1];
        let dst = if index < 4 {
            &mut header[index..]
        } else if index - 4 < bytes.len() {
            &mut bytes[index - 4..]
        } else {
            &mut extra[..]
        };
        match stream.read(dst).await {
            Err(ReadError::Reset(code)) => return Ok(Delivery::Reset(code)),
            Err(err) => return Err(err.into()),
            Ok(None) => {
                ensure!(
                    index >= 4 && index - 4 == bytes.len(),
                    "incomplete video frame"
                );
                let len = bytes.len();
                return Ok(Delivery::Frame((pipe::decode(bytes.into())?, len, stream.id().index())));
            }
            Ok(Some(n)) => {
                ensure!(n != 0, "empty QUIC read");
                index += n;
                if index == 4 {
                    let size = u32::from_be_bytes(header) as usize;
                    ensure!((1..=MAX_FRAME).contains(&size), "invalid video length");
                    bytes.resize(size, 0u8);
                }
                ensure!(index <= 4 + bytes.len(), "trailing video bytes");
            }
        }
    }
}

pub(super) async fn receive(conn: &Connection, output: mpsc::Sender<Frame>, refresh: Refresh) -> ResultType<()> {
    let mut gaps = Gaps::default();
    loop {
        // Quinn presents uni streams in stream ID order, including resets.
        // A static desktop is allowed to be quiet except after an explicit skip.
        let mut stream = match gaps.deadline {
            Some(at) => {
                ensure!(Instant::now() < at, "video replacement expired");
                timeout_at(at, conn.accept_uni()).await??
            }
            None => conn.accept_uni().await?,
        };
        let until = Instant::now() + STALL;
        let limit = gaps.deadline.unwrap_or(until).min(until);
        match timeout_at(limit, read(&mut stream)).await?? {
            Delivery::Reset(code) => gaps.skip(code, Instant::now())?,
            Delivery::Frame(frame) if frame.0.split_epoch != refresh.3 => continue,
            Delivery::Frame(frame) if gaps.accepts(&frame.0) => {
                refresh.2.store(conn.rtt().as_millis().min(60000) as usize + 1, Ordering::Relaxed);
                // A retransmission can deliver multiple records at once. Keep the
                // same queue and deadline for healthy playback, with one extra
                // scheduling turn for a full queue. Never skip a dependent frame.
                if let Err(err) = output.send_timeout(frame, Duration::from_millis(120)).await {
                    match err {
                        mpsc::error::SendTimeoutError::Timeout(frame) => {
                            output.send_timeout(frame, Duration::from_millis(80)).await
                                .map_err(|_| hbb_common::anyhow::anyhow!("video queue stalled"))?;
                        }
                        mpsc::error::SendTimeoutError::Closed(_) => return Ok(()),
                    }
                }
            }
            Delivery::Frame(_) => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames};

    fn frame(display: i32, keys: &[bool]) -> VideoFrame {
        let mut frame = VideoFrame {
            display,
            ..Default::default()
        };
        frame.set_vp9s(EncodedVideoFrames {
            frames: keys
                .iter()
                .map(|key| EncodedVideoFrame {
                    key: *key,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        frame
    }

    // Transport-only samples miss stale native bindings. Exercise the real
    // encoder, framing and decoder for both VP codecs before shipping.
    #[test]
    fn software_keyframes_survive_the_media_wire_format() {
        use scrap::{
            codec::{EncoderApi, EncoderCfg},
            EncodeInput, VpxDecoder, VpxDecoderConfig, VpxEncoder, VpxEncoderConfig,
            VpxVideoCodecId,
        };
        for codec in [VpxVideoCodecId::VP8, VpxVideoCodecId::VP9] {
            let cfg = VpxEncoderConfig {
                width: 256,
                height: 128,
                quality: 0.67,
                codec,
                keyframe_interval: None,
            };
            let mut encoder = VpxEncoder::new(EncoderCfg::VPX(cfg), false).unwrap();
            let mut decoder = VpxDecoder::new(VpxDecoderConfig { codec }).unwrap();
            let input = vec![128u8; 256 * 128 * 3 / 2];
            let encoded = encoder
                .encode_to_message(EncodeInput::YUV(&input), 42)
                .unwrap();
            let vf = pipe::decode(encoded.write_to_bytes().unwrap().into()).unwrap();
            assert!(starts_group(&vf));
            let payload = match codec {
                VpxVideoCodecId::VP8 => &vf.vp8s().frames[0],
                VpxVideoCodecId::VP9 => &vf.vp9s().frames[0],
            };
            let image = decoder.decode(&payload.data).unwrap().next().unwrap();
            assert_eq!((image.inner().d_w, image.inner().d_h), (256, 128));
        }
    }

    #[test]
    fn reset_requires_new_group_on_the_same_display_without_extending_deadline() {
        let mut gaps = Gaps::default();
        let t = Instant::now();
        gaps.skip(SUPERSEDED.into(), t).unwrap();
        gaps.skip(SUPERSEDED.into(), t + Duration::from_secs(1))
            .unwrap();
        assert_eq!(gaps.deadline, Some(t + MAX_GAP));
        assert!(gaps.accepts(&frame(1, &[false])));
        assert!(!gaps.accepts(&frame(0, &[false, true])));
        assert!(gaps.accepts(&frame(0, &[true, false])));
        assert!(gaps.accepts(&frame(0, &[false])));
        assert!(gaps.deadline.is_none());
        assert!(gaps.skip((SUPERSEDED - 1).into(), t).is_err());
        assert!(gaps.skip((SUPERSEDED + 64).into(), t).is_err());
        for _ in 0..LIMIT {
            gaps.skip(SUPERSEDED.into(), t).unwrap();
        }
        assert!(gaps.skip(SUPERSEDED.into(), t).is_err());
    }

    #[test]
    fn pressure_only_counts_repeated_delta_stalls_in_one_sample() {
        let refresh = Refresh::default();
        refresh.pressure(Duration::from_millis(250), true);
        refresh.pressure(Duration::from_millis(100), false);
        assert!(!refresh.congested());
        for _ in 0..2 {
            refresh.pressure(Duration::from_millis(80), false);
        }
        assert!(refresh.congested());
        assert!(!refresh.congested());
    }

    #[test]
    fn bounded_budget_and_single_refresh() {
        assert_eq!(budget(Duration::ZERO).as_millis(), 260);
        assert_eq!(budget(Duration::from_millis(125)).as_millis(), 370);
        assert_eq!(budget(Duration::MAX).as_millis(), 550);
        let flag = Refresh::default();
        flag.request(0);
        flag.request(1);
        assert_eq!(flag.take(), Some(0));
        assert_eq!(flag.take(), None);
    }
}
