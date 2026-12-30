//! Check the small, fixed MP1 video schema before protobuf allocates repeated
//! elements. Encoded frames are opaque. All data is still parsed by the standard
//! decoder. New codecs and future extensions fall back to the primary transport.

fn varint(rest: &mut &[u8]) -> Option<u64> {
    let mut result = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, next) = rest.split_first()?;
        *rest = next;
        if shift == 63 && byte > 1 {
            return None;
        }
        result |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Some(result);
        }
    }
    None
}

fn field<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let size = usize::try_from(varint(rest)?).ok()?;
    let (slice, next) = rest.split_at_checked(size)?;
    *rest = next;
    Some(slice)
}

fn encoded(mut entry: &[u8]) -> Option<()> {
    let mut seen = 0;
    while !entry.is_empty() {
        match varint(&mut entry)? {
            10 if seen & 1 == 0 => {
                if field(&mut entry)?.is_empty() {
                    return None;
                }
                seen |= 1;
            }
            16 if seen & 2 == 0 => {
                if varint(&mut entry)? > 1 {
                    return None;
                }
                seen |= 2;
            }
            24 if seen & 4 == 0 => {
                varint(&mut entry)?;
                seen |= 4;
            }
            _ => return None,
        }
    }
    (seen & 1 != 0).then_some(())
}

pub(super) fn video(mut record: &[u8]) -> Option<()> {
    let mut count = 0;
    let mut display = false;
    let mut epoch = false;
    while !record.is_empty() {
        match varint(&mut record)? {
            // VideoFrame.{vp9s,h264s,h265s,vp8s,av1s}
            kind @ (50 | 82 | 90 | 98 | 106) if count == 0 => {
                let mut frames = field(&mut record)?;
                if frames.is_empty() {
                    return None;
                }
                while !frames.is_empty() {
                    let tag = varint(&mut frames)?;
                    if tag == 18 && kind == 82 && count == 1 {
                        if field(&mut frames)?.len() < 17 || !frames.is_empty() { return None; }
                        break;
                    }
                    if count >= 64 || tag != 10 {
                        return None;
                    }
                    encoded(field(&mut frames)?)?;
                    count += 1;
                }
            }
            120 if !epoch => {
                if varint(&mut record)? < 2 { return None; }
                epoch = true;
            }
            112 if !display => {
                if varint(&mut record)? >= 64 {
                    return None;
                }
                display = true;
            }
            _ => return None,
        }
    }
    (count != 0).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames, VideoFrame};
    use hbb_common::protobuf::Message as _;

    #[test]
    fn all_supported_codecs_and_display_tags_round_trip() {
        for codec in [
            VideoFrame::set_vp8s,
            VideoFrame::set_vp9s,
            VideoFrame::set_h264s,
            VideoFrame::set_h265s,
            VideoFrame::set_av1s,
        ] {
            let mut v = VideoFrame {
                display: 63,
                ..Default::default()
            };
            codec(
                &mut v,
                EncodedVideoFrames {
                    frames: vec![
                        EncodedVideoFrame {
                            data: vec![0xaf; 135].into(),
                            key: true,
                            pts: -1,
                            ..Default::default()
                        };
                        64
                    ],
                    ..Default::default()
                },
            );
            let bytes = v.write_to_bytes().unwrap();
            assert_eq!(video(&bytes), Some(()));
            assert!(video(&bytes[..bytes.len() - 1]).is_none());
            let joined = [&bytes[..], &bytes[..]].concat();
            assert!(video(&joined).is_none());
        }
    }

    #[test]
    fn rejects_amplification_invalid_tags_overflow_and_truncation() {
        let mut v = VideoFrame::new();
        v.set_vp9s(EncodedVideoFrames {
            frames: vec![
                EncodedVideoFrame {
                    data: vec![1].into(),
                    ..Default::default()
                };
                65
            ],
            ..Default::default()
        });
        assert!(video(&v.write_to_bytes().unwrap()).is_none());
        for bytes in [
            &[][..],
            &[50, 2, 10, 0],
            &[50, 0],
            &[112, 64],
            &[112, 0, 112, 0],
            &[0xff; 11],
            &[50, 255, 255, 255, 255, 15],
            &[50, 1, 0],
        ] {
            assert!(video(bytes).is_none());
        }
    }
}
