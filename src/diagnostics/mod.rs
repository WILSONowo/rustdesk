//! A fixed-schema, per-attempt desktop trace. No raw strings from a peer,
//! address, login ID, payload, keyboard input or log line enters a report.
#[cfg(test)]
static CONSENT_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(test)]
mod tests;
mod upload;
pub(crate) mod privacy;
pub(crate) use upload::revoke;

use base::config::keys;
use hbb_common::{config::Config, rand, tokio, Stream};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    future::Future,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Mutex, OnceLock, Weak,
    },
    time::{Duration, Instant},
};

tokio::task_local! {
    static CURRENT: RefCell<Trace>;
    static HANDSHAKE: RefCell<Handshake>;
}

// A working relay may be held while a second connection is still trying.
// Keep the winner's timing and pairing code, not the last completion's.
#[derive(Default)]
pub(crate) struct Handshake {
    transport: Option<u32>,
    secure: Option<u32>,
    trace: Option<String>,
}
pub(crate) async fn contend<T, E>(
    run: impl Future<Output = Result<T, E>>,
) -> Result<(T, Handshake), E> {
    HANDSHAKE
        .scope(RefCell::new(Handshake::default()), async {
            let value = run.await?;
            Ok((value, HANDSHAKE.with(|h| h.take())))
        })
        .await
}
pub(crate) fn won<T>((value, h): (T, Handshake)) -> T {
    with(|t| {
        t.report.stages.transport = h.transport;
        t.report.stages.secure = h.secure;
        if let Some(trace) = h.trace {
            t.report.trace = trace;
        } else if t.report.stages.secure.is_none() {
            t.report.trace = format!("{:032x}", rand::random::<u128>());
        }
    });
    value
}

#[derive(Default, Serialize)]
struct Stages {
    observed4: Option<u32>,
    observed6: Option<u32>,
    offer: Option<u32>,
    probed: Option<u32>,
    replied: Option<u32>,
    signal: Option<u32>,
    transport: Option<u32>,
    secure: Option<u32>,
    challenge: Option<u32>,
    credentials: Option<u32>,
    login: Option<u32>,
    capture: Option<u32>,
    encoded: Option<u32>,
    received: Option<u32>,
    decoded: Option<u32>,
    submitted: Option<u32>,
    painted: Option<u32>,
    requested: Option<u32>,
    split: Option<u32>,
}

#[derive(Serialize)]
struct Change {
    ms: u32,
    path: &'static str,
    cause: &'static str,
}

#[derive(Default, Serialize)]
struct Report {
    detail: Detail,
    schema: u8,
    trace: String,
    role: &'static str,
    version: &'static str,
    os: &'static str,
    arch: &'static str,
    state: &'static str,
    seq: u32,
    duration_ms: u32,
    flags: u16,
    nat: i32,
    attempted: u16,
    probes: u16,
    replies: u16,
    offers: u16,
    responses: u16,
    initial: &'static str,
    route: &'static str,
    changes: Vec<Change>,
    switches: u16,
    fallbacks: u16,
    codec: &'static str,
    encoder: &'static str,
    acceleration: &'static str,
    split_active: bool,
    capture: &'static str,
    issue: &'static str,
    stages: Stages,
    samples: u32,
    fps: Option<u32>,
    kbps: Option<u32>,
    rtt_ms: Option<u32>,
    jitter_ms: Option<u32>,
    loss_permille: Option<u32>,
    queue_peak: Option<u32>,
}

#[derive(Clone, Serialize)]
struct Reason { stage: &'static str, count: u16 }

#[derive(Default, Serialize)]
struct Recovery {
    result: &'static str,
    dials: u8,
    elapsed_ms: u32,
    frame_ms: Option<u32>,
    changed_ms: Option<u32>,
    #[serde(skip)]
    offset_ms: u32,
}

#[derive(Default, Serialize)]
struct Health {
    #[serde(skip_serializing_if = "str::is_empty")]
    pixel_path: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    true_color: Option<bool>,
    control_ms: Option<u32>,
    capture_ms: Option<u32>,
    encode_ms: Option<u32>,
    encode_gap_ms: Option<u32>,
    receive_ms: Option<u32>,
    decode_ms: Option<u32>,
    submit_ms: Option<u32>,
    paint_ms: Option<u32>,
    probes: u16,
}

#[derive(Default, Serialize)]
struct Detail {
    #[serde(skip_serializing_if = "Option::is_none")]
    health: Option<Health>,
    #[serde(skip_serializing_if = "str::is_empty")]
    end: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reasons: Vec<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery: Option<Recovery>,
    manual: bool,
    requests: u16,
    prompt: Option<u32>,
    last_request: Option<u32>,
    split_end: Option<u32>,
    ready: Option<u32>,
    selected: Option<u32>,
    physical: bool,
    quic_answer_ms: Option<u32>,
    authenticated_ms: Option<u32>,
    prepared_ms: Option<u32>,
    ready_ms: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    privacy: Vec<privacy::Event>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    media: Vec<MediaMark>,
    windows: Vec<Window>,
}

#[derive(Default, Serialize)]
struct Window {
    #[serde(skip_serializing_if = "Option::is_none")]
    codec: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pixel_path: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pipeline: Option<Pipeline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    playback: Option<Playback>,
    ms: u32,
    path: &'static str,
    target: Option<u32>,
    ceiling: Option<u32>,
    capacity: Option<u32>,
    viewers: Option<u32>,
    fps: Option<u32>,
    queue: Option<u32>,
    rtt: Option<u32>,
    kbps: Option<u32>,
    max_gap: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    no_frame_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dequeue_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    write_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_ms: Option<u32>,
    stalls: u32,
    split: bool,
}

pub(crate) fn quic_answer() {
    with(|t| { t.report.detail.quic_answer_ms.get_or_insert(elapsed(t.start)); });
}
pub(crate) fn media_phase(ready: bool) {
    with(|t| {
        let d = &mut t.report.detail;
        let slot = if ready { &mut d.ready_ms } else { &mut d.prepared_ms };
        slot.get_or_insert(elapsed(t.start));
    });
}

pub(crate) fn manual() { with(|t| t.report.detail.manual = true); }
pub(crate) fn physical() { with(|t| t.report.detail.physical = true); }
pub(crate) fn prompt() { with(|t| { t.report.detail.prompt.get_or_insert(elapsed(t.start)); }); }
pub(crate) fn ready() { with(|t| { t.report.detail.ready.get_or_insert(elapsed(t.start)); }); }
pub(crate) fn feedback(target: usize, ceiling: Option<usize>, capacity: Option<usize>) {
    with(|t| {
        t.pending.target = Some(target.min(144) as u32);
        t.pending.ceiling = ceiling.map(|n| n.min(144) as u32);
        t.pending.capacity = capacity.map(|n| n.min(10000) as u32);
    });
}

impl Trace {
    fn window(&mut self, force: bool) {
        if self.report.stages.login.is_none() { return; }
        let now = elapsed(self.start);
        if now <= self.window_ms || (!force && now - self.window_ms < 10000) { return; }
        if force && self.pending.fps.is_none() && self.pending.ceiling.is_none() { return; }
        let mut w = std::mem::take(&mut self.pending);
        w.ms = now;
        // Latest observed pair, read together even across an encoder switch.
        let sample = self.frame.activity.color_sample.load(Ordering::Relaxed);
        w.codec = ["unknown", "vp8", "vp9", "av1", "h264", "h265"].get((sample >> 8) as usize)
            .copied().filter(|name| *name != "unknown");
        w.pixel_path = Some(pixel_label(sample & 255)).filter(|path| !path.is_empty());
        if let Ok(mut samples) = self.frame.pipeline.try_lock() {
            w.pipeline = std::mem::take(&mut *samples).finish();
        }
        if self.report.role == "viewer" {
            let mut v = self.frame.playback.lock().unwrap();
            w.no_frame_ms = self.last_frame.map(|last| now.saturating_sub(last));
            let mut sample = std::mem::take(&mut *v);
            let tails = std::array::from_fn(|i| sample.observed[i].then(|| sample.hist[i].percentile(95)));
            [sample.queue_p95, sample.work_p95, sample.convert_p95, sample.submit_p95, sample.gap_p95] = tails;
            w.playback = Some(sample);
        }
        self.window_ms = now;
        w.path = self.report.route;
        w.rtt = self.report.rtt_ms;
        w.split = self.report.split_active;
        let windows = &mut self.report.detail.windows;
        if windows.len() >= 8 { windows.remove(0); }
        windows.push(w);
    }
}

pub(crate) fn host_rate(fps: u32, viewers: usize, tx: &crate::video_timing::Tx) {
    with(|t| {
        let (queue, write, pending) = tx.observed_delays();
        t.pending.dequeue_ms = t.pending.dequeue_ms.max(queue);
        t.pending.write_ms = t.pending.write_ms.max(write);
        t.pending.pending_ms = t.pending.pending_ms.max(pending);
        t.pending.ceiling = Some(fps.min(144));
        t.pending.viewers = Some(viewers.min(65535) as u32);
        t.window(false);
    });
}

struct Trace {
    pending: Window,
    window_ms: u32,
    last_frame: Option<u32>,
    start: Instant,
    generation: upload::Generation,
    last_upload: Instant,
    last_sample: Option<Instant>,
    previous_rtt: Option<u32>,
    frame: Arc<Frame>,
    first_reported: bool,
    fps_sum: u64,
    kbps_sum: u64,
    report: Report,
}

// The decoder and Flutter callback run on different threads. They receive
// just a clock and three once-only marks, never access to the full trace.
pub(crate) struct Frame {
    activity: Activity,
    start: Instant,
    decoded: AtomicU32,
    submitted: AtomicU32,
    painted: AtomicU32,
    authenticated: AtomicU32,
    media: Mutex<Vec<MediaMark>>,
    reasons: Mutex<Vec<Reason>>,
    await_submit: std::sync::atomic::AtomicBool,
    playback: Mutex<Playback>,
    pipeline: Mutex<Samples>,
    encoded: OnceLock<Encoded>,
}
pub(crate) type PaintHandle = Arc<Mutex<Weak<Frame>>>;

#[derive(Clone, Copy)]
struct Capture {
    pixel_path: u32,
    true_color: bool,
    at: Instant,
    method: &'static str,
    hardware: bool,
    acceleration: &'static str,
}

#[derive(Serialize)]
struct Pipeline {
    method: &'static str,
    accel: &'static str,
    frames: u32,
    changes: u32,
    grab_us: u32,
    convert_us: u32,
    encode_us: u32,
    tails_ms: [[u32;3];3],
}

#[derive(Default)]
struct Samples {
    last: Option<(&'static str, &'static str)>,
    frames: u32,
    changes: u32,
    sums: [u64; 3],
    hist: [crate::video_timing::Histogram;3],
}

impl Samples {
    fn push(&mut self, method: &'static str, accel: &'static str, costs: [u32; 3]) {
        if self.frames >= 65535 { return; }
        let mode = (method, accel);
        if self.last.replace(mode).is_some_and(|old| old != mode) {
            self.changes += 1;
        }
        self.frames += 1;
        for (h,us) in self.hist.iter_mut().zip(costs){h.add(us.div_ceil(1000));}
        for (sum, us) in self.sums.iter_mut().zip(costs) {
            *sum += us.min(10_000_000) as u64;
        }
    }

    fn finish(self) -> Option<Pipeline> {
        let (method, accel) = self.last?;
        let [grab_us, convert_us, encode_us] = self.sums.map(|n| (n / self.frames as u64) as u32);
        Some(Pipeline { method, accel, frames: self.frames, changes: self.changes,
            grab_us, convert_us, encode_us, tails_ms:self.hist.map(|h|[50,95,99].map(|p|h.percentile(p))) })
    }
}

thread_local! {
    static COSTS: Cell<Option<[u32; 3]>> = const { Cell::new(None) };
}

pub(crate) fn sampled_frame(gdi: bool, grab: Duration, convert: Duration) {
    if let Some(mut c) = SOURCE.get() {
        if cfg!(windows) { c.method = if gdi { "gdi" } else { "dxgi" }; }
        SOURCE.set(Some(c));
        COSTS.set(Some([grab.as_micros().min(10_000_000) as u32,
            convert.as_micros().min(10_000_000) as u32, 0]));
    }
}

pub(crate) fn encoded_cost(cost: Duration) {
    if let Some(mut sample) = COSTS.get() {
        sample[2] = cost.as_micros().min(10_000_000) as u32;
        COSTS.set(Some(sample));
    }
}

#[cfg(windows)]
pub(crate) fn local_timing_enabled() -> bool {
    upload::begin().is_some()
}

pub(crate) fn clear_cost() {
    COSTS.set(None);
}

struct Encoded {
    capture: Option<Capture>,
    ms: u32,
    codec: &'static str,
}

thread_local! {
    static SOURCE: Cell<Option<Capture>> = const { Cell::new(None) };
}

pub(crate) fn capture(
    at: Instant,
    method: &'static str,
    hardware: bool,
    acceleration: &'static str,
    i444: bool,
    true_color: bool,
    dual: bool,
) {
    let pixel_path = if dual {11} else if !i444 {1} else {match acceleration {
        "nvenc" => 3, "qsv" => 4, "vaapi" => 5, _ => 2,
    }};
    SOURCE.set(Some(Capture {
        pixel_path, true_color,
        at,
        method,
        hardware,
        acceleration,
    }));
}

fn color_sample(codec: scrap::CodecFormat, path: u32) -> u32 {
    use scrap::CodecFormat::*;
    let code = match codec { VP8 => 1, VP9 => 2, AV1 => 3, H264 => 4, H265 => 5, Unknown => 0 };
    (code << 8) | path
}

fn pixel_label(path: u32) -> &'static str {
    match path {
        1 => "420", 2 => "software444", 3 => "nvenc444", 4 => "qsv444", 5 => "va444",
        6 => "cuda_read444", 7 => "va_read444", 8 => "rext_rejected",
        9 => "avc_main", 10 => "avc_joined", 11 => "avc_adaptive", _ => "",
    }
}

fn codec_name(codec: scrap::CodecFormat) -> &'static str {
    use scrap::CodecFormat::*;
    match codec {
        VP8 => "vp8",
        VP9 => "vp9",
        H264 => "h264",
        H265 => "h265",
        AV1 => "av1",
        Unknown => "unknown",
    }
}

#[derive(Serialize)]
struct Playback {
    #[serde(skip)]
    hist: [crate::video_timing::Histogram;5],
    #[serde(skip)]
    observed: [bool;5],
    #[serde(skip_serializing_if = "Option::is_none")]
    queue_p95: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_p95: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    convert_p95: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    submit_p95: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gap_p95: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_resets: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    render_resets: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format_resets: Option<u32>,

    init_ms: Option<u32>,
    work_ms: Option<u32>,
    convert_ms: Option<u32>,
    callback_ms: Option<u32>,
    submit_gap_ms: Option<u32>,
    late: u32,
    failures: u32,
    no_output: u32,
    mixed: bool,
    output: &'static str,
    wait_ms: Option<u32>,
    decode_ms: Option<u32>,
    media_rtt: Option<u32>,
    received: u32,
    decoded: u32,
    submitted: u32,
    skipped: u32,
    mode: &'static str,
}
impl Default for Playback {
    fn default() -> Self {
        Self { hist: Default::default(), observed: [false;5],
            queue_p95: None, work_p95: None, convert_p95: None, submit_p95: None, gap_p95: None, display_resets: None, render_resets: None, format_resets: None,
            init_ms: None, work_ms: None, convert_ms: None, callback_ms: None,
            submit_gap_ms: None, late: 0, failures: 0, no_output: 0, mixed: false, output: "unknown", wait_ms: None, decode_ms: None, media_rtt: None, received: 0, decoded: 0, submitted: 0, skipped: 0, mode: "standard" }
    }
}

pub(crate) fn playback_cost(wait:Option<u32>, decode:Option<u32>, media:Option<u32>) {
    with(|t| {
        let mut p=t.frame.playback.lock().unwrap();
        p.wait_ms=p.wait_ms.max(wait);
        p.decode_ms=p.decode_ms.max(decode);
        p.media_rtt=media;
    });
}

#[derive(Clone, Serialize)]
struct MediaMark {
    attempt: u64,
    ms: u32,
    family: u32,
    stage: &'static str,
    value: u32,
}

pub(crate) fn media_mark(attempt: u64, family: u32, stage: &'static str) {
    if let Some(frame) = frame() { frame.media_mark(attempt, family, stage, 0); }
}

#[derive(Default)]
struct Activity {
    color_sample: AtomicU32,
    true_color: AtomicU32,
    control: AtomicU32,
    capture: AtomicU32,
    encode: AtomicU32,
    encode_gap: AtomicU32,
    decode: AtomicU32,
    submit: AtomicU32,
    paint: AtomicU32,
    probes: AtomicU32,
}

pub(crate) fn control(probe: bool) {
    with(|t| {
        let a = &t.frame.activity;
        if probe { a.probes.fetch_add(1, Ordering::Relaxed); }
        else { a.control.store(elapsed(t.start).max(1), Ordering::Relaxed); }
    });
}

impl Frame {
    pub(crate) fn media_mark(&self, attempt: u64, family: u32, stage: &'static str, value: u32) {
        let mut events = self.media.lock().unwrap();
        if events.len() == 24 { events.remove(0); }
        events.push(MediaMark { attempt, family, stage, ms: elapsed(self.start), value });
        if matches!(stage, "silent" | "quality" | "queue" | "switch_timeout" | "stream_timeout"
            | "transport" | "peer_fallback" | "rescue" | "upload_full" | "key_timeout" | "upload_closed"
            | "recheck_timeout" | "frame_open" | "frame_write" | "proof_write" | "backup_write" | "fallback" | "candidate" | "replaced" | "quic_idle" | "quic_close" | "stream_closed" | "control_closed") {
            let mut reasons = self.reasons.lock().unwrap();
            if let Some(entry) = reasons.iter_mut().find(|e| e.stage == stage) {
                entry.count = entry.count.saturating_add(1);
            } else { reasons.push(Reason { stage, count: 1 }); }
        }
        if matches!(stage, "key" | "primary_key") {
            self.await_submit.store(true, Ordering::Release);
        }
    }

    // The first callback after accepting a keyframe. Other displays may also
    // submit frames, so this does not claim to measure physical presentation.
    fn after_key(&self) {
        if !self.await_submit.swap(false, Ordering::AcqRel) { return; }
        let mut events = self.media.lock().unwrap();
        if let Some(mut mark) = events.iter().rev()
            .find(|e| matches!(e.stage, "key" | "primary_key")).cloned() {
            mark.stage = "submit";
            mark.ms = elapsed(self.start);
            if events.len() == 24 { events.remove(0); }
            events.push(mark);
        }
    }

    pub(crate) fn authenticated(&self) { self.mark(&self.authenticated); }

    pub(crate) fn decoder_reset(&self, reason: &str) {
        let mut p = self.playback.lock().unwrap();
        let count = match reason {
            "renderer" => &mut p.render_resets,
            "display" => &mut p.display_resets,
            _ => &mut p.format_resets,
        };
        *count = Some((count.unwrap_or(0) + 1).min(1_000_000));
    }

    pub(crate) fn processing(&self, wait: Duration, init: Option<Duration>, work: Duration,
        convert: Option<Duration>, callback: Option<Duration>, gap: Option<Duration>,
        output: Option<bool>, error: bool) {
        let mut p = self.playback.lock().unwrap();
        let peak = |x: Option<u32>, y: Option<Duration>| {
            x.max(y.map(|d| d.as_millis().min(60000) as u32))
        };
        for (i, d) in [Some(wait), Some(work), convert, callback, gap].into_iter().enumerate() {
            if let Some(d) = d {
                p.observed[i] = true;
                p.hist[i].add(d.as_micros().div_ceil(1000).min(3000) as u32);
            }
        }
        p.init_ms = peak(p.init_ms, init);
        p.work_ms = peak(p.work_ms, Some(work));
        p.convert_ms = peak(p.convert_ms, convert);
        p.callback_ms = peak(p.callback_ms, callback);
        p.submit_gap_ms = peak(p.submit_gap_ms, gap);
        if work >= Duration::from_millis(100) { p.late = (p.late + 1).min(1_000_000); }
        if error { p.failures = (p.failures + 1).min(1_000_000); }
        else if output.is_none() { p.no_output = (p.no_output + 1).min(1_000_000); }
        if let Some(pixel) = output {
            let kind = if pixel { "pixels" } else { "texture" };
            p.output = if p.output == "unknown" || p.output == kind { kind } else { "mixed" };
        }
    }

    pub(crate) fn playback_result(&self, submitted: bool, skipped: bool) {
        let now = elapsed(self.start).max(1);
        self.activity.decode.store(now, Ordering::Relaxed);
        if submitted { self.activity.submit.store(now, Ordering::Relaxed); }
        if submitted && self.await_submit.load(Ordering::Acquire) { self.after_key(); }
        let mut v = self.playback.lock().unwrap();
        if v.decoded < 1_000_000 {
            v.decoded += 1;
            if submitted { v.submitted += 1; }
            else if skipped { v.skipped += 1; }
        }
    }
    pub(crate) fn has_submission(&self) -> bool {
        self.submitted.load(Ordering::Relaxed) != 0
    }
    pub(crate) fn viewer_color(&self, codec: scrap::CodecFormat, path: u32, requested: bool) {
        self.activity.color_sample.store(color_sample(codec, path), Ordering::Relaxed);
        self.activity.true_color.store(if requested {2} else {1}, Ordering::Relaxed);
    }
    pub(crate) fn encoded(&self, frame: &base::message_proto::VideoFrame) {
        let now = elapsed(self.start).max(1);
        let a = &self.activity;
        let prev = a.encode.fetch_max(now, Ordering::Relaxed);
        if prev != 0 { a.encode_gap.fetch_max(now.saturating_sub(prev), Ordering::Relaxed); }
        if let Some(c) = SOURCE.get() {
            a.color_sample.store(color_sample(scrap::CodecFormat::from(frame), c.pixel_path), Ordering::Relaxed);
            a.true_color.store(if c.true_color {2} else {1}, Ordering::Relaxed);
            a.capture.fetch_max(now.saturating_sub(elapsed(c.at)).max(1), Ordering::Relaxed);
        }
        if let (Some(c), Some(cost)) = (SOURCE.get(), COSTS.get()) {
            if let Ok(mut samples) = self.pipeline.try_lock() {
                samples.push(c.method, c.acceleration, cost);
            }
        }
        if self.encoded.get().is_some() { return; }
        let _ = self.encoded.set(Encoded {
            capture: SOURCE.get(),
            ms: elapsed(self.start),
            codec: codec_name(scrap::CodecFormat::from(frame)),
        });
    }
    fn mark(&self, slot: &AtomicU32) {
        let _ = slot.compare_exchange(
            0,
            elapsed(self.start).max(1),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
    pub(crate) fn decoded(&self) {
        self.mark(&self.decoded);
    }
    pub(crate) fn submitted(&self) {
        self.mark(&self.submitted);
    }
    pub(crate) fn painted(&self) {
        if self.decoded.load(Ordering::Relaxed) > 0 {
            self.activity.paint.store(elapsed(self.start).max(1), Ordering::Relaxed);
            self.mark(&self.painted);
        }
    }
}

fn elapsed(start: Instant) -> u32 {
    start.elapsed().as_millis().min(u32::MAX as u128) as u32
}

pub(crate) fn frame() -> Option<Arc<Frame>> {
    CURRENT.try_with(|t| t.borrow().frame.clone()).ok()
}

fn with(f: impl FnOnce(&mut Trace)) {
    let _ = CURRENT.try_with(|t| {
        let mut t = t.borrow_mut();
        if t.generation.process == upload::epoch() {
            f(&mut t)
        }
    });
}

// The full option map may be stale in another settings window. Only this
// local choice path is allowed to change consent, never a remote policy.
pub(crate) fn apply_choice(value: &str) -> Option<String> {
    if value != "N" && value != "Y" {
        return None;
    }
    revoke();
    let stamp = if value == "Y" {
        format!("1-{:016x}", rand::random::<u64>())
    } else {
        "off".to_owned()
    };
    store_choice(value, &stamp);
    Some(stamp)
}

pub(crate) fn store_choice(value: &str, stamp: &str) {
    static CHOICE_LOCK: Mutex<()> = Mutex::new(());
    let _guard = CHOICE_LOCK.lock().unwrap();
    // Reject reports throughout the transition, even if the app exits.
    Config::set_option(keys::OPTION_REV_NOTICE.to_owned(), "".into());
    Config::set_option(keys::OPTION_REV_DIAGNOSTICS.to_owned(), value.into());
    Config::set_option(keys::OPTION_REV_NOTICE.to_owned(), stamp.into());
}

pub(crate) fn preserve_choice(options: &mut std::collections::HashMap<String, String>) {
    for key in [keys::OPTION_REV_DIAGNOSTICS, keys::OPTION_REV_NOTICE] {
        let value = Config::get_option(key);
        if value.is_empty() {
            options.remove(key);
        } else {
            options.insert(key.into(), value);
        }
    }
}

fn flags() -> u16 {
    [
        Config::get_option(keys::OPTION_ALLOW_ADAPTIVE_VIDEO) != "N",
        crate::get_tcp_punch_enabled(),
        crate::get_local_option(keys::OPTION_ENABLE_UDP_PUNCH) != "N",
        crate::get_local_option(keys::OPTION_ENABLE_IPV6_PUNCH) != "N",
        Config::get_option(keys::OPTION_ENABLE_QUIC_RELAY) != "N",
        Config::get_option(keys::OPTION_ENABLE_BACKUP_CONNECTION) != "N",
        crate::get_local_option(keys::OPTION_ENABLE_WEBRTC) == "Y",
        Config::is_proxy(),
        crate::is_udp_disabled(),
        !Config::get_option("relay-server").is_empty(),
    ]
    .into_iter()
    .enumerate()
    .fold(0, |bits, (i, b)| bits | (u16::from(b) << i))
}

pub(crate) async fn watch<T>(viewer: bool, desktop: bool, run: impl Future<Output = T>) -> T {
    let Some(generation) = desktop.then(upload::begin).flatten() else {
        return run.await;
    };
    let mut trace = Trace::new(viewer, generation);
    trace.report.flags = flags();
    trace.report.nat = Config::get_nat_type().clamp(0, 2);
    CURRENT
        .scope(RefCell::new(trace), async {
            let value = run.await;
            with(|t| t.finish());
            value
        })
        .await
}

impl Trace {
    fn new(viewer: bool, generation: upload::Generation) -> Self {
        let start = Instant::now();
        Self {
            start,
            generation,
            pending: Window::default(),
            window_ms: 0,
            last_frame: None,
            last_sample: None,
            last_upload: start,
            previous_rtt: None,
            fps_sum: 0,
            kbps_sum: 0,
            first_reported: false,
            frame: Arc::new(Frame {
                activity: Activity::default(),
                start,
                decoded: 0.into(),
                submitted: 0.into(),
                painted: 0.into(),
                authenticated: 0.into(),
                media: Default::default(),
                reasons: Default::default(),
                await_submit: Default::default(),
                playback: Mutex::default(),
                pipeline: Mutex::default(),
                encoded: OnceLock::new(),
            }),
            report: Report {
                schema: 2,
                trace: format!("{:032x}", rand::random::<u128>()),
                role: if viewer { "viewer" } else { "host" },
                version: crate::PRODUCT_VERSION,
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
                initial: "unknown",
                route: "unknown",
                codec: "unknown",
                encoder: "unknown",
                acceleration: "unknown",
                capture: "unknown",
                ..Default::default()
            },
        }
    }

    fn emit(&mut self, state: &'static str) {
        if (self.report.role == "host" || self.report.detail.manual) && self.report.stages.login.is_none() {
            return;
        }
        let r = &mut self.report;
        r.seq = r.seq.saturating_add(1);
        r.state = state;
        // The encoder can mark its first frame during this snapshot.
        let read = |a: &AtomicU32| match a.load(Ordering::Relaxed) {
            0 => None,
            n => Some(n),
        };
        r.stages.decoded = read(&self.frame.decoded);
        r.stages.submitted = read(&self.frame.submitted);
        r.stages.painted = read(&self.frame.painted);
        if let Some(e) = self.frame.encoded.get() {
            r.stages.encoded = Some(e.ms);
            r.codec = e.codec;
            if let Some(c) = e.capture {
                r.stages.capture =
                    c.at.checked_duration_since(self.start)
                        .map(|x| x.as_millis().min(u32::MAX as u128) as u32);
                r.encoder = if c.hardware { "hardware" } else { "software" };
                r.capture = c.method;
                r.acceleration = c.acceleration;
            }
        }
        r.detail.media = self.frame.media.lock().unwrap().clone();
        r.detail.reasons = self.frame.reasons.lock().unwrap().clone();
        if let Some(rec) = r.detail.recovery.as_mut() {
            if let Some(ms) = r.stages.submitted {
                rec.frame_ms = Some(ms.saturating_add(rec.offset_ms));
                rec.result = "submitted";
            }
        }
        r.duration_ms = elapsed(self.start).max(1);
        let a = &self.frame.activity;
        let age = |v: u32| r.duration_ms.saturating_sub(v).min(60000);
        if r.stages.login.is_some() {
            r.detail.health = Some(Health {
                pixel_path: pixel_label(a.color_sample.load(Ordering::Relaxed) & 255),
                true_color: match a.true_color.load(Ordering::Relaxed) {1=>Some(false), 2=>Some(true), _=>None},
                control_ms: read(&a.control).map(age),
                capture_ms: read(&a.capture).map(age),
                encode_ms: read(&a.encode).map(age),
                encode_gap_ms: read(&a.encode_gap).map(|v| v.min(60000)),
                receive_ms: self.last_frame.map(age),
                decode_ms: read(&a.decode).map(age),
                submit_ms: read(&a.submit).map(age),
                paint_ms: read(&a.paint).map(age),
                probes: a.probes.load(Ordering::Relaxed).min(65535) as u16,
            });
        }
        r.detail.authenticated_ms = read(&self.frame.authenticated).filter(|ms| *ms <= r.duration_ms);
        self.last_upload = Instant::now();
        upload::submit(r, self.generation);
    }

    fn finish(&mut self) {
        self.window(true);
        let failed = self.report.stages.login.is_none();
        if failed && self.report.issue.is_empty() {
            self.report.issue = if self.report.stages.challenge.is_some() {
                "authorization"
            } else {
                "transport"
            };
        }
        if !failed
            && self.report.issue.is_empty()
            && self.report.role == "viewer"
            && self.report.stages.received.is_none()
            && elapsed(self.start).saturating_sub(self.report.stages.login.unwrap_or_default())
                >= 5000
        {
            self.report.issue = "no_frame";
        }
        self.emit(if failed { "failed" } else { "ended" });
    }
    fn path(&mut self, path: &'static str, cause: &'static str) {
        let r = &mut self.report;
        if path == "unknown" || path == r.route {
            return;
        }
        if r.initial == "unknown" {
            r.initial = path;
        } else {
            r.switches = r.switches.saturating_add(1);
        }
        if cause == "fallback" || cause == "backup" {
            r.fallbacks = r.fallbacks.saturating_add(1)
        }
        r.route = path;
        if r.changes.len() < 16 {
            r.changes.push(Change {
                ms: elapsed(self.start),
                path,
                cause,
            });
        }
    }
}

pub(crate) fn observed(v4: bool, v6: bool, quic: bool) {
    with(|t| {
        let now = elapsed(t.start);
        if v4 {
            t.report.stages.observed4.get_or_insert(now);
        }
        if v6 || quic {
            t.report.stages.observed6.get_or_insert(now);
        }
        if quic {
            t.report.attempted |= 1 << 4;
        }
    });
}
// Only authenticated MP probes originating in the first-connection race.
// These are NOT one-for-one with iterations of the hbbs negotiation.
pub(crate) fn probe(reply: bool) {
    with(|t| {
        let r = &mut t.report;
        if reply {
            r.replies = r.replies.saturating_add(1);
            r.stages.replied.get_or_insert(elapsed(t.start));
        } else {
            r.probes = r.probes.saturating_add(1);
            r.stages.probed.get_or_insert(elapsed(t.start));
        }
    });
}
pub(crate) fn credentials() {
    with(|t| {
        t.report.detail.requests = t.report.detail.requests.saturating_add(1);
        t.report.detail.last_request = Some(elapsed(t.start));
        t.report.stages.credentials.get_or_insert(elapsed(t.start));
    });
}
pub(crate) fn requested() {
    with(|t| {
        t.report.stages.requested.get_or_insert(elapsed(t.start));
    });
}
fn route_label(label: &str) -> &'static str {
    match label {
        "QUIC/IPv4" | "Relay + QUIC/IPv4" => "quic4",
        "QUIC/IPv6" | "Relay + QUIC/IPv6" => "quic6",
        "TCP" => "tcp",
        "TCP/IPv4" => "tcp4",
        "TCP/IPv6" => "tcp6",
        "UDP" => "udp4",
        "IPv6" => "udp6",
        "WebRTC" => "webrtc4",
        "WebRTC/IPv6" => "webrtc6",
        "Relay" => "relay",
        "WebSocket" => "ws",
        "Relay + QUIC relay" | "QUIC relay" => "quic_relay",
        "Relay + TLS video" | "alternative TLS relay" => "tls_relay",
        _ => "unknown",
    }
}

pub(crate) fn pair(viewer_ephemeral: &[u8], host_ephemeral: &[u8]) {
    with(|t| {
        // Both inputs are freshly generated public values already sent on this
        // connection. No persistent identity or session key enters the digest.
        if viewer_ephemeral.len() == 32 && host_ephemeral.len() == 32 {
            let digest = Sha256::new()
                .chain_update(b"rev/attempt/v1")
                .chain_update(viewer_ephemeral)
                .chain_update(host_ephemeral)
                .finalize();
            t.report.trace = digest[..16]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
        }
        t.report.stages.secure = Some(elapsed(t.start));
        let _ = HANDSHAKE.try_with(|h| {
            let mut h = h.borrow_mut();
            h.secure = t.report.stages.secure;
            h.trace = Some(t.report.trace.clone());
        });
    });
}

pub(crate) fn offer(tcp: bool, udp: bool, v6: bool, webrtc: bool, force: bool) {
    with(|t| {
        let r = &mut t.report;
        r.stages.offer.get_or_insert(elapsed(t.start));
        r.offers = r.offers.saturating_add(1);
        r.attempted |= u16::from(tcp)
            | (u16::from(udp) << 1)
            | (u16::from(v6) << 2)
            | (u16::from(webrtc) << 3);
        r.flags |= u16::from(force) << 10;
    });
}

pub(crate) fn signal() {
    with(|t| {
        t.report.responses = t.report.responses.saturating_add(1);
        t.report.stages.signal.get_or_insert(elapsed(t.start));
    });
}
pub(crate) fn transport() {
    with(|t| {
        if t.report.stages.secure.take().is_some() {
            t.report.trace = format!("{:032x}", rand::random::<u128>());
        }
        t.report.stages.transport = Some(elapsed(t.start));
        let _ = HANDSHAKE.try_with(|h| {
            h.replace(Handshake {
                transport: t.report.stages.transport,
                ..Default::default()
            })
        });
    });
}
pub(crate) fn connected(label: &str) {
    with(|t| {
        t.report.detail.selected = Some(elapsed(t.start));
        t.path(route_label(label), "initial");
    });
}
pub(crate) fn challenge() {
    with(|t| {
        t.report.stages.challenge.get_or_insert(elapsed(t.start));
    });
}
pub(crate) fn login() {
    with(|t| {
        if t.report.stages.login.is_none() {
            t.report.stages.login = Some(elapsed(t.start));
            t.report.issue = "";
            t.emit("connected");
        }
    });
}
pub(crate) fn received() {
    with(|t| {
        let now = elapsed(t.start);
        {
            let mut v = t.frame.playback.lock().unwrap();
            v.received = (v.received + 1).min(1_000_000);
        }
        if let Some(last) = t.last_frame.replace(now) {
            let gap = now.saturating_sub(last);
            t.pending.max_gap = Some(t.pending.max_gap.unwrap_or(0).max(gap));
            if gap >= 250 { t.pending.stalls = t.pending.stalls.saturating_add(1); }
        }
        t.report.stages.received.get_or_insert(now);
    });
}
pub(crate) fn split() {
    with(|t| {
        if !t.report.split_active { t.window(true); }
        t.report.split_active = true;
        t.report.stages.split.get_or_insert(elapsed(t.start));
    });
}
pub(crate) fn switched(label: &str) {
    with(|t| {
        if !t.report.split_active { t.window(true); }
        t.report.split_active = true;
        t.report.stages.split.get_or_insert(elapsed(t.start));
        t.path(route_label(label), "switch");
    });
}
pub(crate) fn fallback() {
    with(|t| {
        t.window(true);
        t.report.detail.split_end = Some(elapsed(t.start));
        t.report.split_active = false;
        t.path(t.report.initial, "fallback");
    });
}
pub(crate) fn backup(label: &str) {
    with(|t| {
        t.window(true);
        let old = t.report.fallbacks;
        t.path(route_label(label), "backup");
        t.report.fallbacks = old.saturating_add(1);
    });
}
pub(crate) fn ended(stage: &'static str) {
    with(|t| {
        if t.report.detail.end.is_empty() { t.report.detail.end = stage; }
    });
}

pub(crate) fn recovery(since: tokio::time::Instant, stage: &'static str) {
    with(|t| {
        let rec = t.report.detail.recovery.get_or_insert_with(Recovery::default);
        rec.elapsed_ms = since.elapsed().as_millis().min(60000) as u32;
        rec.offset_ms = rec.elapsed_ms.saturating_sub(elapsed(t.start));
        if stage == "changed" { rec.changed_ms.get_or_insert(rec.elapsed_ms); }
        else { rec.result = stage; }
        if stage == "dial" { rec.dials = rec.dials.saturating_add(1); }
    });
}

pub(crate) fn issue(error: &str) {
    with(|t| {
        let err = error
            .get(..error.len().min(512))
            .unwrap_or_default()
            .to_ascii_lowercase();
        t.report.issue = if err.contains("timeout")
            || err.contains("timed out")
            || err.contains("elapsed")
        {
            "timeout"
        } else if err.contains("secure")
            || err.contains("handshake")
            || err.contains("key mismatch")
        {
            "handshake"
        } else if err.contains("offline") || err.contains("does not exist") {
            "offline"
        } else if err.contains("password") || err.contains("permission") || err.contains("authoriz")
        {
            "authorization"
        } else if err.contains("reset") || err.contains("closed") {
            "reset"
        } else if err.contains("cancel") {
            "canceled"
        } else if err.contains("rendezvous") {
            "signal"
        } else {
            "transport"
        };
    });
}

pub(crate) fn delay(value: u32) {
    with(|t| {
        let rtt = value.min(60_000);
        if let Some(last) = t.previous_rtt.replace(rtt) {
            let delta = last.abs_diff(rtt);
            t.report.jitter_ms = Some((t.report.jitter_ms.unwrap_or(delta) * 3 + delta) / 4);
        }
        t.report.rtt_ms = Some(rtt);
    });
}

pub(crate) fn cancel_pending() {
    with(|t| {
        if t.report.stages.login.is_none() {
            t.report.issue = "canceled"
        }
    });
}
pub(crate) fn host_tick() {
    with(|t| {
        if t.report.stages.login.is_none() {
            return;
        }
        if !t.first_reported && t.frame.encoded.get().is_some() {
            t.first_reported = true;
            t.emit("frame");
        }
        if t.last_upload.elapsed() >= Duration::from_secs(60) {
            t.emit("sample")
        }
    });
}

pub(crate) fn video(
    fps: u32,
    bytes_per_second: usize,
    queue: impl FnOnce() -> usize,
    codec: scrap::CodecFormat,
    stream: &Stream,
) {
    with(|t| {
        if t.report.stages.login.is_none() {
            return;
        }
        if !t.first_reported && t.frame.submitted.load(Ordering::Relaxed) != 0 {
            t.first_reported = true;
            t.emit("frame");
        }
        let depth = queue().min(65535) as u32;
        t.pending.queue = Some(t.pending.queue.unwrap_or(0).max(depth));
        t.pending.fps = Some(fps.min(1000));
        t.pending.kbps = Some((bytes_per_second as u64 / 125).min(10_000_000) as u32);
        t.window(false);
        if t.last_sample
            .is_some_and(|last| last.elapsed() < Duration::from_secs(5))
        {
            return;
        }
        t.last_sample = Some(Instant::now());
        let r = &mut t.report;
        r.samples = r.samples.saturating_add(1);
        t.fps_sum += u64::from(fps.min(1000));
        t.kbps_sum += (bytes_per_second as u64 / 125).min(10_000_000);
        r.fps = Some((t.fps_sum / u64::from(r.samples)) as u32);
        r.kbps = Some((t.kbps_sum / u64::from(r.samples)) as u32);
        r.queue_peak = Some(
            r.queue_peak
                .unwrap_or_default()
                .max(depth),
        );
        r.codec = codec_name(codec);
        if let Some(conn) = crate::multipath::first_quic::connection(stream) {
            let stats = conn.stats().path;
            if stats.sent_packets > 0 {
                r.loss_permille = Some(
                    (stats.lost_packets.saturating_mul(1000) / stats.sent_packets).min(1000) as u32,
                );
            }
        }
        if t.last_upload.elapsed() >= Duration::from_secs(60) {
            t.emit("sample")
        }
    });
}
