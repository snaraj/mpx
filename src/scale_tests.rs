//! Measure a whole catalog process, including overlap of the old facet index
//! with a newly loaded snapshot. The full_catalog_100k lane is metadata only.
//! The opt-in cold_facet_with_audio test uses an existing local FLAC fixture.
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
//! For a size sweep, run the ignored catalog, organizer and playback tests in
//! separate processes with MPX_BENCH_ROWS set. Keep incremental scans fixed.
//! Aggregate the raw samples per process and phase outside the measured run.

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
    time::{Duration, Instant},
};

const ROWS: usize = 100_000;
const PAGE: usize = 200;
const FACET_PAGE: usize = 40;
pub(crate) const SAMPLES: usize = 31;

pub(crate) struct Benchmark {
    pub rows: usize,
    pub detailed: bool,
}

impl Benchmark {
    pub fn new() -> Self {
        let Some(value) = std::env::var_os("MPX_BENCH_ROWS") else {
            return Self {
                rows: ROWS,
                detailed: false,
            };
        };
        let rows = match value.to_str() {
            Some("100000") => ROWS,
            Some("150000") => 150_000,
            Some("250000") => 250_000,
            Some("500000") => 500_000,
            Some("1000000") => 1_000_000,
            _ => panic!("unsupported MPX_BENCH_ROWS"),
        };
        // libtest can leave the test name on stdout without a line break.
        println!();
        Self {
            rows,
            detailed: true,
        }
    }

    pub fn measure<T>(
        &self,
        phase: &str,
        sample: usize,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<(T, Duration)> {
        let start = Instant::now();
        let result = work()?;
        let elapsed = start.elapsed();
        if self.detailed {
            println!(
                "bench phase={phase} sample={sample} ms={:.6}",
                elapsed.as_secs_f64() * 1000.0
            );
        }
        Ok((result, elapsed))
    }

    fn once<T>(&self, phase: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
        if !self.detailed {
            return timed(phase, work);
        }
        Ok(self.measure(phase, 1, work)?.0)
    }
}

// A permutation of evenly spaced full pages, including both ends. No RNG,
// no replacement, and comparable relative offsets across catalog sizes.
pub(crate) fn page_start(sample: usize, total: usize, limit: usize) -> usize {
    let bucket = sample * 13 % SAMPLES;
    ((total - limit) / limit * bucket / (SAMPLES - 1)) * limit
}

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

// Ten tracks per release, 2.5k album artists, distinct titles, varied sizes,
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

fn publish(path: &Path, header: &str, rows: usize, old_tail: Option<u64>) -> Result<u64> {
    let mut new_tail = 0;
    storage::publish(path, |file| {
        let mut out = BufWriter::with_capacity(128 * 1024, file);
        out.write_all(b"MPXIDX02").map_err(|_| IO)?;
        frame(&mut out, header)?;
        out.write_all(&(rows as u64).to_le_bytes())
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
            for i in 1..rows {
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

fn check_page(page: &Value, start: usize, count: usize, more: bool) -> Result<()> {
    let items = array(page, "items")?;
    assert_eq!(items.len(), count);
    for (i, item) in items.iter().enumerate() {
        assert_eq!(number(item, "seq")?, (start + i + 1) as u64);
    }
    if more {
        assert_eq!(number(page, "next")?, (start + count) as u64);
    } else {
        assert_eq!(page.get("next"), Some(&Value::Null));
    }
    Ok(())
}

fn browse(db: &Engine, rows: usize) -> Result<()> {
    for start in (0..rows).step_by(PAGE) {
        check_page(&search(db, "", start)?, start, PAGE, start + PAGE < rows)?;
    }
    Ok(())
}

fn facet(field: &str, filters: Vec<Value>, after: usize) -> Value {
    object([
        ("op", "organize".into()),
        ("field", field.into()),
        ("filters", Value::Array(filters)),
        ("limit", FACET_PAGE.into()),
        ("after", after.into()),
    ])
}

pub(crate) fn group(data: &Value, name: &str) -> Result<u64> {
    let entry = array(data, "values")?
        .iter()
        .find(|v| v.get("value").and_then(Value::as_str) == Some(name))
        .ok_or("invalid")?;
    number(entry, "count")
}

fn check_genre(data: &Value, rows: usize) -> Result<()> {
    assert_eq!(number(data, "total")?, rows as u64);
    assert_eq!(array(data, "values")?.len(), 21);
    assert_eq!(group(data, "Genre 00")?, (rows / 20) as u64);
    assert_eq!(group(data, "Crossover")?, (rows / 5) as u64);
    Ok(())
}

fn filtered(genre: usize, skip: usize) -> Value {
    let filter = object([
        ("field", "genre".into()),
        ("op", "is".into()),
        ("value", format!("Genre {genre:02}").into()),
    ]);
    // The cursor counts source rows. Each set of 20 albums contains
    // exactly ten tracks matching this genre.
    facet("subgenre", vec![filter], skip * 20)
}

fn check_filtered(data: &Value, rows: usize, genre: usize) -> Result<()> {
    assert_eq!(number(data, "total")?, (rows / 20) as u64);
    assert_eq!(group(data, "")?, (rows / 100) as u64);
    assert_eq!(
        group(data, &format!("Style {genre:03}"))?,
        (rows / 250) as u64
    );
    Ok(())
}

fn check_ids(page: &Value, row: impl Fn(usize) -> usize, more: bool) -> Result<()> {
    let ids = array(page, "ids")?;
    assert_eq!(ids.len(), FACET_PAGE);
    assert_eq!(array(page, "versions")?.len(), FACET_PAGE);
    for (i, id) in ids.iter().enumerate() {
        let expected = sha256(format!("copy {}", row(i)).as_bytes());
        assert_eq!(id.as_str(), Some(&expected[..32]));
    }
    if more {
        assert_eq!(number(page, "next")?, (row(FACET_PAGE - 1) + 1) as u64);
    } else {
        assert_eq!(page.get("next"), Some(&Value::Null));
    }
    Ok(())
}

// Keep row order independent of file order. Optionally force a serial tail
// or a rejected metadata row in the middle of a checked batch.
fn facet_fixture(dir: &Path, wide: bool, invalid: bool) -> Result<()> {
    let mut bytes = b"MPXIDX02".to_vec();
    frame(&mut bytes, r#"{"identity":"synthetic","root":"."}"#)?;
    bytes.extend_from_slice(&200u64.to_le_bytes());
    for i in (0..200).rev() {
        let mut row = record(i, false);
        if wide && i == 117 {
            row = row.replace(
                r#""words":""#,
                &format!(r#""words":"{}"#, "x".repeat(65536)),
            );
            assert!(row.len() > 65536);
        }
        if invalid && i == 5 {
            row = row.replace(r#""tags":{"#, r#""tags":false,"extra":{"#);
        }
        frame(&mut bytes, &row)?;
    }
    bytes.extend_from_slice(&0u64.to_le_bytes());
    storage::store(&dir.join("library.mpx"), &bytes)
}

#[test]
fn facet_batches_preserve_full_replies_and_handle_large_rows() -> Result<()> {
    let dir = Temp::new()?;
    for wide in [false, true] {
        facet_fixture(&dir.0, wide, false)?;
        let serial = Engine::open(&dir.0)?;
        let overlap = Engine::open(&dir.0)?;
        serial.prime_facets(false)?;
        overlap.prime_facets(true)?;
        for field in ["artist", "genre", "subgenre", "title", "edition"] {
            for after in (0..200).step_by(FACET_PAGE) {
                let req = facet(field, vec![], after);
                let page = overlap.request(&req)?;
                assert_eq!(page, serial.request(&req)?);
                check_ids(&page, |i| after + i, after + FACET_PAGE < 200)?;
                assert_eq!(number(&page, "total")?, 200);
                match field {
                    "artist" => assert_eq!(group(&page, "Guest ensemble")?, 20),
                    "genre" => check_genre(&page, 200)?,
                    "subgenre" => assert_eq!(group(&page, "")?, 40),
                    _ => (),
                }
            }
        }
    }
    Ok(())
}

#[test]
fn facet_batches_stop_at_the_first_failure_and_recover_on_replacement() -> Result<()> {
    let dir = Temp::new()?;
    let path = dir.0.join("library.mpx");
    // Row 5 alone exercises a consumer failure while the producer still has
    // more batches to send. With a second fault, the earlier error must win.
    for (invalid, damage) in [
        (false, Some("T000170")),
        (true, None),
        (true, Some("T000009")),
    ] {
        facet_fixture(&dir.0, false, invalid)?;
        let serial = Engine::open(&dir.0)?;
        let overlap = Engine::open(&dir.0)?;
        // Damage a later frame in the same file after opening both engines.
        if let Some(needle) = damage {
            let mut bytes = fs::read(&path).map_err(|_| IO)?;
            let pos = bytes
                .windows(needle.len())
                .position(|b| b == needle.as_bytes())
                .unwrap();
            bytes[pos] = b'X';
            fs::write(&path, bytes).map_err(|_| IO)?;
        }
        let expected = if invalid { "invalid" } else { "changed" };
        assert_eq!(serial.prime_facets(false), Err(expected));
        assert_eq!(overlap.prime_facets(true), Err(expected));
        assert_eq!(overlap.prime_facets(true), Err(expected));
        facet_fixture(&dir.0, false, false)?;
        check_genre(&overlap.request(&facet("genre", vec![], 0))?, 200)?;
    }
    Ok(())
}

fn browse_samples(b: &Benchmark, db: &Engine) -> Result<()> {
    // The first sample is the first request after open. Keep the native
    // shelf projection separate from the ordinary 200-record first page.
    for sample in 1..=SAMPLES {
        let (page, _) = b.measure("first_browse", sample, || search(db, "", 0))?;
        check_page(&page, 0, PAGE, true)?;
    }
    let shelf = b.once("first_shelf", || {
        db.request(&object([
            ("op", "search".into()),
            ("limit", PAGE.into()),
            ("shelf", "".into()),
        ]))
    })?;
    check_page(&shelf, 0, PAGE, true)?;
    assert_eq!(
        array(shelf.get("shelf").ok_or("invalid")?, "cards")?.len(),
        240
    );
    for sample in 1..=SAMPLES {
        let start = page_start(sample, b.rows, PAGE);
        let (page, _) = b.measure("random_page", sample, || search(db, "", start))?;
        check_page(&page, start, PAGE, start + PAGE < b.rows)?;
    }
    Ok(())
}

fn search_samples(b: &Benchmark, db: &Engine) -> Result<()> {
    for sample in 1..=SAMPLES {
        let start = page_start(sample, b.rows, 100);
        let prefix = format!("ÉNS T{:04}", start / 100);
        let (hits, _) = b.measure("warm_prefix", sample, || search(db, &prefix, 0))?;
        check_page(&hits, start, 100, false)?;
        // Broader queries fill a page and stop at the next matching row.
        let block = page_start(sample, b.rows, 1000);
        let broad = format!("T{:03}", block / 1000);
        let (hits, _) = b.measure("broad_prefix", sample, || search(db, &broad, 0))?;
        check_page(&hits, block, PAGE, true)?;
        let miss = format!("T{start:06}x");
        let (empty, _) = b.measure("miss", sample, || search(db, &miss, 0))?;
        check_page(&empty, 0, 0, false)?;
    }
    Ok(())
}

fn facet_samples(b: &Benchmark, db: &Engine) -> Result<()> {
    for sample in 1..=SAMPLES {
        let start = page_start(sample, b.rows, FACET_PAGE);
        let more = start + FACET_PAGE < b.rows;
        let req = facet("genre", vec![], start);
        let (genres, _) = b.measure("warm_genre", sample, || db.request(&req))?;
        check_genre(&genres, b.rows)?;
        check_ids(&genres, |i| start + i, more)?;

        // Sample 1 is the original Genre 07 request below.
        if sample > 1 {
            let genre = sample * 7 % 20;
            let total = b.rows / 20;
            let skip = page_start(sample, total, FACET_PAGE);
            let req = filtered(genre, skip);
            let (data, _) = b.measure("filtered_facet", sample, || db.request(&req))?;
            check_filtered(&data, b.rows, genre)?;
            check_ids(
                &data,
                |i| (skip + i) / 10 * 200 + genre * 10 + i % 10,
                skip + FACET_PAGE < total,
            )?;
        }

        // Vary the requested ID window without reducing facet cardinality.
        let req = facet("title", vec![], start);
        let (titles, _) = b.measure("high_cardinality", sample, || db.request(&req))?;
        check_ids(&titles, |i| start + i, more)?;
        assert_eq!(number(&titles, "total")?, b.rows as u64);
        let values = array(&titles, "values")?;
        assert_eq!(values.len(), 200);
        for (i, value) in values.iter().enumerate() {
            assert_eq!(number(value, "count")?, 1);
            let name = format!("A Change of Season T{:06}", 11 * i + 1);
            assert_eq!(
                value.get("value").and_then(Value::as_str),
                Some(name.as_str())
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "full 100k on-disk snapshot, search, facet and hot reload benchmark"]
fn full_catalog_100k() -> Result<()> {
    let b = Benchmark::new();
    let rows = b.rows;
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
    let tail_offset = b.once("setup", || publish(&path, &header, rows, None))?;
    println!(
        "scale rows={rows} snapshot_bytes={}",
        path.metadata().map_err(|_| IO)?.len()
    );
    let db = b.once("load", || Engine::open(&dir))?;
    if b.detailed {
        browse_samples(&b, &db)?;
    }
    assert_eq!(db.count(), rows);
    b.once("browse_all", || browse(&db, rows))?;
    let prefix = format!("ÉNS T{:04}", rows / 100 - 1);
    let page = b.once("search_prefix", || search(&db, &prefix, 0))?;
    check_page(&page, rows - 100, 100, false)?;
    drop(page);
    if b.detailed {
        search_samples(&b, &db)?;
    }
    let before = b.once("first_facet", || db.request(&facet("genre", vec![], 0)))?;
    check_genre(&before, rows)?;
    check_ids(&before, |i| i, true)?;
    let narrowed = b.once("filtered_facet", || db.request(&filtered(7, 0)))?;
    check_filtered(&narrowed, rows, 7)?;
    check_ids(&narrowed, |i| i / 10 * 200 + 70 + i % 10, true)?;
    drop(narrowed);
    let titles = b.once("distinct_titles", || db.request(&facet("title", vec![], 0)))?;
    assert_eq!(array(&titles, "values")?.len(), 200);
    drop(titles);
    if b.detailed {
        facet_samples(&b, &db)?;
    }

    // Keep the same engine alive. Its next request must discover and install
    // the new generation, including new offsets, words, tags and facet counts.
    let new_offset = b.once("replace", || {
        publish(&path, &header, rows, Some(tail_offset))
    })?;
    assert_ne!(tail_offset, new_offset);
    b.once("reload", || {
        let page = search(&db, "revision", 0)?;
        let matches = array(&page, "items")?;
        assert_eq!(matches.len(), 1);
        assert_eq!(number(&matches[0], "seq")?, 1);
        assert_eq!(matches[0].get("id"), array(&before, "ids")?.first());
        Ok(())
    })?;
    assert_eq!(db.count(), rows);
    assert!(array(&search(&db, "etude t000000", 0)?, "items")?.is_empty());
    let tail = search(&db, &format!("t{:06}", rows - 1), 0)?;
    assert_eq!(array(&tail, "items")?.len(), 1);
    assert_eq!(number(&array(&tail, "items")?[0], "seq")?, rows as u64);
    let after = b.once("facet_after_reload", || {
        db.request(&facet("genre", vec![], 0))
    })?;
    assert_ne!(before.get("revision"), after.get("revision"));
    assert_eq!(group(&after, "Genre 00")?, (rows / 20 - 1) as u64);
    assert_eq!(group(&after, "Genre 01")?, (rows / 20 + 1) as u64);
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

fn extend_playback_catalog(path: &Path, rows: usize) -> Result<()> {
    if rows < 2 {
        return Err("range");
    }
    let mut single = fs::read(path).map_err(|_| IO)?;
    assert_eq!(&single[..8], b"MPXIDX02");
    let count = 8 + 68 + u32::from_le_bytes(single[8..12].try_into().unwrap()) as usize;
    assert_eq!(&single[count..count + 8], &1u64.to_le_bytes());
    single[count..count + 8].copy_from_slice(&(rows as u64).to_le_bytes());
    assert_eq!(&single[single.len() - 8..], &[0; 8]);
    single.truncate(single.len() - 8);
    storage::publish(path, |file| {
        let mut out = BufWriter::new(file);
        out.write_all(&single).map_err(|_| IO)?;
        for i in 1..rows {
            frame(&mut out, &record(i, false))?;
        }
        out.write_all(&0u64.to_le_bytes()).map_err(|_| IO)?;
        out.flush().map_err(|_| IO)
    })
}

#[test]
fn playback_catalog_keeps_the_first_record_and_the_partial_last_page() -> Result<()> {
    let tmp = Temp::new()?;
    let path = tmp.0.join("library.mpx");
    let header = r#"{"identity":"synthetic","root":"."}"#;
    let tail = publish(&path, header, 1, None)?;
    publish(&path, header, 1, Some(tail))?;
    let before = fs::read(&path).map_err(|_| IO)?;
    for rows in [0, 1] {
        assert_eq!(extend_playback_catalog(&path, rows), Err("range"));
        assert_eq!(fs::read(&path).map_err(|_| IO)?, before);
    }
    let rows = PAGE + 57;
    extend_playback_catalog(&path, rows)?;
    let db = Engine::open(&tmp.0)?;
    assert_eq!(db.count(), rows);
    check_page(&search(&db, "", 0)?, 0, PAGE, true)?;
    check_page(&search(&db, "", PAGE)?, PAGE, 57, false)?;
    check_page(&search(&db, "revision", 0)?, 0, 1, false)?;
    let result = db.request(&facet("genre", Vec::new(), 0))?;
    assert_eq!(number(&result, "total")?, rows as u64);
    check_ids(&result, |i| i, true)
}

// Measure delivery of the first decoded PCM while the *same* engine builds
// its cold facet index. Reuse the local integration fixture without opening
// a sound device. Keep this run separate from the metadata-only scale lane.
#[test]
#[ignore = "requires the existing private integration fixture and an idle machine"]
fn cold_facet_with_audio() -> Result<()> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let rows = Benchmark::new().rows;
    let root = storage::Root::bind(&std::env::current_dir().map_err(|_| IO)?, None)?;
    let rel = Path::new(".local/demo/WFT-001 - Iona Lume - Soft Meridian (Day Edition)/01 - Light Between Islands.flac");
    let meta = root.access(rel)?.metadata().map_err(|_| IO)?;
    if meta.nlink() != 1 || !(1..=16 << 20).contains(&meta.len()) {
        return Err(IO);
    }
    let bytes = root.snapshot(rel, &storage::signature(&meta), |file| {
        let mut bytes = Vec::new();
        file.take(meta.len())
            .read_to_end(&mut bytes)
            .map_err(|_| IO)?;
        if bytes.len() as u64 != meta.len() {
            return Err(IO);
        }
        Ok(bytes)
    })?;
    let tmp = Temp::new()?;
    let dir = tmp.0.join("index");
    let media = tmp.0.join("media");
    storage::subdir(&dir)?;
    storage::subdir(&media)?;
    fs::write(media.join("sample.flac"), &bytes).map_err(|_| IO)?;
    assert_eq!(crate::scan(&dir, &media, false)?, 1);

    // The scanner supplies the real track's copy identity, path, signature
    // and version. Retain its header and first frame verbatim, then extend
    // the disposable snapshot with unique synthetic rows in sequence order.
    let path = dir.join("library.mpx");
    extend_playback_catalog(&path, rows)?;
    let db = timed("playback_open", || Engine::open(&dir))?;
    let loaded = db.count();
    assert_eq!(loaded, rows);
    let page = search(&db, "", 0)?;
    let track = array(&page, "items")?.first().ok_or(IO)?;
    let id = track.get("id").ok_or(IO)?;
    let hash = sha256(&bytes);
    assert_eq!(
        track.get("sha256").and_then(Value::as_str),
        Some(hash.as_str())
    );

    struct Source<'a> {
        engine: &'a Engine,
        track: &'a Value,
        hash: &'a str,
        bytes: &'a [u8],
        offset: usize,
    }
    impl Read for Source<'_> {
        fn read(&mut self, dest: &mut [u8]) -> io::Result<usize> {
            let n = dest.len().min(self.bytes.len() - self.offset);
            if n == 0 {
                return Ok(0);
            }
            let block = self
                .engine
                .audio(&object([
                    ("track", self.track.clone()),
                    ("sha256", self.hash.into()),
                    ("offset", self.offset.into()),
                    ("count", n.into()),
                ]))
                .map_err(io::Error::other)?;
            let end = self.offset + n;
            assert!(
                block.bytes == self.bytes[self.offset..end],
                "audio range mismatch at byte {}",
                self.offset
            );
            dest[..n].copy_from_slice(&block.bytes);
            self.offset = end;
            Ok(n)
        }
    }
    struct Capture {
        first: Option<Instant>,
        digest: crate::codec::Sha256,
    }
    impl Capture {
        fn new() -> Self {
            Self {
                first: None,
                digest: crate::codec::Sha256::new(),
            }
        }
    }
    impl Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if !bytes.is_empty() {
                self.first.get_or_insert_with(Instant::now);
            }
            self.digest.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut input = Source {
        engine: &db,
        track: id,
        hash: &hash,
        bytes: &bytes,
        offset: 0,
    };
    let mut output = Capture::new();
    let (frames, start, (begin, end)) = std::thread::scope(|scope| -> Result<_> {
        let (go, ready) = std::sync::mpsc::sync_channel(0);
        let engine = &db;
        let worker = scope.spawn(move || -> Result<_> {
            let request = facet("genre", Vec::new(), 0);
            go.send(()).map_err(|_| IO)?;
            let begin = Instant::now();
            let result = engine.request(&request)?;
            let end = Instant::now();
            assert_eq!(number(&result, "total")?, rows as u64);
            Ok((begin, end))
        });
        ready.recv().map_err(|_| IO)?;
        let start = Instant::now();
        let frames = crate::flac::decode(&mut input, &mut output)?;
        Ok((frames, start, worker.join().map_err(|_| IO)??))
    })?;
    let first = output.first.ok_or(IO)?;
    assert!(
        begin <= first && first < end,
        "first PCM did not overlap the cold filter request"
    );
    assert_eq!(input.offset, bytes.len());
    let mut reference = Capture::new();
    assert_eq!(crate::flac::decode(&bytes[..], &mut reference)?, frames);
    assert_eq!(output.digest.finish(), reference.digest.finish());
    println!(
        "scale playback_rows={loaded} overlap_lead_ms={:.3} overlap_remaining_ms={:.3}",
        (first - begin).as_secs_f64() * 1000.,
        (end - first).as_secs_f64() * 1000.
    );
    println!(
        "first PCM {:.3} ms, cold filter {:.3} ms, verified frames {frames}",
        (first - start).as_secs_f64() * 1000.,
        (end - begin).as_secs_f64() * 1000.
    );
    Ok(())
}
