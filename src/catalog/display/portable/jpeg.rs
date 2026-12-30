//! Candidate JFIF decoder for a separately authorized publisher.
//! No file access, network, external dependencies or global state.
#![forbid(unsafe_code)]

mod entropy;
mod metadata;
mod render;

use entropy::Table;

pub type Raster = (usize, usize, Vec<u8>);
type Result<T> = std::result::Result<T, &'static str>;
const BAD: &str = "unavailable";
const MAX_INPUT: usize = 2 << 20;
const MAX_ICC: usize = 128 << 10;
const UNSEEN: u8 = 255;

fn ensure(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(BAD)
    }
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    ensure(n <= data.len())?;
    let (first, rest) = data.split_at(n);
    *data = rest;
    Ok(first)
}
fn byte(data: &mut &[u8]) -> Result<u8> {
    Ok(take(data, 1)?[0])
}
fn word(data: &mut &[u8]) -> Result<usize> {
    let p = take(data, 2)?;
    Ok(usize::from(u16::from_be_bytes([p[0], p[1]])))
}

fn marker(data: &mut &[u8]) -> Result<u8> {
    ensure(byte(data)? == 0xff)?;
    let mut id = byte(data)?;
    let mut fill = 0;
    while id == 0xff {
        fill += 1;
        ensure(fill <= 32)?;
        id = byte(data)?;
    }
    ensure(id != 0)?;
    Ok(id)
}

struct Plane {
    id: u8,
    factor: usize,
    width: usize,
    height: usize,
    stride: usize,
    quant: usize,
    bits: [u8; 64],
    // Zig-zag coefficients become row-major samples in-place after EOI.
    blocks: Vec<[i16; 64]>,
}
struct Frame {
    progressive: bool,
    max_factor: usize,
    columns: usize,
    rows: usize,
    planes: Vec<Plane>,
}
#[derive(Default)]
struct Tables {
    quant: [Option<[u8; 64]>; 4],
    dc: [Option<Table>; 4],
    ac: [Option<Table>; 4],
    restart: usize,
}

impl Frame {
    fn parse(
        mut body: &[u8],
        progressive: bool,
        current: &mut impl FnMut() -> bool,
    ) -> Result<Self> {
        ensure(byte(&mut body)? == 8)?;
        let height = word(&mut body)?;
        let width = word(&mut body)?;
        ensure((1..=2048).contains(&width) && (1..=2048).contains(&height))?;
        let count = byte(&mut body)?;
        ensure(matches!(count, 1 | 3) && body.len() == 3 * count as usize)?;
        let max_factor = match (count, body[1]) {
            (1 | 3, 0x11) => 1,
            (1 | 3, 0x22) => 2,
            _ => return Err(BAD),
        };
        let columns = width.div_ceil(max_factor * 8);
        let rows = height.div_ceil(max_factor * 8);
        let mut planes = Vec::with_capacity(count as usize);
        for i in 0..count {
            let id = byte(&mut body)?;
            ensure(id == i + 1)?;
            let factor = if i == 0 { max_factor } else { 1 };
            ensure(byte(&mut body)? as usize == factor * 17)?;
            let quant = byte(&mut body)? as usize;
            ensure(quant < 4)?;
            let stride = columns * factor;
            let n = stride * rows * factor;
            let mut blocks = Vec::new();
            blocks.try_reserve_exact(n).map_err(|_| BAD)?;
            // Initialize at most 64 KiB between polls, including the
            // first and final chunks of each full-resolution plane.
            while blocks.len() < n {
                ensure(current())?;
                blocks.resize(n.min(blocks.len() + 512), [0; 64]);
            }
            planes.push(Plane {
                id,
                factor,
                width: (width * factor).div_ceil(max_factor),
                height: (height * factor).div_ceil(max_factor),
                stride,
                quant,
                bits: [UNSEEN; 64],
                blocks,
            });
        }
        Ok(Self {
            progressive,
            max_factor,
            columns,
            rows,
            planes,
        })
    }
}

impl Tables {
    fn quant(&mut self, mut s: &[u8]) -> Result<()> {
        ensure(!s.is_empty())?;
        while !s.is_empty() {
            let key = byte(&mut s)? as usize;
            ensure(key < 4 && self.quant[key].is_none())?;
            let q: [u8; 64] = take(&mut s, 64)?.try_into().map_err(|_| BAD)?;
            ensure(!q.contains(&0))?;
            self.quant[key] = Some(q);
        }
        Ok(())
    }

    fn huffman(&mut self, mut s: &[u8], current: &mut impl FnMut() -> bool) -> Result<()> {
        ensure(!s.is_empty())?;
        let mut parsed = 0;
        while !s.is_empty() {
            // One segment can replace the same tiny table thousands of times.
            if parsed % 16 == 0 {
                ensure(current())?;
            }
            parsed += 1;
            let tag = byte(&mut s)?;
            let slot = (tag & 15) as usize;
            ensure(slot < 4)?;
            match tag >> 4 {
                0 => self.dc[slot] = Some(Table::parse(&mut s, false)?),
                1 => self.ac[slot] = Some(Table::parse(&mut s, true)?),
                _ => return Err(BAD),
            }
        }
        Ok(())
    }
}

fn jfif(body: &[u8]) -> Result<()> {
    ensure(
        body.len() == 14
            && body.starts_with(b"JFIF\0")
            && body[5] == 1
            && body[6] <= 2
            && body[7] <= 2
            && body[12..] == [0, 0],
    )
}

// Some v2 encoders stop after the final tag instead of appending its
// alignment padding. Only the final END may be unaligned. Never append
// bytes, change the declared size, or approve trailing unreferenced data.
// The trusted callback still has to validate all tags and the transform.
fn profile_end(b: &[u8]) -> bool {
    if b.len() % 4 == 0 {
        return true;
    }
    if b[8] != 2 {
        return false;
    }
    let read = |at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize;
    let count = read(128);
    if !(7..=128).contains(&count) || 132 + 12 * count > b.len() {
        return false;
    }
    (0..count).any(|i| {
        let start = read(136 + 12 * i);
        let len = read(140 + 12 * i);
        start >= 132 + 12 * count
            && start % 4 == 0
            && len >= 8
            && start.checked_add(len) == Some(b.len())
    })
}

pub(super) enum Ending {
    Strict,
    LegacyV2,
}

#[derive(Default)]
struct Profile {
    data: Vec<u8>,
    seen: u8,
    total: u8,
}
impl Profile {
    fn append(&mut self, body: &[u8]) -> Result<()> {
        let s = body.strip_prefix(b"ICC_PROFILE\0").ok_or(BAD)?;
        ensure(
            s.len() > 2
                && s[0] == self.seen + 1
                && (1..=8).contains(&s[1])
                && s[0] <= s[1]
                && (self.seen == 0 || self.total == s[1]),
        )?;
        ensure(self.data.len() + s.len() - 2 <= MAX_ICC)?;
        self.total = s[1];
        self.seen = s[0];
        self.data.try_reserve_exact(s.len() - 2).map_err(|_| BAD)?;
        self.data.extend_from_slice(&s[2..]);
        Ok(())
    }

    fn check<T>(
        &self,
        channels: usize,
        ending: Ending,
        profile: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Result<Option<T>> {
        if self.seen == 0 {
            ensure(matches!(ending, Ending::Strict))?;
            return Ok(None);
        }
        let b = &self.data;
        ensure(
            channels == 3
                && self.seen == self.total
                && b.len() >= 132
                && u32::from_be_bytes(b[..4].try_into().map_err(|_| BAD)?) as usize == b.len()
                && &b[16..20] == b"RGB "
                && &b[36..40] == b"acsp"
                && match ending {
                    Ending::Strict => profile_end(b),
                    Ending::LegacyV2 => super::profile::legacy_end(b),
                },
        )?;
        profile(b).map(Some).ok_or(BAD)
    }
}

/// No ICCs accepted by default. Caller independently verifies source identity.
pub fn decode(encoded: &[u8], current: impl FnMut() -> bool) -> Result<Raster> {
    decode_with_profile(encoded, current, |_| None::<fn([u8; 3]) -> [u8; 3]>)
}

/// Provide only independently reviewed exact-byte profiles and RGB-to-sRGB mappings.
/// A header, name or profile claimed by the source is never sufficient.
pub fn decode_with_profile<T: Fn([u8; 3]) -> [u8; 3]>(
    encoded: &[u8],
    current: impl FnMut() -> bool,
    map_profile: impl FnOnce(&[u8]) -> Option<T>,
) -> Result<Raster> {
    decode_with_ending(encoded, current, Ending::Strict, map_profile)
}

pub(super) fn decode_with_ending<T: Fn([u8; 3]) -> [u8; 3]>(
    mut encoded: &[u8],
    mut current: impl FnMut() -> bool,
    ending: Ending,
    map_profile: impl FnOnce(&[u8]) -> Option<T>,
) -> Result<Raster> {
    ensure(current() && encoded.len() <= MAX_INPUT && take(&mut encoded, 2)? == [0xff, 0xd8])?;
    let mut tables = Tables::default();
    let mut frame: Option<Frame> = None;
    let mut profile = Profile::default();
    let mut metadata: Option<metadata::Hints<'_>> = None;
    let mut scans = 0;
    for i in 0..256 {
        ensure(current())?;
        let m = marker(&mut encoded)?;
        ensure(i != 0 || m == 0xe0)?;
        if profile.seen < profile.total {
            ensure(m == 0xe2)?;
        }
        if m == 0xd9 {
            let mut frame = frame.ok_or(BAD)?;
            ensure(
                scans != 0
                    && encoded.is_empty()
                    && frame
                        .planes
                        .iter()
                        .all(|p| p.bits.iter().all(|&bit| bit == 0)),
            )?;
            if let Some(hints) = metadata {
                let image = &frame.planes[0];
                hints.check(&profile.data, image.width, image.height, frame.planes.len())?;
            }
            let convert = profile.check(frame.planes.len(), ending, map_profile)?;
            ensure(current())?;
            return render::image(&mut frame, &tables, &mut current, convert);
        }
        let n = word(&mut encoded)?.checked_sub(2).ok_or(BAD)?;
        let body = take(&mut encoded, n)?;
        match m {
            0xe0 if i == 0 => jfif(body)?,
            0xe1 if metadata.is_none() && frame.is_none() => {
                metadata = Some(metadata::parse(body)?);
            }
            0xe2 if frame.is_none() => profile.append(body)?,
            0xfe => (),
            0xc0 | 0xc2 if frame.is_none() => {
                frame = Some(Frame::parse(body, m == 0xc2, &mut current)?)
            }
            0xdb if scans == 0 => tables.quant(body)?,
            0xc4 => tables.huffman(body, &mut current)?,
            0xdd if n == 2 => tables.restart = word(&mut &body[..])?,
            0xda => {
                scans += 1;
                ensure(scans <= 32)?;
                entropy::scan(
                    frame.as_mut().ok_or(BAD)?,
                    &tables,
                    body,
                    &mut encoded,
                    &mut current,
                )?;
            }
            _ => return Err(BAD),
        }
    }
    Err(BAD)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_plane_initialization() {
        // One plane, 32 x 17 blocks. The second poll is inside this plane.
        let body = [8, 0, 136, 1, 0, 1, 1, 17, 0];
        let mut polls = 0;
        let frame = Frame::parse(&body, false, &mut || {
            polls += 1;
            polls < 2
        });
        assert!(frame.is_err());
        assert_eq!(polls, 2);
        assert!(Frame::parse(&body, false, &mut || true).is_ok());
    }

    #[test]
    fn cancel_table_replacement() {
        let mut table = [0; 18];
        table[1] = 1;
        let body = table.repeat(17);
        let mut polls = 0;
        let mut t = Tables::default();
        let outcome = t.huffman(&body, &mut || {
            polls += 1;
            polls < 2
        });
        assert_eq!(outcome, Err(BAD));
        assert_eq!(polls, 2);
        assert!(t.dc[0].is_some());
        assert!(t.huffman(&body, &mut || true).is_ok());
    }
}
