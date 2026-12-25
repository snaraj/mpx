//! Copy-only metadata edits. The caller owns both private files and must
//! discard the output on any error. Never open a location from a tag.
use crate::Result;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;

const BAD: &str = "invalid";
const IO: &str = "unavailable";
const MAX_TAG: usize = 16 << 20;
const MAX_BLOCKS: usize = 4096;
type Changes = BTreeMap<String, String>;

fn require(ok: bool) -> Result<()> {
    ok.then_some(()).ok_or(BAD)
}

fn validate(changes: &Changes) -> Result<()> {
    require(changes.len() <= 9)?;
    for (key, value) in changes {
        require(matches!(
            key.as_str(),
            "title"
                | "artist"
                | "album"
                | "albumartist"
                | "genre"
                | "date"
                | "tracknumber"
                | "discnumber"
                | "composer"
        ))?;
        require(
            value.len() <= 2048
                && !value.chars().any(char::is_control)
                && !value.starts_with('\u{feff}')
                && !value.trim().is_empty(),
        )?;
    }
    Ok(())
}

fn read(input: &mut impl Read, bytes: &mut [u8]) -> Result<()> {
    input.read_exact(bytes).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            BAD
        } else {
            IO
        }
    })
}

fn take<'a>(source: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, tail) = source.split_at_checked(n).ok_or(BAD)?;
    *source = tail;
    Ok(head)
}

fn word(source: &mut &[u8]) -> Result<[u8; 4]> {
    take(source, 4)?.try_into().map_err(|_| BAD)
}

// Plan one contiguous replacement before writing. Even large picture blocks,
// padding and the entire audio payload can stay outside the FLAC edit buffer.
struct Patch {
    start: u64,
    end: u64,
    bytes: Vec<u8>,
}

fn comment_string<'a>(src: &mut &'a [u8]) -> Result<&'a str> {
    let size = u32::from_le_bytes(word(src)?) as usize;
    std::str::from_utf8(take(src, size)?).map_err(|_| BAD)
}

fn comments(mut src: &[u8], changes: &Changes, last: bool) -> Result<Vec<u8>> {
    let vendor = comment_string(&mut src)?;
    let n = u32::from_le_bytes(word(&mut src)?);
    require(n <= 8192)?;
    let mut out = vec![0; 4];
    out.extend((vendor.len() as u32).to_le_bytes());
    out.extend(vendor.as_bytes());
    let count_at = out.len();
    out.extend([0; 4]);
    let mut count = 0u32;
    let mut text = 0usize;
    let mut append = |s: &str| -> Result<()> {
        text += s.len() - 1; // probe counts key and value without the '='
        count += 1;
        require(text <= 2 << 20 && count <= 8192 && out.len() + s.len() + 4 < MAX_TAG + 4)?;
        out.extend((s.len() as u32).to_le_bytes());
        out.extend(s.as_bytes());
        Ok(())
    };
    let mut remaining = changes.clone();
    for _ in 0..n {
        let entry = comment_string(&mut src)?;
        let (key, _) = entry.split_once('=').ok_or(BAD)?;
        require(
            !key.is_empty() && key.len() <= 256 && key.bytes().all(|b| (32..=125).contains(&b)),
        )?;
        // These are the same existing field aliases exposed by intake.
        // Accepted edit keys themselves are always canonical.
        let key = key.to_ascii_lowercase();
        let field = match key.as_str() {
            "album_artist" | "album artist" => "albumartist",
            "track" => "tracknumber",
            "disc" => "discnumber",
            "year" => "date",
            other => other,
        };
        if let Some(value) = remaining.remove(field) {
            // Change the first value shown in the editor. Preserve the
            // original key spelling and every additional credit in order.
            append(&format!("{}={value}", entry.split_once('=').ok_or(BAD)?.0))?;
        } else {
            append(entry)?;
        }
    }
    require(src.is_empty())?;
    for (key, value) in remaining {
        append(&format!("{}={value}", key.to_ascii_uppercase()))?;
    }
    out[count_at..count_at + 4].copy_from_slice(&count.to_le_bytes());
    let length = out.len() - 4;
    require(length < MAX_TAG)?;
    out[..4].copy_from_slice(&(length as u32).to_be_bytes());
    out[0] = 4 | if last { 128 } else { 0 };
    Ok(out)
}

fn flac(input: &mut (impl Read + Seek), size: u64, changes: &Changes) -> Result<Patch> {
    let mut first = [0; 42];
    read(input, &mut first)?;
    require(&first[..4] == b"fLaC" && first[4] & 127 == 0 && first[5..8] == [0, 0, 34])?;
    let only = first[4] & 128 != 0;
    let mut last = only;
    let mut pos = 42u64;
    let mut blocks = 1;
    let mut patch = None;
    while !last {
        blocks += 1;
        require(blocks <= MAX_BLOCKS)?;
        let mut h = [0; 4];
        read(input, &mut h)?;
        last = h[0] & 128 != 0;
        let len = (u32::from_be_bytes(h) & 0xff_ffff) as usize;
        let end = pos + 4 + len as u64;
        require(end <= size && end <= 64 << 20)?;
        match h[0] & 127 {
            0 | 127 => return Err(BAD),
            1 => {
                let mut buf = [0; 8192];
                let mut left = len;
                while left != 0 {
                    let n = left.min(buf.len());
                    read(input, &mut buf[..n])?;
                    require(buf[..n].iter().all(|&b| b == 0))?;
                    left -= n;
                }
            }
            4 => {
                require(patch.is_none())?;
                let mut raw = vec![0; len];
                read(input, &mut raw)?;
                patch = Some(Patch {
                    start: pos,
                    end,
                    bytes: comments(&raw, changes, last)?,
                });
            }
            _ => {
                input.seek(SeekFrom::Start(end)).map_err(|_| IO)?;
            }
        }
        pos = end;
    }
    let mut sync = [0; 2];
    read(input, &mut sync)?;
    require(size >= pos + 8 && sync[0] == 0xff && sync[1] & 0xfe == 0xf8)?;
    if let Some(patch) = patch {
        return Ok(patch);
    }
    // Insert immediately after STREAMINFO. Only its last-block bit can change.
    require(blocks < MAX_BLOCKS)?;
    let mut bytes = first[4..].to_vec();
    bytes[0] = 0;
    bytes.extend(comments(b"\x03\0\0\0MPX\0\0\0\0", changes, only)?);
    Ok(Patch {
        start: 4,
        end: 42,
        bytes,
    })
}

fn synchsafe(bytes: [u8; 4]) -> Result<usize> {
    require(bytes.iter().all(|&b| b < 128))?;
    Ok(bytes.iter().fold(0, |n, &b| n * 128 + b as usize))
}

fn packed(n: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|shift| ((n >> shift) & 127) as u8)
}

const FIELDS: [(&str, &[u8; 4]); 8] = [
    ("title", b"TIT2"),
    ("artist", b"TPE1"),
    ("album", b"TALB"),
    ("albumartist", b"TPE2"),
    ("genre", b"TCON"),
    ("tracknumber", b"TRCK"),
    ("discnumber", b"TPOS"),
    ("composer", b"TCOM"),
];

fn text(out: &mut Vec<u8>, version: u8, id: &[u8; 4], value: &str) {
    out.extend(id);
    if version == 3 {
        let len = 3 + value.encode_utf16().count() * 2;
        out.extend((len as u32).to_be_bytes());
        out.extend([0, 0, 1, 0xff, 0xfe]);
        out.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
    } else {
        out.extend(packed(value.len() + 1));
        out.extend([0, 0, 3]);
        out.extend(value.as_bytes());
    }
}

// Keep v2.3 dates representable without silently discarding month or day.
fn date(out: &mut Vec<u8>, version: u8, value: &str) -> Result<usize> {
    let bytes = value.as_bytes();
    require(
        matches!(bytes.len(), 4 | 7 | 10)
            && bytes.iter().enumerate().all(|(i, b)| {
                if i == 4 || i == 7 {
                    *b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            }),
    )?;
    let year = value[..4].parse::<u32>().map_err(|_| BAD)?;
    require(year != 0)?;
    if bytes.len() >= 7 {
        let month = value[5..7].parse::<usize>().map_err(|_| BAD)?;
        require((1..=12).contains(&month))?;
        if bytes.len() == 10 {
            let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
            let days = [
                31,
                if leap { 29 } else { 28 },
                31,
                30,
                31,
                30,
                31,
                31,
                30,
                31,
                30,
                31,
            ];
            require((1..=days[month - 1]).contains(&value[8..].parse::<u32>().map_err(|_| BAD)?))?;
        }
    }
    if version == 4 {
        text(out, version, b"TDRC", value);
    } else {
        require(bytes.len() != 7)?;
        text(out, version, b"TYER", &value[..4]);
        if bytes.len() == 10 {
            text(
                out,
                version,
                b"TDAT",
                &format!("{}{}", &value[8..], &value[5..7]),
            );
            return Ok(2);
        }
    }
    Ok(1)
}

fn frames(mut src: &[u8], version: u8, changes: &Changes) -> Result<Vec<u8>> {
    let mut out = b"ID3\0\0\0\0\0\0\0".to_vec();
    out[3] = version;
    let mut count = 0;
    for (field, id) in FIELDS {
        if let Some(value) = changes.get(field) {
            text(&mut out, version, id, value);
            count += 1;
        }
    }
    if let Some(value) = changes.get("date") {
        count += date(&mut out, version, value)?;
    }
    let mut scanned = 0;
    while !src.is_empty() && src[0] != 0 {
        scanned += 1;
        require(scanned <= MAX_BLOCKS)?;
        let original = src;
        let id = word(&mut src)?;
        require(
            id.iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
        )?;
        let size = word(&mut src)?;
        let len = if version == 3 {
            u32::from_be_bytes(size) as usize
        } else {
            synchsafe(size)?
        };
        require(len > 0 && take(&mut src, 2)? == [0, 0])?;
        let body = take(&mut src, len)?;
        // Do not move chapter offsets, indexes or signatures we cannot update.
        require(!matches!(
            &id,
            b"CHAP" | b"CTOC" | b"ASPI" | b"SEEK" | b"SIGN" | b"RBUF"
        ))?;
        if id[0] == b'T' || matches!(&id, b"COMM" | b"USLT" | b"APIC") {
            require(body[0] <= if version == 3 { 1 } else { 3 })?;
        }
        if &id == b"APIC" {
            let mime = body[1..].iter().position(|&b| b == 0).ok_or(BAD)?;
            let description = body.get(mime + 3..).ok_or(BAD)?;
            let unit = if matches!(body[0], 1 | 2) { 2 } else { 1 };
            let end = description
                .chunks_exact(unit)
                .position(|s| s.iter().all(|&b| b == 0))
                .ok_or(BAD)?;
            require((end + 1) * unit < description.len())?;
        }
        let replace = match &id {
            b"TYER" | b"TDRC" | b"TDAT" => changes.contains_key("date"),
            b"TIME" | b"TRDA" if changes.contains_key("date") => return Err(BAD),
            _ => FIELDS
                .iter()
                .any(|(field, name)| **name == id && changes.contains_key(*field)),
        };
        if !replace {
            out.extend(&original[..10 + len]);
            count += 1;
        }
    }
    require(count > 0 && count + usize::from(!src.is_empty()) <= MAX_BLOCKS)?;
    require(src.iter().all(|&b| b == 0))?;
    out.extend(src);
    let len = out.len() - 10;
    require(len <= MAX_TAG)?;
    out[6..10].copy_from_slice(&packed(len));
    Ok(out)
}

fn mp3(input: &mut impl Read, size: u64, changes: &Changes) -> Result<Patch> {
    let mut header = [0; 10];
    read(input, &mut header)?;
    let (version, end, raw) = if &header[..3] == b"ID3" {
        require(matches!(header[3], 3 | 4) && header[4..6] == [0, 0])?;
        let len = synchsafe(header[6..].try_into().map_err(|_| BAD)?)?;
        require(len <= MAX_TAG && 10 + (len as u64) < size)?;
        let mut raw = vec![0; len];
        read(input, &mut raw)?;
        read(input, &mut header[..2])?;
        (header[3], 10 + len as u64, raw)
    } else {
        (4, 0, Vec::new())
    };
    require(header[..2] == [0xff, 0xfb])?;
    Ok(Patch {
        start: 0,
        end,
        bytes: frames(&raw, version, changes)?,
    })
}

fn copy(
    input: &mut (impl Read + Seek),
    output: &mut impl Write,
    size: u64,
    patch: Patch,
) -> Result<()> {
    require(patch.start <= patch.end && patch.end <= size)?;
    let mut range = |output: &mut dyn Write, start: u64, length: u64| {
        input.seek(SeekFrom::Start(start)).map_err(|_| IO)?;
        let n = io::copy(&mut input.take(length), &mut *output).map_err(|_| IO)?;
        require(n == length)
    };
    range(output, 0, patch.start)?;
    output.write_all(&patch.bytes).map_err(|_| IO)?;
    range(output, patch.end, size - patch.end)
}

pub(super) fn rewrite(
    input: &mut File,
    output: &mut File,
    suffix: &str,
    changes: &Changes,
) -> Result<()> {
    let src = input.metadata().map_err(|_| IO)?;
    let dst = output.metadata().map_err(|_| IO)?;
    require(
        src.is_file()
            && dst.is_file()
            && dst.len() == 0
            && (src.dev(), src.ino()) != (dst.dev(), dst.ino()),
    )?;
    validate(changes)?;
    let patch = if changes.is_empty() {
        Patch {
            start: 0,
            end: 0,
            bytes: Vec::new(),
        }
    } else {
        require(matches!(suffix, ".flac" | ".mp3"))?;
        // Same bounded text, picture, STREAMINFO and MPEG checks as indexing.
        crate::probe::probe(input, suffix)?;
        input.rewind().map_err(|_| IO)?;
        match suffix {
            ".flac" => flac(input, src.len(), changes)?,
            _ => mp3(input, src.len(), changes)?,
        }
    };
    output.rewind().map_err(|_| IO)?;
    copy(input, output, src.len(), patch)?;
    let after = input.metadata().map_err(|_| IO)?;
    require(
        after.len() == src.len()
            && after.mtime() == src.mtime()
            && after.mtime_nsec() == src.mtime_nsec()
            && after.ctime() == src.ctime()
            && after.ctime_nsec() == src.ctime_nsec(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn edit(field: &str, value: &str) -> Changes {
        BTreeMap::from([(field.into(), value.into())])
    }

    // Metadata and opaque extents only. No audio decoder or playback endpoint.
    fn block(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut b = (payload.len() as u32).to_be_bytes().to_vec();
        b[0] = kind;
        b.extend(payload);
        b
    }

    fn raw_comments(values: &[&str]) -> Vec<u8> {
        let mut data = b"\x04\0\0\0Test".to_vec();
        data.extend((values.len() as u32).to_le_bytes());
        for name in values {
            data.extend((name.len() as u32).to_le_bytes());
            data.extend(name.as_bytes());
        }
        data
    }

    fn patched(bytes: &[u8], changes: &Changes) -> Result<Vec<u8>> {
        let mut src = Cursor::new(bytes);
        let n = bytes.len() as u64;
        let patch = if bytes.starts_with(b"fLaC") {
            flac(&mut src, n, changes)?
        } else {
            mp3(&mut src, n, changes)?
        };
        let mut out = vec![];
        copy(&mut src, &mut out, n, patch)?;
        Ok(out)
    }

    #[test]
    fn flac_preserves_vendor_repeats_opaque_blocks_and_tail() {
        let prefix = [
            b"fLaC".to_vec(),
            block(0, &[0; 34]),
            block(6, b"opaque image"),
        ]
        .concat();
        let suffix = [block(129, &[0; 56]), b"\xff\xf8opaque data".to_vec()].concat();
        let make = |values: &[&str]| {
            [
                prefix.clone(),
                block(4, &raw_comments(values)),
                suffix.clone(),
            ]
            .concat()
        };
        let before = make(&[
            "Title=A",
            "Artist=B",
            "artist=C",
            "X-ONE=a=b",
            "X-ONE=é",
            "TITLE=Z",
        ]);
        let after = patched(&before, &edit("title", "夜=α")).unwrap();
        assert_eq!(
            after,
            make(&[
                "Title=夜=α",
                "Artist=B",
                "artist=C",
                "X-ONE=a=b",
                "X-ONE=é",
                "TITLE=Z"
            ])
        );
        assert_eq!(
            patched(
                &make(&["Album Artist=A", "ALBUM_ARTIST=B", "ALBUMARTISTSORT=C"]),
                &edit("albumartist", "new")
            )
            .unwrap(),
            make(&["Album Artist=new", "ALBUM_ARTIST=B", "ALBUMARTISTSORT=C"])
        );
    }

    #[test]
    fn flac_inserts_comment_and_rejects_bad_boundaries() {
        let first = [b"fLaC".to_vec(), block(128, &[0; 34])].concat();
        let tail = b"\xff\xf8opaque";
        let changes = edit("artist", "A");
        let one = patched(&[&first[..], tail].concat(), &changes).unwrap();
        assert_eq!(one[4], 0);
        assert_eq!(one[42], 132);
        assert!(one.ends_with(tail));
        for n in 0..one.len() {
            assert!(patched(&one[..n], &changes).is_err());
        }
        let mut duplicate = one[..one.len() - tail.len()].to_vec();
        duplicate[42] = 4;
        duplicate.extend(&one[42..]);
        assert!(patched(&duplicate, &changes).is_err());
        for raw in [
            raw_comments(&["no separator"]),
            raw_comments(&["=value"]),
            b"\xff\xff\xff\xff".to_vec(),
            [raw_comments(&[]), vec![0]].concat(),
        ] {
            assert!(comments(&raw, &changes, true).is_err());
        }
    }

    fn id3(version: u8, data: &[u8]) -> Vec<u8> {
        let mut tag = b"ID3".to_vec();
        tag.extend([version, 0, 0]);
        tag.extend(packed(data.len()));
        tag.extend(data);
        tag.extend(b"\xff\xfbopaque");
        tag
    }

    #[test]
    fn id3_preserves_frames_and_uses_version_specific_lengths_and_text() {
        for v in [3, 4] {
            let mut old = vec![];
            text(&mut old, v, b"TIT2", "before");
            let other = b"PRIV\0\0\0\x04\0\0X\0abAPIC\0\0\0\x0c\0\0\0image/x\0\x03\0X\0\0\0";
            old.extend(other);
            let value = "é".repeat(90);
            let result = patched(&id3(v, &old), &edit("title", &value)).unwrap();
            assert_eq!(result[3], v);
            assert_eq!(&result[10..14], b"TIT2");
            let body = if v == 3 {
                [
                    vec![1, 0xff, 0xfe],
                    value.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                ]
                .concat()
            } else {
                [vec![3], value.into_bytes()].concat()
            };
            assert_eq!(
                &result[14..18],
                if v == 3 {
                    [0, 0, 0, 183]
                } else {
                    [0, 0, 1, 53]
                }
            );
            assert_eq!(&result[20..20 + body.len()], body);
            assert_eq!(
                &result[20 + body.len()..],
                [other.as_slice(), b"\xff\xfbopaque"].concat()
            );
            assert_eq!(
                synchsafe(result[6..10].try_into().unwrap()).unwrap(),
                result.len() - 18
            );
        }
    }

    #[test]
    fn id3_refuses_flags_bad_sizes_nonzero_padding_and_invalid_dates() {
        let change = edit("title", "after");
        let original = id3(4, b"TIT2\0\0\0\x02\0\0\x03X\0\0");
        for (i, v) in [
            (3, 2),
            (4, 1),
            (5, 128),
            (6, 128),
            (10, b'x'),
            (14, 128),
            (17, 40),
            (19, 1),
            (20, 4),
            (23, 1),
        ] {
            let mut bytes = original.clone();
            bytes[i] = v;
            assert!(patched(&bytes, &change).is_err());
        }
        for n in 0..26 {
            assert!(patched(&original[..n], &change).is_err());
        }
        let mut tag = vec![];
        assert_eq!(date(&mut tag, 3, "2024-02-29"), Ok(2));
        assert!(tag.starts_with(b"TYER") && tag.windows(4).any(|w| w == b"TDAT"));
        assert!(date(&mut tag, 3, "2025-02-29").is_err());
        assert!(date(&mut tag, 3, "2024-02").is_err());
        assert_eq!(date(&mut vec![], 4, "2024-02"), Ok(1));
    }

    #[test]
    fn exact_field_names_and_bounded_values() {
        for key in [
            "TITLE",
            "album_artist",
            "year",
            "track",
            "disc",
            "lyrics",
            "cover",
            "",
            "title=",
        ] {
            assert!(validate(&edit(key, "X")).is_err());
        }
        for value in [
            "",
            "X\0Y",
            "line\nbreak",
            "   ",
            "\u{feff}hidden",
            &"a".repeat(2049),
        ] {
            assert!(validate(&edit("title", value)).is_err());
        }
        assert!(validate(&edit("composer", "É")).is_ok());
    }
}
