use super::*;
use serde_json::Value;

fn trace(viewer: bool) -> Trace {
    Trace::new(
        viewer,
        upload::Generation {
            process: upload::epoch(),
            consent: 0,
        },
    )
}

#[test]
fn unapproved_hosts_do_not_report_and_viewers_have_only_a_category() {
    let mut host = trace(false);
    host.finish();
    assert_eq!(host.report.seq, 0);
    let mut viewer = trace(true);
    viewer.finish();
    assert_eq!(
        (viewer.report.state, viewer.report.issue),
        ("failed", "transport")
    );
    let mut connected = trace(true);
    connected.start -= Duration::from_secs(8);
    connected.report.stages.login = Some(1000);
    connected.finish();
    assert_eq!(connected.report.issue, "no_frame");
}

#[test]
fn bound_changes_and_reject_raw_labels() {
    let mut t = trace(true);
    assert_eq!(route_label("Relay user@test 1234"), "unknown");
    for _ in 0..40000 {
        t.path("relay", "fallback");
        t.path("quic6", "switch");
    }
    assert_eq!(t.report.changes.len(), 16);
    assert_eq!(t.report.switches, u16::MAX);
    assert!(serde_json::to_vec(&t.report).unwrap().len() < 4096);
}

#[tokio::test(flavor = "current_thread")]
async fn held_winning_relay_retains_its_own_handshake() {
    let _guard = CONSENT_TEST.lock().unwrap();
    CURRENT
        .scope(RefCell::new(trace(true)), async {
            let held = contend(async {
                transport();
                pair(&[1; 32], &[2; 32]);
                Ok::<_, ()>(7)
            })
            .await
            .unwrap();
            let original = CURRENT.with(|t| t.borrow().report.trace.clone());
            let other = contend(async {
                transport();
                pair(&[3; 32], &[4; 32]);
                Ok::<_, ()>(9)
            })
            .await
            .unwrap();
            assert_ne!(held.1.trace, other.1.trace);
            assert_eq!(won(held), 7);
            assert_eq!(CURRENT.with(|t| t.borrow().report.trace.clone()), original);
        })
        .await;
}

#[test]
fn clock_cannot_paint_before_decode() {
    let t = trace(true);
    t.frame.painted();
    assert_eq!(t.frame.painted.load(Ordering::Relaxed), 0);
    t.frame.decoded();
    t.frame.submitted();
    t.frame.painted();
    let first = t.frame.painted.load(Ordering::Relaxed);
    assert!(first > 0);
    t.frame.painted();
    assert_eq!(t.frame.painted.load(Ordering::Relaxed), first);
}

#[tokio::test(flavor = "current_thread")]
async fn paired_scope_first_frame_and_no_raw_data() {
    let _guard = CONSENT_TEST.lock().unwrap();
    let mut rows = vec![];
    for viewer in [true, false] {
        let r = CURRENT
            .scope(RefCell::new(trace(viewer)), async {
                if viewer {
                    observed(true, true, true);
                    offer(true, true, true, false, false);
                    signal();
                    probe(false);
                    probe(true);
                }
                transport();
                pair(&[32; 32], &[42; 32]);
                connected("QUIC/IPv6");
                challenge();
                if viewer {
                    credentials();
                }
                login();
                login();
                requested();
                split();
                delay(41);
                delay(65);
                let f = frame().unwrap();
                if viewer {
                    received();
                    feedback(60, Some(58), Some(75));
                    CURRENT.with(|cell| {
                        let mut t=cell.borrow_mut();
                        t.start -= Duration::from_secs(11);
                        t.window(false);
                        assert_eq!(t.report.detail.windows[0].ceiling,Some(58));
                    });
                    f.decoded();
                    f.submitted();
                    f.painted();
                } else {
                    capture(Instant::now(), "x11", false, "cpu", false, false, false);
                    #[cfg(windows)]
                    {
                        capture(Instant::now(), "dxgi", true, "vram", false, false, false);
                        sampled_frame(false, Duration::from_micros(1200), Duration::ZERO);
                        encoded_cost(Duration::from_micros(2200));
                    }
                    f.encoded(&Default::default());
                    host_tick();
                    #[cfg(windows)]
                    CURRENT.with(|cell| {
                        let mut t = cell.borrow_mut();
                        t.start -= Duration::from_secs(11);
                        t.window(false);
                        assert_eq!(t.report.detail.windows[0].pipeline.as_ref().unwrap().encode_us, 2200);
                        assert_eq!(t.report.detail.windows[0].pipeline.as_ref().unwrap().tails_ms[2], [3;3]);
                    });
                }
                switched("QUIC relay");
                fallback();
                issue("Peer 192.0.2.23 super-sensitive session reset");
                CURRENT.with(|cell| {
                    let mut t = cell.borrow_mut();
                    t.finish();
                    serde_json::to_value(&t.report).unwrap()
                })
            })
            .await;
        assert_eq!(r["trace"].as_str().unwrap().len(), 32);
        assert_eq!(r["issue"], "reset");
        assert_eq!(r["fallbacks"], 1);
        assert_eq!(r["switches"], 2);
        assert_eq!(r["jitter_ms"], 24);
        assert_eq!(r["seq"], if viewer { 2 } else { 3 });
        assert_eq!(r["initial"], "quic6");
        assert_eq!(r["route"], "quic6");
        assert_eq!(r["attempted"], if viewer { 23 } else { 0 });
        assert_ne!(r["stages"]["split"], Value::Null);
        assert_eq!(r["stages"]["encoded"].is_null(), viewer);
        assert_ne!(r["stages"]["painted"].is_null(), viewer);
        assert!(!r.to_string().contains("192.0") && !r.to_string().contains("sensitive"));
        rows.push(r);
    }
    assert!(frame().is_none());
    assert_eq!(rows[0]["trace"], rows[1]["trace"]);
    if let Ok(path) = std::env::var("REV_TEST_SYNTHETIC_TRACE") {
        std::fs::write(path, serde_json::to_vec(&rows).unwrap()).unwrap();
    }
}

#[test]
fn mp61_capture_tracks_changes_per_window() {
    let mut s = super::Samples::default();
    assert!(super::Samples::default().finish().is_none());
    s.push("dxgi", "vram", [50, 5, 100]);
    s.push("gdi", "qsv", [150, 15, u32::MAX]);
    let p = s.finish().unwrap();
    assert_eq!((p.method, p.accel, p.frames, p.changes), ("gdi", "qsv", 2, 1));
    assert_eq!((p.grab_us, p.convert_us, p.encode_us), (100, 10, 5_000_050));
}

#[test]
fn playback_only_counts_decoded_frames_in_their_window() {
    let mut t = trace(true);
    t.report.stages.login = Some(1);
    t.start -= Duration::from_secs(12);
    t.frame.playback_result(true, false);
    t.frame.playback_result(false, true);
    t.window(false);
    let v = t.report.detail.windows[0].playback.as_ref().unwrap();
    assert_eq!((v.decoded, v.submitted, v.skipped), (2, 1, 1));
    assert_eq!(t.frame.playback.lock().unwrap().decoded, 0);
    let mut host = trace(false);
    host.report.stages.login = Some(1);
    host.start -= Duration::from_secs(12);
    host.window(false);
    assert!(host.report.detail.windows[0].playback.is_none());
}

#[test]
fn mp65_processing_peaks_do_not_leak_across_windows() {
    let mut t = trace(true);
    t.report.stages.login = Some(1);
    t.start -= Duration::from_secs(11);
    let ms = Duration::from_millis;
    t.frame.processing(ms(8), Some(ms(9)), ms(140), Some(ms(13)), Some(ms(3)),
        Some(ms(90000)), Some(true), false);
    t.frame.processing(ms(8), None, ms(10), None, None, None, None, true);
    t.frame.processing(ms(8), None, ms(1), None, None, None, None, false);
    t.frame.viewer_color(scrap::CodecFormat::H264, 10, true);
    t.window(false);
    let w = t.report.detail.windows[0].playback.as_ref().unwrap();
    assert_eq!(w.no_output, 1);
    assert_eq!((w.queue_p95, w.convert_p95, w.gap_p95), (Some(8), Some(16), Some(3000)));
    assert_eq!(t.report.detail.windows[0].codec, Some("h264"));
    assert_eq!(t.report.detail.windows[0].pixel_path, Some("avc_joined"));
    assert_eq!((w.init_ms, w.work_ms, w.convert_ms), (Some(9), Some(140), Some(13)));
    assert_eq!((w.late, w.failures, w.submit_gap_ms), (1, 1, Some(60000)));
    assert_eq!(w.output, "pixels");
    assert!(t.frame.playback.lock().unwrap().work_ms.is_none());
}

#[test]
fn mp66_open_gap_does_not_require_a_later_frame() {
    let mut t = trace(true);
    t.report.stages.login = Some(1);
    t.start -= Duration::from_secs(14);
    t.last_frame = Some(1000);
    t.window(false);
    let w = &t.report.detail.windows[0];
    assert!(w.no_frame_ms.unwrap() >= 13000);
    assert_eq!((w.stalls, w.max_gap), (0, None));
}

#[test]
fn mp66_pending_video_measured_before_completion() {
    let tx = crate::video_timing::Tx::default();
    let at = Instant::now() - Duration::from_millis(125);
    tx.push(at, &Default::default());
    assert!(tx.observed_delays().2.unwrap() >= 125);
    let mut ticket = tx.ticket(at);
    ticket.start(1);
    drop(ticket);
    let (queue, write, pending) = tx.observed_delays();
    assert!(queue.unwrap() >= 125 && write.is_some() && pending.is_none());
    assert_eq!(tx.observed_delays(), (None, None, None));
}

#[test]
fn mp74_direct_health_requires_login() {
    let mut t = trace(true);
    t.report.detail.manual = true;
    t.emit("failed");
    assert_eq!(t.report.seq, 0);
    t.report.stages.login = Some(0);
    t.frame.media_mark(1,11,"candidate",0);
    t.emit("ended");
    assert_eq!(t.report.fallbacks,0);
    assert_eq!(t.report.detail.reasons[0].stage,"candidate");
    assert!(t.report.detail.health.is_some());
}
