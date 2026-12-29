//! Exercise the catalog at its public boundary using isolated, metadata-only
//! containers. No encoded audio, decoder, network or resident process is needed.
use crate::{
    codec::{sha256, unbase64},
    json::{self, object, Value as V},
    reply, scan, storage, Engine, Result,
};
use std::{
    fs::{self, DirBuilder},
    io::Write,
    os::unix::fs::{symlink, DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

#[path = "display_tests.rs"]
mod display_tests;

struct Fixture {
    root: PathBuf,
    media: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("mpx-catalog-{}", storage::nonce().unwrap()));
        DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        let media = root.join("source");
        let state = root.join("state");
        for path in [&media, &state] {
            DirBuilder::new().mode(0o700).create(path).unwrap();
        }
        Self { root, media, state }
    }

    fn put(&self, name: &str, data: &[u8]) {
        let path = self.media.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn scan(&self, defer: bool) -> Result<usize> {
        scan(&self.state, &self.media, defer)
    }

    fn open(&self) -> Engine {
        Engine::open(&self.state).unwrap()
    }

    fn index(&self, defer: bool, expected: usize) -> Engine {
        assert_eq!(self.scan(defer), Ok(expected));
        let db = self.open();
        assert_eq!(db.count(), expected);
        db
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nmetadata";
const JPEG: &[u8] = b"\xff\xd8\xffplaceholder";

// STREAMINFO describes the format only. The last byte of the final metadata
// block is EOF. Lengths inside Vorbis comments are little endian.
pub(crate) fn flac(tags: &[&str], picture: bool) -> Vec<u8> {
    fn block(out: &mut Vec<u8>, kind: u8, payload: &[u8]) {
        out.push(kind);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes()[1..]);
        out.extend_from_slice(payload);
    }
    let mut data = b"fLaC".to_vec();
    let mut info = [0; 34];
    info[..4].copy_from_slice(&[0, 16, 0, 16]);
    let format = (44_100u64 << 44) | (1 << 41) | (15 << 36);
    info[10..18].copy_from_slice(&format.to_be_bytes());
    block(&mut data, 0, &info);
    let mut comments = vec![0; 4];
    comments.extend_from_slice(&(tags.len() as u32).to_le_bytes());
    for tag in tags {
        comments.extend_from_slice(&(tag.len() as u32).to_le_bytes());
        comments.extend_from_slice(tag.as_bytes());
    }
    block(&mut data, if picture { 4 } else { 0x84 }, &comments);
    if picture {
        let mut cover = vec![];
        cover.extend_from_slice(&3u32.to_be_bytes());
        cover.extend_from_slice(&9u32.to_be_bytes());
        cover.extend_from_slice(b"image/png");
        for n in [0, 1, 1, 24, 0, PNG.len() as u32] {
            cover.extend_from_slice(&n.to_be_bytes());
        }
        cover.extend_from_slice(PNG);
        block(&mut data, 0x86, &cover);
    }
    data
}

fn text<'a>(obj: &'a V, key: &str) -> &'a str {
    obj.get(key).and_then(V::as_str).unwrap()
}

fn items(page: &V) -> &[V] {
    page.get("items").and_then(V::as_array).unwrap()
}

fn search(db: &Engine, query: &str) -> V {
    db.request(&object([("op", "search".into()), ("query", query.into())]))
        .unwrap()
}

fn track(db: &Engine, op: &str, id: &str) -> Result<V> {
    db.request(&object([("op", op.into()), ("track", id.into())]))
}

fn prepare(db: &Engine, id: &str, flag: V) -> Result<V> {
    db.request(&object([
        ("op", "detail".into()),
        ("track", id.into()),
        ("prepare", flag),
    ]))
}

fn read(id: &str, hash: &str, offset: u64, count: u64) -> V {
    object([
        ("op", "read".into()),
        ("track", id.into()),
        ("sha256", hash.into()),
        ("offset", offset.into()),
        ("count", count.into()),
    ])
}

#[test]
fn directory_listing_stays_bound_when_root_is_replaced() {
    let f = Fixture::new();
    f.put("original", b"x");
    let root = storage::Root::bind(&f.media, None).unwrap();
    assert_eq!(root.entries(Path::new("")).unwrap(), ["original"]);
    fs::rename(&f.media, f.root.join("moved")).unwrap();
    f.put("other", b"y");
    assert!(storage::Root::bind(&f.media, Some(&root.id)).is_err());
    // Either keep enumerating the pinned directory or reject the change.
    if let Ok(names) = root.entries(Path::new("")) {
        assert!(
            names == ["original"],
            "listed names from a replacement root"
        );
    }
}

#[test]
fn lyrics_do_not_read_an_unrelated_hard_link() {
    let f = Fixture::new();
    f.put("item.flac", &flac(&["TITLE=One"], false));
    let db = f.index(false, 1);
    let page = search(&db, "one");
    let id = text(&items(&page)[0], "id");
    let outside = f.root.join("unrelated");
    assert_eq!(text(&track(&db, "lyrics", id).unwrap(), "source"), "none");
    fs::write(&outside, b"outside").unwrap();
    fs::hard_link(&outside, f.media.join("item.lrc")).unwrap();
    if let Ok(value) = track(&db, "lyrics", id) {
        assert!(
            text(&value, "text").is_empty() && text(&value, "source") == "none",
            "unrelated hard-linked sidecar returned"
        );
    }
}

#[test]
fn preparing_a_hash_cannot_write_through_a_replaced_cache_directory() {
    let f = Fixture::new();
    f.put("item.flac", &flac(&["TITLE=One"], false));
    let db = f.index(true, 1);
    let page = search(&db, "one");
    let id = text(&items(&page)[0], "id");
    assert_eq!(text(&track(&db, "detail", id).unwrap(), "sha256"), "");
    let outside = f.root.join("other");
    DirBuilder::new().mode(0o700).create(&outside).unwrap();
    let cache = f.state.join("verified");
    fs::rename(&cache, f.root.join("original")).unwrap();
    symlink(&outside, &cache).unwrap();
    let _ = prepare(&db, id, true.into());
    assert!(
        fs::read_dir(&outside).unwrap().next().is_none(),
        "hash published outside the catalog"
    );
}

#[test]
fn source_access_and_scans_reject_escape_and_detect_replacement() {
    let f = Fixture::new();
    let data = flac(&["TITLE=Original"], false);
    f.put("disc/item.flac", &data);
    f.put(".hidden.flac", &data);
    f.put(".hidden/item.flac", &data);
    f.put("broken.flac", b"fLaC");
    let original = f.media.join("disc/item.flac");
    symlink(&original, f.media.join("alias.flac")).unwrap();
    symlink(&f.state, f.media.join("other")).unwrap();
    fs::write(f.state.join("outside.flac"), &data).unwrap();
    let root = storage::Root::bind(&f.media, None).unwrap();
    for bad in [
        "",
        ".",
        "..",
        "../state/outside.flac",
        "disc/../disc/item.flac",
        "disc",
        "alias.flac",
        "other/outside.flac",
        "x\0y",
    ] {
        assert!(root.access(Path::new(bad)).is_err());
    }
    assert!(root.access(&original).is_err());
    assert!(root.entries(Path::new("other")).is_err());
    let nested = f.media.join("nested");
    fs::create_dir(&nested).unwrap();
    assert!(scan(&nested, &f.media, false).is_err());
    assert!(!nested.join("library.mpx").exists());
    let db = f.index(false, 1);
    let page = search(&db, "original");
    let id = text(&items(&page)[0], "id");
    let request = read(id, &sha256(&data), 0, 4);
    assert_eq!(text(&db.request(&request).unwrap(), "data"), "ZkxhQw==");

    // Even the same underlying file with the same signature cannot be
    // reopened through a substituted intermediate directory symlink.
    let moved = f.root.join("away");
    fs::rename(f.media.join("disc"), &moved).unwrap();
    symlink(&moved, f.media.join("disc")).unwrap();
    assert!(db.request(&request).is_err());
    assert!(track(&db, "lyrics", id).is_err());
    fs::remove_file(f.media.join("disc")).unwrap();
    fs::rename(&moved, f.media.join("disc")).unwrap();
    let sig = storage::signature(&original.metadata().unwrap());
    let result = root.snapshot(Path::new("disc/item.flac"), &sig, |_| {
        fs::rename(&original, f.root.join("retained")).unwrap();
        fs::write(&original, &data).unwrap();
        Ok(7)
    });
    assert_eq!(result, Err("changed"));
}

#[test]
fn private_state_publication_is_atomic_and_refuses_unsafe_files() {
    let f = Fixture::new();
    let path = f.state.join("data");
    storage::store(&path, b"committed").unwrap();
    assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        storage::publish(&path, |draft| {
            draft.write_all(b"partial").unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"committed");
            Err("changed")
        }),
        Err("changed")
    );
    assert_eq!(fs::read(&path).unwrap(), b"committed");
    assert_eq!(fs::read_dir(&f.state).unwrap().count(), 1);
    let alias = f.root.join("alias");
    symlink(&path, &alias).unwrap();
    assert!(storage::private_file(&alias).is_err());
    fs::remove_file(&alias).unwrap();
    fs::hard_link(&path, &alias).unwrap();
    assert!(storage::private_file(&path).is_err());
    fs::remove_file(&alias).unwrap();
    assert!(storage::private_file(&path).is_ok());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(storage::private_file(&path).is_err());
}

#[test]
fn filtered_cursor_uses_last_matching_sequence_and_only_points_to_real_pages() {
    let f = Fixture::new();
    let matched = flac(&["TITLE=Café", "ARTIST=Static", "ALBUM=Unit"], false);
    for path in ["a/1.flac", "b/1.flac"] {
        f.put(path, &matched);
    }
    for path in ["a/0.flac", "a/2.flac", "b/2.flac"] {
        f.put(path, &flac(&["TITLE=Unrelated"], false));
    }
    let db = f.index(false, 5);
    let all = search(&db, "sta CAFÉ");
    let hits = items(&all);
    assert_eq!(hits.len(), 2);
    assert_eq!(text(&hits[0], "sha256"), text(&hits[1], "sha256"));
    for key in ["id", "release"] {
        assert_ne!(text(&hits[0], key), text(&hits[1], key));
    }
    assert_eq!(search(&db, "cafe\u{301} sta"), all);
    assert!(items(&search(&db, "afe")).is_empty());
    let page = |after: V, limit: usize| {
        db.request(&object([
            ("op", "search".into()),
            ("query", "cafe sta".into()),
            ("after", after),
            ("limit", limit.into()),
        ]))
        .unwrap()
    };
    let first = page(0usize.into(), 1);
    assert_eq!(items(&first), &hits[..1]);
    assert_eq!(first.get("next"), hits[0].get("seq"));
    assert_ne!(first.get("next"), Some(&1usize.into()));
    let second = page(first.get("next").unwrap().clone(), 1);
    assert_eq!(items(&second), &hits[1..]);
    assert_eq!(second.get("next"), Some(&V::Null));
    assert_eq!(page(0usize.into(), 2), all);
    assert_eq!(
        page((i64::MAX as u64).into(), 200),
        object([("items", V::Array(vec![])), ("next", V::Null)])
    );
    let only = db
        .request(&object([
            ("op", "search".into()),
            ("release", hits[1].get("release").unwrap().clone()),
        ]))
        .unwrap();
    assert_eq!(items(&only), &hits[1..]);
}

#[test]
fn malformed_requests_are_rejected_without_echoing_input() {
    let f = Fixture::new();
    let db = f.index(false, 0);
    let invalid = object([("ok", false.into()), ("error", "invalid".into())]);
    for (key, value) in [
        ("query", V::Null),
        ("query", "é".repeat(257).into()),
        ("release", true.into()),
        ("limit", 0usize.into()),
        ("limit", 201usize.into()),
        ("limit", true.into()),
        ("after", V::Num("-1".into())),
        ("after", V::Num("0.5".into())),
        ("after", false.into()),
        ("after", (1u64 << 63).into()),
        ("after", "private".into()),
    ] {
        let line = object([("op", "search".into()), (key, value)]).stringify();
        assert_eq!(json::parse(&reply(&db, line.as_bytes())).unwrap(), invalid);
    }
    for raw in [b"\xff".as_slice(), b"[", b"{}", br#"{"op":"private"}"#] {
        assert_eq!(json::parse(&reply(&db, raw)).unwrap(), invalid);
    }
    let lookup = reply(&db, br#"{"op":"detail","track":"../private"}"#);
    assert!(!lookup.contains("private"));
    assert_eq!(
        json::parse(&lookup).unwrap().get("ok"),
        Some(&V::Bool(false))
    );
    assert!(items(&search(&db, &"é".repeat(256))).is_empty());
}

#[test]
fn wire_ranges_are_exact_and_short_at_eof() {
    let f = Fixture::new();
    let data = flac(&["TITLE=Ranges"], true);
    f.put("record.flac", &data);
    let db = f.index(false, 1);
    let page = search(&db, "");
    let item = &items(&page)[0];
    let id = text(item, "id");
    let hash = sha256(&data);
    let size = data.len() as u64;
    assert_eq!(text(item, "sha256"), hash);
    for (offset, count) in [
        (0, 4),
        (0, 1 << 20),
        (3, 1),
        (4, 31),
        (21, 7),
        (size - 2, 7),
        (size - 1, 1),
    ] {
        let response = reply(&db, read(id, &hash, offset, count).stringify().as_bytes());
        let envelope = json::parse(&response).unwrap();
        assert_eq!(envelope.get("ok"), Some(&true.into()));
        let result = envelope.get("result").unwrap();
        assert_eq!(text(result, "mime"), "audio/flac");
        assert_eq!(text(result, "sha256"), hash);
        assert_eq!(result.get("size"), Some(&size.into()));
        let bytes = unbase64(text(result, "data")).unwrap();
        assert_eq!(
            bytes,
            &data[offset as usize..(offset + count).min(size) as usize]
        );
    }
    for (offset, count, error) in [
        (0, 0, "invalid"),
        (0, 1_048_577, "invalid"),
        (size, 1, "range"),
        (u64::MAX, 1, "range"),
    ] {
        assert_eq!(db.request(&read(id, &hash, offset, count)), Err(error));
    }
    assert_eq!(db.request(&read(id, &"0".repeat(64), 0, 1)), Err("changed"));
}

#[test]
fn rescan_publishes_one_complete_revision_and_keeps_identity() {
    let f = Fixture::new();
    let a = flac(&["TITLE=Before"], false);
    let b = flac(&["TITLE=After!"], false);
    assert_eq!(a.len(), b.len());
    f.put("1.flac", &a);
    f.put("2.flac", &flac(&["TITLE=Stable"], false));
    let db = f.index(false, 2);
    let before = search(&db, "");
    let first = &items(&before)[0];
    let id = text(first, "id");
    let second = text(&items(&before)[1], "id");
    let library = f.state.join("library.mpx");
    let sig = storage::signature(&f.media.join("1.flac").metadata().unwrap());
    assert_eq!(f.scan(false), Ok(2));
    assert_eq!(search(&f.open(), ""), before);
    assert_eq!(
        storage::signature(&f.media.join("1.flac").metadata().unwrap()),
        sig
    );

    let committed = fs::read(&library).unwrap();
    // Replace, rather than rewriting in place, to avoid timestamp granularity.
    f.put("replacement", &b);
    fs::rename(f.media.join("replacement"), f.media.join("1.flac")).unwrap();
    let stale = read(id, &sha256(&a), 0, 4);
    assert_eq!(db.request(&stale), Err("changed"));
    f.put("2.flac", b"fLaC");
    assert!(f.scan(false).is_err());
    assert_eq!(fs::read(&library).unwrap(), committed);
    assert_eq!(search(&db, ""), before);
    assert_eq!(search(&f.open(), ""), before);

    fs::remove_file(f.media.join("2.flac")).unwrap();
    assert_eq!(f.scan(false), Ok(1));
    let page = search(&db, "after");
    assert_eq!(page, search(&f.open(), ""));
    let changed = &items(&page)[0];
    assert_eq!(text(changed, "id"), id);
    assert_ne!(text(changed, "version"), text(first, "version"));
    assert_eq!(text(changed, "sha256"), sha256(&b));
    assert_eq!(track(&db, "detail", second), Err("missing"));
    assert_eq!(db.request(&stale), Err("changed"));
    assert!(db.request(&read(id, &sha256(&b), 0, 4)).is_ok());

    let saved = f.root.join("saved");
    fs::rename(&f.media, &saved).unwrap();
    f.put("1.flac", &a);
    assert!(f.scan(false).is_err());
    assert!(db.request(&read(id, &sha256(&b), 0, 4)).is_err());
    fs::remove_file(f.media.join("1.flac")).unwrap();
    fs::remove_dir(&f.media).unwrap();
    fs::rename(saved, &f.media).unwrap();
    fs::remove_file(f.media.join("1.flac")).unwrap();
    assert!(f.scan(false).is_err());
    assert_eq!(search(&f.open(), ""), page);
}

#[test]
fn deferred_hash_requires_boolean_prepare_and_tracks_only_its_generation() {
    let f = Fixture::new();
    let bytes = flac(&["TITLE=Offline"], false);
    f.put("test.flac", &bytes);
    let db = f.index(true, 1);
    let page = search(&db, "");
    let entry = &items(&page)[0];
    let id = text(entry, "id");
    let hash = sha256(&bytes);
    assert_eq!(text(entry, "sha256"), "");
    assert_eq!(text(&track(&db, "detail", id).unwrap(), "sha256"), "");
    for flag in [false.into(), 1usize.into(), "true".into(), V::Null] {
        assert_eq!(text(&prepare(&db, id, flag).unwrap(), "sha256"), "");
    }
    let request = read(id, &hash, 0, 4);
    assert_eq!(db.request(&request), Err("changed"));
    assert_eq!(
        text(&prepare(&db, id, true.into()).unwrap(), "sha256"),
        hash
    );
    assert_eq!(text(&db.request(&request).unwrap(), "data"), "ZkxhQw==");
    let saved = f.root.join("detached");
    fs::rename(&f.media, &saved).unwrap();
    let offline = f.open();
    assert_eq!(
        text(&track(&offline, "detail", id).unwrap(), "sha256"),
        hash
    );
    assert_eq!(items(&search(&offline, "offline")).len(), 1);
    assert!(offline.request(&request).is_err());
    fs::rename(saved, &f.media).unwrap();
    assert_eq!(f.scan(true), Ok(1));
    assert_eq!(text(&track(&db, "detail", id).unwrap(), "sha256"), hash);

    let next = flac(&["TITLE=Different"], false);
    f.put("test.flac", &next);
    assert_eq!(db.request(&request), Err("changed"));
    assert_eq!(f.scan(true), Ok(1));
    let detail = track(&db, "detail", id).unwrap();
    assert_ne!(text(&detail, "version"), text(entry, "version"));
    assert_eq!(text(&detail, "sha256"), "");
    assert_eq!(db.request(&request), Err("changed"));
    assert_eq!(f.scan(false), Ok(1));
    assert_eq!(
        text(&items(&search(&db, "different"))[0], "sha256"),
        sha256(&next)
    );
}

#[test]
fn coarse_media_rechecks_the_requested_bytes_after_a_warm_read() {
    let f = Fixture::new();
    let original: Vec<u8> = (0..262_187).map(|i| (i % 251) as u8).collect();
    f.put("track", &original);
    let hash = sha256(&original);
    let checks = crate::catalog::RangeChecks::default();
    let read = |range| {
        let file = fs::File::open(f.media.join("track")).unwrap();
        checks.read(&file, &hash, original.len() as u64, range)
    };
    let boundary = 131_072;
    let across = || read(boundary - 4..boundary + 4);
    assert_eq!(across().unwrap(), original[131_068..131_076]);
    assert_eq!(read(262_144..262_187).unwrap(), original[262_144..]);

    let mut other = original.clone();
    other[131_073] ^= 1;
    f.put("track", &other);
    assert_eq!(across(), Err("changed"));
    assert_eq!(read(0..0), Err("changed"));
    f.put("track", &original);
    assert_eq!(across().unwrap(), original[131_068..131_076]);
    assert!(read(0..0).unwrap().is_empty());
}

#[test]
fn coarse_prepare_keeps_the_table_but_rechecks_even_the_last_byte() {
    let f = Fixture::new();
    let checks = crate::catalog::RangeChecks::default();
    let mut bytes = vec![0; 131_073];
    // A second recording of the same length needs its own verified table.
    for last in [1, 2] {
        bytes[131_072] = last;
        let hash = sha256(&bytes);
        let size = bytes.len() as u64;
        let prepare = || {
            let file = fs::File::open(f.media.join("track")).unwrap();
            checks.read(&file, &hash, size, 0..0)
        };
        f.put("track", &bytes);
        assert_eq!(prepare(), Ok(vec![]));
        checks.assert_table_retained(&hash, || {
            assert_eq!(prepare(), Ok(vec![]));
            f.put("track", &bytes[..131_072]);
            assert_eq!(prepare(), Err("unavailable"));
            bytes[131_072] = 0;
            f.put("track", &bytes);
            assert_eq!(prepare(), Err("changed"));
            bytes[131_072] = last;
            f.put("track", &bytes);
            assert_eq!(prepare(), Ok(vec![]));
        });
    }
}

#[test]
fn prepared_hash_rechecks_the_root_but_browsing_works_offline() {
    for defer in [false, true] {
        let f = Fixture::new();
        let bytes = flac(&["TITLE=Original"], false);
        let hash = sha256(&bytes);
        let name = "disc/item.flac";
        f.put(name, &bytes);
        let db = f.index(defer, 1);
        let page = search(&db, "");
        let row = &items(&page)[0];
        let id = text(row, "id");
        assert_eq!(text(row, "sha256").is_empty(), defer);
        let detail = prepare(&db, id, true.into()).unwrap();
        assert_eq!(text(&detail, "sha256"), hash);
        let request = read(id, &hash, 0, 64);
        let binding = || storage::signature(&f.media.join(name).metadata().unwrap());
        let original = binding();
        let saved = f.root.join("saved");
        let index = f.state.join("library.mpx");
        let before = fs::read(&index).unwrap();

        // Move the parent intact so only the root identity changes.
        fs::rename(&f.media, &saved).unwrap();
        fs::create_dir(&f.media).unwrap();
        fs::rename(saved.join("disc"), f.media.join("disc")).unwrap();
        assert_eq!(binding(), original);
        assert_eq!(db.request(&request), Err("changed"));
        assert_eq!(prepare(&db, id, true.into()).map(drop), Err("changed"));

        fs::rename(f.media.join("disc"), saved.join("disc")).unwrap();
        fs::remove_dir(&f.media).unwrap();
        let offline = f.open();
        assert_eq!(track(&offline, "detail", id).unwrap(), detail);
        assert_eq!(prepare(&offline, id, false.into()).unwrap(), detail);
        assert_eq!(text(&items(&search(&offline, ""))[0], "sha256"), hash);
        assert_eq!(
            prepare(&offline, id, true.into()).map(drop),
            Err("unavailable")
        );
        assert_eq!(offline.request(&request), Err("unavailable"));

        fs::rename(saved, &f.media).unwrap();
        assert_eq!(prepare(&offline, id, true.into()).unwrap(), detail);
        let block = offline.request(&request).unwrap();
        assert_eq!(unbase64(text(&block, "data")).unwrap(), &bytes[..64]);
        assert_eq!(fs::read(index).unwrap(), before);
    }
}

#[test]
fn prepared_hash_rejects_an_identical_file_replaced_under_the_same_root() {
    for defer in [false, true] {
        let f = Fixture::new();
        let bytes = flac(&["TITLE=Original"], false);
        f.put("item.flac", &bytes);
        let db = f.index(defer, 1);
        let page = search(&db, "");
        let id = text(&items(&page)[0], "id");
        let detail = prepare(&db, id, true.into()).unwrap();
        let hash = text(&detail, "sha256");
        assert_eq!(hash, sha256(&bytes));
        f.put("replacement", &bytes);
        fs::rename(f.media.join("replacement"), f.media.join("item.flac")).unwrap();
        assert_eq!(db.request(&read(id, hash, 0, 64)), Err("changed"));
        assert_eq!(prepare(&db, id, true.into()).map(drop), Err("changed"));
        assert_eq!(track(&db, "detail", id).unwrap(), detail);
    }
}

#[test]
fn damaged_snapshot_fails_closed_and_a_valid_replacement_is_seen() {
    let f = Fixture::new();
    f.put("one.flac", &flac(&["TITLE=Retained"], false));
    let db = f.index(false, 1);
    let expected = search(&db, "");
    let path = f.state.join("library.mpx");
    let bytes = fs::read(&path).unwrap();
    let mut damaged = bytes.clone();
    *damaged.last_mut().unwrap() ^= 1;
    let query = object([("op", "search".into())]);
    for malformed in [&damaged[..], &bytes[..bytes.len() - 1]] {
        storage::store(&path, malformed).unwrap();
        assert!(Engine::open(&f.state).is_err());
        assert!(db.request(&query).is_err());
        assert!(f.scan(false).is_err());
        assert_eq!(fs::read(&path).unwrap(), malformed);
    }
    storage::store(&path, &bytes).unwrap();
    assert_eq!(db.request(&query).unwrap(), expected);
}

#[test]
fn detail_preserves_tags_artist_groups_whole_credits_and_lyrics_prefer_embedded() {
    let f = Fixture::new();
    f.put(
        "set/1.flac",
        &flac(
            &[
                "TITLE=One",
                "ALBUM=Batch",
                "ARTIST=Unit",
                "DISCNUMBER=02/2",
                "TRACKNUMBER=03/9",
                "GENRE=Beta",
                "genre=Alpha",
                "DATE=2020-01-02",
                "COMPOSER=Credit",
                "LABEL=Label",
                "ARTISTBIO=Bio",
                "LYRICS-eng=  embedded field\r\n",
            ],
            true,
        ),
    );
    f.put(
        "set/2.flac",
        &flac(
            &[
                "TITLE=Two",
                "ALBUM=Batch",
                "ARTIST=Other",
                "ALBUMARTIST=Unit",
                "GENRE=Beta",
                "DATE=2019",
                "LYRICS_URL=ignored",
            ],
            false,
        ),
    );
    f.put("set/1.lrc", b"ignored");
    f.put("set/2.LRC", b"\xef\xbb\xbfsidecar field\r\n");
    f.put("else/3.flac", &flac(&["ARTIST=Unit Longer"], false));
    let db = f.index(false, 3);
    let page = search(&db, "one");
    let item = &items(&page)[0];
    assert!(item.get("tags").is_none());
    let id = text(item, "id");
    let detail = track(&db, "detail", id).unwrap();
    for record in [item, &detail] {
        for key in ["path", "root", "sig", "folder", "words"] {
            assert!(record.get(key).is_none());
        }
        assert_eq!(record.get("disc_no"), Some(&2usize.into()));
        assert_eq!(record.get("track_no"), Some(&3usize.into()));
        assert_eq!(text(record.get("audio").unwrap(), "codec"), "flac");
    }
    let tags = detail.get("tags").unwrap();
    assert_eq!(
        tags.get("genre"),
        Some(&json::parse(r#"["Beta","Alpha"]"#).unwrap())
    );
    let artist = db
        .request(&object([
            ("op", "artist".into()),
            ("name", "  uNiT ".into()),
        ]))
        .unwrap();
    for (key, expected) in [
        ("tracks", "2"),
        ("releases", "1"),
        ("years", r#"["2019","2020"]"#),
        ("genres", r#"["Alpha","Beta"]"#),
        ("labels", r#"["Label"]"#),
        ("credits", r#"["Composer — Credit"]"#),
        ("links", "[]"),
    ] {
        assert_eq!(
            artist.get(key),
            Some(&json::parse(expected).unwrap()),
            "{key}"
        );
    }
    assert_eq!(text(&artist, "bio"), "Bio");
    let second = search(&db, "two");
    let other = text(&items(&second)[0], "id");
    for (key, source, body) in [
        (id, "embedded", "  embedded field\r\n"),
        (other, "sidecar", "sidecar field\r\n"),
    ] {
        assert_eq!(
            track(&db, "lyrics", key),
            Ok(object([("source", source.into()), ("text", body.into())]))
        );
    }
    fs::remove_file(f.media.join("set/2.LRC")).unwrap();
    assert_eq!(
        text(&track(&db, "lyrics", other).unwrap(), "source"),
        "none"
    );
}

#[test]
fn cover_lookup_prefers_embedded_rejects_stale_and_checks_stored_bytes() {
    let f = Fixture::new();
    f.put("a.flac", &flac(&["TITLE=Embedded"], true));
    f.put("b.flac", &flac(&["TITLE=Folder"], false));
    f.put("COVER.JPG", JPEG);
    let db = f.index(false, 2);
    let cover = |hash: &str| db.request(&object([("op", "cover".into()), ("hash", hash.into())]));
    for (name, bytes, mime) in [
        ("embedded", PNG, "image/png"),
        ("folder", JPEG, "image/jpeg"),
    ] {
        let entry = search(&db, name);
        let hash = text(&items(&entry)[0], "cover");
        assert_eq!(hash, sha256(bytes));
        let image = cover(hash).unwrap();
        assert_eq!(text(&image, "mime"), mime);
        assert_eq!(unbase64(text(&image, "data")).unwrap(), bytes);
    }
    fs::remove_file(f.media.join("COVER.JPG")).unwrap();
    assert_eq!(f.scan(false), Ok(2));
    assert_eq!(
        items(&search(&db, "folder"))[0].get("cover"),
        Some(&V::Null)
    );
    assert_eq!(cover(&sha256(JPEG)), Err("missing"));
    let hash = sha256(PNG);
    storage::store(&f.state.join("art").join(&hash), JPEG).unwrap();
    assert_eq!(cover(&hash), Err("changed"));
}

pub(crate) const LEGACY_ID: &str = "0123456789abcdef0123456789abcdef";

// The exporter sends one room header followed by path digests, never paths.
pub(crate) fn header(identity: &str, count: usize, entries: usize) -> String {
    let room = object([
        ("rev", 7usize.into()),
        ("track", V::Null),
        ("owner", V::Null),
        ("playing", false.into()),
        ("queue", V::Array(vec![LEGACY_ID.into(), LEGACY_ID.into()])),
    ]);
    object([
        ("room", room),
        ("count", count.into()),
        ("entries", entries.into()),
        ("identity", identity.into()),
    ])
    .stringify()
}

pub(crate) fn mapping(path: &str, id: &str, seq: u64, present: bool) -> String {
    object([
        ("path", sha256(path.as_bytes()).into()),
        ("id", id.into()),
        ("seq", seq.into()),
        ("present", present.into()),
        ("sig", "0/0/0/0/0".into()),
        ("sha256", "a".repeat(64).into()),
    ])
    .stringify()
}

#[test]
fn prepared_ranges_are_bound_to_each_library_even_with_the_same_copy_id() {
    let east = flac(&["TITLE=East"], false);
    let west = flac(&["TITLE=West"], false);
    assert_eq!(east.len(), west.len());
    for (bytes, other, defer) in [(&east, &west, false), (&west, &east, true)] {
        let f = Fixture::new();
        f.put("item.flac", bytes);
        let identity = storage::identity(&f.media.metadata().unwrap());
        let manifest = format!(
            "{}\n{}\n",
            header(&identity, 1, 1),
            mapping("item.flac", LEGACY_ID, 1, true)
        );
        storage::store(&f.state.join("migration.mpx"), manifest.as_bytes()).unwrap();
        let db = f.index(defer, 1);
        let hash = sha256(bytes);
        let size = bytes.len() as u64;
        let detail = prepare(&db, LEGACY_ID, true.into()).unwrap();
        assert_eq!(text(&detail, "sha256"), hash);
        let binary = |digest: &str, offset: u64, count: u64| {
            let req = object([
                ("op", crate::transport::READ.into()),
                ("track", LEGACY_ID.into()),
                ("sha256", digest.into()),
                ("offset", offset.into()),
                ("count", count.into()),
            ]);
            crate::transport::reply(&db, req.stringify().as_bytes())
        };
        let wrong = binary(&sha256(other), 0, 64);
        assert!(wrong.bytes.is_empty());
        assert_eq!(text(&json::parse(&wrong.line).unwrap(), "error"), "changed");
        for (offset, count) in [(0, 64), (3, 17), (size - 2, 64), (0, size)] {
            let frame = binary(&hash, offset, count);
            let end = (offset + count).min(size);
            assert_eq!(frame.bytes, &bytes[offset as usize..end as usize]);
            let reply = json::parse(&frame.line).unwrap();
            let result = reply.get("result").unwrap();
            assert_eq!(text(result, "track"), LEGACY_ID);
            assert_eq!(text(result, "sha256"), hash);
            assert_eq!(result.get("offset"), Some(&offset.into()));
            assert_eq!(result.get("size"), Some(&size.into()));
        }
    }
}

#[test]
fn import_preserves_ids_and_queue_but_recomputes_stale_hashes_once() {
    let f = Fixture::new();
    let name = "set/entry.flac";
    let bytes = flac(&["TITLE=Mapped"], false);
    f.put(name, &bytes);
    f.put("other.flac", &flac(&["TITLE=Extra"], false));
    let m = f.media.metadata().unwrap();
    let identity = format!("{}/{}", m.dev(), m.ino());
    let manifest = format!(
        "{}\n{}\n",
        header(&identity, 1, 1),
        mapping(name, LEGACY_ID, 17, true)
    );
    storage::store(&f.state.join("migration.mpx"), manifest.as_bytes()).unwrap();
    let db = f.index(false, 2);
    let detail = track(&db, "detail", LEGACY_ID).unwrap();
    assert_eq!(text(&detail, "title"), "Mapped");
    assert_eq!(detail.get("seq"), Some(&17usize.into()));
    assert_eq!(text(&detail, "sha256"), sha256(&bytes));
    let state = object([("op", "state".into())]);
    let imported = db.request(&state).unwrap();
    assert_eq!(imported.get("rev"), Some(&7usize.into()));
    assert_eq!(
        imported.get("queue"),
        Some(&V::Array(vec![LEGACY_ID.into(), LEGACY_ID.into()]))
    );
    let changed = db
        .request(&object([
            ("op", "control".into()),
            ("action", "clear".into()),
            ("client", "test".into()),
            ("rev", 7usize.into()),
        ]))
        .unwrap();
    assert_eq!(changed.get("rev"), Some(&8usize.into()));
    let reopened = f.index(false, 2);
    assert_eq!(reopened.request(&state).unwrap(), changed);
    assert_eq!(track(&reopened, "detail", LEGACY_ID).unwrap(), detail);
}

#[test]
fn incomplete_duplicate_or_foreign_mappings_cannot_publish_partial_state() {
    let f = Fixture::new();
    f.put("one.flac", &flac(&["TITLE=One"], false));
    f.put("two.flac", &flac(&["TITLE=Two"], false));
    let identity = storage::identity(&f.media.metadata().unwrap());
    let one = header(&identity, 1, 1);
    let two = header(&identity, 2, 2);
    let first = mapping("one.flac", LEGACY_ID, 3, true);
    let other_id = "b".repeat(32);
    for (case, data) in [
        format!("{}\n{first}\n", header("0/0", 1, 1)),
        format!("{two}\n{first}\n"),
        format!("{one}\n{first}"),
        format!(
            "{one}\n{}\n",
            first.replace("\"present\":true", "\"present\":1")
        ),
        format!("{one}\n{}\n", first.replace("\"seq\":3", "\"seq\":\"3\"")),
        format!("{}\n{first}\n", header(&identity, 1, 2)),
        format!("{}\n{first}\n", header(&identity, 0, 1)),
        format!("{one}\n{}\n", mapping("unknown.flac", LEGACY_ID, 3, true)),
        format!("{one}\n{}\n", mapping("one.flac", LEGACY_ID, 0, true)),
        format!("{one}\n{}\n", mapping("one.flac", LEGACY_ID, 1 << 53, true)),
        format!(
            "{two}\n{first}\n{}\n",
            mapping("two.flac", LEGACY_ID, 7, true)
        ),
        format!(
            "{two}\n{first}\n{}\n",
            mapping("one.flac", &other_id, 7, true)
        ),
        format!(
            "{two}\n{first}\n{}\n",
            mapping("two.flac", &other_id, 3, true)
        ),
    ]
    .into_iter()
    .enumerate()
    {
        // A rejected import may have left a pending transaction. A subsequent
        // case must fail on its own data, not on that earlier transaction.
        let dest = f.root.join(format!("invalid-{case}"));
        storage::state_dir(&dest).unwrap();
        storage::store(&dest.join("migration.mpx"), data.as_bytes()).unwrap();
        assert!(scan(&dest, &f.media, false).is_err());
        for name in ["library.mpx", "room.json"] {
            assert!(!dest.join(name).exists());
        }
    }
}

#[test]
fn a_removed_current_recording_cannot_be_started_or_taken_over() {
    for (rev, slot) in [("rev", ""), ("session_rev", r#","session":1"#)] {
        let f = Fixture::new();
        f.put("keep.flac", &flac(&["TITLE=Retained"], false));
        f.put("item.flac", &flac(&["TITLE=Removed"], false));
        let db = f.index(false, 2);
        let find = |title| text(&items(&search(&db, title))[0], "id").to_owned();
        let (kept, removed) = (find("retained"), find("removed"));
        let state = || {
            db.request(&json::parse(&format!(r#"{{"op":"state"{slot}}}"#)).unwrap())
                .unwrap()
        };
        let control = |action: &str, client: &str, track: &str| {
            let now = state();
            let (at, item) = (
                now.get(rev).unwrap().stringify(),
                now.get("occurrence").unwrap().stringify(),
            );
            let req = format!(
                r#"{{"op":"control","action":"{action}","client":"{client}","track":"{track}","occurrence":{item},"{rev}":{at}{slot}}}"#
            );
            db.request(&json::parse(&req).unwrap())
        };
        control("select", "desk", &removed).unwrap();
        control("enqueue", "desk", &kept).unwrap();
        let bytes = fs::read(f.media.join("item.flac")).unwrap();
        fs::remove_file(f.media.join("item.flac")).unwrap();
        assert_eq!(f.scan(false), Ok(1));
        // Another controller cannot take over, and nothing changes when it tries.
        let before = state();
        assert_eq!(control("take", "phone", &removed), Err("missing"));
        assert_eq!(state(), before);
        let paused = control("pause", "desk", &removed).unwrap();
        assert_eq!(control("play", "desk", &removed), Err("missing"));
        assert_eq!(state(), paused);
        // The same recording plays again once a rescan finds it.
        f.put("item.flac", &bytes);
        assert_eq!(f.scan(false), Ok(2));
        control("play", "desk", &removed).unwrap();
        fs::remove_file(f.media.join("item.flac")).unwrap();
        assert_eq!(f.scan(false), Ok(1));
        // Leaving and moving to the next readable recording still work.
        control("leave", "desk", &removed).unwrap();
        let next = control("next", "desk", &removed).unwrap();
        assert_eq!(text(&next, "track"), kept);
        control("take", "phone", &kept).unwrap();
    }
}

#[test]
fn room_rechecks_the_catalog_selected_before_the_lock() {
    for private in [false, true] {
        let f = Fixture::new();
        f.put("keep.flac", &flac(&["TITLE=Retained"], false));
        f.put("item.flac", &flac(&["TITLE=Requested"], false));
        let db = f.index(false, 2);
        let find = |title| text(&items(&search(&db, title))[0], "id").to_owned();
        let kept = find("retained");
        let requested = find("requested");
        let slot = if private { r#","session":1"# } else { "" };
        let state = json::parse(&format!(r#"{{"op":"state"{slot}}}"#)).unwrap();
        let control = |action: &str, track: &str, current: &V| {
            let rev = if private { "session_rev" } else { "rev" };
            let mut req = object([
                ("op", "control".into()),
                ("action", action.into()),
                ("client", "test".into()),
                ("track", track.into()),
                (rev, current.get(rev).unwrap().clone()),
            ]);
            if let V::Object(fields) = &mut req {
                if action == "pause" {
                    fields.insert(
                        "occurrence".into(),
                        current.get("occurrence").unwrap().clone(),
                    );
                    fields.insert("position_ms".into(), 4200usize.into());
                }
                if private {
                    fields.insert("session".into(), 1usize.into());
                }
            }
            req
        };
        let initial = db.request(&state).unwrap();
        let playing = db.request(&control("select", &kept, &initial)).unwrap();
        let mut paused = db.request(&control("pause", &kept, &playing)).unwrap();
        // Keep one paused player and one revision chain through all four
        // scans. Private sessions live for the lifetime of the process.
        for change in ["unchanged", "replace", "unrelated", "remove"] {
            let queued = db.request(&control("enqueue", &kept, &paused)).unwrap();
            assert_eq!(queued.get("position_ms"), Some(&4200usize.into()));
            let room = || fs::read(f.state.join("room.json")).unwrap();
            let before = room();
            let command = control("enqueue", &requested, &queued);
            // Finish a real rescan after admission and before entering the
            // room. Replacing the bytes at the same path preserves the ID.
            let result = db.request_before_publish(&command, || {
                match change {
                    "remove" => fs::remove_file(f.media.join("item.flac")).unwrap(),
                    "replace" => f.put("item.flac", &flac(&["TITLE=Revised"], false)),
                    "unrelated" => f.put("keep.flac", &flac(&["TITLE=Other revision"], false)),
                    _ => (),
                }
                assert_eq!(f.scan(false), Ok(if change == "remove" { 1 } else { 2 }));
            });
            if change == "unchanged" {
                assert!(result.is_ok());
            } else {
                assert_eq!(result, Err("changed"));
                assert_eq!(room(), before);
                assert_eq!(db.request(&state).unwrap(), queued);
                if change == "remove" {
                    assert_eq!(db.request(&command), Err("missing"));
                    assert_eq!(room(), before);
                    assert_eq!(db.request(&state).unwrap(), queued);
                    continue;
                }
                if change == "replace" {
                    assert_eq!(find("revised"), requested);
                }
                // Retrying on the refreshed catalog succeeds only once.
                db.request(&command).unwrap();
            }
            assert_eq!(db.request(&command), Err("changed"));
            let reopened = f.open().request(&state).unwrap();
            assert_eq!(reopened.get("position_ms"), Some(&4200usize.into()));
            assert_eq!(
                reopened.get("queue"),
                Some(&V::Array(vec![
                    kept.as_str().into(),
                    requested.as_str().into()
                ]))
            );
            if private {
                assert_eq!(room(), before);
            }
            paused = db.request(&control("clear", &kept, &reopened)).unwrap();
            assert_eq!(paused.get("position_ms"), Some(&4200usize.into()));
            assert_eq!(paused.get("playing"), Some(&false.into()));
        }
    }
}

#[test]
fn room_publication_refuses_a_broken_lock_after_staging() {
    let f = Fixture::new();
    f.put("a.flac", &flac(&["TITLE=First"], false));
    let db = f.index(false, 1);
    let live = f.state.join("library.mpx");
    let before = fs::read(&live).unwrap();
    let lock = f.state.join("room.lock");
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
    f.put("b.flac", &flac(&["TITLE=Second"], false));
    assert!(f.scan(false).is_err());
    assert_eq!(fs::read(&live).unwrap(), before);
    assert_eq!(db.count(), 1);
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(f.scan(false), Ok(2));
    assert_eq!(db.count(), 2);
}

#[test]
fn catalog_guard_spans_rename_but_not_candidate_preparation() {
    struct Guard(PathBuf);
    impl Drop for Guard {
        fn drop(&mut self) {
            assert_eq!(fs::read(&self.0).unwrap(), b"second");
        }
    }

    let f = Fixture::new();
    let path = f.state.join("library.mpx");
    storage::store(&path, b"first").unwrap();
    // Exercise the real rescan path. A room request can still acquire the
    // lock while the scanner is building the next snapshot.
    crate::runtime::publish_catalog(
        &f.state,
        &f.media,
        None,
        |file| {
            let _room = crate::room::Initialization::lock(&f.state)?;
            file.write_all(b"staged").map_err(|_| storage::IO)
        },
        || Ok(()),
    )
    .unwrap();
    // An early drop would observe "staged" instead of the new contents.
    storage::publish_checked(
        &path,
        |file| file.write_all(b"second").map_err(|_| storage::IO),
        |_| {
            assert_eq!(fs::read(&path).unwrap(), b"staged");
            Ok(Guard(path.clone()))
        },
    )
    .unwrap();
}

#[test]
fn rescan_does_not_lock_or_publish_into_a_replaced_directory() {
    let f = Fixture::new();
    let path = f.state.join("library.mpx");
    storage::store(&path, b"original").unwrap();
    let moved = f.root.join("moved");
    let result = crate::runtime::publish_catalog(
        &f.state,
        &f.media,
        None,
        |file| {
            file.write_all(b"candidate").map_err(|_| storage::IO)?;
            fs::rename(&f.state, &moved).unwrap();
            DirBuilder::new().mode(0o700).create(&f.state).unwrap();
            storage::store(&path, b"replacement")
        },
        || Ok(()),
    );
    assert_eq!(result, Err("changed"));
    assert_eq!(fs::read(moved.join("library.mpx")).unwrap(), b"original");
    assert_eq!(fs::read(&path).unwrap(), b"replacement");
    assert!(!f.state.join("room.lock").exists());
    assert!(moved.join("room.lock").is_file());
    assert_eq!(fs::read_dir(moved).unwrap().count(), 2);
}

#[test]
fn reload_never_queues_a_removed_recording() {
    let f = Fixture::new();
    f.put("stay.flac", &flac(&["TITLE=Retained"], false));
    f.put("gone.flac", &flac(&["TITLE=Removed"], false));
    let db = f.index(false, 2);
    let enqueue = |title| {
        let page = search(&db, title);
        object([
            ("op", "control".into()),
            ("action", "enqueue".into()),
            ("client", "test".into()),
            ("rev", 0usize.into()),
            ("track", text(&items(&page)[0], "id").into()),
        ])
    };
    let gone = enqueue("removed");
    let stay = enqueue("retained");
    let state = object([("op", "state".into())]);
    let initial = db.request(&state).unwrap();
    let room = || fs::read(f.state.join("room.json")).unwrap();
    let before = room();
    fs::remove_file(f.media.join("gone.flac")).unwrap();
    assert_eq!(f.scan(false), Ok(1));
    db.during_reload(|| {
        for command in [&gone, &stay, &state, &gone] {
            assert_eq!(db.request(command), Err("changed"));
            assert_eq!(room(), before);
        }
    });
    assert_eq!(db.request(&gone), Err("missing"));
    assert_eq!(db.request(&state).unwrap(), initial);
    assert_eq!(room(), before);
    db.request(&stay).unwrap();
    assert_eq!(
        db.request(&state).unwrap().get("queue"),
        Some(&V::Array(vec![text(&stay, "track").into()]))
    );
}

#[test]
fn reload_never_serves_bytes_against_an_invalid_replacement() {
    let f = Fixture::new();
    let data = flac(&["TITLE=Retained"], false);
    f.put("stay.flac", &data);
    let db = f.index(false, 1);
    let page = search(&db, "");
    let req = read(text(&items(&page)[0], "id"), &sha256(&data), 0, 7);
    let state = object([("op", "state".into())]);
    let initial = db.request(&state).unwrap();
    let available = || {
        assert_eq!(db.audio(&req).unwrap().bytes, &data[..7]);
        assert_eq!(
            unbase64(text(&db.request(&req).unwrap(), "data")).unwrap(),
            &data[..7]
        );
        assert_eq!(db.request(&state).unwrap(), initial);
    };
    // Unchanged stamps must still take the fast path while the lock is held.
    db.during_reload(available);
    let path = f.state.join("library.mpx");
    let valid = fs::read(&path).unwrap();
    storage::store(&path, b"invalid").unwrap();
    db.during_reload(|| {
        assert_eq!(db.audio(&req).err(), Some("changed"));
        assert_eq!(db.request(&req), Err("changed"));
        assert_eq!(db.request(&state), Err("changed"));
    });
    assert!(db.audio(&req).is_err());
    assert!(db.request(&state).is_err());
    storage::store(&path, &valid).unwrap();
    available();
}

#[test]
fn restoring_a_temporarily_absent_path_preserves_queue_references() {
    let f = Fixture::new();
    f.put("anchor.flac", &flac(&["TITLE=Anchor"], false));
    f.put("item.flac", &flac(&["TITLE=Returning"], false));
    let db = f.index(false, 2);
    let page = search(&db, "returning");
    let id = text(&items(&page)[0], "id");
    db.request(&object([
        ("op", "control".into()),
        ("action", "enqueue".into()),
        ("client", "test".into()),
        ("rev", 0usize.into()),
        ("track", id.into()),
    ]))
    .unwrap();

    let path = f.media.join("item.flac");
    let saved = f.root.join("detached");
    fs::rename(&path, &saved).unwrap();
    assert_eq!(f.scan(false), Ok(1));
    assert!(items(&search(&db, "returning")).is_empty());
    assert_eq!(track(&db, "detail", id), Err("missing"));
    fs::rename(saved, path).unwrap();
    let restored = f.index(false, 2);
    let state = restored.request(&object([("op", "state".into())])).unwrap();
    assert_eq!(state.get("queue"), Some(&V::Array(vec![id.into()])));
    let found = search(&restored, "returning");
    assert_eq!(items(&found).len(), 1);
    assert!(
        text(&items(&found)[0], "id") == id,
        "restoring the path orphaned its queued ID"
    );
    assert!(track(&db, "detail", id).is_ok());
}

#[test]
fn deleting_a_previous_page_does_not_silently_skip_surviving_items() {
    let f = Fixture::new();
    for name in ["a", "b", "c"] {
        f.put(
            &format!("{name}.flac"),
            &flac(&[&format!("TITLE={name}")], false),
        );
    }
    let db = f.index(false, 3);
    let page = |after: V, limit: usize| {
        db.request(&object([
            ("op", "search".into()),
            ("after", after),
            ("limit", limit.into()),
        ]))
    };
    let first = page(0usize.into(), 1).unwrap();
    let removed = text(&items(&first)[0], "title");
    assert!(matches!(removed, "a" | "b" | "c"));
    let cursor = first.get("next").unwrap().clone();
    assert_ne!(cursor, V::Null);
    fs::remove_file(f.media.join(format!("{removed}.flac"))).unwrap();
    assert_eq!(f.scan(false), Ok(2));
    let remaining = search(&db, "");
    assert_eq!(items(&remaining).len(), 2);
    // Explicit invalidation also lets the reader restart at the first page.
    match page(cursor, 200) {
        Err("changed") => {}
        result => assert!(
            result == Ok(remaining),
            "continuation omitted a surviving item"
        ),
    }
}

#[test]
fn prepared_digest_is_visible_to_browsing_clients_after_reopen() {
    let f = Fixture::new();
    let bytes = flac(&["TITLE=Browse"], false);
    f.put("item.flac", &bytes);
    let db = f.index(true, 1);
    let page = search(&db, "");
    let id = text(&items(&page)[0], "id");
    let hash = sha256(&bytes);
    assert_eq!(
        text(&prepare(&db, id, true.into()).unwrap(), "sha256"),
        hash
    );
    let reopened = f.open();
    assert!(reopened.request(&read(id, &hash, 0, 4)).is_ok());
    let result = search(&reopened, "browse");
    let row = &items(&result)[0];
    assert_eq!(text(row, "id"), id);
    assert!(
        text(row, "sha256") == hash,
        "search still marks an already readable copy as unprepared"
    );
}

#[test]
fn private_index_and_shared_volume_have_distinct_child_permissions() {
    let f = Fixture::new();
    let new = f.root.join("new");
    storage::state_dir(&new).unwrap();
    assert_eq!(new.metadata().unwrap().mode() & 0o777, 0o700);
    let alias = f.root.join("alias");
    symlink(&new, &alias).unwrap();
    assert!(storage::state_dir(&alias).is_err());
    assert!(storage::state_dir(&alias.join("child")).is_err());
    assert!(!new.join("child").exists());
    for mode in [0o770, 0o777, 0o2772] {
        fs::set_permissions(&f.state, fs::Permissions::from_mode(mode)).unwrap();
        assert!(storage::state_dir(&f.state).is_err());
        assert!(storage::store(&f.state.join("denied"), b"x").is_err());
        assert!(!f.state.join("denied").exists());
    }
    fs::set_permissions(&f.state, fs::Permissions::from_mode(0o2770)).unwrap();
    // Filesystems can strip setgid. A resulting 0770 must still be refused.
    extern "C" {
        fn getegid() -> u32;
    }
    let metadata = f.state.metadata().unwrap();
    if metadata.mode() & 0o7777 != 0o2770 || metadata.gid() != unsafe { getegid() } {
        assert!(storage::state_dir(&f.state).is_err());
        fs::set_permissions(&f.state, fs::Permissions::from_mode(0o700)).unwrap();
    }
    storage::state_dir(&f.state).unwrap();
    f.put("item.flac", &flac(&["TITLE=Volume"], false));
    let db = f.index(false, 1);
    assert!(db.request(&object([("op", "state".into())])).is_ok());
    assert_eq!(
        f.state.join("library.mpx").metadata().unwrap().mode() & 0o777,
        0o600
    );
    for dir in ["art", "verified"] {
        let child = f.state.join(dir);
        assert_eq!(child.metadata().unwrap().mode() & 0o077, 0);
        fs::set_permissions(&child, fs::Permissions::from_mode(0o2770)).unwrap();
        assert!(storage::subdir(&child).is_err());
        assert!(f.scan(false).is_err());
        fs::set_permissions(child, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[test]
fn migration_seeds_historical_ids_and_the_largest_cursor_before_scanning() {
    let f = Fixture::new();
    // The new path sorts first. The largest exported sequence belongs to a
    // temporarily unavailable entry referenced twice in the saved queue.
    f.put("a.flac", &flac(&["TITLE=New"], false));
    f.put("z.flac", &flac(&["TITLE=Existing"], false));
    let identity = storage::identity(&f.media.metadata().unwrap());
    let present_id = "b".repeat(32);
    let manifest = format!(
        "{}\n{}\n{}\n",
        header(&identity, 1, 2),
        mapping("z.flac", &present_id, 17, true),
        mapping("gone.flac", LEGACY_ID, 91, false)
    );
    storage::store(&f.state.join("migration.mpx"), manifest.as_bytes()).unwrap();
    let db = f.index(false, 2);
    let page = search(&db, "");
    let rows = items(&page);
    assert_eq!(text(&rows[0], "id"), present_id);
    assert_eq!(rows[0].get("seq"), Some(&17usize.into()));
    let new_seq = rows[1].get("seq").and_then(V::as_u64).unwrap();
    assert!(new_seq > 91);
    assert_eq!(track(&db, "detail", LEGACY_ID), Err("missing"));
    assert_eq!(f.scan(false), Ok(2));
    f.put("gone.flac", &flac(&["TITLE=Restored"], false));
    let reopened = f.index(false, 3);
    let state = reopened.request(&object([("op", "state".into())])).unwrap();
    assert_eq!(
        state.get("queue"),
        Some(&V::Array(vec![LEGACY_ID.into(), LEGACY_ID.into()]))
    );
    let next = db
        .request(&object([
            ("op", "search".into()),
            ("after", 17usize.into()),
            ("limit", 1usize.into()),
        ]))
        .unwrap();
    assert_eq!(text(&items(&next)[0], "id"), LEGACY_ID);
    assert_eq!(next.get("next"), Some(&91usize.into()));
    assert_eq!(
        track(&reopened, "detail", LEGACY_ID).unwrap().get("seq"),
        Some(&91usize.into())
    );
    assert_eq!(
        items(&search(&reopened, "new"))[0].get("seq"),
        Some(&new_seq.into())
    );
}

#[test]
fn invalid_return_does_not_consume_the_saved_identity_or_cursor() {
    let f = Fixture::new();
    f.put("a.flac", &flac(&["TITLE=Anchor"], false));
    f.put("b.flac", &flac(&["TITLE=Absent"], false));
    let db = f.index(false, 2);
    let old = search(&db, "absent");
    let before = &items(&old)[0];
    fs::remove_file(f.media.join("b.flac")).unwrap();
    assert_eq!(f.scan(false), Ok(1));
    // A partial transfer can be skipped or fail the scan. In either case
    // the next successful scan must still recover the original identity.
    f.put("b.flac", b"fLaC");
    assert!(matches!(f.scan(false), Ok(1) | Err("invalid" | "changed")));
    assert_eq!(track(&db, "detail", text(before, "id")), Err("missing"));
    f.put("b.flac", &flac(&["TITLE=Recovered"], false));
    let restored = f.index(false, 2);
    let found = search(&restored, "recovered");
    let after = &items(&found)[0];
    for key in ["id", "seq"] {
        assert_eq!(after.get(key), before.get(key));
    }
    assert_ne!(after.get("version"), before.get("version"));
}

#[test]
fn nonregular_substitution_cannot_silently_mark_a_record_absent() {
    let f = Fixture::new();
    f.put("anchor.flac", &flac(&["TITLE=Anchor"], false));
    f.put("d/item.flac", &flac(&["TITLE=Original"], false));
    let db = f.index(false, 2);
    let root = storage::Root::bind(&f.media, None).unwrap();
    let rel = Path::new("d/item.flac");
    assert!(storage::check_missing(&root, rel).is_err());
    assert!(storage::check_missing(&root, Path::new("../outside")).is_err());
    let item = f.media.join(rel);
    let saved = f.root.join("saved");
    let before = search(&db, "");
    let refused = || {
        assert!(storage::check_missing(&root, rel).is_err());
        assert!(f.scan(false).is_err());
        assert_eq!(search(&f.open(), ""), before);
    };
    fs::rename(&item, &saved).unwrap();
    assert!(storage::check_missing(&root, rel).is_ok());
    symlink(&saved, &item).unwrap();
    refused();
    fs::remove_file(&item).unwrap();
    symlink("dangling", &item).unwrap();
    refused();
    fs::remove_file(&item).unwrap();
    fs::create_dir(&item).unwrap();
    refused();
    fs::remove_dir(&item).unwrap();
    fs::remove_dir(f.media.join("d")).unwrap();
    symlink(&f.root, f.media.join("d")).unwrap();
    refused();
    fs::remove_file(f.media.join("d")).unwrap();
    assert!(storage::check_missing(&root, rel).is_ok());
    assert_eq!(f.scan(false), Ok(1));
    assert_eq!(items(&search(&db, "")).len(), 1);
}

#[test]
fn same_signature_migration_does_not_certify_supplied_digests_or_exhaust_cursors() {
    let f = Fixture::new();
    let name = "entry.flac";
    let bytes = flac(&["ARTIST=Collector", "TITLE=Root"], false);
    f.put(name, &bytes);
    let identity = storage::identity(&f.media.metadata().unwrap());
    let sig = storage::signature(&f.media.join(name).metadata().unwrap());
    let map = mapping(name, LEGACY_ID, 9_007_199_254_740_991, true).replace("0/0/0/0/0", &sig);
    let manifest = format!("{}\n{map}\n", header(&identity, 1, 1));
    storage::store(&f.state.join("migration.mpx"), manifest.as_bytes()).unwrap();
    let db = f.index(false, 1);
    let item = track(&db, "detail", LEGACY_ID).unwrap();
    assert_eq!(text(&item, "sha256"), sha256(&bytes));
    assert_eq!(text(&item, "album"), "source");
    let expected = sha256(br#"[".", "source", "Collector", "", ""]"#);
    assert_eq!(text(&item, "release"), &expected[..32]);
    let path = f.state.join("library.mpx");
    let before = fs::read(&path).unwrap();
    f.put("another.flac", &flac(&["TITLE=Second"], false));
    assert_eq!(f.scan(false), Err("range"));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(track(&f.open(), "detail", LEGACY_ID).unwrap(), item);
}

#[test]
fn migration_rejects_unknown_track_in_room() {
    let f = Fixture::new();
    f.put("one.flac", &flac(&["TITLE=First"], false));
    let identity = storage::identity(&f.media.metadata().unwrap());
    let manifest = format!(
        "{}\n{}\n",
        header(&identity, 1, 1),
        mapping("one.flac", &"b".repeat(32), 1, true)
    );
    storage::store(&f.state.join("migration.mpx"), manifest.as_bytes()).unwrap();
    assert_eq!(f.scan(false), Err("changed"));
    assert!(!f.state.join("library.mpx").exists());
    assert!(!f.state.join("room.json").exists());
}

#[test]
fn organized_rows_follow_the_version_not_only_the_path() {
    let f = Fixture::new();
    f.put("first.flac", &flac(&["TITLE=Before"], false));
    let db = f.index(true, 1);
    let before = search(&db, "before");
    let original = &items(&before)[0];
    let req = json::parse(r#"{"op":"organize","field":"genre","limit":40}"#).unwrap();
    let first = db.request(&req).unwrap();
    let version = |reply: &V| reply.get("versions").unwrap().as_array().unwrap()[0].clone();
    assert_eq!(Some(&version(&first)), original.get("version"));
    f.put("first.flac", &flac(&["TITLE=Replacement"], false));
    f.scan(true).unwrap();
    let next = db.request(&req).unwrap();
    assert_eq!(first.get("ids"), next.get("ids"));
    assert_ne!(version(&first), version(&next));
    assert_eq!(
        original.get("catalog_generation"),
        first.get("catalog_generation")
    );
    assert_ne!(
        next.get("catalog_generation"),
        first.get("catalog_generation")
    );
    assert_ne!(first.get("revision"), next.get("revision"));
}

#[test]
fn organizer_failure_does_not_prevent_preparing_or_reading_source_audio() {
    let f = Fixture::new();
    let bytes = flac(&["TITLE=Available"], false);
    f.put("original.flac", &bytes);
    let db = f.index(true, 1);
    let page = search(&db, "available");
    let id = text(&items(&page)[0], "id");
    storage::store(&f.state.join("organize.mpx"), b"damaged override").unwrap();
    let detail = db
        .request(&object([
            ("op", "detail".into()),
            ("track", id.into()),
            ("prepare", true.into()),
        ]))
        .unwrap();
    assert_eq!(detail.get("source_tags_only"), Some(&true.into()));
    assert_eq!(
        items(&search(&db, "available"))[0].get("source_tags_only"),
        Some(&true.into())
    );
    assert_eq!(
        artist_info(&db, "Unknown artist").get("source_tags_only"),
        Some(&true.into())
    );
    assert_eq!(text(&detail, "sha256"), sha256(&bytes));
    let res = db.request(&read(id, &sha256(&bytes), 0, 4)).unwrap();
    assert_eq!(unbase64(text(&res, "data")).unwrap(), b"fLaC");
    assert!(db
        .request(&json::parse(r#"{"op":"organize","field":"genre"}"#).unwrap())
        .is_err());
    assert_eq!(
        fs::read(f.state.join("organize.mpx")).unwrap(),
        b"damaged override"
    );
}

#[test]
fn generated_sleeves_are_bounded_optional_and_tied_to_the_active_catalog() {
    let f = Fixture::new();
    f.put("a.flac", &flac(&["TITLE=First", "ALBUM=Album"], true));
    f.put("b.flac", &flac(&["TITLE=Second", "ALBUM=Album"], true));
    let db = f.index(false, 2);
    let hash = sha256(PNG);
    let stale = sha256(JPEG);
    let path = f.state.join("sleeves-v1");
    let page = |prev: &str| {
        db.request(&object([
            ("op", "search".into()),
            ("shelf", prev.into()),
            ("limit", 1usize.into()),
        ]))
        .unwrap()
    };
    let fetch = |ids: Vec<V>| {
        db.request(&object([
            ("op", "previews".into()),
            ("hashes", V::Array(ids)),
        ]))
    };
    assert_eq!(page("").get("previews"), Some(&V::Bool(false)));
    storage::subdir(&path).unwrap();
    let write = |key: &str, tier: &str| {
        let bound = [
            b"MPX-sRGB-1\0".as_slice(),
            key.as_bytes(),
            tier.as_bytes(),
            JPEG,
        ]
        .concat();
        let bytes = [sha256(&bound).as_bytes(), JPEG].concat();
        storage::store(&path.join(format!("{key}.{tier}")), &bytes).unwrap();
    };
    for tier in ["tiny", "grid"] {
        write(&stale, tier);
    }
    // A valid checksum from the profile-blind producer is still obsolete.
    for tier in ["tiny", "grid"] {
        let old = [hash.as_bytes(), tier.as_bytes(), JPEG].concat();
        let bytes = [sha256(&old).as_bytes(), JPEG].concat();
        storage::store(&path.join(format!("{hash}.{tier}")), &bytes).unwrap();
    }
    for response in [
        page("").get("shelf").unwrap().clone(),
        fetch(vec![hash.clone().into()]).unwrap(),
    ] {
        assert!(response.get("pictures").unwrap().get(&hash).is_none());
    }
    for tier in ["tiny", "grid"] {
        write(&hash, tier);
    }
    let rows = page("");
    let shelf = rows.get("shelf").unwrap();
    assert_eq!(shelf.get("cards").unwrap().as_array().unwrap().len(), 1);
    let check = |data: &V| {
        assert_eq!(text(data, "conversion"), "sRGB-1");
        let pics = data.get("pictures").unwrap();
        assert_eq!(unbase64(text(pics, &hash)).unwrap(), JPEG);
        assert!(pics.get(&stale).is_none());
    };
    check(shelf);
    assert_eq!(
        page(text(&items(&rows)[0], "catalog_generation")).get("shelf"),
        Some(&V::Null)
    );
    let keys = vec![V::from(hash.clone()), V::from(stale.clone())];
    check(&fetch(keys.clone()).unwrap());
    assert_eq!(fetch(vec!["../".into()]), Err("invalid"));
    assert_eq!(fetch(vec![hash.clone().into(); 25]), Err("invalid"));
    for src in [
        path.join(format!("{stale}.grid")),
        path.join(format!("{hash}.tiny")),
    ] {
        let file = path.join(format!("{hash}.grid"));
        storage::store(&file, &fs::read(src).unwrap()).unwrap();
        assert!(fetch(keys.clone())
            .unwrap()
            .get("pictures")
            .unwrap()
            .get(&hash)
            .is_none());
    }
}

#[test]
fn unchanged_retry_must_sync_after_a_failed_post_rename_barrier() {
    use crate::catalog::{sync_catalog_dir, FAIL_CATALOG_SYNC};

    let f = Fixture::new();
    f.put("one.flac", &flac(&["TITLE=Retained"], false));
    let db = f.index(false, 1);
    let expected = search(&db, "");
    let path = f.state.join("library.mpx");
    let stage = f.state.join("stage");

    // Reproduce publish up to the successful rename. Leave the directory
    // unsynchronized, then fail the first retry at the same barrier.
    let parent = storage::state_fd(&f.state).unwrap();
    fs::copy(&path, &stage).unwrap();
    fs::File::open(&stage).unwrap().sync_all().unwrap();
    fs::rename(&stage, &path).unwrap();
    FAIL_CATALOG_SYNC.set(true);
    assert_eq!(sync_catalog_dir(&parent), Err(storage::IO));
    let published = storage::signature(&path.metadata().unwrap());

    FAIL_CATALOG_SYNC.set(true);
    assert_eq!(f.scan(false), Err(storage::IO));
    assert!(!FAIL_CATALOG_SYNC.get());
    assert_eq!(f.scan(false), Ok(1));
    assert_eq!(storage::signature(&path.metadata().unwrap()), published);
    assert_eq!(search(&db, ""), expected);
}

#[test]
fn unchanged_scan_keeps_the_live_snapshot_but_checks_every_frame() {
    let f = Fixture::new();
    f.put("first.flac", &flac(&["TITLE=Unchanged"], false));
    f.put("gone.flac", &flac(&[], false));
    let db = f.index(false, 2);
    fs::remove_file(f.media.join("gone.flac")).unwrap();
    assert_eq!(f.scan(false), Ok(1));
    let path = f.state.join("library.mpx");
    let stamp = || storage::signature(&path.metadata().unwrap());
    let before = (stamp(), search(&db, ""));
    for defer in [true, false] {
        assert_eq!(f.scan(defer), Ok(1));
        assert_eq!(stamp(), before.0);
        assert_eq!(search(&db, ""), before.1);
    }
    // Keep lengths, counts, JSON and source signatures intact.
    let mut bytes = fs::read(&path).unwrap();
    let title = bytes.windows(9).position(|b| b == b"Unchanged").unwrap();
    bytes[title] = b'X';
    storage::store(&path, &bytes).unwrap();
    assert_eq!(f.scan(false), Err("changed"));
    assert!(Engine::open(&f.state).is_err());
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn sidecar_only_changes_keep_embedded_art_tags_and_edition_order() {
    let f = Fixture::new();
    // Initially identical pixels make the two sources indistinguishable by hash.
    f.put("cover.png", PNG);
    for (name, edition, picture) in [("b", "Studio", true), ("c", "Deluxe", false)] {
        f.put(
            &format!("{name}.flac"),
            &flac(
                &["ALBUM=Set", &format!("EDITION={edition}"), "GENRE=Jazz"],
                picture,
            ),
        );
    }
    let db = f.index(false, 2);
    let old = search(&db, "jazz");
    let before = items(&old);
    assert_ne!(before[0].get("release"), before[1].get("release"));
    let details = |row: &V| track(&db, "detail", text(row, "id")).unwrap();
    let embedded = details(&before[0]);
    let mut side = details(&before[1]);
    // A new path sorts ahead of both stable cursors on disk.
    f.put("a.flac", &flac(&["TITLE=Later"], false));
    f.put("cover.jpg", JPEG);
    assert_eq!(f.scan(false), Ok(3));
    let next = search(&db, "");
    let rows = items(&next);
    assert_eq!(details(&rows[0]), embedded);
    let V::Object(fields) = &mut side else {
        panic!()
    };
    fields.insert("cover".into(), sha256(JPEG).into());
    assert_eq!(details(&rows[1]), side);
    assert_eq!(text(&rows[2], "title"), "Later");
    assert_ne!(
        text(&rows[0], "catalog_generation"),
        text(&before[0], "catalog_generation")
    );
    assert_eq!(items(&search(&db, "jazz deluxe")), [rows[1].clone()]);
    fs::remove_file(f.media.join("cover.jpg")).unwrap();
    assert_eq!(f.scan(false), Ok(3));
    let reverted = search(&db, "");
    assert_ne!(
        text(&items(&reverted)[0], "catalog_generation"),
        text(&rows[0], "catalog_generation")
    );
    assert_eq!(text(&items(&reverted)[1], "cover"), sha256(PNG));
    assert_eq!(details(&before[0]), embedded);
}

#[test]
fn unchanged_folder_art_is_checked_and_missing_private_copy_repaired() {
    let f = Fixture::new();
    f.put("set/one.flac", &flac(&["TITLE=Folder"], false));
    f.put("set/cover.png", PNG);
    let db = f.index(false, 1);
    let original = search(&db, "");
    let hash = sha256(PNG);
    let stored = f.state.join("art").join(&hash);
    let snapshot = f.state.join("library.mpx");
    let before = storage::signature(&snapshot.metadata().unwrap());
    storage::store(&stored, JPEG).unwrap();
    assert_eq!(f.scan(false), Err("changed"));
    fs::remove_file(&stored).unwrap();
    assert_eq!(f.scan(false), Ok(1));
    assert_eq!(fs::read(&stored).unwrap(), PNG);
    assert_eq!(storage::signature(&snapshot.metadata().unwrap()), before);
    assert_eq!(search(&db, ""), original);
    // A new inode of the same length must invalidate both gallery and hash.
    let mut revised = PNG.to_vec();
    *revised.last_mut().unwrap() ^= 1;
    f.put("set/replacement", &revised);
    fs::rename(
        f.media.join("set/replacement"),
        f.media.join("set/cover.png"),
    )
    .unwrap();
    assert_eq!(f.scan(false), Ok(1));
    let changed = search(&db, "");
    assert_eq!(text(&items(&changed)[0], "cover"), sha256(&revised));
    assert_ne!(
        items(&changed)[0].get("catalog_generation"),
        items(&original)[0].get("catalog_generation")
    );
    assert_eq!(
        db.request(&object([("op", "cover".into()), ("hash", hash.into())])),
        Err("missing")
    );
}

// Exercise the same preview/revision path used by the organizer. Filtering
// on a stable custom tag keeps the selection independent of the labels edited.
fn edit_copy(db: &Engine, field: &str, mode: &str, values: &[&str]) -> V {
    let mut request = object([
        ("op", "organize".into()),
        ("field", field.into()),
        (
            "filters",
            json::parse(r#"[{"field":"test_group","op":"is","value":"chosen"}]"#).unwrap(),
        ),
    ]);
    let preview = db.request(&request).unwrap();
    assert_eq!(preview.get("total"), Some(&1usize.into()));
    if let V::Object(ref mut fields) = request {
        fields.insert(
            "edit".into(),
            object([
                ("field", field.into()),
                ("mode", mode.into()),
                (
                    "values",
                    V::Array(values.iter().copied().map(V::from).collect()),
                ),
                ("revision", preview.get("revision").unwrap().clone()),
                ("total", 1usize.into()),
            ]),
        );
    }
    db.request(&request).unwrap()
}

fn credit_request(db: &Engine, role: &str) -> V {
    let page = search(db, "");
    let row = &items(&page)[0];
    object([
        ("op", "organize".into()),
        ("field", role.into()),
        (
            "review",
            object([
                ("id", row.get("id").unwrap().clone()),
                ("version", row.get("version").unwrap().clone()),
                ("release", row.get("release").unwrap().clone()),
                (
                    "catalog_generation",
                    row.get("catalog_generation").unwrap().clone(),
                ),
                ("role", role.into()),
                ("values", V::Array(vec!["Proposed".into()])),
            ]),
        ),
    ])
}

fn credit_edit(req: &V, preview: &V, undo: bool) -> V {
    let V::Object(mut out) = req.clone() else {
        unreachable!()
    };
    let mut edit = object([
        ("field", req.get("field").unwrap().clone()),
        ("mode", if undo { "reset" } else { "set" }.into()),
        ("revision", preview.get("revision").unwrap().clone()),
        ("total", 1usize.into()),
    ]);
    if !undo {
        if let V::Object(ref mut fields) = edit {
            fields.insert("values".into(), V::Array(vec!["Proposed".into()]));
        }
    }
    out.insert("edit".into(), edit);
    V::Object(out)
}

#[test]
fn credit_publication_rechecks_the_recording_after_sync_on_set_and_undo() {
    for undo in [false, true] {
        let f = Fixture::new();
        f.put(
            "first.flac",
            &flac(&["TITLE=Original", "TEST_GROUP=chosen"], false),
        );
        let db = f.index(true, 1);
        // Preserve a nonempty prior overlay on both failure paths.
        edit_copy(&db, "genre", "set", &["Prior"]);
        let req = credit_request(&db, "producer");
        let preview = db.request(&req).unwrap();
        let set = credit_edit(&req, &preview, false);
        let edit = if undo {
            credit_edit(&req, &db.request(&set).unwrap(), true)
        } else {
            set
        };
        let path = f.state.join("organize.mpx");
        let prior = fs::read(&path).unwrap();
        let entries = || {
            fs::read_dir(&f.state)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let original = entries();
        let changed = flac(&["TITLE=Replacement", "PRODUCER=New"], false);
        let swap = f.root.join("swap");
        fs::write(&swap, &changed).unwrap();
        let status = db.request_before_publish(&edit, || {
            assert_eq!(fs::read(&path).unwrap(), prior);
            fs::rename(&swap, f.media.join("first.flac")).unwrap();
        });
        assert!(!swap.exists());
        assert_eq!(status, Err(storage::CHANGED));
        assert_eq!(fs::read(&path).unwrap(), prior);
        assert_eq!(entries(), original);
        assert_eq!(db.request(&edit), Err(storage::CHANGED));
        let reopened = f.index(true, 1);
        let fresh = credit_request(&reopened, "producer");
        assert_ne!(fresh, req);
        assert_eq!(reopened.request(&edit), Err(storage::CHANGED));
        assert_eq!(
            reopened.request(&fresh).unwrap().get("credit"),
            Some(&"occupied".into())
        );
        if !undo {
            let detail = track(
                &reopened,
                "detail",
                fresh
                    .get("review")
                    .unwrap()
                    .get("id")
                    .unwrap()
                    .as_str()
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(
                detail.get("tags").unwrap().get("producer"),
                Some(&V::Array(vec!["New".into()]))
            );
        }
        assert_eq!(fs::read(&path).unwrap(), prior);
    }
}

#[test]
fn credit_review_respects_raw_keys_and_labeled_source_and_overlay_roles() {
    for (tag, overlay, role, occupied) in [
        ("PRO:DUCER=Source", None, "producer", true),
        ("CREDITS=Producer — Other", None, "producer", true),
        ("CREDITS=Composer: Other", None, "composer", true),
        ("LYRI.CISTS=Other", None, "lyricist", true),
        ("CREDITS=Songwriter — Other", None, "songwriter", true),
        ("CREDITS=Producer — Other", None, "composer", false),
        ("TITLE=Test", Some("Composer: Other"), "composer", true),
        ("TITLE=Test", Some("Producer — Other"), "producer", true),
        ("TITLE=Test", Some("Producer — Other"), "lyricist", false),
    ] {
        let f = Fixture::new();
        f.put("one.flac", &flac(&["TEST_GROUP=chosen", tag], false));
        let db = f.index(true, 1);
        if let Some(value) = overlay {
            edit_copy(&db, "credits", "set", &[value]);
        }
        let query = credit_request(&db, role);
        let preview = db.request(&query).unwrap();
        let flag = if occupied { "occupied" } else { "empty" };
        assert_eq!(
            preview.get("credit").and_then(V::as_str),
            Some(flag),
            "{tag}"
        );
        let path = f.state.join("organize.mpx");
        let old = fs::read(&path).ok();
        let result = db.request(&credit_edit(&query, &preview, false));
        if occupied {
            assert_eq!(result, Err(storage::CHANGED));
            assert_eq!(fs::read(&path).ok(), old);
        } else {
            assert_eq!(result.unwrap().get("credit"), Some(&"present".into()));
        }
    }
}

fn artist_info(db: &Engine, name: &str) -> V {
    db.request(&object([("op", "artist".into()), ("name", name.into())]))
        .unwrap()
}

#[test]
fn explicit_credits_follow_edits_and_count_each_copy_once_per_role() {
    let f = Fixture::new();
    let chosen = flac(
        &[
            "TEST_GROUP=chosen",
            "ARTIST=Group",
            "SONGWRITER=One",
            "SONGWRITER=Two",
            "PRODUCER=One",
            "COMPOSER=Music",
            "LYRICIST=Words",
            "VOCALIST=Voice",
            "WRITER=Other",
        ],
        false,
    );
    f.put("one.flac", &chosen);
    f.put(
        "two.flac",
        &flac(
            &[
                "ARTIST=Group",
                "SONG_WRITER= Two ",
                "Song-Writers=Two",
                "PRODUCERS=Team & Co",
                "PRODUCER=Team & Co",
                "VOCALS=Voice",
            ],
            false,
        ),
    );
    f.put(
        "three.flac",
        &flac(
            &[
                "ARTIST=Solo",
                "SONGWRITER= ",
                "PRODUCERS= ",
                "WRITER=Other",
                "LYRICIST=Words",
                "COMPOSER=Music",
                "VOCALIST=Voice",
                "CREDITS=Other",
            ],
            false,
        ),
    );
    let db = f.index(true, 3);
    let check = |written: usize, produced: usize| {
        let counts = crate::extra::coverage(&f.state).unwrap();
        assert_eq!(counts.get("tracks_with_songwriter"), Some(&written.into()));
        assert_eq!(counts.get("tracks_with_producer"), Some(&produced.into()));
    };
    check(2, 2);
    let expected = json::parse(
        r#"["Composer — Music","Lyricist — Words","Producer — One","Producer — Team & Co",
            "Songwriter — One","Songwriter — Two","Vocalist — Voice","Writer — Other"]"#,
    )
    .unwrap();
    assert_eq!(artist_info(&db, "Group").get("credits"), Some(&expected));
    edit_copy(&db, "songwriter", "remove", &["One", "Two"]);
    check(1, 2);
    edit_copy(&db, "producer", "remove", &["One"]);
    check(1, 1);
    edit_copy(&db, "songwriter", "set", &["Revised"]);
    check(2, 1);
    let artist = artist_info(&f.open(), "Group");
    let credits = artist.get("credits").unwrap().as_array().unwrap();
    assert!(credits.contains(&"Songwriter — Revised".into()));
    assert!(!credits.contains(&"Songwriter — One".into()));
    assert!(!credits.contains(&"Producer — One".into()));
    edit_copy(&db, "producer", "reset", &[]);
    check(2, 2);
    assert_eq!(fs::read(f.media.join("one.flac")).unwrap(), chosen);
}

#[test]
fn projected_edits_follow_copy_ids_across_search_shelf_detail_artists_and_reload() {
    let f = Fixture::new();
    let bytes = flac(
        &[
            "TEST_GROUP=chosen",
            "TITLE=Source",
            "ARTIST=Former",
            "ALBUM=Initial",
            "EDITION=Early",
            "DATE=2001-01-03",
            "GENRE=Oldgenre",
            "COMPOSER=Oldcredit",
            "ARTISTBIO=Local biography",
            "TRACKNUMBER=2",
        ],
        true,
    );
    f.put("set/one.flac", &bytes);
    f.put(
        "set/two.flac",
        &flac(&["TITLE=Second", "ARTIST=Other", "ALBUM=Another"], false),
    );
    let db = f.index(false, 2);
    let reader = f.open();
    let first = search(&reader, "source");
    let original = &items(&first)[0];
    let id = text(original, "id");
    let generation = text(original, "catalog_generation");
    let shelf = |hint: &str| {
        reader
            .request(&object([("op", "search".into()), ("shelf", hint.into())]))
            .unwrap()
    };
    assert_eq!(shelf(generation).get("shelf"), Some(&V::Null));
    for (field, value) in [
        ("title", "Café New"),
        ("artist", "Soloist"),
        ("album", "Collection"),
        ("edition", "Reissue"),
        ("year", "2024"),
        ("genre", "Modern"),
        ("composer", "Newcredit"),
        ("label", "Local label"),
        ("artistbio", "Updated biography"),
    ] {
        let reply = edit_copy(&db, field, "set", &[value]);
        assert_eq!(reply.get("changed_count"), Some(&1usize.into()));
        assert_eq!(text(&reply, "catalog_generation"), generation);
    }
    let updated = search(&reader, "caf sol coll rei 2024 mod newc");
    let row = &items(&updated)[0];
    for field in [
        "id",
        "seq",
        "version",
        "sha256",
        "release",
        "disc_no",
        "track_no",
        "audio",
        "size",
        "cover",
        "catalog_generation",
    ] {
        assert_eq!(row.get(field), original.get(field), "{field}");
    }
    for word in [
        "source",
        "former",
        "initial",
        "early",
        "2001",
        "oldgenre",
        "oldcredit",
    ] {
        assert!(items(&search(&reader, word)).is_empty(), "{word}");
    }
    assert_eq!(text(row, "artist"), "Soloist");
    assert_eq!(text(row, "album_artist"), "Soloist");
    assert!(row.get("tags").is_none());
    let detail = track(&reader, "detail", id).unwrap();
    assert_eq!(text(&detail, "title"), "Café New");
    assert_eq!(
        detail.get("tags").unwrap().get("artist"),
        Some(&json::parse(r#"["Soloist"]"#).unwrap())
    );
    assert_eq!(
        detail
            .get("edited_fields")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        9
    );
    assert_eq!(
        artist_info(&reader, "Former").get("tracks"),
        Some(&0usize.into())
    );
    let artist = artist_info(&reader, "soloist");
    assert_eq!(text(&artist, "bio"), "Updated biography");
    for (key, value) in [
        ("genres", "Modern"),
        ("years", "2024"),
        ("labels", "Local label"),
        ("credits", "Composer — Newcredit"),
    ] {
        assert_eq!(
            artist.get(key),
            Some(&V::Array(vec![value.into()])),
            "{key}"
        );
    }
    let cards = shelf(generation);
    let display = text(&cards, "display_generation");
    assert_ne!(display, generation);
    let card = &cards
        .get("shelf")
        .unwrap()
        .get("cards")
        .unwrap()
        .as_array()
        .unwrap()[0];
    for name in [
        "album",
        "album_artist",
        "year",
        "edition",
        "release",
        "cover",
    ] {
        assert_eq!(row.get(name), card.get(name));
    }
    assert_eq!(shelf(display).get("shelf"), Some(&V::Null));
    assert_eq!(search(&f.open(), "caf sol coll rei 2024 mod newc"), updated);
    assert_eq!(fs::read(f.media.join("set/one.flac")).unwrap(), bytes);
    assert_eq!(
        items(&search(&reader, "other"))[0].get("title"),
        Some(&"Second".into())
    );
    f.put("new.flac", &flac(&["TITLE=Brand new"], false));
    f.scan(false).unwrap();
    assert_eq!(text(&items(&search(&reader, "caf sol"))[0], "id"), id);
    edit_copy(&db, "title", "reset", &[]);
    assert_eq!(text(&items(&search(&reader, "source"))[0], "id"), id);
    assert!(items(&search(&reader, "cafe")).is_empty());
}

#[test]
fn projection_distinguishes_inherited_and_explicit_credits_and_empty_overrides() {
    let f = Fixture::new();
    f.put(
        "a.flac",
        &flac(
            &[
                "TITLE=Shared",
                "ARTIST=Shared",
                "ALBUMARTIST=Ensemble",
                "GENRE=Blue",
                "TEST_GROUP=chosen",
                "DATE=1990",
            ],
            false,
        ),
    );
    let db = f.index(true, 1);
    edit_copy(&db, "artist", "set", &["First", "Second"]);
    edit_copy(&db, "genre", "remove", &["Blue"]);
    edit_copy(&db, "date", "set", &["2025-01-01"]);
    assert!(items(&search(&db, "shared ensemble second 01")).is_empty());
    let result = search(&db, "shared ensemble second 2025");
    let row = &items(&result)[0];
    assert_eq!(text(row, "year"), "2025");
    assert_eq!(text(row, "artist"), "First");
    assert_eq!(
        row.get("artist_names"),
        Some(&V::Array(vec!["Second".into()]))
    );
    assert_eq!(text(row, "album_artist"), "Ensemble");
    assert!(items(&search(&db, "Blue")).is_empty());
    assert_eq!(
        artist_info(&db, "Shared").get("tracks"),
        Some(&0usize.into())
    );
    for name in ["First", "Second", "Ensemble"] {
        assert_eq!(artist_info(&db, name).get("tracks"), Some(&1usize.into()));
    }
    edit_copy(&db, "album artist", "set", &["Unit"]);
    assert!(items(&search(&db, "ensemble")).is_empty());
    let detail = prepare(&db, text(row, "id"), true.into()).unwrap();
    assert_eq!(text(&detail, "album_artist"), "Unit");
    assert_eq!(text(&detail, "sha256").len(), 64);
    assert!(detail.get("tags").unwrap().get("genre").is_none());
    assert!(detail.get("tags").unwrap().get("albumartist").is_none());
    edit_copy(&db, "artist", "remove", &["First", "Second"]);
    assert_eq!(text(&items(&search(&db, "unit"))[0], "artist"), "");
    assert_eq!(
        artist_info(&db, "First").get("tracks"),
        Some(&0usize.into())
    );
}

#[test]
fn contextual_text_is_scoped_to_the_release_and_uses_current_notes() {
    let f = Fixture::new();
    f.put(
        "set/a.flac",
        &flac(&["TITLE=Selected", "ARTIST=Unit", "ALBUM=Batch"], false),
    );
    f.put(
        "set/b.flac",
        &flac(
            &[
                "TITLE=Sibling",
                "ARTIST=Unit",
                "ALBUM=Batch",
                "LINER_NOTES=Release marker",
                "COMMENT=Private to sibling",
                "TEST_GROUP=chosen",
                "ARTIST_NOTES=Local marker",
                "ARTIST_ALIAS=Alias",
                "ARTIST_COUNTRY=Region",
                "COUNTRY=Pressing country",
            ],
            false,
        ),
    );
    f.put(
        "else/b.flac",
        &flac(
            &[
                "TITLE=Elsewhere",
                "ARTIST=Unit",
                "ALBUM=Batch",
                "ALBUM_DESCRIPTION=Different edition",
            ],
            false,
        ),
    );
    let db = f.index(false, 3);
    let rows = search(&db, "selected");
    let id = text(&items(&rows)[0], "id");
    let detail = || {
        db.request(&object([
            ("op", "detail".into()),
            ("track", id.into()),
            ("context", true.into()),
        ]))
        .unwrap()
    };
    assert!(track(&db, "detail", id)
        .unwrap()
        .get("release_notes")
        .is_none());
    assert_eq!(
        detail().get("release_notes"),
        Some(&V::Array(vec!["Release marker".into()]))
    );
    assert!(detail().get("tags").unwrap().get("comment").is_none());
    edit_copy(&db, "liner notes", "set", &["Revised marker"]);
    edit_copy(&db, "artist notes", "set", &["Updated marker"]);
    assert_eq!(
        detail().get("release_notes"),
        Some(&V::Array(vec!["Revised marker".into()]))
    );
    let info = artist_info(&db, "Unit");
    for (field, value) in [
        ("artist_notes", "Updated marker"),
        ("aliases", "Alias"),
        ("origins", "Region"),
    ] {
        assert_eq!(
            info.get(field),
            Some(&V::Array(vec![value.into()])),
            "{field}"
        );
    }
    assert!(info.get("bio").unwrap().as_str().unwrap().is_empty());
}

#[test]
fn lyrics_and_coverage_agree_on_sibling_fallback() {
    let f = Fixture::new();
    f.put("item.flac", &flac(&["TITLE=One"], false));
    let db = f.index(true, 1);
    let page = search(&db, "one");
    let id = text(&items(&page)[0], "id");
    let upper = "[00:02]Cue";
    f.put("item.LRC", upper.as_bytes());
    let distinct = !f.media.join("item.lrc").exists();
    for lower in [
        b" \r\t".as_slice(),
        b"\xff",
        b"\xff\xfe\x41",
        b"\xfe\xff\xd8\x00",
        b"a\0b",
    ] {
        f.put("item.lrc", lower);
        let (source, body) = if distinct {
            ("sidecar", upper)
        } else {
            ("none", "")
        };
        assert_eq!(
            track(&db, "lyrics", id),
            Ok(object([("source", source.into()), ("text", body.into())]))
        );
        let counts = crate::extra::coverage(&f.state).unwrap();
        assert_eq!(
            counts.get("lyrics_sidecar_timed"),
            Some(&(distinct as usize).into())
        );
        assert_eq!(
            counts.get("lyrics_none"),
            Some(&(!distinct as usize).into())
        );
    }
    f.put("item.lrc", &vec![b'x'; 256 * 1024]);
    assert_eq!(
        text(&track(&db, "lyrics", id).unwrap(), "text").len(),
        256 * 1024
    );
    f.put("item.lrc", &vec![b'x'; 256 * 1024 + 1]);
    assert_eq!(track(&db, "lyrics", id), Err("invalid"));
    assert_eq!(crate::extra::coverage(&f.state), Err("invalid"));
    if distinct {
        assert_eq!(
            fs::read(f.media.join("item.LRC")).unwrap(),
            upper.as_bytes()
        );
    }
}

#[test]
fn timed_text_prefers_embedded_cues_then_safe_sidecar_and_rejects_reused_id() {
    let f = Fixture::new();
    let timed = "[offset:+100]\n[00:01.20]<00:01.20>A <00:01.60>B";
    f.put(
        "both.flac",
        &flac(
            &[
                "TITLE=Both",
                "LYRICS=plain marker",
                &format!("SYNCEDLYRICS={timed}"),
            ],
            false,
        ),
    );
    f.put(
        "other.flac",
        &flac(&["TITLE=Other", "LYRICS=plain marker"], false),
    );
    f.put("both.lrc", b"[00:02]side marker");
    f.put("other.lrc", b"[00:02]side marker");
    let db = f.index(true, 2);
    let request = |row: &V| {
        object([
            ("op", "lyrics".into()),
            ("track", row.get("id").unwrap().clone()),
            ("version", row.get("version").unwrap().clone()),
            ("prefer_timed", true.into()),
        ])
    };
    let both = search(&db, "both");
    let row = &items(&both)[0];
    assert_eq!(
        text(&track(&db, "lyrics", text(row, "id")).unwrap(), "text"),
        "plain marker"
    );
    let reply = db.request(&request(row)).unwrap();
    assert_eq!(text(&reply, "text"), timed);
    assert_eq!(text(&reply, "source"), "embedded");
    let other = search(&db, "other");
    let req = request(&items(&other)[0]);
    let reply = db.request(&req).unwrap();
    assert_eq!(text(&reply, "text"), "[00:02]side marker");
    assert_eq!(text(&reply, "source"), "sidecar");
    f.put("other.lrc", b"[00:99]invalid");
    assert_eq!(text(&db.request(&req).unwrap(), "text"), "plain marker");
    fs::remove_file(f.media.join("other.lrc")).unwrap();
    symlink("both.lrc", f.media.join("other.lrc")).unwrap();
    assert_eq!(text(&db.request(&req).unwrap(), "text"), "plain marker");
    f.put(
        "other.flac",
        &flac(&["TITLE=Replacement", "LYRICS=[00:00]different"], false),
    );
    f.scan(true).unwrap();
    assert_eq!(db.request(&req), Err("changed"));
}

#[test]
fn display_revision_tracks_edits_but_cursors_and_absent_copies_keep_their_identity() {
    let f = Fixture::new();
    let bytes = flac(
        &[
            "TEST_GROUP=chosen",
            "TITLE=Earlier",
            "ALBUMARTIST=Previous",
            "CATALOGNUMBER=Oldref",
        ],
        false,
    );
    f.put("a.flac", &flac(&["TITLE=Common first"], false));
    f.put("b.flac", &bytes);
    let db = f.index(false, 2);
    let before = search(&db, "");
    let original = &items(&before)[1];
    let id = text(original, "id");
    edit_copy(&db, "title", "set", &["Common last"]);
    let changed = search(&db, "common");
    let first = text(&changed, "display_generation");
    edit_copy(&db, "album_artist", "set", &["Renamed"]);
    edit_copy(&db, "catalog number", "set", &["Newref"]);
    let request = |after: V| {
        db.request(&object([
            ("op", "search".into()),
            ("query", "common".into()),
            ("after", after),
            ("limit", 1usize.into()),
        ]))
        .unwrap()
    };
    let page = request(0usize.into());
    let next = request(page.get("next").unwrap().clone());
    assert_ne!(text(&page, "display_generation"), first);
    assert_eq!(
        next.get("display_generation"),
        page.get("display_generation")
    );
    let row = &items(&next)[0];
    assert_eq!(text(row, "id"), id);
    assert_eq!(text(row, "artist"), "Renamed");
    assert_eq!(text(row, "edition"), "Newref");
    assert_eq!(row.get("release"), original.get("release"));
    for word in ["previous", "oldref", "earlier"] {
        assert_eq!(
            search(&db, word),
            object([("items", V::Array(Vec::new())), ("next", V::Null)])
        );
    }
    fs::remove_file(f.media.join("b.flac")).unwrap();
    f.put("c.flac", &flac(&["TITLE=Unrelated"], false));
    f.scan(false).unwrap();
    assert!(items(&search(&db, "renamed")).is_empty());
    assert_eq!(items(&search(&db, "unrelated")).len(), 1);
    f.put("b.flac", &bytes);
    f.scan(false).unwrap();
    assert_eq!(
        text(&items(&search(&db, "renamed last newref"))[0], "id"),
        id
    );
    for name in ["title", "album_artist", "catalog number"] {
        edit_copy(&db, name, "reset", &[]);
    }
    let restored = search(&db, "earlier previous oldref");
    assert_eq!(text(&items(&restored)[0], "id"), id);
    assert!(restored.get("display_generation").is_none());
}

#[test]
fn replace_matching_source_overrides_a_changed_inherited_caption() {
    let f = Fixture::new();
    f.put(
        "item.flac",
        &flac(
            &[
                "TEST_GROUP=chosen",
                "ARTIST=Original",
                "DATE=1998",
                "CATALOGNUMBER=Early",
            ],
            false,
        ),
    );
    let db = f.index(false, 1);
    let before = search(&db, "");
    let original = &items(&before)[0];
    let id = text(original, "id");
    let detail = || track(&db, "detail", id).unwrap();
    for (from, to, source, update, inherited) in [
        ("artist", "album_artist", "Original", "New", "New"),
        ("date", "year", "1998", "2025-04-01", "2025"),
        ("catalog_number", "edition", "Early", "Reissue", "Reissue"),
    ] {
        edit_copy(&db, from, "set", &[update]);
        assert_eq!(text(&detail(), to), inherited);
        let preview = db
            .request(&object([("op", "organize".into()), ("field", to.into())]))
            .unwrap();
        let values = preview.get("values").unwrap().as_array().unwrap();
        assert_eq!(values.len(), 1);
        assert_eq!(text(&values[0], "value"), inherited);
        let changed = edit_copy(&db, to, "set", &[source]);
        assert_eq!(changed.get("changed_count"), Some(&1usize.into()), "{to}");
        assert_eq!(text(&detail(), to), source);
        assert_eq!(text(&items(&search(&f.open(), source))[0], to), source);
        let unchanged = edit_copy(&db, to, "set", &[source]);
        assert_eq!(unchanged.get("changed_count"), Some(&0usize.into()));
        edit_copy(&db, to, "reset", &[]);
        assert_eq!(text(&detail(), to), inherited);
        assert_eq!(
            edit_copy(&db, to, "set", &[inherited]).get("changed_count"),
            Some(&0usize.into())
        );
    }
    assert_eq!(detail().get("release"), original.get("release"));
}

#[test]
fn timestamp_only_tags_do_not_mask_timed_sidecars() {
    let f = Fixture::new();
    f.put("entry.flac", &flac(&["LYRICS=[00:01][00:02]"], false));
    f.put("entry.lrc", b"[00:03][00:04]marker");
    let db = f.index(false, 1);
    let rows = search(&db, "");
    let req = object([
        ("op", "lyrics".into()),
        ("track", items(&rows)[0].get("id").unwrap().clone()),
        ("prefer_timed", true.into()),
    ]);
    let result = db.request(&req).unwrap();
    assert_eq!(text(&result, "source"), "sidecar");
    assert_eq!(text(&result, "text"), "[00:03][00:04]marker");
}

#[test]
fn coverage_rejects_duplicate_paths_and_malformed_tags_despite_valid_checksums() {
    let f = Fixture::new();
    for name in ["one.flac", "two.flac"] {
        f.put(name, &flac(&["TITLE=Original", "LYRICS=Plain"], false));
    }
    let db = f.index(false, 2);
    let view = object([("op", "organize".into()), ("field", "title".into())]);
    let preview = db.request(&view).unwrap();
    let edit = object([
        ("field", "title".into()),
        ("mode", "set".into()),
        ("values", V::Array(vec!["Replacement".into()])),
        ("revision", preview.get("revision").unwrap().clone()),
        ("total", 2usize.into()),
    ]);
    db.request(&object([
        ("op", "organize".into()),
        ("field", "title".into()),
        ("edit", edit),
    ]))
    .unwrap();
    assert!(crate::extra::coverage(&f.state).is_ok());
    let path = f.state.join("library.mpx");
    let bytes = fs::read(&path).unwrap();
    let len = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let first = 8 + 68 + len(8) + 8;
    let second = first + 68 + len(first);
    let parse =
        |at| json::parse(std::str::from_utf8(&bytes[at + 68..at + 68 + len(at)]).unwrap()).unwrap();
    for fault in [
        "path",
        "tags",
        "sha256",
        "version",
        "wrong_version",
        "bad_digest",
    ] {
        let V::Object(mut row) = parse(second) else {
            unreachable!()
        };
        if fault == "path" {
            row.insert("path".into(), parse(first).get("path").unwrap().clone());
        } else if fault == "tags" {
            let V::Object(tags) = row.get_mut("tags").unwrap() else {
                unreachable!()
            };
            tags.insert("title".into(), V::Bool(true));
        } else {
            let V::Object(data) = row.get_mut("data").unwrap() else {
                unreachable!()
            };
            match fault {
                "wrong_version" => data.insert("version".into(), "0".repeat(64).into()),
                "bad_digest" => data.insert("sha256".into(), "short".into()),
                field => data.remove(field),
            }
            .unwrap();
        }
        let body = V::Object(row).stringify();
        let mut snapshot = bytes[..second].to_vec();
        snapshot.extend_from_slice(&(body.len() as u32).to_le_bytes());
        snapshot.extend_from_slice(sha256(body.as_bytes()).as_bytes());
        snapshot.extend_from_slice(body.as_bytes());
        snapshot.extend_from_slice(&bytes[second + 68 + len(second)..]);
        storage::store(&path, &snapshot).unwrap();
        assert_eq!(Engine::open(&f.state).unwrap().count(), 2);
        assert!(crate::extra::coverage(&f.state).is_err());
    }
}

#[test]
fn collection_label_survives_rescan_without_exposing_the_bootstrap_record() {
    let f = Fixture::new();
    let g = Fixture::new();
    for fixture in [&f, &g] {
        fixture.put("track.flac", &flac(&["TITLE=One"], false));
    }
    let first = f.index(false, 1);
    let second = g.index(false, 1);
    let request = object([("op", "search".into()), ("collection", true.into())]);
    let page = first.request(&request).unwrap();
    let label = text(&page, "collection");
    assert_eq!(label.len(), 64);
    assert!(label.bytes().all(|b| b.is_ascii_hexdigit()));
    let marker = f.state.join(".mpx-rust-initialized");
    let original = fs::read_to_string(&marker).unwrap();
    let nonce = original.lines().nth(1).unwrap();
    assert!(!page.stringify().contains(nonce));
    assert_ne!(
        text(&second.request(&request).unwrap(), "collection"),
        label
    );
    assert!(search(&first, "").get("collection").is_none());
    let id = text(&items(&page)[0], "id");
    assert!(track(&first, "detail", id)
        .unwrap()
        .get("collection")
        .is_none());
    let detail = object([
        ("op", "detail".into()),
        ("track", id.into()),
        ("collection", true.into()),
    ]);
    assert_eq!(text(&first.request(&detail).unwrap(), "collection"), label);
    f.put("second.flac", &flac(&["TITLE=Two"], false));
    f.scan(false).unwrap();
    let updated = first.request(&request).unwrap();
    assert_eq!(items(&updated).len(), 2);
    assert_ne!(
        items(&page)[0].get("catalog_generation"),
        items(&updated)[0].get("catalog_generation")
    );
    assert_eq!(text(&updated, "collection"), label);
    assert_eq!(
        text(&f.open().request(&request).unwrap(), "collection"),
        label
    );
    let pin = sha256(&fs::read(f.state.join("library.mpx")).unwrap());
    let published = Engine::open_published(&f.state, &pin).unwrap();
    assert!(published
        .request(&request)
        .unwrap()
        .get("collection")
        .is_none());
    let clone = Fixture::new();
    for name in [".mpx-rust-initialized", "library.mpx"] {
        fs::copy(f.state.join(name), clone.state.join(name)).unwrap();
    }
    let restored = clone.open().request(&request).unwrap();
    assert_ne!(text(&restored, "collection"), label);
    assert_eq!(items(&restored).len(), items(&updated).len());
    let pending = f.state.join(".mpx-bootstrap");
    fs::write(&pending, b"unconfirmed").unwrap();
    assert!(first.request(&request).unwrap().get("collection").is_none());
    fs::remove_file(&pending).unwrap();
    assert_eq!(text(&first.request(&request).unwrap(), "collection"), label);
    for invalid in [
        "".to_owned(),
        format!("{original}extra"),
        format!("MPXBOOT1\n{nonce}\n{}\n-\n-\n", "0".repeat(64)),
    ] {
        fs::write(&marker, invalid).unwrap();
        assert!(first.request(&request).unwrap().get("collection").is_none());
        let unbound = f.open().request(&request).unwrap();
        assert_eq!(items(&unbound).len(), 2);
        assert!(unbound.get("collection").is_none());
    }
    fs::remove_file(marker).unwrap();
    assert!(f
        .open()
        .request(&request)
        .unwrap()
        .get("collection")
        .is_none());
}

// A scan and a server that keeps serving, as separate owners of the files.
#[cfg(unix)]
mod ready_before_publication {
    use super::*;
    use std::time::{Duration, Instant};
    const NEXT: &str = ".mpx-next";

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn held(f: &Fixture) -> bool {
        // A scan would have to wait while a reader holds its shared lock.
        storage::lock(&f.state.join("verified")).is_err()
    }
    fn serving(f: &Fixture, count: usize) -> Engine {
        let db = f.index(false, count);
        db.stay_ready();
        until("reader lock", || held(f));
        db
    }
    fn titles(db: &Engine) -> Vec<String> {
        items(&search(db, ""))
            .iter()
            .map(|i| text(i, "title").to_owned())
            .collect()
    }

    #[test]
    fn playback_never_waits_for_a_changed_catalog() {
        let f = Fixture::new();
        let data = flac(&["TITLE=Kept"], false);
        f.put("kept.flac", &data);
        f.put("removed.flac", &flac(&["TITLE=Removed"], false));
        let db = serving(&f, 2);
        let page = search(&db, "");
        let id = |title: &str| {
            let all = items(&page).iter();
            let found = all.filter(|i| text(i, "title") == title).next().unwrap();
            text(found, "id").to_owned()
        };
        let state = object([("op", "state".into())]);
        for round in 0..3 {
            if round == 0 {
                fs::remove_file(f.media.join("removed.flac")).unwrap();
            }
            f.put(&format!("a-new-{round}.flac"), &flac(&["TITLE=New"], false));
            assert_eq!(f.scan(false), Ok(2 + round));
            assert!(!f.state.join(NEXT).exists());
            // Nobody can load a catalog now. Requests must not need to.
            db.during_reload(|| {
                let req = read(&id("Kept"), &sha256(&data), 0, 7);
                assert_eq!(db.audio(&req).unwrap().bytes, &data[..7]);
                assert!(!db.ahead().0);
                assert!(db.request(&state).is_ok());
                assert_eq!(titles(&db).len(), 2 + round);
                let gone = read(&id("Removed"), &sha256(&data), 0, 7);
                assert_eq!(db.audio(&gone).err(), Some("missing"));
            });
            until("old index freed", || db.ahead() == (false, 0));
            until("reader lock", || held(&f));
        }
    }

    #[test]
    fn two_servers_are_both_ready() {
        let f = Fixture::new();
        f.put("one.flac", &flac(&["TITLE=One"], false));
        let (a, b) = (serving(&f, 1), serving(&f, 1));
        std::thread::sleep(Duration::from_millis(600));
        f.put("two.flac", &flac(&["TITLE=Two"], false));
        assert_eq!(f.scan(false), Ok(2));
        for db in [&a, &b] {
            db.during_reload(|| assert_eq!(titles(db).len(), 2));
        }
    }

    #[test]
    fn a_reader_that_does_not_answer_only_delays_a_scan() {
        let f = Fixture::new();
        f.put("one.flac", &flac(&["TITLE=One"], false));
        let db = f.index(false, 1);
        let stuck = storage::reading(&f.state).unwrap();
        f.put("two.flac", &flac(&["TITLE=Two"], false));
        let start = Instant::now();
        assert_eq!(f.scan(false), Ok(2));
        assert!((storage::READERS..storage::READERS * 5).contains(&start.elapsed()));
        assert!(!f.state.join(NEXT).exists());
        assert_eq!(titles(&db).len(), 2);
        drop(stuck);
        // Without a reader nothing waits, and an old candidate is removed.
        fs::write(f.state.join(NEXT), b"interrupted").unwrap();
        f.put("three.flac", &flac(&["TITLE=Three"], false));
        let start = Instant::now();
        assert_eq!(f.scan(false), Ok(3));
        assert!(start.elapsed() < storage::READERS);
        assert!(!f.state.join(NEXT).exists());
    }

    #[test]
    fn a_stopped_server_does_not_delay_a_scan() {
        let f = Fixture::new();
        f.put("one.flac", &flac(&["TITLE=One"], false));
        drop(serving(&f, 1));
        until("released lock", || !held(&f));
    }

    #[test]
    fn only_the_checked_file_is_taken_without_a_new_load() {
        let f = Fixture::new();
        f.put("one.flac", &flac(&["TITLE=One"], false));
        let db = serving(&f, 1);
        let path = f.state.join("library.mpx");
        let first = fs::read(&path).unwrap();
        f.put("two.flac", &flac(&["TITLE=Two"], false));
        assert_eq!(f.scan(false), Ok(2));
        assert_eq!(titles(&db).len(), 2);
        let second = fs::read(&path).unwrap();
        let next = f.state.join(NEXT);
        let wait = |loaded| until("candidate", || db.ahead().0 == loaded && !held(&f));
        let quiet = || until("reader lock", || held(&f));

        // Changed in place after it was loaded. The server may look at it again
        // before it is published, so the change must not be a valid catalog.
        quiet();
        storage::store(&next, &second).unwrap();
        wait(true);
        fs::OpenOptions::new()
            .write(true)
            .open(&next)
            .unwrap()
            .write_all(b"corrupted")
            .unwrap();
        fs::rename(&next, &path).unwrap();
        db.during_reload(|| {
            // Taking it would answer "missing" for this unknown recording.
            let unknown = read(&"0".repeat(32), &"0".repeat(64), 0, 7);
            assert_eq!(db.audio(&unknown).err(), Some("changed"));
        });
        storage::store(&path, &second).unwrap();
        assert_eq!(titles(&db).len(), 2);

        // Another file than the one that was loaded.
        quiet();
        storage::store(&next, &second).unwrap();
        wait(true);
        fs::remove_file(&next).unwrap();
        storage::store(&path, &first).unwrap();
        assert_eq!(titles(&db), ["One"]);
        until("unused candidate freed", || !db.ahead().0);

        // An invalid one is refused before and after its publication.
        quiet();
        storage::store(&next, b"invalid").unwrap();
        wait(false);
        assert_eq!(titles(&db), ["One"]);
        fs::rename(&next, &path).unwrap();
        assert!(db.request(&object([("op", "state".into())])).is_err());
        storage::store(&path, &first).unwrap();
        assert_eq!(titles(&db), ["One"]);
    }

    #[test]
    fn an_abandoned_candidate_is_not_kept_in_memory() {
        let f = Fixture::new();
        f.put("one.flac", &flac(&["TITLE=One"], false));
        let db = serving(&f, 1);
        let next = f.state.join(NEXT);
        storage::store(&next, &fs::read(f.state.join("library.mpx")).unwrap()).unwrap();
        until("loaded", || db.ahead().0);
        until("freed", || !db.ahead().0);
        // The server is ready for the next scan although the file is there.
        until("reader lock", || held(&f));
        assert!(next.exists());
        f.put("two.flac", &flac(&["TITLE=Two"], false));
        assert_eq!(f.scan(false), Ok(2));
        db.during_reload(|| assert_eq!(titles(&db).len(), 2));
        // A scan without changes removes a left-over candidate too.
        fs::write(&next, b"interrupted").unwrap();
        assert_eq!(f.scan(false), Ok(2));
        assert!(!next.exists());
    }

    #[test]
    fn a_scan_checks_its_folder_and_catalog_again_after_waiting() {
        let f = Fixture::new();
        f.put("one.flac", &flac(&["TITLE=One"], false));
        drop(f.index(false, 1));
        let (path, away) = (f.state.join("library.mpx"), f.root.join("unplugged"));
        let first = fs::read(&path).unwrap();
        f.put("two.flac", &flac(&["TITLE=Two"], false));
        let during = |change: &(dyn Fn() + Sync)| {
            let _slow = storage::reading(&f.state).unwrap();
            std::thread::scope(|s| {
                let scan = s.spawn(|| f.scan(false));
                until("candidate", || f.state.join(NEXT).exists());
                change();
                assert!(scan.join().unwrap().is_err());
            });
            assert!(!f.state.join(NEXT).exists());
        };
        during(&|| fs::rename(&f.media, &away).unwrap());
        assert_eq!(fs::read(&path).unwrap(), first);
        fs::rename(&away, &f.media).unwrap();
        // Somebody restored a catalog meanwhile.
        during(&|| storage::store(&path, &first).unwrap());
        assert_eq!(fs::read(&path).unwrap(), first);
        assert_eq!(f.scan(false), Ok(2));
    }

    #[test]
    fn an_idle_server_is_ready_for_one_scan_after_another() {
        let f = Fixture::new();
        f.put("0.flac", &flac(&["TITLE=New"], false));
        let db = serving(&f, 1);
        let mut soonest = Duration::MAX;
        for round in 1..5 {
            f.put(&format!("{round}.flac"), &flac(&["TITLE=New"], false));
            assert_eq!(f.scan(false), Ok(1 + round));
            let start = Instant::now();
            until("reader lock", || held(&f));
            soonest = soonest.min(start.elapsed());
            // No request came, but the old index is gone already.
            until("one index", || db.ahead() == (false, 0));
            db.during_reload(|| assert_eq!(titles(&db).len(), 1 + round));
        }
        assert!(soonest < Duration::from_millis(150), "{soonest:?}");
    }

    #[test]
    fn a_delayed_request_does_not_bring_back_an_older_catalog() {
        let f = Fixture::new();
        f.put("one.flac", &flac(&["TITLE=One"], false));
        let db = serving(&f, 1);
        let (path, next) = (f.state.join("library.mpx"), f.state.join(NEXT));
        let first = fs::read(&path).unwrap();
        f.put("two.flac", &flac(&["TITLE=Two"], false));
        assert_eq!(f.scan(false), Ok(2));
        let second = fs::read(&path).unwrap();
        storage::store(&path, &first).unwrap();
        assert_eq!(titles(&db), ["One"]);
        until("reader lock", || held(&f));
        storage::store(&next, &second).unwrap();
        until("loaded", || db.ahead().0);
        std::thread::scope(|s| {
            let late = db.during_adoption(|| {
                fs::rename(&next, &path).unwrap();
                let late = s.spawn(|| titles(&db));
                std::thread::sleep(Duration::from_millis(200));
                storage::store(&path, &first).unwrap();
                late
            });
            assert_eq!(late.join().unwrap(), ["One"]);
        });
    }

    #[test]
    fn a_library_with_another_source_is_never_taken() {
        let (f, other) = (Fixture::new(), Fixture::new());
        f.put("one.flac", &flac(&["TITLE=One"], false));
        other.put("two.flac", &flac(&["TITLE=Two"], false));
        drop(other.index(false, 1));
        let db = serving(&f, 1);
        let next = f.state.join(NEXT);
        storage::store(&next, &fs::read(other.state.join("library.mpx")).unwrap()).unwrap();
        until("loaded", || db.ahead().0);
        fs::rename(&next, f.state.join("library.mpx")).unwrap();
        for _ in 0..2 {
            assert_eq!(
                db.request(&object([("op", "state".into())])),
                Err("changed")
            );
        }
    }
}
