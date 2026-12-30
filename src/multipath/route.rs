use super::{negotiate::Policy, pipe, probe, quality, relay, reseek, Role};
use base::{
    config::keys::{
        OPTION_ALLOW_ADAPTIVE_VIDEO, OPTION_ENABLE_BACKUP_CONNECTION, OPTION_ENABLE_QUIC_RELAY,
        OPTION_KEY,
    },
    message_proto::{media_route::Kind, MediaRoute, Message, VideoFrame},
};
use hbb_common::{
    config::{self, Config},
    log,
    protobuf::Message as _,
    socket_client::check_port,
    tcp::backup::Port,
    tokio::{
        self,
        sync::{mpsc, oneshot},
        task::JoinHandle,
        time::{sleep_until, timeout, Duration, Instant},
    },
    Stream,
};
use std::{future::pending, sync::Arc};

pub(crate) enum Event {
    Send(Message),
    Frame(VideoFrame, usize),
}

pub(crate) struct Route {
    tcp_primary: bool,
    physical_allowed: bool,
    binding: Option<super::primary_frames::Binding>,
    split: bool,
    split_resume: bool,
    awaiting_marker: bool,
    role: Role,
    policy: Option<Policy>,
    running: Option<Running>,
    trial: Option<Trial>,
    retiring: Option<Running>,
    latest: u64,
    last_open: Option<Instant>,
    fast_after_key: bool,
    last_fast: Option<Instant>,
    recheck_at: Option<Instant>,
    continue_search: bool,
    failures: u8,
    searches: u8,
    attempt: u64,
    policy_check: Instant,
    #[cfg(test)]
    fixture: Option<Policy>,
    retry_at: Option<Instant>,
    prepared: bool,
    active: bool,
    holding: bool,
    stream_floor: u64,
    primary_lost: bool,
    key_deadline: Option<(Instant, bool)>,
    family: u32,
    direct_displays: u64,
    refresh_displays: u64,
    primary_refresh: Option<(Instant, u64)>,
}

struct Trial {
    number: u64,
    family: Option<u32>,
    job: Running,
}

struct Running {
    check: reseek::Check,
    task: JoinHandle<()>,
    attach: Option<oneshot::Receiver<Port>>,
    incoming: mpsc::Sender<MediaRoute>,
    outgoing: mpsc::Receiver<MediaRoute>,
    upload: mpsc::Sender<crate::video_timing::Upload>,
    upload_deadline: Option<Instant>,
    refresh: super::frames::Refresh,
    download: mpsc::Receiver<pipe::Frame>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Policy {
    fn configured(key: &str) -> Option<Self> {
        if config::use_ws() || crate::is_udp_disabled() || Config::is_proxy() {
            return None;
        }
        let server = Config::get_rendezvous_server();
        if server.is_empty()
            || crate::common::is_public(&server)
            || key.is_empty()
            || key != Config::get_option(OPTION_KEY)
        {
            return None;
        }
        let pk = crate::common::get_rs_pk(key)?;
        // Both endpoints control which families can leave the machine.
        let adaptive = Config::get_option(OPTION_ALLOW_ADAPTIVE_VIDEO) == "Y";
        let families = if adaptive {
            u32::from(crate::get_udp_punch_enabled()) * probe::V4
                | u32::from(crate::get_ipv6_punch_enabled()) * probe::V6
        } else {
            0
        };
        let fixed_relay = Config::get_option("relay-server");
        let quic = fixed_relay.is_empty() && Config::get_option(OPTION_ENABLE_QUIC_RELAY) != "N";
        (families != 0 || quic).then(|| Policy {
            quic,
            backup: Config::get_option(OPTION_ENABLE_BACKUP_CONNECTION) != "N",
            server: check_port(server, config::RENDEZVOUS_PORT),
            pk,
            families,
            primary: None,
            fixed_relay,
        })
    }
}

impl Route {
    pub fn host(eligible: bool, primary: Option<String>) -> Self {
        let mut policy = eligible
            .then(|| Policy::configured(&Config::get_option(OPTION_KEY)))
            .flatten();
        if let Some(host) = &mut policy {
            host.primary = primary;
        }
        Self::new(Role::Host, policy)
    }

    pub fn viewer(eligible: bool, key: &str) -> Self {
        let policy = eligible.then(|| Policy::configured(key)).flatten();
        Self::new(Role::Viewer, policy)
    }

    fn new(role: Role, policy: Option<Policy>) -> Self {
        Self {
            role,
            tcp_primary:false,
            physical_allowed: policy.is_some() && super::physical::allowed(),
            policy,
            binding: None,
            split: false,
            split_resume: false,
            awaiting_marker: false,
            running: None,
            trial: None,
            retiring: None,
            latest: 0,
            last_open: None,
            fast_after_key: false,
            last_fast: None,
            recheck_at: None,
            continue_search: false,
            failures: 0,
            searches: 0,
            attempt: 0,
            policy_check: Instant::now(),
            #[cfg(test)]
            fixture: None,
            retry_at: None,
            prepared: false,
            active: false,
            holding: false,
            stream_floor: 0,
            primary_lost: false,
            key_deadline: None,
            family: 0,
            direct_displays: 0,
            refresh_displays: 0,
            primary_refresh: None,
        }
    }

    // TCP can use the same authenticated, sequence-merged backup as a relay.
    // Only offer a direct candidate when the user enabled P2P.
    pub fn on_tcp(&mut self) {
        self.tcp_primary=true;
        if let Some(policy)=&mut self.policy {
            if policy.families==0 { self.policy=None; }
        }
    }

    pub fn bind_primary(&mut self, stream: &Stream) -> bool {
        if self.policy.is_none() && !self.split && self.binding.is_none() {
            self.binding = super::primary_frames::Binding::new(stream, self.role);
        }
        self.binding.is_some()
    }

    pub fn request_frames(&mut self, stream: &Stream) -> Option<Message> {
        if self.role == Role::Viewer && !self.split && self.bind_primary(stream) {
            crate::diagnostics::requested();
            return Some(Self::wrap(self.binding.as_ref()?.signal(1)));
        }
        None
    }

    fn split_primary(&mut self, msg: MediaRoute) {
        if !self.binding.as_ref().is_some_and(|b| b.verify(&msg)) {
            return;
        }
        let Some(binding) = self.binding.as_ref() else { return };
        if self.running.is_some() || msg.sequence != self.attempt.saturating_add(1)
            || (self.split && (!self.split_resume || !msg.recovery
                || (self.role == Role::Viewer && !self.awaiting_marker))) {
            return;
        }
        self.split_resume = msg.recovery;
        self.awaiting_marker = false;
        self.retry_at = None;
        self.last_open = Some(Instant::now());
        let (outputs, outgoing) = mpsc::channel(1);
        // An ordered marker after the last original frame. The viewer grants
        // stream credit only after reading it, preserving the decoder chain.
        if self.role == Role::Host && outputs.try_send(binding.signal(msg.sequence)).is_err() {
            return;
        }
        let conn = binding.activate(self.role);
        let (incoming, _) = mpsc::channel(1);
        let (upload, frames) = mpsc::channel(2);
        let (video, download) = mpsc::channel(2);
        let mut refresh = super::frames::Refresh::default();
        if msg.sequence > 1 {
            refresh.3 = msg.sequence;
            if self.role == Role::Viewer {
                self.key_deadline = Some((Instant::now() + Duration::from_millis(850), false));
            }
        }
        let requested = refresh.clone();
        let role = self.role;
        let task = tokio::spawn(async move {
            let result = match role {
                Role::Viewer => super::frames::receive(&conn, video, requested).await,
                Role::Host => super::frames::send(&conn, frames, requested).await,
            };
            if let Err(err) = result {
                log::debug!("media: primary video ended: {err}");
            }
            drop(outputs);
        });
        self.running = Some(Running {
            check: Default::default(), task, attach: None, incoming, outgoing,
            upload, upload_deadline: None, refresh, download,
        });
        self.attempt = msg.sequence;
        self.split = true;
        self.active = true;
        crate::diagnostics::split();
        log::info!("media: primary QUIC frame streams active");
    }

    pub fn enabled(&self) -> bool {
        self.policy.is_some() || self.split
    }
    pub fn active(&self) -> bool {
        self.active && !self.holding
    }

    pub fn attach_control(&mut self, stream: &mut Stream) {
        if !self.active || self.primary_lost || self.retiring.is_some() {
            return;
        }
        let Some(running) = &mut self.running else {
            return;
        };
        let Some(mut attach) = running.attach.take() else {
            return;
        };
        if let (Ok(port), Stream::Tcp(tcp)) = (attach.try_recv(), stream) {
            if tcp.primary_connected() && tcp.is_secured() && tcp.attach_backup(port) {
                log::info!("media: encrypted control backup armed");
            }
        }
    }

    pub fn observe_primary(&mut self, stream: &Stream) {
        if self.active
            && !self.primary_lost
            && matches!(stream, Stream::Tcp(tcp) if !tcp.primary_connected())
        {
            self.primary_lost = true;
            if let Some(job) = &self.running {
                job.check.primary_lost.store(true, std::sync::atomic::Ordering::Release);
            }
            self.trial = None;
            self.recheck_at = None;
            crate::diagnostics::backup(super::transport::label(self.family));
            log::info!("media: continuing on authenticated backup after primary loss");
        }
    }

    pub fn direct_only(&self) -> bool {
        self.active && self.primary_lost && matches!(self.family, 4 | 6)
    }

    pub fn label(&self) -> &'static str {
        if self.split {
            super::first_quic::NAME
        } else if self.primary_lost {
            super::transport::label(self.family)
        } else if self.tcp_primary {
            match (self.direct_displays, self.family) {
                (0, _) => "TCP",
                (_, 6) => "TCP + QUIC/IPv6",
                (_, 4) => "TCP + QUIC/IPv4",
                (_, super::quic_relay::FAMILY) => "TCP + QUIC relay",
                _ => "TCP + TLS video",
            }
        } else if self.direct_displays == 0 {
            "Relay"
        } else if self.family == super::quic_relay::FAMILY {
            "Relay + QUIC relay"
        } else if self.family == relay::ALTERNATE {
            "Relay + TLS video"
        } else if self.family == 6 {
            "Relay + QUIC/IPv6"
        } else {
            "Relay + QUIC/IPv4"
        }
    }

    pub fn peer_ready(&mut self, supported: bool) {
        if supported && self.role == Role::Viewer && self.attempt == 0 {
            if self.policy.is_some() { crate::diagnostics::requested(); }
            self.begin(None);
        }
    }

    fn current_policy(&self) -> Option<Policy> {
        #[cfg(test)]
        if self.fixture.is_some() {
            return self.fixture.clone();
        }
        Policy::configured(&Config::get_option(OPTION_KEY))
    }

    // Do not silently start using a different server, identity or address family
    // within an authorized session. A new connection can adopt the new policy.
    fn revalidate(&mut self) -> bool {
        self.policy_check = Instant::now() + Duration::from_secs(1);
        if let Some(previous) = &self.policy {
            if self.current_policy().is_some_and(|now| {
                (!self.physical_allowed || super::physical::allowed())
                    && previous.server == now.server
                    && previous.pk == now.pk
                    && (!previous.backup || now.backup)
                    && (!previous.quic || now.quic)
                    && previous.fixed_relay == now.fixed_relay
                    && previous.families & now.families == previous.families
            }) {
                return true;
            }
        }
        self.retry_at = None;
        self.policy = None;
        false
    }

    fn next_generation(&self) -> Option<u64> {
        self.latest.max(self.attempt).checked_add(1)
    }

    fn begin(&mut self, offer: Option<MediaRoute>) {
        if self.running.is_some()
            || self.primary_lost
            || (self.attempt > 0 && self.policy.as_ref().is_some_and(|p| p.families == 0))
            || (self.attempt >= 3 && !self.continue_search)
            || !self.revalidate()
        {
            return;
        }
        let Some(attempt) = self.next_generation() else {
            return;
        };
        if attempt > 3
            && self
                .last_open
                .is_some_and(|at| at.elapsed() < Duration::from_secs(5))
        {
            return;
        }
        let Some(policy) = self.policy.clone() else {
            return;
        };
        self.fast_after_key = false;
        self.latest = attempt;
        self.attempt = attempt;
        self.last_open = Some(Instant::now());
        self.running = Some(Self::spawn(
            policy,
            self.role,
            offer,
            attempt,
            Default::default(),
        ));
    }

    fn can_upgrade(&self) -> bool {
        self.active()
            && !self.primary_lost
            && self.retiring.is_none()
            && matches!(self.family, relay::ALTERNATE | super::quic_relay::FAMILY)
            && self.running.as_ref().is_some_and(|job| job.check.allowed())
    }

    fn schedule_upgrade(&mut self) {
        self.recheck_at = None;
        if self.role == Role::Viewer && self.can_upgrade() {
            self.recheck_at = Some(Instant::now() + reseek::retry(self.searches, true));
        }
    }

    fn explore(&mut self, offer: Option<MediaRoute>) {
        self.recheck_at = None;
        if self.trial.is_some()
            || !self.can_upgrade()
            || !self.revalidate()
            || self
                .last_open
                .is_some_and(|at| at.elapsed() < Duration::from_secs(15))
        {
            return;
        }
        let Some(sequence) = self.next_generation() else {
            return;
        };
        let Some(job) = self.running.as_ref() else {
            return;
        };
        let Some(policy) = self.policy.clone() else {
            return;
        };
        let check = job.check.background(self.attempt);
        self.last_open = Some(Instant::now());
        self.searches = self.searches.saturating_add(1);
        self.latest = sequence;
        log::debug!("media: checking direct path alongside relay generation={sequence}");
        self.trial = Some(Trial {
            number: sequence,
            family: None,
            job: Self::spawn(policy, self.role, offer, sequence, check),
        });
    }

    fn cancel_trial(&mut self) {
        self.trial = None;
        self.schedule_upgrade();
    }

    fn promote_trial(&mut self, family: u32) -> bool {
        if !matches!(family, 4 | 6) || !self.can_upgrade() || !self.revalidate() {
            return false;
        }
        let Some(trial) = self.trial.take() else {
            return false;
        };
        if !trial.job.check.allowed() || trial.job.task.is_finished() {
            self.schedule_upgrade();
            return false;
        }
        let old = self.running.replace(trial.job);
        if old.is_some() { crate::diagnostics::media_mark(self.attempt, self.family, "replaced"); }
        self.attempt = trial.number;
        self.stream_floor = 0;
        crate::diagnostics::media_mark(self.attempt, family, "ready");
        self.refresh_displays |= self.direct_displays;
        self.direct_displays = 0;
        self.family = family;
        self.prepared = true;
        self.recheck_at = None;
        if self.role == Role::Viewer {
            // Keep the old control port until the first replacement keyframe
            // proves the host processed READY. Late video is never merged.
            self.retiring = old;
            self.key_deadline = Some((Instant::now() + Duration::from_millis(1500), false));
        } else {
            log::info!(
                "media: sending video on {}",
                super::transport::label(family)
            );
        }
        if self.role == Role::Host {
            crate::diagnostics::switched(super::transport::label(family));
        }
        log::info!("media: upgraded active relay to authenticated direct path");
        true
    }

    fn receive_trial(&mut self, msg: MediaRoute) -> bool {
        let kind = msg.kind.enum_value();
        if matches!(kind, Ok(Kind::CLOSE | Kind::FALLBACK)) {
            self.cancel_trial();
            return false;
        }
        let Some(trial) = self.trial.as_mut() else {
            return false;
        };
        let family = msg.families;
        let ready =
            self.role == Role::Host && kind == Ok(Kind::READY) && trial.family == Some(family);
        if trial.job.incoming.try_send(msg).is_err() {
            self.cancel_trial();
            return false;
        }
        ready && self.promote_trial(family)
    }

    fn trial_output(&mut self, item: Option<MediaRoute>) -> Option<Event> {
        let trial = self.trial.as_mut()?;
        let number = trial.number;
        let close = || Event::Send(Self::wrap(quality::signal(Kind::CLOSE, number, 0)));
        let Some(msg) = item else {
            self.cancel_trial();
            return Some(close());
        };
        match msg.kind.enum_value() {
            Ok(Kind::PREPARE) => trial.family = Some(msg.families),
            Ok(Kind::READY) => {
                if !self.promote_trial(msg.families) {
                    self.cancel_trial();
                    return Some(close());
                }
            }
            _ => {}
        }
        Some(Event::Send(Self::wrap(msg)))
    }

    fn spawn(
        policy: Policy,
        role: Role,
        offer: Option<MediaRoute>,
        attempt: u64,
        check: reseek::Check,
    ) -> Running {
        let mut status = check.clone();
        status.timing = crate::diagnostics::frame();
        let (incoming, mut inputs) = mpsc::channel(8);
        let (outputs, outgoing) = mpsc::channel(8);
        let (upload, frames) = mpsc::channel(3);
        let (video, download) = mpsc::channel(3);
        let (offer_port, attach) = oneshot::channel();
        let refresh = super::frames::Refresh::default();
        let requested = refresh.clone();
        let timing = crate::diagnostics::frame();
        let task = tokio::spawn(async move {
            let started = Instant::now();
            let handshake = policy.establish(offer, attempt, &status, &mut inputs, &outputs);
            match timeout(Duration::from_secs(15), handshake).await {
                Ok(Ok((link, backup_control))) => {
                    let family = link.family();
                    if let Some(t) = &timing {
                        t.authenticated();
                        t.media_mark(attempt, family, "auth", started.elapsed().as_millis() as u32);
                    }
                    let backup = if backup_control {
                        let (port, tunnel) = Port::pair();
                        if offer_port.send(port).is_err() {
                            return;
                        }
                        Some(tunnel)
                    } else {
                        None
                    };
                    log::debug!(
                        "media: authenticated {} attempt={attempt} elapsed_ms={}",
                        super::transport::label(link.family()), started.elapsed().as_millis()
                    );
                    let connection = match &link {
                        super::transport::Link::Direct(d) => Some(d.conn.clone()),
                        _ => None,
                    };
                    if let Err(e) = pipe::serve(
                        link,
                        role,
                        attempt,
                        &mut inputs,
                        &outputs,
                        frames,
                        video,
                        backup,
                        requested,
                        &status,
                    )
                    .await
                    {
                        if let Some(t) = &timing {
                            let stage = match e.to_string().as_str() {
                                "relay remained preferable" => "candidate",
                                "control closed" => "control_closed",
                                "media liveness expired" => "silent",
                                "media path degraded" => "quality",
                                "recheck expired" => "recheck_timeout",
                                "frame open deadline" => "frame_open",
                                "frame write deadline" => "frame_write",
                                "proof write deadline" => "proof_write",
                                "backup write deadline" => "backup_write",
                                "video queue stalled" => "queue",
                                "media switch not confirmed" => "switch_timeout",
                                _ if e.is::<tokio::time::error::Elapsed>() => "stream_timeout",
                                _ => match connection.as_ref().and_then(|c| c.close_reason()) {
                                    Some(quinn::ConnectionError::TimedOut) => "quic_idle",
                                    Some(quinn::ConnectionError::ApplicationClosed(_) | quinn::ConnectionError::ConnectionClosed(_)) => "quic_close",
                                    _ if e.is::<quinn::ReadExactError>() || e.is::<quinn::ReadError>() || e.is::<quinn::WriteError>() => "stream_closed",
                                    _ => "transport",
                                },
                            };
                            t.media_mark(attempt, family, stage, 0);
                        }
                        log::debug!("media: worker ended on attempt {attempt} ({e})");
                    }
                }
                Ok(Err(e)) => log::debug!(
                    "media: path negotiation unavailable on attempt {attempt} stage={} elapsed_ms={}",
                    if e.downcast_ref::<tokio::time::error::Elapsed>().is_some() { "deadline" }
                    else if e.is::<std::io::Error>() { "io" } else { "negotiation" },
                    started.elapsed().as_millis()
                ),
                Err(_) => log::debug!("media: path negotiation deadline on attempt {attempt}"),
            }
        });
        Running {
            check,
            task,
            attach: Some(attach),
            incoming,
            outgoing,
            upload,
            upload_deadline: None,
            refresh,
            download,
        }
    }

    // Returns true only on a host-side transition, to request a fresh intra frame.
    pub fn receive(&mut self, msg: MediaRoute) -> bool {
        if self.binding.is_some() && msg.compute_size() <= 128
            && msg.kind.enum_value() == Ok(Kind::PRIMARY_FRAMES)
        {
            let previous = self.attempt;
            self.split_primary(msg);
            return self.role == Role::Host && self.attempt > 1 && self.attempt != previous;
        }
        if self.split {
            return self.active && msg.sequence == self.attempt
                && msg.kind.enum_value() == Ok(Kind::FALLBACK) && self.stop();
        }
        if !self.enabled()
            || msg.compute_size() > 2048
            || (!msg.candidates.is_empty() && msg.kind.enum_value() != Ok(Kind::CANDIDATES))
        {
            return false;
        }
        let kind = msg.kind.enum_value();
        if self.role == Role::Host && kind == Ok(Kind::OFFER) {
            if self.next_generation() != Some(msg.sequence) {
                return false;
            }
            if msg.previous == 0 {
                self.begin(Some(msg));
            } else if msg.previous == self.attempt && msg.mp3 && msg.adaptive_probe {
                // A FALLBACK on the old path can cross a new OFFER in flight.
                // Consume its sequence without probing so that the next normal
                // retry stays synchronized. Only the just-closed generation
                // may account for one such offer.
                if self.running.is_none()
                    && self.continue_search
                    && self.latest == self.attempt
                    && self.attempt != 0
                {
                    self.latest = msg.sequence;
                } else {
                    self.explore(Some(msg));
                }
            }
            return false;
        }
        if self
            .trial
            .as_ref()
            .is_some_and(|t| t.number == msg.sequence)
        {
            return self.receive_trial(msg);
        }
        if msg.sequence != self.attempt {
            return false;
        }
        if matches!(kind, Ok(Kind::CLOSE | Kind::FALLBACK)) {
            if self.running.is_some() {
                crate::diagnostics::media_mark(self.attempt, self.family,
                    if kind == Ok(Kind::CLOSE) { "peer_close" } else { "peer_fallback" });
            }
            return self.stop();
        }
        let Some(job) = self.running.as_ref() else {
            return false;
        };
        let ready = self.role == Role::Host
            && self.prepared
            && (!self.active || self.holding)
            && kind == Ok(Kind::READY)
            && msg.families == self.family;
        let hold = self.role == Role::Viewer && self.active && !self.holding
            && job.check.recovery() && kind == Ok(Kind::RESCUE);
        let floor = msg.resume_stream;
        if job.incoming.try_send(msg).is_err() {
            job.task.abort();
            return false;
        }
        if hold { self.hold(floor); }
        if ready {
            self.holding = false;
            crate::diagnostics::media_mark(self.attempt, self.family, "ready");
            self.active = true;
            crate::diagnostics::switched(super::transport::label(self.family));
            log::info!(
                "media: sending video on {}",
                super::transport::label(self.family)
            );
        }
        ready
    }

    // A RESCUE is ordered with primary video. Keep the same QUIC worker,
    // crypto context and control channel. Only READY can re-enable video.
    fn hold(&mut self, floor: u64) {
        self.holding = true;
        self.stream_floor = floor;
        self.prepared = false;
        self.key_deadline = None;
        self.recheck_at = None;
        self.trial = None;
        if self.direct_displays != 0 {
            self.primary_refresh = Some((Instant::now(), self.direct_displays));
            self.refresh_displays |= self.direct_displays;
            self.direct_displays = 0;
        }
        crate::diagnostics::media_mark(self.attempt, self.family, "rescue");
        log::info!("media: temporary primary video attempt={}", self.attempt);
    }

    fn stop(&mut self) -> bool {
        let Some(job) = self.running.take() else {
            return false;
        };
        self.continue_search = job.check.allowed();
        self.trial = None;
        self.retiring = None;
        self.recheck_at = None;
        self.searches = 0;
        self.holding = false;
        self.stream_floor = 0;
        let was_active = self.active;
        if was_active {
            crate::diagnostics::media_mark(self.attempt, self.family, "fallback");
            crate::diagnostics::fallback();
        }
        self.active = false;
        self.key_deadline = None;
        self.prepared = false;
        if self.role == Role::Viewer && was_active && !self.primary_lost && self.direct_displays != 0 {
            self.primary_refresh = Some((Instant::now(), self.direct_displays));
        }
        if self.split && self.role == Role::Viewer && was_active {
            self.primary_refresh = Some((Instant::now(), u64::MAX));
            self.failures = if self.last_open.is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
                1
            } else { self.failures.saturating_add(1) };
        }
        self.refresh_displays |= if self.split { u64::MAX } else { self.direct_displays };
        self.direct_displays = 0;
        if self.enabled()
            && !self.primary_lost
            && self.role == Role::Viewer
            && self.policy.as_ref().is_some_and(|p| p.families != 0)
            && (self.attempt < 3 || self.continue_search)
        {
            self.failures = if was_active && self.continue_search {
                1
            } else {
                self.failures.saturating_add(1)
            };
            // A healthy primary after a quality retirement needs no rapid flip back.
            let quality_exit = job.check.degraded.load(std::sync::atomic::Ordering::Acquire);
            let delay = reseek::retry(self.failures, false);
            self.retry_at = Some(Instant::now() + if quality_exit { delay.max(Duration::from_secs(30)) } else { delay });
            self.fast_after_key = !quality_exit && was_active && job.check.recovery() && self.continue_search
                && self.last_fast.is_none_or(|at| at.elapsed() >= Duration::from_secs(30));
        }
        if was_active {
            if self.primary_lost {
                log::info!("media: no active path remaining");
            } else {
                log::info!("media: video returned to primary");
            }
        }
        was_active
    }

    pub fn abort(&mut self) -> Message {
        let kind = if self.stop() {
            Kind::FALLBACK
        } else {
            Kind::CLOSE
        };
        Self::wrap(quality::signal(kind, self.attempt, 0))
    }

    // Called outside the main select. Only the video arm waits, so input,
    // heartbeats and fallback keep making progress. This is the sole producer.
    // Cancelling the wait on another event must not extend the deadline.
    pub fn wait_for_upload(&self) -> impl std::future::Future<Output = ()> + 'static {
        let wait = self.running.as_ref().and_then(|job| {
            let at = job.upload_deadline?;
            (job.upload.capacity() == 0).then(|| (job.upload.clone(), at))
        });
        async move {
            if let Some((tx, at)) = wait {
                let _ = tokio::time::timeout_at(at, tx.reserve()).await;
            }
        }
    }

    pub fn media_rtt(&self) -> Option<u32> {
        if !self.active() { return None; }
        self.running.as_ref()?.refresh.media_rtt()
    }

    pub fn video_delay(&self, rtt_ms: u32) -> u32 {
        if self.active() && self.running.as_ref().is_some_and(|job| job.refresh.congested()) {
            rtt_ms.saturating_add(150)
        } else {
            rtt_ms
        }
    }

    pub fn take_refresh(&self) -> Option<usize> {
        self.running.as_ref()?.refresh.take()
    }

    #[cfg(test)]
    pub fn enqueue(&mut self, msg: &Arc<Message>) -> bool {
        self.enqueue_timed(msg, &mut None)
    }

    pub fn enqueue_timed(&mut self, msg: &Arc<Message>, ticket: &mut Option<crate::video_timing::Ticket>) -> bool {
        let Some(job) = self.running.as_mut() else { return false; };
        let slot = match job.upload.try_reserve() {
            Ok(slot) => slot,
            Err(error) => {
                let stage = match error {
                    mpsc::error::TrySendError::Full(_) => "upload_full",
                    mpsc::error::TrySendError::Closed(_) => "upload_closed",
                };
                crate::diagnostics::media_mark(self.attempt, self.family, stage);
                return false;
            }
        };
        job.check.frame_pressure(job.upload.capacity() == 0, ticket.as_ref().is_some_and(|t| t.stale()));
        // One accepted video record opens exactly one uni stream (including resets).
        self.stream_floor += 1;
        slot.send((Arc::clone(msg), ticket.take()));
        job.upload_deadline =
            (job.upload.capacity() == 0).then(|| Instant::now() + Duration::from_millis(350));
        true
    }

    fn wrap(control: MediaRoute) -> Message {
        let mut msg = Message::new();
        msg.set_media_route(control);
        msg
    }

    fn key_timeout(&mut self, retried: bool) -> Event {
        if retried && !self.primary_lost {
            crate::diagnostics::media_mark(self.attempt, self.family, "key_timeout");
            log::info!("media: no keyframe after refresh, reverting");
            return Event::Send(self.abort());
        }
        // One refresh only. After the first keyframe, no progress timer is needed
        // because a static desktop may legitimately stop producing frames entirely.
        self.key_deadline = (!retried).then(|| (Instant::now() + Duration::from_secs(2), true));
        Event::Send(crate::client::LoginConfigHandler::refresh())
    }

    pub async fn next(&mut self) -> Event {
        loop {
            if let Some(at) = self.retry_at {
                sleep_until(at).await;
                self.retry_at = None;
                if self.split {
                    if self.awaiting_marker {
                        // Late markers cannot reactivate this attempt. Retire the
                        // remote sender if its marker crossed our deadline.
                        self.awaiting_marker = false;
                        self.split_resume = false;
                        return Event::Send(Self::wrap(quality::signal(Kind::FALLBACK, self.attempt + 1, 0)));
                    }
                    if let Some(binding) = self.binding.as_ref().filter(|_| self.split_resume && !self.primary_lost) {
                        self.awaiting_marker = true;
                        self.retry_at = Some(Instant::now() + Duration::from_secs(3));
                        crate::diagnostics::requested();
                        return Event::Send(Self::wrap(binding.signal(self.attempt + 1)));
                    }
                } else {
                    self.begin(None);
                }
            }
            if self.running.is_none() {
                return pending().await;
            }
            if !self.split && Instant::now() >= self.policy_check && !self.revalidate() {
                return Event::Send(self.abort());
            }
            let Some(job) = &mut self.running else {
                return pending().await;
            };
            let deadline = self.key_deadline;
            tokio::select! {
                _ = sleep_until(self.policy_check), if !self.split => continue,
                _ = async {
                    if let Some(at) = self.recheck_at { sleep_until(at).await; }
                    else { pending::<()>().await; }
                } => { self.explore(None); continue; }
                msg = async {
                    if let Some(trial) = self.trial.as_mut() { trial.job.outgoing.recv().await }
                    else { pending().await }
                } => {
                    if let Some(event) = self.trial_output(msg) { return event; }
                    continue;
                }
                retry = async {
                    if let Some((at, retried)) = deadline {
                        sleep_until(at).await;
                        retried
                    } else { pending().await }
                } => return self.key_timeout(retry),
                signal = job.outgoing.recv() => {
                    let Some(mut control) = signal else {
                        return Event::Send(self.abort());
                    };
                    match control.kind.enum_value() {
                        Ok(Kind::RESCUE) => {
                            // The primary may have failed after the monitor queued RESCUE.
                            // The attached backup can still carry the ordered control stream.
                            control.resume_stream = self.stream_floor;
                            job.upload_deadline = None;
                            self.hold(control.resume_stream);
                        }
                        Ok(Kind::PREPARE) => {
                            crate::diagnostics::media_phase(false);
                            self.prepared = true;
                            self.family = control.families;
                        }
                        Ok(Kind::READY) => {
                            crate::diagnostics::media_phase(true);
                            crate::diagnostics::media_mark(self.attempt, control.families, "ready");
                            self.holding = false;
                            self.active = true;
                            self.key_deadline = Some((Instant::now() + Duration::from_millis(1500), false));
                            self.family = control.families;
                            self.schedule_upgrade();
                        }
                        _ => {}
                    }
                    return Event::Send(Self::wrap(control));
                }
                Some((frame, size, stream)) = job.download.recv(), if self.role == Role::Viewer && self.active => {
                    if self.holding || stream < self.stream_floor { continue; }
                    return Event::Frame(frame, size);
                }
            }
        }
    }

    // Do not treat an idle desktop as packet loss. Only retry after an actual route change.
    pub fn refresh_deadline(&self) -> Option<Instant> {
        self.primary_refresh.map(|(at, _)| at + Duration::from_millis(280))
    }

    pub fn retry_primary_frame(&mut self) -> bool {
        let Some((since, mask)) = self.primary_refresh else { return false; };
        if self.active() || self.primary_lost || self.refresh_displays & mask == 0 {
            self.primary_refresh = None;
            return false;
        }
        if since.elapsed() < Duration::from_millis(280) { return false; }
        self.primary_refresh = None;
        true
    }

    // Late frames from the old transport must not enter a decoder after the first
    // key frame on the new one. Track displays independently for multi-monitor use.
    pub fn accepts(&mut self, display: i32, direct: bool, key: bool) -> bool {
        if !(0..64).contains(&display) {
            return !direct;
        }
        let mask = 1u64 << display;
        if self.split && self.active {
            if self.attempt == 1 { return direct; }
            if direct && key {
                self.direct_displays |= mask;
                self.key_deadline = None;
                crate::diagnostics::media_mark(self.attempt, 0, "key");
            }
            return direct && self.direct_displays & mask != 0;
        }
        if direct {
            if !self.active() {
                return false;
            }
            if key {
                if self.direct_displays == 0 || self.retiring.is_some() {
                    crate::diagnostics::media_mark(self.attempt, self.family, "key");
                    crate::diagnostics::switched(super::transport::label(self.family));
                }
                self.primary_refresh = None;
                self.direct_displays |= mask;
                self.retiring = None;
                self.key_deadline = None;
            }
            self.direct_displays & mask != 0
        } else {
            if key {
                if self.refresh_displays & mask != 0 {
                    crate::diagnostics::media_mark(self.attempt, 0, "primary_key");
                    if self.split && self.split_resume && !self.awaiting_marker && self.retry_at.is_none()
                        && !self.primary_lost && self.attempt < u64::MAX {
                        let secs = match self.failures { 0 | 1 => 2, 2 => 5, 3 => 15, _ => 60 };
                        let jitter = hbb_common::rand::random::<u8>() as u64;
                        self.retry_at = Some(Instant::now() + Duration::from_millis(secs * 1000 + jitter));
                    }
                    // Only advance the existing retry. A new generation, a lost
                    // primary or a policy change must not create a second job.
                    if std::mem::take(&mut self.fast_after_key) && !self.primary_lost {
                        if let (Some(retry), Some(open)) = (&mut self.retry_at, self.last_open) {
                            let now = Instant::now();
                            let at = (now + Duration::from_secs(1)).max(open + Duration::from_secs(6));
                            if at < *retry {
                                *retry = at;
                                self.last_fast = Some(now);
                                crate::diagnostics::media_mark(self.attempt, 0, "fast_retry");
                            }
                        }
                    }
                }
                self.refresh_displays &= !mask;
            }
            (self.direct_displays | self.refresh_displays) & mask == 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames};
    use hbb_common::tokio::time::sleep;

    fn video(pts: i64, key: bool, bytes: usize) -> Arc<Message> {
        let mut vf = VideoFrame::new();
        vf.set_vp9s(EncodedVideoFrames {
            frames: vec![EncodedVideoFrame {
                key,
                pts,
                data: vec![0x37; bytes].into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let mut msg = Message::new();
        msg.set_video_frame(vf);
        Arc::new(msg)
    }

    async fn step(view: &mut Route, host: &mut Route) -> Option<VideoFrame> {
        tokio::select! {
            ev = view.next() => match ev {
                Event::Frame(f, _) => return Some(f),
                Event::Send(mut m) => {
                    sleep(Duration::from_millis(8)).await;
                    host.receive(m.take_media_route());
                }
            },
            ev = host.next() => match ev {
                Event::Frame(..) => panic!("no video input on host"),
                Event::Send(mut m) => {
                    sleep(Duration::from_millis(8)).await;
                    view.receive(m.take_media_route());
                }
            },
        }
        None
    }

    async fn promote() -> (Route, Route) {
        let mut view = Route::new(
            Role::Viewer,
            Some(super::super::test_policy("localhost", 3)),
        );
        let mut host = Route::new(Role::Host, Some(super::super::test_policy("localhost", 3)));
        view.fixture = view.policy.clone();
        host.fixture = host.policy.clone();
        view.peer_ready(true);
        timeout(Duration::from_secs(7), async {
            while !host.active() {
                assert!(step(&mut view, &mut host).await.is_none());
                assert!(view.running.is_some());
            }
        })
        .await
        .unwrap();
        assert!(view.active());
        (view, host)
    }

    #[test]
    fn mp71_primary_refresh_during_hold_requires_a_fresh_key() {
        let mut view = Route::new(Role::Viewer, None);
        view.active = true;
        assert!(view.accepts(0, true, true));
        view.hold(8);
        assert!(!view.active());
        assert!(!view.accepts(0, true, true));
        assert!(!view.accepts(0, false, false));
        view.primary_refresh = Some((Instant::now() - Duration::from_secs(1), 1));
        assert!(view.retry_primary_frame());
        assert!(view.accepts(0, false, true));
        view.holding = false;
        assert!(!view.accepts(0, true, false));
        assert!(view.accepts(0, true, true));
    }

    #[test]
    fn mp66_fallback_refresh_is_once_and_cancelled_by_primary_key() {
        let mut view = Route::new(Role::Viewer, None);
        let due = Instant::now() - Duration::from_secs(1);
        view.refresh_displays = 1;
        view.primary_refresh = Some((due, 1));
        assert!(!view.accepts(0, false, false));
        assert!(view.retry_primary_frame());
        assert!(!view.retry_primary_frame());
        view.primary_refresh = Some((due, 1));
        assert!(view.accepts(0, false, true));
        assert!(!view.retry_primary_frame());
    }

    #[tokio::test]
    #[ignore = "requires a disposable local hbbs"]
    async fn primary_to_quic_and_back_after_transport_loss() {
        let (mut view, mut host) = promote().await;
        assert!(view.accepts(0, false, false));
        assert!(!view.accepts(0, true, false));
        assert!(host.enqueue(&video(123, true, 48_000)));
        let frame = timeout(Duration::from_secs(3), async {
            loop {
                if let Some(frame) = step(&mut view, &mut host).await {
                    break frame;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(frame.vp9s().frames[0].pts, 123);
        assert!(view.accepts(frame.display, true, frame.vp9s().frames[0].key));
        assert!(!view.accepts(0, false, true));
        assert!(view.accepts(1, false, false));
        host.running.as_ref().unwrap().task.abort();
        timeout(Duration::from_secs(3), async {
            while view.active() || host.active() {
                step(&mut view, &mut host).await;
            }
        })
        .await
        .unwrap();
        assert!(!view.accepts(0, true, true));
        assert!(!view.accepts(0, false, false));
        assert!(view.accepts(0, false, true));
        assert!(view.accepts(0, false, false));
        assert_eq!(view.label(), "Relay");
        assert!(view.last_fast.is_some());
        assert!(view.retry_at.unwrap() <= Instant::now() + Duration::from_secs(6));
    }

    // Measure the encrypted transport only. The synthetic frame payload is not decoded.
    #[tokio::test]
    #[ignore = "requires a disposable local hbbs"]
    async fn paced_quic_video_preserves_frame_order() {
        let (mut view, mut host) = promote().await;
        const SIZE: usize = 48 * 1024;
        for hz in [60u64, 120] {
            let total = 3 * hz;
            let start = Instant::now();
            let mut latency = Vec::with_capacity(total as usize);
            for n in 0..total {
                sleep_until(start + Duration::from_nanos(n * 1_000_000_000 / hz)).await;
                let msg = video(n as i64, n == 0, SIZE);
                let sent = Instant::now();
                assert!(host.enqueue(&msg));
                let vf = timeout(Duration::from_secs(2), async {
                    loop {
                        if let Some(frame) = step(&mut view, &mut host).await {
                            break frame;
                        }
                        assert!(host.active() && view.active());
                    }
                })
                .await
                .unwrap();
                latency.push(sent.elapsed().as_micros());
                let frame = &vf.vp9s().frames[0];
                assert_eq!((frame.pts, frame.data.len()), (n as i64, SIZE));
                assert!(view.accepts(vf.display, true, frame.key));
            }
            let elapsed = start.elapsed().as_secs_f64();
            latency.sort_unstable();
            eprintln!("QUIC target={hz}Hz frames={total} rate={:.1}fps payload={:.2}Mbps median={}us p95={}us",
                total as f64 / elapsed, (total as usize * SIZE * 8) as f64 / elapsed / 1e6,
                latency[latency.len()/2], latency[latency.len()*95/100]);
        }
    }

    #[tokio::test]
    #[ignore = "requires a disposable local hbbs"]
    async fn missing_first_keyframe_requests_one_refresh_then_restores_primary() {
        let (mut view, _host) = promote().await;
        assert!(view.key_deadline.is_some());
        assert!(!view.accepts(0, true, false));
        let Event::Send(refresh) = view.key_timeout(false) else {
            panic!()
        };
        assert!(refresh.misc().refresh_video());
        let Event::Send(revert) = view.key_timeout(true) else {
            panic!()
        };
        assert_eq!(revert.media_route().kind.enum_value(), Ok(Kind::FALLBACK));
        assert!(!view.active());
        assert!(view.key_deadline.is_none());
    }

    #[tokio::test]
    async fn video_capacity_wait_yields_and_does_not_restart_on_control_input() {
        let mut host = Route::new(Role::Host, None);
        let (upload, mut frames) = mpsc::channel(1);
        host.running = Some(Running {
            check: Default::default(),
            task: tokio::spawn(pending()),
            attach: None,
            incoming: mpsc::channel(1).0,
            outgoing: mpsc::channel(1).1,
            upload,
            upload_deadline: None,
            refresh: Default::default(),
            download: mpsc::channel(1).1,
        });
        host.active = true;
        let frame = video(1, true, 8);
        assert!(host.enqueue(&frame));
        let first = host.running.as_ref().unwrap().upload_deadline.unwrap();
        tokio::select! {
            biased;
            _ = host.wait_for_upload() => panic!("full channel allowed immediate dequeue"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(host.running.as_ref().unwrap().upload_deadline, Some(first));
        let slot = host.wait_for_upload();
        assert!(Arc::ptr_eq(&frames.recv().await.unwrap().0, &frame));
        timeout(Duration::from_millis(100), slot).await.unwrap();
        assert!(host.enqueue(&frame));
        // A persistent stall must return to the caller's existing fallback.
        host.running.as_mut().unwrap().upload_deadline = Some(Instant::now());
        timeout(Duration::from_millis(100), host.wait_for_upload())
            .await
            .unwrap();
        assert!(!host.enqueue(&frame));
        let fallback = host.abort();
        assert_eq!(fallback.media_route().kind.enum_value(), Ok(Kind::FALLBACK));
        assert!(!host.active());
        host.wait_for_upload().await;
    }

    #[tokio::test]
    async fn revoking_a_family_cancels_an_active_route_and_retry() {
        let policy = Policy {
            server: "localhost:22116".into(),
            pk: hbb_common::sodiumoxide::crypto::sign::PublicKey([7; 32]),
            families: probe::V4 | probe::V6,
            primary: None,
            quic: true,
            backup: true,
            fixed_relay: String::new(),
        };
        let mut view = Route::new(Role::Viewer, Some(policy.clone()));
        view.fixture = Some(policy.clone());
        assert!(view.revalidate());
        view.fixture.as_mut().unwrap().families = probe::V4;
        view.active = true;
        view.attempt = 1;
        view.policy_check = Instant::now();
        view.running = Some(Running {
            check: Default::default(),
            task: tokio::spawn(pending()),
            attach: None,
            incoming: mpsc::channel(1).0,
            outgoing: mpsc::channel(1).1,
            upload: mpsc::channel(1).0,
            upload_deadline: None,
            refresh: Default::default(),
            download: mpsc::channel(1).1,
        });
        let Event::Send(msg) = view.next().await else {
            panic!()
        };
        assert_eq!(msg.media_route().kind.enum_value(), Ok(Kind::FALLBACK));
        assert!(!view.enabled() && !view.active() && view.running.is_none());
        assert!(view.retry_at.is_none());
        let mut host = Route::new(Role::Host, Some(policy.clone()));
        host.fixture = Some(Policy {
            server: "localhost:32116".into(),
            ..policy
        });
        host.begin(None);
        assert!(!host.enabled() && host.running.is_none());
    }

    fn fake_job(allowed: bool) -> Running {
        let check = reseek::Check::default();
        check.authorize(allowed);
        Running {
            check,
            task: tokio::spawn(pending()),
            attach: None,
            incoming: mpsc::channel(1).0,
            outgoing: mpsc::channel(1).1,
            upload: mpsc::channel(1).0,
            upload_deadline: None,
            refresh: Default::default(),
            download: mpsc::channel(1).1,
        }
    }

    #[tokio::test]
    async fn no_parallel_recheck_on_direct_desktop_and_no_fourth_try_without_consent() {
        let policy = Policy {
            server: "localhost:22116".into(),
            pk: hbb_common::sodiumoxide::crypto::sign::PublicKey([8; 32]),
            families: probe::V4,
            primary: None,
            quic: true,
            backup: true,
            fixed_relay: String::new(),
        };
        let mut view = Route::new(Role::Viewer, Some(policy.clone()));
        view.fixture = Some(policy);
        view.attempt = 3;
        view.running = Some(fake_job(false));
        view.active = true;
        view.family = super::super::quic_relay::FAMILY;
        view.schedule_upgrade();
        assert!(view.recheck_at.is_none());
        view.stop();
        assert!(view.retry_at.is_none());
        view.begin(None);
        assert!(view.running.is_none());
        view.running = Some(fake_job(true));
        view.active = true;
        view.family = 4;
        view.schedule_upgrade();
        assert!(view.recheck_at.is_none());
        view.family = relay::ALTERNATE;
        view.schedule_upgrade();
        assert!(view.recheck_at.is_some());
        view.trial = Some(Trial {
            number: 4,
            family: None,
            job: fake_job(true),
        });
        view.latest = 4;
        assert!(!view.receive(quality::signal(Kind::CLOSE, 4, 0)));
        assert!(view.active() && view.trial.is_none() && view.recheck_at.is_some());
        assert!(!view.receive(quality::signal(Kind::READY, 4, 4)));
        assert_eq!(view.family, relay::ALTERNATE);
        view.primary_lost = true;
        view.schedule_upgrade();
        assert!(view.recheck_at.is_none());
        view.stop();
        assert!(view.retry_at.is_none());
    }

    #[tokio::test]
    async fn crossed_offer_is_not_a_new_probe_and_fixed_relay_changes_cancel_retries() {
        let policy = Policy {
            server: "localhost:22116".into(),
            pk: hbb_common::sodiumoxide::crypto::sign::PublicKey([8; 32]),
            families: probe::V4,
            primary: None,
            quic: true,
            backup: true,
            fixed_relay: String::new(),
        };
        let mut host = Route::new(Role::Host, Some(policy.clone()));
        host.fixture = Some(policy.clone());
        host.latest = 1;
        host.attempt = 1;
        host.active = true;
        host.running = Some(fake_job(true));
        assert!(host.stop());
        let mut crossed = quality::signal(Kind::OFFER, 2, 0);
        crossed.previous = 1;
        crossed.mp3 = true;
        crossed.adaptive_probe = true;
        assert!(!host.receive(crossed.clone()));
        crossed.sequence = 3;
        assert!(!host.receive(crossed));
        assert_eq!(host.next_generation(), Some(3));
        assert!(host.trial.is_none() && host.running.is_none());
        let mut view = Route::new(Role::Viewer, Some(policy.clone()));
        view.fixture = Some(Policy {
            fixed_relay: "fixed.example:22117".into(),
            ..policy
        });
        view.retry_at = Some(Instant::now());
        view.continue_search = true;
        view.attempt = 3;
        assert!(timeout(Duration::from_millis(10), view.next())
            .await
            .is_err());
        assert!(!view.enabled() && view.running.is_none() && view.retry_at.is_none());
    }

    #[tokio::test]
    async fn disabled_or_legacy_peer_stays_on_primary() {
        let mut view = Route::viewer(false, "");
        let mut host = Route::host(false, None);
        view.peer_ready(true);
        host.receive(quality::signal(Kind::OFFER, 1, 3));
        assert!(view.running.is_none() && host.running.is_none());
        assert!(view.accepts(0, false, false));
        assert!(!view.accepts(0, true, true));
    }
}
