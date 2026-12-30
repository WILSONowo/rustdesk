pub mod policy;

pub fn wanted(w: usize, h: usize) -> bool {
    policy::dimensions(w, h) && crate::codec::Encoder::rext_for_all()
}

#[cfg(not(rev_rext))]
pub fn try_encoder(
    _: usize,
    _: usize,
    _: f32,
    _: u32,
    _: Option<usize>,
) -> Option<(crate::codec::Encoder, crate::codec::EncoderCfg)> {
    None
}

#[cfg(rev_rext)]
pub fn try_encoder(
    w: usize,
    h: usize,
    q: f32,
    fps: u32,
    gop: Option<usize>,
) -> Option<(crate::codec::Encoder, crate::codec::EncoderCfg)> {
    match encoder(w, h, q, fps, gop) {
        Ok(pair) => Some(pair),
        Err(_) => {
            revoke(true);
            None
        }
    }
}

#[cfg(rev_rext)]
mod native;
#[cfg(rev_rext)]
pub use native::*;

#[cfg(not(rev_rext))]
pub fn available(_encode: bool) -> bool {
    false
}

#[cfg(rev_rext)]
mod caps {
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };

    #[derive(Default)]
    struct Cache {
        running: bool,
        until: Option<Instant>,
        backend: i32,
        failures: u8,
    }
    lazy_static::lazy_static! {
        static ref CACHE: [Mutex<Cache>; 2] = Default::default();
    }
    pub fn revoke(encode: bool) {
        let mut c = CACHE[encode as usize].lock().unwrap();
        c.backend = 0;
        c.failures = c.failures.saturating_add(1);
        c.until = Some(Instant::now() + Duration::from_secs(90));
    }
    pub fn backend(encode: bool) -> i32 {
        let mut c = CACHE[encode as usize].lock().unwrap();
        let now = Instant::now();
        if c.failures >= 3 || c.running || c.until.is_some_and(|t| t > now) {
            return c.backend;
        }
        c.running = true;
        c.until = None;
        if std::thread::Builder::new()
            .name("rext-probe".into())
            .spawn(move || {
                let result = super::probe(encode);
                let mut c = CACHE[encode as usize].lock().unwrap();
                c.running = false;
                if c.until.is_some() {
                    return;
                } // revoked during the probe
                c.backend = if now.elapsed() < Duration::from_secs(5) {
                    result
                } else {
                    0
                };
                c.until = Some(
                    Instant::now() + Duration::from_secs(if c.backend > 0 { 1800 } else { 300 }),
                );
            })
            .is_err()
        {
            c.running = false;
            c.until = Some(now + Duration::from_secs(90));
        }
        c.backend
    }
}
#[cfg(rev_rext)]
pub use caps::{backend, revoke};

#[cfg(rev_rext)]
pub fn available(encode: bool) -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    !*OFF.get_or_init(|| std::env::var_os("RUSTDESKREV_DISABLE_REXT").is_some())
        && crate::codec::enable_hwcodec_option()
        && backend(encode) > 0
}
