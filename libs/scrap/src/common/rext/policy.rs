// A 420 upsample has almost the same mean on adjacent columns.
pub fn stripes(row: &[u8]) -> bool {
    if row.len() < 128 {
        return false;
    }
    let contrast: i32 = row[..128]
        .chunks_exact(2)
        .map(|p| p[1] as i32 - p[0] as i32)
        .sum();
    contrast >= 100 * 64
}

pub fn eligible(peers: impl Iterator<Item = (bool, bool, bool)>) -> bool {
    let mut present = false;
    for (requested, verified, compatible) in peers {
        if !requested || !verified || !compatible {
            return false;
        }
        present = true;
    }
    present
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sampling_and_intersection() {
        assert!(stripes(&[64, 192].repeat(64)));
        assert!(!stripes(&[128; 128]));
        assert!(!stripes(&[192, 64].repeat(64)));
        let yes = (true, true, true);
        assert!(eligible([yes, yes].iter().copied()));
        for no in [
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            assert!(!eligible([yes, no].iter().copied()));
        }
        assert!(!eligible(std::iter::empty()));
    }
}

pub fn dimensions(w: usize, h: usize) -> bool {
    (144..=4096).contains(&w)
        && (144..=4096).contains(&h)
        && w * h <= 4096 * 2160
        && (w | h) & 1 == 0
}

// Inspect only Annex B headers. Require a complete parameter set on our IDRs;
// older streams without one continue through their original decoder.
pub fn idr(bytes: &[u8]) -> Option<bool> {
    let mut flags = 0;
    let mut format = None;
    let data = &bytes[..bytes.len().min(65536)];
    for (i, s) in data.windows(5).enumerate() {
        if s[..3] != [0, 0, 1] {
            continue;
        }
        match (s[3] >> 1) & 63 {
            32 => flags |= 1,
            34 => flags |= 2,
            33 => {
                let mut rbsp = [0u8; 64];
                let mut n = 0;
                let mut zero = 0;
                for &b in &data[i + 5..] {
                    if zero >= 2 && b == 3 {
                        zero = 0;
                        continue;
                    }
                    rbsp[n] = b;
                    n += 1;
                    if n == 64 {
                        break;
                    }
                    zero = if b == 0 { zero + 1 } else { 0 };
                }
                if n < 14 || rbsp[0] & 14 != 0 {
                    return None;
                }
                // sps_video_parameter_set_id + sublayer header + profile_tier_level
                let mut pos = 104usize;
                let mut ue = || {
                    let mut v = 1u32;
                    let mut next = || {
                        if pos >= 8 * n {
                            return None;
                        }
                        let val = rbsp[pos / 8] >> (7 - pos % 8) & 1;
                        pos += 1;
                        Some(val as u32)
                    };
                    let mut k = 0;
                    while next()? == 0 {
                        k += 1;
                        if k > 16 {
                            return None;
                        }
                    }
                    for _ in 0..k {
                        v = v * 2 + next()?
                    }
                    Some(v - 1)
                };
                if ue()? > 15 {
                    return None;
                }
                match ue()? {
                    3 if rbsp[1] & 31 == 4 => format = Some(true),
                    1 => format = Some(false),
                    _ => return None,
                }
            }
            19 | 20 if flags == 3 => return format,
            _ => {}
        }
    }
    None
}
#[cfg(test)]
#[test]
fn rext_idr() {
    let p = include_bytes!("stripe.hevc");
    assert_eq!(idr(p), Some(true));
    for n in 0..32 {
        assert_eq!(idr(&p[..n]), None)
    }
    assert!(!dimensions(usize::MAX, 144));
    assert!(!dimensions(1921, 1080));
}

// Only sustained processing overload counts. Idle gaps and wire delay do not.
#[derive(Default)]
pub struct Budget {
    fps: u32,
    frames: u32,
    slow: u32,
    windows: u8,
}
impl Budget {
    pub fn overloaded(&mut self, fps: u32, cost: std::time::Duration) -> bool {
        if fps != self.fps {
            *self = Self { fps, ..Default::default() };
        }
        self.frames += 1;
        if cost.as_micros() * fps as u128 > 1_200_000 {
            self.slow += 1;
        }
        if self.frames < (fps / 2).max(8) {
            return false;
        }
        self.windows = if self.slow * 2 > self.frames {
            self.windows.saturating_add(1)
        } else {
            0
        };
        self.slow = 0;
        self.frames = 0;
        self.windows >= 3
    }
}
#[cfg(test)]
#[test]
fn sustained_cost() {
    let mut budget = Budget::default();
    let ms = std::time::Duration::from_millis;
    for fps in [60, 75, 90, 120, 144] {
        for _ in 0..fps * 2 {
            assert!(!budget.overloaded(fps, ms(4)))
        }
    }
    for _ in 0..179 {
        assert!(!budget.overloaded(120, ms(15)))
    }
    assert!(budget.overloaded(120, ms(15)));
}
