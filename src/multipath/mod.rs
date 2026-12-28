//! Initial KCP selection and optional paths for an authorized session. No alternate login.
pub(crate) mod initial;
pub(crate) mod initial_v6;
pub(crate) mod first_quic;
mod bounds;
mod control;
mod discovery;
mod frames;
#[cfg(test)]
mod lab;
mod negotiate;
mod nominate;
mod pipe;
mod predict;
mod primary_frames;
mod probe;
pub(crate) mod physical;
mod quality;
mod quic_relay;
mod relay;
mod reseek;
mod route;

pub(crate) use route::{Event, Route};
mod transport;

use hbb_common::sodiumoxide::crypto::hash::sha256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Viewer,
    Host,
}

impl Role {
    fn peer(self) -> Self {
        match self {
            Self::Viewer => Self::Host,
            Self::Host => Self::Viewer,
        }
    }
}

#[derive(Clone, Copy)]
struct Session {
    viewer: [u8; 32],
    host: [u8; 32],
}

impl Session {
    fn token(self, role: Role, punch: bool) -> [u8; 32] {
        let mut input = [0u8; 74];
        input[..8].copy_from_slice(b"rd-mp-v1");
        input[8] = role as u8;
        input[9] = punch as u8;
        input[10..42].copy_from_slice(&self.viewer);
        input[42..].copy_from_slice(&self.host);
        sha256::hash(&input).0
    }
}

// Only the explicitly requested loopback tests use the synthetic application profile.
#[cfg(test)]
fn test_policy(host: &str, families: u32) -> negotiate::Policy {
    let port = std::env::var("RDMP_TEST_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let pk = crate::common::get_rs_pk(&std::env::var("RDMP_TEST_KEY").unwrap()).unwrap();
    *hbb_common::config::APP_NAME.write().unwrap() =
        format!("RustDeskRevTest{}", std::process::id());
    negotiate::Policy {
        server: format!("{host}:{port}"),
        pk,
        families,
        primary: None,
        quic: true,
        backup: true,
        fixed_relay: String::new(),
    }
}
