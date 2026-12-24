//! Measure a whole catalog process, including overlap of the old facet index
//! with a newly loaded snapshot. No media files are created or opened.
//!
//! Run from the repository root. Time the test executable, never rustc.
//! ```sh
//! set -eu
//! d=$(mktemp -d)
//! trap 'rm -f "$d/scale"; rmdir "$d"' EXIT
//! rustc --edition 2021 -O --test src/main.rs -o "$d/scale"
//! set -- "$d/scale" --ignored --exact scale_tests::full_catalog_100k --test-threads=1 --nocapture
//! case "$(uname -s)" in
//!   Darwin) /usr/bin/time -l "$@" ;; # maximum resident set size in bytes
//!   Linux)  /usr/bin/time -v "$@" ;; # maximum resident set size in KiB
//! esac
//! ```
//! Verify one test passed. Target peak RSS below 268435456 bytes (262144 KiB).
//! The file cache may be warm. Setup and replacement timings are separate
//! from opening, serving pages, building facets and reloading the new index.

use crate::{
    catalog::Engine,
    codec::sha256,
    json::{object, Value},
    storage::{self, IO},
    Result,
};
use std::{
    fs::{self, DirBuilder},
    io::{self, BufWriter, Seek, SeekFrom, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::Instant,
};

const ROWS: usize = 100_000;
const PAGE: usize = 200;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir()
            .canonicalize()
            .map_err(|_| IO)?
            .join(format!("mpx-scale-{}", storage::nonce()?));
        DirBuilder::new().mode(0o700).create(&dir).map_err(|_| IO)?;
        Ok(Self(dir))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn timed<T>(phase: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
    let start = Instant::now();
    let result = work()?;
    println!(
        "scale {phase} {:.3} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    Ok(result)
}

// Generate MPXIDX02 frames independently of the scanner. Each JSON payload
// is discarded after its checksum and bytes have been written.
fn frame(out: &mut impl Write, json: &str) -> Result<()> {
    let bytes = json.as_bytes();
    out.write_all(&(bytes.len() as u32).to_le_bytes())
        .and_then(|_| out.write_all(sha256(bytes).as_bytes()))
        .and_then(|_| out.write_all(bytes))
        .map_err(|_| IO)
}

// 10k releases, 2.5k album artists, 100k distinct titles and sizes, varied
// durations, repeated album metadata, multiple values and missing subgenres.
// Interpolated strings below use only fixed labels and numeric/hex tokens.
fn record(i: usize, replaced: bool) -> String {
    let seq = i + 1;
    let album = i / 10;
    let track = i % 10 + 1;
    let artist = album % 2500;
    let guest = if track == 7 {
        ",\"Guest ensemble\""
    } else {
        ""
    };
    let year = 1960 + album * 37 % 65;
    let genre = if replaced { 1 } else { album % 20 };
    let extra = if i % 5 == 2 { ",\"Crossover\"" } else { "" };
    let subgenre = if track % 5 == 0 {
        String::new()
    } else {
        format!(r#","subgenre":["Style {:03}"]"#, album % 200)
    };
    let edition = if album % 4 == 0 { "Deluxe" } else { "" };
    let titles = [
        ("Étude", "etude"),
        ("A Change of Season", "a change of season"),
        ("Distant Lights", "distant lights"),
        ("Nocturne", "nocturne"),
        ("Brújula", "brujula"),
        ("The Long Way Home", "the long way home"),
        ("Interlude", "interlude"),
        ("星空", "星空"),
        ("Prélude in Miniature", "prelude in miniature"),
        ("Above the Clouds", "above the clouds"),
        ("À la dérive", "a la derive"),
    ];
    let (title, word) = if replaced {
        ("Revision", "revision")
    } else {
        titles[i % titles.len()]
    };
    let (rate, bits) = if album % 5 == 0 {
        (96000, 24)
    } else {
        (44100, 16)
    };
    let duration = 90_000 + (i as u64 * 7919) % 360_000;
    let size = 12_000_000 + duration * 65 + (i % 100) as u64;
    let release_hash = sha256(&(album as u64).to_le_bytes());
    let release = &release_hash[..32];
    let hash = sha256(format!("synthetic content {i} {word}").as_bytes());
    let identity = sha256(format!("copy {i}").as_bytes());
    let id = &identity[..32];
    let album_stamp = 1_700_000_000_000_000_000u64 + album as u64;
    let stamp = album_stamp + seq as u64 + u64::from(replaced);
    let sig = format!("1/{seq}/{size}/{stamp}/{stamp}");
    let version = sha256(format!("{id}{sig}").as_bytes());
    let folder = if album % 3 == 0 {
        format!("1/{album}/84123/{album_stamp}/{album_stamp}")
    } else {
        String::new()
    };
    let seconds = duration / 1000;
    let millis = duration % 1000;
    let composer = artist % 830;
    let label = album % 320;
    let edition_word = edition.to_lowercase();
    format!(
        r#"{{"path":"Ensemble {artist:04}/{year} - Collection {album:05}/{track:02} - Study T{i:06}.flac",
        "sig":"{sig}","folder":"{folder}","data":{{"seq":{seq},"id":"{id}","sha256":"{hash}",
        "size":{size},"mime":"audio/flac","title":"{title} T{i:06}",
        "artist":"Ensemble {artist:04}","album_artist":"Ensemble {artist:04}",
        "album":"Collection {album:05}","year":"{year}","edition":"{edition}",
        "release":"{release}","disc_no":1,"track_no":{track},"version":"{version}","cover":"{release_hash}",
        "audio":{{"codec":"flac","bits":{bits},"sample_rate":{rate},"channels":2,"duration":{seconds}.{millis:03}}}}},
        "words":"{word} t{i:06} ensemble {artist:04} ensemble {artist:04} collection {album:05} {year} {edition_word} genre {genre:02} composer {composer:03}",
        "tags":{{"title":["{title} T{i:06}"],"artist":["Ensemble {artist:04}"{guest}],"albumartist":["Ensemble {artist:04}"],
        "album":["Collection {album:05}"],"date":["{year}"],"edition":["{edition}"],"discnumber":["1"],"tracknumber":["{track}/10"],
        "genre":["Genre {genre:02}"{extra}]{subgenre},"composer":["Composer {composer:03}"],"label":["Label {label:03}"]}}}}"#
    )
}

fn publish(path: &Path, header: &str, old_tail: Option<u64>) -> Result<u64> {
    let mut new_tail = 0;
    storage::publish(path, |file| {
        let mut out = BufWriter::with_capacity(128 * 1024, file);
        out.write_all(b"MPXIDX02").map_err(|_| IO)?;
        frame(&mut out, header)?;
        out.write_all(&(ROWS as u64).to_le_bytes())
            .map_err(|_| IO)?;
        frame(&mut out, &record(0, old_tail.is_some()))?;
        new_tail = out.stream_position().map_err(|_| IO)?;
        if let Some(offset) = old_tail {
            // The first row changes length. Copy the remaining frames in a
            // bounded stream, without reconstructing or retaining the rows.
            let mut old = storage::private_file(path)?;
            old.seek(SeekFrom::Start(offset)).map_err(|_| IO)?;
            io::copy(&mut old, &mut out).map_err(|_| IO)?;
        } else {
            for i in 1..ROWS {
                frame(&mut out, &record(i, false))?;
            }
            out.write_all(&0u64.to_le_bytes()).map_err(|_| IO)?; // no tombstones
        }
        out.flush().map_err(|_| IO)
    })?;
    Ok(new_tail)
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value]> {
    value.get(key).and_then(Value::as_array).ok_or("invalid")
}
fn number(value: &Value, key: &str) -> Result<u64> {
    value.get(key).and_then(Value::as_u64).ok_or("invalid")
}
fn search(db: &Engine, query: &str, after: usize) -> Result<Value> {
    db.request(&object([
        ("op", "search".into()),
        ("query", query.into()),
        ("after", after.into()),
        ("limit", PAGE.into()),
    ]))
}

fn browse(db: &Engine) -> Result<()> {
    let mut seen = 0;
    while seen < ROWS {
        let page = search(db, "", seen)?;
        let items = array(&page, "items")?;
        assert_eq!(items.len(), PAGE);
        for item in items {
            seen += 1;
            assert_eq!(number(item, "seq")?, seen as u64);
        }
        if seen < ROWS {
            assert_eq!(number(&page, "next")?, seen as u64);
        } else {
            assert_eq!(page.get("next"), Some(&Value::Null));
        }
    }
    assert_eq!(seen, ROWS);
    Ok(())
}

fn facet(db: &Engine, field: &str, filters: Vec<Value>) -> Result<Value> {
    db.request(&object([
        ("op", "organize".into()),
        ("field", field.into()),
        ("filters", Value::Array(filters)),
        ("limit", 40usize.into()),
    ]))
}

fn group(data: &Value, name: &str) -> Result<u64> {
    let entry = array(data, "values")?
        .iter()
        .find(|v| v.get("value").and_then(Value::as_str) == Some(name))
        .ok_or("invalid")?;
    number(entry, "count")
}

#[test]
#[ignore = "full 100k on-disk snapshot, search, facet and hot reload benchmark"]
fn full_catalog_100k() -> Result<()> {
    let temp = Temp::new()?;
    let dir = temp.0.join("catalog");
    let source = temp.0.join("source");
    storage::subdir(&dir)?;
    storage::subdir(&source)?;
    let media = storage::Root::bind(&source, None)?;
    let header = object([
        ("identity", media.id.into()),
        ("root", source.to_str().ok_or(IO)?.into()),
    ])
    .stringify();
    let path = dir.join("library.mpx");
    let tail_offset = timed("setup", || publish(&path, &header, None))?;
    println!(
        "scale rows={ROWS} snapshot_bytes={}",
        path.metadata().map_err(|_| IO)?.len()
    );
    let db = timed("load", || Engine::open(&dir))?;
    assert_eq!(db.count(), ROWS);
    timed("browse_all", || browse(&db))?;
    timed("search_prefix", || {
        let page = search(&db, "ÉNS T0999", 0)?;
        let matches = array(&page, "items")?;
        assert_eq!(matches.len(), 100);
        assert_eq!(number(&matches[99], "seq")?, ROWS as u64);
        Ok(())
    })?;
    let before = timed("first_facet", || facet(&db, "genre", vec![]))?;
    assert_eq!(number(&before, "total")?, ROWS as u64);
    assert_eq!(array(&before, "ids")?.len(), 40);
    assert_eq!(group(&before, "Genre 00")?, 5000);
    assert_eq!(group(&before, "Crossover")?, 20000);
    timed("filtered_facet", || {
        let filter = object([
            ("field", "genre".into()),
            ("op", "is".into()),
            ("value", "Genre 07".into()),
        ]);
        let narrowed = facet(&db, "subgenre", vec![filter])?;
        assert_eq!(number(&narrowed, "total")?, 5000);
        assert_eq!(group(&narrowed, "")?, 1000);
        assert_eq!(group(&narrowed, "Style 007")?, 400);
        Ok(())
    })?;
    timed("distinct_titles", || {
        let titles = facet(&db, "title", vec![])?;
        assert_eq!(array(&titles, "values")?.len(), 200);
        Ok(())
    })?;

    // Keep the same engine alive. Its next request must discover and install
    // the new generation, including new offsets, words, tags and facet counts.
    let new_offset = timed("replace", || publish(&path, &header, Some(tail_offset)))?;
    assert_ne!(tail_offset, new_offset);
    timed("reload", || {
        let page = search(&db, "revision", 0)?;
        let matches = array(&page, "items")?;
        assert_eq!(matches.len(), 1);
        assert_eq!(number(&matches[0], "seq")?, 1);
        assert_eq!(matches[0].get("id"), array(&before, "ids")?.first());
        Ok(())
    })?;
    assert_eq!(db.count(), ROWS);
    assert!(array(&search(&db, "etude t000000", 0)?, "items")?.is_empty());
    let tail = search(&db, "t099999", 0)?;
    assert_eq!(array(&tail, "items")?.len(), 1);
    assert_eq!(number(&array(&tail, "items")?[0], "seq")?, ROWS as u64);
    let after = timed("facet_after_reload", || facet(&db, "genre", vec![]))?;
    assert_ne!(before.get("revision"), after.get("revision"));
    assert_eq!(group(&after, "Genre 00")?, 4999);
    assert_eq!(group(&after, "Genre 01")?, 5001);
    Ok(())
}

// Run separately from full_catalog_100k so setup of a real directory tree
// and repeated scans do not affect the resident server's peak RSS measurement.
#[test]
#[ignore = "100k tiny metadata-only FLAC containers, unchanged and incremental scans"]
fn incremental_scan_100k() -> Result<()> {
    let temp = Temp::new()?;
    let dir = temp.0.join("catalog");
    let source = temp.0.join("source");
    storage::subdir(&dir)?;
    storage::subdir(&source)?;
    timed("create_metadata", || {
        for album in 0..ROWS / 100 {
            let folder = source.join(format!("set-{album:04}"));
            storage::subdir(&folder)?;
            fs::write(folder.join("cover.jpg"), b"\xff\xd8\xffside").map_err(|_| IO)?;
            for track in 0..100 {
                let data = crate::catalog_tests::flac(
                    &[
                        &format!("TITLE=Title {album:04} {track:02}"),
                        "ARTIST=Fixture",
                    ],
                    track == 0,
                );
                fs::write(folder.join(format!("{track:02}.flac")), data).map_err(|_| IO)?;
            }
        }
        Ok(())
    })?;
    let scan = || crate::scan(&dir, &source, false);
    assert_eq!(timed("first_scan", scan)?, ROWS);
    let db = timed("open", || Engine::open(&dir))?;
    let first = search(&db, "", 0)?;
    assert_eq!(timed("unchanged", scan)?, ROWS);
    timed("after_unchanged", || {
        assert_eq!(search(&db, "", 0)?, first);
        Ok(())
    })?;
    let folder = source.join("set-0000");
    fs::write(folder.join("cover.jpg"), b"\xff\xd8\xffrevised").map_err(|_| IO)?;
    fs::write(
        folder.join("01.flac"),
        crate::catalog_tests::flac(&["TITLE=Replacement"], false),
    )
    .map_err(|_| IO)?;
    assert_eq!(timed("one_tag_one_sidecar", scan)?, ROWS);
    let changed = timed("after_change", || search(&db, "", 0))?;
    let (before, after) = (array(&first, "items")?, array(&changed, "items")?);
    assert_eq!(before[1].get("id"), after[1].get("id"));
    assert_eq!(
        after[1].get("title").and_then(Value::as_str),
        Some("Replacement")
    );
    assert_ne!(before[1].get("sha256"), after[1].get("sha256"));
    assert_eq!(before[0].get("cover"), after[0].get("cover"));
    assert_ne!(before[2].get("cover"), after[2].get("cover"));
    assert_eq!(before[102].get("cover"), after[102].get("cover"));
    Ok(())
}
