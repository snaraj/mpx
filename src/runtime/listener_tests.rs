use super::*;
use crate::runtime::tests::Volume;
use crate::{catalog_tests::flac, codec::sha256, scan};
use std::fs;

fn fixture() -> (Volume, Engine, String, Vec<u8>) {
    padded_fixture(0)
}

fn padded_fixture(minimum: usize) -> (Volume, Engine, String, Vec<u8>) {
    let volume = Volume::new();
    let media = volume.0.join("media");
    fs::create_dir(&media).unwrap();
    let mut data = flac(&["TITLE=Sample"], false);
    data.resize(minimum.max(data.len()), 0xa5);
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

mod host_delivery {
    use super::*;
    use delivery::{PendingBinary, Reply};

    fn read(id: &str, data: &[u8]) -> String {
        format!(
            "{{\"op\":\"read_binary\",\"protocol\":1,\"track\":\"{id}\",\"sha256\":\"{}\",\"offset\":3,\"count\":1048576}}\n",
            sha256(data)
        )
    }

    fn binary<'grant, 'engine>(
        channel: &'grant mut Listener<'engine>,
        request: &str,
    ) -> PendingBinary<'grant, 'engine> {
        match channel.pending(request.as_bytes()) {
            Reply::Binary(pending) => pending,
            Reply::Json(_) => panic!("expected prepared range"),
        }
    }

    fn json_reply(channel: &mut Listener, line: &str) -> Value {
        let Reply::Json(frame) = channel.pending(format!("{line}\n").as_bytes()) else {
            panic!("unexpected binary payload");
        };
        assert!(frame.bytes.is_empty());
        json::parse(&frame.line).unwrap()
    }

    fn writer(
        write: impl FnMut(&[u8]) -> io::Result<usize>,
        flush: impl FnMut() -> io::Result<()>,
    ) -> impl io::Write {
        struct Sink<W, F>(W, F);
        impl<W, F> io::Write for Sink<W, F>
        where
            W: FnMut(&[u8]) -> io::Result<usize>,
            F: FnMut() -> io::Result<()>,
        {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0(bytes)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.1()
            }
        }
        Sink(write, flush)
    }

    #[test]
    fn healthy_short_writes_match_existing_frame_and_keep_channel_live() {
        let (_volume, engine, id, data) = padded_fixture(transport::MAX_BLOCK + 3);
        let mut channel = Listener::new(&engine, "demo", 2, 600, false).unwrap();
        let req = read(&id, &data);
        assert_eq!(
            json_reply(&mut channel, req.trim_end()).get("error"),
            Some(&"negotiation_required".into())
        );
        assert_eq!(json_reply(&mut channel, CAPS).get("ok"), Some(&true.into()));
        let mut expected = Vec::new();
        channel.reply(req.as_bytes()).write(&mut expected).unwrap();
        assert_eq!(&expected[8..8 + transport::MAX_BLOCK], &data[3..]);
        let mut wire = Vec::new();
        let mut flushes = 0;
        let mut interrupted = false;
        binary(&mut channel, &req)
            .write(&mut writer(
                |bytes| {
                    assert!(bytes.len() <= 16 * 1024);
                    if !interrupted {
                        interrupted = true;
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    let n = bytes.len().min(701);
                    wire.extend_from_slice(&bytes[..n]);
                    Ok(n)
                },
                || {
                    flushes += 1;
                    Ok(())
                },
            ))
            .unwrap();
        assert_eq!(flushes, 1);
        assert_eq!(wire, expected);
        assert_eq!(
            json_reply(&mut channel, STATE).get("ok"),
            Some(&true.into())
        );
    }

    #[test]
    fn revoked_before_write_or_during_short_write_never_sends_a_suffix() {
        let (_volume, engine, id, data) = fixture();
        let req = read(&id, &data);
        let mut reference = Listener::new(&engine, "demo", 2, 600, false).unwrap();
        verified(&mut reference, CAPS);
        let mut expected = Vec::new();
        reference
            .reply(req.as_bytes())
            .write(&mut expected)
            .unwrap();
        let end = 8 + data.len() - 3;
        // Before magic, inside both header words, inside a short final
        // payload, inside the trailer, before LF and just before flush.
        for stop in [
            0,
            1,
            6,
            11,
            end,
            end + 3,
            expected.len() - 1,
            expected.len(),
        ] {
            let mut channel = Listener::new(&engine, "demo", 2, 600, false).unwrap();
            verified(&mut channel, CAPS);
            let revoke = channel.revoker();
            let pending = binary(&mut channel, &req);
            if stop == 0 {
                revoke.revoke();
            }
            let mut wire = Vec::new();
            let result = pending.write(&mut writer(
                |bytes| {
                    assert!(wire.len() < stop, "extra write after byte {stop}");
                    let n = bytes.len().min(stop - wire.len());
                    wire.extend_from_slice(&bytes[..n]);
                    if wire.len() == stop {
                        revoke.revoke();
                    }
                    Ok(n)
                },
                || panic!("flushed a retired reply"),
            ));
            assert_eq!(result.unwrap_err().to_string(), "revoked");
            assert_eq!(wire, expected[..stop]);
            assert_eq!(
                json_reply(&mut channel, STATE).get("error"),
                Some(&"revoked".into())
            );
        }
    }

    #[test]
    fn retirement_during_interrupted_write_prevents_retry() {
        let (_volume, engine, id, data) = fixture();
        let mut channel = Listener::new(&engine, "demo", 2, 600, false).unwrap();
        verified(&mut channel, CAPS);
        let revoke = channel.revoker();
        let error = binary(&mut channel, &read(&id, &data))
            .write(&mut writer(
                |_| {
                    assert!(!revoke.retired(), "retried a retired write");
                    revoke.revoke();
                    Err(io::ErrorKind::Interrupted.into())
                },
                || panic!("flushed a retired reply"),
            ))
            .unwrap_err();
        assert_eq!(error.to_string(), "revoked");
    }

    #[test]
    fn stalled_payload_allows_retirement_and_independent_peer_delivery() {
        stalled_delivery(false);
    }

    #[test]
    fn stalled_expiry_preserves_peer_and_reconnect_requires_fresh_probes() {
        stalled_delivery(true);
    }

    fn stalled_delivery(expire: bool) {
        use std::sync::mpsc::sync_channel;
        let (_volume, engine, id, data) = padded_fixture(48 * 1024);
        let req = read(&id, &data);
        let mut peer = Listener::new(&engine, "demo", 2, 600, true).unwrap();
        verified(&mut peer, CAPS);
        let state = verified(&mut peer, STATE).0;
        let playing = verified(
            &mut peer,
            &control(&state, "select", &format!(r#","track":"{id}""#)),
        )
        .0;
        let lifetime = if expire { 1 } else { 600 };
        let reason = if expire { "expired" } else { "revoked" };
        let mut slow = Listener::new(&engine, "demo", 2, lifetime, false).unwrap();
        verified(&mut slow, CAPS);
        let revoke = slow.revoker();
        let deadline = slow.started + slow.lifetime;
        let pending = binary(&mut slow, &req);
        let timeout = Duration::from_secs(5);
        // Exercise both a short write and the largest already-admitted slice.
        let admitted = if expire { 37 } else { 16 * 1024 };
        let expected = std::thread::scope(|scope| {
            let (entered, blocked) = sync_channel(1);
            let (resume, wait) = sync_channel(1);
            let job = scope.spawn(move || {
                let mut wire = Vec::new();
                let result = pending.write(&mut writer(
                    |bytes| {
                        assert!(wire.len() <= 8);
                        if wire.len() == 8 {
                            assert_eq!(bytes.len(), 16 * 1024);
                            entered.send(()).unwrap();
                            wait.recv_timeout(timeout).unwrap();
                            wire.extend_from_slice(&bytes[..admitted]);
                            return Ok(admitted);
                        }
                        wire.extend_from_slice(bytes);
                        Ok(bytes.len())
                    },
                    || panic!("flushed a retired reply"),
                ));
                assert_eq!(result.unwrap_err().to_string(), reason);
                wire
            });
            blocked.recv_timeout(timeout).unwrap();
            if expire {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                assert!(Instant::now() >= deadline);
                assert!(!revoke.retired());
            } else {
                revoke.revoke();
            }
            // Finish the peer's read and state probe before unblocking the writer.
            let mut full = Vec::new();
            binary(&mut peer, &req).write(&mut full).unwrap();
            assert_eq!(&full[8..8 + data.len() - 3], &data[3..]);
            assert_eq!(verified(&mut peer, STATE).0, playing);
            resume.send(()).unwrap();
            assert_eq!(job.join().unwrap(), full[..8 + admitted]);
            full
        });
        assert_eq!(revoke.retired(), !expire);
        for request in [CAPS, STATE, req.trim_end()] {
            assert_eq!(json_reply(&mut slow, request).get("error"), Some(&reason.into()));
        }
        assert!(!peer.revoker().retired());
        let mut fresh = Listener::new(&engine, "demo", 2, 600, true).unwrap();
        assert_eq!(
            json_reply(&mut fresh, req.trim_end()).get("error"),
            Some(&"negotiation_required".into())
        );
        verified(&mut fresh, CAPS);
        assert_eq!(
            json_reply(&mut fresh, &control(&playing, "clear", "")).get("error"),
            Some(&"probe_required".into())
        );
        assert_eq!(verified(&mut fresh, STATE).0, playing);
        let mut wire = Vec::new();
        binary(&mut fresh, &req).write(&mut wire).unwrap();
        assert_eq!(wire, expected);
        assert_eq!(verified(&mut peer, STATE).0, playing);
    }

    #[test]
    fn expiry_during_write_is_terminal_without_a_trailer() {
        let (_volume, engine, id, data) = fixture();
        let req = read(&id, &data);
        // This older grant expires in the queue before ever seeing a writer.
        let mut queued = Listener::new(&engine, "demo", 2, 1, false).unwrap();
        verified(&mut queued, CAPS);
        let pending = binary(&mut queued, &req);
        let mut channel = Listener::new(&engine, "demo", 2, 1, false).unwrap();
        verified(&mut channel, CAPS);
        let start = channel.started;
        let mut calls = 0;
        let result = binary(&mut channel, &req).write(&mut writer(
            |_| {
                calls += 1;
                assert_eq!(calls, 1);
                std::thread::sleep(Duration::from_secs(1).saturating_sub(start.elapsed()));
                Ok(1)
            },
            || panic!("flushed an expired reply"),
        ));
        assert_eq!(result.unwrap_err().to_string(), "expired");
        assert_eq!(calls, 1);
        let mut wire = Vec::new();
        assert_eq!(pending.write(&mut wire).unwrap_err().to_string(), "expired");
        assert!(wire.is_empty());
        channel.started = Instant::now();
        channel.issued = SystemTime::now();
        assert_eq!(
            json_reply(&mut channel, CAPS).get("error"),
            Some(&"expired".into())
        );
    }

    #[test]
    fn discarded_failed_and_late_flushed_replies_cannot_be_reused() {
        let (_volume, engine, id, data) = fixture();
        let req = read(&id, &data);
        let prepared = || {
            let mut ch = Listener::new(&engine, "demo", 2, 600, false).unwrap();
            verified(&mut ch, CAPS);
            ch
        };
        let mut channel = prepared();
        drop(binary(&mut channel, &req));
        assert!(channel.revoker().retired());

        let mut channel = prepared();
        let error = binary(&mut channel, &req)
            .write(&mut writer(|_| Ok(0), || panic!("flush after zero write")))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert!(channel.revoker().retired());

        let mut channel = prepared();
        let error = binary(&mut channel, &req)
            .write(&mut writer(
                |bytes| Ok(bytes.len()),
                || Err(io::ErrorKind::BrokenPipe.into()),
            ))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(channel.revoker().retired());

        let mut channel = prepared();
        let revoke = channel.revoker();
        let error = binary(&mut channel, &req)
            .write(&mut writer(
                |bytes| Ok(bytes.len()),
                || {
                    revoke.revoke();
                    Ok(())
                },
            ))
            .unwrap_err();
        assert_eq!(error.to_string(), "revoked");
    }

    #[test]
    fn stdio_preserves_json_and_mpx1_through_short_reads_writes_and_eof() {
        let (_volume, engine, id, data) = padded_fixture(48 * 1024);
        let req = read(&id, &data);
        let stale = req.replace(&sha256(&data), &"0".repeat(64));
        // Offset validation precedes the stale digest check at EOF.
        let eof = stale.replace("\"offset\":3", &format!("\"offset\":{}", data.len()));
        let input = format!(
            "{CAPS}\n{stale}{eof}{req}{STATE}\n{{\"op\":\"revoke\",\"protocol\":1}}\n{req}"
        );
        let mut reference = Listener::new(&engine, "demo", 2, 600, false).unwrap();
        let mut expected = Vec::new();
        for line in input.split_inclusive('\n') {
            let frame = reference.reply(line.as_bytes());
            if line == stale || line == eof {
                assert!(frame.bytes.is_empty());
                let error = if line == eof { "range" } else { "changed" };
                assert_eq!(
                    json::parse(&frame.line).unwrap().get("error"),
                    Some(&error.into())
                );
            }
            if !frame.bytes.is_empty() {
                assert_eq!(frame.bytes, data[3..]);
            }
            frame.write(&mut expected).unwrap();
        }
        let mut channel = Listener::new(&engine, "demo", 2, 600, false).unwrap();
        let mut wire = Vec::new();
        let mut flushes = 0;
        channel
            .stdio(
                io::BufReader::with_capacity(3, input.as_bytes()),
                writer(
                    |bytes| {
                        assert!(bytes.len() <= 16 * 1024);
                        let n = bytes.len().min(7);
                        wire.extend_from_slice(&bytes[..n]);
                        Ok(n)
                    },
                    || {
                        flushes += 1;
                        Ok(())
                    },
                ),
            )
            .unwrap();
        assert_eq!(flushes, 7);
        assert_eq!(wire, expected);
        assert!(channel.revoker().retired());
        assert!(wire.windows(4).any(|bytes| bytes == b"\0MPX"));
    }

    #[test]
    fn stdio_rejects_expired_truncated_and_oversize_without_payload() {
        let (_volume, engine, id, data) = fixture();
        let req = read(&id, &data);
        let mut channel = Listener::new(&engine, "demo", 2, 600, false).unwrap();
        let mut wire = Vec::new();
        channel.stdio(io::empty(), &mut wire).unwrap();
        assert!(wire.is_empty());
        verified(&mut channel, CAPS);
        channel.stdio(req.trim_end().as_bytes(), &mut wire).unwrap();
        assert_eq!(
            json::parse(std::str::from_utf8(&wire).unwrap())
                .unwrap()
                .get("error"),
            Some(&"invalid".into())
        );
        channel.started -= Duration::from_secs(601);
        wire.clear();
        let mut input = io::Cursor::new(format!(
            "{req}{}\n{req}",
            "x".repeat(crate::runtime::MAX_LINE + 4)
        ));
        channel.stdio(&mut input, &mut wire).unwrap();
        let tail = b"{\"ok\":false,\"error\":\"invalid\"}\n";
        let denial = wire.strip_suffix(tail).unwrap();
        assert_eq!(
            json::parse(std::str::from_utf8(denial).unwrap())
                .unwrap()
                .get("error"),
            Some(&"expired".into())
        );
        assert_eq!(
            input.position() as usize,
            req.len() + crate::runtime::MAX_LINE + 1
        );
    }

    #[test]
    fn stdio_stale_and_unterminated_controls_leave_the_occurrence_unchanged() {
        let (_volume, engine, id, _) = fixture();
        let mut channel = Listener::new(&engine, "demo", 2, 600, true).unwrap();
        verified(&mut channel, CAPS);
        let before = verified(&mut channel, STATE).0;
        let select = control(&before, "select", &format!(r#","track":"{id}""#));
        let mut wire = Vec::new();
        let input = format!("{select}\n{select}\n{select}\n{STATE}\n");
        channel.stdio(input.as_bytes(), &mut wire).unwrap();
        let replies: Vec<_> = std::str::from_utf8(&wire)
            .unwrap()
            .lines()
            .map(|line| json::parse(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 4);
        let playing = replies[0].get("result").unwrap();
        assert_eq!(playing.get("playing"), Some(&true.into()));
        assert_eq!(replies[1].get("error"), Some(&"changed".into()));
        assert_eq!(replies[2].get("error"), Some(&"probe_required".into()));
        assert_eq!(replies[3].get("result"), Some(playing));
        wire.clear();
        channel
            .stdio(control(playing, "pause", "").as_bytes(), &mut wire)
            .unwrap();
        assert_eq!(
            json::parse(std::str::from_utf8(&wire).unwrap())
                .unwrap()
                .get("error"),
            Some(&"invalid".into())
        );
        assert_eq!(verified(&mut channel, STATE).0, *playing);
    }

    #[test]
    fn stdio_stops_on_torn_payload_before_reading_the_next_request() {
        let (_volume, engine, id, data) = fixture();
        let req = read(&id, &data);
        for revoke in [true, false] {
            let mut channel = Listener::new(&engine, "demo", 2, 600, false).unwrap();
            verified(&mut channel, CAPS);
            let latch = channel.revoker();
            let mut input = io::Cursor::new(format!("{req}{STATE}\n"));
            let mut sent = Vec::new();
            let error = channel
                .stdio(
                    &mut input,
                    writer(
                        |bytes| {
                            assert!(!latch.retired(), "retried after retirement");
                            if sent.len() == 11 {
                                return Err(io::ErrorKind::BrokenPipe.into());
                            }
                            let n = bytes.len().min(11 - sent.len());
                            sent.extend_from_slice(&bytes[..n]);
                            if revoke && sent.len() == 11 {
                                latch.revoke();
                            }
                            Ok(n)
                        },
                        || panic!("flushed a torn frame"),
                    ),
                )
                .unwrap_err();
            let expected = if revoke {
                io::ErrorKind::PermissionDenied
            } else {
                io::ErrorKind::BrokenPipe
            };
            assert_eq!(error.kind(), expected);
            assert!(latch.retired());
            assert_eq!(input.position() as usize, req.len());
            assert_eq!(
                transport::length(sent[..8].try_into().unwrap()).unwrap(),
                data.len() - 3
            );
            assert_eq!(sent[8..], data[3..6]);
        }
    }
}
