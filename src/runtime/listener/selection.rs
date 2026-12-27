//! A host can bind a private channel to a single selected original.
//! No authentication, socket, persistent grant, controller or operator role.
use super::*;
use crate::catalog::string;

const SCOPES: &[&str] = &["catalog.read", "session.observe", "audio.read"];
const BLOCK: u64 = 128 * 1024;
const CATALOG: usize = 1 << 20;

enum Phase {
    Capabilities,
    State,
    Browse(Vec<Value>),
    Listen { id: String, hash: String, size: u64 },
}

enum Request {
    Capabilities,
    State,
    Search,
    Detail(usize),
    Range(u64, u64),
}

fn number(req: &Value, field: &str) -> Result<u64> {
    req.get(field).and_then(Value::as_u64).ok_or(BAD)
}

impl Phase {
    fn admit(&self, req: &Value) -> Result<Request> {
        let Value::Object(map) = req else {
            return Err(BAD);
        };
        let exact = |keys: &[&str]| {
            map.len() == keys.len() + 2
                && map.contains_key("protocol")
                && keys.iter().all(|k| map.contains_key(*k))
        };
        match (self, string(req, "op")?) {
            (Self::Capabilities, "capabilities") if exact(&[]) => Ok(Request::Capabilities),
            (Self::State, "state") if exact(&["session"]) => Ok(Request::State),
            (Self::Browse(_), "search")
                if number(req, "limit")? == 32
                    && (exact(&["query", "limit"])
                        || exact(&["query", "limit", "after"]) && number(req, "after")? > 0) =>
            {
                Ok(Request::Search)
            }
            (Self::Browse(items), "detail")
                if exact(&["track", "prepare"])
                    && req.get("prepare") == Some(&Value::Bool(true)) =>
            {
                let id = string(req, "track")?;
                let i = items
                    .iter()
                    .position(|v| string(v, "id") == Ok(id))
                    .ok_or(DENIED)?;
                Ok(Request::Detail(i))
            }
            (Self::Listen { id, hash, size }, transport::READ)
                if exact(&["track", "sha256", "offset", "count"]) =>
            {
                if string(req, "track")? != id || string(req, "sha256")? != hash {
                    return Err("changed");
                }
                let offset = number(req, "offset")?;
                let count = number(req, "count")?;
                if offset >= *size || !(1..=BLOCK).contains(&count) {
                    return Err("range");
                }
                Ok(Request::Range(offset, count.min(size - offset)))
            }
            _ => Err(DENIED),
        }
    }
}

// Restrict both the projected wire result and the fields used for comparison.
// No paths, lyrics, raw tags, artwork, playlist or sibling context.
fn item(v: &Value) -> Result<Value> {
    let audio = v.get("audio").ok_or(BAD)?;
    let mut out = std::collections::BTreeMap::new();
    for key in [
        "id", "seq", "version", "sha256", "size", "mime", "title", "artist", "album",
    ] {
        out.insert(key.into(), v.get(key).ok_or(BAD)?.clone());
    }
    let mut format = std::collections::BTreeMap::new();
    for key in ["codec", "channels", "sample_rate", "bits"] {
        format.insert(key.into(), audio.get(key).ok_or(BAD)?.clone());
    }
    out.insert("audio".into(), Value::Object(format));
    if v.get("source_tags_only") == Some(&true.into()) {
        out.insert("source_tags_only".into(), true.into());
    }
    Ok(Value::Object(out))
}

pub(super) struct Selected<'a> {
    grant: Listener<'a>,
    phase: Phase,
    generation: String,
}

impl<'a> Selected<'a> {
    pub(super) fn new(grant: Listener<'a>) -> Result<Self> {
        if grant.controller.is_some()
            || grant.negotiated
            || grant.lifetime > Duration::from_secs(300)
        {
            return Err(DENIED);
        }
        let generation = grant.engine.catalog_generation()?;
        Ok(Self {
            grant,
            phase: Phase::Capabilities,
            generation,
        })
    }

    fn next(&mut self, line: &[u8]) -> Result<Frame> {
        if line
            .strip_suffix(b"\n")
            .is_none_or(|body| body.contains(&b'\n'))
        {
            return Err(BAD);
        }
        let mut request = None;
        let phase = &self.phase;
        let generation = &self.generation;
        let slot = self.grant.slot;
        let dispatch = |engine: &Engine, req: &Value| match string(req, "op")? {
            "detail" => Ok(success(
                engine.selected_detail(generation, string(req, "track")?)?,
            )),
            transport::READ => Frame::audio(req, engine.selected_audio(generation, req)?),
            // A published selection has a new, private, read-only slot.
            // Do not load a persistent room or create its lock file.
            "state" if engine.published()? => {
                Ok(empty_reply(slot, &format!("{}.0", storage::nonce()?)))
            }
            "state" => transport::dispatch(engine, req),
            _ => Err(DENIED),
        };
        let result = self.grant.authorized(line, dispatch, |v| {
            request = Some(phase.admit(v)?);
            Ok(SCOPES)
        })?;
        if self.grant.engine.catalog_generation()? != self.generation {
            return Err("changed");
        }
        match request.ok_or(BAD)? {
            Request::Capabilities => {
                self.phase = Phase::State;
                Ok(result)
            }
            Request::State => {
                if !empty_state(&result.line, self.grant.slot)? {
                    return Err(DENIED);
                }
                self.phase = Phase::Browse(Vec::new());
                Ok(result)
            }
            Request::Search => {
                let page = json::parse(&result.line)?;
                let data = page.get("result").ok_or(BAD)?;
                let rows = data.get("items").and_then(Value::as_array).ok_or(BAD)?;
                if rows.len() > 32 {
                    return Err(BAD);
                }
                let mut items = Vec::new();
                let mut visible = Vec::new();
                for row in rows {
                    if string(row, "catalog_generation")? != self.generation {
                        return Err("changed");
                    }
                    let v = item(row)?;
                    items.push(v.clone());
                    let Value::Object(mut map) = v else {
                        return Err(BAD);
                    };
                    map.insert("catalog_generation".into(), self.generation.as_str().into());
                    visible.push(Value::Object(map));
                }
                let mut page = object([
                    ("items", Value::Array(visible)),
                    ("next", data.get("next").ok_or(BAD)?.clone()),
                ]);
                if let (Value::Object(ref mut map), Some(display)) =
                    (&mut page, data.get("display_generation"))
                {
                    map.insert("display_generation".into(), display.clone());
                }
                self.phase = Phase::Browse(items);
                Ok(success(page))
            }
            Request::Detail(i) => {
                let Phase::Browse(items) = &self.phase else {
                    return Err(BAD);
                };
                let detail = json::parse(&result.line)?;
                let selected = item(detail.get("result").ok_or(BAD)?)?;
                let hash = string(&selected, "sha256")?;
                let size = number(&selected, "size")?;
                let mut expected = items[i].clone();
                if string(&expected, "sha256")?.is_empty() {
                    if let Value::Object(ref mut row) = expected {
                        row.insert("sha256".into(), hash.into());
                    }
                }
                if selected != expected || !hex(hash, 64) || size == 0 {
                    return Err("changed");
                }
                self.phase = Phase::Listen {
                    id: string(&selected, "id")?.to_owned(),
                    hash: hash.to_owned(),
                    size,
                };
                let Value::Object(mut map) = selected else {
                    return Err(BAD);
                };
                map.insert("tags".into(), Value::Null);
                Ok(success(Value::Object(map)))
            }
            Request::Range(offset, n) => {
                let Phase::Listen { id, hash, size } = &self.phase else {
                    return Err(BAD);
                };
                let reply = json::parse(&result.line)?;
                let row = reply.get("result").ok_or(BAD)?;
                if result.bytes.len() as u64 != n
                    || number(row, "offset")? != offset
                    || number(row, "size")? != *size
                    || string(row, "track")? != id
                    || string(row, "sha256")? != hash
                {
                    return Err("changed");
                }
                Ok(result)
            }
        }
    }

    // A refusal is terminal. Never attempt a second frame after a partial write.
    pub(super) fn exchange(&mut self, line: &[u8], out: &mut impl io::Write) -> io::Result<()> {
        let result = self.next(line).and_then(bounded);
        let failed = result.is_err();
        let write = self.grant.write_checked(&transport::respond(result), out);
        if failed || write.is_err() {
            self.grant.revoker.revoke();
        }
        write
    }

    pub(super) fn stdio(
        mut self,
        input: impl io::BufRead,
        mut output: impl io::Write,
    ) -> io::Result<()> {
        let stop = self.grant.revoker();
        super::super::frame_loop(
            input,
            || stop.retired(),
            |line, _| self.exchange(line, &mut output),
        )
    }
}

impl Drop for Selected<'_> {
    fn drop(&mut self) {
        self.grant.revoker.revoke();
    }
}

// The envelope limit includes LF. Binary payload and trailer have their
// own smaller bounds. Apply this only to the projected, outbound frame.
fn bounded(frame: Frame) -> Result<Frame> {
    if frame.line.len() >= CATALOG {
        return Err("range");
    }
    Ok(frame)
}

#[cfg(test)]
#[test]
fn projected_wire_limit_counts_lf() {
    let make = |n| success(object([("title", Value::from("x".repeat(n)))]));
    let overhead = make(0).line.len() + 1;
    assert!(bounded(make(CATALOG - overhead)).is_ok());
    assert!(matches!(
        bounded(make(CATALOG - overhead + 1)),
        Err("range")
    ));
}
