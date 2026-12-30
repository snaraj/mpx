use super::jpeg;
use jpeg::{decode, decode_with_profile};

fn segment(out: &mut Vec<u8>, code: u8, body: &[u8]) {
    out.extend([255, code]);
    out.extend(((body.len() + 2) as u16).to_be_bytes());
    out.extend(body);
}
fn header() -> Vec<u8> {
    let mut out = vec![255, 216];
    segment(
        &mut out,
        0xe0,
        b"JFIF\0\x01\x02\x00\x00\x01\x00\x01\x00\x00",
    );
    out
}
fn build(
    w: u16,
    h: u16,
    color: bool,
    progressive: bool,
    extra: &[(u8, &[u8])],
    restart: bool,
) -> Vec<u8> {
    let mut b = header();
    for &(code, payload) in extra {
        segment(&mut b, code, payload);
    }
    let mut q = [1; 65];
    q[0] = 0;
    segment(&mut b, 0xdb, &q);
    let mut frame = vec![8];
    frame.extend(h.to_be_bytes());
    frame.extend(w.to_be_bytes());
    frame.extend([if color { 3 } else { 1 }, 1, 17, 0]);
    if color {
        frame.extend([2, 17, 0, 3, 17, 0]);
    }
    segment(&mut b, if progressive { 0xc2 } else { 0xc0 }, &frame);
    let mut tables = [0; 36];
    tables[1] = 1;
    tables[18] = 16;
    tables[19] = 1;
    segment(&mut b, 0xc4, &tables);
    if restart {
        segment(&mut b, 0xdd, &[0, 1]);
    }
    let count = (w as usize).div_ceil(8) * (h as usize).div_ceil(8);
    let n = if color { 3 } else { 1 };
    let script = if progressive {
        vec![(0, 0, 1), (1, 63, 1), (0, 0, 16), (1, 63, 16)]
    } else {
        vec![(0, 63, 0)]
    };
    for i in 0..n {
        for &(a, z, shift) in &script {
            segment(&mut b, 0xda, &[1, i + 1, 0, a, z, shift]);
            let bits = if progressive { 1 } else { 2 };
            if restart {
                for k in 0..count {
                    if k > 0 {
                        b.extend([255, 0xd0 + ((k - 1) % 8) as u8]);
                    }
                    b.push(255 >> bits);
                }
            } else {
                b.extend(std::iter::repeat_n(0, count * bits / 8));
                if count * bits % 8 != 0 {
                    b.push(255 >> (count * bits % 8));
                }
            }
        }
    }
    b.extend([255, 217]);
    b
}

fn basic() -> Vec<u8> {
    build(8, 8, false, false, &[], false)
}
fn reject(b: &[u8]) {
    assert_eq!(decode(b, || true), Err("unavailable"));
}
fn find(b: &[u8], code: u8) -> usize {
    b.windows(2).position(|v| v == [255, code]).unwrap()
}

#[test]
fn exact_zero_and_restarts() {
    for progress in [true, false] {
        for color in [true, false] {
            for restart in [true, false] {
                let b = build(91, 29, color, progress, &[], restart);
                assert_eq!(decode(&b, || true), Ok((91, 29, vec![128; 91 * 29 * 3])));
                if restart {
                    let mut wrong = b.clone();
                    let rst = find(&wrong, 0xd0);
                    wrong[rst + 1] = 0xd5;
                    reject(&wrong);
                }
            }
        }
    }
}
#[test]
fn dimensions() {
    for (w, h, ow, oh) in [
        (1, 1, 1, 1),
        (1, 2048, 1, 128),
        (2048, 1, 128, 1),
        (2048, 2048, 128, 128),
        (129, 128, 128, 127),
    ] {
        let b = build(w, h, true, false, &[], false);
        assert_eq!(decode(&b, || true), Ok((ow, oh, vec![128; ow * oh * 3])));
    }
    for (w, h) in [(0, 1), (1, 0), (2049, 2), (8, 2049)] {
        reject(&build(w, h, false, false, &[], false));
    }
    reject(&vec![0; (2 << 20) + 1]);
}
#[test]
fn padding() {
    let mut b = basic();
    let i = b.len() - 3;
    assert_eq!(b[i], 0x3f);
    b[i] = 0x3e;
    reject(&b);
}
#[test]
fn exact_eoi() {
    let mut b = basic();
    b.push(0);
    reject(&b);
}
#[test]
fn truncation() {
    for b in [basic(), build(17, 17, true, true, &[], true)] {
        for i in 0..b.len() {
            reject(&b[..i]);
        }
        let mut early = b.clone();
        let scan = find(&early, 0xda);
        early.truncate(scan + 10);
        early.extend([255, 217]);
        reject(&early);
    }
}
#[test]
fn huffman_bounds() {
    let b = basic();
    for (code, delta, v) in [
        (0xc4, 5, 2),
        (0xc4, 5, 0),
        (0xc4, 21, 12),
        (0xc4, 39, 11),
        (0xdb, 6, 0),
        (0xc0, 4, 12),
        (0xc0, 11, 0x12),
        (0xc0, 12, 4),
        (0xda, 5, 4),
        (0xda, 6, 1),
        (0xda, 7, 1),
        (0xda, 8, 64),
        (0xda, 9, 1),
        (0xda, 10, 128),
    ] {
        let mut bad = b.clone();
        bad[find(&b, code) + delta] = v;
        reject(&bad);
    }
}
#[test]
fn progressive_completion() {
    let b = build(8, 8, false, true, &[], false);
    let ac = b.windows(2).rposition(|v| v == [255, 0xda]).unwrap();
    let mut incomplete = b[..ac].to_vec();
    incomplete.extend([255, 217]);
    reject(&incomplete);
    for (delta, v) in [(7, 0), (8, 62), (8, 64), (9, 32), (9, 0), (9, 17)] {
        let mut wrong = b.clone();
        wrong[ac + delta] = v;
        reject(&wrong);
    }
}
#[test]
fn unsupported_profiles() {
    for (tag, body) in [
        (0xee, &b"Adobe"[..]),
        (0xe1, b"XMP"),
        (0xe2, b"ICC_PROFILE\0"),
        (0xe3, b"JFXX"),
        (0xe0, b"JFIF"),
    ] {
        reject(&build(1, 1, false, false, &[(tag, body)], false));
    }
}
#[test]
fn exif_profile() {
    let mut le =
        b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x01\0\0\0\0\0\0\0".to_vec();
    let be = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x01\0\0\0\0\0\0";
    for body in [&le[..], &be[..]] {
        assert!(decode(&build(5, 4, false, false, &[(0xe1, body)], false), || true).is_ok());
        reject(&build(
            5,
            4,
            false,
            false,
            &[(0xe1, body), (0xe1, body)],
            false,
        ));
    }
    le[24] = 6;
    reject(&build(5, 4, false, false, &[(0xe1, &le)], false));
}
fn profile() -> Vec<u8> {
    let mut icc = vec![0; 132];
    icc[..4].copy_from_slice(&132u32.to_be_bytes());
    icc[16..20].copy_from_slice(b"RGB ");
    icc[36..40].copy_from_slice(b"acsp");
    icc
}
fn chunk(seq: u8, count: u8, body: &[u8]) -> Vec<u8> {
    let mut b = b"ICC_PROFILE\0".to_vec();
    b.extend([seq, count]);
    b.extend(body);
    b
}
#[test]
fn no_implicit_icc() {
    let tag = chunk(1, 1, &profile());
    reject(&build(8, 8, true, false, &[(0xe2, &tag)], false));
}
#[test]
fn icc_hook() {
    use std::cell::Cell;
    let icc = profile();
    let a = chunk(1, 2, &icc[..72]);
    let b = chunk(2, 2, &icc[72..]);
    let image = build(130, 15, true, false, &[(0xe2, &a), (0xe2, &b)], false);
    let calls = Cell::new(0);
    let pixels = Cell::new(0);
    let result = decode_with_profile(
        &image,
        || true,
        |v| {
            assert_eq!(v, icc);
            calls.set(calls.get() + 1);
            Some(|rgb: [u8; 3]| {
                pixels.set(pixels.get() + 1);
                assert_eq!(rgb, [128; 3]);
                [12, 23, 34]
            })
        },
    )
    .unwrap();
    assert_eq!((result.0, result.1), (128, 15));
    assert!(result.2.chunks_exact(3).all(|v| v == [12, 23, 34]));
    assert_eq!((calls.get(), pixels.get()), (1, 130 * 15));
    for entries in [
        vec![(0xe2, &a[..])],
        vec![(0xe2, &b)],
        vec![(0xe2, &b), (0xe2, &a)],
        vec![(0xe2, &a), (0xe2, &a)],
        vec![(0xe2, &a), (0xfe, &[]), (0xe2, &b)],
    ] {
        let bad = build(8, 8, true, false, &entries, false);
        assert!(decode_with_profile(
            &bad,
            || true,
            |_| -> Option<fn([u8; 3]) -> [u8; 3]> { panic!() }
        )
        .is_err());
    }
}
#[test]
fn cancellation() {
    for progressive in [false, true] {
        let b = build(135, 91, true, progressive, &[], false);
        let mut count = 0;
        assert!(decode(&b, || {
            count += 1;
            true
        })
        .is_ok());
        assert!(count > 100);
        for until in 1..=count {
            let mut polls = 0;
            assert!(decode(&b, || {
                polls += 1;
                polls != until
            })
            .is_err());
            assert_eq!(polls, until);
        }
    }
}

#[test]
fn cancel_final_pixel() {
    let tag = chunk(1, 1, &profile());
    let image = build(17, 17, true, false, &[(0xe2, &tag)], false);
    let count = std::cell::Cell::new(0usize);
    let mut after_pixels = 0;
    let out = decode_with_profile(
        &image,
        || {
            if count.get() == 17 * 17 {
                after_pixels += 1;
            }
            // One final packing chunk followed by the terminal poll.
            after_pixels < 2
        },
        |_| {
            Some(|rgb| {
                count.set(count.get() + 1);
                rgb
            })
        },
    );
    assert_eq!(count.get(), 17 * 17);
    assert!(out.is_err());
}

// A synthetic matrix with identity input TRCs. Neutral 128 must change to
// sRGB 188, which also detects silently skipping the ICC transform.
fn linear_rgb() -> Vec<u8> {
    let mut header = profile();
    header[8] = 4;
    header[12..16].copy_from_slice(b"mntr");
    header[20..24].copy_from_slice(b"XYZ ");
    let fixed = |v: f64| ((v * 65536.0).round() as i32).to_be_bytes();
    let white = [0.9642, 1.0, 0.8249];
    for (i, value) in white.iter().enumerate() {
        header[68 + 4 * i..72 + 4 * i].copy_from_slice(&fixed(*value));
    }
    header[128..132].copy_from_slice(&7u32.to_be_bytes());
    let mut body = Vec::<u8>::new();
    let mut add = |name: &[u8; 4], v: &[u8]| {
        header.extend(name);
        header.extend((132 + 7 * 12 + body.len() as u32).to_be_bytes());
        header.extend((v.len() as u32).to_be_bytes());
        body.extend(v);
    };
    for (name, values) in [
        (b"wtpt", white),
        (b"rXYZ", [0.436075, 0.222505, 0.013932]),
        (b"gXYZ", [0.385065, 0.716879, 0.097105]),
        (b"bXYZ", [0.143080, 0.060617, 0.714173]),
    ] {
        let mut xyz = b"XYZ \0\0\0\0".to_vec();
        for v in values {
            xyz.extend(fixed(v));
        }
        add(name, &xyz);
    }
    for tag in [b"rTRC", b"gTRC", b"bTRC"] {
        add(tag, b"curv\0\0\0\0\0\0\0\0");
    }
    header.extend(body);
    let size = header.len() as u32;
    header[..4].copy_from_slice(&size.to_be_bytes());
    header
}
fn wrapped(icc: &[u8]) -> Vec<u8> {
    let cut = icc.len() / 2;
    let first = chunk(1, 2, &icc[..cut]);
    let second = chunk(2, 2, &icc[cut..]);
    build(
        19,
        13,
        true,
        true,
        &[(0xe2, &first), (0xe2, &second)],
        false,
    )
}

#[test]
fn approved_rgb_conversion() {
    let icc = linear_rgb();
    let input = wrapped(&icc);
    let (w, h, rgb) = super::decode_approved(&input, || true, |bytes| bytes == icc).unwrap();
    assert_eq!((w, h), (19, 13));
    assert_eq!(rgb, vec![188; 19 * 13 * 3]);
    assert!(super::decode(&input, || true).is_err());
    assert_eq!(
        super::decode_approved(&basic(), || true, |_| panic!()),
        super::decode(&basic(), || true)
    );
}

#[test]
fn approval_is_independent() {
    let icc = linear_rgb();
    let mut other = icc.clone();
    other[9] = 1;
    assert!(super::profile::compile(&other).is_some());
    assert!(super::decode_approved(&wrapped(&icc), || true, |v| v == other).is_err());
    assert!(super::decode_approved(&wrapped(&icc), || true, |_| false).is_err());
}

#[test]
fn malformed_icc_never_overridden() {
    let icc = linear_rgb();
    for (index, new) in [
        (8, &[5][..]),
        (12, b"prtr"),
        (16, b"CMYK"),
        (20, b"Lab "),
        (36, b"not!"),
        (68, &[0, 0, 0, 0]),
        (100, &[1]),
        (132, b"A2B0"),
        (132, b"B2A1"),
        (132, b"D2B0"),
        (132, b"B2D0"),
        (136, &[255, 255, 255, 255]),
        (140, &[0, 0, 0, 4]),
        (144, b"wtpt"),
        (148, &[0, 0, 0, 220]),
        (216, b"BAD!"),
        (296, b"junk"),
    ] {
        let mut altered = icc.clone();
        altered[index..index + new.len()].copy_from_slice(new);
        assert!(
            super::decode_approved(&wrapped(&altered), || true, |_| true).is_err(),
            "{index}"
        );
    }
    // Preserve two complete, individually legal columns, but make the matrix singular.
    let mut altered = icc.clone();
    altered.copy_within(236..256, 256);
    assert!(super::decode_approved(&wrapped(&altered), || true, |_| true).is_err());
    // Every shortened input is refused, even if the supplied length is rewritten.
    for end in 0..icc.len() {
        let mut altered = icc[..end].to_vec();
        if end >= 4 {
            altered[..4].copy_from_slice(&(end as u32).to_be_bytes());
        }
        assert!(super::decode_approved(&wrapped(&altered), || true, |_| true).is_err());
    }
}

#[test]
fn cancel_during_profile_approval() {
    let input = wrapped(&linear_rgb());
    let live = std::cell::Cell::new(true);
    let accepted = super::decode_approved(
        &input,
        || live.get(),
        |_| {
            live.set(false);
            true
        },
    );
    assert!(!live.get());
    assert!(accepted.is_err());
    assert!(super::decode_approved(&input, || false, |_| panic!()).is_err());
}

// Keep all required matrix tags intact so this tests the independent
// rejection of an additional transform rather than a missing matrix tag.
#[test]
fn reject_additional_lut() {
    let mut extended = linear_rgb();
    for i in 0..7 {
        let at = 136 + 12 * i;
        let off = u32::from_be_bytes(extended[at..at + 4].try_into().unwrap());
        extended[at..at + 4].copy_from_slice(&(off + 12).to_be_bytes());
    }
    extended[128..132].copy_from_slice(&8u32.to_be_bytes());
    let mut record = b"note".to_vec();
    record.extend(228u32.to_be_bytes());
    record.extend(20u32.to_be_bytes());
    extended.splice(216..216, record);
    let size = extended.len() as u32;
    extended[..4].copy_from_slice(&size.to_be_bytes());
    assert!(super::decode_approved(&wrapped(&extended), || true, |_| true).is_ok());
    for key in [b"A2B0", b"D2B0", b"B2D0", b"B2A1"] {
        extended[216..220].copy_from_slice(key);
        assert!(super::decode_approved(&wrapped(&extended), || true, |_| true).is_err());
    }
}

fn ramp_profile(total: usize) -> Vec<u8> {
    let mut icc = linear_rgb();
    let ramp = (total - icc.len()) / 2;
    let at = icc.len() - 4;
    icc[..4].copy_from_slice(&(total as u32).to_be_bytes());
    icc[212..216].copy_from_slice(&((12 + 2 * ramp) as u32).to_be_bytes());
    icc[at..].copy_from_slice(&(ramp as u32).to_be_bytes());
    for i in 0..ramp {
        icc.extend(((65535u64 * i as u64 / (ramp - 1) as u64) as u16).to_be_bytes());
    }
    assert_eq!(icc.len(), total);
    assert!(super::profile::compile(&icc).is_some());
    icc
}

// A valid blue sampled ramp ending exactly at the profile boundary.
#[test]
fn assembled_icc_limit() {
    for (total, parts, allowed) in [(131072, 8, true), (131076, 8, false), (131072, 9, false)] {
        let icc = ramp_profile(total);
        let chunks: Vec<_> = (0..parts)
            .map(|i| {
                chunk(
                    (i + 1) as u8,
                    parts as u8,
                    &icc[i * total / parts..(i + 1) * total / parts],
                )
            })
            .collect();
        let app: Vec<_> = chunks.iter().map(|c| (0xe2, c.as_slice())).collect();
        let data = build(8, 8, true, false, &app, false);
        let mut seen = false;
        let result = super::decode_approved(
            &data,
            || true,
            |p| {
                seen = true;
                p == icc
            },
        );
        assert_eq!(seen, allowed);
        assert_eq!(result.is_ok(), allowed);
    }
}

#[test]
fn no_approval_before_terminal_eoi() {
    let mut data = wrapped(&linear_rgb());
    data.push(0);
    assert!(super::decode_approved(&data, || true, |_| panic!()).is_err());
    data.truncate(data.len() - 3);
    assert!(super::decode_approved(&data, || true, |_| panic!()).is_err());
}

fn rgb_profile(version: u8, intent: u8, curve: &[u8]) -> Vec<u8> {
    let mut data = linear_rgb();
    data[8] = version;
    data[67] = intent;
    data.truncate(296);
    for pos in [184, 196, 208] {
        data[pos..pos + 4].copy_from_slice(&296u32.to_be_bytes());
        data[pos + 4..pos + 8].copy_from_slice(&(curve.len() as u32).to_be_bytes());
    }
    data.extend(curve);
    while data.len() % 4 != 0 {
        data.push(0);
    }
    let size = data.len() as u32;
    data[..4].copy_from_slice(&size.to_be_bytes());
    data
}

#[test]
fn shared_response_curves() {
    // The three colorants share one immutable tone curve. Exercise an
    // exact alias and leave partially overlapping payloads disallowed.
    let mut sampled = b"curv\0\0\0\0".to_vec();
    sampled.extend(1024u32.to_be_bytes());
    for i in 0..1024 {
        let linear = (f64::from(i) / 1023.0).powf(2.2);
        sampled.extend(((linear * 65535.0).round() as u16).to_be_bytes());
    }
    let mut gamma = b"curv\0\0\0\0".to_vec();
    gamma.extend(1u32.to_be_bytes());
    gamma.extend(563u16.to_be_bytes());
    let mut piecewise = b"para\0\0\0\0\0\x03\0\0".to_vec();
    for v in [2.4f64, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045] {
        piecewise.extend(((v * 65536.).round() as i32).to_be_bytes());
    }
    for intent in [0, 1] {
        for (version, curve, expected) in
            [(2, &sampled, 129u8), (2, &gamma, 129), (4, &piecewise, 128)]
        {
            let profile = rgb_profile(version, intent, curve);
            let (w, h, pixels) =
                super::decode_approved(&wrapped(&profile), || true, |p| p == profile).unwrap();
            assert_eq!(pixels, vec![expected; w * h * 3]);
        }
    }
    // Descending samples, zero gamma, unsupported parametric curve.
    sampled[512..514].copy_from_slice(&0u16.to_be_bytes());
    gamma[12..14].copy_from_slice(&0u16.to_be_bytes());
    piecewise[8..10].copy_from_slice(&5u16.to_be_bytes());
    for (version, curve) in [(2, &sampled), (2, &gamma), (4, &piecewise)] {
        let profile = rgb_profile(version, 0, curve);
        assert!(super::decode_approved(&wrapped(&profile), || true, |_| true).is_err());
    }
}

fn annotated(little: bool, text: u8) -> Vec<u8> {
    let short = |v: u16| {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let long = |v: u32| {
        if little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let tags = [
        0x10d, 0x10e, 0x10f, 0x110, 0x112, 0x11a, 0x11b, 0x11d, 0x128, 0x131, 0x132, 0x13b, 0x13c,
        0x8298,
    ];
    let mut body = b"Exif\0\0".to_vec();
    body.extend(if little { *b"II" } else { *b"MM" });
    body.extend(short(42));
    body.extend(long(8));
    body.extend(short(tags.len() as u16));
    let mut payload = Vec::<u8>::new();
    for tag in tags {
        body.extend(short(tag));
        let (kind, n, value) = match tag {
            0x112 | 0x128 => (3, 1, [short(1), short(0)].concat()),
            0x11a | 0x11b => (5, 1, [long(72), long(1)].concat()),
            0x132 => (2, 20, b"2026:01:01 00:00:00\0".to_vec()),
            0x131 => (2, 3, vec![text, text, 0, 0]),
            _ => (2, 6, vec![text, text, text, text, text, 0]),
        };
        body.extend(short(kind));
        body.extend(long(n));
        if value.len() <= 4 {
            body.extend(value);
        } else {
            body.extend(long((14 + 12 * tags.len() + payload.len()) as u32));
            payload.extend(value);
        }
    }
    body.extend(long(0));
    body.extend(payload);
    body
}

#[test]
fn exif_annotations() {
    let decode_body =
        |body: &[u8]| super::decode(&build(13, 11, true, true, &[(0xe1, body)], false), || true);
    let want = super::decode(&build(13, 11, true, true, &[], false), || true).unwrap();
    for little in [true, false] {
        for text in [b'A', b'B'] {
            assert_eq!(decode_body(&annotated(little, text)), Ok(want.clone()));
        }
    }
    let image = annotated(true, b'A');
    let pos = |i: usize| 16 + 12 * i;
    for (at, bytes) in [
        (10, &[0xff; 4][..]),
        (14, &[33, 0]),
        (pos(0), &[0x01, 0x01]),
        (pos(0) + 2, &[4, 0]),
        (pos(0) + 4, &[0xff; 4]),
        (pos(0) + 8, &[8, 0, 0, 0]),
        (pos(0) + 8, &[0xff; 4]),
        (pos(1), &[0x0d, 0x01]),
        (pos(1) + 8, &[182, 0, 0, 0]),
        (pos(4) + 8, &[6, 0]),
        (pos(4) + 2, &[4, 0]),
        (pos(4) + 4, &[2, 0, 0, 0]),
        (pos(4) + 10, &[1, 0]),
        (pos(13), &[0x69, 0x87]),
        (pos(14), &[8, 0, 0, 0]),
    ] {
        let mut bad = image.clone();
        bad[at..at + bytes.len()].copy_from_slice(bytes);
        assert!(decode_body(&bad).is_err(), "{at}");
    }
    for end in 0..image.len() {
        assert!(decode_body(&image[..end]).is_err(), "{end}");
    }
    let mut extra = image;
    extra.push(1);
    assert!(decode_body(&extra).is_err());
}

// A generated little-endian metadata graph with a small thumbnail,
// in contrast to the color primary image. No photographic material.
fn nested(icc: &[u8], extended: bool) -> Vec<u8> {
    let mut t = b"II*\0\x08\0\0\0".to_vec();
    fn table(t: &mut Vec<u8>, fields: &[(u16, u16, u32, u32)]) -> usize {
        let at = t.len();
        t.extend((fields.len() as u16).to_le_bytes());
        for &(tag, kind, n, v) in fields {
            t.extend(tag.to_le_bytes());
            t.extend(kind.to_le_bytes());
            t.extend(n.to_le_bytes());
            t.extend(v.to_le_bytes());
        }
        t.extend(0u32.to_le_bytes());
        at
    }
    fn point(t: &mut Vec<u8>, p: usize, v: &[u8]) {
        if t.len() % 2 != 0 {
            t.push(0);
        }
        let at = t.len() as u32;
        t[p..p + 4].copy_from_slice(&at.to_le_bytes());
        t.extend(v);
    }
    let thumbnail = if extended {
        build(8, 8, true, false, &[], false)
    } else {
        basic()
    };
    let ifd0 = table(
        &mut t,
        &[
            (0xfe, 4, 1, 0),
            (0x10f, 2, 3, 0x4141),
            (0x110, 2, 19, 0),
            (0x112, 3, 1, 1),
            (0x118, 2, 6, 0),
            (0x119, 2, 12, 0),
            (0x11a, 5, 1, 0),
            (0x11b, 5, 1, 0),
            (0x11d, 2, 11, 0),
            (0x128, 3, 1, 2),
            (0x131, 2, 13, 0),
            (0x132, 2, 20, 0),
            (0x8769, 4, 1, 0),
            (0x8773, 7, icc.len() as u32, 0),
        ],
    );
    let (exif, ifd1) = if extended {
        let child = table(&mut t, &[(0x9004, 2, 20, 0)]);
        let small = table(
            &mut t,
            &[
                (0x100, 4, 1, 8),
                (0x101, 4, 1, 8),
                (0x102, 3, 3, 0),
                (0x103, 3, 1, 6),
                (0x106, 3, 1, 6),
                (0x115, 3, 1, 3),
                (0x201, 4, 1, 0),
                (0x202, 4, 1, thumbnail.len() as u32),
            ],
        );
        (child, small)
    } else {
        let exif = table(
            &mut t,
            &[
                (0x9000, 7, 4, 0x30333230),
                (0xa001, 3, 1, 65535),
                (0xa002, 4, 1, 19),
                (0xa003, 3, 1, 13),
            ],
        );
        let ifd1 = table(
            &mut t,
            &[
                (0x103, 3, 1, 6),
                (0x201, 4, 1, 0),
                (0x202, 4, 1, thumbnail.len() as u32),
            ],
        );
        (exif, ifd1)
    };
    let pos = |i: usize| ifd0 + 10 + 12 * i;
    t[pos(12)..pos(12) + 4].copy_from_slice(&(exif as u32).to_le_bytes());
    t[exif - 4..exif].copy_from_slice(&(ifd1 as u32).to_le_bytes());
    for (index, n) in [(2, 19), (4, 6), (5, 12), (8, 11), (10, 13)] {
        let mut value = vec![b'X'; n];
        value[n - 1] = 0;
        point(&mut t, pos(index), &value);
    }
    point(&mut t, pos(11), b"2026:01:01 00:00:00\0");
    for k in [6, 7] {
        point(&mut t, pos(k), &[72, 0, 0, 0, 1, 0, 0, 0]);
    }
    point(&mut t, pos(13), icc);
    if extended {
        point(&mut t, exif + 10, b"2026:02:02 00:00:00\0");
        point(&mut t, ifd1 + 34, &[8, 0, 8, 0, 8, 0]);
        point(&mut t, ifd1 + 82, &thumbnail);
    } else {
        point(&mut t, ifd1 + 22, &thumbnail);
    }
    [b"Exif\0\0".as_slice(), &t].concat()
}

#[test]
fn disjoint_directories_and_matching_profiles() {
    let icc = ramp_profile(3144);
    let exif = nested(&icc, false);
    let make = |body: &[u8], profile: &[u8]| {
        build(
            19,
            13,
            true,
            true,
            &[(0xe1, body), (0xe2, &chunk(1, 1, profile))],
            false,
        )
    };
    let source = make(&exif, &icc);
    let mut calls = 0;
    let result = super::decode_approved(
        &source,
        || true,
        |p| {
            calls += 1;
            p == icc
        },
    )
    .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(
        result,
        super::decode_approved(&wrapped(&icc), || true, |p| p == icc).unwrap()
    );
    assert_eq!(result.2, vec![188; 19 * 13 * 3]);
    assert!(super::decode(&source, || true).is_err());
    assert!(super::decode_approved(&source, || true, |_| false).is_err());
    let mut other = icc.clone();
    other[9] = 1;
    assert!(super::profile::compile(&other).is_some());
    let reject =
        |jpeg: &[u8]| assert!(super::decode_approved(jpeg, || true, |_| panic!()).is_err());
    reject(&make(&exif, &other));
    reject(&build(19, 13, true, true, &[(0xe1, &exif)], false));
    let root = |i: usize| 6 + 8 + 10 + 12 * i;
    let child = 6 + 182;
    let next = child + 54;
    for (at, value) in [
        (root(0), 1u32),
        (root(12), 8),
        (root(12), u32::MAX),
        (root(13), 182),
        (child - 4, 182),
        (child + 22, 1),
        (child + 34, 20),
        (child + 46, 14),
        (next - 4, 8),
        (next + 10, 1),
        (next + 22, 8),
        (next + 34, u32::MAX),
        (next + 38, 8),
    ] {
        let mut bad = exif.clone();
        bad[at..at + 4].copy_from_slice(&value.to_le_bytes());
        reject(&make(&bad, &icc));
    }
    let mut bad = exif.clone();
    *bad.last_mut().unwrap() = 0;
    reject(&make(&bad, &icc));
    for end in [0, 8, 182, child + 4, next, next + 36, exif.len() - 1] {
        reject(&make(&exif[..end], &icc));
    }
}

#[test]
fn nested_date_and_preview() {
    let icc = ramp_profile(3144);
    let mut app1 = nested(&icc, true);
    let decode = |meta: &[u8]| {
        let jpeg = build(
            19,
            13,
            true,
            false,
            &[(0xe2, &chunk(1, 1, &icc)), (0xe1, meta)],
            false,
        );
        super::decode_approved(&jpeg, || true, |p| p == icc)
    };
    let expected = (19, 13, vec![188; 19 * 13 * 3]);
    assert_eq!(decode(&app1).unwrap(), expected);
    // IFD0 at 8, date-only directory at 182, thumbnail directory at 200.
    // Exactly three odd-length variable annotations receive one pad byte.
    for at in [
        6 + 302 + 19,
        6 + 302 + 20 + 6 + 12 + 11,
        6 + 302 + 20 + 6 + 12 + 12 + 13,
    ] {
        assert_eq!(app1[at], 0);
        app1[at] = 91;
    }
    assert_eq!(decode(&app1).unwrap(), expected);
    // The preview's claimed width cannot size the actual output.
    app1[216..220].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(decode(&app1).unwrap(), expected);
    // Its sample specification must still be in-bounds and disjoint.
    app1[240..244].copy_from_slice(&182u32.to_le_bytes());
    assert!(decode(&app1).is_err());
}

#[test]
fn exact_v2_tail() {
    let mut eligible = ramp_profile(6922);
    eligible[8] = 2;
    let input = wrapped(&eligible);
    assert!(super::decode(&input, || true).is_err());
    assert!(super::decode_approved(&input, || true, |_| false).is_err());
    let ok = super::decode_approved(&input, || true, |p| p == eligible).unwrap();
    assert_eq!(ok.2, vec![188; 19 * 13 * 3]);
    let reject = |bytes: &[u8]| {
        assert!(super::decode_approved(&wrapped(bytes), || true, |_| panic!()).is_err())
    };
    let mut v4 = eligible.clone();
    v4[8] = 4;
    assert!(super::profile::compile(&v4).is_some());
    reject(&v4);
    let mut unclaimed = ramp_profile(6920);
    unclaimed[8] = 2;
    unclaimed.extend([0, 0]);
    unclaimed[..4].copy_from_slice(&6922u32.to_be_bytes());
    assert!(super::profile::compile(&unclaimed).is_some());
    reject(&unclaimed);
    reject(&eligible[..6921]);
    for (at, value) in [
        (128, 129u32),
        (128, 7_000),
        (208, 321),
        (208, u32::MAX),
        (212, u32::MAX),
    ] {
        let mut bad = eligible.clone();
        bad[at..at + 4].copy_from_slice(&value.to_be_bytes());
        reject(&bad);
    }
}

// One primary orientation plus a pointer to the sole Exif component hint.
// A three-channel declaration must agree with both the frame and JFIF.
#[test]
fn exif_components_match_frame() {
    let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x02\0".to_vec();
    exif.extend(b"\x12\x01\x03\0\x01\0\0\0\x01\0\0\0");
    exif.extend(b"\x69\x87\x04\0\x01\0\0\0\x26\0\0\0\0\0\0\0");
    exif.extend(b"\x01\0\x01\x91\x07\0\x04\0\0\0");
    for codes in [
        [1, 2, 3, 0],
        [4, 5, 6, 0],
        [1, 3, 2, 0],
        [1, 2, 3, 255],
        [1, 0, 0, 0],
        [0; 4],
    ] {
        let payload = [exif.as_slice(), &codes, &[0; 4]].concat();
        for color in [false, true] {
            let bytes = build(7, 5, color, false, &[(0xe1, &payload)], false);
            let actual = super::decode(&bytes, || true);
            if color && codes == [1, 2, 3, 0] {
                assert_eq!(actual, Ok((7, 5, vec![128; 7 * 5 * 3])));
            } else {
                assert_eq!(actual, Err("unavailable"), "{color} {codes:?}");
            }
        }
    }
}

fn parameterized(kind: u16, coefficients: &[f64]) -> bool {
    let mut curve = b"para\0\0\0\0".to_vec();
    curve.extend(kind.to_be_bytes());
    curve.extend([0, 0]);
    for x in coefficients {
        curve.extend(((x * 65536.).round() as i32).to_be_bytes());
    }
    let profile = rgb_profile(4, 0, &curve);
    let mut calls = 0;
    let result = super::decode_approved(
        &wrapped(&profile),
        || true,
        |v| {
            calls += 1;
            v == profile
        },
    );
    assert_eq!(calls, 1);
    result.is_ok()
}

#[test]
fn raw_parametric_range() {
    let unit = 1. / 65536.;
    assert!(parameterized(0, &[2.2]));
    assert!(parameterized(1, &[1., 1., 0.]));
    assert!(parameterized(2, &[1., 0.5, 0., 0.5]));
    assert!(parameterized(3, &[1., 1. + 4. * unit, 0., 1., 0.5]));
    assert!(parameterized(4, &[1., 1., 0., 1., 0.5, 0., 0.]));
    assert!(!parameterized(1, &[1., 1. + 5. * unit, 0.]));
    assert!(!parameterized(2, &[1., 1., 0., -5. * unit]));
    assert!(!parameterized(3, &[1., 1., 0., -1., 0.5]));
    assert!(!parameterized(4, &[1., 1., 0., 1., 0.5, 0., -0.1]));
}

#[test]
fn raw_parametric_join() {
    let unit = 1. / 65536.;
    // A drop at x=0.5 invisible to all 256 sampled values.
    assert!(parameterized(3, &[1., 1., 0., 1. + 8. * unit, 0.5]));
    assert!(!parameterized(3, &[1., 1., 0., 1. + 9. * unit, 0.5]));
    assert!(!parameterized(4, &[1., 1., 0., 1., 0.5, -0.001, 0.]));
    // A decreasing first segment, entirely between samples.
    assert!(!parameterized(4, &[1., 0.8, 0.1, -1., unit, 0., 0.1]));
    // Undefined power at the transition, before the next sample.
    assert!(!parameterized(3, &[2., 1., -0.501, 0., 0.5]));
    for d in [-unit, 1. + unit] {
        assert!(!parameterized(3, &[1., 1., 0., 1., d]));
    }
}

#[test]
fn cancel_output_packing() {
    let tag = chunk(1, 1, &profile());
    let image = build(128, 128, true, false, &[(0xe2, &tag)], false);
    let pixels = std::cell::Cell::new(0usize);
    let mut after_pixels = 0;
    let out = decode_with_profile(
        &image,
        || {
            if pixels.get() == 128 * 128 {
                after_pixels += 1;
            }
            after_pixels < 12
        },
        |_| {
            Some(|rgb| {
                pixels.set(pixels.get() + 1);
                rgb
            })
        },
    );
    assert_eq!(pixels.get(), 128 * 128);
    assert_eq!(after_pixels, 12);
    assert_eq!(out, Err("unavailable"));
}

// Put the physically last field first in the tag directory. Its four-byte
// aligned start is independent of the order of the seven matrix tags.
fn v2_ending(text: &[u8], suffix: &[u8]) -> Vec<u8> {
    let mut icc = linear_rgb();
    icc[8] = 2;
    icc[128..132].copy_from_slice(&8u32.to_be_bytes());
    for i in 0..7 {
        let at = 136 + i * 12;
        let offset = u32::from_be_bytes(icc[at..at + 4].try_into().unwrap()) + 12;
        icc[at..at + 4].copy_from_slice(&offset.to_be_bytes());
    }
    let mut tag = b"cprt".to_vec();
    tag.extend((icc.len() as u32 + 12).to_be_bytes());
    tag.extend((8 + text.len() as u32).to_be_bytes());
    icc.splice(132..132, tag);
    icc.extend(b"text\0\0\0\0");
    icc.extend(text);
    icc.extend(suffix);
    let size = icc.len() as u32;
    icc[..4].copy_from_slice(&size.to_be_bytes());
    icc
}

#[test]
fn legacy_profiles_are_exact_and_separate() {
    for text in [b"\0".as_slice(), b"A\0"] {
        let exact = v2_ending(text, &[7]);
        let jpeg = wrapped(&exact);
        reject(&jpeg);
        assert!(super::decode_approved(&jpeg, || true, |_| panic!()).is_err());
        let mut count = 0;
        let actual = super::decode_legacy_v2(
            &jpeg,
            || true,
            &exact,
            |v| {
                count += 1;
                v == exact
            },
        );
        assert_eq!(actual.unwrap(), (19, 13, vec![188; 19 * 13 * 3]));
        assert_eq!(count, 1);
        assert!(super::decode_legacy_v2(&jpeg, || true, &exact, |_| false).is_err());
        let mut different = exact.clone();
        for i in [9, exact.len() - 1] {
            different[i] ^= 1;
            assert!(super::decode_legacy_v2(&jpeg, || true, &different, |_| panic!()).is_err());
            different[i] ^= 1;
        }
        let changed = v2_ending(text, &[8]);
        assert!(
            super::decode_legacy_v2(&wrapped(&changed), || true, &exact, |_| panic!()).is_err()
        );
        assert!(
            super::decode_legacy_v2(&jpeg, || true, &exact[..exact.len() - 1], |_| panic!())
                .is_err()
        );
    }
}

#[test]
fn legacy_only_rejects_other_endings() {
    for icc in [
        v2_ending(b"\0", &[]),
        v2_ending(b"A\0", &[]),
        v2_ending(b"\0", &[0]),
        v2_ending(b"A\0", &[0]),
        v2_ending(b"\0", &[1, 2]),
        v2_ending(b"A\0", &[1, 2]),
        v2_ending(b"AB\0", &[1]),
        v2_ending(b"ABC\0", &[1]),
        v2_ending(b"A\0", &[1, 2, 3, 4, 5]),
        linear_rgb(),
    ] {
        assert!(super::profile::compile(&icc).is_some());
        assert!(super::decode_legacy_v2(&wrapped(&icc), || true, &icc, |_| panic!()).is_err());
    }
    let mut v4 = v2_ending(b"A\0", &[7]);
    v4[8] = 4;
    assert!(super::profile::compile(&v4).is_some());
    assert!(super::decode_legacy_v2(&wrapped(&v4), || true, &v4, |_| panic!()).is_err());
    let strict = v2_ending(b"A\0", &[]);
    assert!(super::decode_approved(&wrapped(&strict), || true, |v| v == strict).is_ok());
    assert!(super::decode_legacy_v2(&basic(), || true, &strict, |_| panic!()).is_err());
}

#[test]
fn legacy_approval_never_bypasses_decode_checks() {
    let exact = v2_ending(b"A\0", &[7]);
    let mut conflict = exact.clone();
    conflict[136..140].copy_from_slice(&228u32.to_be_bytes());
    assert!(
        super::decode_legacy_v2(&wrapped(&conflict), || true, &conflict, |_| panic!()).is_err()
    );
    let mut unsupported = exact.clone();
    unsupported[308..312].copy_from_slice(b"junk");
    assert!(
        super::decode_legacy_v2(&wrapped(&unsupported), || true, &unsupported, |_| true).is_err()
    );
    let mut trailing = wrapped(&exact);
    trailing.push(0);
    assert!(super::decode_legacy_v2(&trailing, || true, &exact, |_| panic!()).is_err());
    let current = std::cell::Cell::new(true);
    assert!(super::decode_legacy_v2(
        &wrapped(&exact),
        || current.get(),
        &exact,
        |_| {
            current.set(false);
            true
        }
    )
    .is_err());
    assert!(!current.get());
    assert!(super::decode_legacy_v2(&wrapped(&exact), || false, &exact, |_| panic!()).is_err());
}

#[test]
fn publisher_round_trip() {
    use crate::catalog::display::{prepare, sha256, Origin};
    let icc = linear_rgb();
    let encoded = &wrapped(&icc);
    let source = sha256(encoded);
    assert!(prepare(&"0".repeat(64), Origin::Embedded, encoded, |_| panic!()).is_err());
    assert!(
        prepare(&source, Origin::Embedded, encoded, |b| super::decode(
            b,
            || true
        ))
        .is_err()
    );
    assert!(prepare(&source, Origin::External, encoded, |b| {
        super::decode_approved(b, || true, |_| false)
    })
    .is_err());
    let allow = |profile: &[u8]| profile == icc;
    for origin in [Origin::Embedded, Origin::External] {
        let (art, pixels) = prepare(&source, origin, encoded, |b| {
            super::decode_approved(b, || true, allow)
        })
        .unwrap();
        assert!(art.origin == origin);
        assert_eq!(art.source, source);
        assert_eq!((art.width, art.height), (19, 13));
        assert_eq!(pixels, vec![188; 19 * 13 * 3]);
        assert_eq!(art.revision, sha256(&pixels));
        assert_ne!(art.revision, source);
    }
}
