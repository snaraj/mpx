//! Requests and ordinary replies remain JSON lines. Only read_binary can
//! prepend an 8-byte header and exactly N unencoded bytes to its reply.
//! The trailing JSON line binds the payload to the requested range.
use crate::{
    codec,
    json::{self, object, Value},
    Engine, Result,
};
use std::io::{self, Write};

pub const MAX_BLOCK: usize = 1 << 20;
pub const CAPABILITY: &str = "audio_capabilities";
pub const VERSION: &str = "MPX1";
pub const READ: &str = "read_binary";
const MAGIC: &[u8; 4] = b"\0MPX";

#[derive(Debug)]
pub struct Block {
    pub mime: String,
    pub hash: String,
    pub size: u64,
    pub bytes: Vec<u8>,
}

impl Block {
    pub fn legacy(self) -> Value {
        object([
            ("mime", self.mime.into()),
            ("data", codec::base64(&self.bytes).into()),
            ("sha256", self.hash.into()),
            ("size", self.size.into()),
        ])
    }
}

pub struct Frame {
    pub line: String,
    pub bytes: Vec<u8>,
}

impl From<String> for Frame {
    fn from(line: String) -> Self {
        Self {
            line,
            bytes: Vec::new(),
        }
    }
}

impl From<&str> for Frame {
    fn from(line: &str) -> Self {
        line.to_owned().into()
    }
}

fn success(result: Value) -> String {
    object([("ok", true.into()), ("result", result)]).stringify()
}

impl Frame {
    pub fn audio(request: &Value, block: Block) -> Result<Self> {
        let track = crate::catalog::string(request, "track")?;
        let offset = request
            .get("offset")
            .and_then(Value::as_u64)
            .ok_or("invalid")?;
        let line = success(object([
            ("track", track.into()),
            ("offset", offset.into()),
            ("mime", block.mime.into()),
            ("sha256", block.hash.into()),
            ("size", block.size.into()),
        ]));
        if !(1..=MAX_BLOCK).contains(&block.bytes.len()) || line.len() >= 512 {
            return Err("invalid");
        }
        Ok(Self {
            line,
            bytes: block.bytes,
        })
    }

    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        if !self.bytes.is_empty() {
            out.write_all(MAGIC)?;
            out.write_all(&(self.bytes.len() as u32).to_be_bytes())?;
            out.write_all(&self.bytes)?;
        }
        out.write_all(self.line.as_bytes())?;
        out.write_all(b"\n")?;
        out.flush()
    }
}

pub(crate) fn respond(result: Result<Frame>) -> Frame {
    result.unwrap_or_else(|e| {
        object([("ok", false.into()), ("error", e.into())])
            .stringify()
            .into()
    })
}

pub(crate) fn dispatch(engine: &Engine, req: &Value) -> Result<Frame> {
    dispatch_with(engine, req, || engine.audio(req))
}

fn dispatch_with(
    engine: &Engine,
    req: &Value,
    audio: impl FnOnce() -> Result<Block>,
) -> Result<Frame> {
    let op = crate::catalog::string(req, "op")?;
    if !matches!(op, "state" | "control") {
        crate::room::session_slot(req, op)?;
    }
    match op {
        CAPABILITY => Ok(success(VERSION.into()).into()),
        READ => Frame::audio(req, audio()?),
        "read" => Ok(success(audio()?.legacy()).into()),
        _ => Ok(success(engine.request(req)?).into()),
    }
}

pub fn reply(engine: &Engine, line: &[u8]) -> Frame {
    reply_with(line, |req| dispatch(engine, req))
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn observed_reply(
    engine: &Engine,
    line: &[u8],
    audio: impl FnOnce(&Value) -> Result<Block>,
) -> Frame {
    reply_with(line, |req| dispatch_with(engine, req, || audio(req)))
}

fn reply_with(line: &[u8], dispatch: impl FnOnce(&Value) -> Result<Frame>) -> Frame {
    respond(
        std::str::from_utf8(line)
            .map_err(|_| "invalid")
            .and_then(json::parse)
            .and_then(|req| dispatch(&req)),
    )
}

#[cfg(any(unix, test))]
pub fn length(header: &[u8; 8]) -> io::Result<usize> {
    let n = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if !header.starts_with(MAGIC) || !(1..=MAX_BLOCK).contains(&n) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(n)
}

// The relay can split headers at any byte and coalesce multiple replies.
// Only a newline outside the fixed-length payload completes a response.
#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
pub struct Replies {
    header: [u8; 8],
    used: usize,
    remaining: usize,
    line: bool,
}

#[cfg(any(target_os = "linux", test))]
impl Replies {
    pub fn partial(&self) -> bool {
        self.used != 0 || self.remaining != 0 || self.line
    }

    pub fn consume(&mut self, mut data: &[u8]) -> io::Result<usize> {
        let mut count = 0;
        while !data.is_empty() {
            if self.remaining != 0 {
                let n = self.remaining.min(data.len());
                self.remaining -= n;
                data = &data[n..];
            } else if !self.line && (self.used != 0 || data[0] == MAGIC[0]) {
                let n = data.len().min(self.header.len() - self.used);
                self.header[self.used..self.used + n].copy_from_slice(&data[..n]);
                self.used += n;
                data = &data[n..];
                if self.used == self.header.len() {
                    self.remaining = length(&self.header)?;
                    self.used = 0;
                    self.line = true;
                }
            } else if let Some(i) = data.iter().position(|&b| b == b'\n') {
                count += 1;
                data = &data[i + 1..];
                self.line = false;
            } else {
                self.line = true;
                break;
            }
        }
        Ok(count)
    }
}
