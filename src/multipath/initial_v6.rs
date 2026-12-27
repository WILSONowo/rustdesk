//! First desktop connection when route/STUN discovery found no bindable IPv6.
//! The signed address belongs to this socket only. Never put it in the bind cache.
use super::probe;
use base::config::keys;
use hbb_common::{
    bytes::Bytes,
    config::{self, Config},
    log,
    sodiumoxide::randombytes::randombytes_into,
    tokio::{
        net::UdpSocket,
        sync::Semaphore,
        task::spawn_blocking,
        time::{timeout, Duration},
    },
    AddrMangle,
};
use std::{
    net::{SocketAddr, ToSocketAddrs},
    sync::Arc,
};

static WORK: Semaphore = Semaphore::const_new(8);
const BUDGET: Duration = Duration::from_millis(520);

pub(crate) fn eligible(addr: SocketAddr) -> bool {
    addr.is_ipv6() && !addr.ip().is_loopback() && addr.port() >= 1024 && probe::routable(addr.ip())
}

pub(super) fn allowed(server: &str, key: &str) -> bool {
    !server.is_empty()
        && !key.is_empty()
        && !config::use_ws()
        && !Config::is_proxy()
        && crate::get_ipv6_punch_enabled()
        && !crate::common::is_public(server)
        && server == Config::get_rendezvous_server()
        && key == Config::get_option(keys::OPTION_KEY)
}

pub(crate) async fn local() -> Option<(Arc<UdpSocket>, Bytes)> {
    discover(
        Config::get_rendezvous_server(),
        Config::get_option(keys::OPTION_KEY),
    )
    .await
}

pub(crate) async fn discover(server: String, key: String) -> Option<(Arc<UdpSocket>, Bytes)> {
    if !allowed(&server, &key) {
        return None;
    }
    let pk = crate::common::get_rs_pk(&key)?;
    let slot = WORK.try_acquire().ok()?;
    timeout(BUDGET, async {
        // Keep the permit with a slow resolver even after timeout or cancellation.
        let name = server.clone();
        let (_slot, observer) = spawn_blocking(move || {
            let addr = name
                .to_socket_addrs()
                .ok()?
                .take(16)
                .find(|a| eligible(*a))?;
            Some((slot, addr))
        })
        .await
        .ok()??;
        if !allowed(&server, &key) {
            return None;
        }
        let socket = UdpSocket::bind("[::]:0").await.ok()?;
        let mut nonce = [0u8; 32];
        nonce[..8].copy_from_slice(b"RDMP41V6");
        randombytes_into(&mut nonce[8..]);
        let (addr, _) = probe::sample(&socket, observer, pk, nonce, &[180, 280])
            .await
            .ok()??;
        if !eligible(addr) || !allowed(&server, &key) {
            return None;
        }
        hbb_common::throttled_log!(
            Duration::from_secs(10),
            debug,
            "MP4.1: signed IPv6 candidate"
        );
        Some((Arc::new(socket), AddrMangle::encode(addr).into()))
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrict_initial_ipv6_destinations() {
        for raw in [
            "[::]:2000",
            "[::1]:2000",
            "[fdfe:dcba:9876::1]:21116",
            "[fe80::1]:21116",
            "[::ffff:198.18.0.2]:21116",
            "[ff02::1]:21116",
            "[2001:db8::1]:65535",
            "[2002::1]:21116",
            "198.18.0.1:21116",
            "[2606:4700::1]:53",
        ] {
            assert!(!eligible(raw.parse().unwrap()), "{raw}");
        }
        assert!(eligible("[2606:4700::1]:21116".parse().unwrap()));
    }
}
