//! Bounded matrix/TRC RGB input profiles. Convert to sRGB before resampling.
//! ICC.1:2022, sections 8–10. Media-relative colorimetric intent only.
//! Never guess a color space from the description or ignore a LUT transform.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

fn word(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        data.get(offset..)?.get(..4)?.try_into().ok()?,
    ))
}
fn fixed(data: &[u8], offset: usize) -> Option<f64> {
    Some(f64::from(word(data, offset)? as i32) / 65536.0)
}

type Tags<'a> = BTreeMap<[u8; 4], &'a [u8]>;

fn table(profile: &[u8]) -> Option<(Tags<'_>, usize)> {
    if !(132..=1_048_576).contains(&profile.len())
        || word(profile, 0)? as usize != profile.len()
        || !matches!(profile[8], 2 | 4)
        || !matches!(&profile[12..16], b"mntr" | b"scnr")
        || &profile[16..24] != b"RGB XYZ "
        || &profile[36..40] != b"acsp"
        || word(profile, 64)? > 3
        || !profile[100..128].iter().all(|b| *b == 0)
    {
        return None;
    }
    for (offset, white) in [(68, 0.9642), (72, 1.0), (76, 0.8249)] {
        if (fixed(profile, offset)? - white).abs() > 0.0001 {
            return None;
        }
    }
    let count = word(profile, 128)? as usize;
    if !(7..=128).contains(&count) {
        return None;
    }
    let start = 132 + 12 * count;
    let mut tags = Tags::new();
    let mut extents = Vec::with_capacity(count);
    for field in profile.get(132..start)?.chunks_exact(12) {
        let key: [u8; 4] = field[..4].try_into().ok()?;
        if matches!(&key[..3], b"A2B" | b"D2B" | b"B2D" | b"B2A") {
            return None;
        }
        let offset = word(field, 4)? as usize;
        let length = word(field, 8)? as usize;
        let end = offset.checked_add(length)?;
        if offset < start
            || offset % 4 != 0
            || length < 8
            || end > profile.len()
            || extents
                .iter()
                .any(|&(a, b)| offset < b && end > a && (offset, end) != (a, b))
            || tags.insert(key, &profile[offset..end]).is_some()
        {
            return None;
        }
        extents.push((offset, end));
    }
    Some((tags, extents.iter().map(|&(_, end)| end).max()?))
}

// An individually approved v2 profile may contain one nonzero byte
// following its last extent, within the same incomplete alignment word.
// Never append or remove that byte, or infer consent from this shape.
pub(super) fn legacy_end(bytes: &[u8]) -> bool {
    let Some((_, end)) = table(bytes) else {
        return false;
    };
    bytes[8] == 2 && matches!(end % 4, 1 | 2) && end + 1 == bytes.len() && bytes[end] != 0
}

fn xyz(bytes: &[u8]) -> Option<[f64; 3]> {
    if bytes.len() != 20 || bytes[..8] != *b"XYZ \0\0\0\0" {
        return None;
    }
    let result = [fixed(bytes, 8)?, fixed(bytes, 12)?, fixed(bytes, 16)?];
    result
        .iter()
        .all(|v| (-1.0..=2.0).contains(v))
        .then_some(result)
}

fn curve(bytes: &[u8]) -> Option<[f64; 256]> {
    let mut c = [0.0; 256];
    if bytes.len() < 12 || bytes[4..8] != [0; 4] {
        return None;
    }
    match &bytes[..4] {
        b"curv" => {
            let n = word(bytes, 8)? as usize;
            if n > 65536 || bytes.len() != 12 + 2 * n {
                return None;
            }
            let val = |i: usize| u16::from_be_bytes([bytes[12 + 2 * i], bytes[13 + 2 * i]]);
            if n > 1 && (1..n).any(|i| val(i - 1) > val(i)) {
                return None;
            }
            if n == 1 && !(1..=4096).contains(&val(0)) {
                return None;
            }
            for (i, y) in c.iter_mut().enumerate() {
                let x = i as f64 / 255.0;
                *y = match n {
                    0 => x,
                    1 => x.powf(f64::from(val(0)) / 256.0),
                    _ => {
                        let k = i * (n - 1);
                        let a = f64::from(val(k / 255));
                        let b = f64::from(val((k / 255 + 1).min(n - 1)));
                        (a + (b - a) * (k % 255) as f64 / 255.0) / 65535.0
                    }
                }
            }
        }
        b"para" => {
            let kind = u16::from_be_bytes([bytes[8], bytes[9]]) as usize;
            let n = *[1, 3, 4, 5, 7].get(kind)?;
            if bytes.len() != 12 + 4 * n || bytes[10..12] != [0; 2] {
                return None;
            }
            let mut p = [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            for (i, y) in p.iter_mut().take(n).enumerate() {
                *y = fixed(bytes, 12 + 4 * i)?;
            }
            let [g, a, b, c0, d, e, f] = p;
            if !(0.0 < g && g <= 16.0 && a > 0.0) || p.iter().any(|v| v.abs() > 32.0) {
                return None;
            }
            // Four s15Fixed16 steps accommodate rounding of coefficients.
            // Validate before clipping. The positive exponent and scale
            // imply monotone power segments. Types 3 and 4 also require a
            // monotone line and no downward jump between sample positions.
            const EPS: f64 = 4.0 / 65536.0;
            let bounded = |v: f64| (-EPS..=1.0 + EPS).contains(&v);
            let response = |x: f64| match kind {
                0 => x.powf(g),
                1 | 2 => (a * x + b).max(0.0).powf(g) + c0,
                _ if x < d => c0 * x + f,
                _ => (a * x + b).powf(g) + e,
            };
            if kind >= 3 {
                if !(0.0..=1.0).contains(&d) || c0 < 0.0 || a * d + b < 0.0 {
                    return None;
                }
                if d > 0.0 {
                    let left = c0 * d + f;
                    let right = response(d);
                    if !bounded(left) || !bounded(right) || right + EPS < left {
                        return None;
                    }
                }
            }
            for (i, y) in c.iter_mut().enumerate() {
                let value = response(i as f64 / 255.0);
                if !bounded(value) {
                    return None;
                }
                *y = value.clamp(0.0, 1.0);
            }
        }
        _ => return None,
    }
    if c.windows(2).any(|p| p[1] + 0.0001 < p[0]) || c[255] <= c[0] {
        return None;
    }
    Some(c)
}

// D50 XYZ to linear sRGB, Bradford-adapted to D65.
fn linear([x, y, z]: [f64; 3]) -> [f64; 3] {
    [
        3.1338561 * x - 1.6168667 * y - 0.4906146 * z,
        -0.9787684 * x + 1.9161415 * y + 0.0334540 * z,
        0.0719453 * x - 0.2289914 * y + 1.4052427 * z,
    ]
}
fn srgb(x: f64) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let encoded = if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

pub fn compile(profile: &[u8]) -> Option<impl Fn([u8; 3]) -> [u8; 3] + use<>> {
    let (fields, _) = table(profile)?;
    let white = xyz(fields.get(b"wtpt")?)?;
    if white.iter().any(|v| *v <= 0.0) {
        return None;
    }
    let mut lut = Box::new([[[0f64; 3]; 256]; 3]);
    let mut matrix = [[0.; 3]; 3];
    for (i, &ch) in b"rgb".iter().enumerate() {
        let v = xyz(fields.get(&[ch, b'X', b'Y', b'Z'])?)?;
        matrix[i] = v;
        let response = curve(fields.get(&[ch, b'T', b'R', b'C'])?)?;
        for (input, row) in lut[i].iter_mut().enumerate() {
            *row = linear(v).map(|m| m * response[input]);
        }
    }
    let [[a, b, c], [d, e, f], [g, h, i]] = matrix;
    if (a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)).abs() < 0.00001 {
        return None;
    }
    Some(move |[r, g, b]: [u8; 3]| {
        std::array::from_fn(|i| {
            srgb(lut[0][r as usize][i] + lut[1][g as usize][i] + lut[2][b as usize][i])
        })
    })
}
