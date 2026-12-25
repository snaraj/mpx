//! Opt-in end-to-end check of the existing synthetic demo, run from the repo root.
use crate::{
    catalog::string,
    codec, flac,
    json::{self, object, Value},
    probe, storage,
    storage::IO,
    transport, Engine, Result,
};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, DirBuilder},
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

// Match the portable test's allowlist. Never discover or open other media.
const DEMO: &[(&str, &[&str], u32, u32)] = &[
    (
        "WFT-001 - Iona Lume - Soft Meridian (Day Edition)",
        &["01 - Light Between Islands.flac", "02 - Low Sun Choir.flac"],
        44100,
        16,
    ),
    (
        "WFT-001R - Iona Lume - Soft Meridian (Night Edition)",
        &["01 - Light Between Islands.flac"],
        96000,
        24,
    ),
    (
        "WFT-002 - Kivo Mesh - Phase Cut (First Press)",
        &["01 - Tilt Index.flac", "02 - Sidechain Bloom.flac"],
        44100,
        16,
    ),
    (
        "WFT-003 - Orris Vale - Petal Logic (Studio Edition)",
        &["01 - A Trace of Lilac.wav"],
        48000,
        24,
    ),
    (
        "WFT-004 - Kite Service - Relay (Radio Edition)",
        &["01 - Last Tram East.mp3"],
        44100,
        0,
    ),
    (
        "WFT-005 - Rue Serein - After Snow (Winter Edition)",
        &["01 - The Quiet Mile.flac"],
        48000,
        24,
    ),
];

struct Temp(PathBuf);

impl Temp {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir()
            .canonicalize()
            .map_err(|_| IO)?
            .join(format!("mpx-audio-{}", storage::nonce()?));
        DirBuilder::new().mode(0o700).create(&dir).map_err(|_| IO)?;
        Ok(Self(dir))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Original {
    bytes: Vec<u8>,
    cover: String,
    mime: &'static str,
    rate: u32,
    bits: u32,
}

// Root walks each component with O_NOFOLLOW and checks regular, single-link
// files. Snapshot rechecks the descriptor and name against the initial stamp.
fn fixture(root: &storage::Root, rel: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = root.access(rel)?.metadata().map_err(|_| IO)?;
    if meta.nlink() != 1 || !(1..=limit).contains(&meta.len()) {
        return Err("unsafe demo member");
    }
    root.snapshot(rel, &storage::signature(&meta), |file| {
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(meta.len() + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| IO)?;
        if bytes.len() as u64 != meta.len() {
            return Err("demo changed");
        }
        Ok(bytes)
    })
}

fn stage(media: &Path) -> Result<HashMap<String, Original>> {
    let root = storage::Root::bind(&std::env::current_dir().map_err(|_| IO)?, None)?;
    let mut originals = HashMap::new();
    let mut covers = HashSet::new();
    storage::subdir(media)?;
    for (i, &(release, tracks, rate, bits)) in DEMO.iter().enumerate() {
        let source = Path::new(".local/demo").join(release);
        let dir = media.join(format!("release-{i}"));
        storage::subdir(&dir)?;
        let art = fixture(&root, &source.join("cover.jpg"), 4 << 20)?;
        storage::store(&dir.join("cover.jpg"), &art)?;
        let cover = codec::sha256(&art);
        assert!(covers.insert(cover.clone()), "duplicate cover");
        for (j, name) in tracks.iter().enumerate() {
            let ext = name.rsplit_once('.').ok_or(IO)?.1;
            let mime = match ext {
                "flac" => "audio/flac",
                "wav" => "audio/wav",
                "mp3" => "audio/mpeg",
                _ => return Err("unexpected demo format"),
            };
            let bytes = fixture(&root, &source.join(name), 16 << 20)?;
            storage::store(&dir.join(format!("track-{j}.{ext}")), &bytes)?;
            let hash = codec::sha256(&bytes);
            let original = Original {
                bytes,
                cover: cover.clone(),
                mime,
                rate,
                bits,
            };
            assert!(
                originals.insert(hash, original).is_none(),
                "duplicate track"
            );
        }
    }
    assert_eq!(originals.len(), 8);
    Ok(originals)
}

fn api(engine: &Engine, req: Value) -> Result<(Value, Vec<u8>)> {
    let frame = transport::reply(engine, req.stringify().as_bytes());
    let Value::Object(mut reply) = json::parse(&frame.line)? else {
        return Err("invalid reply");
    };
    assert!(
        reply.get("ok") == Some(&Value::Bool(true)),
        "engine request failed"
    );
    Ok((reply.remove("result").ok_or(IO)?, frame.bytes))
}

fn number(value: &Value, key: &str) -> Result<u64> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or("missing number")
}

fn fetch(
    engine: &Engine,
    item: &Value,
    src: &Original,
    times: &mut Vec<Duration>,
) -> Result<Vec<u8>> {
    const BLOCK: usize = 524288;
    let track = string(item, "id")?;
    let hash = string(item, "sha256")?;
    let size = src.bytes.len();
    assert_eq!(number(item, "size")?, size as u64);
    assert!(string(item, "cover")? == src.cover, "wrong cover");
    assert!(string(item, "mime")? == src.mime, "wrong media type");
    let mut fetched = Vec::with_capacity(size);
    for (i, expected) in src.bytes.chunks(BLOCK).enumerate() {
        let offset = i * BLOCK;
        for op in ["read", transport::READ] {
            let start = Instant::now();
            let (reply, payload) = api(
                engine,
                object([
                    ("op", op.into()),
                    ("track", track.into()),
                    ("sha256", hash.into()),
                    ("offset", offset.into()),
                    ("count", BLOCK.into()),
                ]),
            )?;
            assert!(string(&reply, "sha256")? == hash, "range identity changed");
            assert!(string(&reply, "mime")? == src.mime, "range type changed");
            assert_eq!(number(&reply, "size")?, size as u64);
            if op == "read" {
                assert!(payload.is_empty());
                let block = codec::unbase64(string(&reply, "data")?)?;
                times.push(start.elapsed());
                assert_eq!(block.len(), expected.len());
                fetched.extend_from_slice(&block);
            } else {
                assert!(string(&reply, "track")? == track, "wrong binary track");
                assert_eq!(number(&reply, "offset")?, offset as u64);
                assert!(payload == expected, "binary range mismatch");
            }
        }
    }
    assert!(fetched == src.bytes, "reassembled bytes changed");
    Ok(fetched)
}

fn check_format(audio: &Value, src: &Original) -> Result<()> {
    assert_eq!(number(audio, "sample_rate")?, u64::from(src.rate));
    assert_eq!(number(audio, "channels")?, 2);
    if src.bits != 0 {
        assert_eq!(number(audio, "bits")?, u64::from(src.bits));
    }
    Ok(())
}

// The WAVE probe validates PCM format, alignment and chunk structure.
// Locate the data chunk separately because encoders can add other chunks.
fn check_wave(dir: &Path, src: &Original, pcm: &[u8]) -> Result<()> {
    use std::os::unix::fs::FileExt;
    let mut file = storage::Root::bind(dir, None)?.access(Path::new("reference.wav"))?;
    let len = file.metadata().map_err(|_| IO)?.len();
    if len > pcm.len() as u64 + (1 << 20) {
        return Err("oversized reference WAVE");
    }
    let audio = probe::probe(&mut file, ".wav")?.audio;
    check_format(&audio, src)?;
    assert!(
        string(&audio, "codec")? == format!("pcm_s{}le", src.bits),
        "wrong PCM format"
    );
    let mut offset = 12;
    let mut header = [0; 8];
    while offset + 8 <= len {
        file.read_exact_at(&mut header, offset).map_err(|_| IO)?;
        offset += 8;
        let size = u64::from(u32::from_le_bytes(header[4..].try_into().unwrap()));
        if &header[..4] == b"data" {
            assert_eq!(size, pcm.len() as u64, "wrong PCM size");
            let mut buffer = [0; 32 << 10];
            for expected in pcm.chunks(buffer.len()) {
                let part = &mut buffer[..expected.len()];
                file.read_exact_at(part, offset).map_err(|_| IO)?;
                if part != expected {
                    return Err("native PCM differs from reference");
                }
                offset += part.len() as u64;
            }
            return Ok(());
        }
        offset += size + (size & 1);
    }
    Err("missing PCM")
}

fn reference(dir: &Path, command: &mut Command, src: &Original, pcm: &[u8]) -> Result<()> {
    let mut child = command
        .current_dir(dir)
        .env_clear()
        .env("HOME", dir)
        .env("TMPDIR", dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "reference decoder unavailable")?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return Err("reference decoder failed"),
            Ok(None) if start.elapsed() < Duration::from_secs(30) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("reference decoder stalled");
            }
        }
    }
    check_wave(dir, src, pcm)?;
    fs::remove_file(dir.join("reference.wav")).map_err(|_| IO)
}

fn compare(dir: &Path, fetched: &[u8], src: &Original, ffmpeg: &Path) -> Result<u64> {
    let decoder = flac::Decoder::new(fetched)?;
    assert_eq!(decoder.format(), (src.rate, src.bits, 2));
    // STREAMINFO's low 36 bits give the frame count. Bound both the
    // allocation and the writer before handing any input to other decoders.
    let packed = u64::from_be_bytes(fetched[18..26].try_into().unwrap());
    let frames = packed & ((1 << 36) - 1);
    let bytes = frames * 2 * u64::from(src.bits / 8);
    assert!((1..=32 << 20).contains(&bytes), "unexpected PCM size");
    let mut pcm = vec![0; bytes as usize];
    let mut remaining = pcm.as_mut_slice();
    assert_eq!(flac::decode_frames(decoder, &mut remaining)?, frames);
    assert!(remaining.is_empty(), "short native PCM");

    storage::store(&dir.join("input.flac"), fetched)?;
    let mut ff = Command::new(ffmpeg);
    ff.args(["-nostdin", "-v", "error", "-xerror"])
        .args([
            "-protocol_whitelist",
            "file",
            "-f",
            "flac",
            "-i",
            "input.flac",
        ])
        .args(["-map", "0:a:0", "-map_metadata", "-1"])
        .args([
            "-c:a",
            &format!("pcm_s{}le", src.bits),
            "-f",
            "wav",
            "reference.wav",
        ]);
    reference(dir, &mut ff, src, &pcm)
        .unwrap_or_else(|err| panic!("FFmpeg comparison failed ({err})"));
    let afconvert = Path::new("/usr/bin/afconvert");
    if cfg!(target_os = "macos") || afconvert.is_file() {
        let mut af = Command::new(afconvert);
        af.args(["-f", "WAVE", "-d", &format!("LEI{}", src.bits)])
            .args(["input.flac", "reference.wav"]);
        reference(dir, &mut af, src, &pcm)
            .unwrap_or_else(|err| panic!("afconvert comparison failed ({err})"));
    }
    Ok(frames)
}

fn report(label: &str, times: &mut [Duration]) {
    times.sort_unstable();
    let n = times.len();
    let median = (times[(n - 1) / 2] + times[n / 2]) / 2;
    let p95 = times[(n * 95 - 1) / 100];
    println!("{label} p50={median:.2?} p95={p95:.2?}");
}

#[test]
#[ignore = "requires the existing synthetic demo, FFmpeg and on macOS afconvert"]
fn verify_audio() -> Result<()> {
    // Never resolve programs against the working directory or a fixture PATH.
    let ffmpeg = [
        "/opt/homebrew/bin/ffmpeg",
        "/usr/local/bin/ffmpeg",
        "/usr/bin/ffmpeg",
    ]
    .into_iter()
    .map(Path::new)
    .find(|p| p.is_file())
    .ok_or("FFmpeg required")?;
    let tmp = Temp::new()?;
    let media = tmp.0.join("media");
    let index = tmp.0.join("index");
    storage::subdir(&index)?;
    let mut originals = stage(&media)?;
    assert_eq!(crate::scan(&index, &media, false)?, 8);
    let engine = Engine::open(&index)?;
    let (page, _) = api(&engine, object([("op", "search".into())]))?;
    let tracks = page.get("items").and_then(Value::as_array).ok_or(IO)?;
    assert_eq!(tracks.len(), 8);
    assert!(page.get("next") == Some(&Value::Null));

    let mut ids = HashSet::new();
    let mut reads = Vec::new();
    let (mut bytes, mut frames, mut flacs) = (0, 0, 0);
    for item in tracks {
        assert!(ids.insert(string(item, "id")?), "duplicate track ID");
        let src = originals
            .remove(string(item, "sha256")?)
            .ok_or("unexpected indexed copy")?;
        check_format(item.get("audio").ok_or(IO)?, &src)?;
        let fetched = fetch(&engine, item, &src, &mut reads)?;
        bytes += fetched.len();
        if src.mime == "audio/flac" {
            frames += compare(&tmp.0, &fetched, &src, ffmpeg)?;
            flacs += 1;
        }
    }
    assert!(originals.is_empty());
    assert_eq!(flacs, 6);
    let mut lookups = Vec::new();
    for query in ["Lume", "Mer", "day", "phase", "missing"]
        .into_iter()
        .cycle()
        .take(80)
    {
        let start = Instant::now();
        let (page, _) = api(
            &engine,
            object([("op", "search".into()), ("query", query.into())]),
        )?;
        lookups.push(start.elapsed());
        let hits = page.get("items").and_then(Value::as_array).ok_or(IO)?;
        assert_eq!(
            hits.is_empty(),
            query == "missing",
            "unexpected search results"
        );
    }
    println!("verified bytes={bytes} stereo_frames={frames}");
    report("read", &mut reads);
    report("lookup", &mut lookups);
    Ok(())
}

// Measure decoder work separately from invocation, file I/O and pipe time.
// Verify the complete output on every iteration outside the timed section.
#[test]
#[ignore = "requires the existing synthetic demo and an idle machine"]
fn benchmark_decode() -> Result<()> {
    let tmp = Temp::new()?;
    let originals = stage(&tmp.0.join("media"))?;
    let mut tracks: Vec<_> = originals
        .into_values()
        .filter(|s| s.mime == "audio/flac")
        .collect();
    tracks.sort_by_key(|s| (s.rate, s.bits, s.bytes.len()));
    assert_eq!(tracks.len(), 6);
    for (position, src) in tracks.iter().enumerate() {
        let raw = &src.bytes;
        let decoder = flac::Decoder::new(&raw[..])?;
        assert_eq!(decoder.format(), (src.rate, src.bits, 2));
        let packed = u64::from_be_bytes(raw[18..26].try_into().unwrap());
        let frames = packed & ((1u64 << 36) - 1);
        let size = frames * 2 * u64::from(src.bits / 8);
        assert!((1..=32 << 20).contains(&size));
        let mut reference = vec![0; size as usize];
        let mut dst = &mut reference[..];
        assert_eq!(flac::decode_frames(decoder, &mut dst)?, frames);
        assert!(dst.is_empty());
        let mut out = vec![0; size as usize];
        let mut times = Vec::new();
        for _ in 0..21 {
            let mut dst = &mut out[..];
            let start = Instant::now();
            let count = flac::decode(&raw[..], &mut dst)?;
            let elapsed = start.elapsed();
            assert_eq!(count, frames);
            assert!(dst.is_empty() && out == reference, "repeat decode diverged");
            times.push(elapsed);
        }
        println!(
            "fixture={} rate={} bits={} channels=2 frames={frames}",
            position + 1,
            src.rate,
            src.bits
        );
        report("decode", &mut times);
        println!(
            "decode_us={:?}",
            times.iter().map(Duration::as_micros).collect::<Vec<_>>()
        );
    }
    Ok(())
}
