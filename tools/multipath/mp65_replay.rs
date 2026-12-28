//! Synthetic scheduler regression. Run from the client repository with
//! rustc --edition=2021 tools/multipath/mp65_replay.rs -o /tmp/mp65 && /tmp/mp65
//! Counts *scheduling* opportunities only. No codec, renderer or network timings.
#[allow(dead_code)]
#[path = "../../src/gaming/controller.rs"]
mod controller;

fn main() {
    for fps in [30u32, 60, 90, 120] {
        let period = 1_000_000_000u64.div_ceil(fps as u64);
        for (case, work) in [
            ("light", [period / 3; 4]),
            ("overrun", [period + 300_000; 4]),
            ("burst", [period / 2, period / 2, period * 3, period / 3]),
        ] {
            let mut pacer = controller::Pacer::default();
            let (mut old, mut current, mut ordinary) = (0u64, 0u64, 0u64);
            let mut idx = 0;
            for i in 0..6000 {
                let cost = work[i % 4];
                let end = current + cost;
                let next = pacer.next(current, end, fps);
                assert!(next >= end && next - end <= period);
                current = next;
                // 1.0.8 ordinary sleep and game absolute deadline, ideal timers.
                ordinary += cost.max(period);
                idx = (idx + 1).max((old + cost) * fps as u64 / 1_000_000_000 + 1);
                old = (idx * 1_000_000_000).div_ceil(fps as u64);
            }
            if case == "overrun" {
                assert_eq!(current, ordinary);
                assert!(current < old);
            }
            println!("{fps} {case} old_ordinary_ms={} old_game_ms={} new_ms={}",
                ordinary/1_000_000, old/1_000_000, current/1_000_000);
        }
    }
}
