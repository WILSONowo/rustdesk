//! Android UI bridge only. Adjacent hardware keys share one bridge call.
//! Each entry still uses the original session and keyboard translation.
use serde_derive::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Key {
    Legacy(String, bool, bool, bool, bool, bool, bool),
    Hid(String, u16, u8, bool),
}

fn decode(data: &str) -> Option<Vec<Key>> {
    if data.len() > 8192 {
        return None;
    }
    let keys: Vec<Key> = serde_json::from_str(data).ok()?;
    if !(1..=16).contains(&keys.len())
        || !keys.iter().all(|key| match key {
            Key::Legacy(name, down, press, ..) => {
                !name.is_empty() && name.len() <= 128 && !(*down && *press)
            }
            Key::Hid(text, _, locks, _) => text.len() <= 128 && locks & !0x0e == 0,
        })
    {
        return None;
    }
    Some(keys)
}

#[cfg(target_os = "android")]
pub(super) fn send(s: &crate::flutter::FlutterSession, id: super::SessionID, data: &str) {
    let Some(keys) = decode(data) else {
        hbb_common::log::trace!("rejected invalid Android keyboard batch");
        return;
    };
    for entry in keys {
        match entry {
            Key::Legacy(name, down, press, alt, ctrl, shift, cmd) => {
                s.input_key(&name, down, press, alt, ctrl, shift, cmd);
            }
            Key::Hid(text, code, locks, down) => s.handle_flutter_key_event(
                id,
                &s.get_keyboard_mode(),
                &text,
                i32::from(code),
                i32::from(locks),
                down,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_legacy_modifiers_and_hid_release() {
        let data = r#"[{"legacy":["a",true,false,true,false,true,false]},{"hid":["",4,2,false]}]"#;
        let keys = decode(data).unwrap();
        assert!(matches!(
            keys.as_slice(),
            [Key::Legacy(a, true, false, true, false, true, false), Key::Hid(b, 4, 2, false)]
                if a == "a" && b.is_empty()
        ));
    }

    #[test]
    fn rejects_invalid_or_oversized_batches_before_forwarding() {
        for data in [
            "[]",
            r#"[{"hid":["",4,0,true]},{"hid":["",65536,0,false]}]"#,
            r#"[{"hid":["",4,255,false]}]"#,
            r#"[{"legacy":["x",true,true,false,false,false,false]}]"#,
        ] {
            assert!(decode(data).is_none());
        }
        let key = r#"{"hid":["",4,0,true]}"#;
        assert!(decode(&format!("[{}]", [key; 16].join(","))).is_some());
        assert!(decode(&format!("[{}]", [key; 17].join(","))).is_none());
        assert!(decode(&" ".repeat(8193)).is_none());
    }
}
