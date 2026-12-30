//! Session-bound video split on an existing, secured desktop QUIC session.
//! Proofs travel inside RustDesk encryption. A relay terminating two TLS
//! sessions cannot transfer the video capability from one to the other.
use super::{first_quic, frames, quality, Role};
use base::message_proto::{media_route::Kind, MediaRoute};
use hbb_common::{bytes::Bytes, sodiumoxide::utils::memcmp, Stream};

pub(super) struct Binding {
    conn: quinn::Connection,
    local: Bytes,
    remote: Bytes,
}

fn proof(conn: &quinn::Connection, role: Role) -> Option<Bytes> {
    let mut data = [0; 32];
    let context: &[u8] = match role {
        Role::Host => b"host",
        Role::Viewer => b"viewer",
    };
    conn.export_keying_material(&mut data, b"EXPORTER-rd-primary-frames-v1", context).ok()?;
    Some(Bytes::copy_from_slice(&data))
}

impl Binding {
    pub fn new(stream: &Stream, role: Role) -> Option<Self> {
        let conn = first_quic::connection(stream)?;
        Some(Self { local: proof(&conn, role)?, remote: proof(&conn, role.peer())?, conn })
    }

    pub fn signal(&self, generation: u64) -> MediaRoute {
        let mut msg = quality::signal(Kind::PRIMARY_FRAMES, generation, 0);
        msg.recovery = true;
        msg.nonce = self.local.clone();
        msg
    }

    pub fn verify(&self, msg: &MediaRoute) -> bool {
        msg.sequence != 0 && self.conn.close_reason().is_none() && msg.kind.enum_value() == Ok(Kind::PRIMARY_FRAMES)
            && msg.nonce.len() == 32 && memcmp(&self.remote, &msg.nonce)
    }

    pub fn activate(&self, role: Role) -> quinn::Connection {
        if role == Role::Viewer {
            self.conn.set_max_concurrent_uni_streams(frames::LIMIT.into());
        }
        self.conn.clone()
    }
}
