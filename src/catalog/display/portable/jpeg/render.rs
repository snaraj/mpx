//! Deterministic full-resolution IDCT, centered chroma interpolation,
//! RGB conversion and exact fractional-area downsampling.
use super::{ensure, Frame, Plane, Raster, Result, Tables, BAD};

// The one-dimensional basis uses DC = 1 and sqrt(2) * cos(k*(2x+1)*pi/16)
// for k > 0, scaled by 8192. Round shared rotations before combining them.
// For odd k, subtract the k=3, x=0 entry from all entries, then each
// remaining off-diagonal pair from its two diagonals. Round the common
// term, pair corrections and diagonal residuals separately, then add.
// For k=2,6 split the rotation into the lower entry and sum/difference.
// Rows 7-x have the same even terms and negated odd terms as row x.
const BASIS: [[i64; 8]; 4] = [
    [8192, 11363, 10703, 9633, 8192, 6437, 4433, 2260],
    [8192, 9633, 4433, -2259, -8192, -11362, -10704, -6436],
    [8192, 6437, -4433, -11362, -8192, 2261, 10704, 9633],
    [8192, 2260, -10703, -6436, 8192, 9633, -4433, -11363],
];

fn axis(values: &[i64; 8], shift: u32) -> [i64; 8] {
    let mut result = [0; 8];
    for (i, row) in BASIS.iter().enumerate() {
        let mut even = 1i64 << (shift - 1);
        let mut odd = 0i64;
        for j in [0, 2, 4, 6] {
            even += row[j] * values[j];
            odd += row[j + 1] * values[j + 1];
        }
        result[i] = (even + odd) >> shift;
        result[7 - i] = (even - odd) >> shift;
    }
    result
}

const ZIG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

fn idct(block: &mut [i16; 64], q: &[u8; 64]) {
    if block[1..].iter().all(|&v| v == 0) {
        let dc = i32::from(block[0]) * i32::from(q[0]);
        block.fill((((dc + 4) >> 3) + 128).clamp(0, 255) as i16);
        return;
    }
    // Round each pass to nearest, ties toward positive infinity.
    // Carry two fractional bits from the vertical pass. The horizontal
    // pass also divides by eight to normalize the two-dimensional result.
    // With |coefficient * q| < 2^23 and weights below 2^14, the two
    // accumulators stay below 2^40 and 2^46 respectively.
    let mut columns = [[0i64; 8]; 8];
    for (k, &i) in ZIG.iter().enumerate() {
        columns[i % 8][i / 8] = i64::from(block[k]) * i64::from(q[k]);
    }
    let mut rows = [[0i64; 8]; 8];
    for (x, col) in columns.iter().enumerate() {
        if col.iter().any(|&v| v != 0) {
            for (row, value) in rows.iter_mut().zip(axis(col, 13 - 2)) {
                row[x] = value;
            }
        }
    }
    for (row, dest) in rows.iter().zip(block.chunks_exact_mut(8)) {
        for (out, value) in dest.iter_mut().zip(axis(row, 13 + 2 + 3)) {
            *out = (value + 128).clamp(0, 255) as i16;
        }
    }
}
impl Plane {
    fn sample(&self, x: usize, y: usize) -> i32 {
        i32::from(self.blocks[(y / 8) * self.stride + x / 8][(y % 8) * 8 + x % 8])
    }
    fn center(&self, x: usize, y: usize) -> i32 {
        let near = |z: usize, n: usize| {
            if z % 2 == 0 {
                (z / 2).saturating_sub(1)
            } else {
                (z / 2 + 1).min(n - 1)
            }
        };
        let px = near(x, self.width);
        let py = near(y, self.height);
        // Alternate exact half ties across adjacent columns to limit
        // positive chroma bias at high-contrast, near-gamut edges.
        (9 * self.sample(x / 2, y / 2)
            + 3 * self.sample(px, y / 2)
            + 3 * self.sample(x / 2, py)
            + self.sample(px, py)
            + 8
            - (x % 2) as i32)
            / 16
    }
}
impl Frame {
    fn rgb(&self, x: usize, y: usize) -> [u8; 3] {
        let y0 = self.planes[0].sample(x, y);
        if self.planes.len() == 1 {
            return [y0 as u8; 3];
        }
        let chroma = |p: &Plane| {
            let v = if self.max_factor == 1 {
                p.sample(x, y)
            } else {
                p.center(x, y)
            };
            v - 128
        };
        let cb = chroma(&self.planes[1]);
        let cr = chroma(&self.planes[2]);
        let color = |v: i32| (y0 + ((v + 32768i32) >> 16u32)).clamp(0, 255) as u8;
        [
            color(91881 * cr),
            color(-22554 * cb - 46802 * cr),
            color(116130 * cb),
        ]
    }
}

pub(super) fn image<T: Fn([u8; 3]) -> [u8; 3]>(
    frame: &mut Frame,
    tables: &Tables,
    current: &mut impl FnMut() -> bool,
    convert: Option<T>,
) -> Result<Raster> {
    for p in &mut frame.planes {
        let quant = tables.quant[p.quant].as_ref().ok_or(BAD)?;
        for (i, block) in p.blocks.iter_mut().enumerate() {
            if i % 64 == 0 {
                ensure(current())?;
            }
            idct(block, quant);
        }
    }
    let src = &frame.planes[0];
    let longest = src.width.max(src.height);
    let scale = |n: usize| {
        if longest <= 128 {
            n
        } else {
            ((n * 128 + longest / 2) / longest).max(1)
        }
    };
    let (w, h) = (scale(src.width), scale(src.height));
    ensure(current())?;
    let mut output = Vec::new();
    output.try_reserve_exact(w * h * 3).map_err(|_| BAD)?;
    output.resize(w * h * 3, 0u64);
    // Express all extents as integers. A source pixel spans w by h units,
    // a destination pixel spans src.width by src.height. Each sample
    // contributes to at most four destinations and is transformed once.
    for y in 0..src.height {
        ensure(current())?;
        let top = y * h;
        let bottom = top + h;
        for x in 0..src.width {
            let rgb = frame.rgb(x, y);
            let rgb = if let Some(map) = &convert {
                map(rgb)
            } else {
                rgb
            };
            let left = x * w;
            let right = left + w;
            for dy in top / src.height..bottom.div_ceil(src.height) {
                let overlap_y = bottom.min((dy + 1) * src.height) - top.max(dy * src.height);
                for dx in left / src.width..right.div_ceil(src.width) {
                    let overlap_x = right.min((dx + 1) * src.width) - left.max(dx * src.width);
                    let weight = (overlap_x * overlap_y) as u64;
                    for (i, v) in rgb.iter().enumerate() {
                        output[(dy * w + dx) * 3 + i] += weight * u64::from(*v);
                    }
                }
            }
        }
    }
    let area = (src.width * src.height) as u64;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(output.len()).map_err(|_| BAD)?;
    for chunk in output.chunks(4096) {
        ensure(current())?;
        bytes.extend(chunk.iter().map(|v| ((v + area / 2) / area) as u8));
    }
    ensure(current())?;
    Ok((w, h, bytes))
}

#[test]
fn signed_ac_half_ties() {
    // Zigzag slot 39 is (u,v) = (4,4). The normalized frequency-4
    // cosine is exactly +/-1 with signs +--++--+. A sole coefficient
    // +/-4 therefore contributes exactly +/-1/2 after dividing by 8.
    // Round toward positive infinity at each tie, then level-shift by 128.
    let positive = [true, false, false, true, true, false, false, true];
    for coefficient in [4i16, -4] {
        let mut block = [0i16; 64];
        block[39] = coefficient;
        idct(&mut block, &[1; 64]);
        for (i, value) in block.iter().enumerate() {
            let same = positive[i % 8] == positive[i / 8];
            let expected = if same == (coefficient > 0) { 129 } else { 128 };
            assert_eq!(*value, expected, "coefficient {coefficient}, sample {i}");
        }
    }
}

#[test]
fn vertical_fractional_carry_matches_reference() {
    // Generated 8x8 grayscale baseline JFIF, DC zero, AC slot 16
    // (u,v) = (4,1) at +5, then EOB. Independent Pillow 10.0.0
    // direct grayscale bytes, SHA-256 over 64 bytes in row-major order
    // 116db4d2addacd7e68548c637ec0a38f9a2876f1a471ff54d54240f6ac06fa2d.
    // This pins the decoder's intermediate rounding convention. In row
    // two the unrounded contribution at x=0 is about +0.49105935.
    let upper = [129, 127, 127, 129, 129, 127, 127, 129];
    let lower = [127, 129, 129, 127, 127, 129, 129, 127];
    let middle = [128; 8];
    let expected: [[i16; 8]; 8] = [
        upper,
        upper,
        [129, 128, 128, 129, 129, 128, 128, 129],
        middle,
        middle,
        [128, 129, 129, 128, 128, 129, 129, 128],
        lower,
        lower,
    ];
    let mut block = [0i16; 64];
    block[16] = 5;
    idct(&mut block, &[1; 64]);
    for (actual, row) in block.chunks_exact(8).zip(expected) {
        assert_eq!(actual, row.as_slice());
    }
}
