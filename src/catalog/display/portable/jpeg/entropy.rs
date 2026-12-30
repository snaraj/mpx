//! Huffman scans for eight-bit sequential or progressive JPEG.
use super::{byte, ensure, marker, take, Frame, Result, Tables, BAD, UNSEEN};

pub(super) struct Table {
    // Exclusive code bounds, with symbol index relative to the first code.
    first: [u32; 16],
    end: [u32; 16],
    offset: [usize; 16],
    symbols: Vec<u8>,
}
impl Table {
    pub(super) fn parse(s: &mut &[u8], ac: bool) -> Result<Self> {
        let mut t = Self {
            first: [0; 16],
            end: [0; 16],
            offset: [0; 16],
            symbols: Vec::new(),
        };
        let mut code = 0u32;
        let mut n = 0usize;
        for (i, &count) in take(s, 16)?.iter().enumerate() {
            t.first[i] = code;
            t.offset[i] = n;
            n += count as usize;
            code += u32::from(count);
            // JPEG never assigns an all-ones code, even at length 16.
            ensure(code < 1 << (i + 1))?;
            t.end[i] = code;
            code *= 2;
        }
        ensure((1..=256).contains(&n))?;
        let mut seen = [false; 256];
        let values = take(s, n)?;
        for &v in values {
            ensure(!seen[v as usize] && if ac { v & 15 <= 10 } else { v <= 11 })?;
            seen[v as usize] = true;
        }
        t.symbols = values.to_vec();
        Ok(t)
    }
    fn read(&self, bits: &mut Bits<'_, '_>) -> Result<u8> {
        let mut code = 0;
        for i in 0..16 {
            code = code * 2 + u32::from(bits.bit()?);
            if code >= self.first[i] && code < self.end[i] {
                return Ok(self.symbols[self.offset[i] + (code - self.first[i]) as usize]);
            }
        }
        Err(BAD)
    }
}

struct Bits<'a, 'b> {
    src: &'a mut &'b [u8],
    data: u8,
    left: u8,
}
impl Bits<'_, '_> {
    fn bit(&mut self) -> Result<u8> {
        if self.left == 0 {
            self.data = byte(self.src)?;
            if self.data == 0xff {
                ensure(byte(self.src)? == 0)?;
            }
            self.left = 8;
        }
        self.left -= 1;
        Ok(self.data >> self.left & 1)
    }
    fn raw(&mut self, n: u8) -> Result<i32> {
        let mut out = 0;
        for _ in 0..n {
            out = out * 2 + i32::from(self.bit()?);
        }
        Ok(out)
    }
    fn receive(&mut self, n: u8) -> Result<i32> {
        if n == 0 {
            return Ok(0);
        }
        let v = self.raw(n)?;
        Ok(if v < 1 << (n - 1) {
            v + 1 - (1 << n)
        } else {
            v
        })
    }
    fn align(&mut self) -> Result<()> {
        let mask = (1u8 << self.left) - 1;
        self.left = 0;
        ensure(self.data & mask == mask)
    }
}

struct Selector {
    plane: usize,
    dc: usize,
    ac: usize,
}
struct Band {
    start: usize,
    end: usize,
    high: u8,
    low: u8,
}
impl Band {
    fn parse(frame: &mut Frame, t: &Tables, mut body: &[u8]) -> Result<(Band, Vec<Selector>)> {
        let n = byte(&mut body)? as usize;
        ensure((1..=frame.planes.len()).contains(&n) && body.len() == 2 * n + 3)?;
        let components = take(&mut body, 2 * n)?;
        let band = Band {
            start: body[0] as usize,
            end: body[1] as usize,
            high: body[2] >> 4,
            low: body[2] & 15,
        };
        let Band {
            start,
            end,
            high,
            low,
        } = band;
        if frame.progressive {
            ensure(
                (start == 0 && end == 0 || n == 1 && start > 0 && start <= end && end <= 63)
                    && (high == 0 || high == low + 1)
                    && low <= 10,
            )?;
        } else {
            ensure((start, end, high, low) == (0, 63, 0, 0))?;
        }
        let mut selectors = Vec::with_capacity(n);
        for pair in components.chunks_exact(2) {
            let i = frame
                .planes
                .iter()
                .position(|p| p.id == pair[0])
                .ok_or(BAD)?;
            let p = &mut frame.planes[i];
            let dc = (pair[1] >> 4) as usize;
            let ac = (pair[1] & 15) as usize;
            let limit = if frame.progressive { 4 } else { 2 };
            ensure(dc < limit && ac < limit && t.quant[p.quant].is_some())?;
            if start == 0 && high == 0 {
                ensure(t.dc[dc].is_some())?;
            } else {
                ensure(dc == 0)?;
            }
            if end != 0 {
                ensure(t.ac[ac].is_some())?;
            } else {
                ensure(ac == 0)?;
            }
            if start != 0 {
                ensure(p.bits[0] != UNSEEN)?;
            }
            let previous = if high == 0 { UNSEEN } else { high };
            for b in &mut p.bits[start..=end] {
                ensure(*b == previous)?;
                *b = low;
            }
            selectors.push(Selector { plane: i, dc, ac });
        }
        Ok((band, selectors))
    }

    fn block(
        &self,
        bits: &mut Bits<'_, '_>,
        tables: &Tables,
        sel: &Selector,
        coeff: &mut [i16; 64],
        predictor: &mut i32,
        eob: &mut usize,
    ) -> Result<()> {
        if self.start == 0 {
            if self.high == 0 {
                let n = tables.dc[sel.dc].as_ref().ok_or(BAD)?.read(bits)?;
                *predictor += bits.receive(n)?;
                coeff[0] = bounded(*predictor << self.low)?;
            } else {
                coeff[0] |= i16::from(bits.bit()?) << self.low;
            }
        }
        if self.end == 0 {
            return Ok(());
        }
        let table = tables.ac[sel.ac].as_ref().ok_or(BAD)?;
        if self.high == 0 {
            self.initial(bits, table, coeff, eob)
        } else {
            self.refine(bits, table, coeff, eob)
        }
    }

    fn initial(
        &self,
        bits: &mut Bits<'_, '_>,
        table: &Table,
        c: &mut [i16; 64],
        eob: &mut usize,
    ) -> Result<()> {
        if *eob != 0 {
            *eob -= 1;
            return Ok(());
        }
        let mut k = self.start.max(1);
        while k <= self.end {
            let rs = table.read(bits)?;
            let (r, s) = (rs >> 4, rs & 15);
            if s != 0 {
                k += r as usize;
                ensure(k <= self.end)?;
                c[k] = bounded(bits.receive(s)? << self.low)?;
                k += 1;
            } else if r == 15 {
                k += 16;
                ensure(k <= self.end + 1)?;
            } else {
                ensure(self.start != 0 || r == 0)?;
                *eob = (1usize << r) + bits.raw(r)? as usize - 1;
                break;
            }
        }
        Ok(())
    }

    fn refine(
        &self,
        bits: &mut Bits<'_, '_>,
        table: &Table,
        c: &mut [i16; 64],
        eob: &mut usize,
    ) -> Result<()> {
        let step = 1i16 << self.low;
        let correction = |bits: &mut Bits<'_, '_>, v: &mut i16| -> Result<()> {
            if bits.bit()? != 0 {
                ensure(v.unsigned_abs() & step as u16 == 0)?;
                *v = bounded(i32::from(*v + step * v.signum()))?;
            }
            Ok(())
        };
        let mut k = self.start;
        while k <= self.end && *eob == 0 {
            let rs = table.read(bits)?;
            let (run, size) = (rs >> 4, rs & 15);
            let new = match size {
                0 if run < 15 => {
                    *eob = (1usize << run) + bits.raw(run)? as usize;
                    break;
                }
                0 => 0,
                1 => {
                    if bits.bit()? == 1 {
                        step
                    } else {
                        -step
                    }
                }
                _ => return Err(BAD),
            };
            // Nonzero coefficients consume correction bits. Only zeroes
            // count toward the run, including the last one of a ZRL.
            let mut zeros = run;
            loop {
                ensure(k <= self.end)?;
                let v = &mut c[k];
                k += 1;
                if *v != 0 {
                    correction(bits, v)?;
                } else if zeros == 0 {
                    *v = new;
                    break;
                } else {
                    zeros -= 1;
                }
            }
        }
        if *eob != 0 {
            for v in &mut c[k..=self.end] {
                if *v != 0 {
                    correction(bits, v)?;
                }
            }
            *eob -= 1;
        }
        Ok(())
    }
}

fn bounded(n: i32) -> Result<i16> {
    ensure((-1024..=1023).contains(&n))?;
    Ok(n as i16)
}

pub(super) fn scan(
    frame: &mut Frame,
    t: &Tables,
    body: &[u8],
    encoded: &mut &[u8],
    current: &mut impl FnMut() -> bool,
) -> Result<()> {
    let (band, selectors) = Band::parse(frame, t, body)?;
    let interleaved = selectors.len() > 1;
    let (columns, rows) = if interleaved {
        (frame.columns, frame.rows)
    } else {
        let p = &frame.planes[selectors[0].plane];
        (p.width.div_ceil(8), p.height.div_ceil(8))
    };
    let mut pred = [0; 3];
    let mut eob = 0;
    let mut bits = Bits {
        src: encoded,
        data: 0,
        left: 0,
    };
    let mut rst = 0;
    for i in 0..columns * rows {
        if i % 32 == 0 {
            ensure(current())?;
        }
        if t.restart != 0 && i != 0 && i % t.restart == 0 {
            ensure(eob == 0)?;
            bits.align()?;
            ensure(marker(bits.src)? == 0xd0 + rst)?;
            rst = (rst + 1) % 8;
            pred.fill(0);
        }
        for sel in &selectors {
            let p = &mut frame.planes[sel.plane];
            let step = if interleaved { p.factor } else { 1 };
            for y in 0..step {
                let row = (i / columns * step + y) * p.stride;
                for x in 0..step {
                    let index = row + i % columns * step + x;
                    band.block(
                        &mut bits,
                        t,
                        sel,
                        &mut p.blocks[index],
                        &mut pred[sel.plane],
                        &mut eob,
                    )?;
                }
            }
        }
    }
    ensure(eob == 0)?;
    bits.align()
}
