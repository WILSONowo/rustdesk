//! Full-screen AVC444v2 B1..B9, MS-RDPEGFX 3.3.8.3.3. Compact NV12 views.
use std::convert::TryInto;
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Size(pub usize, pub usize);
impl Size {
    pub fn valid(self) -> bool {
        let Size(w, h) = self;
        (144..=4096).contains(&w)
            && (144..=4096).contains(&h)
            && w % 4 == 0
            && h % 2 == 0
            && w * h <= 4096 * 2160
    }
    pub fn split(self, src: &[u8], main: &mut Vec<u8>, aux: &mut Vec<u8>) -> bool {
        if !self.valid() {
            return false;
        }
        let Size(w, h) = self;
        let n = w * h;
        if src.len() < 3 * n {
            return false;
        }
        main.resize(n * 3 / 2, 0);
        aux.resize(n * 3 / 2, 0);
        main[..n].copy_from_slice(&src[..n]);
        // Traverse one chroma plane and a pair of rows at a time. Contiguous
        // slices let LLVM vectorize the 2x2 reduction without per-pixel bounds checks.
        let (odd, bottom) = aux.split_at_mut(n);
        let half = w / 2;
        for p in 0..2 {
            let plane = &src[(1 + p) * n..(2 + p) * n];
            for y in 0..h / 2 {
                let (top, low) = plane[2 * y * w..2 * (y + 1) * w].split_at(w);
                let (a, b) = odd[2 * y * w..2 * (y + 1) * w].split_at_mut(w);
                let a = &mut a[p * half..(p + 1) * half];
                let b = &mut b[p * half..(p + 1) * half];
                let c = &mut bottom[y * w + p * half..y * w + (p + 1) * half];
                let uv = &mut main[n + y * w..n + (y + 1) * w];
                for x in 0..half {
                    let i = x * 2;
                    a[x] = top[i + 1];
                    b[x] = low[i + 1];
                    c[x] = low[i];
                    uv[i + p] =
                        ((top[i] as u16 + a[x] as u16 + b[x] as u16 + c[x] as u16 + 2) / 4) as u8;
                }
            }
        }
        true
    }
    pub fn join(self, main: &[u8], aux: &[u8], out: &mut Vec<u8>) -> bool {
        if !self.valid() {
            return false;
        }
        let Size(w, h) = self;
        let n = w * h;
        if main.len() != n * 3 / 2 || aux.len() != main.len() {
            return false;
        }
        out.resize(n * 3, 0);
        out[..n].copy_from_slice(&main[..n]);
        let (odd, bottom) = aux.split_at(n);
        let half = w / 2;
        for p in 0..2 {
            let plane = &mut out[(1 + p) * n..(2 + p) * n];
            for y in 0..h / 2 {
                let (top, low) = plane[2 * y * w..2 * (y + 1) * w].split_at_mut(w);
                let offset = 2 * y * w + p * half;
                let b = &odd[offset..offset + half];
                let d = &odd[offset + w..offset + w + half];
                let c = &bottom[y * w + p * half..y * w + (p + 1) * half];
                let uv = &main[n + y * w..n + (y + 1) * w];
                for x in 0..half {
                    let i = 2 * x;
                    let avg = uv[i + p] as i32;
                    let a = 4 * avg - b[x] as i32 - c[x] as i32 - d[x] as i32;
                    top[i] = if (a - avg).abs() > 30 {
                        a.clamp(0, 255) as u8
                    } else {
                        avg as u8
                    };
                    top[i + 1] = b[x];
                    low[i] = c[x];
                    low[i + 1] = d[x];
                }
            }
        }
        true
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Label {
    pub lc: u8,
    pub generation: u64,
    pub seq: u32,
    pub size: Size,
}
pub const HEADER: usize = 17;
impl Label {
    pub fn read(b: &[u8]) -> Option<Self> {
        if b.len() < HEADER
            || b.len() > 16 * 1024 * 1024
            || b[0] > 2
            || (b[0] == 1) != (b.len() == HEADER)
        {
            return None;
        }
        let generation = u64::from_be_bytes(b[1..9].try_into().ok()?);
        let seq = u32::from_be_bytes(b[9..13].try_into().ok()?);
        let size = Size(
            u16::from_be_bytes(b[13..15].try_into().ok()?) as _,
            u16::from_be_bytes(b[15..17].try_into().ok()?) as _,
        );
        (generation != 0 && seq != 0 && size.valid()).then_some(Self {
            lc: b[0],
            generation,
            seq,
            size,
        })
    }
    pub fn write(self, aux: &[u8]) -> Vec<u8> {
        let mut b = Vec::with_capacity(HEADER + aux.len());
        b.push(self.lc);
        b.extend(self.generation.to_be_bytes());
        b.extend(self.seq.to_be_bytes());
        b.extend((self.size.0 as u16).to_be_bytes());
        b.extend((self.size.1 as u16).to_be_bytes());
        b.extend_from_slice(aux);
        b
    }
    pub fn follows(self, last: Option<Self>, key: bool) -> bool {
        if self.lc != 2 && key {
            return last.is_none_or(|l| l.generation != self.generation || self.seq > l.seq);
        }
        last.is_some_and(|l| {
            l.generation == self.generation
                && l.size == self.size
                && if self.lc == 2 {
                    !key && l.lc == 1 && l.seq == self.seq
                } else {
                    l.seq.checked_add(1) == Some(self.seq)
                }
        })
    }
}
#[test]
fn avc444_v2_planes() {
    let s = Size(256, 144);
    let n = 256 * 144;
    let mut src = vec![128; n * 3];
    for i in 0..n {
        src[n + i] = if i % 2 == 0 { 64 } else { 192 };
        src[2 * n + i] = if i / 256 % 2 == 0 { 192 } else { 64 };
    }
    let (mut a, mut b, mut o) = (vec![], vec![], vec![]);
    assert!(s.split(&src, &mut a, &mut b));
    assert_eq!(&a[n..n + 2], &[128, 128]);
    assert_eq!(&b[n..n + 2], &[64, 64]);
    assert_eq!(b[n + 128], 64);
    assert!(s.join(&a, &b, &mut o));
    assert_eq!(o, src);
    assert!(!s.join(&a, &b[1..], &mut o));
    assert!(!Size(258, 144).valid());
    assert!(!Size(usize::MAX, 1).valid());
}
#[test]
fn avc444_dependencies() {
    let main = Label {
        lc: 1,
        generation: 1,
        seq: 1,
        size: Size(1920, 1080),
    };
    let aux = Label { lc: 2, ..main };
    assert!(!aux.follows(None, false));
    assert!(aux.follows(Some(main), false));
    assert!(!aux.follows(Some(aux), false));
    assert!(!aux.follows(
        Some(Label {
            generation: 2,
            ..main
        }),
        false
    ));
    assert!(!aux.follows(
        Some(Label {
            size: Size(256, 256),
            ..main
        }),
        false
    ));
    assert!(!Label { seq: 3, ..main }.follows(Some(main), false));
    assert!(Label::read(&main.write(&[])).is_some());
    for lc in 0..=255 {
        assert_eq!(
            Label::read(&Label { lc, ..main }.write(&[1])).is_some(),
            lc == 0 || lc == 2
        );
    }
    for n in 0..HEADER {
        assert!(Label::read(&vec![0; n]).is_none());
    }
}
