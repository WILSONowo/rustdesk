//! Single low-delay AVC reference chain. No auxiliary access unit is exposed
//! in the ordinary picture list, including during a recording transition.
mod layout;
use crate::{
    codec::{Encoder, EncoderApi, EncoderCfg, ENCODE_NEED_SWITCH},
    hwcodec::{HwRamDecoder, HwRamEncoder, HwRamEncoderConfig},
    CodecFormat, EncodeInput, EncodeYuvFormat, GoogleImage, ImageFormat, ImageRgb, Pixfmt,
};
use base::message_proto::{Chroma, EncodedVideoFrame, EncodedVideoFrames, VideoFrame};
use hbb_common::{
    anyhow::{anyhow, bail, ensure, Context},
    ResultType,
};
use layout::{Label, Size, HEADER};
use std::{
    sync::atomic::{AtomicU8, Ordering},
    time::{Duration, Instant},
};
static CAPS: [AtomicU8; 2] = [AtomicU8::new(0), AtomicU8::new(0)];
pub fn revoke(encode: bool) {
    CAPS[encode as usize].store(3, Ordering::Release);
}
pub fn available(encode: bool) -> bool {
    if !crate::codec::enable_hwcodec_option()
        || std::env::var_os("RUSTDESKREV_DISABLE_AVC444").is_some()
    {
        return false;
    }
    let cap = &CAPS[encode as usize];
    if cap.load(Ordering::Acquire) == 0 {
        if encode && HwRamEncoder::try_get(CodecFormat::H264).is_none() {
            return false;
        }
        if cap
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            if std::thread::Builder::new()
                .name("avc444-probe".into())
                .spawn(move || {
                    let start = Instant::now();
                    let ok = probe(encode).is_ok() && start.elapsed() < Duration::from_secs(5);
                    let _ = cap.compare_exchange(
                        1,
                        if ok { 2 } else { 3 },
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                })
                .is_err()
            {
                revoke(encode)
            }
        }
    }
    cap.load(Ordering::Acquire) == 2
}
pub fn wanted(w: usize, h: usize) -> bool {
    Size(w, h).valid() && Encoder::avc_for_all() && available(true)
}

fn config(s: Size, q: f32) -> ResultType<EncoderCfg> {
    let info = HwRamEncoder::try_get(CodecFormat::H264).context("no AVC encoder")?;
    Ok(EncoderCfg::HWRAM(HwRamEncoderConfig {
        name: info.name,
        mc_name: info.mc_name,
        width: s.0,
        height: s.1,
        quality: q,
        keyframe_interval: Some(240),
    }))
}
fn one(
    enc: &mut HwRamEncoder,
    src: &[u8],
    pts: i64,
    tmp: &mut Vec<u8>,
) -> ResultType<EncodedVideoFrame> {
    let f = enc.yuvfmt();
    let Size(w, h) = Size(f.w, f.h);
    ensure!(
        Size(w, h).valid()
            && src.len() == w * h * 3 / 2
            && f.pixfmt == Pixfmt::NV12
            && f.stride.len() >= 2,
        "NV12 layout"
    );
    let len = enc.encoder.length as usize;
    ensure!(len <= 64 * 1024 * 1024 && f.u <= len, "NV12 bounds");
    let mut frames = if len == src.len() && f.u == w * h && f.stride[..2] == [w, w] {
        enc.encode(src, pts)?
    } else {
        tmp.resize(len, 0);
        for (plane, base, rows, offset) in [(0, 0, h, 0), (1, f.u, h / 2, w * h)] {
            let stride = f.stride[plane];
            ensure!(
                (w..=16384).contains(&stride) && base + rows * stride <= len,
                "NV12 stride"
            );
            for y in 0..rows {
                let i = base + y * stride;
                let j = offset + y * w;
                tmp[i..i + w].copy_from_slice(&src[j..j + w]);
            }
        }
        enc.encode(tmp, pts)?
    };
    ensure!(frames.len() == 1, "delayed AVC output");
    let packet = frames.remove(0);
    ensure!(
        !packet.data.is_empty() && packet.data.len() <= 16 * 1024 * 1024 - HEADER,
        "AVC size"
    );
    Ok(EncodedVideoFrame {
        key: packet.key == 1,
        data: packet.data.into(),
        pts,
        ..Default::default()
    })
}
fn surface(dec: &mut HwRamDecoder, bytes: &[u8], s: Size, dst: &mut Vec<u8>) -> ResultType<()> {
    ensure!(
        s.valid() && (1..=16 * 1024 * 1024).contains(&bytes.len()),
        "AVC bounds"
    );
    let frames = dec.decode(bytes)?;
    ensure!(frames.len() == 1, "delayed AVC surface");
    let f = frames[0].frame;
    let Size(w, h) = s;
    ensure!(
        f.width == w as i32 && f.height == h as i32 && (2..=3).contains(&f.data.len()),
        "AVC surface"
    );
    dst.resize(w * h * 3 / 2, 0);
    for (plane, b) in f.data.iter().enumerate() {
        let stride = *f.linesize.get(plane).context("AVC stride")? as usize;
        let rows = if plane == 0 { h } else { h / 2 };
        let planar = plane > 0 && f.data.len() == 3;
        let cols = if planar { w / 2 } else { w };
        ensure!(
            (cols..=16384).contains(&stride) && b.len() >= (rows - 1) * stride + cols,
            "short AVC plane"
        );
        for y in 0..rows {
            let i = if plane == 0 { y * w } else { (h + y) * w };
            let line = &b[y * stride..y * stride + cols];
            if planar {
                for (pixel, &value) in dst[i..i + w].chunks_exact_mut(2).zip(line) {
                    pixel[plane - 1] = value
                }
            } else {
                dst[i..i + w].copy_from_slice(line)
            }
        }
    }
    Ok(())
}
fn probe(encode: bool) -> ResultType<()> {
    let s = Size(256, 256);
    let n = s.0 * s.1;
    let (mut a, mut b, mut pixels) = (vec![], vec![], vec![]);
    let mut dec = HwRamDecoder::ordered_avc()?;
    if encode {
        let mut enc = HwRamEncoder::new(config(s, 2.)?, false)?;
        let mut src = vec![128; 3 * n];
        for i in 0..n {
            src[n + i] = if i % 2 == 0 { 64 } else { 192 };
            src[n * 2 + i] = 255 - src[n + i];
        }
        ensure!(s.split(&src, &mut a, &mut b), "split");
        let mut tmp = vec![];
        let main = one(&mut enc, &a, 0, &mut tmp)?;
        let aux = one(&mut enc, &b, 16, &mut tmp)?;
        ensure!(main.key, "AVC startup");
        surface(&mut dec, &main.data, s, &mut a)?;
        surface(&mut dec, &aux.data, s, &mut b)?;
    } else {
        surface(&mut dec, include_bytes!("main.h264"), s, &mut a)?;
        surface(&mut dec, include_bytes!("auxiliary.h264"), s, &mut b)?;
    }
    ensure!(
        s.join(&a, &b, &mut pixels)
            && crate::rext::policy::stripes(&pixels[n..])
            && pixels[n * 2] > 160
            && pixels[n * 2 + 1] < 96,
        "AVC chroma"
    );
    Ok(())
}

struct Sender {
    codec: HwRamEncoder,
    label: Label,
    main: Vec<u8>,
    aux: Vec<u8>,
    scratch: Vec<u8>,
    fps: u32,
    last: Option<Instant>,
    cost: Duration,
    bytes: u64,
    since: Instant,
    blocked: bool,
    pts: i64,
}
pub fn create(w: usize, h: usize, q: f32, fps: u32) -> ResultType<(Encoder, EncoderCfg)> {
    let size = Size(w, h);
    let cfg = config(size, q)?;
    let codec = HwRamEncoder::new(cfg.clone(), false)?;
    let label = Label {
        lc: 1,
        generation: hbb_common::rand::random::<u64>().max(1),
        seq: 0,
        size,
    };
    Ok((
        Encoder {
            codec: Box::new(Sender {
                codec,
                label,
                main: vec![],
                aux: vec![],
                scratch: vec![],
                fps: fps.clamp(5, 144),
                last: None,
                cost: Duration::ZERO,
                bytes: 0,
                since: Instant::now(),
                blocked: false,
                pts: -1,
            }),
        },
        cfg,
    ))
}
const AUD: &[u8] = &[0, 0, 0, 1, 9, 240];
impl Sender {
    fn send(&mut self, input: EncodeInput, ms: i64) -> ResultType<VideoFrame> {
        let now = Instant::now();
        let supplement = matches!(input, EncodeInput::RepeatChroma);
        let period = Duration::from_secs_f64(1. / self.fps as f64);
        let mut primary = if supplement {
            ensure!(self.label.lc == 1, "no pending chroma");
            EncodedVideoFrame {
                data: bytes_aud(),
                pts: ms,
                ..Default::default()
            }
        } else {
            self.label.seq = self
                .label
                .seq
                .checked_add(1)
                .context("generation exhausted")?;
            ensure!(
                self.label
                    .size
                    .split(input.yuv()?, &mut self.main, &mut self.aux),
                "invalid capture"
            );
            self.last = Some(now);
            self.pts = (self.pts + 1).max(ms);
            let p = one(&mut self.codec, &self.main, self.pts, &mut self.scratch)?;
            ensure!(self.label.seq != 1 || p.key, "missing AVC IDR");
            self.cost = (self.cost * 3 + now.elapsed()) / 4;
            p
        };
        let rate = self.codec.bitrate() as u64 * 125;
        let elapsed = self.since.elapsed();
        if elapsed >= Duration::from_millis(500) {
            self.blocked = self.bytes > rate * elapsed.as_millis() as u64 / 1000;
            self.since = now;
            self.bytes = 0;
        }
        let full = supplement
            || (!primary.key
                && !self.blocked
                && self.cost * 2 < period
                && now.elapsed() * 2 < period
                && primary.data.len() as u64 * 2 * (self.fps as u64) < rate);
        let extra = if full {
            self.pts += 1;
            let p = one(&mut self.codec, &self.aux, self.pts, &mut self.scratch)?;
            self.cost = self.cost.max(now.elapsed() / 2);
            p.data
        } else {
            Default::default()
        };
        primary.pts = ms;
        self.label.lc = if supplement {
            2
        } else if full {
            0
        } else {
            1
        };
        self.bytes += (primary.data.len() + extra.len()) as u64;
        let mut v = VideoFrame::new();
        v.set_h264s(EncodedVideoFrames {
            frames: vec![primary],
            avc444v2: self.label.write(&extra).into(),
            ..Default::default()
        });
        Ok(v)
    }
}
fn bytes_aud() -> hbb_common::bytes::Bytes {
    hbb_common::bytes::Bytes::from_static(AUD)
}
impl EncoderApi for Sender {
    fn new(_: EncoderCfg, _: bool) -> ResultType<Self> {
        bail!("AVC444 requires negotiation")
    }
    fn encode_to_message(&mut self, input: EncodeInput, ms: i64) -> ResultType<VideoFrame> {
        self.send(input, ms)
            .map_err(|_| anyhow!(ENCODE_NEED_SWITCH))
    }
    fn chroma_due(&self) -> bool {
        self.label.lc == 1
            && self
                .last
                .is_some_and(|t| (80..=400).contains(&t.elapsed().as_millis()))
    }
    fn yuvfmt(&self) -> EncodeYuvFormat {
        let Size(w, h) = self.label.size;
        EncodeYuvFormat {
            pixfmt: Pixfmt::I444,
            w,
            h,
            stride: vec![w; 3],
            u: w * h,
            v: 2 * w * h,
        }
    }
    #[cfg(feature = "vram")]
    fn input_texture(&self) -> bool {
        false
    }
    fn set_quality(&mut self, q: f32) -> ResultType<()> {
        self.codec.set_quality(q)
    }
    fn bitrate(&self) -> u32 {
        self.codec.bitrate()
    }
    fn support_changing_quality(&self) -> bool {
        self.codec.support_changing_quality()
    }
    fn latency_free(&self) -> bool {
        true
    }
    fn is_hardware(&self) -> bool {
        true
    }
    fn disable(&self) {
        revoke(true)
    }
}
#[derive(Default)]
pub(crate) struct Receiver {
    decoder: Option<HwRamDecoder>,
    last: Option<Label>,
    at: Option<Instant>,
    main: Vec<u8>,
    aux: Vec<u8>,
    pixels: Vec<u8>,
}
struct Output<'a>(Size, &'a [u8], bool);
impl GoogleImage for Output<'_> {
    fn width(&self) -> usize {
        self.0 .0
    }
    fn height(&self) -> usize {
        self.0 .1
    }
    fn chroma(&self) -> Chroma {
        if self.2 {
            Chroma::I444
        } else {
            Chroma::I420
        }
    }
    fn stride(&self) -> Vec<i32> {
        let w = self.width() as i32;
        let uv = if self.2 { w } else { w / 2 };
        vec![w, uv, uv]
    }
    fn planes(&self) -> Vec<*mut u8> {
        let n = self.width() * self.height();
        let uv = if self.2 { n } else { n / 4 };
        let ptr = self.1.as_ptr();
        vec![
            ptr as _,
            ptr.wrapping_add(n) as _,
            ptr.wrapping_add(n + uv) as _,
        ]
    }
}
impl Receiver {
    pub fn active(&self) -> bool {
        self.decoder.is_some()
    }
    pub fn path(&self) -> Option<u32> {
        self.last.map(|l| if l.lc == 1 { 9 } else { 10 })
    }
    pub fn handle(
        &mut self,
        f: &EncodedVideoFrames,
        rgb: &mut ImageRgb,
        chroma: &mut Option<Chroma>,
    ) -> ResultType<bool> {
        let b = &f.avc444v2;
        let label = Label::read(b).context("invalid AVC444 label")?;
        ensure!(
            f.frames.len() == 1 && matches!(rgb.fmt(), ImageFormat::ARGB | ImageFormat::ABGR),
            "AVC output"
        );
        let pic = &f.frames[0];
        ensure!(
            label.follows(self.last, pic.key) && pic.data.len() + b.len() <= 32 * 1024 * 1024,
            "AVC reference gap"
        );
        if pic.key {
            self.decoder = Some(HwRamDecoder::ordered_avc()?);
        }
        let dec = self.decoder.as_mut().context("missing AVC IDR")?;
        if label.lc != 2 {
            surface(dec, &pic.data, label.size, &mut self.main)?;
            self.at = Some(Instant::now());
        } else {
            ensure!(pic.data.as_ref() == AUD, "invalid chroma-only frame");
        }
        let n = label.size.0 * label.size.1;
        let full = label.lc != 1;
        if full {
            surface(dec, &b[HEADER..], label.size, &mut self.aux)?;
            ensure!(
                label.size.join(&self.main, &self.aux, &mut self.pixels),
                "invalid auxiliary plane"
            );
        } else {
            self.pixels.resize(n * 3 / 2, 0);
            self.pixels[..n].copy_from_slice(&self.main[..n]);
            for (i, uv) in self.main[n..].chunks_exact(2).enumerate() {
                self.pixels[n + i] = uv[0];
                self.pixels[n + n / 4 + i] = uv[1];
            }
        }
        self.last = Some(label);
        if label.lc == 2
            && self
                .at
                .is_none_or(|t| t.elapsed() > Duration::from_millis(550))
        {
            return Ok(false);
        }
        let image = Output(label.size, &self.pixels, full);
        *chroma = Some(image.chroma());
        image.to(rgb);
        Ok(true)
    }
}
#[cfg(test)]
#[test]
fn avc444_reference_decoder() {
    probe(false).unwrap();
}
