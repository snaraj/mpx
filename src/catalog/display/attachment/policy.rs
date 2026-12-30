//! One display attachment. Only the trusted local host can provide an
//! authenticated transport and approved plan. No network or enrollment.
#![forbid(unsafe_code)]
use crate::codec::sha256;
use std::time::{Duration, Instant};
type Digest = [u8; 32];
pub(crate) fn digest(b: &[u8]) -> Digest {
    let h = sha256(b);
    std::array::from_fn(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).expect("fixed digest"))
}

pub struct Row<'a> {
    pub track: &'a str,
    pub version: &'a str,
    pub mask: u16,
    pub picture_only: bool,
    pub document: Digest,
    pub pixels: Digest,
}
pub struct Expected<'a> {
    pub publication: Digest,
    pub generation: Digest,
    pub library: Digest,
    pub policy: Digest,
    pub rows: &'a [Row<'a>],
}
pub struct Endpoints {
    pub host: Digest,
    pub device: Digest,
    pub epoch: Digest,
}
fn hex(x: &str, n: usize) -> bool {
    x.len() == n
        && x.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
impl Expected<'_> {
    fn serialize(&self) -> Option<Vec<u8>> {
        let count = self.rows.len();
        if !(1..=16).contains(&count) {
            return None;
        }
        let mut out = Vec::with_capacity(136 + 164 * count);
        out.extend_from_slice(b"MPXT\x01");
        out.extend([count as u8, 0, 0]);
        for bytes in [self.publication, self.generation, self.library, self.policy] {
            out.extend(bytes);
        }
        let mut combined = 0;
        for (i, r) in self.rows.iter().enumerate() {
            if !hex(r.track, 32)
                || !hex(r.version, 64)
                || self.rows[..i].iter().any(|o| o.track == r.track)
            {
                return None;
            }
            if r.picture_only && (r.mask != 0 || r.pixels == digest(&[])) {
                return None;
            }
            let m = r.mask;
            if m != 0
                && (r.pixels == digest(&[])
                    || m & (1 << i) == 0
                    || (m as u32) >> count != 0
                    || m & combined != 0
                    || self
                        .rows
                        .iter()
                        .enumerate()
                        .any(|(j, s)| s.picture_only && m & (1 << j) != 0))
            {
                return None;
            }
            combined |= m;
            out.extend([i as u8, if r.picture_only { 2 } else { 1 }]);
            out.extend(m.to_be_bytes());
            out.extend(r.track.as_bytes());
            out.extend(r.version.as_bytes());
            out.extend(r.document);
            out.extend(r.pixels);
        }
        Some(out)
    }
}
pub struct Offer<'a> {
    expected: Expected<'a>,
    challenge: &'a str,
    table: Vec<u8>,
    binding: Vec<u8>,
    expires: u64,
    last: u64,
    cutoff: Instant,
}
impl<'a> Offer<'a> {
    // Fresh challenge and deadline supplied by the exact Pending, not a peer.
    pub fn new(
        challenge: &'a str,
        expected: Expected<'a>,
        ep: Endpoints,
        issued: u64,
        expires: u64,
        cutoff: Instant,
    ) -> Option<Self> {
        let remaining = expires.checked_sub(issued)?;
        if !hex(challenge, 32)
            || !(1..=300).contains(&remaining)
            || ep.device == ep.host
            || Instant::now() >= cutoff
        {
            return None;
        }
        let table = expected.serialize()?;
        let mut binding = Vec::with_capacity(180);
        binding.extend(b"MPXB");
        binding.extend(challenge.as_bytes());
        binding.extend(issued.to_be_bytes());
        binding.extend(expires.to_be_bytes());
        for d in [ep.host, ep.device, digest(&table), ep.epoch] {
            binding.extend(d);
        }
        let cutoff = cutoff.min(Instant::now().checked_add(Duration::from_secs(remaining))?);
        Some(Self {
            expected,
            challenge,
            table,
            binding,
            expires,
            last: issued,
            cutoff,
        })
    }
    pub fn binding(&self) -> &[u8] {
        &self.binding
    }
    fn current(&mut self, now: u64) -> bool {
        let ok = self.last <= now && now < self.expires && Instant::now() < self.cutoff;
        self.last = now;
        ok
    }
    // A separate trusted platform adapter verifies both signatures under distinct
    // trusted keys, spends the exact challenge and enforces channel identity.
    pub fn spend(
        mut self,
        check: impl FnOnce(&[u8]) -> bool,
        now: impl Fn() -> u64,
    ) -> Option<Page<'a>> {
        if !self.current(now()) || !check(&self.binding) || !self.current(now()) {
            return None;
        }
        Some(Page {
            offer: self,
            index: 0,
            closed: false,
            opened: false,
        })
    }
}
pub struct Page<'a> {
    offer: Offer<'a>,
    index: usize,
    closed: bool,
    opened: bool,
}
impl Page<'_> {
    pub fn stop(&mut self) {
        self.closed = true
    }

    // Call from inside the host's generation latch. Staging is private and
    // bounded. The staged result must be discarded on any false return.
    fn active(&mut self, check: &mut impl FnMut() -> Option<u64>) -> bool {
        !self.closed && check().is_some_and(|now| self.offer.current(now))
    }
    pub fn table(
        &mut self,
        mut check: impl FnMut() -> Option<u64>,
        stage: impl FnOnce(&[u8]) -> bool,
    ) -> bool {
        if self.opened
            || !self.active(&mut check)
            || !stage(&self.offer.table)
            || !self.active(&mut check)
        {
            self.stop();
            return false;
        }
        self.opened = true;
        true
    }
    pub fn next(
        &mut self,
        mut check: impl FnMut() -> Option<u64>,
        f: &[u8],
        stage: impl FnOnce(&[u8]) -> bool,
    ) -> bool {
        if !self.opened
            || !self.active(&mut check)
            || !self.matches(f)
            || !self.active(&mut check)
            || !stage(f)
            || !self.active(&mut check)
        {
            self.stop();
            return false;
        }
        if f[5] == 2 {
            self.stop()
        } else {
            self.index += 1
        }
        true
    }
    fn matches(&self, f: &[u8]) -> bool {
        if !(48..=81968).contains(&f.len())
            || &f[..5] != b"MPXD\x01"
            || &f[16..48] != self.offer.challenge.as_bytes()
        {
            return false;
        }
        if f[5] == 2 {
            return f.len() == 48 && f[6..16] == [0; 10];
        }
        let rows = self.offer.expected.rows;
        let Some(row) = rows.get(self.index) else {
            return false;
        };
        let get = |i: usize| u16::from_be_bytes([f[i], f[i + 1]]);
        let n = get(10) as usize;
        let m = get(12) as usize;
        f[5] == 1
            && f[6] as usize == self.index
            && f[7] as usize == rows.len()
            && get(8) == row.mask
            && get(14) == 0
            && (1..=32768).contains(&n)
            && m <= 49152
            && m % 3 == 0
            && f.len() == 48 + n + m
            && digest(&f[48..48 + n]) == row.document
            && digest(&f[48 + n..]) == row.pixels
    }
}
