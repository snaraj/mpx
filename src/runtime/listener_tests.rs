use super::*;
use crate::runtime::tests::Volume;
use crate::{catalog_tests::flac, codec::sha256, scan};
use std::fs;

fn fixture() -> (Volume, Engine, String, Vec<u8>) {
    let volume = Volume::new();
    let media = volume.0.join("media");
    fs::create_dir(&media).unwrap();
    let data = flac(&["TITLE=Sample"], false);
    fs::write(media.join("sample.flac"), &data).unwrap();
    scan(&volume.0, &media, false).unwrap();
    let engine = Engine::open(&volume.0).unwrap();
    let page = engine.request(&object([("op", "search".into())])).unwrap();
    let id = page.get("items").unwrap().as_array().unwrap()[0]
        .get("id")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    (volume, engine, id, data)
}

const CAPS: &str = r#"{"op":"capabilities","protocol":1}"#;
const STATE: &str = r#"{"op":"state","protocol":1,"session":2}"#;

fn exchange(ch: &mut Listener, actor: &str, req: &str, error: Option<&str>) -> (Value, Vec<u8>) {
    let frame = ch.reply(format!("{req}\n").as_bytes());
    let reply = json::parse(&frame.line).unwrap();
    let sample = object([
        ("actor", actor.into()),
        ("request", json::parse(req).unwrap()),
        ("reply", reply.clone()),
        (
            "payload_hex",
            frame
                .bytes
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
                .into(),
        ),
    ]);
    println!("vector {}", sample.stringify());
    if let Some(error) = error {
        assert!(frame.bytes.is_empty());
        assert_eq!(
            reply,
            object([("ok", false.into()), ("error", error.into())])
        );
        return (Value::Null, vec![]);
    }
    assert_eq!(reply.get("ok"), Some(&true.into()), "{req}: {reply:?}");
    (reply.get("result").unwrap().clone(), frame.bytes)
}

fn ok(ch: &mut Listener, actor: &str, req: &str) -> Value {
    exchange(ch, actor, req, None).0
}
fn deny(ch: &mut Listener, actor: &str, req: &str, err: &str) {
    exchange(ch, actor, req, Some(err));
}

fn control(state: &Value, action: &str, params: &str) -> String {
    let rev = state.get("session_rev").unwrap().as_str().unwrap();
    format!(
        r#"{{"op":"control","protocol":1,"session":2,"session_rev":"{rev}","action":"{action}"{params}}}"#
    )
}

#[test]
fn controller_race_revocation_and_independent_grants() {
    let (_volume, engine, id, data) = fixture();
    let mut a = Listener::new(&engine, "demo", 2, 600, true).unwrap();
    let mut b = Listener::new(&engine, "demo", 2, 600, true).unwrap();
    let mut c = Listener::new(&engine, "demo", 2, 600, false).unwrap();
    deny(&mut a, "A", STATE, "negotiation_required");
    deny(
        &mut a,
        "A",
        r#"{"op":"capabilities","protocol":99}"#,
        "unsupported_version",
    );
    let ca = ok(&mut a, "A", CAPS);
    let cb = ok(&mut b, "B", CAPS);
    assert_ne!(ca.get("controller"), cb.get("controller"));
    assert_eq!(ok(&mut c, "C", CAPS).get("controller"), Some(&Value::Null));
    let probe = ok(&mut a, "A", STATE);
    let start = control(
        &probe,
        "sequence",
        &format!(r#","tracks":["{id}","{id}","{id}","{id}"]"#),
    );
    deny(&mut b, "B", &start, "probe_required");
    deny(&mut c, "C", &start, "forbidden");
    let first = ok(&mut a, "A", &start);
    let second = ok(&mut a, "A", &control(&first, "next", ""));
    let seek = |state: &Value, ms: u64| {
        control(
            state,
            "seek",
            &format!(r#","track":"{id}","occurrence":2,"position_ms":{ms}"#),
        )
    };
    let third = ok(&mut a, "A", &seek(&second, 200));
    let paused = ok(&mut a, "A", &control(&third, "pause", ""));
    assert_eq!(paused.get("rev"), Some(&4u64.into()));
    assert_eq!(paused.get("owner"), ca.get("controller"));
    assert_eq!(ok(&mut b, "B", STATE), paused);
    let newer = ok(&mut a, "A", &seek(&paused, 500));
    assert_eq!(newer.get("position_ms"), Some(&500u64.into()));
    assert_eq!(newer.get("playing"), Some(&false.into()));
    assert_eq!(newer.get("rev"), Some(&5u64.into()));
    deny(&mut b, "B", &seek(&paused, 800), "changed");
    deny(&mut b, "B", &seek(&newer, 800), "probe_required");
    assert_eq!(ok(&mut b, "B", STATE), newer);
    let read = format!(
        r#"{{"op":"read_binary","protocol":1,"track":"{id}","sha256":"{}","offset":0,"count":4}}"#,
        sha256(&data)
    );
    assert_eq!(exchange(&mut a, "A", &read, None).1, b"fLaC");
    ok(&mut a, "A", r#"{"op":"revoke","protocol":1}"#);
    for req in [
        CAPS,
        STATE,
        &read,
        &seek(&newer, 100),
        r#"{"op":"search","protocol":1}"#,
        r#"{"op":"playlists","action":"list","protocol":1}"#,
        r#"{"op":"cover","hash":"x","protocol":1}"#,
    ] {
        deny(&mut a, "A", req, "revoked");
    }
    assert_eq!(ok(&mut b, "B", STATE), newer);
    assert_eq!(exchange(&mut b, "B", &read, None).1, b"fLaC");
    let moved = ok(
        &mut b,
        "B",
        &control(
            &newer,
            "take",
            &format!(r#","track":"{id}","occurrence":2"#),
        ),
    );
    assert_eq!(moved.get("owner"), cb.get("controller"));
    assert_eq!(moved.get("playing"), Some(&false.into()));
    assert_eq!(ok(&mut c, "C", STATE), moved);
    c.started -= Duration::from_secs(601);
    deny(&mut c, "C", &read, "expired");
    c.started = Instant::now();
    deny(&mut c, "C", CAPS, "expired");
}

#[test]
fn scope_is_host_bound_and_truncated_commands_do_not_commit() {
    let (_volume, engine, _, _) = fixture();
    for (label, slot, seconds) in [
        ("", 2, 10),
        ("a/b", 1, 1),
        ("abc", 0, 10),
        ("abc", 9, 10),
        ("abc", 1, 0),
        ("abc", 1, 86_401),
    ] {
        assert!(Listener::new(&engine, label, slot, seconds, false).is_err());
    }
    let mut ch = Listener::new(&engine, "demo", 2, 60, true).unwrap();
    ok(&mut ch, "D", CAPS);
    let prior = ok(&mut ch, "D", STATE);
    for req in [
        r#"{"protocol":1,"op":"state","session":1}"#,
        r#"{"protocol":1,"op":"state"}"#,
        r#"{"protocol":1,"op":"state","session":2,"client":"other"}"#,
        r#"{"protocol":1,"op":"search","library":"other"}"#,
        r#"{"protocol":1,"op":"search","grant":"other"}"#,
        r#"{"protocol":1,"op":"playlists","action":"put"}"#,
        r#"{"protocol":1,"op":"playlists","action":"delete"}"#,
        r#"{"protocol":1,"op":"organize"}"#,
        r#"{"protocol":1,"op":"control","session":2,"action":"select","here":true}"#,
        r#"{"protocol":1,"op":"revoke","client":"other"}"#,
        r#"{"protocol":1,"op":"read"}"#,
    ] {
        deny(&mut ch, "D", req, DENIED);
    }
    assert_eq!(
        ch.request(control(&prior, "clear", "").as_bytes()).err(),
        Some(BAD)
    );
    assert_eq!(ok(&mut ch, "D", STATE), prior);
    deny(
        &mut ch,
        "D",
        r#"{"op":"state","session":2}"#,
        "unsupported_version",
    );
    deny(&mut ch, "D", STATE, "negotiation_required");
    ok(&mut ch, "D", CAPS);
    ch.issued += Duration::from_secs(300);
    deny(&mut ch, "D", STATE, "expired");
}

#[test]
fn shelf_only_advertises_available_artwork_operations() {
    let volume = Volume::new();
    let media = volume.0.join("media");
    fs::create_dir(&media).unwrap();
    fs::write(media.join("cover.flac"), flac(&["TITLE=Cover"], true)).unwrap();
    scan(&volume.0, &media, false).unwrap();
    storage::subdir(&volume.0.join("sleeves-v1")).unwrap();
    let engine = Engine::open(&volume.0).unwrap();
    let operator = object([("op", "search".into()), ("shelf", "".into())]);
    let mut expected = engine.request(&operator).unwrap();
    assert_eq!(expected.get("previews"), Some(&Value::Bool(true)));
    if let Value::Object(ref mut fields) = expected {
        fields.insert("previews".into(), false.into());
    }
    for control in [false, true] {
        let mut ch = Listener::new(&engine, "demo", 2, 60, control).unwrap();
        ch.request(format!("{CAPS}\n").as_bytes()).unwrap();
        let page = ch
            .request(b"{\"op\":\"search\",\"shelf\":\"\",\"protocol\":1}\n")
            .unwrap();
        assert_eq!(
            json::parse(&page.line).unwrap().get("result"),
            Some(&expected)
        );
        assert!(matches!(
            ch.request(b"{\"op\":\"previews\",\"protocol\":1}\n"),
            Err(DENIED)
        ));
    }
}

fn verified(ch: &mut Listener, req: &str) -> (Value, Vec<u8>) {
    let frame = ch.reply(format!("{req}\n").as_bytes());
    let reply = json::parse(&frame.line).unwrap();
    assert_eq!(reply.get("ok"), Some(&true.into()));
    (reply.get("result").unwrap().clone(), frame.bytes)
}

#[test]
fn host_retires_in_flight_range_without_stalling_other_grants() {
    use std::sync::mpsc::sync_channel;
    let (_volume, engine, id, data) = fixture();
    let mut slow = Listener::new(&engine, "demo", 2, 600, false).unwrap();
    let mut peer = Listener::new(&engine, "demo", 2, 600, true).unwrap();
    let revoke = slow.revoker();
    verified(&mut slow, CAPS);
    let owner = verified(&mut peer, CAPS).0;
    let initial = verified(&mut peer, STATE).0;
    let req = control(
        &initial,
        "sequence",
        &format!(r#","tracks":["{id}","{id}"]"#),
    );
    let playing = verified(&mut peer, &req).0;
    assert_eq!(playing.get("owner"), owner.get("controller"));
    let range = format!(
        r#"{{"op":"read_binary","protocol":1,"track":"{id}","sha256":"{}","offset":3,"count":11}}"#,
        sha256(&data)
    );
    let line = format!("{range}\n");
    let timeout = Duration::from_secs(5);
    // Hold a real prepared range inside dispatch. The host must not need
    // the blocked channel's lock or a second message on that channel.
    std::thread::scope(|scope| {
        let (send, ready) = sync_channel(1);
        let (release, wait) = sync_channel(1);
        let expected = &data[3..14];
        let slow_ref = &mut slow;
        let pending = scope.spawn(move || {
            let result = slow_ref.request_with(line.as_bytes(), |engine, request| {
                let frame = transport::dispatch(engine, request)?;
                assert_eq!(frame.bytes, expected);
                send.send(()).unwrap();
                wait.recv_timeout(timeout).unwrap();
                Ok(frame)
            });
            let mut wire = Vec::new();
            transport::respond(result).write(&mut wire).unwrap();
            wire
        });
        ready.recv_timeout(timeout).unwrap();
        revoke.revoke();
        revoke.revoke();
        assert_eq!(verified(&mut peer, &range).1, expected);
        let current = verified(&mut peer, STATE).0;
        assert_eq!(current.get("owner"), owner.get("controller"));
        assert_eq!(current.get("session_rev"), playing.get("session_rev"));
        release.send(()).unwrap();
        let wire = pending.join().unwrap();
        assert_eq!(wire.first(), Some(&b'{'));
        assert_eq!(wire.last(), Some(&b'\n'));
        assert_eq!(
            json::parse(std::str::from_utf8(&wire).unwrap()).unwrap(),
            object([("ok", false.into()), ("error", "revoked".into())])
        );
    });
    for req in [CAPS, STATE, &range] {
        let frame = slow.reply(format!("{req}\n").as_bytes());
        assert!(frame.bytes.is_empty());
        assert_eq!(
            json::parse(&frame.line).unwrap().get("error"),
            Some(&"revoked".into())
        );
    }
    let mut fresh = Listener::new(&engine, "demo", 2, 600, false).unwrap();
    verified(&mut fresh, CAPS);
    revoke.revoke();
    assert_eq!(verified(&mut fresh, &range).1, &data[3..14]);
}

#[test]
fn host_revocation_wins_over_late_source_error_and_blocks_dispatch() {
    let (_volume, engine, _, _) = fixture();
    let mut ch = Listener::new(&engine, "demo", 2, 60, false).unwrap();
    verified(&mut ch, CAPS);
    let revoke = ch.revoker();
    let line = format!("{STATE}\n");
    let result = ch.request_with(line.as_bytes(), |_, _| {
        revoke.revoke();
        Err("unavailable")
    });
    assert_eq!(result.err(), Some("revoked"));
    let retry = ch.request_with(line.as_bytes(), |_, _| {
        panic!("retired grant reached engine")
    });
    assert_eq!(retry.err(), Some("revoked"));
    let mut other = Listener::new(&engine, "demo", 2, 60, false).unwrap();
    let over = format!(
        "{}{}\n",
        CAPS,
        " ".repeat(super::super::MAX_LINE - CAPS.len())
    );
    assert_eq!(other.request(over.as_bytes()).err(), Some(BAD));
    assert_eq!(
        other.request(line.as_bytes()).err(),
        Some("negotiation_required")
    );
    verified(&mut other, CAPS);
    let error = other.request_with(line.as_bytes(), |_, _| Err("unavailable"));
    assert_eq!(error.err(), Some("unavailable"));
}
