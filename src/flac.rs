//! Native FLAC (RFC 9639) to signed, interleaved integer PCM.
//!
//! Use [`Decoder::new`] to inspect one buffered stream before handing it to
//! [`decode_frames`], or [`decode`] to decode and flush in one call.
//! Errors are `"invalid"` for malformed or truncated data, `"range"` for
//! resource limits and `"unavailable"` for other I/O or sample allocation failures.
#![forbid(unsafe_code)]
use std::io::{self, BufRead, BufReader, Read, Write};

/// Version of the Rust source interface and PCM contract.
#[allow(dead_code, reason = "The server embeds this library as a private module")]
pub const API_VERSION: u32 = 1;

type Result<T> = std::result::Result<T, &'static str>;

const INVALID: &str = "invalid";
const IO: &str = "unavailable";
const MAX_METADATA: usize = 64 << 20;
const MAX_BLOCKS: usize = 4096; // metadata blocks
const MAX_FRAME: usize = 16 << 20; // encoded bytes, including checksums
const MAX_INPUT: u64 = 64 << 30;
const MAX_SAMPLES: u64 = (1 << 36) - 1;

fn require(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(INVALID)
    }
}

fn read_error(error: io::Error) -> &'static str {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        INVALID
    } else {
        IO
    }
}

#[inline]
fn peek(input: &mut impl BufRead) -> Result<Option<u8>> {
    loop {
        match input.fill_buf() {
            Ok(data) => return Ok(data.first().copied()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(read_error(error)),
        }
    }
}

struct Info {
    min_block: usize,
    max_block: usize,
    min_frame: usize,
    max_frame: usize,
    rate: u32,
    channels: usize,
    depth: u32,
    total: u64,
}

fn be24(bytes: &[u8]) -> usize {
    usize::from(bytes[0]) << 16 | usize::from(bytes[1]) << 8 | usize::from(bytes[2])
}

fn metadata(input: &mut impl Read) -> Result<(Info, u64)> {
    let mut head = [0u8; 42];
    input.read_exact(&mut head).map_err(read_error)?;
    require(&head[..4] == b"fLaC" && head[4] & 127 == 0 && be24(&head[5..8]) == 34)?;
    let packed = u64::from_be_bytes(head[18..26].try_into().map_err(|_| INVALID)?);
    let info = Info {
        min_block: u16::from_be_bytes([head[8], head[9]]) as usize,
        max_block: u16::from_be_bytes([head[10], head[11]]) as usize,
        min_frame: be24(&head[12..15]),
        max_frame: be24(&head[15..18]),
        rate: (packed >> 44) as u32,
        channels: ((packed >> 41) & 7) as usize + 1,
        depth: ((packed >> 36) & 31) as u32 + 1,
        total: packed & MAX_SAMPLES,
    };
    require(
        info.min_block >= 16
            && info.min_block <= info.max_block
            && (info.max_frame == 0 || info.min_frame <= info.max_frame)
            && info.rate != 0
            && info.depth >= 4,
    )?;

    // Skip pictures, tags and other metadata without retaining their contents.
    let mut bytes = head.len();
    let mut last = head[4] & 128 != 0;
    let mut scratch = [0; 8192];
    let mut blocks = 1;
    while !last {
        if blocks >= MAX_BLOCKS {
            return Err("range");
        }
        blocks += 1;
        let mut block = [0; 4];
        input.read_exact(&mut block).map_err(read_error)?;
        require(!matches!(block[0] & 127, 0 | 127))?;
        last = block[0] & 128 != 0;
        let mut size = be24(&block[1..]);
        bytes += 4 + size;
        if bytes > MAX_METADATA {
            return Err("range");
        }
        while size != 0 {
            let n = size.min(scratch.len());
            input.read_exact(&mut scratch[..n]).map_err(read_error)?;
            size -= n;
        }
    }
    Ok((info, bytes as u64))
}

fn crc8(mut crc: u8, byte: u8) -> u8 {
    crc ^= byte;
    for _ in 0..8 {
        crc = (crc << 1) ^ if crc & 0x80 != 0 { 0x07 } else { 0 };
    }
    crc
}

const CRC16: [u16; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut j = 0;
        while j < 8 {
            crc = (crc << 1) ^ if crc & 0x8000 != 0 { 0x8005 } else { 0 };
            j += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

const fn crc16(crc: u16, byte: u8) -> u16 {
    (crc << 8) ^ CRC16[((crc >> 8) as u8 ^ byte) as usize]
}

// Each extra table advances a byte's CRC by one more zero byte. Combining
// four independent contributions shortens the serial CRC dependency.
const fn advance_crc16(mut table: [u16; 256]) -> [u16; 256] {
    let mut i = 0;
    while i < 256 {
        table[i] = crc16(table[i], 0);
        i += 1;
    }
    table
}

fn crc16_bytes(mut crc: u16, bytes: &[u8]) -> u16 {
    const PLUS_1: [u16; 256] = advance_crc16(CRC16);
    const PLUS_2: [u16; 256] = advance_crc16(PLUS_1);
    const PLUS_3: [u16; 256] = advance_crc16(PLUS_2);

    let mut words = bytes.chunks_exact(4);
    for word in words.by_ref() {
        let [hi, lo] = crc.to_be_bytes();
        crc = PLUS_3[(hi ^ word[0]) as usize]
            ^ PLUS_2[(lo ^ word[1]) as usize]
            ^ PLUS_1[word[2] as usize]
            ^ CRC16[word[3] as usize];
    }
    words.remainder().iter().copied().fold(crc, crc16)
}

// The first `pending` bytes of the reader's buffer have entered the bit
// reservoir but have not yet been consumed or included in len and crc.
struct Frame<'a, R> {
    input: &'a mut BufReader<R>,
    limit: usize,
    len: usize,
    header_crc: u8,
    crc: u16,
    pending: usize,
    cache: u64,
    left: u32,
}

struct Header {
    variable: bool,
    number: u64,
    block: usize,
    assignment: u8,
}

impl<'a, R: Read> Frame<'a, R> {
    fn new(input: &'a mut BufReader<R>, limit: usize) -> Self {
        Self {
            input,
            limit,
            len: 0,
            header_crc: 0,
            crc: 0,
            pending: 0,
            cache: 0,
            left: 0,
        }
    }

    // Look only at already buffered input. With fewer than 32 live bits,
    // appending a word leaves at most 63 and never discards unread bits.
    #[inline]
    fn prefetch(&mut self) {
        if self.left >= 32 || self.pending + 4 > self.limit - self.len {
            return;
        }
        if let Some(&word) = self.input.buffer()[self.pending..].first_chunk::<4>() {
            self.cache = (self.cache << 32) | u64::from(u32::from_be_bytes(word));
            self.left += 32;
            self.pending += 4;
        }
    }

    fn consume_pending(&mut self) {
        self.crc = crc16_bytes(self.crc, &self.input.buffer()[..self.pending]);
        self.input.consume(self.pending);
        self.len += self.pending;
        self.pending = 0;
    }

    #[inline]
    fn byte(&mut self) -> Result<u8> {
        // A field crossing the reservoir boundary needs all pending bytes.
        if self.pending != 0 {
            self.consume_pending();
        }
        if self.len >= self.limit {
            return Err("range");
        }
        let byte = peek(self.input)?.ok_or(INVALID)?;
        self.input.consume(1);
        self.len += 1;
        self.crc = crc16(self.crc, byte);
        Ok(byte)
    }

    fn head(&mut self) -> Result<u8> {
        let byte = self.byte()?;
        self.header_crc = crc8(self.header_crc, byte);
        Ok(byte)
    }

    fn head16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes([self.head()?, self.head()?]))
    }

    // FLAC's extended UTF-8-like integers use up to six bytes for a frame
    // number or seven for a sample number. Overlong representations fail.
    fn number(&mut self, variable: bool) -> Result<u64> {
        let first = self.head()?;
        let n = first.leading_ones();
        if n == 0 {
            return Ok(first.into());
        }
        require((2..=6).contains(&n) || (variable && n == 7))?;
        let mut value = u64::from(first & (0x7f >> n));
        for _ in 1..n {
            let next = self.head()?;
            require(next & 0xc0 == 0x80)?;
            value = (value << 6) | u64::from(next & 63);
        }
        let min_bits = [0, 0, 7, 11, 16, 21, 26, 31][n as usize];
        require(value >= 1u64 << min_bits)?;
        Ok(value)
    }

    fn header(&mut self, info: &Info) -> Result<Header> {
        let sync = self.head16()?;
        require(sync & 0xfffe == 0xfff8)?;
        let variable = sync & 1 != 0;
        let sizes = self.head()?;
        let format = self.head()?;
        let assignment = format >> 4;
        let channels = match assignment {
            0..=7 => usize::from(assignment) + 1,
            8..=10 => 2,
            _ => return Err(INVALID),
        };
        let depth = [info.depth, 8, 12, 0, 16, 20, 24, 32][((format >> 1) & 7) as usize];
        require(format & 1 == 0 && channels == info.channels && depth == info.depth)?;
        let number = self.number(variable)?;
        let block = match sizes >> 4 {
            0 => return Err(INVALID),
            1 => 192,
            code @ 2..=5 => 576 << (code - 2),
            6 => usize::from(self.head()?) + 1,
            7 => usize::from(self.head16()?) + 1,
            code => 256 << (code - 8),
        };
        let rate = match sizes & 15 {
            0 => info.rate,
            code @ 1..=11 => [
                88200, 176400, 192000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000,
            ][code as usize - 1],
            12 => u32::from(self.head()?) * 1000,
            13 => u32::from(self.head16()?),
            14 => u32::from(self.head16()?) * 10,
            _ => return Err(INVALID),
        };
        require(block <= info.max_block && rate == info.rate && self.byte()? == self.header_crc)?;
        Ok(Header {
            variable,
            number,
            block,
            assignment,
        })
    }

    #[inline]
    fn bits(&mut self, width: u32) -> Result<u64> {
        // All fields are at most 33 bits, including a full-width side channel.
        while self.left < width {
            self.cache = (self.cache << 8) | u64::from(self.byte()?);
            self.left += 8;
        }
        self.left -= width;
        Ok((self.cache >> self.left) & ((1u64 << width) - 1))
    }

    #[inline]
    fn signed(&mut self, width: u32) -> Result<i64> {
        // An escaped partition may have zero-width residuals.
        if width == 0 {
            return Ok(0);
        }
        let shift = 64 - width;
        Ok(((self.bits(width)? << shift) as i64) >> shift)
    }

    #[inline]
    fn unary(&mut self, limit: u32) -> Result<u32> {
        let mut count = 0;
        loop {
            if self.left == 0 {
                self.cache = u64::from(self.byte()?);
                self.left = 8;
            }
            let zeros = (self.cache << (64 - self.left))
                .leading_zeros()
                .min(self.left);
            count += zeros;
            require(count <= limit)?;
            self.left -= zeros;
            if self.left > 0 {
                self.left -= 1;
                return Ok(count);
            }
        }
    }

    // Read a whole Rice code when the unary stop bit and k remainder
    // bits are both present. Long runs and short reads use the byte path.
    #[inline]
    fn rice(&mut self, k: u32) -> Result<u32> {
        self.prefetch();
        if self.left > k {
            let q = (self.cache << (64 - self.left)).leading_zeros();
            if q + k < self.left {
                require(q <= u32::MAX >> k)?;
                self.left -= q + 1 + k;
                return Ok((q << k) | ((self.cache >> self.left) as u32 & ((1u32 << k) - 1)));
            }
        }
        let q = self.unary(u32::MAX >> k)?;
        Ok((q << k) | self.bits(k)? as u32)
    }

    fn residuals(
        &mut self,
        samples: &mut [i64],
        coeff: &[i64],
        shift: u32,
        width: u32,
    ) -> Result<()> {
        let param_bits = match self.bits(2)? {
            0 => 4,
            1 => 5,
            _ => return Err(INVALID),
        };
        let partitions = 1usize << self.bits(4)?;
        let span = samples.len() / partitions;
        require(span > coeff.len() && samples.len() % partitions == 0)?;
        let escape = (1 << param_bits) - 1;
        let mut pos = coeff.len();
        for part in 1..=partitions {
            let k = self.bits(param_bits)? as u32;
            let raw = if k == escape {
                Some(self.bits(5)? as u32)
            } else {
                None
            };
            // Only the first partition omits predictor warm-up samples.
            while pos < part * span {
                let residual = if let Some(n) = raw {
                    self.signed(n)?
                } else {
                    let folded = self.rice(k)?;
                    require(folded != u32::MAX)?;
                    i64::from(folded >> 1) ^ -i64::from(folded & 1)
                };
                // At most 32 products of a signed 33-bit sample and a signed
                // 15-bit coefficient fit in i64, including the residual.
                // Check the history once. Short predictors cover all fixed
                // orders, while longer LPC orders use the same exact dot product.
                let history = &samples[pos - coeff.len()..pos];
                let sum = match coeff {
                    [] => 0,
                    [a] => a * history[0],
                    [a, b] => a * history[1] + b * history[0],
                    [a, b, c] => a * history[2] + b * history[1] + c * history[0],
                    [a, b, c, d] => {
                        a * history[3] + b * history[2] + c * history[1] + d * history[0]
                    }
                    _ => coeff
                        .iter()
                        .zip(history.iter().rev())
                        .map(|(c, s)| c * s)
                        .sum(),
                };
                let sample = (sum >> shift) + residual;
                require(fits(sample, width))?;
                samples[pos] = sample;
                pos += 1;
            }
        }
        Ok(())
    }

    fn subframe(&mut self, samples: &mut [i64], depth: u32) -> Result<()> {
        require(self.bits(1)? == 0)?;
        let kind = self.bits(6)?;
        let wasted = if self.bits(1)? != 0 {
            self.unary(depth - 2)? + 1
        } else {
            0
        };
        let width = depth - wasted;
        match kind {
            0 => samples.fill(self.signed(width)?),
            1 => {
                for sample in samples.iter_mut() {
                    self.prefetch();
                    *sample = self.signed(width)?;
                }
            }
            8..=12 | 32..=63 => {
                let lpc = kind >= 32;
                let order = if lpc { kind - 31 } else { kind - 8 } as usize;
                require(order < samples.len())?;
                for sample in &mut samples[..order] {
                    *sample = self.signed(width)?;
                }
                let mut coeff = [0i64; 32];
                let shift = if lpc {
                    let precision = self.bits(4)? as u32 + 1;
                    require(precision <= 15)?;
                    let shift = self.signed(5)?;
                    require(shift >= 0)?;
                    for c in &mut coeff[..order] {
                        *c = self.signed(precision)?;
                    }
                    shift as u32
                } else {
                    let fixed: &[i64] = match order {
                        0 => &[],
                        1 => &[1],
                        2 => &[2, -1],
                        3 => &[3, -3, 1],
                        _ => &[4, -6, 4, -1],
                    };
                    coeff[..order].copy_from_slice(fixed);
                    0
                };
                self.residuals(samples, &coeff[..order], shift, width)?;
            }
            _ => return Err(INVALID),
        }
        if wasted > 0 {
            for sample in samples {
                *sample <<= wasted;
            }
        }
        Ok(())
    }

    fn finish(&mut self, info: &Info) -> Result<()> {
        // Whole unread bytes belong to the footer or a later frame. Leave
        // them in the reader. Only final padding contributes to this CRC.
        let unread = self.left / 8;
        self.pending -= unread as usize;
        self.cache >>= 8 * unread;
        self.left %= 8;
        self.consume_pending();
        require(self.bits(self.left)? == 0)?;
        let expected = self.crc;
        let actual = u16::from_be_bytes([self.byte()?, self.byte()?]);
        require(
            actual == expected
                && self.len >= info.min_frame
                && (info.max_frame == 0 || self.len <= info.max_frame),
        )
    }
}

fn fits(sample: i64, width: u32) -> bool {
    let bound = 1i64 << (width - 1);
    (-bound..bound).contains(&sample)
}

fn stereo(samples: &mut [i64], block: usize, assignment: u8, depth: u32) -> Result<()> {
    let (left, right) = samples.split_at_mut(block);
    for (a, b) in left.iter_mut().zip(right) {
        let (l, r) = match assignment {
            8 => (*a, *a - *b),
            9 => (*a + *b, *b),
            10 => {
                let twice_mid = (*a << 1) | (*b & 1);
                ((twice_mid + *b) >> 1, (twice_mid - *b) >> 1)
            }
            _ => return Err(INVALID),
        };
        require(fits(l, depth) && fits(r, depth))?;
        *a = l;
        *b = r;
    }
    Ok(())
}

#[inline]
fn interleave_stereo<const N: usize>(samples: &[i64], block: usize, offset: usize, out: &mut [u8]) {
    let (left, right) = samples.split_at(block);
    let end = offset + out.len() / (2 * N);
    for ((l, r), dst) in left[offset..end]
        .iter()
        .zip(&right[offset..end])
        .zip(out.chunks_exact_mut(2 * N))
    {
        dst[..N].copy_from_slice(&l.to_le_bytes()[..N]);
        dst[N..].copy_from_slice(&r.to_le_bytes()[..N]);
    }
}

/// Keep the checked metadata and buffered frame bytes on the same open input.
/// A caller can decide whether the format fits its sink before decoding.
pub struct Decoder<R> {
    input: BufReader<io::Take<R>>,
    info: Info,
    used: u64,
}

impl<R: Read> Decoder<R> {
    /// Parse metadata and require a byte after it. No PCM is emitted.
    /// Frame validation follows during decoding. Keep this decoder for its read-ahead.
    pub fn new(input: R) -> Result<Self> {
        // Allow one lookahead byte to distinguish an exact-limit EOF from excess input.
        let mut input = BufReader::with_capacity(32 << 10, input.take(MAX_INPUT + 1));
        let (info, used) = metadata(&mut input)?;
        require(peek(&mut input)?.is_some())?;
        Ok(Self { input, info, used })
    }

    /// (Sample rate in Hz, valid bits per sample, channel count) from STREAMINFO.
    pub fn format(&self) -> (u32, u32, u32) {
        (self.info.rate, self.info.depth, self.info.channels as u32)
    }

    /// Declared sample frames per channel, or `None` for an unknown length.
    /// The declaration is checked against the actual count during decoding.
    pub fn total_frames(&self) -> Option<u64> {
        (self.info.total != 0).then_some(self.info.total)
    }
}

/// Decode a native FLAC stream, returning the number of sample frames per
/// channel. PCM is signed little-endian in ceil(bits/8) bytes, right-aligned
/// and sign-extended for non-byte depths. No resampling, clipping or dithering.
///
/// Only frames with valid header and frame CRCs reach the writer. On error
/// previous frames may already have been written. The STREAMINFO MD5 is skipped.
/// Calls `flush` once after successful decoding. A flush error fails the call.
pub fn decode(input: impl Read, mut output: impl Write) -> Result<u64> {
    let decoded = decode_frames(Decoder::new(input)?, &mut output)?;
    output.flush().map_err(|_| IO)?;
    Ok(decoded)
}

/// Write the same PCM as [`decode`] through EOF and return the actual sample
/// frames per channel. Never flush. Short writes and interrupted reads or writes
/// are retried. To cancel, return a terminal I/O error such as `BrokenPipe`.
/// A writer error may leave a partial sample. The decoder cannot be resumed.
pub fn decode_frames(decoder: Decoder<impl Read>, output: &mut dyn Write) -> Result<u64> {
    let total = decoder.total_frames();
    let Decoder {
        mut input,
        info,
        mut used,
    } = decoder;
    // STREAMINFO limits this allocation to 8 * 65535 signed samples. Reuse it
    // across frames and interleave into a fixed output buffer.
    let capacity = info.max_block * info.channels;
    let mut planes = Vec::<i64>::new();
    planes.try_reserve_exact(capacity).map_err(|_| IO)?;
    planes.resize(capacity, 0);
    let bytes = info.depth.div_ceil(8) as usize;
    let stride = bytes * info.channels;
    let mut pcm = [0u8; 16384];
    let mut frames = 0;
    let mut decoded = 0;
    let mut strategy = None;
    let mut short = false;
    while peek(&mut input)?.is_some() {
        require(!short && total.is_none_or(|n| decoded < n))?;
        let mut limit = (MAX_INPUT - used).min(MAX_FRAME as u64) as usize;
        if info.max_frame != 0 {
            limit = limit.min(info.max_frame);
        }
        let mut frame = Frame::new(&mut input, limit);
        let header = frame.header(&info)?;
        let (variable, first_block) = *strategy.get_or_insert((header.variable, header.block));
        require(
            variable == header.variable && header.number == if variable { decoded } else { frames },
        )?;
        let block = header.block;
        let next = decoded + block as u64;
        // Fixed blocking uses the first frame's size. Only the final frame
        // may be shorter, including a final block below STREAMINFO's minimum.
        require(variable || block <= first_block)?;
        short = block < info.min_block || (!variable && block < first_block);
        require(next <= MAX_SAMPLES && total.is_none_or(|n| next <= n && (!short || next == n)))?;

        let samples = &mut planes[..block * info.channels];
        for (channel, plane) in samples.chunks_exact_mut(block).enumerate() {
            let side = matches!((header.assignment, channel), (8 | 10, 1) | (9, 0));
            frame.subframe(plane, info.depth + u32::from(side))?;
        }
        frame.finish(&info)?;
        used += frame.len as u64;
        if header.assignment >= 8 {
            stereo(samples, block, header.assignment, info.depth)?;
        }

        let mut offset = 0;
        while offset < block {
            let n = (block - offset).min(pcm.len() / stride);
            let out = &mut pcm[..n * stride];
            // Interleave the common stereo layouts with fixed-width stores.
            // Decoded samples have already passed the signed depth checks.
            match (info.channels, bytes) {
                (2, 2) => interleave_stereo::<2>(samples, block, offset, out),
                (2, 3) => interleave_stereo::<3>(samples, block, offset, out),
                _ => {
                    for (i, dest) in out.chunks_exact_mut(stride).enumerate() {
                        for (channel, slot) in dest.chunks_exact_mut(bytes).enumerate() {
                            let sample = samples[channel * block + offset + i];
                            slot.copy_from_slice(&sample.to_le_bytes()[..bytes]);
                        }
                    }
                }
            }
            output.write_all(out).map_err(|_| IO)?;
            offset += n;
        }
        decoded = next;
        frames += 1;
    }
    require(decoded != 0 && total.is_none_or(|n| decoded == n))?;
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Six integer boundary/test patterns, packed manually with independent CRCs.
    const VERBATIM: &[u8] = &[
        0xff, 0xf8, 0x69, 0x0c, 0, 5, 0xad, 2, 0x80, 0, 0, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 1,
        0x12, 0x34, 0x56, 0x7f, 0xff, 0xff, 0x58, 0xdb,
    ];

    fn stream(depth: u8, channels: u8, total: u64, frames: &[u8]) -> Vec<u8> {
        let mut data = vec![0; 42];
        data[..8].copy_from_slice(b"fLaC\x80\0\0\x22");
        data[9] = 16;
        data[11] = 16;
        let packed = (44100u64 << 44)
            | (u64::from(channels - 1) << 41)
            | (u64::from(depth - 1) << 36)
            | total;
        data[18..26].copy_from_slice(&packed.to_be_bytes());
        data.extend_from_slice(frames);
        data
    }

    #[derive(Default)]
    struct Bits(Vec<u8>, usize);

    impl Bits {
        fn put(&mut self, width: usize, n: i64) {
            for bit in (0..width).rev() {
                if self.1 % 8 == 0 {
                    self.0.push(0);
                }
                self.0[self.1 / 8] |= (((n >> bit) & 1) as u8) << (7 - self.1 % 8);
                self.1 += 1;
            }
        }
    }

    fn packet(head: &[u8], body: &[u8]) -> Vec<u8> {
        let mut bytes = head.to_vec();
        bytes.push(head.iter().copied().fold(0, crc8));
        bytes.extend_from_slice(body);
        let check = bytes.iter().copied().fold(0, crc16);
        bytes.extend_from_slice(&check.to_be_bytes());
        bytes
    }

    fn frame(block: u8, assignment: u8, bits: &Bits) -> Vec<u8> {
        packet(&[255, 248, 0x60, assignment << 4, 0, block - 1], &bits.0)
    }

    fn expect(data: &[u8], depth: usize, channels: usize, samples: &[i64]) {
        let mut pcm = Vec::new();
        let count = decode(data, &mut pcm).unwrap();
        assert_eq!(count as usize, samples.len() / channels);
        let expected: Vec<_> = samples
            .iter()
            .flat_map(|v| v.to_le_bytes().into_iter().take(depth.div_ceil(8)))
            .collect();
        assert_eq!(pcm, expected);
    }

    fn reject(data: &[u8]) {
        let mut pcm = Vec::new();
        assert!(decode(data, &mut pcm).is_err());
        assert!(pcm.is_empty());
    }

    #[test]
    fn stereo_packing_keeps_sign_channels_and_partial_buffer_offsets() {
        for (depth, bytes) in [(16, 2), (20, 3), (24, 3)] {
            let limit = 1i64 << (depth - 1);
            let block = 8_193;
            let values = [-limit, -1, 0, 1, limit - 1];
            let planes: Vec<_> = (0..block * 2).map(|n| values[n % values.len()]).collect();
            let mut got = Vec::new();
            let mut expected = Vec::new();
            for i in 0..block {
                for value in [planes[i], planes[block + i]] {
                    expected.extend_from_slice(&value.to_le_bytes()[..bytes]);
                }
            }
            for offset in (0..block).step_by(1021) {
                let mut out = vec![0; (block - offset).min(1021) * bytes * 2];
                match bytes {
                    2 => interleave_stereo::<2>(&planes, block, offset, &mut out),
                    _ => interleave_stereo::<3>(&planes, block, offset, &mut out),
                }
                got.extend_from_slice(&out);
            }
            assert!(expected == got, "incorrect {depth}-bit stereo packing");
        }
    }

    #[test]
    fn independent_crc_and_24_bit_low_bytes() {
        let check = b"123456789";
        assert_eq!(check.iter().copied().fold(0, crc8), 0xf4);
        assert_eq!(check.iter().copied().fold(0, crc16), 0xfee8);
        let mut data = stream(24, 1, 6, VERBATIM);
        data[4] = 0;
        // Skip a metadata block crossing the buffered input boundary.
        data.splice(
            42..42,
            [0x81, 0, 0x80, 1]
                .into_iter()
                .chain(std::iter::repeat(0).take(32769)),
        );
        expect(&data, 24, 1, &[-8388608, -1, 0, 1, 0x123456, 8388607]);
    }

    #[test]
    fn constant_signed_depths_and_independent_channels() {
        for depth in 4..=32 {
            let mut bits = Bits::default();
            let values = [
                -(1i64 << (depth - 1)),
                (1i64 << (depth - 1)) - 1,
                -1,
                0,
                1,
                -3,
                4,
                2,
            ];
            for &v in &values {
                bits.put(8, 0);
                bits.put(depth, v);
            }
            let data = stream(depth as u8, 8, 2, &frame(2, 7, &bits));
            expect(&data, depth, 8, &values.repeat(2));
        }
    }

    #[test]
    fn stereo_full_width_side_and_odd_mid_rounding() {
        for depth in [16, 24, 32] {
            let lo = -(1i64 << (depth - 1));
            let hi = !lo;
            let left = [hi, lo, -9, 7];
            let right = [lo, hi, 4, -5];
            let side: [i64; 4] = std::array::from_fn(|i| left[i] - right[i]);
            let mid: [i64; 4] = std::array::from_fn(|i| (left[i] + right[i]) >> 1);
            for assignment in 8..=10 {
                let mut bits = Bits::default();
                let planes = match assignment {
                    8 => [(left, depth), (side, depth + 1)],
                    9 => [(side, depth + 1), (right, depth)],
                    _ => [(mid, depth), (side, depth + 1)],
                };
                for (plane, width) in planes {
                    bits.put(8, 2);
                    for value in plane {
                        bits.put(width, value);
                    }
                }
                let data = stream(depth as u8, 2, 4, &frame(4, assignment, &bits));
                expect(&data, depth, 2, &[hi, lo, lo, hi, -9, 4, 7, -5]);
            }
        }
    }

    #[test]
    fn word_crc_matches_byte_updates_including_tails() {
        let bytes: Vec<u8> = (0..=255).map(|i| (i * 149 + 37) as u8).collect();
        for seed in [0, 0xffff, 0x2468] {
            let mut expected = seed;
            for (i, &byte) in bytes.iter().enumerate() {
                assert_eq!(crc16_bytes(seed, &bytes[..i]), expected);
                expected = crc16(expected, byte);
            }
            assert_eq!(crc16_bytes(seed, &bytes), expected);
        }
    }

    #[test]
    fn rice_lookahead_preserves_padding_crc_and_next_frame() {
        for k in 0..=30 {
            let mut b = Bits::default();
            b.put(8, 8 << 1); // FIXED order 0
            b.put(6, 1 << 4); // Rice2, one partition
            b.put(5, k as i64);
            let mut expected = Vec::new();
            for i in 0..16 {
                // Include a unary run spanning multiple reservoir loads.
                let q = if k == 0 && i == 7 { 80 } else { i % 3 };
                let r = (i * 1234567) & ((1i64 << k) - 1);
                for _ in 0..q {
                    b.put(1, 0);
                }
                b.put(1, 1);
                b.put(k, r);
                let folded = (q << k) | r;
                expected.push((folded >> 1) ^ -(folded & 1));
            }
            let first = frame(16, 0, &b);
            let mut frames = first.clone();
            frames.extend(packet(&[255, 248, 0x60, 0, 1, 15], &b.0));
            let mut data = stream(32, 1, 32, &frames);
            expect(&data, 32, 1, &expected.repeat(2));

            // Alternate between whole-word reads and the byte fallback.
            for capacity in [1, 3, 4, 5, 7, 13, 32] {
                let mut reader = BufReader::with_capacity(capacity, data.as_slice());
                let (info, _) = metadata(&mut reader).unwrap();
                let mut f = Frame::new(&mut reader, first.len());
                f.header(&info).unwrap();
                let mut samples = [0; 16];
                f.subframe(&mut samples, 32).unwrap();
                f.finish(&info).unwrap();
                assert_eq!(samples.as_slice(), expected);
                assert_eq!(f.len, first.len());
                assert_eq!(peek(&mut reader), Ok(Some(255)));
            }
            data[42 + first.len() - 1] ^= 1;
            reject(&data);
        }
    }

    #[test]
    fn prefetched_rice_checks_quotient_padding_and_frame_budget() {
        let mut b = Bits::default();
        b.put(8, 8 << 1);
        b.put(6, 1 << 4);
        b.put(5, 30);
        b.put(5, 1); // quotient 4 cannot fit above a 30-bit remainder
        b.put(30, 0);
        reject(&stream(32, 1, 1, &frame(1, 0, &b)));

        let mut b = Bits::default();
        b.put(8, 8 << 1);
        b.put(10, 0);
        b.put(16, 0xffff); // 16 zero residuals
        let good = frame(16, 0, &b);
        let mut data = stream(24, 1, 16, &good);
        data[17] = (good.len() - 1) as u8;
        let mut pcm = Vec::new();
        assert_eq!(decode(&data[..], &mut pcm), Err("range"));
        assert!(pcm.is_empty());
        b.put(1, 1); // invalid padding, with a valid frame checksum
        reject(&stream(24, 1, 16, &frame(16, 0, &b)));
    }

    #[test]
    fn partitioned_rice_first_partition_warmup_and_signed_escape() {
        let mut b = Bits::default();
        b.put(8, 9 << 1); // FIXED order 1
        b.put(16, 7);
        b.put(2, 0);
        b.put(4, 1); // two partitions of four
        b.put(4, 1);
        b.put(10, 0b11_0010_0011); // -1, 2, -3
        b.put(4, 15);
        b.put(5, 5);
        for v in [-3, 0, 7, -8] {
            b.put(5, v);
        }
        expect(
            &stream(16, 1, 8, &frame(8, 0, &b)),
            16,
            1,
            &[7, 6, 8, 5, 2, 2, 9, 1],
        );
    }

    #[test]
    fn fixed_four_and_long_unary_run() {
        let mut b = Bits::default();
        b.put(8, 12 << 1);
        for v in [3, -2, 1, 5] {
            b.put(16, v);
        }
        b.put(10, 0); // method 0, one partition, Rice parameter 0
        b.put(2, 1); // -1
        b.put(27, 1); // 13
        expect(
            &stream(16, 1, 6, &frame(6, 0, &b)),
            16,
            1,
            &[3, -2, 1, 5, 2, -3],
        );
    }

    #[test]
    fn lpc_signed_shift_rounding_wasted_bits_rice2_and_zero_escape() {
        let mut b = Bits::default();
        b.put(8, (33 << 1) | 1); // LPC order 2, wasted bits
        b.put(3, 1);
        b.put(21, 5);
        b.put(21, -3);
        b.put(4, 2); // three-bit signed coefficients
        b.put(5, 2); // arithmetic right shift
        b.put(3, 3);
        b.put(3, -2);
        b.put(2, 1); // Rice2
        b.put(4, 1);
        b.put(5, 16);
        b.put(17, 0x10001); // -1
        b.put(17, 0x10004); // 2
        b.put(5, 31);
        b.put(5, 0);
        expect(
            &stream(24, 1, 8, &frame(8, 0, &b)),
            24,
            1,
            &[40, -24, -48, -8, 16, 16, 0, -8],
        );
    }

    #[test]
    fn fixed_and_variable_numbering_short_final_block_unknown_total() {
        for variable in [false, true] {
            let sync = if variable { 249 } else { 248 };
            let number = if variable { 16 } else { 1 };
            let mut frames = packet(&[255, sync, 0x6d, 8, 0, 15, 0xac, 0x44], &[0, 0, 0]);
            frames.extend(packet(
                &[255, sync, 0x7e, 8, number, 0, 1, 0x11, 0x3a],
                &[0, 0, 0],
            ));
            for count in [0, 18] {
                expect(&stream(16, 1, count, &frames), 16, 1, &[0; 18]);
            }
            for count in [15, 16, 17, 19] {
                assert!(decode(&stream(16, 1, count, &frames)[..], io::sink()).is_err());
            }
            for bad in [
                [255, sync, 0x60, 0, 0, 1],
                [255, sync ^ 1, 0x60, 0, number, 1],
            ] {
                let mut broken = packet(&[255, sync, 0x60, 0, 0, 15], &[0, 0, 0]);
                broken.extend(packet(&bad, &[0, 0, 0]));
                assert!(decode(&stream(16, 1, 18, &broken)[..], io::sink()).is_err());
            }
        }
    }

    #[test]
    fn coded_numbers_reject_overlong_illegal_and_out_of_range_sequences() {
        let read = |bytes: &[u8], variable| {
            Frame::new(&mut BufReader::new(bytes), MAX_FRAME).number(variable)
        };
        assert_eq!(read(&[0xc2, 0x80], false), Ok(128));
        assert_eq!(
            read(&[0xfd, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf], false),
            Ok(0x7fff_ffff)
        );
        let longest = [0xfe, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf];
        assert_eq!(read(&longest, true), Ok(MAX_SAMPLES));
        assert!(read(&longest, false).is_err());
        for bytes in [
            &[0x80][..],
            &[0xc0, 0x80],
            &[0xe0, 0x80, 0x80],
            &[0xdf, 0x40],
            &[0xff],
        ] {
            assert!(read(bytes, true).is_err());
        }
    }

    #[test]
    fn truncated_corrupt_and_spliced_frames() {
        let data = stream(24, 1, 6, VERBATIM);
        for n in 0..data.len() {
            reject(&data[..n]);
        }
        for i in 42..data.len() {
            let mut bad = data.clone();
            bad[i] ^= 1;
            reject(&bad);
        }
        // Recompute only the footer. A broken header CRC must still fail.
        let mut bad = VERBATIM.to_vec();
        bad[6] ^= 1;
        let end = bad.len() - 2;
        let check = bad[..end].iter().copied().fold(0, crc16);
        bad[end..].copy_from_slice(&check.to_be_bytes());
        reject(&stream(24, 1, 6, &bad));
        let mut spliced = packet(&[255, 248, 0x60, 0, 0, 15], &[0, 0, 0]);
        spliced.extend(packet(&[255, 248, 0x60, 0, 1, 1], &[0, 0, 0]));
        *spliced.last_mut().unwrap() ^= 1;
        let mut pcm = Vec::new();
        assert!(decode(&stream(16, 1, 18, &spliced)[..], &mut pcm).is_err());
        assert_eq!(pcm.len(), 32); // the valid first frame only
    }

    #[test]
    fn malformed_metadata_headers_and_reserved_fields() {
        let valid = stream(24, 1, 6, VERBATIM);
        for (index, value) in [(0, 0), (4, 0x81), (7, 33), (9, 15), (11, 15), (17, 8)] {
            let mut bad = valid.clone();
            bad[index] = value;
            reject(&bad);
        }
        for kind in [0x80, 0xff] {
            let mut bad = valid.clone();
            bad[4] = 0;
            bad.splice(42..42, [kind, 0, 0, 0]);
            reject(&bad);
        }
        let mut excess = stream(16, 1, 0, &[]);
        excess[4] = 0;
        for _ in 0..MAX_BLOCKS {
            excess.extend_from_slice(&[1, 0, 0, 0]);
        }
        assert_eq!(decode(&excess[..], io::sink()), Err("range"));
        for (sync, sizes, format) in [
            (250, 0x60, 0),
            (248, 0, 0),
            (248, 0x6f, 0),
            (248, 0x6a, 0),
            (248, 0x60, 1),
            (248, 0x60, 6),
            (248, 0x60, 8),
            (248, 0x60, 0x10),
            (248, 0x60, 0xb0),
        ] {
            let bytes = packet(&[255, sync, sizes, format, 0, 0], &[0, 0, 0, 0]);
            reject(&stream(24, 1, 1, &bytes));
        }
    }

    #[test]
    fn invalid_predictors_partitions_padding_and_stereo_ranges() {
        for body in [
            &[0x80, 0][..],       // nonzero subframe padding
            &[4, 0],              // reserved type
            &[1, 0, 0],           // too many wasted bits
            &[16, 0x80, 0],       // reserved residual method
            &[16, 0x0c, 0],       // too many partitions
            &[18, 0, 0x04, 0xff], // first partition consumed by warm-up
            &[64, 0, 0xf0, 0],    // reserved LPC precision
            &[64, 0, 0x08, 0],    // negative shift
            &[18, 127, 0, 0x08],  // positive residual overflows eight bits
        ] {
            reject(&stream(8, 1, 2, &packet(&[255, 248, 0x60, 0, 0, 1], body)));
        }
        reject(&stream(
            12,
            1,
            1,
            &packet(&[255, 248, 0x60, 0, 0, 0], &[0, 0, 1]),
        ));
        // L=127 and side=-1 would reconstruct R=128 at an eight-bit depth.
        reject(&stream(
            8,
            2,
            1,
            &packet(&[255, 248, 0x60, 0x80, 0, 0], &[0, 127, 0, 255, 128]),
        ));
    }

    #[test]
    fn fixed_zero_two_three_and_rice2_extremes() {
        for (order, expected) in [(2, 9), (3, -8)] {
            let mut b = Bits::default();
            b.put(8, (8 + order as i64) << 1);
            let mut samples = [1, 5, 2][..order].to_vec();
            for &warm in &samples {
                b.put(16, warm);
            }
            b.put(6, 0);
            b.put(4, 15);
            b.put(5, 0);
            samples.push(expected);
            expect(
                &stream(
                    16,
                    1,
                    samples.len() as u64,
                    &frame(samples.len() as u8, 0, &b),
                ),
                16,
                1,
                &samples,
            );
        }
        let mut b = Bits::default();
        b.put(8, 8 << 1);
        b.put(2, 1);
        b.put(4, 0);
        b.put(5, 30);
        for remainder in [0x3fff_fffe, 0x3fff_fffd] {
            b.put(4, 1);
            b.put(30, remainder);
        }
        expect(
            &stream(32, 1, 2, &frame(2, 0, &b)),
            32,
            1,
            &[2147483647, -2147483647],
        );
        b.put(4, 1);
        b.put(30, 0x3fff_ffff); // forbidden -2^31 residual
        reject(&stream(32, 1, 3, &frame(3, 0, &b)));
    }

    #[test]
    fn maximum_lpc_order_and_precision_use_wide_accumulation() {
        for cancel in [true, false] {
            let mut b = Bits::default();
            b.put(8, 63 << 1);
            for _ in 0..32 {
                b.put(32, i32::MAX as i64);
            }
            b.put(4, 14);
            b.put(5, 0);
            for i in 0..32 {
                b.put(15, if cancel && i >= 16 { -16383 } else { 16383 });
            }
            b.put(10, 0);
            b.put(1, 1);
            let mut data = stream(32, 1, 33, &frame(33, 0, &b));
            data[11] = 33;
            if cancel {
                let mut values = [i32::MAX as i64; 33];
                values[32] = 0;
                expect(&data, 32, 1, &values);
            } else {
                reject(&data);
            }
        }
    }

    #[test]
    fn maximum_block_streams_to_bounded_writes() {
        #[derive(Default)]
        struct Counter(usize);
        impl Write for Counter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                assert!(bytes.len() <= 16384 && bytes.len() % 32 == 0);
                assert!(bytes.iter().all(|&v| v == 0));
                self.0 += bytes.len();
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut data = stream(
            32,
            8,
            65535,
            &packet(&[255, 248, 0x70, 0x7e, 0, 255, 254], &[0; 40]),
        );
        data[8..12].fill(255);
        let mut out = Counter::default();
        assert_eq!(decode(&data[..], &mut out), Ok(65535));
        assert_eq!(out.0, 65535 * 32);
        let mut reader = BufReader::new(&[0; 4][..]);
        assert_eq!(Frame::new(&mut reader, 3).unary(u32::MAX), Err("range"));
        assert_eq!(reader.fill_buf().unwrap(), &[0]);
    }

    struct Small<'a>(&'a [u8], bool);
    impl Read for Small<'_> {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            self.1 = !self.1;
            if self.1 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let n = dst.len().min(1);
            self.0.read(&mut dst[..n])
        }
    }

    #[derive(Default)]
    struct ShortWrites {
        pcm: Vec<u8>,
        interrupt: bool,
        flushes: usize,
    }

    impl Write for ShortWrites {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.interrupt = !self.interrupt;
            if self.interrupt {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let n = bytes.len().min(2); // Deliberately split sample words.
            self.pcm.extend_from_slice(&bytes[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    #[test]
    fn v1_format_and_exact_stereo_bytes_across_interrupted_io() {
        assert_eq!(API_VERSION, 1);
        // Three verbatim samples per channel. At 20 bits the second subframe
        // starts halfway through a byte. Pin the PCM independently of the packer.
        let pcm20 = [
            0x00, 0x00, 0xf8, 0xff, 0xff, 0x07, // minimum, maximum
            0xff, 0xff, 0xff, 0x01, 0x00, 0x00, // -1, 1
            0x45, 0x23, 0x01, 0xfe, 0xff, 0xff, // marker, -2
        ];
        let pcm32 = [
            0x00, 0x00, 0x00, 0x80, 0xff, 0xff, 0xff, 0x7f, // minimum, maximum
            0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0x00, 0x00, // -1, 1
            0x78, 0x56, 0x34, 0x12, 0xfe, 0xff, 0xff, 0xff, // marker, -2
        ];
        for (depth, marker, expected) in [(20, 0x12345, &pcm20[..]), (32, 0x12345678, &pcm32[..])] {
            let low = -(1i64 << (depth - 1));
            let mut bits = Bits::default();
            for channel in [[low, -1, marker], [!low, 1, -2]] {
                bits.put(8, 2);
                for sample in channel {
                    bits.put(depth, sample);
                }
            }
            for (total, declared) in [(0, None), (3, Some(3))] {
                let data = stream(depth as u8, 2, total, &frame(3, 1, &bits));
                let decoder = Decoder::new(Small(&data, false)).unwrap();
                assert_eq!(decoder.format(), (44100, depth as u32, 2));
                assert_eq!(decoder.total_frames(), declared);
                let mut out = ShortWrites::default();
                assert_eq!(decode_frames(decoder, &mut out), Ok(3));
                assert_eq!(out.pcm, expected);
                assert_eq!(out.flushes, 0);

                let mut out = ShortWrites::default();
                assert_eq!(decode(&data[..], &mut out), Ok(3));
                assert_eq!(out.pcm, expected);
                assert_eq!(out.flushes, 1);
            }
        }
    }

    fn two_frames(total: u64) -> (Vec<u8>, usize) {
        let first = packet(&[255, 248, 0x60, 0, 0, 15], &[0, 255, 254]);
        let second = packet(&[255, 248, 0x60, 0, 1, 1], &[0, 0, 1]);
        let mut data = stream(16, 1, total, &first);
        let boundary = data.len();
        data.extend_from_slice(&second);
        (data, boundary)
    }

    #[test]
    fn v1_invalid_tail_preserves_only_checked_prefix_without_flush() {
        let (mut data, boundary) = two_frames(18);
        *data.last_mut().unwrap() ^= 1; // Bad second frame CRC.
        for end in boundary..=data.len() {
            let mut out = ShortWrites::default();
            assert_eq!(decode(Small(&data[..end], false), &mut out), Err("invalid"));
            assert_eq!(out.pcm, [0xfe, 0xff].repeat(16));
            assert_eq!(out.flushes, 0);
        }
        *data.last_mut().unwrap() ^= 1;
        data[42] = 0; // Metadata alone cannot establish frame integrity.
        let mut out = ShortWrites::default();
        let decoder = Decoder::new(&data[..]).unwrap();
        assert_eq!(decoder.total_frames(), Some(18));
        assert_eq!(decode_frames(decoder, &mut out), Err("invalid"));
        assert!(out.pcm.is_empty());
        data[0] = 0;
        assert!(matches!(Decoder::new(&data[..]), Err("invalid")));
    }

    #[test]
    fn v1_unknown_length_distinguishes_clean_eof_from_read_cancellation() {
        struct Cancel;
        impl Read for Cancel {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::ConnectionAborted.into())
            }
        }
        let (data, boundary) = two_frames(0);
        let prefix = &data[..boundary];
        assert_eq!(decode(prefix, io::sink()), Ok(16));
        assert_eq!(decode(&data[..], io::sink()), Ok(18));
        let mut out = ShortWrites::default();
        assert_eq!(decode(prefix.chain(Cancel), &mut out), Err("unavailable"));
        assert_eq!(out.pcm, [0xfe, 0xff].repeat(16));
        assert_eq!(out.flushes, 0);
    }

    #[test]
    fn v1_cancellation_stops_before_reading_the_next_unbuffered_frame() {
        struct Cancel(usize);
        impl Write for Cancel {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0 += 1;
                match self.0 {
                    1 => {
                        assert_eq!(bytes, [0xfe, 0xff].repeat(16));
                        Ok(1)
                    }
                    2 => Err(io::ErrorKind::BrokenPipe.into()),
                    _ => panic!("write after cancellation"),
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                panic!("flush after cancellation")
            }
        }
        let (data, boundary) = two_frames(18);
        let mut input = Small(&data, false);
        let mut out = Cancel(0);
        assert_eq!(decode(&mut input, &mut out), Err("unavailable"));
        assert_eq!(out.0, 2);
        assert_eq!(input.0, &data[boundary..]);
    }

    #[test]
    fn one_byte_reads_and_write_failure() {
        let data = stream(24, 1, 6, VERBATIM);
        assert_eq!(decode(Small(&data, false), io::sink()), Ok(6));
        let mut short = [0u8; 17];
        assert_eq!(decode(&data[..], &mut short[..]), Err(IO));

        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        impl Write for Broken {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        assert_eq!(decode((&data[..50]).chain(Broken), io::sink()), Err(IO));
        assert_eq!(decode(&data[..], Broken), Err(IO));
    }
}
