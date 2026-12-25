//! SHA-256 checksums (FIPS 180-4) and standard padded Base64 (RFC 4648).

use crate::Result;
use std::fmt::Write;
use std::io::{self, Read};

pub fn sha256(data: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(data);
    hash.finish()
}

/// Hash a stream to EOF using a fixed-size buffer. Never return a partial hash.
pub fn digest(reader: &mut impl Read) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(hash.finish()),
            Ok(n) => {
                let chunk = buffer.get(..n).ok_or(io::ErrorKind::InvalidData)?;
                // SHA-256 encodes the message length in bits in a single u64.
                if hash.bytes > u64::MAX / 8 - n as u64 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                hash.update(chunk);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

pub(crate) struct Sha256 {
    state: [u32; 8],
    bytes: u64,
    tail: [u8; 64],
}

impl Sha256 {
    pub(crate) fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            bytes: 0,
            tail: [0; 64],
        }
    }

    pub(crate) fn update(&mut self, mut input: &[u8]) {
        let used = (self.bytes % 64) as usize;
        self.bytes += input.len() as u64;
        if used != 0 {
            let n = (64 - used).min(input.len());
            self.tail[used..used + n].copy_from_slice(&input[..n]);
            if used + n < 64 {
                return;
            }
            compress(&mut self.state, &self.tail);
            input = &input[n..];
        }
        // Process complete blocks in place, retaining only the unfinished block.
        while let Some((block, rest)) = input.split_first_chunk::<64>() {
            compress(&mut self.state, block);
            input = rest;
        }
        self.tail[..input.len()].copy_from_slice(input);
    }

    pub(crate) fn finish(mut self) -> String {
        let used = (self.bytes % 64) as usize;
        self.tail[used] = 0x80;
        self.tail[used + 1..].fill(0);
        if used >= 56 {
            compress(&mut self.state, &self.tail);
            self.tail.fill(0);
        }
        self.tail[56..].copy_from_slice(&(self.bytes * 8).to_be_bytes());
        compress(&mut self.state, &self.tail);
        let mut hex = String::with_capacity(64);
        for word in self.state {
            let _ = write!(hex, "{word:08x}");
        }
        hex
    }
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

#[inline]
fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    if std::arch::is_aarch64_feature_detected!("sha2") {
        // SAFETY: the platform guarantees the SHA2 instruction set on this path.
        return unsafe { compress_arm(state, block) };
    }
    compress_portable(state, block);
}

// Use the same block bytes, state, round constants and final additions on
// every platform. Only the block transform can use the CPU instructions.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "sha2")]
unsafe fn compress_arm(state: &mut [u32; 8], block: &[u8; 64]) {
    use std::arch::aarch64::*;

    // SAFETY: each load below reads exactly four u32s or sixteen bytes.
    // State is two adjacent groups, block and K are split into exact groups.
    // NEON permits unaligned loads and stores.
    let initial_abcd = unsafe { vld1q_u32(state.as_ptr()) };
    let initial_efgh = unsafe { vld1q_u32(state[4..].as_ptr()) };
    let mut abcd = initial_abcd;
    let mut efgh = initial_efgh;
    let mut words = [vdupq_n_u32(0); 4];
    for (slot, bytes) in words.iter_mut().zip(block.chunks_exact(16)) {
        let bytes = unsafe { vld1q_u8(bytes.as_ptr()) };
        *slot = vreinterpretq_u32_u8(vrev32q_u8(bytes));
    }

    for (group, constants) in K.chunks_exact(4).enumerate() {
        let i = group % 4;
        let wk = vaddq_u32(words[i], unsafe { vld1q_u32(constants.as_ptr()) });
        if group < 12 {
            let next = vsha256su0q_u32(words[i], words[(i + 1) % 4]);
            words[i] = vsha256su1q_u32(next, words[(i + 2) % 4], words[(i + 3) % 4]);
        }
        let old = abcd;
        abcd = vsha256hq_u32(old, efgh, wk);
        efgh = vsha256h2q_u32(efgh, old, wk);
    }

    // SAFETY: state contains exactly eight words, split into two groups.
    unsafe {
        vst1q_u32(state.as_mut_ptr(), vaddq_u32(initial_abcd, abcd));
        vst1q_u32(state[4..].as_mut_ptr(), vaddq_u32(initial_efgh, efgh));
    }
}

fn compress_portable(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (word, b) in w.iter_mut().zip(block.chunks_exact(4)) {
        *word = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    }
    for i in 16..64 {
        let x = w[i - 15];
        let y = w[i - 2];
        let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
        let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let sigma1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let choose = (e & f) ^ (!e & g);
        let t1 = h
            .wrapping_add(sigma1)
            .wrapping_add(choose)
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let sigma0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let majority = (a & b) ^ (a & c) ^ (b & c);
        let t2 = sigma0.wrapping_add(majority);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (word, x) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *word = word.wrapping_add(x);
    }
}

pub fn base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let symbol = |n: u8| ALPHABET[n as usize] as char;
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for group in input.chunks(3) {
        let a = group[0];
        let b = group.get(1).copied().unwrap_or(0);
        let c = group.get(2).copied().unwrap_or(0);
        out.push(symbol(a >> 2));
        out.push(symbol(((a & 3) << 4) | (b >> 4)));
        out.push(if group.len() >= 2 {
            symbol(((b & 15) << 2) | (c >> 6))
        } else {
            '='
        });
        out.push(if group.len() == 3 {
            symbol(c & 63)
        } else {
            '='
        });
    }
    out
}

fn sextet(c: u8) -> Result<u8> {
    match c {
        b'A'..=b'Z' => Ok(c - b'A'),
        b'a'..=b'z' => Ok(c - b'a' + 26),
        b'0'..=b'9' => Ok(c - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err("invalid"),
    }
}

/// Accept only canonical encodings, including zero unused bits before padding.
pub fn unbase64(s: &str) -> Result<Vec<u8>> {
    if s.len() % 4 != 0 {
        return Err("invalid");
    }
    let mut out = Vec::new();
    out.try_reserve_exact(s.len() / 4 * 3)
        .map_err(|_| "range")?;
    let mut input = s.as_bytes();
    while let Some((group, rest)) = input.split_first_chunk::<4>() {
        let a = sextet(group[0])?;
        let b = sextet(group[1])?;
        out.push((a << 2) | (b >> 4));
        if group[2] == b'=' {
            if group[3] != b'=' || !rest.is_empty() || b & 15 != 0 {
                return Err("invalid");
            }
            break;
        }
        let c = sextet(group[2])?;
        out.push((b << 4) | (c >> 2));
        if group[3] == b'=' {
            if !rest.is_empty() || c & 3 != 0 {
                return Err("invalid");
            }
            break;
        }
        let d = sextet(group[3])?;
        out.push((c << 6) | d);
        input = rest;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_matches_portable_for_consecutive_blocks() {
        let mut expected = Sha256::new().state;
        let mut actual = expected;
        for n in 0..1024u32 {
            let mut block = [0u8; 64];
            for (i, chunk) in block.chunks_exact_mut(4).enumerate() {
                let word = n.wrapping_mul(0x10203041).rotate_left(i as u32) ^ i as u32;
                chunk.copy_from_slice(&word.to_be_bytes());
            }
            compress_portable(&mut expected, &block);
            compress(&mut actual, &block);
            assert_eq!(actual, expected, "block {n}");
        }
    }

    #[test]
    fn sha256_known_answers() {
        let cases = [
            (
                "",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                "abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
            (
                "abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmn\
                 hijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu",
                "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(sha256(input.as_bytes()), expected);
            assert_eq!(digest(&mut input.as_bytes()).unwrap(), expected);
        }
        assert_eq!(
            sha256(&[b'a'; 64]),
            "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb"
        );
    }

    #[test]
    fn sha256_million_a_stream() {
        let mut stream = io::repeat(b'a').take(1_000_000);
        assert_eq!(
            digest(&mut stream).unwrap(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    struct ShortReads<'a> {
        input: &'a [u8],
        size: usize,
        interrupt: bool,
    }

    impl Read for ShortReads<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.interrupt = !self.interrupt;
            if self.interrupt {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let n = self.size.min(buf.len());
            self.input.read(&mut buf[..n])
        }
    }

    #[test]
    fn sha256_short_reads_across_block_and_padding_boundaries() {
        let data: Vec<u8> = (0..=255).collect();
        for len in [1, 55, 56, 63, 64, 65, 119, 120, 127, 128, 129, 256] {
            let input = &data[..len];
            let expected = sha256(input);
            for size in [1, 3, 17, 55, 63, 64, 65, 100, 128] {
                let mut stream = ShortReads {
                    input,
                    size,
                    interrupt: false,
                };
                assert_eq!(digest(&mut stream).unwrap(), expected);
            }
        }
    }

    #[test]
    fn sha256_never_returns_a_partial_digest() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::UnexpectedEof.into())
            }
        }
        let mut stream = (&b"abc"[..]).chain(Broken);
        assert_eq!(
            digest(&mut stream).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn base64_rfc4648_vectors_and_binary_data() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), encoded);
            assert_eq!(unbase64(encoded).unwrap(), plain.as_bytes());
        }
        assert_eq!(base64(&[0xfb, 0xff, 0xff, 0xff]), "+////w==");
        let data: Vec<u8> = (0..=255).collect();
        for n in 0..=data.len() {
            assert_eq!(unbase64(&base64(&data[..n])).unwrap(), &data[..n]);
        }
    }

    #[test]
    fn base64_rejects_bad_alphabet_padding_and_unused_bits() {
        for bad in [
            "=", "==", "====", "A", "AAA", "AAAAA", "A===", "=AAA", "A=AA", "AA=A", "AA==AAAA",
            "AAA=AAAA", "Zg", "Zg==\n", "Zg =", "Zg\n=", "Zg-_", "Aé=", "Zh==", "Zm9=", "/x==",
            "///=", "Zm9vAB==", "Zm9vAAB=",
        ] {
            assert_eq!(unbase64(bad), Err("invalid"));
        }
    }
}
