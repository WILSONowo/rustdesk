use crate::{
    codec::{EncoderApi, EncoderCfg, ENCODE_NEED_SWITCH},
    hwcodec::HwRamEncoder,
    EncodeInput, EncodeYuvFormat, ImageFormat, ImageRgb, Pixfmt,
};
use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames, VideoFrame};
use hbb_common::{
    anyhow::{anyhow, bail},
    bytes::Bytes,
    ResultType,
};
use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    time::{Duration, Instant},
};
type Handle = *mut c_void;
extern "C" {
    fn rev_encoder(backend: i32, w: i32, h: i32, fps: i32, kb: i32, gop: i32, vbv: i32) -> Handle;
    fn rev_decoder(backend: i32) -> Handle;
    fn rev_drop(c: Handle);
    fn rev_encode(
        c: Handle,
        src: *const u8,
        len: usize,
        pts: i64,
        kb: i32,
        out: *mut *const u8,
        key: *mut i32,
    ) -> i32;
    fn rev_decode(
        c: Handle,
        src: *const u8,
        len: i32,
        skip: i32,
        w: *mut i32,
        h: *mut i32,
        u: *mut *const u8,
    ) -> i32;
    fn rev_rgb(c: Handle, out: *mut u8, len: usize, stride: i32, abgr: i32) -> i32;
}

pub struct Codec(NonNull<c_void>);
impl Drop for Codec {
    fn drop(&mut self) {
        unsafe { rev_drop(self.0.as_ptr()) }
    }
}
impl Codec {
    fn wrap(raw: Handle) -> ResultType<Self> {
        NonNull::new(raw)
            .map(Self)
            .ok_or_else(|| anyhow!("RExt unavailable"))
    }
    fn encode(&mut self, src: &[u8], ms: i64, kb: u32) -> ResultType<(&[u8], bool)> {
        let (mut data, mut key) = (ptr::null(), 0);
        let n = unsafe {
            rev_encode(
                self.0.as_ptr(),
                src.as_ptr(),
                src.len(),
                ms,
                kb as _,
                &mut data,
                &mut key,
            )
        };
        if !(1..=32 * 1024 * 1024).contains(&n) || data.is_null() {
            bail!(ENCODE_NEED_SWITCH)
        }
        // Packet memory stays owned by this codec until the next mutable call.
        Ok((
            unsafe { std::slice::from_raw_parts(data, n as usize) },
            key != 0,
        ))
    }
    fn decode(
        &mut self,
        bytes: &[u8],
        skip: bool,
        rgb: &mut ImageRgb,
        probe: bool,
    ) -> ResultType<()> {
        let (mut w, mut h, mut u) = (0, 0, ptr::null());
        if bytes.len() > 32 * 1024 * 1024
            || unsafe {
                rev_decode(
                    self.0.as_ptr(),
                    bytes.as_ptr(),
                    bytes.len() as _,
                    skip as _,
                    &mut w,
                    &mut h,
                    &mut u,
                )
            } != 0
        {
            bail!("RExt frame rejected")
        }
        if skip {
            return Ok(());
        }
        if probe
            && (w != 256
                || h != 256
                || u.is_null()
                || !super::policy::stripes(unsafe { std::slice::from_raw_parts(u, 128) }))
        {
            bail!("RExt chroma lost")
        }
        let align = rgb.align().max(1);
        if !align.is_power_of_two() || align > 4096 || matches!(rgb.fmt, ImageFormat::Raw) {
            bail!("RExt RGB layout")
        }
        let stride = (w as usize * 4 + align - 1) & !(align - 1);
        rgb.raw.resize(stride * h as usize, 0);
        let abgr = matches!(rgb.fmt, ImageFormat::ABGR);
        if unsafe {
            rev_rgb(
                self.0.as_ptr(),
                rgb.raw.as_mut_ptr(),
                rgb.raw.len(),
                stride as _,
                abgr as _,
            )
        } != 0
        {
            bail!("RExt RGB conversion")
        }
        rgb.w = w as usize;
        rgb.h = h as usize;
        if probe {
            let blue = if abgr { 2 } else { 0 };
            if rgb.raw[blue + 4].saturating_sub(rgb.raw[blue]) < 160
                || rgb.raw[2 - blue].saturating_sub(rgb.raw[6 - blue]) < 150
            {
                bail!("RExt RGB mismatch")
            }
        }
        Ok(())
    }
}

fn check(backend: i32, encode: bool) -> ResultType<()> {
    let mut rgb = ImageRgb::new(ImageFormat::ARGB, 4);
    if encode {
        let mut e = Codec::wrap(unsafe { rev_encoder(backend, 256, 256, 60, 12000, 120, 4) })?;
        let mut src = vec![128; 256 * 256 * 3];
        for p in src[65536..].chunks_exact_mut(2) {
            p.copy_from_slice(&[64, 192])
        }
        for p in src[131072..].chunks_exact_mut(2) {
            p.copy_from_slice(&[192, 64])
        }
        let (data, key) = e.encode(&src, 0, 12000)?;
        if !key || super::policy::idr(data) != Some(true) {
            bail!("missing RExt IDR")
        }
        Codec::wrap(unsafe { rev_decoder(0) })?.decode(data, false, &mut rgb, true)
    } else {
        Codec::wrap(unsafe { rev_decoder(backend) })?.decode(
            include_bytes!("stripe.hevc"),
            false,
            &mut rgb,
            true,
        )
    }
}
pub(super) fn probe(encode: bool) -> i32 {
    let start = Instant::now();
    let fallback = if cfg!(windows) { 2 } else { 3 };
    for b in [1, fallback] {
        if !encode && b == 2 {
            continue;
        }
        if start.elapsed() > Duration::from_secs(4) {
            break;
        }
        if check(b, encode).is_ok() {
            return b;
        }
    }
    0
}

struct RextEncoder {
    codec: Codec,
    width: usize,
    height: usize,
    kb: u32,
    fps: u32,
    backend: i32,
    first: bool,
    budget: super::policy::Budget,
}
impl RextEncoder {
    fn rate(w: usize, h: usize, ratio: f32, fps: u32) -> u32 {
        let base = HwRamEncoder::calc_bitrate(w, h, ratio, false);
        ((base as f32 * 1.5 * (fps as f32 / 60.).clamp(1., 2.).sqrt()) as u32).clamp(128, 100000)
    }
}
pub fn encoder(
    w: usize,
    h: usize,
    quality: f32,
    fps: u32,
    gop: Option<usize>,
) -> ResultType<(crate::codec::Encoder, EncoderCfg)> {
    let backend = super::backend(true);
    if backend == 0 || !super::policy::dimensions(w, h) {
        bail!("RExt unavailable")
    }
    let fps = fps.clamp(5, 144);
    let kb = RextEncoder::rate(w, h, quality, fps);
    let codec = Codec::wrap(unsafe {
        rev_encoder(
            backend,
            w as _,
            h as _,
            fps as _,
            kb as _,
            gop.unwrap_or(240) as _,
            4,
        )
    })?;
    let cfg = EncoderCfg::HWRAM(crate::hwcodec::HwRamEncoderConfig {
        width: w,
        height: h,
        quality,
        keyframe_interval: gop,
        mc_name: None,
        name: match backend {
            1 => "hevc_nvenc",
            2 => "hevc_qsv",
            _ => "hevc_vaapi",
        }
        .into(),
    });
    Ok((
        crate::codec::Encoder {
            codec: Box::new(RextEncoder {
                codec,
                width: w,
                height: h,
                kb,
                fps,
                backend,
                first: true,
                budget: Default::default(),
            }),
        },
        cfg,
    ))
}
impl EncoderApi for RextEncoder {
    fn new(_: EncoderCfg, _: bool) -> ResultType<Self> {
        bail!("RExt needs an explicit frame rate")
    }
    fn encode_to_message(&mut self, frame: EncodeInput, ms: i64) -> ResultType<VideoFrame> {
        let started = Instant::now();
        let (bytes, key) = self.codec.encode(frame.yuv()?, ms, self.kb)?;
        if (self.first || key) && (!key || super::policy::idr(bytes) != Some(true)) {
            bail!(ENCODE_NEED_SWITCH)
        }
        if !key && self.budget.overloaded(self.fps, started.elapsed()) {
            bail!(ENCODE_NEED_SWITCH)
        }
        self.first = false;
        let mut v = VideoFrame::new();
        v.set_h265s(EncodedVideoFrames {
            frames: vec![EncodedVideoFrame {
                data: Bytes::copy_from_slice(bytes),
                pts: ms,
                key,
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        });
        Ok(v)
    }
    fn yuvfmt(&self) -> EncodeYuvFormat {
        let n = self.width * self.height;
        EncodeYuvFormat {
            w: self.width,
            h: self.height,
            stride: vec![self.width; 3],
            u: n,
            v: n * 2,
            pixfmt: Pixfmt::I444,
        }
    }
    #[cfg(feature = "vram")]
    fn input_texture(&self) -> bool {
        false
    }
    fn set_quality(&mut self, r: f32) -> ResultType<()> {
        self.kb = Self::rate(self.width, self.height, r, self.fps);
        Ok(())
    }
    fn bitrate(&self) -> u32 {
        self.kb
    }
    fn support_changing_quality(&self) -> bool {
        self.backend != 3
    }
    fn latency_free(&self) -> bool {
        true
    }
    fn is_hardware(&self) -> bool {
        true
    }
    fn disable(&self) {
        super::revoke(true)
    }
}

#[derive(Default)]
pub struct Receiver {
    codec: Option<Codec>,
    pub rejected: bool,
    pub backend: i32,
}
impl Receiver {
    pub fn active(&self) -> bool {
        self.codec.is_some() || self.rejected
    }
    pub fn handle(
        &mut self,
        frames: &EncodedVideoFrames,
        rgb: &mut ImageRgb,
        skip: bool,
    ) -> ResultType<bool> {
        for frame in &frames.frames {
            if frame.key {
                if super::policy::idr(&frame.data) != Some(true) {
                    bail!("invalid RExt key")
                }
                if !super::available(false) {
                    bail!("no RExt decoder")
                }
                if self.codec.is_none() {
                    let backend = super::backend(false);
                    if backend == 0 {
                        bail!("RExt disabled")
                    }
                    self.codec = Some(Codec::wrap(unsafe { rev_decoder(backend) })?);
                    self.backend = backend;
                }
            }
            let codec = self
                .codec
                .as_mut()
                .ok_or_else(|| anyhow!("missing RExt IDR"))?;
            codec.decode(&frame.data, skip, rgb, false)?;
        }
        Ok(!frames.frames.is_empty())
    }
}
