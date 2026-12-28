//! Bounded metadata inspection. Use only positional reads on the caller's open
//! regular file. Neither its cursor nor the contents are changed, even on error.
//! Tags and artwork references are data, never paths or URLs to follow.

use crate::json::{object, Value};
#[cfg(windows)]
use crate::storage::Positioned;
use crate::Result;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::ErrorKind;
#[cfg(unix)]
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

mod aac;
mod aiff;
mod ape;
mod asf;
mod flac;
mod mp3;
mod mp4;
mod ogg;
mod wave;

const ART_LIMIT: usize = 8 << 20;
const TEXT_LIMIT: usize = 2 << 20;
const MAX_TAGS: usize = 8192;
const MAX_CHUNKS: usize = 4096;
const MAX_PICTURES: usize = 128;
const TIMEOUT: Duration = Duration::from_secs(5);

pub struct Metadata {
    pub tags: BTreeMap<String, Vec<String>>,
    pub audio: Value,
    pub art: Option<Vec<u8>>,
}

pub fn probe(file: &mut File, suffix: &str) -> Result<Metadata> {
    let stat = file.metadata().map_err(|_| "unavailable")?;
    require(stat.is_file())?;
    inspect(
        Region {
            input: Input::File(file),
            pos: 0,
            end: stat.len(),
        },
        suffix,
    )
}

fn inspect(mut source: Region<'_>, suffix: &str) -> Result<Metadata> {
    let mut meta = Builder::new();
    let mut header = source;
    match (suffix, &header.read::<4>()?) {
        (".flac", b"fLaC") => flac::parse(header, meta),
        (".wav" | ".wave", b"RIFF") => wave::parse(header, meta),
        (".oga" | ".ogg" | ".opus", b"OggS") => ogg::parse(source, meta),
        (".aif" | ".aiff", b"FORM") => aiff::parse(header, meta),
        (".ape", b"MAC ") => ape::monkey(source, meta),
        (".wv", b"wvpk") => ape::wavpack(source, meta),
        (".wma", _) => asf::parse(source, meta),
        (".m4a" | ".alac", _) => mp4::parse(source, meta),
        (".mp3" | ".aac", magic) => {
            if magic.starts_with(b"ID3") {
                mp3::id3(&mut source, &mut meta)?;
            }
            if suffix == ".mp3" {
                mp3::parse(source, meta)
            } else {
                aac::parse(source, meta)
            }
        }
        _ => Err("invalid"),
    }
}

fn require(condition: bool) -> Result<()> {
    condition.then_some(()).ok_or("invalid")
}

fn ascii(raw: &[u8]) -> Result<&str> {
    require(raw.is_ascii())?;
    std::str::from_utf8(raw).map_err(|_| "invalid")
}

fn utf16(bytes: &[u8], little: bool) -> Result<String> {
    require(bytes.len() % 2 == 0)?;
    let words = bytes.chunks_exact(2).map(|p| {
        if little {
            u16::from_le_bytes([p[0], p[1]])
        } else {
            u16::from_be_bytes([p[0], p[1]])
        }
    });
    char::decode_utf16(words)
        .collect::<std::result::Result<String, _>>()
        .map_err(|_| "invalid")
}

#[derive(Clone, Copy)]
enum Input<'a> {
    File(&'a File),
    Bytes(&'a [u8]),
}

/// Children cannot escape their parent, and taking one advances the parent
/// immediately. Dropping unread regions skips payloads without buffering them.
#[derive(Clone, Copy)]
struct Region<'a> {
    input: Input<'a>,
    pos: u64,
    end: u64,
}

impl<'a> Region<'a> {
    fn slice(data: &'a [u8]) -> Self {
        Self {
            input: Input::Bytes(data),
            pos: 0,
            end: data.len() as u64,
        }
    }

    fn left(&self) -> u64 {
        self.end - self.pos
    }

    fn take(&mut self, len: u64) -> Result<Self> {
        require(len <= self.left())?;
        let pos = self.pos;
        self.pos += len;
        Ok(Self {
            input: self.input,
            pos,
            end: self.pos,
        })
    }

    fn skip(&mut self, len: u64) -> Result<()> {
        self.take(len).map(|_| ())
    }

    fn read_into(&mut self, dst: &mut [u8]) -> Result<()> {
        let r = self.take(dst.len() as u64)?;
        match r.input {
            Input::File(file) => file.read_exact_at(dst, r.pos).map_err(|e| {
                if e.kind() == ErrorKind::UnexpectedEof {
                    "changed"
                } else {
                    "unavailable"
                }
            }),
            Input::Bytes(data) => {
                dst.copy_from_slice(&data[r.pos as usize..r.end as usize]);
                Ok(())
            }
        }
    }

    fn read<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut buf = [0; N];
        self.read_into(&mut buf)?;
        Ok(buf)
    }

    fn bytes(mut self, limit: usize) -> Result<Vec<u8>> {
        require(self.left() <= limit as u64)?;
        let mut buf = vec![0; self.left() as usize];
        self.read_into(&mut buf)?;
        Ok(buf)
    }

    fn view(self, limit: usize) -> Result<std::borrow::Cow<'a, [u8]>> {
        require(self.left() <= limit as u64)?;
        match self.input {
            Input::File(_) => Ok(self.bytes(limit)?.into()),
            Input::Bytes(data) => Ok((&data[self.pos as usize..self.end as usize]).into()),
        }
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.read::<1>()?[0])
    }
    fn le16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.read()?))
    }
    fn le32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.read()?))
    }
    fn le64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.read()?))
    }
    fn be16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.read()?))
    }
    fn be32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.read()?))
    }
    fn be64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.read()?))
    }
}

struct Builder {
    started: Instant,
    chunks_left: usize,
    tags_left: usize,
    text_left: usize,
    tags: BTreeMap<String, Vec<String>>,
    pictures: Vec<Value>,
    art: Option<Vec<u8>>,
}

impl Builder {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            chunks_left: MAX_CHUNKS,
            tags_left: MAX_TAGS,
            text_left: TEXT_LIMIT,
            tags: BTreeMap::new(),
            pictures: Vec::new(),
            art: None,
        }
    }

    fn check_time(&self) -> Result<()> {
        require(self.started.elapsed() < TIMEOUT)
    }

    fn chunk(&mut self) -> Result<()> {
        self.check_time()?;
        self.chunks_left = self.chunks_left.checked_sub(1).ok_or("invalid")?;
        Ok(())
    }

    fn tag(&mut self, key: &str, value: &str, stored_size: usize) -> Result<()> {
        self.check_time()?;
        require(!key.is_empty() && key.chars().take(257).count() <= 256)?;
        self.tags_left = self.tags_left.checked_sub(1).ok_or("invalid")?;
        let cost = stored_size.max(key.len() + value.len());
        self.text_left = self.text_left.checked_sub(cost).ok_or("invalid")?;
        self.tags
            .entry(key.to_lowercase())
            .or_default()
            .push(value.to_owned());
        Ok(())
    }

    // Only an embedded front cover with matching signature and declared type
    // qualifies. Check a small prefix before allocating space for the image.
    fn cover(&mut self, mut data: Region<'_>, mime: &[u8]) -> Result<()> {
        let size = data.left();
        if self.art.is_some() || size == 0 || size > ART_LIMIT as u64 {
            return Ok(());
        }
        let mut head = [0; 8];
        let n = size.min(8) as usize;
        data.read_into(&mut head[..n])?;
        let detected = if head == *b"\x89PNG\r\n\x1a\n" {
            b"image/png".as_slice()
        } else if head.starts_with(b"\xff\xd8\xff") {
            b"image/jpeg".as_slice()
        } else {
            return Ok(());
        };
        if mime.is_empty() || mime.eq_ignore_ascii_case(detected) {
            let mut bytes = vec![0; size as usize];
            bytes[..n].copy_from_slice(&head[..n]);
            data.read_into(&mut bytes[n..])?;
            self.art = Some(bytes);
        }
        Ok(())
    }

    fn finish(
        self,
        codec: &str,
        rate: u32,
        channels: u32,
        bits: Option<u32>,
        duration: f64,
    ) -> Result<Metadata> {
        self.check_time()?;
        require((1..=100_000_000).contains(&rate) && (1..=1024).contains(&channels))?;
        require(bits.is_none_or(|n| (1..=128).contains(&n)))?;
        require(duration.is_finite() && duration >= 0.0)?;
        let mut audio = object([
            ("codec", codec.into()),
            ("sample_rate", rate.into()),
            ("channels", channels.into()),
            ("bits", bits.map_or(Value::Null, Value::from)),
            ("duration", duration.into()),
        ]);
        if !self.pictures.is_empty() {
            if let Value::Object(fields) = &mut audio {
                fields.insert("pictures".into(), Value::Array(self.pictures));
            }
        }
        Ok(Metadata {
            tags: self.tags,
            audio,
            art: self.art,
        })
    }
}

#[cfg(test)]
mod tests;
