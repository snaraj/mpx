//! One host-created grant per private stdio channel. No network accept loop.
//! The host binds the engine, lifetime and role outside the request stream.
use crate::{
    json::{self, object, Value},
    storage,
    transport::{self, Frame},
    Engine, Result,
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
    super::frames(
        io::stdin().lock(),
        io::stdout().lock(),
        |line| channel.reply(line),
        |_, _| {},
        || false,
    )
    .map_err(|_| super::IO)
}

struct Listener<'a> {
    engine: &'a Engine,
    library: &'a str,
    slot: u64,
    controller: Option<String>,
    issued: SystemTime,
    started: Instant,
    lifetime: Duration,
    revoked: bool,
    negotiated: bool,
    observed: bool,
}

fn success(value: Value) -> Frame {
    object([("ok", true.into()), ("result", value)])
        .stringify()
        .into()
}

impl<'a> Listener<'a> {
    fn new(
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
            revoked: false,
            negotiated: false,
            observed: false,
        })
    }

    fn live(&mut self) -> Result<()> {
        if self.revoked {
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

    fn revoke(&mut self) {
        self.revoked = true;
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

    fn reply(&mut self, line: &[u8]) -> Frame {
        transport::respond(self.request(line))
    }

    fn request(&mut self, line: &[u8]) -> Result<Frame> {
        self.live()?;
        if !line.ends_with(b"\n") {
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
            return Ok(self.capabilities());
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
                self.revoke();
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
            transport::dispatch(self.engine, &request)
        };
        if state {
            self.observed = result.is_ok();
        }
        if control && matches!(result, Err("changed")) {
            self.observed = false;
        }
        // Suppress a late read, including the binary payload, on expiry.
        // An already committed control must be reconciled by a fresh poll.
        self.live()?;
        result
    }
}

#[cfg(test)]
#[path = "listener_tests.rs"]
mod tests;
