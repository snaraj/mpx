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

    pub(super) fn writer(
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

mod offline_profiles {
    use super::*;
    use offline::{Observer, Profile};

    const HASH: &str = "0a90d04342bfc159bae46c1dfd351be1d646c6378b5d60b7aee3c722b48c38db";

    struct Fixture {
        volume: Volume,
        engine: Engine,
        detail: Value,
        reference: Vec<u8>,
        lines: [String; 6],
    }

    impl Fixture {
        fn new() -> Self {
            // Generate a four-second stereo PCM16 recording. The independent
            // reference below uses a literal header and never reads the file.
            let data = 44_100u32 * 4 * 2 * 2;
            let mut wav = b"RIFF".to_vec();
            wav.extend((data + 36).to_le_bytes());
            wav.extend(b"WAVEfmt ");
            wav.extend(16u32.to_le_bytes());
            wav.extend(1u16.to_le_bytes());
            wav.extend(2u16.to_le_bytes());
            wav.extend(44_100u32.to_le_bytes());
            wav.extend(176_400u32.to_le_bytes());
            wav.extend(4u16.to_le_bytes());
            wav.extend(16u16.to_le_bytes());
            wav.extend(b"data");
            wav.extend(data.to_le_bytes());
            assert_eq!(wav.len(), 44);
            wav.resize(44 + data as usize, 0);
            let mut reference = b"RIFF\x64\xc4\x0a\0WAVEfmt \x10\0\0\0\x01\0\x02\0\
                \x44\xac\0\0\x10\xb1\x02\0\x04\0\x10\0data\x40\xc4\x0a\0"
                .to_vec();
            reference.resize(705_644, 0);
            assert_eq!(sha256(&reference), HASH);

            let volume = Volume::new();
            let media = volume.0.join("fixture");
            fs::create_dir(&media).unwrap();
            fs::write(media.join("silence.wav"), wav).unwrap();
            assert_eq!(scan(&volume.0, &media, true), Ok(1));
            let engine = Engine::open(&volume.0).unwrap();
            // Only the fixture host looks up the fresh identity. Defer the
            // real checksum until the channel admits the prepared detail.
            let page = engine.request(&object([("op", "search".into())])).unwrap();
            let item = &page.get("items").unwrap().as_array().unwrap()[0];
            let id = crate::catalog::string(item, "id").unwrap();
            let mut detail = engine
                .request(&object([("op", "detail".into()), ("track", id.into())]))
                .unwrap();
            let Value::Object(fields) = &mut detail else {
                panic!()
            };
            assert_eq!(fields.insert("sha256".into(), HASH.into()), Some("".into()));
            let read = |offset: usize, count: usize| {
                format!(
                    "{{\"op\":\"read_binary\",\"protocol\":1,\"track\":\"{id}\",\
                     \"sha256\":\"{HASH}\",\"offset\":{offset},\"count\":{count}}}\n"
                )
            };
            let lines = [
                format!("{CAPS}\n"),
                format!("{STATE}\n"),
                format!(
                    "{{\"op\":\"detail\",\"prepare\":true,\"protocol\":1,\"track\":\"{id}\"}}\n"
                ),
                read(123, 237),
                read(705_607, 64),
                read(0, 705_644),
            ];
            Self {
                volume,
                engine,
                detail,
                reference,
                lines,
            }
        }

        fn read(&self) -> Profile<'_> {
            Profile::Read {
                detail: &self.detail,
                reference: &self.reference,
            }
        }

        fn at(&self, n: usize) -> Observer<'_> {
            let mut ch = Observer::open(&self.engine, "demo", 2, 300, self.read()).unwrap();
            for line in &self.lines[..n] {
                ch.exchange(line.as_bytes(), &mut io::sink()).unwrap();
            }
            ch
        }
    }

    fn denied(ch: &mut Observer, input: &[u8]) {
        let mut wire = Vec::new();
        assert!(ch.exchange(input, &mut wire).is_err());
        assert!(wire.is_empty());
    }

    #[test]
    fn transcripts_match_both_pins_and_preserve_ordinary_observer() {
        let f = Fixture::new();
        let mut ordinary = Listener::new(&f.engine, "demo", 2, 600, false).unwrap();
        let mut wire = Vec::new();
        ordinary
            .reply(f.lines[0].as_bytes())
            .write(&mut wire)
            .unwrap();
        assert_eq!(wire, concat!(
            r#"{"ok":true,"result":{"audio":"MPX1","controller":null,"library":"demo","protocol":1,"#,
            r#""scopes":["catalog.read","art.read","audio.read","session.observe","playlist.read"],"session":2}}"#,
            "\n"
        ).as_bytes());
        let state = verified(&mut ordinary, STATE).0;
        let rev = crate::catalog::string(&state, "session_rev").unwrap();
        let field = |key| crate::catalog::string(&f.detail, key).unwrap();
        // Compare complete canonical JSONL rows including the actual MPX1
        // headers and payload hashes. Map only the four generated identities.
        for (profile, rows, pin) in [
            (
                Profile::Probe,
                2,
                "dcdac2a31e9fae656ebf8f93396270843171630f0b0de0c70a8345a6278d4dca",
            ),
            (
                f.read(),
                6,
                "6c19ede6bef1471160c2a7f96c59a3468342102b78d4f67bd0113c9a3816c4f4",
            ),
        ] {
            let mut ch = Observer::open(&f.engine, "demo", 2, 300, profile).unwrap();
            let latch = ch.revoker();
            let mut transcript = String::new();
            for (i, line) in f.lines.iter().take(rows).enumerate() {
                assert_eq!(ch.sealed(), Ok(false));
                let mut wire = Vec::new();
                ch.exchange(line.as_bytes(), &mut wire).unwrap();
                if i == 0 {
                    let scopes = if rows == 2 {
                        r#"["session.observe"]"#
                    } else {
                        r#"["catalog.read","audio.read","session.observe"]"#
                    };
                    let expected = format!(
                        "{{\"ok\":true,\"result\":{{\"audio\":\"MPX1\",\"controller\":null,\
                         \"library\":\"demo\",\"protocol\":1,\"scopes\":{scopes},\"session\":2}}}}\n"
                    );
                    assert_eq!(wire.len(), if rows == 2 { 127 } else { 155 });
                    assert_eq!(wire, expected.as_bytes());
                }
                if i == 1 {
                    assert_eq!(wire.len(), 162);
                    assert_eq!(
                        wire,
                        format!("{}\n", success(state.clone()).line).as_bytes()
                    );
                }
                let request = json::parse(line).unwrap();
                let (binary, json) = if i >= 3 {
                    let header = wire[..8].try_into().unwrap();
                    let n = transport::length(&header).unwrap();
                    let offset = [123, 705_607, 0][i - 3];
                    assert_eq!(n, [237, 37, 705_644][i - 3]);
                    let payload = &wire[8..8 + n];
                    assert!(payload == &f.reference[offset..offset + n]);
                    let id = field("id");
                    let trailer = format!(
                        "{{\"ok\":true,\"result\":{{\"mime\":\"audio/wav\",\"offset\":{offset},\
                         \"sha256\":\"{HASH}\",\"size\":705644,\"track\":\"{id}\"}}}}\n"
                    );
                    assert_eq!(wire.len() - 8 - n, [188, 191, 186][i - 3]);
                    assert_eq!(&wire[8 + n..], trailer.as_bytes());
                    let hex = header
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>();
                    let binary = object([
                        ("header_hex", hex.into()),
                        ("length", n.into()),
                        ("payload_sha256", sha256(payload).into()),
                    ]);
                    (Some(binary), &wire[8 + n..])
                } else {
                    (None, wire.as_slice())
                };
                let reply = json::parse(std::str::from_utf8(json).unwrap()).unwrap();
                assert_eq!(json, format!("{}\n", reply.stringify()).as_bytes());
                let row = match binary {
                    Some(b) => object([("binary", b), ("reply", reply), ("request", request)]),
                    None => object([("reply", reply), ("request", request)]),
                };
                transcript.push_str(&row.stringify());
                transcript.push('\n');
            }
            let mapped = transcript
                .replace(field("id"), &"1".repeat(32))
                .replace(rev, &format!("{}.0", "2".repeat(32)))
                .replace(field("release"), &"3".repeat(32))
                .replace(field("version"), &"4".repeat(64));
            assert_eq!(sha256(mapped.as_bytes()), pin);
            assert_eq!(ch.sealed(), Ok(true));
            for line in &f.lines {
                denied(&mut ch, line.as_bytes());
            }
            assert!(!latch.retired());
            latch.revoke();
            assert_eq!(ch.sealed(), Err("revoked"));
        }
        assert_eq!(verified(&mut ordinary, STATE).0, state);
        assert!(verified(&mut ordinary, r#"{"op":"search","protocol":1}"#)
            .0
            .get("items")
            .is_some());
        assert!(!ordinary.revoker().retired());
    }

    #[test]
    fn rejects_skips_replays_wrong_identity_and_fields_before_dispatch() {
        let f = Fixture::new();
        let id = crate::catalog::string(&f.detail, "id").unwrap();
        let refuse = |n, line: &str| {
            let mut ch = f.at(n);
            denied(&mut ch, line.as_bytes());
            assert!(ch.revoker().retired());
            denied(&mut ch, f.lines[n].as_bytes());
        };
        for line in [
            r#"{"op":"search","protocol":1}"#,
            r#"{"op":"playlists","protocol":1,"action":"list"}"#,
            r#"{"op":"cover","protocol":1,"hash":"x"}"#,
            r#"{"op":"artist","protocol":1,"name":"x"}"#,
            r#"{"op":"lyrics","protocol":1,"track":"x"}"#,
            r#"{"op":"control","protocol":1,"session":2,"action":"play"}"#,
            r#"{"op":"revoke","protocol":1}"#,
        ] {
            refuse(2, &format!("{line}\n"));
        }
        for line in [
            f.lines[2].replace("true", "false"),
            f.lines[2].replace(id, &"f".repeat(32)),
            f.lines[2].replace("true", "true,\"context\":false"),
        ] {
            refuse(2, &line);
        }
        let mut probe = Observer::open(&f.engine, "demo", 2, 30, Profile::Probe).unwrap();
        probe
            .exchange(f.lines[0].as_bytes(), &mut io::sink())
            .unwrap();
        denied(&mut probe, f.lines[2].as_bytes());
        assert!(probe.revoker().retired());
        // No rejected request may even start preparation.
        assert_eq!(
            fs::read_dir(f.volume.0.join("verified")).unwrap().count(),
            0
        );
        for n in 0..6 {
            refuse(n, &f.lines[(n + 1) % 6]);
            refuse(n, &f.lines[(n + 5) % 6]);
            refuse(n, &f.lines[n].replace('{', "{\"grant\":null,"));
        }
        refuse(0, &f.lines[0].replace('{', "{\"profile\":\"read\","));
        refuse(1, &f.lines[1].replace(":2", ":1"));
        refuse(1, &f.lines[1].replace('{', "{\"client\":\"other\","));
        refuse(3, &f.lines[3].replace(HASH, &"0".repeat(64)));
        refuse(3, &f.lines[3].replace(id, &"0".repeat(32)));
        refuse(3, &f.lines[3].replace("123,", "122,"));
        refuse(4, &f.lines[4].replace(":64}", ":37}"));
        refuse(5, &f.lines[5].replace(":705644}", ":1048576}"));
    }

    #[test]
    fn malformed_lines_and_binding_drift_are_terminal() {
        let f = Fixture::new();
        let open = |profile| Observer::open(&f.engine, "demo", 2, 30, profile);
        for seconds in [0, 301, 86_400] {
            assert!(Observer::open(&f.engine, "demo", 2, seconds, Profile::Probe).is_err());
        }
        for (library, slot) in [("other", 2), ("demo", 1), ("Demo", 2)] {
            assert!(Observer::open(&f.engine, library, slot, 30, Profile::Probe).is_err());
            assert!(Observer::open(&f.engine, library, slot, 30, f.read()).is_err());
        }
        for (key, value) in [
            ("size", 705_643usize.into()),
            ("sha256", "e".repeat(64).into()),
            ("id", Value::Null),
            ("release", "0".repeat(31).into()),
            ("version", "0".repeat(63).into()),
            ("mime", "audio/flac".into()),
        ] {
            let mut detail = f.detail.clone();
            let Value::Object(fields) = &mut detail else {
                panic!()
            };
            fields.insert(key.into(), value);
            assert!(Observer::open(
                &f.engine,
                "demo",
                2,
                30,
                Profile::Read {
                    detail: &detail,
                    reference: &f.reference
                }
            )
            .is_err());
        }
        let mut changed = f.reference.clone();
        changed[123] = 1;
        for reference in [&changed[..], &f.reference[1..]] {
            assert!(Observer::open(
                &f.engine,
                "demo",
                2,
                30,
                Profile::Read {
                    detail: &f.detail,
                    reference
                }
            )
            .is_err());
        }
        let max = format!("{}{}\n", CAPS, " ".repeat(65_535 - CAPS.len()));
        let mut ch = open(Profile::Probe).unwrap();
        ch.exchange(max.as_bytes(), &mut io::sink()).unwrap();
        let dropped = ch.revoker();
        drop(ch);
        assert!(dropped.retired());
        for malformed in [
            CAPS.as_bytes(),
            b"\xff\n",
            b"{\"op\":\"capabilities\",\"protocol\":1,\"protocol\":1}\n",
            b"{\"op\":\"capabilities\",\"protocol\":1.0}\n",
            format!(" {max}").as_bytes(),
            format!("{CAPS}\n\n").as_bytes(),
            format!("{CAPS}\n{STATE}\n").as_bytes(),
        ] {
            let mut ch = open(Profile::Probe).unwrap();
            denied(&mut ch, malformed);
            assert!(ch.revoker().retired());
            denied(&mut ch, f.lines[0].as_bytes());
        }
    }

    #[test]
    fn suppresses_changed_copy_and_nonempty_or_previously_used_state() {
        let f = Fixture::new();
        let mut reader = f.at(2);
        let media = f.volume.0.join("fixture");
        let mut changed = f.reference.clone();
        changed[705_643] = 1;
        fs::write(media.join("silence.wav"), changed).unwrap();
        scan(&f.volume.0, &media, false).unwrap();
        denied(&mut reader, f.lines[2].as_bytes());
        assert!(reader.revoker().retired());

        let mut owner = Listener::new(&f.engine, "demo", 2, 60, true).unwrap();
        verified(&mut owner, CAPS);
        let initial = verified(&mut owner, STATE).0;
        let id = crate::catalog::string(&f.detail, "id").unwrap();
        let queued = verified(
            &mut owner,
            &control(&initial, "enqueue", &format!(r#","track":"{id}""#)),
        )
        .0;
        let reject_probe = || {
            let mut probe = Observer::open(&f.engine, "demo", 2, 30, Profile::Probe).unwrap();
            probe
                .exchange(f.lines[0].as_bytes(), &mut io::sink())
                .unwrap();
            denied(&mut probe, f.lines[1].as_bytes());
            assert!(probe.revoker().retired());
        };
        reject_probe();
        let empty = verified(&mut owner, &control(&queued, "clear", "")).0;
        assert_eq!(empty.get("queue"), Some(&Value::Array(vec![])));
        reject_probe();
    }

    #[test]
    fn frame_checks_refuse_wrong_lengths_bytes_and_trailers() {
        use offline::Expected;
        let expected = Expected::Audio {
            trailer: "ok".into(),
            bytes: &[0; 37],
        };
        let mut frame = Frame {
            line: "ok".into(),
            bytes: vec![0; 37],
        };
        expected.check(&frame).unwrap();
        frame.bytes[36] = 1;
        assert!(expected.check(&frame).is_err());
        for n in [0, 36, 38, 64] {
            frame.bytes = vec![0; n];
            assert!(expected.check(&frame).is_err());
        }
        frame.bytes = vec![0; 37];
        frame.line = "other".into();
        assert!(expected.check(&frame).is_err());
        for length in [511, 512] {
            frame.line = "x".repeat(length);
            let check = Expected::Audio {
                trailer: frame.line.clone(),
                bytes: &[0; 37],
            };
            assert_eq!(check.check(&frame).is_ok(), length == 511);
        }
        for length in [65_535, 65_536] {
            let frame = Frame::from("x".repeat(length));
            assert_eq!(
                Expected::Capabilities.check(&frame).is_ok(),
                length == 65_535
            );
        }
    }

    #[test]
    fn checked_flush_seals_only_on_success_and_cancellation_is_isolated() {
        use host_delivery::writer;
        let f = Fixture::new();
        for step in [1, 5] {
            let mut failed = f.at(step);
            let mut bytes = 0;
            let err = failed
                .exchange(
                    f.lines[step].as_bytes(),
                    &mut writer(
                        |_| {
                            bytes += 1;
                            Ok(if bytes == 1 { 1 } else { 0 })
                        },
                        || panic!("flush after stalled write"),
                    ),
                )
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::WriteZero);
            assert_eq!(failed.sealed(), Err("revoked"));
            denied(&mut failed, f.lines[step].as_bytes());
        }
        let mut probe = Observer::open(&f.engine, "demo", 2, 30, Profile::Probe).unwrap();
        probe
            .exchange(f.lines[0].as_bytes(), &mut io::sink())
            .unwrap();
        let latch = probe.revoker();
        let error = probe
            .exchange(
                f.lines[1].as_bytes(),
                &mut writer(
                    |bytes| Ok(bytes.len()),
                    || {
                        latch.revoke();
                        Ok(())
                    },
                ),
            )
            .unwrap_err();
        assert_eq!(error.to_string(), "revoked");
        assert_eq!(probe.sealed(), Err("revoked"));

        let mut slow = f.at(5);
        let mut peer = f.at(5);
        let stop = slow.revoker();
        let mut sent = 0;
        let error = slow
            .exchange(
                f.lines[5].as_bytes(),
                &mut writer(
                    |bytes| {
                        assert!(sent <= 8);
                        if sent == 8 {
                            stop.revoke();
                            let mut full = Vec::new();
                            peer.exchange(f.lines[5].as_bytes(), &mut full).unwrap();
                            assert!(full[8..8 + 705_644] == f.reference);
                            assert_eq!(peer.sealed(), Ok(true));
                            assert!(!peer.revoker().retired());
                        }
                        sent += bytes.len();
                        Ok(bytes.len())
                    },
                    || panic!("flush after revocation"),
                ),
            )
            .unwrap_err();
        assert_eq!(error.to_string(), "revoked");
        assert_eq!(sent, 8 + 16 * 1024);
        denied(&mut slow, f.lines[5].as_bytes());
    }

    #[test]
    fn expiry_overrides_both_active_and_sealed_input() {
        let f = Fixture::new();
        let mut sealed = Observer::open(&f.engine, "demo", 2, 1, Profile::Probe).unwrap();
        for line in &f.lines[..2] {
            sealed.exchange(line.as_bytes(), &mut io::sink()).unwrap();
        }
        assert_eq!(sealed.sealed(), Ok(true));
        let mut active = Observer::open(&f.engine, "demo", 2, 1, Profile::Probe).unwrap();
        active
            .exchange(f.lines[0].as_bytes(), &mut io::sink())
            .unwrap();
        std::thread::sleep(Duration::from_secs(1));
        for ch in [&mut active, &mut sealed] {
            assert_eq!(ch.sealed(), Err("expired"));
            denied(ch, f.lines[1].as_bytes());
            assert_eq!(ch.sealed(), Err("expired"));
        }
    }
}

mod selected {
    use super::*;
    use crate::catalog::string;
    use crate::catalog_tests::{header, mapping, LEGACY_ID};
    use selection::Selected;
    const PAGE: &str = r#"{"op":"search","protocol":1,"query":"","limit":32}"#;

    fn grant(engine: &Engine) -> Listener<'_> {
        Listener::new(engine, "demo", 2, 300, false).unwrap()
    }

    fn send(ch: &mut Selected, req: &str) -> Vec<u8> {
        let mut out = Vec::new();
        ch.exchange(format!("{req}\n").as_bytes(), &mut out)
            .unwrap();
        out
    }

    fn result(output: &[u8]) -> Value {
        assert_eq!(output.last(), Some(&b'\n'));
        let reply = json::parse(std::str::from_utf8(output).unwrap()).unwrap();
        assert_eq!(reply.get("ok"), Some(&true.into()), "{reply:?}");
        reply.get("result").unwrap().clone()
    }

    fn refused(ch: &mut Selected, req: &str) {
        let response = send(ch, req);
        let reply = json::parse(std::str::from_utf8(&response).unwrap()).unwrap();
        assert_eq!(reply.get("ok"), Some(&false.into()));
        let mut out = Vec::new();
        assert!(ch
            .exchange(format!("{CAPS}\n").as_bytes(), &mut out)
            .is_err());
        assert!(out.is_empty());
    }

    fn browse(ch: &mut Selected) -> Value {
        let caps = result(&send(ch, CAPS));
        assert_eq!(caps.get("controller"), Some(&Value::Null));
        assert_eq!(
            caps.get("scopes"),
            Some(&Value::Array(vec![
                "catalog.read".into(),
                "session.observe".into(),
                "audio.read".into()
            ]))
        );
        assert_eq!(
            result(&send(ch, STATE)).get("queue"),
            Some(&Value::Array(vec![]))
        );
        let page = result(&send(ch, PAGE));
        let entry = &page.get("items").unwrap().as_array().unwrap()[0];
        assert!(entry.get("catalog_generation").is_some());
        for key in ["cover", "tags", "release", "path", "lyrics", "year"] {
            assert!(entry.get(key).is_none());
        }
        entry.clone()
    }

    fn detail(id: &str) -> String {
        format!(r#"{{"op":"detail","protocol":1,"prepare":true,"track":"{id}"}}"#)
    }

    fn read(id: &str, hash: &str, offset: usize, count: usize) -> String {
        format!(
            r#"{{"op":"read_binary","protocol":1,"track":"{id}","sha256":"{hash}","offset":{offset},"count":{count}}}"#
        )
    }

    fn select(ch: &mut Selected, id: &str, data: &[u8]) {
        let row = browse(ch);
        assert_eq!(string(&row, "id"), Ok(id));
        let prepared = result(&send(ch, &detail(id)));
        assert_eq!(prepared.get("tags"), Some(&Value::Null));
        assert_eq!(prepared.get("version"), row.get("version"));
        assert_eq!(prepared.get("sha256"), Some(&sha256(data).into()));
    }

    fn verify(ch: &mut Selected, id: &str, data: &[u8], offset: usize, count: usize) {
        let hash = sha256(data);
        let wire = send(ch, &read(id, &hash, offset, count));
        let n = count.min(data.len() - offset);
        assert_eq!(&wire[..4], b"\0MPX");
        assert_eq!(wire[4..8], (n as u32).to_be_bytes());
        assert_eq!(wire[8..8 + n], data[offset..offset + n]);
        let trailer = result(&wire[8 + n..]);
        assert_eq!(trailer.get("offset"), Some(&offset.into()));
        assert_eq!(trailer.get("size"), Some(&data.len().into()));
        assert_eq!(string(&trailer, "track"), Ok(id));
        assert_eq!(string(&trailer, "sha256"), Ok(hash.as_str()));
    }

    #[test]
    fn published_pin_and_prepared_hash_required_before_browsing() {
        let (volume, _, _, _) = fixture();
        let file = volume.0.join("library.mpx");
        let approved = sha256(&fs::read(&file).unwrap());
        for pin in [
            "",
            &approved[..63],
            &"0".repeat(64),
            &approved.to_uppercase(),
        ] {
            assert!(Engine::open_published(&volume.0, pin).is_err());
        }
        assert!(Engine::open_published(&volume.0, &approved).is_ok());

        let media = volume.0.join("media");
        fs::write(media.join("new.flac"), flac(&["TITLE=New"], false)).unwrap();
        assert_eq!(scan(&volume.0, &media, true), Ok(2));
        let deferred = sha256(&fs::read(file).unwrap());
        assert_ne!(approved, deferred);
        assert!(Engine::open_published(&volume.0, &approved).is_err());
        assert!(Engine::open_published(&volume.0, &deferred).is_err());
        assert!(Engine::open(&volume.0).is_ok());
    }

    #[test]
    fn published_ignores_room_edits_and_cache_and_retires_on_replacement() {
        let (volume, _, id, data) = padded_fixture(150_000);
        let view = Volume::new();
        let file = view.0.join("library.mpx");
        let bytes = fs::read(volume.0.join("library.mpx")).unwrap();
        storage::store(&file, &bytes).unwrap();
        let approved = sha256(&bytes);
        let engine = Engine::open_published(&view.0, &approved).unwrap();
        let mut ch = Selected::new(grant(&engine)).unwrap();
        select(&mut ch, &id, &data);
        verify(&mut ch, &id, &data, 0, 131072);
        verify(&mut ch, &id, &data, 149_997, 512);
        assert_eq!(fs::read_dir(&view.0).unwrap().count(), 1);
        for path in ["room.json", "organize.mpx", "verified"] {
            storage::store(&view.0.join(path), b"unrelated").unwrap();
        }
        let mut second = Selected::new(grant(&engine)).unwrap();
        let item = browse(&mut second);
        assert_eq!(string(&item, "title"), Ok("Sample"));
        assert_eq!(item.get("source_tags_only"), None);
        let prepared = result(&send(&mut second, &detail(&id)));
        assert_eq!(prepared.get("source_tags_only"), None);
        verify(&mut second, &id, &data, 11, 64);
        assert_eq!(fs::read_dir(&view.0).unwrap().count(), 4);

        // A fresh inode with identical bytes has the same generation.
        // A check of logical generation alone would permit this reload.
        storage::store(&file, &bytes).unwrap();
        refused(&mut ch, &read(&id, &sha256(&data), 0, 1));
        refused(&mut second, &read(&id, &sha256(&data), 0, 1));
        assert!(Selected::new(grant(&engine)).is_err());
        assert!(Engine::open_published(&view.0, &approved).is_ok());
    }

    #[test]
    fn two_libraries_same_id_distinct_contents_and_retirement() {
        let pair = ["East", "West"].map(|name| {
            let volume = Volume::new();
            let media = volume.0.join("media");
            fs::create_dir(&media).unwrap();
            let mut data = flac(&[&format!("TITLE={name}")], false);
            data.resize(200_000, 0);
            fs::write(media.join("file.flac"), &data).unwrap();
            let identity = storage::identity(&media.metadata().unwrap());
            let manifest = format!(
                "{}\n{}\n",
                header(&identity, 1, 1),
                mapping("file.flac", LEGACY_ID, 1, true)
            );
            storage::store(&volume.0.join("migration.mpx"), manifest.as_bytes()).unwrap();
            assert_eq!(scan(&volume.0, &media, name == "West"), Ok(1));
            let engine = Engine::open(&volume.0).unwrap();
            (volume, engine, data)
        });
        let [(_, east, a), (_, west, b)] = &pair;
        assert_ne!(sha256(a), sha256(b));
        let mut left = Selected::new(grant(east)).unwrap();
        let mut right = Selected::new(grant(west)).unwrap();
        select(&mut left, LEGACY_ID, a);
        select(&mut right, LEGACY_ID, b);
        verify(&mut left, LEGACY_ID, a, 0, 64);
        refused(&mut left, &read(LEGACY_ID, &sha256(b), 0, 64));
        for (offset, count) in [(0, 131072), (123, 237), (199_963, 8192)] {
            verify(&mut right, LEGACY_ID, b, offset, count);
        }
        refused(&mut right, &read(LEGACY_ID, &sha256(a), 0, 64));
    }

    #[test]
    fn role_sequence_page_and_range_limits_are_terminal() {
        let (_volume, engine, id, data) = fixture();
        let hash = sha256(&data);
        let channel = || Selected::new(grant(&engine)).unwrap();
        for (control, seconds) in [(true, 5), (false, 301)] {
            assert!(
                Selected::new(Listener::new(&engine, "demo", 2, seconds, control).unwrap())
                    .is_err()
            );
        }
        refused(&mut channel(), STATE);
        for req in [CAPS, PAGE, r#"{"op":"state","session":1,"protocol":1}"#] {
            let mut ch = channel();
            result(&send(&mut ch, CAPS));
            refused(&mut ch, req);
        }
        for req in [
            STATE,
            r#"{"op":"playlists","protocol":1,"action":"list"}"#,
            r#"{"op":"control","protocol":1,"action":"clear","session":2}"#,
            &PAGE.replace("32", "33"),
            &PAGE.replace("32", "32,\"shelf\":\"\""),
            &PAGE.replace("32", "32,\"after\":0"),
            &detail(LEGACY_ID),
            &detail(&id).replace("true", "false"),
            &read(&id, &hash, 0, 64),
        ] {
            let mut ch = channel();
            browse(&mut ch);
            refused(&mut ch, req);
        }
        let mut ch = channel();
        browse(&mut ch);
        let last = result(&send(&mut ch, &PAGE.replace("32", "32,\"after\":1")));
        assert!(last.get("items").unwrap().as_array().unwrap().is_empty());
        refused(&mut ch, &detail(&id));
        for req in [
            PAGE,
            &detail(&id),
            &read(LEGACY_ID, &hash, 0, 64),
            &read(&id, &hash, 0, 0),
            &read(&id, &hash, 0, 131073),
            &read(&id, &hash, data.len(), 1),
        ] {
            let mut ch = channel();
            select(&mut ch, &id, &data);
            refused(&mut ch, req);
        }
    }

    #[test]
    fn generation_change_or_original_replacement_withholds_audio() {
        let (volume, engine, id, data) = fixture();
        let mut ch = Selected::new(grant(&engine)).unwrap();
        select(&mut ch, &id, &data);
        let media = volume.0.join("media");
        fs::write(media.join("more.flac"), &data).unwrap();
        scan(&volume.0, &media, false).unwrap();
        let req = read(&id, &sha256(&data), 0, 64);
        refused(&mut ch, &req);
        let mut ch = Selected::new(grant(&engine)).unwrap();
        select(&mut ch, &id, &data);
        fs::write(media.join("sample.flac"), vec![0; data.len()]).unwrap();
        refused(&mut ch, &req);
    }

    #[test]
    fn timing_cannot_release_a_trailer_after_retirement() {
        let (_volume, engine, id, data) = fixture();
        let host = grant(&engine);
        let stop = host.revoker();
        let mut ch = Selected::new(host).unwrap().with_timing(true);
        select(&mut ch, &id, &data);
        let req = read(&id, &sha256(&data), 0, 64).replace('}', ",\"diagnostics_v1\":true}\n");
        let mut out = Vec::new();
        let mut interrupted = host_delivery::writer(
            |bytes| {
                out.extend_from_slice(bytes);
                if out.len() == 8 + 64 {
                    stop.revoke();
                }
                Ok(bytes.len())
            },
            || panic!("retired before trailer"),
        );
        assert!(ch.exchange(req.as_bytes(), &mut interrupted).is_err());
        drop(interrupted);
        assert_eq!(out.len(), 8 + 64);
        assert_eq!(out[8..], data[..64]);
        assert!(stop.retired());
        let mut retry = Vec::new();
        assert!(ch.exchange(req.as_bytes(), &mut retry).is_err());
        assert!(retry.is_empty());
    }

    #[test]
    fn occupied_slot_expiry_and_failed_write_do_not_release_another_frame() {
        let (_volume, engine, id, data) = fixture();
        let mut expired = grant(&engine);
        expired.started -= Duration::from_secs(300);
        let mut out = Vec::new();
        assert!(Selected::new(expired)
            .unwrap()
            .exchange(format!("{CAPS}\n").as_bytes(), &mut out)
            .is_err());
        assert!(out.is_empty());
        for revoke in [true, false] {
            let host = grant(&engine);
            let stop = host.revoker();
            let mut ch = Selected::new(host).unwrap();
            select(&mut ch, &id, &data);
            let line = format!("{}\n", read(&id, &sha256(&data), 0, 64));
            let mut partial = Vec::new();
            assert!(ch
                .exchange(
                    line.as_bytes(),
                    &mut host_delivery::writer(
                        |bytes| {
                            if !partial.is_empty() {
                                return Err(io::ErrorKind::BrokenPipe.into());
                            }
                            partial.push(bytes[0]);
                            if revoke {
                                stop.revoke();
                            }
                            Ok(1)
                        },
                        || Ok(())
                    )
                )
                .is_err());
            assert_eq!(partial, [0]);
            assert!(stop.retired());
            assert!(ch.exchange(line.as_bytes(), &mut out).is_err());
            assert!(out.is_empty());
        }
        let mut owner = Listener::new(&engine, "demo", 2, 60, true).unwrap();
        ok(&mut owner, "owner", CAPS);
        let state = ok(&mut owner, "owner", STATE);
        ok(
            &mut owner,
            "owner",
            &control(&state, "select", &format!(r#","track":"{id}""#)),
        );
        let mut ch = Selected::new(grant(&engine)).unwrap();
        result(&send(&mut ch, CAPS));
        refused(&mut ch, STATE);
    }

    #[test]
    fn latest_nonempty_page_replaces_selection_and_stdin_stops_on_refusal() {
        let volume = Volume::new();
        let media = volume.0.join("media");
        fs::create_dir(&media).unwrap();
        for i in 0..33 {
            fs::write(
                media.join(format!("{i:02}.flac")),
                flac(&["TITLE=Sample"], false),
            )
            .unwrap();
        }
        assert_eq!(scan(&volume.0, &media, false), Ok(33));
        let engine = Engine::open(&volume.0).unwrap();
        for stale in [true, false] {
            let mut ch = Selected::new(grant(&engine)).unwrap();
            result(&send(&mut ch, CAPS));
            result(&send(&mut ch, STATE));
            let page = result(&send(&mut ch, PAGE));
            let rows = page.get("items").unwrap().as_array().unwrap();
            assert_eq!(rows.len(), 32);
            let after = page.get("next").unwrap().as_u64().unwrap();
            assert_eq!(rows[31].get("seq"), Some(&after.into()));
            let last = result(&send(
                &mut ch,
                &PAGE.replace("32", &format!("32,\"after\":{after}")),
            ));
            let tail = last.get("items").unwrap().as_array().unwrap();
            assert_eq!(tail.len(), 1);
            assert_eq!(last.get("next"), Some(&Value::Null));
            if stale {
                refused(&mut ch, &detail(string(&rows[0], "id").unwrap()));
            } else {
                let prepared = result(&send(&mut ch, &detail(string(&tail[0], "id").unwrap())));
                assert_eq!(prepared.get("id"), tail[0].get("id"));
            }
        }
        for line in [
            format!("{STATE}\n{CAPS}\n"),
            CAPS.to_owned(),
            "x".repeat(65537),
        ] {
            let mut wire = Vec::new();
            Selected::new(grant(&engine))
                .unwrap()
                .stdio(line.as_bytes(), &mut wire)
                .unwrap();
            let reply = json::parse(std::str::from_utf8(&wire).unwrap()).unwrap();
            assert_eq!(reply.get("ok"), Some(&false.into()));
        }
    }

    #[test]
    fn stale_page_cannot_prepare_a_deferred_replacement() {
        let (volume, engine, id, _) = fixture();
        let mut ch = Selected::new(grant(&engine)).unwrap();
        browse(&mut ch);
        let media = volume.0.join("media");
        fs::write(
            media.join("sample.flac"),
            flac(&["TITLE=Replacement"], false),
        )
        .unwrap();
        assert_eq!(scan(&volume.0, &media, true), Ok(1));
        let current = || {
            let page = engine.request(&object([("op", "search".into())])).unwrap();
            let row = &page.get("items").unwrap().as_array().unwrap()[0];
            assert_eq!(row.get("id"), Some(&id.as_str().into()));
            assert_eq!(row.get("title"), Some(&"Replacement".into()));
            row.get("sha256").unwrap().clone()
        };
        assert_eq!(current(), "".into());
        refused(&mut ch, &detail(&id));
        assert_eq!(current(), "".into(), "replacement must remain unprepared");
        let mut fresh = Selected::new(grant(&engine)).unwrap();
        browse(&mut fresh);
        result(&send(&mut fresh, &detail(&id)));
        assert_ne!(current(), "".into());
    }

    #[test]
    fn projected_detail_excludes_large_source_comments() {
        let volume = Volume::new();
        let media = volume.0.join("media");
        fs::create_dir(&media).unwrap();
        let data = flac(
            &[
                "TITLE=Selected",
                &format!("COMMENT={}", "x".repeat(1_100_000)),
            ],
            false,
        );
        fs::write(media.join("large.flac"), &data).unwrap();
        assert_eq!(scan(&volume.0, &media, true), Ok(1));
        let engine = Engine::open(&volume.0).unwrap();
        let mut ch = Selected::new(grant(&engine)).unwrap();
        let item = browse(&mut ch);
        let id = string(&item, "id").unwrap();
        let ordinary = engine
            .request(&object([("op", "detail".into()), ("track", id.into())]))
            .unwrap();
        assert!(ordinary.stringify().len() > 1 << 20);
        let wire = send(&mut ch, &detail(id));
        assert!(wire.len() < 1024);
        let reply = result(&wire);
        assert_eq!(reply.get("tags"), Some(&Value::Null));
        assert_eq!(string(&reply, "title"), Ok("Selected"));
        verify(&mut ch, id, &data, 0, 64);
    }
}
