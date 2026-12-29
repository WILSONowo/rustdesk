//! Host-only state transitions. Keep only fixed categories, never peer strings.
use super::{elapsed, with};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Event {
    ms: u32,
    mode: u8,
    action: &'static str,
    stage: &'static str,
    result: &'static str,
    cost: u32,
}

pub(crate) fn begin(key: &str, action: &'static str) {
    with(|t| {
        if t.report.role != "host" { return; }
        let mode = match key {
            crate::privacy_mode::PRIVACY_MODE_IMPL_WIN_VIRTUAL_DISPLAY => 2,
            crate::privacy_mode::PRIVACY_MODE_IMPL_WIN_MAG
            | crate::privacy_mode::PRIVACY_MODE_IMPL_WIN_EXCLUDE_FROM_CAPTURE => 1,
            _ => 0,
        };
        let now = elapsed(t.start);
        let events = &mut t.report.detail.privacy;
        if let Some(last) = events.last_mut().filter(|e| e.result == "pending") {
            if action == last.action && mode == last.mode { return; }
            last.result = "cancelled";
            last.cost = now.saturating_sub(last.ms);
        }
        if events.len() == 16 { events.remove(0); }
        events.push(Event { ms: now, mode, action, stage: "request", result: "pending", cost: 0 });
    });
}

pub(crate) fn finish(stage: &'static str, result: &'static str) {
    with(|t| {
        if let Some(event) = t.report.detail.privacy.last_mut().filter(|e| e.result == "pending") {
            event.stage = stage;
            event.result = result;
            event.cost = elapsed(t.start).saturating_sub(event.ms);
        }
    });
}

pub(crate) fn failure(stage: &'static str, message: &str) {
    let text = message.to_ascii_lowercase();
    let has = |word: &str| text.contains(word);
    let reason = if has("missing: windowinjection") || has("inf file not found") {
        "missing"
    } else if has("denied") || has("permission") || has("os error 5)") {
        "denied"
    } else if has("timeout") || has("timed out") || has("deadline") {
        "timeout"
    } else if has("occupied") || has("someone else") {
        "busy"
    } else if has("unsupported") || has("not support") || has("not_support") {
        "unsupported"
    } else if has("cancel") {
        "cancelled"
    } else {
        "failed"
    };
    let stage = if has("driver") || has("inf file") { "driver" }
        else if has("windowinjection") { "component" }
        else if has("service") { "service" }
        else if has("changedisplay") || has("physical_display") || has("primary display") || has("virtual display") || has("physical display") { "display" }
        else { stage };
    finish(stage, reason);
}
