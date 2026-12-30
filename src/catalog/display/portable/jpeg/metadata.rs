//! Read only rendering-relevant instructions from APP1. No text output,
//! traversal of opaque payloads or decoding of any thumbnail. The permitted
//! graph consists of IFD0 and at most two direct non-recursive children.
use super::{ensure, Result, BAD};

#[derive(Default)]
pub(super) struct Hints<'a> {
    profile: Option<&'a [u8]>,
    color: Option<u16>,
    components: Option<&'a [u8]>,
    width: Option<usize>,
    height: Option<usize>,
}
impl Hints<'_> {
    pub(super) fn check(
        &self,
        app2: &[u8],
        width: usize,
        height: usize,
        channels: usize,
    ) -> Result<()> {
        if let Some(order) = self.components {
            // Only JFIF Y, Cb, Cr has a supported explicit declaration.
            // A gray frame remains eligible when the tag is absent.
            ensure(channels == 3 && order == [1, 2, 3, 0])?;
        }
        if let Some(icc) = self.profile {
            // Reject an alternate or unapproved profile source. The APP2
            // copy must still pass the normal independent admission path.
            ensure(!app2.is_empty() && app2 == icc)?;
        }
        match self.color {
            Some(1) => ensure(app2.is_empty())?,
            Some(0xffff) => ensure(!app2.is_empty())?,
            Some(_) => return Err(BAD),
            None => (),
        }
        ensure(self.width.is_none_or(|v| v == width) && self.height.is_none_or(|v| v == height))
    }
}

#[derive(Clone, Copy)]
enum Table {
    Primary,
    Exif,
    Thumbnail,
}

struct Tiff<'a> {
    t: &'a [u8],
    little: bool,
    // Every directory and non-inline value must occupy a disjoint range.
    used: Vec<(usize, usize)>,
    hints: Hints<'a>,
    oriented: bool,
    exif: Option<usize>,
    thumbnail: Option<usize>,
    length: Option<usize>,
    compressed: bool,
}

impl<'a> Tiff<'a> {
    // Called only on a verified header, directory or fixed-size field.
    fn short(&self, p: usize) -> u16 {
        let t = self.t;
        let a = [t[p], t[p + 1]];
        if self.little {
            u16::from_le_bytes(a)
        } else {
            u16::from_be_bytes(a)
        }
    }
    fn long(&self, p: usize) -> usize {
        let t = self.t;
        let a = [t[p], t[p + 1], t[p + 2], t[p + 3]];
        (if self.little {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        }) as usize
    }
    fn reserve(&mut self, start: usize, len: usize) -> Result<&'a [u8]> {
        let stop = start.checked_add(len).ok_or(BAD)?;
        ensure(
            start >= 8
                && start % 2 == 0
                && stop <= self.t.len()
                && self.used.iter().all(|&(a, b)| stop <= a || start >= b),
        )?;
        self.used.push((start, stop));
        Ok(&self.t[start..stop])
    }
    fn directory(&mut self, at: usize, which: Table) -> Result<usize> {
        use Table::*;
        ensure(at >= 8 && at <= self.t.len() - 2)?;
        let count = self.short(at) as usize;
        ensure((1..=32).contains(&count))?;
        self.reserve(at, 6 + 12 * count)?;
        let end = at + 2 + 12 * count;
        let mut last = 0;
        for p in (at + 2..end).step_by(12) {
            let tag = self.short(p);
            let kind = self.short(p + 2);
            let n = self.long(p + 4);
            ensure(tag > last && n > 0)?;
            last = tag;
            let unit = match kind {
                1 | 2 | 7 => 1,
                3 => 2,
                4 | 9 => 4,
                5 | 10 => 8,
                _ => return Err(BAD),
            };
            let size = n.checked_mul(unit).ok_or(BAD)?;
            let offset = self.long(p + 8);
            let value = if size <= 4 {
                // Unused bytes after a short ASCII field are opaque.
                if kind != 2 {
                    ensure(self.t[p + 8 + size..p + 12].iter().all(|v| *v == 0))?;
                }
                &self.t[p + 8..p + 8 + size]
            } else {
                self.reserve(offset, size)?
            };
            match (which, tag, kind, n) {
                (Primary, 0x00fe, 4, 1) => ensure(offset == 0)?,
                (Primary, 0x0112, 3, 1) => {
                    ensure(self.short(p + 8) == 1)?;
                    self.oriented = true;
                }
                (Primary, 0x8769, 4, 1) => self.exif = Some(offset),
                (Primary, 0x8773, 7, 132..) => self.hints.profile = Some(value),
                // Opaque descriptive fields and density data. No tag text
                // is decoded, emitted, used to choose a source, or stored.
                (
                    Primary | Thumbnail,
                    0x010d..=0x0110 | 0x011d | 0x0131 | 0x0132 | 0x013b | 0x013c | 0x8298,
                    2,
                    _,
                )
                | (Primary, 0x0118, 2, 6)
                | (Primary, 0x0119, 2, 12)
                | (Primary | Thumbnail, 0x011a | 0x011b, 5, 1)
                | (Primary | Thumbnail, 0x0128, 3, 1) => (),
                (Exif, 0x9101, 7, 4) => self.hints.components = Some(value),
                (Exif, 0x9000 | 0xa000, 7, 4) | (Exif, 0x9003 | 0x9004, 2, 20) => (),
                (Exif, 0xa001, 3, 1) => self.hints.color = Some(self.short(p + 8)),
                (Exif, 0xa002 | 0xa003, 3 | 4, 1) => {
                    let n = if kind == 3 {
                        self.short(p + 8) as usize
                    } else {
                        offset
                    };
                    if tag == 0xa002 {
                        self.hints.width = Some(n)
                    } else {
                        self.hints.height = Some(n)
                    }
                }
                // Dimensions and sample specification refer only to an
                // ignored thumbnail. Never size, allocate or decode from them.
                (Thumbnail, 0x0100 | 0x0101, 4, 1)
                | (Thumbnail, 0x0102, 3, 3)
                | (Thumbnail, 0x0106 | 0x0115, 3, 1) => (),
                (Thumbnail, 0x0103, 3, 1) => {
                    ensure(self.short(p + 8) == 6)?;
                    self.compressed = true;
                }
                (Thumbnail, 0x0201, 4, 1) => self.thumbnail = Some(offset),
                (Thumbnail, 0x0202, 4, 1) => self.length = Some(offset),
                _ => return Err(BAD),
            }
        }
        Ok(self.long(end))
    }
}

pub(super) fn parse(body: &[u8]) -> Result<Hints<'_>> {
    let t = body.strip_prefix(b"Exif\0\0").ok_or(BAD)?;
    ensure((26..=65527).contains(&t.len()))?;
    let little = match &t[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Err(BAD),
    };
    let mut file = Tiff {
        t,
        little,
        used: Vec::new(),
        hints: Hints::default(),
        oriented: false,
        exif: None,
        thumbnail: None,
        length: None,
        compressed: false,
    };
    ensure(file.short(2) == 42 && file.long(4) == 8)?;
    let next = file.directory(8, Table::Primary)?;
    ensure(file.oriented)?;
    if let Some(at) = file.exif {
        ensure(file.directory(at, Table::Exif)? == 0)?;
    }
    if next != 0 {
        ensure(file.directory(next, Table::Thumbnail)? == 0 && file.compressed)?;
        let thumb = file.reserve(file.thumbnail.ok_or(BAD)?, file.length.ok_or(BAD)?)?;
        ensure(thumb.starts_with(&[0xff, 0xd8, 0xff]) && thumb.ends_with(&[0xff, 0xd9]))?;
    }
    let mut cursor = 8;
    file.used.sort_unstable();
    for (start, stop) in file.used {
        // A single unused alignment byte after an odd-length field is
        // unconstrained. Reject any other unaccounted span.
        ensure(start == cursor + cursor % 2)?;
        cursor = stop;
    }
    ensure(t.len() == cursor)?;
    Ok(file.hints)
}
