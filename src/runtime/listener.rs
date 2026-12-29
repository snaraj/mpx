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
    enum Mode<'a> {
        Observer,
        Control,
        Selected,
        Published(&'a str),
    }
    let (mode, timing) = match args {
        [_, _, _, _] => (Mode::Observer, false),
        [_, _, _, _, flag] if flag == "--control" => (Mode::Control, false),
        [_, _, _, _, flag] if flag == "--selected" => (Mode::Selected, false),
        [_, _, _, _, flag, opt] if flag == "--selected" && opt == "--timing" => {
            (Mode::Selected, true)
        }
        [_, _, _, _, flag, pin] if flag == "--published" => (Mode::Published(pin), false),
        [_, _, _, _, flag, pin, opt] if flag == "--published" && opt == "--timing" => {
            (Mode::Published(pin), true)
        }
        _ => return Err(BAD),
    };
    let dir = storage::local(Path::new(&args[0]))?;
    super::require_catalog(&dir)?;
    let engine = match mode {
        Mode::Published(pin) => Engine::open_published(&dir, pin)?,
        _ => Engine::open(&dir)?,
    };
    if !matches!(mode, Mode::Published(_)) {
        engine.stay_ready();
    }
    let mut channel = Listener::new(
        &engine,
        &args[1],
        args[2].parse().map_err(|_| BAD)?,
        args[3].parse().map_err(|_| BAD)?,
        matches!(mode, Mode::Control),
    )?;
    let input = io::stdin().lock();
    let output = io::stdout().lock();
    if matches!(mode, Mode::Selected | Mode::Published(_)) {
        selection::Selected::new(channel)?
            .with_timing(timing)
            .stdio(input, output)
    } else {
        channel.stdio(input, output)
    }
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

enum Admission {
    Standard(&'static [&'static str]),
    SelectedTiming,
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

    fn capabilities(&self, observer: &[&str]) -> Frame {
        let mut scopes = observer.to_vec();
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
        self.authorized(line, dispatch, |_| {
            Ok(Admission::Standard(&[
                "catalog.read",
                "art.read",
                "audio.read",
                "session.observe",
                "playlist.read",
            ]))
        })
    }

    // Check the host policy on the same parsed object used for dispatch,
    // before even negotiation, self-revocation or the search fast path.
    fn authorized(
        &mut self,
        line: &[u8],
        dispatch: impl FnOnce(&Engine, &Value) -> Result<Frame>,
        admit: impl FnOnce(&Value) -> Result<Admission>,
    ) -> Result<Frame> {
        self.live()?;
        if line.len() > super::MAX_LINE || !line.ends_with(b"\n") {
            return Err(BAD);
        }
        let request = json::parse(std::str::from_utf8(line).map_err(|_| BAD)?)?;
        let admission = admit(&request)?;
        let Value::Object(mut fields) = request else {
            return Err(BAD);
        };
        // Only the selected profile admits the exact timing request. Strip
        // this non-routing field before the ordinary listener allowlist.
        let scopes = match admission {
            Admission::Standard(scopes) => scopes,
            Admission::SelectedTiming => {
                if fields.get("op").and_then(Value::as_str) != Some(transport::READ)
                    || fields.remove("diagnostics_v1") != Some(Value::Bool(true))
                {
                    return Err(DENIED);
                }
                selection::SCOPES
            }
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
            let response = self.capabilities(scopes);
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

    impl Listener<'_> {
        pub(super) fn write_checked(
            &mut self,
            frame: &Frame,
            out: &mut impl io::Write,
        ) -> io::Result<()> {
            let mut sink = Checked { channel: self, out };
            let result = frame.write(&mut sink);
            // Retirement may have raced even the final flush.
            sink.check()?;
            result
        }
    }

    impl PendingBinary<'_, '_> {
        /// On any error close the channel, even if a prefix reached the sink.
        /// The host must provide bounded, interruptible write and flush calls.
        pub fn write(mut self, out: &mut impl io::Write) -> io::Result<()> {
            self.channel.write_checked(&self.frame, out)?;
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

mod selection;

fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn empty_state(line: &str, slot: u64) -> Result<bool> {
    let reply = json::parse(line)?;
    let state = reply.get("result").ok_or(BAD)?;
    let rev = crate::catalog::string(state, "session_rev")?;
    if !rev.strip_suffix(".0").is_some_and(|id| hex(id, 32)) {
        return Err(DENIED);
    }
    Ok(line == empty_reply(slot, rev).line)
}

fn empty_reply(slot: u64, rev: &str) -> Frame {
    success(object([
        ("session", slot.into()),
        ("session_rev", rev.into()),
        ("rev", 0u64.into()),
        ("occurrence", 0u64.into()),
        ("owner", Value::Null),
        ("playing", false.into()),
        ("queue", Value::Array(vec![])),
        ("track", Value::Null),
    ]))
}

// Only the offline test host can select the synthetic trial profiles.
// Keep the underlying listener private: there is no route back to stdio,
// unchecked replies, a controller or a different profile.
#[cfg(test)]
mod offline {
    use super::*;
    use crate::codec::sha256;

    const SIZE: usize = 705_644;
    const DIGEST: &str = "0a90d04342bfc159bae46c1dfd351be1d646c6378b5d60b7aee3c722b48c38db";

    pub(super) enum Profile<'a> {
        Probe,
        Read {
            // Pinned by the host before opening, never learned from a reply.
            detail: &'a Value,
            reference: &'a [u8],
        },
    }

    // The order and expected replies are fixed before accepting any input.
    struct Step<'a> {
        request: Value,
        expected: Expected<'a>,
    }

    pub(super) enum Expected<'a> {
        Capabilities,
        State(u64),
        Detail(&'a Value),
        Audio { trailer: String, bytes: &'a [u8] },
    }

    impl Expected<'_> {
        // Frame::write adds the LF and derives the MPX1 length from bytes.
        pub(super) fn check(&self, frame: &Frame) -> Result<()> {
            let valid = match self {
                Self::Capabilities => frame.bytes.is_empty() && frame.line.len() < 65_536,
                Self::State(slot) => {
                    frame.bytes.is_empty()
                        && frame.line.len() < 65_536
                        && empty_state(&frame.line, *slot)?
                }
                Self::Detail(detail) => {
                    frame.bytes.is_empty()
                        && frame.line.len() < 1 << 20
                        && frame.line == success((*detail).clone()).line
                }
                Self::Audio { trailer, bytes } => {
                    frame.line.len() < 512
                        && (1..=1 << 20).contains(&frame.bytes.len())
                        && frame.line == *trailer
                        && frame.bytes == *bytes
                        && (bytes.len() != SIZE || sha256(&frame.bytes) == DIGEST)
                }
            };
            if !valid || frame.line.contains('\n') {
                return Err("changed");
            }
            Ok(())
        }
    }

    pub(super) struct Observer<'a> {
        grant: Listener<'a>,
        scopes: &'static [&'static str],
        remaining: std::collections::VecDeque<Step<'a>>,
    }

    impl<'a> Observer<'a> {
        pub(super) fn open(
            engine: &'a Engine,
            library: &'a str,
            slot: u64,
            seconds: u64,
            profile: Profile<'a>,
        ) -> Result<Self> {
            let grant = Listener::new(engine, library, slot, seconds, false)?;
            if library != "demo" || slot != 2 || seconds > 300 || engine.count() != 1 {
                return Err(BAD);
            }
            let mut steps = vec![
                Step {
                    request: object([("op", "capabilities".into()), ("protocol", VERSION.into())]),
                    expected: Expected::Capabilities,
                },
                Step {
                    request: object([
                        ("op", "state".into()),
                        ("protocol", VERSION.into()),
                        ("session", slot.into()),
                    ]),
                    expected: Expected::State(slot),
                },
            ];
            let scopes: &'static [&str] = match profile {
                Profile::Probe => &["session.observe"],
                Profile::Read { detail, reference } => {
                    let track = crate::catalog::string(detail, "id")?;
                    if !hex(track, 32)
                        || !hex(crate::catalog::string(detail, "release")?, 32)
                        || !hex(crate::catalog::string(detail, "version")?, 64)
                        || detail.get("size") != Some(&SIZE.into())
                        || detail.get("mime") != Some(&"audio/wav".into())
                        || detail.get("sha256") != Some(&DIGEST.into())
                        || reference.len() != SIZE
                        || sha256(reference) != DIGEST
                    {
                        return Err(BAD);
                    }
                    steps.push(Step {
                        request: object([
                            ("op", "detail".into()),
                            ("protocol", VERSION.into()),
                            ("track", track.into()),
                            ("prepare", true.into()),
                        ]),
                        expected: Expected::Detail(detail),
                    });
                    for (offset, count) in [(123, 237), (SIZE - 37, 64), (0, SIZE)] {
                        let trailer = success(object([
                            ("track", track.into()),
                            ("offset", offset.into()),
                            ("mime", "audio/wav".into()),
                            ("size", SIZE.into()),
                            ("sha256", DIGEST.into()),
                        ]));
                        steps.push(Step {
                            request: object([
                                ("op", transport::READ.into()),
                                ("protocol", VERSION.into()),
                                ("track", track.into()),
                                ("sha256", DIGEST.into()),
                                ("offset", offset.into()),
                                ("count", count.into()),
                            ]),
                            expected: Expected::Audio {
                                trailer: trailer.line,
                                bytes: &reference[offset..(offset + count).min(SIZE)],
                            },
                        });
                    }
                    &["catalog.read", "audio.read", "session.observe"]
                }
            };
            Ok(Self {
                grant,
                scopes,
                remaining: steps.into(),
            })
        }

        pub(super) fn revoker(&self) -> Revoker {
            self.grant.revoker()
        }

        // A successful final flush seals input, without closing the host's
        // output path. Cancellation and expiry still override completion.
        pub(super) fn sealed(&mut self) -> Result<bool> {
            self.grant.live()?;
            Ok(self.remaining.is_empty())
        }

        pub(super) fn exchange(&mut self, line: &[u8], out: &mut impl io::Write) -> io::Result<()> {
            let denied = |e| io::Error::new(io::ErrorKind::PermissionDenied, e);
            if self.sealed().map_err(denied)? {
                return Err(denied(DENIED));
            }
            let result = self
                .prepare(line)
                .map_err(denied)
                .and_then(|frame| self.grant.write_checked(&frame, out));
            if result.is_ok() {
                self.remaining.pop_front();
            } else if self.grant.live().is_ok() {
                self.grant.revoker.revoke();
            }
            result
        }

        fn prepare(&mut self, line: &[u8]) -> Result<Frame> {
            let step = self.remaining.front().ok_or(DENIED)?;
            let frame = self.grant.authorized(line, transport::dispatch, |input| {
                if input != &step.request || line[..line.len() - 1].contains(&b'\n') {
                    return Err(DENIED);
                }
                Ok(Admission::Standard(self.scopes))
            })?;
            step.expected.check(&frame)?;
            Ok(frame)
        }
    }

    impl Drop for Observer<'_> {
        fn drop(&mut self) {
            self.grant.revoker.revoke();
        }
    }
}

#[cfg(test)]
#[path = "listener_tests.rs"]
mod tests;
