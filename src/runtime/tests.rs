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

fn migration_volume() -> Volume {
    use crate::{json, storage};
    let dir = Volume::new();
    let root = &dir.0;
    let media = root.join("media");
    fs::create_dir(&media).unwrap();
    for name in ["catalog.sqlite", "transport.sqlite", ".mpx-initialized"] {
        fs::write(root.join(name), b"retained").unwrap();
    }
    let room =
        json::parse(r#"{"rev":9,"track":null,"playing":false,"queue":["one"],"owner":null}"#)
            .unwrap();
    let manifest = json::object([
        (
            "identity",
            storage::identity(&media.metadata().unwrap()).into(),
        ),
        ("count", 0usize.into()),
        ("room", room),
    ]);
    storage::store(
        &root.join("migration.mpx"),
        format!("{}\n", manifest.stringify()).as_bytes(),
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
        Some(&json::parse(r#"["one"]"#).unwrap())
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
        assert_eq!(
            crate::room::request(root, &state, |_| false),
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
            Some(&json::parse(r#"["one"]"#).unwrap())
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
fn frames_preserve_order_and_final_unterminated_request() {
    let mut out = Vec::new();
    let mut delivered = Vec::new();
    frames(
        &b"a\n\xff\nb"[..],
        &mut out,
        |line| line.len().to_string(),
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
