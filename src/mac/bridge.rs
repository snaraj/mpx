//! Strict wire boundary shared by the scheme handler and the message delegate.
//! The WebKit objects never leave the main thread.
use crate::{
    codec,
    json::{self, object, Value},
    transport::Block,
    Result,
};
use std::time::{Duration, Instant};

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
    Intake(Value),
    Rescan,
}

impl Command {
    pub fn parse(source: Source, body: &str) -> Result<Self> {
        if body == "/rescan" && source == Source::Folder {
            return Ok(Self::Rescan);
        }
        if let Some(data) = body.strip_prefix("/intake\n") {
            if data.len() > MAX_BODY { return Err("invalid"); }
            let value = json::parse(data)?;
            return match value.get("action").and_then(Value::as_str) {
                Some("begin" | "chunk" | "inspect" | "cancel" | "commit") => Ok(Self::Intake(value)),
                _ => Err("invalid"),
            };
        }
        let payload = body.strip_prefix("/api\n").ok_or("invalid")?;
        if payload.len() > MAX_BODY {
            return Err("invalid");
        }
        let value = json::parse(payload)?;
        match value.get("op").and_then(Value::as_str) {
            Some(
                "state" | "control" | "search" | "previews" | "detail" | "lyrics" | "artist"
                | "organize" | "playlists",
            ) => Ok(Self::Api(value)),
            _ => Err("invalid"),
        }
    }

    pub fn slow(&self) -> bool {
        match self {
            Self::Rescan | Self::Intake(_) => true,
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
                "invalid" | "missing" | "range" | "changed" | "duplicate" | "busy" => error,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AudioMode {
    Stream,
    // The client verifies the full persisted recording before publication.
    Download,
    // WebKit playback fallback requires a complete natively verified response.
    Verified,
}

impl AudioMode {
    pub fn validate(self, span: Span) -> Result<()> {
        match self {
            Self::Download if !span.partial || span.end - span.start > BLOCK => Err("range"),
            Self::Verified if span.partial => Err("range"),
            _ => Ok(()),
        }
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
        mode: AudioMode,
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
            (Some("audio"), Some(track), Some(hash), Some(len), tail, None)
                if hex(track, 32) && hex(hash, 64) =>
            {
                Ok(Self::Audio {
                    track: track.into(),
                    hash: hash.into(),
                    size: media_size(len)?,
                    mode: match tail {
                        None => AudioMode::Stream,
                        Some("download") => AudioMode::Download,
                        Some("verified") => AudioMode::Verified,
                        _ => return Err("invalid"),
                    },
                })
            }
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

// WebKit provides backpressure through the synchronous delivery callback.
// Keep just one block live. A new range starts a new window, so a seek
// never inherits the preceding stream's large steady-state transfer.
struct Window(u64);

impl Window {
    fn new(start: u64, bulk: bool) -> Self {
        Self(if bulk {
            BLOCK
        } else if start == 0 {
            32 * 1024
        } else {
            16 * 1024
        })
    }

    fn observe(&mut self, elapsed: Duration) {
        // A single in-flight read pays the full round trip every time.
        // Double on success and skip steps if the previous service time
        // would drain more than that at stereo 24-bit / 192 kHz. Service
        // time includes transfer, so this is a sizing target, not an RTT
        // measurement. Never shrink on slow replies or jitter within a
        // range. Seeking starts over and cancellation interrupts the read.
        const TARGET_BYTES_PER_SEC: u128 = 192_000 * 2 * 3;
        let needed = (elapsed.as_nanos() * TARGET_BYTES_PER_SEC).div_ceil(1_000_000_000);
        self.0 = (self.0 * 2).clamp(64 * 1024, BLOCK);
        while self.0 < BLOCK && u128::from(self.0) < needed {
            self.0 *= 2;
        }
    }
}

/// Verify the same slices that are delivered. Never publish the last block
/// of a verified download until the complete digest has matched.
pub(super) fn audio(
    track: &str,
    hash: &str,
    span: Span,
    mode: AudioMode,
    mut request: impl FnMut(&Value) -> Result<Block>,
    mut deliver: impl FnMut(&str, &[u8], bool) -> Result<()>,
) -> Result<()> {
    mode.validate(span)?;
    let mut offset = span.start;
    let mut window = Window::new(offset, mode != AudioMode::Stream);
    let mut mime = String::new();
    let mut digest = (mode == AudioMode::Verified).then(codec::Sha256::new);
    while offset < span.end {
        let count = window.0.min(span.end - offset);
        let start = Instant::now();
        let block = request(&object([
            ("op", "read".into()),
            ("track", track.into()),
            ("sha256", hash.into()),
            ("offset", offset.into()),
            ("count", count.into()),
        ]))?;
        if block.size != span.size || block.hash != hash || block.bytes.len() as u64 != count {
            return Err("changed");
        }
        if !block.mime.strip_prefix("audio/").is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 32
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        }) || (!mime.is_empty() && mime != block.mime)
        {
            return Err("invalid");
        }
        let first = offset == span.start;
        if first {
            mime = block.mime;
        }
        window.observe(start.elapsed());
        offset += count;
        if let Some(hasher) = &mut digest {
            hasher.update(&block.bytes);
        }
        if offset == span.end && digest.take().is_some_and(|h| h.finish() != hash) {
            return Err("changed");
        }
        deliver(&mime, &block.bytes, first)?;
    }
    Ok(())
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
                mode: AudioMode::Stream
            })
        );
        assert!(matches!(
            Media::parse(&format!("{path}/verified")),
            Ok(Media::Audio {
                mode: AudioMode::Verified,
                ..
            })
        ));
        assert!(matches!(
            Media::parse(&format!("{path}/download")),
            Ok(Media::Audio {
                mode: AudioMode::Download,
                ..
            })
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
            &format!("{path}/download/"),
            &format!("{path}/download/verified"),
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
            "control",
            "state",
            "detail",
            "search",
            "artist",
            "lyrics",
            "organize",
            "playlists",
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
            ("duplicate", "duplicate"),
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

    fn block(data: &[u8], size: u64, hash: &str, mime: &str) -> Block {
        Block {
            bytes: data.to_vec(),
            size,
            hash: hash.into(),
            mime: mime.into(),
        }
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
            AudioMode::Stream,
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
                Ok(block(b"456", 10, &hash, "audio/mpeg"))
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
            block(b"456", 10, "wrong", "audio/mpeg"),
            block(b"456", 11, &hash, "audio/mpeg"),
            block(b"45", 10, &hash, "audio/mpeg"),
            block(b"4567", 10, &hash, "audio/mpeg"),
            block(b"456", 10, &hash, "audio/mp3\n"),
            block(b"456", 10, &hash, "text/html"),
        ] {
            assert!(audio(
                &track,
                &hash,
                span,
                AudioMode::Stream,
                |_| Ok(block(&bad.bytes, bad.size, &bad.hash, &bad.mime)),
                |_, _, _| panic!()
            )
            .is_err());
        }
        assert_eq!(
            audio(
                &track,
                &hash,
                span,
                AudioMode::Verified,
                |_| panic!(),
                |_, _, _| panic!()
            ),
            Err("range")
        );
    }

    #[test]
    fn offline_route_only_accepts_one_bounded_range() {
        for header in [None, Some("bytes=0-"), Some("bytes=0-524288")] {
            let span = Span::parse(BLOCK + 1, header).unwrap();
            assert_eq!(
                audio(
                    "id",
                    "hash",
                    span,
                    AudioMode::Download,
                    |_| panic!(),
                    |_, _, _| panic!()
                ),
                Err("range")
            );
        }
        let tail = Span::parse(BLOCK + 1, Some("bytes=524288-524288")).unwrap();
        assert!(AudioMode::Download.validate(tail).is_ok());
        assert_eq!(AudioMode::Verified.validate(tail), Err("range"));
    }

    #[test]
    fn window_grows_through_sustained_latency_and_never_flaps() {
        let mut window = Window::new(0, false);
        assert_eq!(window.0, 32 * 1024);
        for size in [64, 128, 256, 512, 512] {
            window.observe(Duration::from_millis(20));
            assert_eq!(window.0, size * 1024);
        }
        for (ms, second) in [(200, 256 * 1024), (450, 512 * 1024), (2000, BLOCK)] {
            let mut seek = Window::new(123, false);
            assert_eq!(seek.0, 16 * 1024);
            seek.observe(Duration::from_millis(ms));
            assert_eq!(seek.0, second);
            for _ in 0..32 {
                seek.observe(Duration::from_millis(ms));
                assert_eq!(seek.0, BLOCK);
            }
            for jitter in [401, 119, 500, 200, 399, 120, 3000, 0] {
                seek.observe(Duration::from_millis(jitter));
                assert_eq!(seek.0, BLOCK);
            }
        }
        let mut download = Window::new(0, true);
        download.observe(Duration::MAX);
        assert_eq!(download.0, BLOCK);
    }

    #[test]
    fn sustained_serial_reads_cover_high_resolution_pcm_rates() {
        // Model a fixed round trip plus the actual transfer time on a
        // 4 MiB/s link. Count startup in the average, with no parallelism.
        for (latency_ms, sample_rate) in [(200, 192_000u128), (600, 96_000)] {
            for start in [0, 123] {
                let mut window = Window::new(start, false);
                let mut bytes = 0u128;
                let mut time = Duration::ZERO;
                for _ in 0..32 {
                    let n = window.0;
                    let elapsed = Duration::from_millis(latency_ms)
                        + Duration::from_nanos((n * 1_000_000_000).div_ceil(4 << 20));
                    bytes += u128::from(n);
                    time += elapsed;
                    window.observe(elapsed);
                    assert!((n..=BLOCK).contains(&window.0));
                }
                assert!(bytes * 1_000_000_000 > time.as_nanos() * sample_rate * 2 * 3);
            }
        }
    }

    #[test]
    fn adaptive_ranges_restart_on_seek_and_stop_on_cancel() {
        let span = Span::parse(8 * BLOCK, Some("bytes=123-")).unwrap();
        let mut pos = span.start;
        let mut reads = 0;
        let mut deliveries = 0;
        let answer = audio(
            "id",
            "hash",
            span,
            AudioMode::Stream,
            |req| {
                assert_eq!(req.get("offset"), Some(&pos.into()));
                let count = req.get("count").unwrap().as_u64().unwrap();
                if reads == 0 {
                    assert_eq!(count, 16 * 1024);
                }
                assert!(count <= BLOCK && count <= span.end - pos);
                pos += count;
                reads += 1;
                Ok(block(
                    &vec![0; count as usize],
                    span.size,
                    "hash",
                    "audio/test",
                ))
            },
            |_, _, first| {
                deliveries += 1;
                if first {
                    Ok(())
                } else {
                    Err("unavailable")
                }
            },
        );
        assert_eq!(answer, Err("unavailable"));
        assert_eq!((reads, deliveries), (2, 2));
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
                AudioMode::Verified,
                |req| {
                    let n = req.get("count").unwrap().as_u64().unwrap() as usize;
                    let pos = req.get("offset").unwrap().as_u64().unwrap() as usize;
                    assert!(n <= BLOCK as usize);
                    Ok(block(&data[pos..pos + n], span.size, &hash, "audio/flac"))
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
