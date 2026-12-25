//! One request per invocation. The caller keeps the resident server connection.
use crate::json::{self, object, Value};
use crate::{room, Result};
use std::io::{self, Read, Write};

const LIMIT: usize = 65_536;
const BAD: &str = "invalid";

fn identifier(s: &str) -> Result<&str> {
    if (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        Ok(s)
    } else {
        Err(BAD)
    }
}

fn optional_id<'a>(state: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match state.get(key) {
        Some(Value::Null) => Ok(None),
        Some(Value::Str(s)) => identifier(s).map(Some),
        _ => Err(BAD),
    }
}

fn previous(input: impl Read, slot: u64) -> Result<Value> {
    let mut text = String::new();
    input
        .take((LIMIT + 1) as u64)
        .read_to_string(&mut text)
        .map_err(|_| BAD)?;
    if text.len() > LIMIT || text.strip_suffix('\n').unwrap_or(&text).contains('\n') {
        return Err(BAD);
    }
    let Value::Object(mut envelope) = json::parse(&text)? else {
        return Err(BAD);
    };
    if envelope.len() != 2 || envelope.remove("ok") != Some(true.into()) {
        return Err(BAD);
    }
    let state = envelope.remove("result").ok_or(BAD)?;
    if state.get("session").and_then(Value::as_u64) != Some(slot) {
        return Err("changed");
    }
    let rev = state.get("rev").and_then(Value::as_u64).ok_or(BAD)?;
    let (generation, sequence) = state
        .get("session_rev")
        .and_then(Value::as_str)
        .and_then(|s| s.split_once('.'))
        .ok_or(BAD)?;
    if generation.len() != 32
        || !generation
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || sequence != rev.to_string()
    {
        return Err(BAD);
    }
    let playing = state.get("playing").and_then(Value::as_bool).ok_or(BAD)?;
    let owner = optional_id(&state, "owner")?;
    if optional_id(&state, "track")?.is_none() && (playing || owner.is_some()) {
        return Err(BAD);
    }
    let queue = state
        .get("queue")
        .and_then(Value::as_array)
        .filter(|q| q.len() <= 500)
        .ok_or(BAD)?;
    for item in queue {
        identifier(item.as_str().ok_or(BAD)?)?;
    }
    Ok(state)
}

fn generate(args: &[String], input: impl Read) -> Result<Value> {
    let [number, action, rest @ ..] = args else {
        return Err(BAD);
    };
    let slot = number.parse::<u64>().map_err(|_| BAD)?;
    if number != &slot.to_string() {
        return Err(BAD);
    }
    let probe = object([("op", "state".into()), ("session", slot.into())]);
    room::session_slot(&probe, "state")?;
    if action == "state" && rest.is_empty() {
        return Ok(probe);
    }
    let [params @ .., flag, client] = rest else {
        return Err(BAD);
    };
    if flag != "--client" {
        return Err(BAD);
    }
    let client = identifier(client)?;
    let mut request = object([
        ("op", "control".into()),
        ("session", slot.into()),
        ("client", client.into()),
        ("action", action.as_str().into()),
    ]);
    let Value::Object(fields) = &mut request else {
        unreachable!()
    };
    match (action.as_str(), params) {
        ("play" | "pause" | "next" | "take", []) => {}
        ("select" | "enqueue", [id]) => {
            fields.insert("track".into(), identifier(id)?.into());
        }
        ("seek", [ms]) if !ms.is_empty() && ms.bytes().all(|b| b.is_ascii_digit()) => {
            fields.insert(
                "position_ms".into(),
                ms.parse::<u32>().map_err(|_| "range")?.into(),
            );
        }
        _ => return Err(BAD),
    }
    let state = previous(input, slot)?;
    if action != "take" && optional_id(&state, "owner")?.is_some_and(|owner| owner != client) {
        return Err("changed");
    }
    let occurrence = state.get("occurrence").and_then(Value::as_u64).ok_or(BAD)?;
    if matches!(action.as_str(), "take" | "seek" | "play" | "pause") {
        let track = optional_id(&state, "track")?.ok_or("missing")?;
        if matches!(action.as_str(), "take" | "seek") {
            fields.insert("track".into(), track.into());
            fields.insert("occurrence".into(), occurrence.into());
        }
    }
    // Rebuild from an allowlist. A scoped control must never carry legacy rev.
    fields.insert(
        "session_rev".into(),
        state.get("session_rev").ok_or(BAD)?.clone(),
    );
    room::session_slot(&request, "control")?;
    Ok(request)
}

pub fn run(args: &[String]) -> Result<()> {
    let request = generate(args, io::stdin().lock())?;
    writeln!(io::stdout().lock(), "{}", request.stringify()).map_err(|_| "unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{storage, Engine};

    fn emit(command: &str, reply: &str) -> Result<Value> {
        let args = command
            .split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>();
        generate(&args, reply.as_bytes())
    }

    #[test]
    fn rejects_ambiguous_inputs() {
        assert_eq!(
            emit("1 state", "").unwrap().stringify(),
            r#"{"op":"state","session":1}"#
        );
        let state = r#"{"ok":true,"result":{"session":1,"session_rev":"0123456789abcdef0123456789abcdef.2","rev":2,"owner":"abc","playing":true,"track":"a","occurrence":7,"queue":[]}}"#;
        for cmd in [
            "0 state",
            "9 state",
            "01 state",
            "1 state extra",
            "2 play --client abc",
            "1 play",
            "1 play --client other",
            "1 take --client ../bad",
            "1 seek -1 --client abc",
            "1 seek 4294967296 --client abc",
            "1 enqueue ../item --client abc",
            "1 clear --client abc",
            "1 next --client abc extra",
        ] {
            assert!(emit(cmd, state).is_err(), "{cmd}");
        }
        for bad in [
            String::new(),
            " ".repeat(LIMIT + 1),
            format!("{state}\n{state}\n"),
            state.replace("true", "false"),
            state.replace("session_rev", "old"),
            state.replace(".2", ".3"),
            state.replace("\"rev\":2", "\"rev\":2,\"rev\":2"),
            state.replace("\"owner\"", "\"unknown\""),
            state.replace("\"occurrence\":7", "\"occurrence\":null"),
        ] {
            assert!(emit("1 pause --client abc", &bad).is_err());
            assert!(emit("1 take --client xyz", &bad).is_err());
        }
        let seek = emit("1 seek 4294967295 --client abc", state).unwrap();
        assert_eq!(seek.get("position_ms"), Some(&u32::MAX.into()));
        assert_eq!(seek.get("occurrence"), Some(&7u64.into()));
        assert_eq!(seek.get("track"), Some(&"a".into()));
        assert!(seek.get("rev").is_none());
    }

    #[test]
    fn native_frames_guard_ownership_and_stale_commands() {
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(storage::nonce().unwrap());
        storage::subdir(&root).unwrap();
        let temp = Temp(root);
        let media = temp.0.join("media");
        let dir = temp.0.join("state");
        storage::subdir(&media).unwrap();
        storage::subdir(&dir).unwrap();
        std::fs::write(
            media.join("sample.flac"),
            crate::catalog_tests::flac(&[], false),
        )
        .unwrap();
        crate::scan(&dir, &media, false).unwrap();
        let engine = Engine::open(&dir).unwrap();
        let items = engine
            .request(&object([("op", "search".into()), ("query", "".into())]))
            .unwrap();
        let id = items.get("items").unwrap().as_array().unwrap()[0]
            .get("id")
            .unwrap()
            .as_str()
            .unwrap();
        let send = |req: Value| crate::reply(&engine, req.stringify().as_bytes());
        let step = |cmd: &str, prior: &str| {
            let line = send(emit(cmd, prior).unwrap());
            assert_eq!(json::parse(&line).unwrap().get("ok"), Some(&true.into()));
            line
        };
        let first = step("8 state", "");
        let start = step(&format!("8 select {id} --client a"), &first);
        let queued = step(&format!("8 enqueue {id} --client a"), &start);
        let stale = send(emit("8 pause --client a", &start).unwrap());
        assert_eq!(
            json::parse(&stale).unwrap().get("error"),
            Some(&"changed".into())
        );
        let paused = step("8 pause --client a", &queued);
        let seek = step("8 seek 4200 --client a", &paused);
        assert_eq!(emit("8 play --client b", &seek), Err("changed"));
        let moved = step("8 take --client b", &seek);
        let reply = json::parse(&moved).unwrap();
        let state = reply.get("result").unwrap();
        assert_eq!(state.get("owner"), Some(&"b".into()));
        assert_eq!(state.get("playing"), Some(&false.into()));
        assert_eq!(state.get("position_ms"), Some(&4200u64.into()));
        assert_eq!(emit("8 next --client a", &moved), Err("changed"));
        let playing = step("8 play --client b", &moved);
        let next = step("8 next --client b", &playing);
        let reply = json::parse(&next).unwrap();
        let state = reply.get("result").unwrap();
        assert_eq!(state.get("occurrence"), Some(&2u64.into()));
        assert!(state.get("position_ms").is_none());
        assert_eq!(state.get("queue"), Some(&Value::Array(vec![])));
    }
}
