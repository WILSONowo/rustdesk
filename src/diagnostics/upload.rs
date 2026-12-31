//! Separate, lossy diagnostics channel. Never send to a user-supplied API,
//! follow redirects, or retain data on disk. No client cookies or log text.
use super::Report;
use base::config::keys::{OPTION_REV_DIAGNOSTICS, OPTION_REV_NOTICE};
use hbb_common::{
    config::Config,
    proxy::{Proxy, ProxyScheme},
    tokio::{self, sync::Notify},
};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
    time::Duration,
};

const ENDPOINT: &str = "https://remote.neko-arc.top/api/rev/diagnostics/v1";
const MAX_BYTES: usize = 32 * 1024;
const CAPACITY: usize = 32;
static EPOCH: AtomicU64 = AtomicU64::new(1);
static WORKER: OnceLock<bool> = OnceLock::new();
static WAKE: Notify = Notify::const_new();
static PENDING: Mutex<VecDeque<(Generation, Vec<u8>, bool)>> = Mutex::new(VecDeque::new());

// This local consent token is never serialized. A quick off-on transition
// invalidates all old reports, including pending reports in other windows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Generation {
    pub(super) process: u64,
    pub(super) consent: u64,
}

fn allowed(value: &str, notice: &str) -> Option<u64> {
    if !matches!(value, "" | "Y") {
        return None;
    }
    let tag = notice.strip_prefix("1-")?;
    if tag.len() != 16 || !tag.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(tag, 16).ok()
}

pub(super) fn begin() -> Option<Generation> {
    let process = epoch();
    let consent = allowed(
        &Config::get_option(OPTION_REV_DIAGNOSTICS),
        &Config::get_option(OPTION_REV_NOTICE),
    )?;
    Some(Generation { process, consent })
}

pub(super) fn epoch() -> u64 {
    EPOCH.load(Ordering::Acquire)
}

pub(crate) fn revoke() {
    EPOCH.fetch_add(1, Ordering::AcqRel);
    PENDING.lock().unwrap().clear();
    WAKE.notify_one();
}

pub(super) fn submit(event: &Report, generation: Generation) {
    if cfg!(test) || begin() != Some(generation) {
        return;
    }
    let Ok(body) = serde_json::to_vec(event) else {
        return;
    };
    if body.len() > MAX_BYTES {
        return;
    }
    if !*WORKER.get_or_init(|| {
        std::thread::Builder::new()
            .name("rev-diagnostics".into())
            .spawn(worker)
            .is_ok()
    }) {
        return;
    }
    let mut queue = PENDING.lock().unwrap();
    if generation.process == epoch() && (queue.len() < CAPACITY || event.state == "ended") {
        if queue.len() == CAPACITY { queue.pop_back(); }
        let terminal = event.state == "ended";
        if terminal { queue.push_front((generation, body, true)); }
        else { queue.push_back((generation, body, false)); }
        WAKE.notify_one();
    }
}

fn client() -> Option<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .https_only(true)
        .use_rustls_tls()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(6));
    if let Some(conf) = Config::get_socks() {
        let proxy = Proxy::from_conf(&conf, None).ok()?;
        let mut target = match &proxy.intercept {
            ProxyScheme::Http { host, .. } => reqwest::Proxy::all(format!("http://{host}")),
            ProxyScheme::Https { host, .. } => reqwest::Proxy::all(format!("https://{host}")),
            ProxyScheme::Socks5 { addr, .. } => reqwest::Proxy::all(format!("socks5h://{addr}")),
        }
        .ok()?;
        if let Some(auth) = proxy.intercept.maybe_auth() {
            target = target.basic_auth(auth.username(), auth.password());
        }
        builder = builder.proxy(target);
    } else if Config::is_proxy() {
        return None;
    }
    builder.build().ok()
}

// Session windows have their own process. Ask the actual server for consent
// again before sending, without refreshing or rewriting unrelated settings.
async fn confirmed(generation: Generation) -> bool {
    if begin() != Some(generation) {
        return false;
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if !crate::is_server() {
        use crate::ipc::{connect, Data};
        let Ok(mut pipe) = connect(750, "").await else {
            return false;
        };
        if pipe.send(&Data::Options(None)).await.is_err() {
            return false;
        }
        let Ok(Some(Data::Options(Some(options)))) = pipe.next_timeout(750).await else {
            return false;
        };
        let opt = |k| options.get(k).map(String::as_str).unwrap_or_default();
        if allowed(opt(OPTION_REV_DIAGNOSTICS), opt(OPTION_REV_NOTICE)) != Some(generation.consent)
        {
            revoke();
            return false;
        }
    }
    begin() == Some(generation)
}

// This is the entry point of a dedicated OS thread, independent of the
// connection runtime that is torn down immediately after disconnection.
#[tokio::main(flavor = "current_thread")]
async fn worker() {
    let mut failures = 0u32;
    loop {
        let item = PENDING.lock().unwrap().pop_front();
        let Some((generation, body, mut terminal_retry)) = item else {
            WAKE.notified().await;
            continue;
        };
        if !confirmed(generation).await {
            continue;
        }
        let Some(client) = client() else { continue };
        // Older collectors reject unknown detail keys. Keep their existing
        // samples until the next server upgrade without retrying outages.
        let mut body = body;
        let ok = loop {
            let request = client.post(ENDPOINT)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.clone()).send();
            tokio::pin!(request);
            let status = loop {
                tokio::select! {
                    response = &mut request => break response.ok().map(|r| r.status()),
                    _ = WAKE.notified() => if generation.process != epoch() { break None; },
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {
                        if begin() != Some(generation) { break None; }
                    }
                }
            };
            if terminal_retry && status.is_none_or(|s| s.is_server_error()) {
                terminal_retry = false;
                tokio::time::sleep(Duration::from_secs(2)).await;
                if !confirmed(generation).await { break false; }
                continue;
            }
            if status != Some(reqwest::StatusCode::BAD_REQUEST) {
                break status.is_some_and(|s| s.is_success());
            }
            let Ok(mut json) = serde_json::from_slice::<serde_json::Value>(&body) else { break false };
            let Some(d) = json["detail"].as_object_mut() else { break false };
            let mut trimmed = false;
            if let Some(windows) = d.get_mut("windows").and_then(|v| v.as_array_mut()) {
                for window in windows {
                    if let Some(p) = window.get_mut("playback").and_then(|v| v.as_object_mut()) {
                        for field in ["queue_p95", "work_p95", "convert_p95", "submit_p95", "gap_p95", "display_resets", "render_resets", "format_resets"] {
                            trimmed |= p.remove(field).is_some();
                        }
                    }
                }
            }
            if trimmed {
                if !confirmed(generation).await { break false; }
                body = json.to_string().into_bytes();
                continue;
            }
            if d.remove("health").is_none() && d.remove("media").is_none() { break false; }
            d.remove("media");
            d.remove("reasons");
            if d.get("recovery").and_then(|v| v["dials"].as_u64()).is_some_and(|n| n > 9) {
                d.remove("recovery");
            }
            if !confirmed(generation).await { break false; }
            body = json.to_string().into_bytes();
        };
        failures = if ok { 0 } else { (failures + 1).min(6) };
        // Periodic samples remain lossy. Only a terminal report gets one retry.
        tokio::time::sleep(Duration::from_millis(250 << failures)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn consent_and_revocation() {
        let _guard = super::super::CONSENT_TEST.lock().unwrap();
        let stamp = "1-0000000000000001";
        assert!(allowed("", "").is_none());
        assert!(allowed("Y", "1").is_none());
        assert!(allowed("N", stamp).is_none());
        assert!(allowed("unexpected", stamp).is_none());
        assert_eq!(allowed("", stamp), Some(1));
        assert_eq!(allowed("Y", stamp), Some(1));
        assert_ne!(allowed("Y", stamp), allowed("Y", "1-0000000000000002"));
        let before = epoch();
        PENDING.lock().unwrap().push_back((
            Generation {
                process: before,
                consent: 1,
            },
            vec![0], false,
        ));
        revoke();
        assert_ne!(before, epoch());
        assert!(PENDING.lock().unwrap().is_empty());
        assert!(CAPACITY * MAX_BYTES <= 5 * 1024 * 1024);
    }
}
