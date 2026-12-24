//! Strict wire boundary shared by the scheme handler and the message delegate.
//! The WebKit objects never leave the main thread.
use crate::{
    codec,
    json::{self, object, Value},
    Result,
};
use std::io::{self, Read};

const BLOCK: u64 = 512 * 1024;
const MAX_ART: usize = 8 * 1024 * 1024;
const JS_MAX: u64 = (1 << 53) - 1;
pub(super) const MAX_BODY: usize = 65_535;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Source {
    Folder,
    Hosted,
}

impl Source {
    pub fn document(self) -> &'static str {
        match self {
            Self::Folder => "mpx://folder.mpx.invalid/",
            Self::Hosted => "mpx://mpx.invalid/",
        }
    }

    pub fn path(self, url: &str) -> Result<&str> {
        let path = url.strip_prefix(self.document()).ok_or("invalid")?;
        if path.len() > 192
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"./".contains(&b))
        {
            return Err("invalid");
        }
        Ok(path)
    }
}

#[derive(Debug)]
pub(super) enum Command {
    Api(Value),
    Rescan,
}

impl Command {
    pub fn parse(source: Source, body: &str) -> Result<Self> {
        if body == "/rescan" && source == Source::Folder {
            return Ok(Self::Rescan);
        }
        let payload = body.strip_prefix("/api\n").ok_or("invalid")?;
        if payload.len() > MAX_BODY {
            return Err("invalid");
        }
        let value = json::parse(payload)?;
        match value.get("op").and_then(Value::as_str) {
            Some("state" | "control" | "search" | "detail" | "lyrics" | "artist" | "organize") => {
                Ok(Self::Api(value))
            }
            _ => Err("invalid"),
        }
    }

    pub fn slow(&self) -> bool {
        match self {
            Self::Rescan => true,
            Self::Api(req) => {
                req.get("op").and_then(Value::as_str) == Some("detail")
                    && req.get("prepare").and_then(Value::as_bool) == Some(true)
            }
        }
    }
}

// Only the service's public error vocabulary may reach the page. Status 503
// makes the existing offline/recovery path run even if the transport is down.
pub(super) fn envelope(result: Result<Value>) -> String {
    match result {
        Ok(value) => object([("ok", true.into()), ("result", value)]),
        Err(error) => {
            let code = match error {
                "invalid" | "missing" | "range" | "changed" => error,
                _ => "unavailable",
            };
            object([("ok", false.into()), ("error", code.into())])
        }
    }
    .stringify()
}

fn hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn number(s: &str) -> Result<u64> {
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("range");
    }
    s.parse::<u64>().map_err(|_| "range")
}

fn media_size(s: &str) -> Result<u64> {
    let size = number(s)?;
    if size > JS_MAX || s.starts_with('0') {
        return Err("range");
    }
    Ok(size)
}

/// WebKit probes with short ranges, then requests the remaining bytes. A
/// single HTTP response can require many independent, bounded library reads.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) struct Span {
    pub start: u64,
    pub end: u64, // exclusive
    pub size: u64,
    pub partial: bool,
}

impl Span {
    pub fn parse(size: u64, range: Option<&str>) -> Result<Self> {
        if size == 0 || size > JS_MAX {
            return Err("range");
        }
        let (start, end) = match range {
            None => (0, size),
            Some(header) => {
                let (a, b) = header
                    .strip_prefix("bytes=")
                    .and_then(|r| r.split_once('-'))
                    .ok_or("range")?;
                if a.is_empty() {
                    (size.saturating_sub(number(b)?), size)
                } else {
                    (
                        number(a)?,
                        if b.is_empty() {
                            size
                        } else {
                            // Large end sentinels are valid. Clamp before
                            // adding one, even for the largest u64.
                            (size - 1).min(number(b)?) + 1
                        },
                    )
                }
            }
        };
        if start >= end {
            return Err("range");
        }
        Ok(Self {
            start,
            end,
            size,
            partial: range.is_some(),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Media {
    Cover {
        hash: String,
    },
    Audio {
        track: String,
        hash: String,
        size: u64,
        verify: bool,
    },
}

impl Media {
    pub fn parse(path: &str) -> Result<Self> {
        let mut parts = path.split('/');
        match (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) {
            // No independent preview digest is pinned by the catalog.
            // Both sizes must use the same verified, indexed image.
            (Some("art"), Some(hash), None | Some("small"), None, None, None) if hex(hash, 64) => {
                Ok(Self::Cover { hash: hash.into() })
            }
            (
                Some("audio"),
                Some(track),
                Some(hash),
                Some(len),
                tail @ (None | Some("verified")),
                None,
            ) if hex(track, 32) && hex(hash, 64) => Ok(Self::Audio {
                track: track.into(),
                hash: hash.into(),
                size: media_size(len)?,
                verify: tail.is_some(),
            }),
            _ => Err("invalid"),
        }
    }
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value.get(key).and_then(Value::as_str).ok_or("invalid")
}

fn binary(value: &Value, max: usize) -> Result<Vec<u8>> {
    let text = field(value, "data")?;
    if text.is_empty() || text.len() > max.div_ceil(3) * 4 {
        return Err("invalid");
    }
    let data = codec::unbase64(text)?;
    if data.is_empty() || data.len() > max {
        return Err("invalid");
    }
    Ok(data)
}

pub(super) fn cover(
    hash: &str,
    request: impl FnOnce(&Value) -> Result<Value>,
) -> Result<(String, Vec<u8>)> {
    let result = request(&object([
        ("op", "cover".into()),
        ("hash", hash.into()),
        ("preview", false.into()),
    ]))?;
    let mime = field(&result, "mime")?;
    if !matches!(mime, "image/jpeg" | "image/png") {
        return Err("invalid");
    }
    let bytes = binary(&result, MAX_ART)?;
    if codec::sha256(&bytes) != hash {
        return Err("changed");
    }
    if !(mime == "image/png" && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || mime == "image/jpeg" && bytes.starts_with(b"\xff\xd8\xff"))
    {
        return Err("invalid");
    }
    Ok((mime.into(), bytes))
}

/// As bytes reach the page, optionally feed the very same slices to the
/// streaming digest. Withhold the final chunk until the digest matches. A
/// cancelled request or mismatched version can never produce a complete Blob.
pub(super) fn audio(
    track: &str,
    hash: &str,
    span: Span,
    verify: bool,
    mut request: impl FnMut(&Value) -> Result<Value>,
    mut deliver: impl FnMut(&str, &[u8], bool) -> Result<()>,
) -> Result<()> {
    if verify && span.partial {
        return Err("range");
    }
    let mut offset = span.start;
    let mut mime = String::new();
    let mut first = true;
    let mut next = || {
        if offset >= span.end {
            return Ok(None);
        }
        // A short initial range limits time to first media data. Subsequent
        // reads and offline integrity checks keep the larger transfer size.
        let block = if first && !verify { 64 * 1024 } else { BLOCK };
        let count = block.min(span.end - offset);
        let value = request(&object([
            ("op", "read".into()),
            ("track", track.into()),
            ("sha256", hash.into()),
            ("offset", offset.into()),
            ("count", count.into()),
        ]))?;
        if value.get("size").and_then(Value::as_u64) != Some(span.size)
            || field(&value, "sha256")? != hash
        {
            return Err("changed");
        }
        let kind = field(&value, "mime")?;
        if !kind.strip_prefix("audio/").is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 32
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        }) || (!mime.is_empty() && mime != kind)
        {
            return Err("invalid");
        }
        let bytes = binary(&value, count as usize)?;
        if bytes.len() as u64 != count {
            return Err("changed");
        }
        if mime.is_empty() {
            mime.push_str(kind);
        }
        offset += count;
        if verify && offset == span.end {
            return Ok(Some(bytes));
        }
        deliver(&mime, &bytes, first)?;
        first = false;
        Ok(Some(bytes))
    };
    if verify {
        let mut stream = Blocks {
            next,
            buffer: io::Cursor::new(Vec::new()),
        };
        if codec::digest(&mut stream).map_err(|_| "unavailable")? != hash {
            return Err("changed");
        }
        // Blocks retains the last buffer at EOF. No separate copy is
        // necessary to delay this final delivery until verification.
        let last = stream.buffer.into_inner();
        deliver(&mime, &last, first)?;
    } else {
        while next()?.is_some() {}
    }
    Ok(())
}

struct Blocks<F> {
    next: F,
    buffer: io::Cursor<Vec<u8>>,
}

impl<F: FnMut() -> Result<Option<Vec<u8>>>> Read for Blocks<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = self.buffer.read(buf)?;
        if n != 0 {
            return Ok(n);
        }
        match (self.next)().map_err(io::Error::other)? {
            None => Ok(0),
            Some(bytes) => {
                self.buffer = io::Cursor::new(bytes);
                self.buffer.read(buf)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_and_routes_are_exact() {
        use Source::*;
        assert_eq!(Folder.path(Folder.document()), Ok(""));
        assert_eq!(Hosted.path("mpx://mpx.invalid/app.js"), Ok("app.js"));
        for bad in [
            Folder.document(),
            "https://mpx.invalid/",
            "mpx://mpx.invalid.evil/",
            "mpx://other@mpx.invalid/",
            "mpx://mpx.invalid:11/",
            "mpx://mpx.invalid/#a",
            "mpx://mpx.invalid/app.js?x",
            "mpx://mpx.invalid/%2e%2e",
            "mpx://mpx.invalid/\0",
        ] {
            assert!(Hosted.path(bad).is_err());
        }
        let key = "c".repeat(64);
        let track = "7".repeat(32);
        let path = format!("audio/{track}/{key}/12");
        assert_eq!(
            Media::parse(&format!("art/{key}/small")),
            Ok(Media::Cover { hash: key.clone() })
        );
        assert_eq!(
            Media::parse(&path),
            Ok(Media::Audio {
                track: track.clone(),
                hash: key.clone(),
                size: 12,
                verify: false
            })
        );
        assert!(matches!(
            Media::parse(&format!("{path}/verified")),
            Ok(Media::Audio { verify: true, .. })
        ));
        for s in [
            "art",
            "audio",
            "read",
            "file",
            "art/../app.js",
            "/art/",
            "art/abc/small",
            &format!("art/{key}/small/"),
            &format!("art/{}", key.to_uppercase()),
            &format!("{path}/extra"),
            &format!("{path}/verified/"),
            &format!("audio/{track}/{key}/00"),
            &format!("audio/{track}/{key}/0"),
            &format!("audio/{track}/{key}/9007199254740992"),
        ] {
            assert!(Media::parse(s).is_err());
        }
    }

    #[test]
    fn api_is_a_narrow_subset_and_rescan_is_folder_only() {
        use Source::*;
        assert!(Command::parse(Folder, "/rescan").unwrap().slow());
        assert!(Command::parse(Hosted, "/rescan").is_err());
        for op in [
            "control", "state", "detail", "search", "artist", "lyrics", "organize",
        ] {
            assert!(
                !Command::parse(Hosted, &format!("/api\n{{\"op\":\"{op}\"}}"))
                    .unwrap()
                    .slow()
            );
        }
        assert!(
            Command::parse(Folder, "/api\n{\"op\":\"detail\",\"prepare\":true}")
                .unwrap()
                .slow()
        );
        for body in [
            "",
            "{}",
            "[]",
            "null",
            r#"{"op":"read"}"#,
            r#"{"op":"cover"}"#,
            r#"{"op":"rescan"}"#,
            r#"{"op":"state","op":"read"}"#,
            r#"{"op":"control"}{}"#,
        ] {
            assert!(Command::parse(Folder, &format!("/api\n{body}")).is_err());
        }
        let body = format!("/api\n{{\"op\":\"state\"}}{}", " ".repeat(MAX_BODY));
        assert!(Command::parse(Folder, &body).is_err());
        assert_eq!(
            json::parse(&envelope(Ok(Value::Null))).unwrap(),
            object([("ok", true.into()), ("result", Value::Null)])
        );
        for (code, expected) in [
            ("changed", "changed"),
            ("range", "range"),
            ("unexpected", "unavailable"),
        ] {
            assert_eq!(
                json::parse(&envelope(Err(code))).unwrap(),
                object([("ok", false.into()), ("error", expected.into())])
            );
        }
    }

    #[test]
    fn organization_passes_nested_criteria_and_edit_preconditions_unchanged() {
        let data = r#"{"op":"organize","field":"grouping","limit":40,
            "filters":[{"field":"grouping","op":"is","value":"A"}],
            "edit":{"field":"custom_group","mode":"set","values":["µ","✓"],
                    "revision":"r1","total":85}}"#;
        let expected = json::parse(data).unwrap();
        let mut frame = format!("/api\n{data}{}", " ".repeat(MAX_BODY - data.len()));
        for source in [Source::Hosted, Source::Folder] {
            let Command::Api(payload) = Command::parse(source, &frame).unwrap() else {
                panic!()
            };
            assert_eq!(payload, expected);
        }
        frame.push(' ');
        assert!(Command::parse(Source::Folder, &frame).is_err());
    }

    #[test]
    fn range_and_boundary_arithmetic() {
        for (header, a, b) in [
            ("bytes=0-1", 0, 2),
            ("bytes=3-", 3, 10),
            ("bytes=9-999", 9, 10),
            ("bytes=0-0", 0, 1),
            ("bytes=-2", 8, 10),
            ("bytes=-90", 0, 10),
            ("bytes=2-9223372036854775807", 2, 10),
            ("bytes=1-18446744073709551615", 1, 10),
        ] {
            assert_eq!(
                Span::parse(10, Some(header)),
                Ok(Span {
                    start: a,
                    end: b,
                    size: 10,
                    partial: true
                })
            );
        }
        assert_eq!(
            Span::parse(10, None),
            Ok(Span {
                start: 0,
                end: 10,
                size: 10,
                partial: false
            })
        );
        for s in [
            "",
            "bytes=",
            "bytes=-",
            "bytes=-0",
            "bytes=-+3",
            "bytes=+0-1",
            "bytes=10-",
            "bytes=8-7",
            "bytes=0-4,6-7",
            "bytes=1--3",
            "bytes=18446744073709551615-",
            "bytes=0-18446744073709551616",
            "bytes=0-2\r\n",
            "bytes=0-2 ",
            "items=0-1",
        ] {
            assert!(Span::parse(10, Some(s)).is_err());
        }
        assert!(Span::parse(0, None).is_err());
        assert!(Span::parse(u64::MAX, None).is_err());
    }

    // Arbitrary bytes only. No files, decoder, sound output or live service.
    fn response(data: &[u8], size: u64, hash: &str, mime: &str) -> Value {
        object([
            ("size", size.into()),
            ("sha256", hash.into()),
            ("mime", mime.into()),
            ("data", codec::base64(data).into()),
        ])
    }

    #[test]
    fn full_and_small_artwork_are_content_addressed_and_mime_restricted() {
        let data = b"\x89PNG\r\n\x1a\nopaque";
        let hash = codec::sha256(data);
        let req = |request: &Value| {
            assert_eq!(request.get("preview"), Some(&Value::Bool(false)));
            Ok(response(data, data.len() as u64, &hash, "image/png"))
        };
        assert_eq!(cover(&hash, req), Ok(("image/png".into(), data.to_vec())));
        for suffix in ["", "/small"] {
            let Media::Cover { hash: expected } =
                Media::parse(&format!("art/{}{suffix}", "0".repeat(64))).unwrap()
            else {
                panic!()
            };
            assert_eq!(cover(&expected, req), Err("changed"));
        }
        assert_eq!(
            cover(&hash, |_| Ok(response(data, 4, &hash, "image/jpeg"))),
            Err("invalid")
        );
        assert_eq!(
            cover(&hash, |_| Ok(response(data, 4, &hash, "image/svg+xml"))),
            Err("invalid")
        );
        assert!(binary(&object([("data", "AAAA".into())]), 2).is_err());
        assert!(binary(&object([("data", "!@#$".into())]), 9).is_err());
    }

    #[test]
    fn partial_reads_use_pinned_identity_and_exact_lengths() {
        let track = "a".repeat(32);
        let data = b"0123456789";
        let hash = codec::sha256(data);
        let span = Span::parse(10, Some("bytes=4-6")).unwrap();
        let mut got = Vec::new();
        audio(
            &track,
            &hash,
            span,
            false,
            |req| {
                assert_eq!(
                    req,
                    &object([
                        ("op", "read".into()),
                        ("track", track.clone().into()),
                        ("sha256", hash.clone().into()),
                        ("offset", 4u64.into()),
                        ("count", 3u64.into())
                    ])
                );
                Ok(response(b"456", 10, &hash, "audio/mpeg"))
            },
            |mime, part, first| {
                assert!(first);
                assert_eq!(mime, "audio/mpeg");
                got.extend_from_slice(part);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(&got, b"456");
        for bad in [
            response(b"456", 10, "wrong", "audio/mpeg"),
            response(b"456", 11, &hash, "audio/mpeg"),
            response(b"45", 10, &hash, "audio/mpeg"),
            response(b"4567", 10, &hash, "audio/mpeg"),
            response(b"456", 10, &hash, "audio/mp3\n"),
            response(b"456", 10, &hash, "text/html"),
        ] {
            assert!(audio(
                &track,
                &hash,
                span,
                false,
                |_| Ok(bad.clone()),
                |_, _, _| panic!()
            )
            .is_err());
        }
        assert_eq!(
            audio(&track, &hash, span, true, |_| panic!(), |_, _, _| panic!()),
            Err("range")
        );
    }

    #[test]
    fn verified_stream_never_completes_with_a_bad_digest() {
        let data = vec![0x31; BLOCK as usize + 37];
        let span = Span::parse(data.len() as u64, None).unwrap();
        for valid in [false, true] {
            let hash = if valid {
                codec::sha256(&data)
            } else {
                "0".repeat(64)
            };
            let mut delivered = 0;
            let result = audio(
                &"e".repeat(32),
                &hash,
                span,
                true,
                |req| {
                    let n = req.get("count").unwrap().as_u64().unwrap() as usize;
                    let pos = req.get("offset").unwrap().as_u64().unwrap() as usize;
                    assert!(n <= BLOCK as usize);
                    Ok(response(
                        &data[pos..pos + n],
                        span.size,
                        &hash,
                        "audio/flac",
                    ))
                },
                |_, part, first| {
                    assert_eq!(first, delivered == 0);
                    assert_eq!(part, &data[delivered..delivered + part.len()]);
                    delivered += part.len();
                    Ok(())
                },
            );
            assert_eq!(result, if valid { Ok(()) } else { Err("changed") });
            assert_eq!(delivered, if valid { data.len() } else { BLOCK as usize });
        }
    }
}
