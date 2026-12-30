use super::*;
use std::io::{Cursor, ErrorKind};
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

// Only the worker running the test sees its simulated interruption. All
// persisted files and the subsequent restart use the production paths.
thread_local! {
    static FAIL_AT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

pub(super) fn interrupt(point: &str) -> Result<()> {
    if FAIL_AT.get() == point {
        FAIL_AT.set("");
        return Err(IO);
    }
    Ok(())
}

pub(super) struct Volume(pub(super) PathBuf);

impl Volume {
    pub(super) fn new() -> Self {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("mpx-runtime-{}-{serial}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

impl Drop for Volume {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn read_only_actions_never_initialize() {
    let dir = Volume::new();
    for action in ["serve", "check", "other"] {
        assert!(run(action, &dir.0).is_err());
    }
    assert!(fs::read_dir(&dir.0).unwrap().next().is_none());
    assert_eq!(first_scan(&dir.0, false), Err("missing"));
    assert_eq!(first_scan(&dir.0, true), Ok(true));
    fs::create_dir(dir.0.join("media")).unwrap();
    assert_eq!(first_scan(&dir.0, false), Ok(false));
    assert_eq!(first_scan(&dir.0, true), Ok(false));
}

#[test]
fn legacy_needs_manifest_and_cannot_repeat_bootstrap() {
    let dir = Volume::new();
    let root = &dir.0;
    fs::create_dir(root.join("media")).unwrap();
    for name in [
        "catalog.sqlite",
        "transport.sqlite",
        "catalog.sqlite-wal",
        ".mpx-initialized",
    ] {
        fs::write(root.join(name), b"retained").unwrap();
    }
    for startup in [true, false] {
        assert_eq!(rescan(root, startup).err(), Some("changed"));
        assert!(!root.join(PENDING).exists());
        assert!(!root.join("library.mpx").exists());
        assert_eq!(fs::read(root.join("catalog.sqlite")).unwrap(), b"retained");
    }
    let manifest = root.join("migration.mpx");
    symlink("catalog.sqlite", &manifest).unwrap();
    assert!(first_scan(root, true).is_err());
    fs::remove_file(&manifest).unwrap();
    fs::write(&manifest, b"manifest").unwrap();
    for startup in [true, false] {
        assert_eq!(first_scan(root, startup), Ok(false));
    }
    fs::write(root.join(INITIALIZED), []).unwrap();
    for startup in [true, false] {
        assert!(first_scan(root, startup).is_err());
    }
}

#[test]
fn first_scan_ignores_only_private_marker_temporaries() {
    use crate::storage;
    use std::os::unix::fs::PermissionsExt;
    let dir = migration_volume();
    let root = &dir.0;
    let name = format!(".mpx-{}", storage::nonce().unwrap());
    let partial = root.join(format!(".mpx-export-{}", storage::nonce().unwrap()));
    storage::store(&partial, b"unfinished legacy export").unwrap();
    fs::set_permissions(&partial, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(first_scan(root, true).is_err());
    fs::set_permissions(&partial, fs::Permissions::from_mode(0o600)).unwrap();
    let orphan = root.join(&name);
    storage::store(&orphan, b"MPXBOOT1\npartial").unwrap();
    for extra in [".mpx-short".to_owned(), format!("{name}-room.json")] {
        let other = root.join(extra);
        storage::store(&other, b"unrelated").unwrap();
        assert!(rescan(root, true).is_err());
        assert!(!root.join(PENDING).exists());
        fs::remove_file(other).unwrap();
    }
    fs::set_permissions(&orphan, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(first_scan(root, true).is_err());
    fs::set_permissions(&orphan, fs::Permissions::from_mode(0o600)).unwrap();
    let alias = root.join("media/alias");
    fs::hard_link(&orphan, &alias).unwrap();
    assert!(first_scan(root, true).is_err());
    fs::remove_file(alias).unwrap();
    rescan(root, true).unwrap();
    assert!(root.join(INITIALIZED).is_file());
    assert_eq!(fs::read(orphan).unwrap(), b"MPXBOOT1\npartial");
}

const QUEUED: &str = "0123456789abcdef0123456789abcdef";

fn migration_volume() -> Volume {
    use crate::{json, storage};
    let dir = Volume::new();
    let root = &dir.0;
    let media = root.join("media");
    fs::create_dir(&media).unwrap();
    for name in ["catalog.sqlite", "transport.sqlite", ".mpx-initialized"] {
        fs::write(root.join(name), b"retained").unwrap();
    }
    let room = json::object([
        ("rev", 9usize.into()),
        ("track", json::Value::Null),
        ("playing", false.into()),
        ("queue", json::Value::Array(vec![QUEUED.into()])),
        ("owner", json::Value::Null),
    ]);
    let manifest = json::object([
        (
            "identity",
            storage::identity(&media.metadata().unwrap()).into(),
        ),
        ("count", 0usize.into()),
        ("entries", 1usize.into()),
        ("room", room),
    ]);
    let absent = json::object([
        ("path", crate::codec::sha256(b"one.flac").into()),
        ("id", QUEUED.into()),
        ("seq", 1usize.into()),
        ("present", false.into()),
        ("sig", "0/0/0/0/0".into()),
        ("sha256", "".into()),
    ]);
    storage::store(
        &root.join("migration.mpx"),
        format!("{}\n{}\n", manifest.stringify(), absent.stringify()).as_bytes(),
    )
    .unwrap();
    dir
}

#[test]
fn manifest_import_survives_later_scans_without_replaying() {
    use crate::json;
    let dir = migration_volume();
    let root = &dir.0;
    let engine = rescan(root, false).unwrap();
    let state = json::parse(r#"{"op":"state"}"#).unwrap();
    let first = engine.request(&state).unwrap();
    assert_eq!(first.get("rev"), Some(&9usize.into()));
    assert_eq!(
        first.get("queue"),
        Some(&json::Value::Array(vec![QUEUED.into()]))
    );
    let clear = json::parse(r#"{"op":"control","client":"a","action":"clear","rev":9}"#).unwrap();
    let next = engine.request(&clear).unwrap();
    drop(engine);
    let again = rescan(root, true).unwrap();
    assert_eq!(again.request(&state).unwrap(), next);
    assert_eq!(
        fs::read(root.join("transport.sqlite")).unwrap(),
        b"retained"
    );
}

// A single metadata-only FLAC STREAMINFO block.
fn recording(media: &Path) -> String {
    let mut bytes = [0; 42];
    bytes[..12].copy_from_slice(b"fLaC\x80\0\0\x22\0\x10\0\x10");
    let format = (44_100u64 << 44) | (1 << 41) | (15 << 36);
    bytes[18..26].copy_from_slice(&format.to_be_bytes());
    fs::write(media.join("one.flac"), bytes).unwrap();
    crate::codec::sha256(&bytes)
}

#[test]
fn only_initial_runtime_migration_defers_hashes() {
    use crate::json;
    let hash = |engine: Engine| {
        let page = engine
            .request(&json::parse(r#"{"op":"search"}"#).unwrap())
            .unwrap();
        let item = &page.get("items").unwrap().as_array().unwrap()[0];
        item.get("sha256").unwrap().as_str().unwrap().to_owned()
    };
    for startup in [true, false] {
        let dir = migration_volume();
        let root = &dir.0;
        let expected = recording(&root.join("media"));
        assert_eq!(hash(rescan(root, true).unwrap()), "");
        assert_eq!(hash(rescan(root, startup).unwrap()), expected);
    }
    let explicit = migration_volume();
    let expected = recording(&explicit.0.join("media"));
    assert_eq!(hash(rescan(&explicit.0, false).unwrap()), expected);
    let fresh = Volume::new();
    fs::create_dir(fresh.0.join("media")).unwrap();
    let expected = recording(&fresh.0.join("media"));
    assert_eq!(hash(rescan(&fresh.0, true).unwrap()), expected);
}

fn interrupted(root: &Path, step: &'static str) -> String {
    FAIL_AT.set(step);
    assert_eq!(rescan(root, true).err(), Some(IO));
    assert_eq!(FAIL_AT.get(), "");
    assert!(!root.join(INITIALIZED).exists());
    assert!(run("check", root).is_err());
    assert!(open(root).is_err());
    let marker = fs::read_to_string(root.join(PENDING)).unwrap();
    let id = marker.lines().nth(1).unwrap();
    assert_eq!(id.len(), 32);
    id.to_owned()
}

#[test]
fn explicit_recovery_finishes_deferred_hashes() {
    for step in ["ready", "room", "catalog"] {
        let dir = migration_volume();
        let root = &dir.0;
        let bytes = crate::catalog_tests::flac(&["TITLE=Recovered"], false);
        fs::write(root.join("media/new.flac"), &bytes).unwrap();
        interrupted(root, step);
        let engine = rescan(root, false).unwrap();
        let answer = engine
            .request(&crate::json::parse(r#"{"op":"search"}"#).unwrap())
            .unwrap();
        let track = &answer.get("items").unwrap().as_array().unwrap()[0];
        assert_eq!(
            track.get("sha256").unwrap().as_str().unwrap(),
            crate::codec::sha256(&bytes)
        );
    }
}

#[test]
fn migration_restarts_at_every_publication_boundary() {
    use crate::{json, storage};
    for step in ["staged", "ready", "room", "catalog"] {
        let dir = migration_volume();
        let root = &dir.0;
        let id = interrupted(root, step);
        let room = root.join("room.json");
        let catalog = root.join("library.mpx");
        assert_eq!(room.exists(), matches!(step, "room" | "catalog"));
        assert_eq!(catalog.exists(), step == "catalog");
        let state = json::parse(r#"{"op":"state"}"#).unwrap();
        let stamp = catalog
            .metadata()
            .map(|m| storage::signature(&m))
            .unwrap_or_default();
        assert_eq!(
            crate::room::request(root, &state, &stamp, |_| false),
            Err("changed")
        );
        let staged = root.join(format!(".mpx-{id}-room.json"));
        let prior =
            storage::identity(&fs::metadata(if room.exists() { &room } else { &staged }).unwrap());
        let engine = rescan(root, step != "room").unwrap();
        assert_eq!(prior, storage::identity(&room.metadata().unwrap()));
        assert!(catalog.is_file() && !staged.exists() && !root.join(PENDING).exists());
        assert!(!root.join(format!(".mpx-{id}-library.mpx")).exists());
        assert_eq!(
            fs::read_to_string(root.join(INITIALIZED))
                .unwrap()
                .lines()
                .nth(1),
            Some(id.as_str())
        );
        let restored = engine.request(&state).unwrap();
        assert_eq!(restored.get("rev"), Some(&9usize.into()));
        assert_eq!(
            restored.get("queue"),
            Some(&json::Value::Array(vec![QUEUED.into()]))
        );
        let next = engine
            .request(
                &json::parse(r#"{"op":"control","client":"client","rev":9,"action":"clear"}"#)
                    .unwrap(),
            )
            .unwrap();
        drop(engine);
        assert_eq!(rescan(root, true).unwrap().request(&state).unwrap(), next);
        assert_eq!(
            fs::read(root.join("transport.sqlite")).unwrap(),
            b"retained"
        );
    }
}

#[test]
fn blank_volume_recovers_after_room_init_even_across_a_second_crash() {
    let dir = Volume::new();
    let root = &dir.0;
    let id = interrupted(root, "room");
    let room = fs::read(root.join("room.json")).unwrap();
    assert!(!root.join("library.mpx").exists());
    assert_eq!(interrupted(root, "catalog"), id);
    assert!(root.join("library.mpx").is_file());
    let engine = rescan(root, false).unwrap();
    assert_eq!(engine.count(), 0);
    assert_eq!(fs::read(root.join("room.json")).unwrap(), room);
    assert!(root.join(INITIALIZED).exists() && !root.join(PENDING).exists());
    run("check", root).unwrap();
}

#[test]
fn interrupted_migration_rejects_changed_inputs_outputs_and_unrelated_rooms() {
    use crate::storage;
    for change in [
        "room",
        "identical",
        "stage",
        "manifest",
        "media",
        "marker",
        "installed",
        "duplicate",
        "link",
        "missing",
    ] {
        let dir = migration_volume();
        let root = &dir.0;
        let step = match change {
            "installed" => "catalog",
            "duplicate" => "ready",
            _ => "room",
        };
        let id = interrupted(root, step);
        let room = root.join("room.json");
        let catalog = root.join("library.mpx");
        let stage = root.join(format!(".mpx-{id}-library.mpx"));
        match change {
            "room" => fs::write(&room, b"unrelated").unwrap(),
            "identical" => storage::store(&room, &fs::read(&room).unwrap()).unwrap(),
            "stage" => fs::write(&stage, b"changed").unwrap(),
            "manifest" => fs::write(root.join("migration.mpx"), b"changed").unwrap(),
            "media" => {
                fs::rename(root.join("media"), root.join("original")).unwrap();
                fs::create_dir(root.join("media")).unwrap();
            }
            "marker" => fs::write(root.join(PENDING), b"").unwrap(),
            "installed" => fs::write(&catalog, b"changed").unwrap(),
            "duplicate" => storage::store(&room, b"unrelated").unwrap(),
            "link" => fs::hard_link(&room, root.join("alias")).unwrap(),
            "missing" => fs::remove_file(&stage).unwrap(),
            _ => unreachable!(),
        }
        let before = fs::read(&room).unwrap();
        for startup in [true, false] {
            assert!(rescan(root, startup).is_err(), "{change}");
            assert_eq!(fs::read(&room).unwrap(), before);
            assert_eq!(catalog.exists(), change == "installed");
            assert!(root.join(PENDING).exists() && !root.join(INITIALIZED).exists());
        }
    }
}

#[test]
fn standalone_migration_uses_the_same_recovery_before_index_read() {
    let dir = migration_volume();
    let root = &dir.0;
    let media = root.join("media");
    FAIL_AT.set("room");
    assert_eq!(crate::scan(root, &media, false), Err(IO));
    let room = fs::read(root.join("room.json")).unwrap();
    assert!(root.join(PENDING).is_file() && !root.join("library.mpx").exists());
    assert_eq!(crate::scan(root, &media, false), Ok(0));
    assert_eq!(fs::read(root.join("room.json")).unwrap(), room);
    assert!(root.join(INITIALIZED).is_file() && !root.join(PENDING).exists());
}

#[test]
fn standalone_first_index_retries_until_commit_then_refuses_catalog_loss() {
    let dir = Volume::new();
    let source = Volume::new();
    let root = &dir.0;
    let media = &source.0;
    let catalog = root.join("library.mpx");
    fs::write(media.join("one.flac"), b"broken").unwrap();
    assert!(crate::scan(root, media, false).is_err());
    assert!(root.join(PENDING).is_file() && !root.join(INITIALIZED).exists());
    assert!(!catalog.exists());
    assert!(crate::scan(root, &Volume::new().0, false).is_err());

    recording(media);
    FAIL_AT.set("catalog");
    assert_eq!(crate::scan(root, media, false), Err(IO));
    let bytes = fs::read(&catalog).unwrap();
    assert!(open(root).is_err());
    assert_eq!(crate::scan(root, media, false), Ok(1));
    assert_eq!(fs::read(&catalog).unwrap(), bytes);
    let marker = fs::read(root.join(INITIALIZED)).unwrap();
    assert!(!marker.is_empty() && !root.join(PENDING).exists());

    for missing in ["library.mpx", "room.json"] {
        fs::remove_file(root.join(missing)).unwrap();
        assert_eq!(crate::scan(root, media, false), Err("changed"));
        assert!(!catalog.exists() && !root.join(PENDING).exists());
        assert_eq!(fs::read(root.join(INITIALIZED)).unwrap(), marker);
    }
}

#[test]
fn standalone_catalog_does_not_need_a_media_child() {
    let dir = Volume::new();
    let source = Volume::new();
    crate::scan(&dir.0, &source.0, false).unwrap();
    assert_eq!(open(&dir.0).unwrap().count(), 0);
    assert!(check(&dir.0).is_err());
    assert!(rescan(&dir.0, true).is_err());
    assert!(!dir.0.join("media").exists());
    fs::create_dir(dir.0.join("media")).unwrap();
    assert_eq!(check(&dir.0).err(), Some("changed"));
    assert_eq!(rescan(&dir.0, true).err(), Some("changed"));
}

#[test]
fn interrupted_or_suspicious_storage_is_not_repaired() {
    let dir = Volume::new();
    let root = &dir.0;
    symlink("absent", root.join(PENDING)).unwrap();
    assert_eq!(catalog_present(root), Err("changed"));
    fs::remove_file(root.join(PENDING)).unwrap();
    let library = root.join("library.mpx");
    fs::write(&library, []).unwrap();
    assert_eq!(catalog_present(root), Err("invalid"));
    fs::remove_file(&library).unwrap();
    symlink("missing", &library).unwrap();
    assert_eq!(catalog_present(root), Err("invalid"));
    fs::remove_file(&library).unwrap();
    symlink(".", root.join("media")).unwrap();
    assert!(first_scan(root, true).is_err());
    assert!(check(root).is_err());
}

#[test]
fn damaged_catalog_and_failed_import_are_never_rebuilt() {
    let existing = Volume::new();
    let root = &existing.0;
    fs::create_dir(root.join("media")).unwrap();
    crate::storage::store(&root.join("library.mpx"), b"corrupt").unwrap();
    for startup in [false, true] {
        assert!(rescan(root, startup).is_err());
        assert_eq!(fs::read(root.join("library.mpx")).unwrap(), b"corrupt");
        assert!(!root.join(PENDING).exists());
    }

    let legacy = Volume::new();
    let root = &legacy.0;
    fs::create_dir(root.join("media")).unwrap();
    fs::write(root.join("catalog.sqlite"), b"retained").unwrap();
    crate::storage::store(&root.join("migration.mpx"), b"invalid\n").unwrap();
    assert!(rescan(root, true).is_err());
    assert!(root.join(PENDING).is_file());
    assert!(rescan(root, false).is_err());
    assert_eq!(fs::read(root.join("catalog.sqlite")).unwrap(), b"retained");
    assert!(!root.join("library.mpx").exists());
}

#[test]
fn runtime_checks_never_expire_a_stale_room_or_initialize_a_legacy_one() {
    use crate::storage;
    let dir = migration_volume();
    let root = &dir.0;
    rescan(root, true).unwrap();
    let room = root.join("room.json");
    let lock = root.join("room.lock");
    let stale = format!(
        r#"{{"rev":9,"track":"{QUEUED}","playing":true,"queue":[],"owner":"a","heartbeat":1}}"#
    );
    storage::store(&room, stale.as_bytes()).unwrap();
    let stamp = storage::signature(&room.metadata().unwrap());
    check_layout(root).unwrap(); // Health preflight, without a live socket.
    run("check", root).unwrap();
    rescan(root, true).unwrap();
    assert_eq!(fs::read_to_string(&room).unwrap(), stale);
    assert_eq!(storage::signature(&room.metadata().unwrap()), stamp);

    fs::remove_file(&room).unwrap();
    fs::remove_file(&lock).unwrap();
    storage::store(&root.join(INITIALIZED), b"").unwrap();
    run("check", root).unwrap();
    assert!(!room.exists() && !lock.exists());
}

#[test]
fn damaged_or_lost_initialized_room_blocks_checks_and_catalog_replacement() {
    use crate::storage;
    let dir = Volume::new();
    let root = &dir.0;
    rescan(root, true).unwrap();
    let room = root.join("room.json");
    let catalog = root.join("library.mpx");
    let stamp = storage::signature(&catalog.metadata().unwrap());
    fs::remove_file(root.join("room.lock")).unwrap();
    let refused = || {
        assert!(check_layout(root).is_err());
        assert!(run("check", root).is_err());
        for startup in [true, false] {
            assert!(rescan(root, startup).is_err());
        }
        assert_eq!(storage::signature(&catalog.metadata().unwrap()), stamp);
        assert!(!root.join("room.lock").exists());
    };
    for bad in [
        b"{".as_slice(),
        b"{}",
        br#"{"rev":7,"track":null,"playing":true,"owner":null,"queue":[]}"#,
    ] {
        storage::store(&room, bad).unwrap();
        refused();
        assert_eq!(fs::read(&room).unwrap(), bad);
    }
    fs::remove_file(&room).unwrap();
    refused();
    assert!(!room.exists());
    symlink("library.mpx", &room).unwrap();
    refused();
    assert!(room.is_symlink());
}

#[test]
fn empty_volume_round_trip_and_lost_catalog_refusal() {
    let dir = Volume::new();
    let root = &dir.0;
    let engine = rescan(root, true).unwrap();
    assert_eq!(engine.count(), 0);
    let reply = crate::reply(&engine, PROBE.as_bytes());
    assert!(valid_probe(format!("{reply}\n").as_bytes()));
    drop(engine);
    assert!(root.join(INITIALIZED).is_file());
    assert!(!root.join(PENDING).exists());
    assert!(run("check", root).is_ok());
    assert_eq!(rescan(root, false).unwrap().count(), 0);
    fs::rename(root.join("library.mpx"), root.join("retained")).unwrap();
    assert!(rescan(root, true).is_err());
    assert!(!root.join("library.mpx").exists());
}

#[test]
fn binary_read_and_legacy_frames_share_catalog_validation_and_boundaries() {
    use crate::{
        json::{self, object, Value},
        transport::{self, Replies},
    };
    let dir = Volume::new();
    let media = dir.0.join("media");
    fs::create_dir(&media).unwrap();
    let data = crate::catalog_tests::flac(&["TITLE=Range"], false);
    fs::write(media.join("one.flac"), &data).unwrap();
    let db = rescan(&dir.0, false).unwrap();
    let page = db.request(&object([("op", "search".into())])).unwrap();
    let track = page.get("items").unwrap().as_array().unwrap()[0]
        .get("id")
        .unwrap();
    let request = |op: &str, hash: &str, count: usize| {
        object([
            ("op", op.into()),
            ("track", track.clone()),
            ("sha256", hash.into()),
            ("offset", 2u64.into()),
            ("count", count.into()),
        ])
        .stringify()
    };
    let hash = crate::codec::sha256(&data);
    let binary = request(transport::READ, &hash, transport::MAX_BLOCK);
    let old = request("read", &hash, transport::MAX_BLOCK);
    let input = format!("{{\"op\":\"audio_capabilities\"}}\n{binary}\n{old}\n");
    let mut output = Vec::new();
    let mut delivered = 0;
    frames(
        input.as_bytes(),
        &mut output,
        |line| transport::reply(&db, line),
        |_, frame| {
            let value = json::parse(&frame.line).unwrap();
            let result = value.get("result").unwrap();
            match delivered {
                0 => assert_eq!(result.as_str(), Some(transport::VERSION)),
                1 => {
                    assert_eq!(frame.bytes, &data[2..]);
                    assert_eq!(result.get("track"), Some(track));
                    assert_eq!(result.get("offset"), Some(&2usize.into()));
                    assert!(result.get("data").is_none());
                }
                _ => {
                    assert!(frame.bytes.is_empty());
                    assert_eq!(
                        result.get("data").and_then(Value::as_str),
                        Some(crate::codec::base64(&data[2..]).as_str())
                    );
                }
            }
            delivered += 1;
        },
        || false,
    )
    .unwrap();
    assert_eq!(delivered, 3);
    for chunk in [1, 2, 7, 8, 9, 64, output.len()] {
        let mut relay = Replies::default();
        let n = output
            .chunks(chunk)
            .map(|c| relay.consume(c).unwrap())
            .sum::<usize>();
        assert_eq!(n, 3);
        assert!(!relay.partial());
    }
    for (hash, n, error) in [
        ("bad", 1, "changed"),
        (&hash[..], transport::MAX_BLOCK + 1, "invalid"),
    ] {
        let frame = transport::reply(&db, request(transport::READ, hash, n).as_bytes());
        assert!(frame.bytes.is_empty());
        assert_eq!(
            json::parse(&frame.line)
                .unwrap()
                .get("error")
                .and_then(Value::as_str),
            Some(error)
        );
    }
}

#[test]
fn binary_relay_ignores_payload_newlines_and_rejects_bad_lengths() {
    use crate::transport::Replies;
    let input = b"\0MPX\0\0\0\x06\n\0\xff\n\r\n{}\n";
    for split in 1..input.len() {
        let mut reader = Replies::default();
        assert_eq!(reader.consume(&input[..split]).unwrap(), 0);
        assert!(reader.partial());
        assert_eq!(reader.consume(&input[split..]).unwrap(), 1);
        assert!(!reader.partial());
    }
    for header in [b"\0MPX\0\0\0\0", b"\0MPX\0\x10\0\x01", b"\0XYZ\0\0\0\x01"] {
        assert!(Replies::default().consume(header).is_err());
    }
}

#[test]
fn frames_preserve_order_and_final_unterminated_request() {
    let mut out = Vec::new();
    let mut delivered = Vec::new();
    frames(
        &b"a\n\xff\nb"[..],
        &mut out,
        |line| line.len().to_string().into(),
        |line, _| delivered.push(line.to_vec()),
        || false,
    )
    .unwrap();
    assert_eq!(out, b"2\n2\n1\n");
    assert_eq!(
        delivered,
        [b"a\n".to_vec(), b"\xff\n".to_vec(), b"b".to_vec()]
    );
}

#[test]
fn frame_limit_includes_newline_and_never_drains_oversize() {
    let mut data = vec![b'x'; MAX_LINE - 1];
    data.push(b'\n');
    data.extend(vec![b'x'; MAX_LINE + 20]);
    data.extend_from_slice(b"\nmore\n");
    let mut input = Cursor::new(data);
    let mut out = Vec::new();
    let mut served = 0;
    frames(
        &mut input,
        &mut out,
        |line| {
            assert_eq!(line.len(), MAX_LINE);
            "accepted".into()
        },
        |_, _| served += 1,
        || false,
    )
    .unwrap();
    assert_eq!(input.position(), (2 * MAX_LINE + 1) as u64);
    assert_eq!(out, b"accepted\n{\"ok\":false,\"error\":\"invalid\"}\n");
    assert_eq!(served, 2);
}

#[test]
fn failed_flush_is_not_counted_as_delivery() {
    struct FailedFlush;
    impl Write for FailedFlush {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(ErrorKind::BrokenPipe.into())
        }
    }
    let mut sent = 0;
    let error = frames(
        &b"x\n"[..],
        FailedFlush,
        |_| "ok".into(),
        |_, _| sent += 1,
        || false,
    )
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    assert_eq!(sent, 0);
}

#[test]
fn probe_requires_exact_empty_page_and_bounded_complete_line() {
    let valid = b"{\"result\":{\"next\":null,\"items\":[]},\"ok\":true}\n";
    assert!(valid_probe(valid));
    assert!(!valid_probe(&[b"\n".as_slice(), valid].concat()));
    assert!(!valid_probe(&valid[..valid.len() - 1]));
    assert!(!valid_probe(b"{\"ok\":true}\n"));
    assert!(!valid_probe(
        b"{\"ok\":true,\"result\":{\"items\":[0],\"next\":null}}\n"
    ));
    assert!(!valid_probe(
        b"{\"ok\":true,\"result\":{\"items\":[],\"next\":1}}\n"
    ));
    assert!(!valid_probe(&[vec![b' '; 256], valid.to_vec()].concat()));
    assert!(!valid_probe(b"\xff\n"));
}

#[test]
fn startup_keeps_unchanged_legacy_cover_until_explicit_scan() {
    use crate::{catalog_tests::flac, codec::sha256, json, storage};
    let dir = Volume::new();
    let root = &dir.0;
    let media = root.join("media");
    fs::create_dir(&media).unwrap();
    let song = media.join("one.flac");
    fs::write(&song, flac(&["title=One"], true)).unwrap();
    assert_eq!(rescan(root, true).unwrap().count(), 1);

    // Downgrade just the origin field, retaining the original signature,
    // checksum and the same recording. The publication pins the file itself.
    let path = root.join("library.mpx");
    let current = fs::read(&path).unwrap();
    let length = |p| u32::from_le_bytes(current[p..p + 4].try_into().unwrap()) as usize;
    let start = 8 + 68 + length(8) + 8;
    let end = start + 68 + length(start);
    let raw = std::str::from_utf8(&current[start + 68..end]).unwrap();
    let json::Value::Object(mut row) = json::parse(raw).unwrap() else {
        panic!();
    };
    assert_eq!(row.remove("embedded"), Some(true.into()));
    let body = json::Value::Object(row).stringify();
    let mut earlier = current[..start].to_vec();
    earlier.extend_from_slice(&(body.len() as u32).to_le_bytes());
    earlier.extend_from_slice(sha256(body.as_bytes()).as_bytes());
    earlier.extend_from_slice(body.as_bytes());
    earlier.extend_from_slice(&current[end..]);
    storage::store(&path, &earlier).unwrap();
    let stamp = || storage::signature(&path.metadata().unwrap());
    let pin = stamp();
    assert_eq!(rescan(root, true).unwrap().count(), 1);
    assert_eq!(stamp(), pin);
    assert_eq!(fs::read(&path).unwrap(), earlier);

    explicit_scan(root).unwrap();
    assert_eq!(fs::read(&path).unwrap(), current);
    let repaired = stamp();
    explicit_scan(root).unwrap();
    assert_eq!(stamp(), repaired);
    assert_eq!(rescan(root, true).unwrap().count(), 1);
    assert_eq!(stamp(), repaired);

    // Startup must still process real changes, including on older catalogs.
    storage::store(&path, &earlier).unwrap();
    fs::write(song, flac(&["title=Changed"], true)).unwrap();
    assert_eq!(rescan(root, true).unwrap().count(), 1);
    let changed = fs::read(&path).unwrap();
    let changed = String::from_utf8_lossy(&changed);
    assert!(changed.contains("\"title\":\"Changed\""));
    assert!(changed.contains("\"embedded\":true"));
}
