//! One host-created grant per private stdio channel. No network accept loop.
//! The host binds the engine, lifetime and role outside the request stream.
use crate::{
    json::{self, object, Value},
    storage,
    transport::{self, Frame},
    Engine, Result,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant, SystemTime};
use std::{io, path::Path};

const VERSION: u64 = 1;
const DENIED: &str = "forbidden";
const BAD: &str = "invalid";

pub(crate) fn run(args: &[String]) -> Result<()> {
    let control = match args {
        [_, _, _, _] => false,
        [_, _, _, _, flag] if flag == "--control" => true,
        _ => return Err(BAD),
    };
    let dir = Path::new(&args[0]).canonicalize().map_err(|_| "missing")?;
    let engine = super::open(&dir)?;
    let mut channel = Listener::new(
        &engine,
        &args[1],
        args[2].parse().map_err(|_| BAD)?,
        args[3].parse().map_err(|_| BAD)?,
        control,
    )?;
    channel
        .stdio(io::stdin().lock(), io::stdout().lock())
        .map_err(|_| super::IO)
}

/// A trusted host may keep this handle on another thread. No method on it
/// can read, extend or re-enable a grant. Each channel owns a distinct latch.
#[derive(Clone, Default)]
pub(super) struct Revoker(Arc<AtomicBool>);

impl Revoker {
    pub(super) fn revoke(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(super) fn retired(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

pub(super) struct Listener<'a> {
    engine: &'a Engine,
    library: &'a str,
    slot: u64,
    controller: Option<String>,
    issued: SystemTime,
    started: Instant,
    lifetime: Duration,
    revoker: Revoker,
    negotiated: bool,
    observed: bool,
}

fn success(value: Value) -> Frame {
    object([("ok", true.into()), ("result", value)])
        .stringify()
        .into()
}

impl<'a> Listener<'a> {
    pub(super) fn new(
        engine: &'a Engine,
        library: &'a str,
        slot: u64,
        seconds: u64,
        control: bool,
    ) -> Result<Self> {
        if !(1..=64).contains(&library.len())
            || !library
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || !(1..=86_400).contains(&seconds)
        {
            return Err(BAD);
        }
        crate::room::session_slot(&object([("session", slot.into())]), "state")?;
        Ok(Self {
            engine,
            library,
            slot,
            controller: if control {
                Some(storage::nonce()?)
            } else {
                None
            },
            issued: SystemTime::now(),
            started: Instant::now(),
            lifetime: Duration::from_secs(seconds),
            revoker: Revoker::default(),
            negotiated: false,
            observed: false,
        })
    }

    fn live(&mut self) -> Result<()> {
        if self.revoker.retired() {
            return Err("revoked");
        }
        // A suspended machine can stop the monotonic clock. Latch expiry
        // on either elapsed clock, including a backwards wall-clock jump.
        if self.started.elapsed() >= self.lifetime
            || self.issued.elapsed().map_or(true, |d| d >= self.lifetime)
        {
            self.lifetime = Duration::ZERO;
            return Err("expired");
        }
        Ok(())
    }

    pub(super) fn revoker(&self) -> Revoker {
        self.revoker.clone()
    }

    fn stdio(&mut self, input: impl io::BufRead, mut output: impl io::Write) -> io::Result<()> {
        super::frame_loop(
            input,
            || false,
            |line, invalid| {
                if let Some(frame) = invalid {
                    return frame.write(&mut output);
                }
                match self.pending(line) {
                    delivery::Reply::Json(frame) => frame.write(&mut output),
                    delivery::Reply::Binary(pending) => pending.write(&mut output),
                }
            },
        )
    }

    fn capabilities(&self) -> Frame {
        let mut scopes = vec![
            "catalog.read",
            "art.read",
            "audio.read",
            "session.observe",
            "playlist.read",
        ];
        if self.controller.is_some() {
            scopes.push("session.control");
        }
        success(object([
            ("protocol", VERSION.into()),
            ("library", self.library.into()),
            ("session", self.slot.into()),
            (
                "controller",
                self.controller.as_deref().map_or(Value::Null, Value::from),
            ),
            (
                "scopes",
                Value::Array(scopes.into_iter().map(Value::from).collect()),
            ),
            ("audio", transport::VERSION.into()),
        ]))
    }

    pub(super) fn reply(&mut self, line: &[u8]) -> Frame {
        transport::respond(self.request(line))
    }

    fn request(&mut self, line: &[u8]) -> Result<Frame> {
        self.request_with(line, transport::dispatch)
    }

    fn request_with(
        &mut self,
        line: &[u8],
        dispatch: impl FnOnce(&Engine, &Value) -> Result<Frame>,
    ) -> Result<Frame> {
        self.live()?;
        if line.len() > super::MAX_LINE || !line.ends_with(b"\n") {
            return Err(BAD);
        }
        let Value::Object(mut fields) = json::parse(std::str::from_utf8(line).map_err(|_| BAD)?)?
        else {
            return Err(BAD);
        };
        if fields.remove("protocol").and_then(|p| p.as_u64()) != Some(VERSION) {
            self.negotiated = false;
            self.observed = false;
            return Err("unsupported_version");
        }
        let op = fields.get("op").and_then(Value::as_str).ok_or(BAD)?;
        if op == "capabilities" {
            if fields.len() != 1 {
                return Err(DENIED);
            }
            self.negotiated = true;
            self.observed = false;
            let response = self.capabilities();
            self.live()?;
            return Ok(response);
        }
        if !self.negotiated {
            return Err("negotiation_required");
        }
        let search = op == "search";
        let state = op == "state";
        let control = op == "control";
        let action = fields.get("action").and_then(Value::as_str);
        let keys: &[&str] = match op {
            "revoke" if fields.len() == 1 => {
                self.revoker().revoke();
                return Ok(success(object([("revoked", true.into())])));
            }
            "search" => &["query", "after", "limit", "release", "shelf"],
            "detail" => &["track", "prepare", "context"],
            "artist" => &["name"],
            "lyrics" => &["track", "version", "prefer_timed"],
            "cover" => &["hash"],
            transport::READ => &["track", "sha256", "offset", "count"],
            "playlists" if action == Some("list") => &["action"],
            "playlists" if action == Some("check") => &["action", "id", "expected"],
            "state" => &["session"],
            "control" if self.controller.is_some() => match action {
                Some("select" | "enqueue" | "prepend") => &["track"],
                Some("sequence") => &["tracks"],
                Some("move") => &["index", "to"],
                Some("remove") => &["index"],
                Some("play" | "next" | "clear") => &[],
                Some("pause" | "leave") => &["track", "occurrence", "position_ms"],
                Some("take") => &["track", "occurrence"],
                Some("seek") => &["track", "occurrence", "position_ms"],
                Some("position") => &["track", "occurrence", "position_ms", "position_seq"],
                _ => return Err(DENIED),
            },
            _ => return Err(DENIED),
        };
        // Unknown fields (including a supplied identity or a second
        // routing selector) must never be interpreted by a downstream op.
        for name in fields.keys().map(String::as_str) {
            if name == "op"
                || keys.contains(&name)
                || control && matches!(name, "session" | "session_rev" | "action")
            {
                continue;
            }
            return Err(DENIED);
        }
        if state || control {
            if fields.get("session").and_then(Value::as_u64) != Some(self.slot) {
                return Err(DENIED);
            }
            if control {
                if !self.observed {
                    return Err("probe_required");
                }
                if matches!(action, Some("take" | "leave"))
                    && !(fields.contains_key("track") && fields.contains_key("occurrence"))
                {
                    return Err(BAD);
                }
            }
            if control || self.observed {
                if let Some(id) = &self.controller {
                    fields.insert("client".into(), id.as_str().into());
                }
            }
        }
        self.live()?;
        let request = Value::Object(fields);
        let result = if search {
            // The operator can batch previews. A listener can only read covers.
            self.engine.request(&request).map(|mut page| {
                if let Value::Object(ref mut fields) = page {
                    if let Some(flag) = fields.get_mut("previews") {
                        *flag = false.into();
                    }
                }
                success(page)
            })
        } else {
            dispatch(self.engine, &request)
        };
        if state {
            self.observed = result.is_ok();
        }
        if control && matches!(result, Err("changed")) {
            self.observed = false;
        }
        // Delivery admission. Drop even a completed binary range if the host
        // retired this grant during dispatch. An accepted control can already
        // have committed. A transport must discard its own buffered frames.
        self.live()?;
        result
    }
}

/// One outstanding reply for local stdio or a trusted embedding host.
pub(super) mod delivery {
    use super::{io, Frame, Listener};

    const MAX_WRITE: usize = 16 * 1024;

    #[must_use]
    pub enum Reply<'grant, 'engine> {
        Json(Frame),
        Binary(PendingBinary<'grant, 'engine>),
    }

    /// Keep the frame private and borrow the grant until completion or
    /// cancellation. A pending range cannot be replayed on another grant.
    pub struct PendingBinary<'grant, 'engine> {
        channel: &'grant mut Listener<'engine>,
        frame: Frame,
        delivered: bool,
    }

    impl<'engine> Listener<'engine> {
        pub fn pending(&mut self, line: &[u8]) -> Reply<'_, 'engine> {
            let frame = self.reply(line);
            if frame.bytes.is_empty() {
                Reply::Json(frame)
            } else {
                Reply::Binary(PendingBinary {
                    channel: self,
                    frame,
                    delivered: false,
                })
            }
        }
    }

    impl PendingBinary<'_, '_> {
        /// On any error close the channel, even if a prefix reached the sink.
        /// The host must provide bounded, interruptible write and flush calls.
        pub fn write(mut self, out: &mut impl io::Write) -> io::Result<()> {
            let mut sink = Checked {
                channel: self.channel,
                out,
            };
            let result = self.frame.write(&mut sink);
            // Retirement may have raced even the final flush.
            sink.check()?;
            result?;
            self.delivered = true;
            Ok(())
        }
    }

    impl Drop for PendingBinary<'_, '_> {
        fn drop(&mut self) {
            // Never admit another request after a discarded or torn frame.
            // Leave an already latched expiry distinguishable from revocation.
            if !self.delivered && self.channel.live().is_ok() {
                self.channel.revoker.revoke();
            }
        }
    }

    struct Checked<'grant, 'engine, W> {
        channel: &'grant mut Listener<'engine>,
        out: &'grant mut W,
    }

    impl<W> Checked<'_, '_, W> {
        fn check(&mut self) -> io::Result<()> {
            self.channel
                .live()
                .map_err(|reason| io::Error::new(io::ErrorKind::PermissionDenied, reason))
        }
    }

    impl<W: io::Write> io::Write for Checked<'_, '_, W> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            // Frame::write uses write_all on this adapter. Every short write
            // and Interrupted retry must pass through this check again.
            self.check()?;
            self.out.write(&bytes[..bytes.len().min(MAX_WRITE)])
        }

        fn flush(&mut self) -> io::Result<()> {
            self.check()?;
            self.out.flush()
        }
    }
}

#[cfg(test)]
#[path = "listener_tests.rs"]
mod tests;
