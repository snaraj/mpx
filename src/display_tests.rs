use super::*;
use crate::display::{self, Approval, Artwork, Origin, Publication, Visit};
use std::time::{Duration, Instant};

fn publisher(f: &Fixture) -> (Publication, Visit, Vec<Approval>) {
    let db = f.open();
    let pin = sha256(&fs::read(f.state.join("library.mpx")).unwrap());
    let view = Publication::open(&f.state, &pin).unwrap();
    let rows = items(&search(&db, ""))
        .iter()
        .map(|r| Approval {
            track: text(r, "id").into(),
            version: text(r, "version").into(),
            artwork: None,
        })
        .collect();
    (
        view,
        Visit {
            device: "phone".into(),
            library: "demo".into(),
            publication: pin,
            visit: "visit-1".into(),
            deadline: Instant::now() + Duration::from_secs(60),
        },
        rows,
    )
}
fn cover(origin: Origin) -> Artwork {
    Artwork {
        origin,
        source: sha256(PNG),
        revision: sha256(&[12, 34, 56]),
        width: 1,
        height: 1,
    }
}
// Reconstruct a checksummed, pre-origin MPXIDX02 snapshot independently of
// the scanner. The two covers deliberately have identical bytes.
#[test]
fn earlier_cover_origins_require_originals_on_an_unchanged_scan() {
    for defer in [false, true] {
        let f = Fixture::new();
        f.put("cover.png", PNG);
        for (file, embedded) in [("a.flac", true), ("b.flac", false)] {
            f.put(
                file,
                &flac(&["album=One", "artist=A", "artist=B"], embedded),
            );
        }
        assert_eq!(f.scan(defer), Ok(2));
        let path = f.state.join("library.mpx");
        let current = fs::read(&path).unwrap();
        let length = |pos| u32::from_le_bytes(current[pos..pos + 4].try_into().unwrap()) as usize;
        let mut pos = 8 + 68 + length(8) + 8;
        let mut earlier = current[..pos].to_vec();
        for _ in 0..2 {
            let end = pos + 68 + length(pos);
            let frame = std::str::from_utf8(&current[pos + 68..end]).unwrap();
            let V::Object(mut row) = json::parse(frame).unwrap() else {
                panic!()
            };
            assert!(row.remove("embedded").is_some());
            let body = V::Object(row).stringify();
            earlier.extend_from_slice(&(body.len() as u32).to_le_bytes());
            earlier.extend_from_slice(sha256(body.as_bytes()).as_bytes());
            earlier.extend_from_slice(body.as_bytes());
            pos = end;
        }
        earlier.extend_from_slice(&current[pos..]);
        storage::store(&path, &earlier).unwrap();
        let visible = |expected: bool| {
            let (view, visit, mut rows) = publisher(&f);
            rows[0].artwork = Some(cover(Origin::Embedded));
            rows[1].artwork = Some(cover(Origin::External));
            let (mut page, _) = view.approve(visit.clone(), rows).unwrap();
            for (slot, origin) in ["embedded", "external"].iter().enumerate() {
                page.metadata(&visit, slot, |s| {
                    let value = json::parse(s).unwrap();
                    let art = value.get("art").unwrap();
                    if expected {
                        assert_eq!(art.get("origin").and_then(V::as_str), Some(*origin));
                    } else {
                        assert_eq!(art, &V::Null);
                    }
                })
                .unwrap();
            }
        };
        if !defer {
            visible(false);
        }
        assert_eq!(f.scan(defer), Ok(2));
        // This also checks cursor, recording/version, tags, digest and release.
        assert_eq!(fs::read(&path).unwrap(), current);
        let stamp = storage::signature(&path.metadata().unwrap());
        assert_eq!(f.scan(defer), Ok(2));
        assert_eq!(storage::signature(&path.metadata().unwrap()), stamp);
        // Published display also requires complete recording digests.
        if defer {
            assert_eq!(f.scan(false), Ok(2));
        }
        visible(true);
        f.put("cover.jpg", JPEG);
        assert_eq!(f.scan(defer), Ok(2));
        let result = search(&f.open(), "");
        assert_eq!(text(&items(&result)[0], "cover"), sha256(PNG));
        assert_eq!(text(&items(&result)[1], "cover"), sha256(JPEG));
    }
}

#[test]
fn keeps_source_order_without_media() {
    let f = Fixture::new();
    f.put(
        "PRIVATE/PRIVATE.flac",
        &flac(
            &[
                "artist=A & B, Jr.",
                "ARTIST=Ó",
                "artist=A & B, Jr.",
                "album_artist=D",
                "performer=E (viola)",
                "composer=F",
                "date=2001-04-15",
                "originaldate=1989",
                "edition=First",
                "version=Mono",
                "comment=PRIVATE",
                "lyrics=PRIVATE",
            ],
            true,
        ),
    );
    f.index(false, 1);
    let (view, v, mut rows) = publisher(&f);
    rows[0].artwork = Some(cover(Origin::Embedded));
    fs::rename(&f.media, f.root.join("detached")).unwrap();
    fs::rename(f.state.join("art"), f.root.join("not-mounted")).unwrap();
    let (mut page, _) = view.approve(v.clone(), rows).unwrap();
    page.metadata(&v, 0, |s| {
        assert!(!s.contains("PRIVATE"));
        let value = json::parse(s).unwrap();
        for k in ["album", "title", "year"] {
            assert_eq!(value.get(k), Some(&V::Null));
        }
        assert_eq!(text(&value, "date"), "2001-04-15");
        assert_eq!(text(&value, "originalDate"), "1989");
        assert_eq!(text(&value, "edition"), "First");
        assert_eq!(text(&value, "releaseVersion"), "Mono");
        let credits = value.get("credits").unwrap().as_array().unwrap();
        assert_eq!(credits.len(), 6);
        for (c, (role, position, label)) in credits.iter().zip([
            ("artist", 1usize, "A & B, Jr."),
            ("artist", 2, "Ó"),
            ("artist", 3, "A & B, Jr."),
            ("albumArtist", 1, "D"),
            ("performer", 1, "E (viola)"),
            ("composer", 1, "F"),
        ]) {
            assert_eq!(
                *c,
                object([
                    ("role", role.into()),
                    ("position", position.into()),
                    ("label", label.into()),
                    ("source", "embedded".into())
                ])
            );
        }
        assert_eq!(
            value.get("unavailable"),
            Some(&V::Array(vec!["arranger".into()]))
        );
        assert_eq!(text(value.get("art").unwrap(), "origin"), "embedded");
    })
    .unwrap();
    page.preview(
        &v,
        0,
        |revision, b| {
            assert_eq!(revision, sha256(&[12, 34, 56]));
            b.copy_from_slice(&[12, 34, 56]);
            Ok(())
        },
        |p| assert_eq!(p.unwrap(), [12, 34, 56]),
    )
    .unwrap();
}
#[test]
fn separate_art_authority_and_exact_preview() {
    let f = Fixture::new();
    f.put("cover.png", PNG);
    f.put("song.flac", &flac(&["artist=Label"], false));
    f.index(false, 1);
    let (view, v, mut rows) = publisher(&f);
    for request in [
        None,
        Some(cover(Origin::Embedded)),
        Some(Artwork {
            source: "9".repeat(64),
            ..cover(Origin::External)
        }),
        Some(Artwork {
            width: 129,
            ..cover(Origin::External)
        }),
    ] {
        rows[0].artwork = request;
        let (mut page, _) = view.approve(v.clone(), rows.clone()).unwrap();
        page.metadata(&v, 0, |s| {
            assert_eq!(json::parse(s).unwrap().get("art"), Some(&V::Null))
        })
        .unwrap();
        page.preview(
            &v,
            0,
            |_, _| panic!("no authority"),
            |p| assert!(p.is_none()),
        )
        .unwrap();
    }
    rows[0].artwork = Some(cover(Origin::External));
    let (mut page, _) = view.approve(v.clone(), rows).unwrap();
    page.metadata(&v, 0, |s| {
        assert_eq!(
            text(json::parse(s).unwrap().get("art").unwrap(), "origin"),
            "external"
        )
    })
    .unwrap();
    page.preview(&v, 0, |_, _| Ok(()), |p| assert!(p.is_none()))
        .unwrap();
    page.preview(&v, 0, |_, _| Err("missing"), |p| assert!(p.is_none()))
        .unwrap();
    page.preview(
        &v,
        0,
        |_, b| {
            b.copy_from_slice(&[12, 34, 56]);
            Ok(())
        },
        |p| assert!(p.is_some()),
    )
    .unwrap();
}

#[test]
fn withdrawal_and_replacement_fence_late_commits() {
    let f = Fixture::new();
    f.put("song.flac", &flac(&["title=Label"], true));
    f.index(false, 1);
    let (view, v, mut rows) = publisher(&f);
    rows[0].artwork = Some(cover(Origin::Embedded));
    for success in [true, false] {
        let (mut page, w) = view.approve(v.clone(), rows.clone()).unwrap();
        assert!(page
            .preview(
                &v,
                0,
                |_, b| {
                    w.withdraw();
                    b.copy_from_slice(&[12, 34, 56]);
                    if success {
                        Ok(())
                    } else {
                        Err("missing")
                    }
                },
                |_| panic!("committed after withdrawal")
            )
            .is_err());
        assert!(page.metadata(&v, 0, |_| panic!()).is_err());
    }
    let (mut page, _) = view.approve(v.clone(), rows).unwrap();
    assert!(page
        .preview(
            &v,
            0,
            |_, b| {
                let file = f.state.join("library.mpx");
                storage::store(&file, &fs::read(&file).unwrap()).unwrap();
                b.copy_from_slice(&[12, 34, 56]);
                Ok(())
            },
            |_| panic!("committed across replacement")
        )
        .is_err());
}
#[test]
fn refuse_changed_authority_conflicts_and_excess() {
    let f = Fixture::new();
    f.put("song.flac", &flac(&["title=One"], false));
    f.index(false, 1);
    let (view, v, rows) = publisher(&f);
    let (mut page, _) = view.approve(v.clone(), rows.clone()).unwrap();
    for other in [
        Visit {
            device: "other".into(),
            ..v.clone()
        },
        Visit {
            library: "other".into(),
            ..v.clone()
        },
        Visit {
            visit: "next".into(),
            ..v.clone()
        },
        Visit {
            publication: "0".repeat(64),
            ..v.clone()
        },
        Visit {
            deadline: Instant::now(),
            ..v.clone()
        },
    ] {
        assert!(page.metadata(&other, 0, |_| panic!()).is_err());
        assert!(page
            .preview(&other, 0, |_, _| panic!(), |_| panic!())
            .is_err());
    }
    assert!(page.metadata(&v, 1, |_| panic!()).is_err());
    assert!(view
        .approve(
            Visit {
                deadline: Instant::now(),
                ..v.clone()
            },
            rows.clone()
        )
        .is_err());
    assert!(view
        .approve(
            Visit {
                publication: "0".repeat(64),
                ..v.clone()
            },
            rows.clone()
        )
        .is_err());
    assert!(view.approve(v.clone(), vec![rows[0].clone(); 2]).is_err());
    assert!(view
        .approve(
            v,
            vec![Approval {
                version: "f".repeat(64),
                ..rows[0].clone()
            }]
        )
        .is_err());
    for tags in [
        vec!["title=One", "TITLE=Two"],
        vec!["albumartist=A", "album artist=B"],
        vec!["artist=abc\nxyz"],
        vec!["performer=One"; 33],
    ] {
        let other = Fixture::new();
        other.put("t.flac", &flac(&tags, false));
        other.index(false, 1);
        let (p, v, r) = publisher(&other);
        assert!(p.approve(v, r).is_err());
    }
}

#[test]
fn verify_normalization_bounds_and_digest() {
    let encode = |bytes: &[u8], w, h, n| {
        display::prepare(&sha256(bytes), Origin::Embedded, bytes, |_| {
            Ok((w, h, vec![1; n]))
        })
    };
    assert!(encode(PNG, 128, 128, 49152).is_ok());
    assert!(encode(PNG, 129, 1, 387).is_err());
    assert!(encode(PNG, 1, 0, 0).is_err());
    assert!(encode(PNG, 2, 1, 5).is_err());
    assert!(encode(PNG, 2, 1, 7).is_err());
    assert!(display::prepare(&sha256(JPEG), Origin::Embedded, PNG, |_| panic!()).is_err());
    assert!(display::prepare(&sha256(PNG), Origin::Embedded, PNG, |_| Err("corrupt")).is_err());
    let mut large = PNG.to_vec();
    large.resize((2 << 20) + 1, 0);
    assert!(display::prepare(&sha256(&large), Origin::Embedded, &large, |_| panic!()).is_err());
}

use display::store::Witness;

fn witness(row: &Approval, origin: Origin) -> Witness {
    Witness {
        track: row.track.clone(),
        version: row.version.clone(),
        cover: Some((origin, sha256(PNG))),
    }
}

#[test]
fn checked_store_separates_witnesses_even_on_reuse() {
    let f = Fixture::new();
    f.put("embedded.flac", &flac(&["title=A"], true));
    f.put("external/song.flac", &flac(&["title=B"], false));
    f.put("external/cover.png", PNG);
    f.put("other.flac", &flac(&["title=C"], true));
    f.put("withheld.flac", &flac(&["title=D"], true));
    f.index(false, 4);
    let (view, visit, rows) = publisher(&f);
    let origins: Vec<_> = items(&search(&f.open(), ""))
        .iter()
        .map(|item| {
            if text(item, "title") == "B" {
                Origin::External
            } else {
                Origin::Embedded
            }
        })
        .collect();
    let ext = origins.iter().position(|o| *o == Origin::External).unwrap();
    let withheld = (ext + 1) % rows.len();
    let wrong = (ext + 2) % rows.len();
    let mut failures = 0;
    let repeated = rows
        .iter()
        .zip(&origins)
        .map(|(r, o)| witness(r, *o))
        .collect();
    let unavailable = view
        .prepare_page(
            &visit.publication,
            repeated,
            || true,
            |_| {
                failures += 1;
                Err("invalid")
            },
        )
        .unwrap();
    assert_eq!(failures, 1);
    assert!(unavailable
        .descriptors()
        .iter()
        .all(|r| r.artwork.is_none()));
    let text_only = || Witness {
        track: rows[0].track.clone(),
        version: rows[0].version.clone(),
        cover: None,
    };
    assert!(view
        .prepare_page(
            &visit.publication,
            vec![text_only(), text_only()],
            || true,
            |_| panic!()
        )
        .is_err());
    let mut sources: Vec<_> = rows
        .iter()
        .zip(&origins)
        .map(|(r, o)| witness(r, *o))
        .collect();
    sources[withheld].cover = None;
    sources[wrong].cover = Some((Origin::External, sha256(PNG)));
    let mut decodes = 0;
    let store = view
        .prepare_page(
            &visit.publication,
            sources,
            || true,
            |b| {
                assert_eq!(b, PNG);
                decodes += 1;
                Ok((1, 1, vec![12, 34, 56]))
            },
        )
        .unwrap();
    assert_eq!(decodes, 1);
    let mut approvals = store.descriptors().to_vec();
    for (i, r) in approvals.iter().enumerate() {
        if i == withheld || i == wrong {
            assert!(r.artwork.is_none());
        } else {
            assert!(r.artwork.as_ref() == Some(&cover(origins[i])));
        }
    }
    fs::rename(&f.media, f.root.join("detached")).unwrap();
    fs::rename(f.state.join("art"), f.root.join("offline")).unwrap();
    approvals[withheld].artwork = Some(cover(Origin::Embedded));
    assert!(store.approve(visit.clone(), approvals.clone()).is_err());
    approvals[withheld].artwork = None;
    let (mut page, stop) = store.approve(visit.clone(), approvals.clone()).unwrap();
    let mut delivered = 0;
    for slot in 0..rows.len() {
        page.metadata(&visit, slot, |s| {
            assert_eq!(text(&json::parse(s).unwrap(), "track"), rows[slot].track)
        })
        .unwrap();
        page.preview(&visit, slot, |rgb| {
            if slot == withheld || slot == wrong {
                assert!(rgb.is_none());
            } else {
                assert_eq!(rgb.unwrap(), [12, 34, 56]);
                delivered += 1;
            }
        })
        .unwrap();
    }
    assert_eq!(delivered, 2);
    // A warm result is still private to this slot and active visit.
    let foreign = Visit {
        visit: "foreign".into(),
        ..visit.clone()
    };
    assert!(page.preview(&foreign, ext, |_| panic!()).is_err());
    assert!(page.preview(&visit, rows.len(), |_| panic!()).is_err());
    page.preview(&visit, ext, |rgb| assert_eq!(rgb.unwrap(), [12, 34, 56]))
        .unwrap();
    page.preview(&visit, withheld, |rgb| assert!(rgb.is_none()))
        .unwrap();
    stop.withdraw();
    assert!(page.preview(&visit, ext, |_| panic!()).is_err());
    assert!(page.metadata(&visit, ext, |_| panic!()).is_err());
    let next = Visit {
        visit: "visit-2".into(),
        ..visit
    };
    approvals[ext].artwork = None;
    let (mut page, _) = store
        .approve(next.clone(), vec![approvals[ext].clone()])
        .unwrap();
    page.preview(&next, 0, |rgb| assert!(rgb.is_none()))
        .unwrap();
}

#[test]
fn checked_store_rejects_stale_unavailable_and_replaced_sources() {
    let f = Fixture::new();
    f.put("title.flac", &flac(&["title=A"], true));
    f.index(false, 1);
    let (view, v, rows) = publisher(&f);
    let source = || witness(&rows[0], Origin::Embedded);
    let build =
        |pin: &str, input| view.prepare_page(pin, input, || true, |_| panic!("unapproved decode"));
    assert!(build(&v.publication, vec![]).is_err());
    assert!(build(&v.publication, (0..33).map(|_| source()).collect()).is_err());
    assert!(build(&"0".repeat(64), vec![source()]).is_err());
    let mut stale = source();
    stale.version = "0".repeat(64);
    assert!(build(&v.publication, vec![stale]).is_err());
    let mut wrong = source();
    // A valid stored object for another source cannot replace this association.
    let alternate = [PNG, &[1]].concat();
    let digest = sha256(&alternate);
    storage::store(&f.state.join("art").join(&digest), &alternate).unwrap();
    wrong.cover.as_mut().unwrap().1 = digest;
    assert!(build(&v.publication, vec![wrong]).unwrap().descriptors()[0]
        .artwork
        .is_none());
    let failed = view
        .prepare_page(&v.publication, vec![source()], || true, |_| Err("invalid"))
        .unwrap();
    assert!(failed.descriptors()[0].artwork.is_none());
    let current = std::cell::Cell::new(true);
    assert!(view
        .prepare_page(
            &v.publication,
            vec![source()],
            || current.get(),
            |_| {
                current.set(false);
                Ok((1, 1, vec![1, 2, 3]))
            }
        )
        .is_err());
    assert!(!current.get());
    let stored = f.state.join("art").join(sha256(PNG));
    for invalid in [b"garbage".to_vec(), vec![0; (2 << 20) + 1]] {
        storage::store(&stored, &invalid).unwrap();
        assert!(
            build(&v.publication, vec![source()]).unwrap().descriptors()[0]
                .artwork
                .is_none()
        );
    }
    fs::remove_file(&stored).unwrap();
    assert!(
        build(&v.publication, vec![source()]).unwrap().descriptors()[0]
            .artwork
            .is_none()
    );
    storage::store(&stored, PNG).unwrap();
    let ready = view
        .prepare_page(
            &v.publication,
            vec![source()],
            || true,
            |_| Ok((1, 1, vec![12, 34, 56])),
        )
        .unwrap();
    let (mut active, _) = ready
        .approve(v.clone(), ready.descriptors().to_vec())
        .unwrap();
    active
        .preview(&v, 0, |rgb| assert_eq!(rgb.unwrap(), [12, 34, 56]))
        .unwrap();
    let mut replaced = false;
    assert!(view
        .prepare_page(
            &v.publication,
            vec![source()],
            || true,
            |_| {
                let file = f.state.join("library.mpx");
                storage::store(&file, &fs::read(&file).unwrap()).unwrap();
                replaced = true;
                Ok((1, 1, vec![12, 34, 56]))
            }
        )
        .is_err());
    assert!(replaced);
    assert!(active.preview(&v, 0, |_| panic!()).is_err());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "run separately from tests that depend on pipe EOF"]
fn mac_store_end_to_end() {
    use display::raster::Decoder;
    let f = Fixture::new();
    let path = f.root.join("raster");
    assert!(std::process::Command::new("/usr/bin/swiftc")
        .args(["-O", "tools/display.swift", "-o"])
        .arg(&path)
        .status()
        .unwrap()
        .success());
    let helper = Decoder::new(&path).unwrap();
    let encoded = fs::read("web/wizard.png").unwrap();
    f.put("cover.png", &encoded);
    f.put("one.flac", &flac(&["title=1"], false));
    f.put("two.flac", &flac(&["title=2"], false));
    f.index(false, 2);
    let (view, visit, rows) = publisher(&f);
    let mut calls = 0;
    let input = rows
        .iter()
        .map(|r| Witness {
            track: r.track.clone(),
            version: r.version.clone(),
            cover: Some((Origin::External, sha256(&encoded))),
        })
        .collect();
    let store = view
        .prepare_page(
            &visit.publication,
            input,
            || true,
            |b| {
                calls += 1;
                helper.decode(b, || true)
            },
        )
        .unwrap();
    assert_eq!(calls, 1);
    let art = store.descriptors()[0].artwork.as_ref().unwrap();
    assert!(art.origin == Origin::External);
    assert_eq!(art.source, sha256(&encoded));
    assert_eq!(art.width.max(art.height), 128);
    assert!(store.descriptors()[1].artwork.as_ref() == Some(art));
    fs::rename(&f.media, f.root.join("offline-media")).unwrap();
    fs::rename(f.state.join("art"), f.root.join("offline-art")).unwrap();
    let (mut page, _) = store
        .approve(visit.clone(), store.descriptors().to_vec())
        .unwrap();
    let mut visible = 0;
    for slot in 0..2 {
        page.preview(&visit, slot, |result| {
            let rgb = result.unwrap();
            assert_eq!(rgb.len(), art.width * art.height * 3);
            assert_eq!(sha256(rgb), art.revision);
            visible += 1;
        })
        .unwrap();
    }
    assert_eq!(visible, 2);
    assert!(helper
        .decode(&encoded[..encoded.len() - 1], || true)
        .is_err());
}

use display::issuer::{Decision, Issuer, Peer, Pending};
use std::time::SystemTime;

fn attached(f: &Fixture, v: &Visit) -> Peer {
    Peer {
        device: v.device.clone(),
        library: v.library.clone(),
        generation: f.open().catalog_generation().unwrap(),
        publication: v.publication.clone(),
    }
}

fn consent(request: &Pending<'_>, peer: &Peer, rows: &[Approval]) -> Decision {
    Decision {
        peer: peer.clone(),
        challenge: request.challenge().into(),
        expires: SystemTime::now() + Duration::from_secs(120),
        rows: rows.to_vec(),
    }
}

#[test]
fn host_rejects_mismatched_and_replayed_decisions() {
    let f = Fixture::new();
    f.put("first.flac", &flac(&["title=Alpha"], true));
    f.put("second.flac", &flac(&["title=Beta"], true));
    f.index(false, 2);
    let (view, v, mut rows) = publisher(&f);
    let peer = attached(&f, &v);
    let store = view
        .prepare_page(
            &v.publication,
            rows.iter().map(|r| witness(r, Origin::Embedded)).collect(),
            || true,
            |_| Ok((1, 1, vec![12, 34, 56])),
        )
        .unwrap();
    rows[0].artwork = Some(cover(Origin::Embedded));
    let mut issuer = Issuer::default();
    let begin = |issuer: &mut Issuer| {
        issuer
            .begin(&store, peer.clone(), &[0, 1], v.deadline)
            .unwrap()
    };
    for slots in [&[][..], &[0, 0], &[1, 2], &[0, 1, 2]] {
        assert!(issuer
            .begin(&store, peer.clone(), slots, v.deadline)
            .is_err());
    }
    assert!(issuer
        .begin(&store, peer.clone(), &[0], Instant::now())
        .is_err());
    for field in 0..2 {
        let mut other = peer.clone();
        if field == 0 {
            other.publication = peer.generation.clone();
        } else {
            other.generation = peer.publication.clone();
        }
        assert!(issuer.begin(&store, other, &[0], v.deadline).is_err());
    }
    for field in 0..13 {
        let (request, stop) = begin(&mut issuer);
        let mut d = consent(&request, &peer, &rows);
        match field {
            0 => d.peer.device.push('2'),
            1 => d.peer.library.push('2'),
            2 => d.peer.publication = peer.generation.clone(),
            3 => d.peer.generation = peer.publication.clone(),
            4 => d.challenge.push('2'),
            5 => d.expires = SystemTime::UNIX_EPOCH,
            6 => d.expires = SystemTime::now() + Duration::from_secs(900),
            7 => d.rows.swap(0, 1),
            8 => d.rows.truncate(1),
            9 => d.rows[1].version = "0".repeat(64),
            10 => d.rows[0].artwork = Some(cover(Origin::External)),
            11 => d.rows[0].artwork.as_mut().unwrap().revision = "1".repeat(64),
            _ => stop.withdraw(),
        }
        assert!(request.admit(d).is_err(), "field {field}");
    }
    let (first, _) = begin(&mut issuer);
    let d = consent(&first, &peer, &rows);
    let replay = consent(&first, &peer, &rows);
    let (second, _) = begin(&mut issuer);
    assert_ne!(first.challenge(), second.challenge());
    assert!(first.admit(d).is_err());
    assert!(second.admit(replay).is_err());
    let (third, _) = begin(&mut issuer);
    let old = consent(&third, &peer, &rows);
    let d = consent(&third, &peer, &rows);
    let (visit, mut page) = third.admit(d).unwrap();
    drop(issuer);
    assert!(page
        .preview(&visit, 0, |_| panic!("retained after restart"))
        .is_err());
    let mut restarted = Issuer::default();
    let (new, _) = begin(&mut restarted);
    assert!(new.admit(old).is_err());
}

#[test]
fn host_fences_visible_slots_and_warm_art_after_replacement() {
    let f = Fixture::new();
    f.put("first.flac", &flac(&["title=Alpha"], true));
    f.put("second.flac", &flac(&["title=Beta"], true));
    f.index(false, 2);
    let (view, v, mut rows) = publisher(&f);
    let peer = attached(&f, &v);
    let store = view
        .prepare_page(
            &v.publication,
            rows.iter().map(|r| witness(r, Origin::Embedded)).collect(),
            || true,
            |_| Ok((1, 1, vec![12, 34, 56])),
        )
        .unwrap();
    fs::rename(&f.media, f.root.join("detached")).unwrap();
    fs::rename(f.state.join("art"), f.root.join("offline")).unwrap();
    rows[1].artwork = Some(cover(Origin::Embedded));
    rows.reverse();
    let mut issuer = Issuer::default();
    let (pending, old_stop) = issuer
        .begin(&store, peer.clone(), &[1, 0], v.deadline)
        .unwrap();
    let d = consent(&pending, &peer, &rows);
    let (first, mut page) = pending.admit(d).unwrap();
    assert_eq!(first.deadline, v.deadline);
    for (slot, row) in rows.iter().enumerate() {
        page.metadata(&first, slot, |s| {
            let d = json::parse(s).unwrap();
            assert_eq!(text(&d, "track"), row.track);
            assert_eq!(d.get("art") == Some(&V::Null), slot == 1);
        })
        .unwrap();
    }
    for _ in 0..2 {
        page.preview(&first, 0, |p| assert_eq!(p.unwrap(), [12, 34, 56]))
            .unwrap();
        page.preview(&first, 1, |p| assert!(p.is_none())).unwrap();
    }
    let (next, stop) = issuer
        .begin(&store, peer.clone(), &[1], v.deadline)
        .unwrap();
    assert!(page
        .preview(&first, 0, |_| panic!("retired warm hit"))
        .is_err());
    let mut d = consent(&next, &peer, &rows[..1]);
    d.expires = SystemTime::now() + Duration::from_secs(15);
    let (visit, mut current) = next.admit(d).unwrap();
    assert!(visit.deadline < v.deadline);
    old_stop.withdraw();
    assert!(current.metadata(&first, 0, |_| panic!()).is_err());
    assert!(current.preview(&visit, 1, |_| panic!()).is_err());
    current
        .preview(&visit, 0, |p| assert_eq!(p.unwrap(), [12, 34, 56]))
        .unwrap();
    stop.withdraw();
    assert!(current.preview(&visit, 0, |_| panic!()).is_err());
    assert!(current.metadata(&visit, 0, |_| panic!()).is_err());
    let (last, _) = issuer
        .begin(&store, peer.clone(), &[1], v.deadline)
        .unwrap();
    let d = consent(&last, &peer, &rows[..1]);
    let (visit, mut final_page) = last.admit(d).unwrap();
    let file = f.state.join("library.mpx");
    storage::store(&file, &fs::read(&file).unwrap()).unwrap();
    assert!(final_page.metadata(&visit, 0, |_| panic!()).is_err());
    assert!(final_page.preview(&visit, 0, |_| panic!()).is_err());
}

#[test]
fn host_requires_fresh_approval_after_publication_outage() {
    let f = Fixture::new();
    f.put("recording.flac", &flac(&["artist=First"], true));
    f.index(false, 1);
    let (view, v, mut rows) = publisher(&f);
    let peer = attached(&f, &v);
    rows[0].artwork = Some(cover(Origin::Embedded));
    let store = view
        .prepare_page(
            &v.publication,
            vec![witness(&rows[0], Origin::Embedded)],
            || true,
            |_| Ok((1, 1, vec![12, 34, 56])),
        )
        .unwrap();
    let mut issuer = Issuer::default();
    let mut open = || {
        let (request, _) = issuer
            .begin(&store, peer.clone(), &[0], v.deadline)
            .unwrap();
        let d = consent(&request, &peer, &rows);
        let (visit, mut page) = request.admit(d).unwrap();
        page.preview(&visit, 0, |p| assert_eq!(p.unwrap(), [12, 34, 56]))
            .unwrap();
        (visit, page)
    };
    let (old, mut first) = open();
    let inactive = f.root.join("inactive");
    fs::rename(&f.state, &inactive).unwrap();
    assert!(first.metadata(&old, 0, |_| panic!()).is_err());
    // The identical file and directory return. That cannot restore consent.
    fs::rename(&inactive, &f.state).unwrap();
    assert!(first
        .preview(&old, 0, |_| panic!("revived a withdrawn page"))
        .is_err());
    let (new, mut second) = open();
    assert!(issuer.begin(&store, peer, &[], v.deadline).is_err());
    assert!(second
        .metadata(&new, 0, |_| panic!(
            "failed replacement left old page active"
        ))
        .is_err());
}

use display::host::{Consent, Host, Rule};

fn allow(peer: &Peer, challenge: &str, rows: &[Approval]) -> Consent {
    Consent {
        peer: peer.clone(),
        challenge: challenge.into(),
        expires: SystemTime::now() + Duration::from_secs(30),
        rows: rows
            .iter()
            .map(|r| Rule {
                track: r.track.clone(),
                version: r.version.clone(),
                cover: r.artwork.as_ref().map(|a| (a.origin, a.source.clone())),
            })
            .collect(),
    }
}

#[test]
fn publisher_checks_every_copy_before_presenting_a_text_or_image_slot() {
    let f = Fixture::new();
    f.put("a.flac", &flac(&["title=A"], true));
    f.put("other/b.flac", &flac(&["title=B"], false));
    f.put("other/cover.png", PNG);
    f.put("c.flac", &flac(&["title=C"], false));
    f.index(false, 3);
    let (view, v, mut rows) = publisher(&f);
    let peer = attached(&f, &v);
    let keys: Vec<_> = rows
        .iter()
        .map(|r| (r.track.as_str(), r.version.as_str()))
        .collect();
    let candidates =
        |keys: &[(&str, &str)]| view.candidates(&v.publication, &peer.generation, keys, || true);
    assert!(candidates(&[]).is_err());
    assert!(candidates(&[keys[0]; 2]).is_err());
    assert!(candidates(&[(keys[0].0, &"f".repeat(64))]).is_err());
    assert!(view
        .candidates("", &peer.generation, &keys, || true)
        .is_err());
    assert!(view.candidates(&v.publication, "", &keys, || true).is_err());
    let mut checks = 0;
    assert!(view
        .candidates(&v.publication, &peer.generation, &keys, || {
            checks += 1;
            checks <= keys.len() + 1
        })
        .is_err());
    let inspected = candidates(&keys).unwrap();
    let mut embedded = None;
    let list = search(&f.open(), "");
    let mut witnesses = Vec::new();
    for (i, c) in inspected.into_iter().enumerate() {
        let item = &items(&list)[i];
        assert_eq!(c.track, text(item, "id"));
        assert_eq!(c.version, text(item, "version"));
        let origin = match text(item, "title") {
            "A" => {
                embedded = Some(i);
                Some(Origin::Embedded)
            }
            "B" => Some(Origin::External),
            "C" => None,
            _ => panic!(),
        };
        assert!(c.cover == origin.map(|o| (o, sha256(PNG))));
        witnesses.push(Witness {
            track: c.track,
            version: c.version,
            cover: c.cover,
        });
        // The operator permits text only for A despite its prepared picture.
        if origin == Some(Origin::External) {
            rows[i].artwork = Some(cover(Origin::External));
        }
    }
    let mut decodes = 0;
    let store = view
        .prepare_page(
            &v.publication,
            witnesses,
            || true,
            |_| {
                decodes += 1;
                Ok((1, 1, vec![12, 34, 56]))
            },
        )
        .unwrap();
    assert_eq!(decodes, 1);
    assert!(store.descriptors()[embedded.unwrap()].artwork.is_some());
    fs::rename(&f.media, f.root.join("detached")).unwrap();
    fs::rename(f.state.join("art"), f.root.join("offline")).unwrap();
    let mut host = Host::default();
    rows.reverse();
    let mut revoke = None;
    let mut s = host
        .open(
            &store,
            peer.clone(),
            &[2, 1, 0],
            v.deadline,
            |challenge, stop| {
                revoke = Some(stop);
                Some(allow(&peer, challenge, &rows))
            },
        )
        .unwrap();
    let id = s.visit().clone();
    let mut calls = 0;
    for _ in 0..2 {
        for (slot, row) in rows.iter().enumerate() {
            s.present(&id, slot, |bound, n, doc, pixels| {
                calls += 1;
                assert!(bound == &id && n == slot);
                let d = json::parse(doc).unwrap();
                assert_eq!(text(&d, "track"), row.track);
                assert_eq!(d.get("art") == Some(&V::Null), row.artwork.is_none());
                assert_eq!(pixels, row.artwork.as_ref().map(|_| &[12, 34, 56][..]));
                true
            })
            .unwrap();
        }
    }
    assert_eq!(calls, 6);
    revoke.unwrap().withdraw();
    assert!(s.present(&id, 0, |_, _, _, _| panic!()).is_err());
}

#[test]
fn host_consent_is_separate_exact_and_fails_closed() {
    let f = Fixture::new();
    f.put("a.flac", &flac(&["title=One"], true));
    f.put("b.flac", &flac(&["title=One"], false));
    f.index(false, 2);
    let (view, v, mut rows) = publisher(&f);
    let peer = attached(&f, &v);
    let store = view
        .prepare_page(
            &v.publication,
            rows.iter().map(|r| witness(r, Origin::Embedded)).collect(),
            || true,
            |_| Ok((1, 1, vec![12, 34, 56])),
        )
        .unwrap();
    let art = store
        .descriptors()
        .iter()
        .position(|r| r.artwork.is_some())
        .unwrap();
    rows[art].artwork = Some(cover(Origin::Embedded));
    let mut host = Host::default();
    assert!(host
        .open(&store, peer.clone(), &[0; 17], v.deadline, |_, _| panic!())
        .is_err());
    for case in 0..12 {
        assert!(
            host.open(
                &store,
                peer.clone(),
                &[0, 1],
                v.deadline,
                |challenge, stop| {
                    let mut d = allow(&peer, challenge, &rows);
                    match case {
                        0 => return None,
                        1 => d.peer.device.push('B'),
                        2 => d.challenge.push('x'),
                        3 => d.expires = SystemTime::UNIX_EPOCH,
                        4 => d.rows.reverse(),
                        5 => d.rows[art].version = "f".repeat(64),
                        6 => d.rows[art].cover = Some((Origin::External, sha256(PNG))),
                        7 => d.rows[art].cover = Some((Origin::Embedded, "a".repeat(64))),
                        8 => d.rows[1 - art].cover = Some((Origin::Embedded, sha256(PNG))),
                        9 => d.rows.truncate(1),
                        10 => d.rows[art].track = rows[1 - art].track.clone(),
                        _ => stop.withdraw(),
                    }
                    Some(d)
                }
            )
            .is_err(),
            "accepted case {case}"
        );
    }
    let open = |host: &mut Host| {
        host.open(&store, peer.clone(), &[0, 1], v.deadline, |c, _| {
            Some(allow(&peer, c, &rows))
        })
        .unwrap()
    };
    let mut first = open(&mut host);
    let old = first.visit().clone();
    assert!(host
        .open(&store, peer.clone(), &[0], v.deadline, |_, _| None)
        .is_err());
    assert!(first.present(&old, art, |_, _, _, _| panic!()).is_err());
    let mut second = open(&mut host);
    let now = second.visit().clone();
    assert!(second.present(&old, art, |_, _, _, _| panic!()).is_err());
    assert!(second.present(&now, art, |_, _, _, _| false).is_err());
    assert!(second.present(&now, art, |_, _, _, _| panic!()).is_err());
    let mut third = open(&mut host);
    let id = third.visit().clone();
    drop(second);
    third.present(&id, art, |_, _, _, _| true).unwrap();
    drop(host);
    assert!(third.present(&id, art, |_, _, _, _| panic!()).is_err());
}

mod pager_checks {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn overlap_in_both_directions_and_page_limits() {
        let f = Fixture::new();
        for i in 0..17u8 {
            f.put(&format!("d{i}/cover.png"), &[PNG, &[i]].concat());
            let title = format!("title=Take{i:02}");
            f.put(&format!("d{i}/s.flac"), &flac(&[&title], false));
        }
        let db = f.index(false, 17);
        let (view, v, rows) = publisher(&f);
        let list = search(&db, "");
        let ids: Vec<u8> = items(&list)
            .iter()
            .zip(&rows)
            .map(|(item, r)| {
                assert_eq!(text(item, "id"), r.track);
                text(item, "title")[4..].parse().unwrap()
            })
            .collect();
        assert_eq!(ids.len(), 17);
        let source = |i: usize| Witness {
            track: rows[i].track.clone(),
            version: rows[i].version.clone(),
            cover: Some((Origin::External, sha256(&[PNG, &[ids[i]]].concat()))),
        };
        let calls = Cell::new(0);
        let mut pager = view
            .pager(
                &v.publication,
                || true,
                |b| {
                    calls.set(calls.get() + 1);
                    Ok((1, 1, vec![*b.last().unwrap(), 2, 3]))
                },
            )
            .unwrap();
        for (turn, off) in [0, 1, 0].into_iter().enumerate() {
            let w = (off..off + 16).map(&source).collect();
            let store = pager.advance(w).unwrap();
            assert_eq!(store.descriptors().len(), 16);
            for (slot, desc) in store.descriptors().iter().enumerate() {
                let i = off + slot;
                assert_eq!(desc.track, rows[i].track);
                assert_eq!(desc.version, rows[i].version);
                let a = desc.artwork.as_ref().unwrap();
                assert!(a.origin == Origin::External);
                assert_eq!(a.source, sha256(&[PNG, &[ids[i]]].concat()));
                assert_eq!(a.revision, sha256(&[ids[i], 2, 3]));
            }
            match turn {
                0 => assert_eq!(calls.get(), 16),
                1 => assert_eq!(calls.get(), 17),
                _ => assert_eq!(calls.get(), 18),
            }
        }
        assert!(view.pager("changed", || true, |_| panic!()).is_err());
        assert!(view.pager(&v.publication, || false, |_| panic!()).is_err());
        for invalid in [
            Vec::new(),
            (0..17).map(&source).collect(),
            vec![source(0), source(0)],
        ] {
            let mut other = view
                .pager(&v.publication, || true, |_| Ok((1, 1, vec![1, 2, 3])))
                .unwrap();
            assert!(other.advance(invalid).is_err());
            assert!(other.advance(vec![source(0)]).is_err());
        }
        let mut stale = source(0);
        stale.version = "0".repeat(64);
        assert!(pager.advance(vec![stale]).is_err());
    }

    #[test]
    fn shared_bytes_keep_separate_approvals_and_origins() {
        let f = Fixture::new();
        f.put("a.flac", &flac(&["title=Inside"], true));
        f.put("d/b.flac", &flac(&["title=Outside"], false));
        f.put("d/cover.png", PNG);
        let db = f.index(false, 2);
        let (view, v, rows) = publisher(&f);
        let list = search(&db, "");
        let inside = items(&list)
            .iter()
            .position(|i| text(i, "title") == "Inside")
            .unwrap();
        let embedded = &rows[inside];
        let external = &rows[1 - inside];
        let calls = Cell::new(0);
        let mut pager = view
            .pager(
                &v.publication,
                || true,
                |b| {
                    assert_eq!(b, PNG);
                    calls.set(calls.get() + 1);
                    Ok((1, 1, vec![12, 34, 56]))
                },
            )
            .unwrap();
        let seed = pager
            .advance(vec![witness(embedded, Origin::Embedded)])
            .unwrap();
        assert!(seed.descriptors()[0].artwork == Some(cover(Origin::Embedded)));
        let mut withheld = witness(embedded, Origin::Embedded);
        withheld.cover = None;
        let ready = pager
            .advance(vec![witness(external, Origin::External), withheld])
            .unwrap();
        assert_eq!(calls.get(), 1);
        assert!(ready.descriptors()[0].artwork == Some(cover(Origin::External)));
        assert!(ready.descriptors()[1].artwork.is_none());
        let mut expected = (*external).clone();
        expected.artwork = Some(cover(Origin::External));
        let mut revoked = (*embedded).clone();
        revoked.artwork = Some(cover(Origin::Embedded));
        assert!(ready.approve(v.clone(), vec![revoked]).is_err());
        {
            let approved = vec![expected, (*embedded).clone()];
            let (mut page, stop) = ready.approve(v.clone(), approved).unwrap();
            page.preview(&v, 0, |p| assert_eq!(p.unwrap(), [12, 34, 56]))
                .unwrap();
            page.preview(&v, 1, |p| assert!(p.is_none())).unwrap();
            stop.withdraw();
            assert!(page.preview(&v, 0, |_| panic!()).is_err());
        }
        let wrong = pager
            .advance(vec![witness(external, Origin::Embedded)])
            .unwrap();
        assert!(wrong.descriptors()[0].artwork.is_none());
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn fresh_source_checks_and_repair_even_after_a_hit() {
        let f = Fixture::new();
        f.put("a.flac", &flac(&["title=A"], true));
        f.index(false, 1);
        let (view, v, rows) = publisher(&f);
        let next = || vec![witness(&rows[0], Origin::Embedded)];
        let calls = Cell::new(0);
        let mut pager = view
            .pager(
                &v.publication,
                || true,
                |b| {
                    assert_eq!(b, PNG);
                    calls.set(calls.get() + 1);
                    match calls.get() {
                        1 => Err("declined"),
                        2 => Ok((1, 1, vec![12, 34])),
                        _ => Ok((1, 1, vec![12, 34, 56])),
                    }
                },
            )
            .unwrap();
        for expected in [false, false, true, true] {
            let store = pager.advance(next()).unwrap();
            assert_eq!(store.descriptors()[0].artwork.is_some(), expected);
        }
        assert_eq!(calls.get(), 3);
        let path = f.state.join("art").join(sha256(PNG));
        let mut altered = PNG.to_vec();
        *altered.last_mut().unwrap() ^= 1;
        for bad in [Some(altered), Some(vec![0; (2 << 20) + 1]), None] {
            match bad {
                Some(bytes) => storage::store(&path, &bytes).unwrap(),
                None => fs::remove_file(&path).unwrap(),
            }
            let before = calls.get();
            let missing = pager.advance(next()).unwrap();
            assert!(missing.descriptors()[0].artwork.is_none());
            assert_eq!(calls.get(), before);
            storage::store(&path, PNG).unwrap();
            let repaired = pager.advance(next()).unwrap();
            assert!(repaired.descriptors()[0].artwork == Some(cover(Origin::Embedded)));
            assert_eq!(calls.get(), before + 1);
        }
    }

    #[test]
    fn expired_warm_page_and_retired_pager_never_resume() {
        let f = Fixture::new();
        f.put("a.flac", &flac(&["title=A"], true));
        f.index(false, 1);
        let (view, v, rows) = publisher(&f);
        let next = || vec![witness(&rows[0], Origin::Embedded)];
        for explicit in [false, true] {
            let tick = Cell::new(0);
            let calls = Cell::new(0);
            let mut pager = view
                .pager(
                    &v.publication,
                    || tick.get() < 1,
                    |_| {
                        calls.set(calls.get() + 1);
                        Ok((1, 1, vec![12, 34, 56]))
                    },
                )
                .unwrap();
            assert!(pager.advance(next()).unwrap().descriptors()[0]
                .artwork
                .is_some());
            if explicit {
                pager.retire();
            } else {
                tick.set(1);
            }
            assert!(pager.advance(next()).is_err());
            tick.set(0);
            assert!(pager.advance(next()).is_err());
            assert_eq!(calls.get(), 1);
        }
    }

    #[test]
    fn cancellation_during_decode_cannot_seed_or_revive() {
        let f = Fixture::new();
        f.put("a.flac", &flac(&["title=A"], true));
        f.index(false, 1);
        let (view, v, rows) = publisher(&f);
        let next = || vec![witness(&rows[0], Origin::Embedded)];
        let live = Cell::new(true);
        let calls = Cell::new(0);
        let mut pager = view
            .pager(
                &v.publication,
                || live.get(),
                |_| {
                    calls.set(calls.get() + 1);
                    live.set(false);
                    Ok((1, 1, vec![12, 34, 56]))
                },
            )
            .unwrap();
        assert!(pager.advance(next()).is_err());
        assert_eq!(calls.get(), 1);
        live.set(true);
        assert!(pager.advance(next()).is_err());
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn publication_outage_is_permanent_for_warm_pager() {
        let f = Fixture::new();
        f.put("a.flac", &flac(&["title=A"], true));
        f.index(false, 1);
        let (view, v, rows) = publisher(&f);
        let next = || vec![witness(&rows[0], Origin::Embedded)];
        let mut pager = view
            .pager(&v.publication, || true, |_| Ok((1, 1, vec![12, 34, 56])))
            .unwrap();
        assert!(pager.advance(next()).unwrap().descriptors()[0]
            .artwork
            .is_some());
        let inactive = f.root.join("inactive");
        fs::rename(&f.state, &inactive).unwrap();
        assert!(pager.advance(next()).is_err());
        fs::rename(&inactive, &f.state).unwrap();
        assert!(pager.advance(next()).is_err());
    }
}

use crate::display::issuer::album::{AlbumDecision, Group};

const FRONT: Option<(Origin, &[u8])> = Some((Origin::Embedded, PNG));

struct AlbumTrial<'a> {
    files: Fixture,
    store: display::store::Store<'a>,
    peer: Peer,
    cutoff: Instant,
}

// One-based file numbers. The final file can have a distinct cover or none.
// Deliberately normalize all sources to identical RGB to expose unsafe reuse.
fn album_trial(
    count: usize,
    prepared: usize,
    changes: &[(usize, &str)],
    last: Option<(Origin, &[u8])>,
    check: impl FnOnce(AlbumTrial<'_>),
) {
    let files = Fixture::new();
    let mut sources = Vec::new();
    for n in 1..=count {
        let number = format!("tracknumber={n}");
        let mut tags: Vec<&str> = vec![
            "album=One",
            "albumartist=Band",
            "edition=First",
            "version=Mono",
            "date=2001-04-15",
            "discnumber=1",
            &number,
        ];
        let edits = changes
            .iter()
            .filter(|(row, _)| *row == n)
            .map(|(_, tag)| *tag);
        tags.retain(|tag| {
            !edits
                .clone()
                .any(|edit| edit.split('=').next() == tag.split('=').next())
        });
        tags.extend(edits.filter(|edit| !edit.ends_with('=')));
        let source = if n == count { last } else { FRONT };
        let mut bytes = flac(&tags, matches!(source, Some((Origin::Embedded, _))));
        match source {
            Some((Origin::External, image)) => files.put("cover.png", image),
            Some((Origin::Embedded, image)) => {
                let start = bytes.len() - PNG.len();
                assert_eq!(&bytes[start..], PNG);
                bytes[start..].copy_from_slice(image);
            }
            None => {}
        }
        files.put(&format!("{n:02}.flac"), &bytes);
        sources.push(source.map(|(origin, image)| (origin, sha256(image))));
    }
    files.index(false, count);
    let (view, v, rows) = publisher(&files);
    let peer = attached(&files, &v);
    let inputs = rows
        .into_iter()
        .zip(&sources)
        .take(prepared)
        .map(|(row, source)| Witness {
            track: row.track,
            version: row.version,
            cover: source.clone(),
        })
        .collect();
    let store = view
        .prepare_page(
            &v.publication,
            inputs,
            || true,
            |_| Ok((1, 1, vec![12, 34, 56])),
        )
        .unwrap();
    assert_eq!(store.descriptors().len(), prepared);
    for (row, source) in store.descriptors().iter().zip(sources) {
        assert!(row.artwork.as_ref().map(|a| (a.origin, a.source.clone())) == source);
    }
    check(AlbumTrial {
        files,
        store,
        peer,
        cutoff: v.deadline,
    });
}

fn group(members: u16, representative: usize) -> Group {
    Group {
        members,
        representative,
    }
}

impl AlbumTrial<'_> {
    fn request(
        &self,
        owner: &mut Issuer,
        slots: &[usize],
        groups: Vec<Group>,
    ) -> (Pending<'_>, display::Withdrawal, AlbumDecision) {
        let (pending, stop) = owner
            .begin(&self.store, self.peer.clone(), slots, self.cutoff)
            .unwrap();
        let rows: Vec<_> = slots
            .iter()
            .map(|&i| self.store.descriptors()[i].clone())
            .collect();
        let page = consent(&pending, &self.peer, &rows);
        (pending, stop, AlbumDecision { page, groups })
    }

    // Observe every row, including non-nominees and warm reads. No inferred
    // image may leak into a text-only row or change its individual rights.
    fn expect(
        &self,
        slots: &[usize],
        groups: Vec<Group>,
        narrow: Option<usize>,
        masks: &[Option<u16>],
    ) {
        assert_eq!(slots.len(), masks.len());
        let mut owner = Issuer::default();
        let (pending, _, mut d) = self.request(&mut owner, slots, groups);
        if let Some(i) = narrow {
            d.page.rows[i].artwork = None;
        }
        let rows = d.page.rows.clone();
        let (v, mut page) = pending.admit_albums(d).unwrap();
        let mut calls = 0;
        for (i, row) in rows.iter().enumerate() {
            page.metadata(&v, i, |s| {
                let doc = json::parse(s).unwrap();
                assert_eq!(text(&doc, "track"), row.track);
                assert_eq!(doc.get("art") == Some(&V::Null), row.artwork.is_none());
                calls += 1;
            })
            .unwrap();
            for _ in 0..2 {
                page.preview(&v, i, |pixels, members| {
                    assert_eq!(pixels, row.artwork.as_ref().map(|_| &[12u8, 34, 56][..]));
                    assert_eq!(members, masks[i], "page slot {i}");
                    calls += 1;
                    true
                })
                .unwrap();
            }
        }
        assert_eq!(calls, 3 * slots.len());
    }
}

#[test]
fn album_page_masks_follow_visible_order_without_lending_pixels() {
    album_trial(3, 3, &[], None, |t| {
        fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
        fs::rename(t.files.state.join("art"), t.files.root.join("detached")).unwrap();
        t.expect(&[0, 1, 2], vec![group(7, 0)], None, &[Some(7), None, None]);
        t.expect(&[2, 1, 0], vec![group(7, 2)], None, &[None, None, Some(7)]);
        t.expect(&[0, 1, 2], vec![group(7, 2)], None, &[None; 3]);
        t.expect(&[0, 1, 2], vec![group(7, 0)], Some(0), &[None; 3]);
        t.expect(&[0, 1, 2], vec![group(7, 0)], Some(1), &[None; 3]);
    });
}

#[test]
fn album_page_separates_duplicate_labels_and_disjoint_editions() {
    album_trial(
        4,
        4,
        &[(3, "edition=Second"), (4, "edition=Second")],
        FRONT,
        |t| {
            let slots = [3, 1, 2, 0];
            t.expect(
                &slots,
                vec![group(5, 0), group(10, 3)],
                None,
                &[Some(5), None, None, Some(10)],
            );
            t.expect(
                &slots,
                vec![group(5, 0), group(10, 3)],
                Some(2),
                &[None, None, None, Some(10)],
            );
            t.expect(&slots, vec![group(15, 0)], None, &[None; 4]);
        },
    );
    // Identical declared edition and image in separate directories. Even
    // the two release counts happen to equal the size of each crossed pair.
    let files = Fixture::new();
    for (n, folder) in ["a", "a", "b", "b"].iter().enumerate() {
        files.put(
            &format!("{folder}/{n}.flac"),
            &flac(
                &[
                    "album=One",
                    "albumartist=Band",
                    "edition=First",
                    "date=2001-04-15",
                    &format!("tracknumber={}", n + 1),
                ],
                true,
            ),
        );
    }
    files.index(false, 4);
    let (view, v, rows) = publisher(&files);
    let peer = attached(&files, &v);
    let sources = rows.iter().map(|r| witness(r, Origin::Embedded)).collect();
    let store = view
        .prepare_page(
            &v.publication,
            sources,
            || true,
            |_| Ok((1, 1, vec![12, 34, 56])),
        )
        .unwrap();
    let t = AlbumTrial {
        files,
        store,
        peer,
        cutoff: v.deadline,
    };
    assert!(t.store.descriptors().iter().all(|r| r.artwork.is_some()));
    t.expect(
        &[0, 2, 1, 3],
        vec![group(3, 0), group(12, 2)],
        None,
        &[None; 4],
    );
}

#[test]
fn album_page_counts_the_full_publication_including_unprepared_rows() {
    let slots: Vec<_> = (0..16).rev().collect();
    for count in [16, 17] {
        album_trial(count, 16, &[], FRONT, |t| {
            let mut masks = [None; 16];
            if count == 16 {
                masks[15] = Some(u16::MAX);
            }
            assert_eq!(t.store.counted_release(0), 0);
            t.expect(&slots, vec![group(u16::MAX, 15)], None, &masks);
            assert_eq!(t.store.counted_release(0), count as u8);
            assert_eq!(t.store.counted_release(15), 0);
            t.expect(&slots, vec![group(u16::MAX, 15)], None, &masks);
            t.expect(&[0, 1], vec![group(3, 0)], None, &[None; 2]);
            t.expect(&slots, vec![group(u16::MAX, 15)], Some(1), &[None; 16]);
        });
    }
    album_trial(4, 4, &[], FRONT, |t| {
        t.expect(
            &[0, 1, 2, 3],
            vec![group(3, 0), group(12, 2)],
            None,
            &[None; 4],
        );
        t.expect(&[3, 1], vec![group(3, 0)], None, &[None; 2]);
    });
}

#[test]
fn album_page_rejects_competing_sources_and_mixed_provenance() {
    let other = b"\x89PNG\r\n\x1a\nmetadatb";
    for source in [(Origin::Embedded, &other[..]), (Origin::External, PNG)] {
        album_trial(2, 2, &[], Some(source), |t| {
            t.expect(&[0, 1], vec![group(3, 0)], None, &[None; 2]);
        });
    }
}

#[test]
fn album_page_refuses_ambiguous_raw_edition_and_track_evidence() {
    // Separate discs may declare different totals. The publication need
    // not contain every track sold on the original release.
    let change = [
        (1, "tracknumber=1/12"),
        (1, "totaltracks=12"),
        (1, "discnumber=1/2"),
        (2, "tracknumber=1/5"),
        (2, "discnumber=2/2"),
    ];
    album_trial(2, 2, &change, FRONT, |t| {
        t.expect(&[0, 1], vec![group(3, 1)], None, &[None, Some(3)]);
    });
    for changes in [
        &[(1, "tracknumber=1/2"), (2, "tracknumber=2/3")][..],
        &[(1, "discnumber=1/1"), (2, "discnumber=1/2")],
        &[(1, "tracknumber=1/2"), (2, "tracknumber=3")],
        &[(1, "tracknumber=1/1")],
        &[(1, "tracknumber=1/1"), (2, "tracknumber=")],
        &[(2, "tracktotal=1")],
        &[(2, "tracknumber=2/3"), (2, "totaltracks=4")],
        &[(1, "discnumber=1/1"), (2, "discnumber=2")],
        &[(2, "totaldiscs=0")],
        &[(2, "version=Stereo")],
        &[(2, "date=2001-04-16")],
        &[(2, "tracknumber=1")],
        &[(2, "tracknumber=2"), (2, "track=1")],
        &[(2, "disc=2")],
        &[(2, "albumartist=Band"), (2, "albumartist=Guest")],
        &[(2, "catalognumber=X"), (2, "catalog_number=Y")],
        &[(1, "albumartist="), (2, "albumartist=")],
    ] {
        album_trial(2, 2, changes, FRONT, |t| {
            t.expect(&[0, 1], vec![group(3, 0)], None, &[None; 2]);
        });
    }
}

#[test]
fn album_page_rejects_invalid_masks_and_stale_decisions_as_a_unit() {
    album_trial(17, 17, &[], FRONT, |t| {
        let mut owner = Issuer::default();
        let all: Vec<_> = (0..17).collect();
        let (p, _, d) = t.request(&mut owner, &all, vec![group(u16::MAX, 0)]);
        assert!(p.admit_albums(d).is_err());
        for groups in [
            vec![],
            vec![group(0, 0)],
            vec![group(11, 0)],
            vec![group(3, 2)],
            vec![group(7, usize::MAX)],
            vec![group(3, 0), group(6, 2)],
        ] {
            let (p, _, d) = t.request(&mut owner, &[0, 1, 2], groups);
            assert!(p.admit_albums(d).is_err());
        }
    });
    album_trial(2, 2, &[], FRONT, |t| {
        let mut owner = Issuer::default();
        for case in 0..8 {
            let (p, stop, mut d) = t.request(&mut owner, &[1, 0], vec![group(3, 1)]);
            match case {
                0 => d.page.challenge.push('x'),
                1 => d.page.expires = SystemTime::UNIX_EPOCH,
                2 => d.page.peer.device.push('x'),
                3 => d.page.rows.swap(0, 1),
                4 => d.page.rows[0].version = "0".repeat(64),
                5 => d.page.rows[1].artwork = Some(cover(Origin::External)),
                6 => d.page.expires = SystemTime::now() + Duration::from_secs(900),
                _ => stop.withdraw(),
            }
            assert!(p.admit_albums(d).is_err(), "decision {case}");
        }
    });
    // An alias collision that invalidates the underlying disclosure cannot
    // be downgraded to a successful individual page.
    album_trial(2, 2, &[(2, "album_artist=Other")], FRONT, |t| {
        let mut owner = Issuer::default();
        let (p, _, d) = t.request(&mut owner, &[0, 1], vec![group(3, 0)]);
        assert!(p.admit_albums(d).is_err());
    });
}

#[test]
fn album_page_retires_warm_masks_on_refusal_withdrawal_and_replacement() {
    album_trial(2, 2, &[], FRONT, |t| {
        let mut owner = Issuer::default();
        let begin = |owner: &mut Issuer| t.request(owner, &[1, 0], vec![group(3, 1)]);
        let (pending, _, d) = begin(&mut owner);
        let (old, mut stale) = pending.admit_albums(d).unwrap();
        stale
            .preview(&old, 1, |_, mask| {
                assert_eq!(mask, Some(3));
                true
            })
            .unwrap();
        for reason in 0..3 {
            let (p, stop, d) = begin(&mut owner);
            let (v, mut page) = p.admit_albums(d).unwrap();
            assert!(stale.preview(&old, 1, |_, _| panic!()).is_err());
            assert!(page.preview(&old, 1, |_, _| panic!()).is_err());
            assert!(page.metadata(&old, 0, |_| panic!()).is_err());
            let mut called = false;
            let result = page.preview(&v, 1, |pixels, mask| {
                called = true;
                assert_eq!(pixels.unwrap(), [12, 34, 56]);
                assert_eq!(mask, Some(3));
                reason != 0
            });
            assert!(called);
            if reason == 0 {
                assert!(result.is_err());
            } else {
                result.unwrap();
                if reason == 1 {
                    stop.withdraw();
                } else {
                    let file = t.files.state.join("library.mpx");
                    storage::store(&file, &fs::read(&file).unwrap()).unwrap();
                }
            }
            assert!(page.preview(&v, 1, |_, _| panic!()).is_err());
            assert!(page.metadata(&v, 0, |_| panic!()).is_err());
        }
    });
}

mod large_editions {
    use super::*;
    use crate::display::issuer::album::{EditionDecision, Member};

    // Use every generated identity, including ones outside the prepared store.
    // The ordinary publisher helper's default search page stops at 48 rows.
    // Cover decisions come from the fixture plan, never from preview bytes.
    fn table(trial: &AlbumTrial<'_>, count: usize, last: Option<(Origin, &[u8])>) -> Vec<Member> {
        assert!((1..=200).contains(&count));
        let db = trial.files.open();
        assert_eq!(db.catalog_generation().unwrap(), trial.peer.generation);
        let all = db
            .request(&object([
                ("op", "search".into()),
                ("limit", 200usize.into()),
            ]))
            .unwrap();
        assert_eq!(items(&all).len(), count);
        assert!(all.get("next") == Some(&V::Null));
        items(&all)
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let source = if i + 1 == count { last } else { FRONT };
                assert_eq!(text(row, "catalog_generation"), trial.peer.generation);
                Member {
                    track: text(row, "id").into(),
                    version: text(row, "version").into(),
                    cover: source.map(|(o, b)| (o, sha256(b))),
                }
            })
            .collect()
    }

    fn request<'s>(
        trial: &'s AlbumTrial<'_>,
        issuer: &mut Issuer,
        slots: &[usize],
        records: &[Member],
        representative: usize,
    ) -> (Pending<'s>, display::Withdrawal, EditionDecision) {
        let (pending, stop, visible) = trial.request(issuer, slots, Vec::new());
        let decision = EditionDecision {
            page: visible.page,
            records: records.iter().rev().cloned().collect(),
            representative,
        };
        (pending, stop, decision)
    }

    fn expect(trial: &AlbumTrial<'_>, slots: &[usize], records: &[Member], representative: usize) {
        let mut issuer = Issuer::default();
        let (pending, _, d) = request(trial, &mut issuer, slots, records, representative);
        let approved = d.page.rows.clone();
        let (visit, mut page) = pending.admit_edition(d).unwrap();
        let mut calls = 0;
        for (i, row) in approved.iter().enumerate() {
            page.metadata(&visit, i, |document| {
                let doc = json::parse(document).unwrap();
                assert_eq!(text(&doc, "track"), row.track);
                assert_eq!(text(&doc, "version"), row.version);
                assert_eq!(doc.get("art") == Some(&V::Null), row.artwork.is_none());
                calls += 1;
            })
            .unwrap();
            for _ in 0..2 {
                page.preview(&visit, i, |pixels, complete| {
                    assert_eq!(pixels, row.artwork.as_ref().map(|_| &[12u8, 34, 56][..]));
                    assert_eq!(complete, (i == representative).then_some(records.len()));
                    calls += 1;
                    true
                })
                .unwrap();
            }
        }
        assert_eq!(calls, slots.len() * 3);
        assert!(page.metadata(&visit, slots.len(), |_| panic!()).is_err());
        assert!(page.preview(&visit, slots.len(), |_, _| panic!()).is_err());
    }

    mod native_roster {
        use super::*;
        use crate::display::issuer::{
            labels::{Field::*, LabelAlbumDecision, LabelDecision, Permission},
            pictures::{PictureDecision, PictureRule},
        };

        fn native<'a>(
            trial: &'a AlbumTrial<'_>,
            owner: &mut Issuer,
            members: &[Member],
        ) -> (Pending<'a>, display::Withdrawal, LabelAlbumDecision) {
            let (p, stop, d) = if trial.store.descriptors().len() == 1 {
                request(trial, owner, &[0], members, 0)
            } else {
                request(trial, owner, &[1, 0], members, 1)
            };
            let permissions = d
                .page
                .rows
                .iter()
                .map(|r| Permission {
                    track: r.track.clone(),
                    version: r.version.clone(),
                    fields: vec![Album, AlbumArtist, AlbumArtistSpace],
                })
                .collect();
            let pictures = PictureDecision {
                peer: d.page.peer,
                challenge: d.page.challenge,
                expires: d.page.expires,
                rows: d
                    .page
                    .rows
                    .into_iter()
                    .map(|row| PictureRule {
                        track: row.track,
                        version: row.version,
                        artwork: row.artwork.unwrap(),
                    })
                    .collect(),
            };
            // Independently computed from the fixture's Python JSON
            // [".", "One", "Band", "First", ""] with "." as the parent.
            let release = "6c845e9eeb3e55b0a76e2747b7dc0bbe".to_owned();
            (
                p,
                stop,
                LabelAlbumDecision {
                    page: LabelDecision {
                        pictures,
                        permissions,
                    },
                    release,
                    records: d.records,
                    representative: d.representative,
                },
            )
        }

        #[test]
        fn complete_native_roster_only_nominates_one_visible_copy() {
            let long = "音".repeat(512);
            let tag = format!("album={long}");
            for n in [2, 16, 17, 33] {
                let mut tags = Vec::new();
                for i in 1..=n {
                    tags.extend([
                        (i, tag.as_str()),
                        (i, "album artist=A + B"),
                        (i, "disc=1"),
                        (i, "comment=private"),
                    ]);
                }
                album_trial(n, 2, &tags, FRONT, |t| {
                    let mut owner = Issuer::default();
                    let members = table(&t, n, FRONT);
                    let (p, _, ordinary) = t.request(&mut owner, &[1, 0], vec![group(3, 1)]);
                    assert!(p.admit_albums(ordinary).is_err());
                    let (p, stop, mut d) = native(&t, &mut owner, &members);
                    // Same independent calculation with the full Unicode album.
                    d.release = "2cd62d5f3b97988d2ed5c23253f2b046".to_owned();
                    let release = d.release.clone();
                    let mut page = p.admit_label_album(d).unwrap();
                    let visit = page.visit().clone();
                    let mut calls = 0;
                    for i in [0, 1, 0, 1] {
                        page.present(&visit, i, |_, slot, doc, rgb, labels, nomination| {
                            calls += 1;
                            assert_eq!(slot, i);
                            assert_eq!(nomination, (i == 1).then_some(release.as_str()));
                            assert_eq!(rgb, [12, 34, 56]);
                            assert!(!doc.contains("private") && !doc.contains("A + B"));
                            assert_eq!(labels.len(), 3);
                            assert_eq!(labels[0].values, [long.as_str()]);
                            assert_eq!(labels[1].values, ["Band"]);
                            assert_eq!(labels[2].values, ["A + B"]);
                            true
                        })
                        .unwrap();
                    }
                    assert_eq!(calls, 4);
                    stop.withdraw();
                    assert!(page
                        .present(&visit, 1, |_, _, _, _, _, _| panic!())
                        .is_err());
                });
            }
        }

        #[test]
        fn native_roster_refuses_inexact_policy() {
            album_trial(3, 2, &[], FRONT, |t| {
                let mut owner = Issuer::default();
                let members = table(&t, 3, FRONT);
                for change in 0..10 {
                    let (p, _, mut d) = native(&t, &mut owner, &members);
                    match change {
                        0 => d.release = "f".repeat(32),
                        1 => {
                            d.records.remove(0);
                        }
                        2 => d.records[0] = d.records[2].clone(),
                        3 => d.records[0].version = "f".repeat(64),
                        4 => d.representative = 2,
                        5 => d.page.permissions.swap(0, 1),
                        6 => d.records[0].cover = None,
                        7 => d.page.pictures.expires = std::time::UNIX_EPOCH,
                        8 => d.records.truncate(1),
                        _ => d.records.resize(4097, members[0].clone()),
                    }
                    assert!(p.admit_label_album(d).is_err(), "accepted change {change}");
                }
                let (p, _, d) = native(&t, &mut owner, &members);
                let mut page = p.admit_label_album(d).unwrap();
                let v = page.visit().clone();
                assert!(page.present(&v, 1, |_, _, _, _, _, _| false).is_err());
                assert!(page.present(&v, 0, |_, _, _, _, _, _| panic!()).is_err());
                let (p, _, d) = native(&t, &mut owner, &members);
                let mut next = p.admit_label_album(d).unwrap();
                let now = next.visit().clone();
                assert!(next.present(&v, 1, |_, _, _, _, _, _| panic!()).is_err());
                owner.withdraw();
                assert!(next.present(&now, 1, |_, _, _, _, _, _| panic!()).is_err());
            });
        }

        // Genuine complete rosters at both sides of the size limit. Only
        // one copy needs to be prepared and no witness is duplicated.
        #[test]
        fn native_roster_size_limits_survive_complete_membership() {
            for n in [1, 4096, 4097] {
                album_trial(n, 1, &[], FRONT, |t| {
                    let db = t.files.open();
                    let mut after = 0usize;
                    let mut records = Vec::with_capacity(n);
                    loop {
                        let response = db
                            .request(&object([
                                ("op", "search".into()),
                                ("limit", 200usize.into()),
                                ("after", after.into()),
                            ]))
                            .unwrap();
                        let (origin, source) = FRONT.unwrap();
                        for row in items(&response) {
                            records.push(Member {
                                track: text(row, "id").into(),
                                version: text(row, "version").into(),
                                cover: Some((origin, sha256(source))),
                            });
                        }
                        let Some(next) = response.get("next").and_then(V::as_u64) else {
                            break;
                        };
                        assert!(next > after as u64 && records.len() < n);
                        after = next as usize;
                    }
                    assert_eq!(records.len(), n);
                    let mut owner = Issuer::default();
                    let (p, _, d) = native(&t, &mut owner, &records);
                    let result = p.admit_label_album(d);
                    assert_eq!(result.is_ok(), n == 4096, "roster size {n}");
                });
            }
        }

        #[test]
        fn native_roster_checks_even_unprepared_members() {
            for tag in [
                "album artist=Another",
                "disc=01",
                "track=2",
                "tracknumber=2",
                "tracktotal=2",
                "upc=hidden",
                "version=Stereo",
                "originalyear=2000",
                "album=Other",
            ] {
                album_trial(3, 2, &[(3, tag)], FRONT, |t| {
                    let mut owner = Issuer::default();
                    let members = table(&t, 3, FRONT);
                    let (p, _, d) = native(&t, &mut owner, &members);
                    assert!(p.admit_label_album(d).is_err(), "accepted {tag}");
                });
            }
            for source in [
                Some((Origin::External, PNG)),
                Some((Origin::Embedded, &b"\x89PNG\r\n\x1a\nmetadatb"[..])),
                None,
            ] {
                album_trial(3, 2, &[], source, |t| {
                    let mut owner = Issuer::default();
                    let members = table(&t, 3, source);
                    let (p, _, d) = native(&t, &mut owner, &members);
                    assert_eq!(p.admit_label_album(d).is_ok(), source.is_none());
                });
            }
        }
    }

    #[test]
    fn large_edition_visible_count_never_limits_authorized_membership() {
        for count in [17usize, 32, 33, 113] {
            // The same position is valid on different discs. Use explicit
            // totals too, including a short final disc. Filename order need
            // not coincide with disc order for the three-digit fixture.
            let edits: Vec<_> = (1..=count)
                .flat_map(|n| {
                    let disc = (n - 1) / 16 + 1;
                    let track = (n - 1) % 16 + 1;
                    let total = (count - (disc - 1) * 16).min(16);
                    [
                        (n, format!("discnumber={disc}/{}", count.div_ceil(16))),
                        (n, format!("tracknumber={track}/{total}")),
                    ]
                })
                .collect();
            let changes: Vec<_> = edits.iter().map(|(n, s)| (*n, s.as_str())).collect();
            album_trial(count, 16, &changes, FRONT, |t| {
                let rows = table(&t, count, FRONT);
                fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
                let slots: Vec<_> = (0..16).rev().collect();
                expect(&t, &slots, &rows, 15);
                expect(&t, &[7], &rows, 0);
                expect(&t, &[9, 2, 15], &rows, 1);
                // The old mask-only decision may never claim the missing
                // members, even though all visible pictures match.
                t.expect(&slots, vec![group(u16::MAX, 15)], None, &[None; 16]);
            });
        }
    }

    #[test]
    fn large_edition_split_approval_does_not_accumulate_across_visits() {
        album_trial(32, 32, &[], FRONT, |t| {
            let rows = table(&t, 32, FRONT);
            fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
            let mut issuer = Issuer::default();
            let left: Vec<_> = (0..16).collect();
            let right: Vec<_> = (16..32).rev().collect();
            for (slots, partial) in [(&left, &rows[..16]), (&right, &rows[16..])] {
                let (p, _, d) = request(&t, &mut issuer, slots, partial, 0);
                assert!(p.admit_edition(d).is_err());
            }
            let (p, first_stop, d) = request(&t, &mut issuer, &left, &rows, 0);
            let (old, mut first) = p.admit_edition(d).unwrap();
            first
                .preview(&old, 0, |pixels, n| {
                    assert_eq!(pixels.unwrap(), [12, 34, 56]);
                    assert_eq!(n, Some(32usize));
                    true
                })
                .unwrap();

            let (p, _, mut stale) = request(&t, &mut issuer, &right, &rows, 8);
            stale.page.challenge = old.visit.clone();
            assert!(p.admit_edition(stale).is_err());
            assert!(first.preview(&old, 0, |_, _| panic!()).is_err());

            let (p, stop, d) = request(&t, &mut issuer, &right, &rows, 8);
            let (visit, mut second) = p.admit_edition(d).unwrap();
            first_stop.withdraw();
            assert!(second.metadata(&old, 0, |_| panic!()).is_err());
            second
                .preview(&visit, 8, |pixels, n| {
                    assert_eq!(pixels.unwrap(), [12, 34, 56]);
                    assert_eq!(n, Some(32usize));
                    true
                })
                .unwrap();
            stop.withdraw();
            assert!(second.preview(&visit, 8, |_, _| panic!()).is_err());
            assert!(second.metadata(&visit, 0, |_| panic!()).is_err());
        });
    }

    #[test]
    fn large_edition_missing_source_is_explicit_and_cannot_borrow_a_front() {
        album_trial(17, 17, &[], None, |t| {
            let rows = table(&t, 17, None);
            assert!(rows[16].cover.is_none());
            fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
            expect(&t, &[16, 1, 0], &rows, 1);
            expect(&t, &[0], &rows, 0);
            let mut issuer = Issuer::default();
            let (p, _, d) = request(&t, &mut issuer, &[16, 1, 0], &rows, 0);
            assert!(p.admit_edition(d).is_err());
            let (p, _, mut d) = request(&t, &mut issuer, &[0], &rows, 0);
            // The first decision member is the last catalog recording.
            d.records[0].cover = Some((Origin::Embedded, sha256(PNG)));
            assert!(p.admit_edition(d).is_err());
        });
    }

    #[test]
    fn large_edition_rejects_competing_hidden_art_even_with_equal_normalized_pixels() {
        let other = b"\x89PNG\r\n\x1a\nmetadatb";
        for last in [(Origin::Embedded, &other[..]), (Origin::External, PNG)] {
            album_trial(17, 17, &[], Some(last), |t| {
                let rows = table(&t, 17, Some(last));
                let images = t.store.descriptors();
                let a = images[0].artwork.as_ref().unwrap();
                let b = images[16].artwork.as_ref().unwrap();
                assert_eq!(a.revision, b.revision);
                assert!(a.origin != b.origin || a.source != b.source);
                fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
                for slots in [&[0, 1][..], &[16, 1][..]] {
                    let mut issuer = Issuer::default();
                    let (p, _, d) = request(&t, &mut issuer, slots, &rows, 0);
                    assert!(p.admit_edition(d).is_err());
                }
            });
        }
    }

    #[test]
    fn large_edition_rechecks_hidden_raw_labels_positions_and_release() {
        for changes in [
            &[(33, "version=Stereo")][..],
            &[(33, "date=2001-04-16")],
            &[(33, "catalognumber=X"), (33, "catalog_number=Y")],
            &[(33, "tracknumber=1")],
            &[(33, "discnumber=0")],
            &[(33, "tracknumber=8/7")],
            &[(33, "disc=2")],
            &[(33, "albumartist=Guest")],
            &[(33, "edition=Second")],
            &[(33, "musicbrainz_albumid=Other")],
        ] {
            album_trial(33, 2, changes, FRONT, |t| {
                let rows = table(&t, 33, FRONT);
                fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
                let mut issuer = Issuer::default();
                let (p, _, d) = request(&t, &mut issuer, &[1, 0], &rows, 1);
                assert!(p.admit_edition(d).is_err());
            });
        }
    }

    #[test]
    fn large_edition_exact_count_cannot_substitute_a_different_release() {
        // Same album, artist, edition, date, source, normalized RGB and
        // distinct positions. Only the folder separates the two releases.
        let files = Fixture::new();
        for n in 1..=18 {
            let folder = if n <= 17 { "a" } else { "b" };
            files.put(
                &format!("{folder}/{n:02}.flac"),
                &flac(
                    &[
                        "album=One",
                        "albumartist=Band",
                        "edition=First",
                        "date=2001-04-15",
                        &format!("tracknumber={n}"),
                    ],
                    true,
                ),
            );
        }
        files.index(false, 18);
        let (view, v, rows) = publisher(&files);
        let peer = attached(&files, &v);
        assert_eq!(rows.len(), 18);
        let store = view
            .prepare_page(
                &v.publication,
                rows.iter().map(|r| witness(r, Origin::Embedded)).collect(),
                || true,
                |_| Ok((1, 1, vec![12, 34, 56])),
            )
            .unwrap();
        let t = AlbumTrial {
            files,
            store,
            peer,
            cutoff: v.deadline,
        };
        let records = table(&t, 18, FRONT);
        fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
        expect(&t, &[3, 7], &records[..17], 1);
        let mut issuer = Issuer::default();
        let (p, _, mut d) = request(&t, &mut issuer, &[3, 7], &records[..17], 1);
        d.records[1] = records[17].clone();
        assert!(p.admit_edition(d).is_err());
        // A valid complete roster cannot grant the visible 18th row.
        let (p, _, d) = request(&t, &mut issuer, &[17], &records[..17], 0);
        assert!(p.admit_edition(d).is_err());
    }

    #[test]
    fn large_edition_rejects_incomplete_competing_and_expired_decisions() {
        album_trial(33, 17, &[], FRONT, |t| {
            let rows = table(&t, 33, FRONT);
            fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
            let mut issuer = Issuer::default();
            let too_many: Vec<_> = (0..17).collect();
            let (p, _, d) = request(&t, &mut issuer, &too_many, &rows, 0);
            assert!(p.admit_edition(d).is_err());
            for case in 0..21 {
                let (p, stop, mut d) = request(&t, &mut issuer, &[9, 2, 15], &rows, 1);
                match case {
                    0 => d.records.clear(),
                    1 => {
                        d.records.remove(0);
                    }
                    2 => d.records[0] = rows[31].clone(),
                    3 => d.records[0].version = "0".repeat(64),
                    4 => d.records[0].track = "0".repeat(32),
                    5 => d.records[0].cover = None,
                    6 => d.records[0].cover = Some((Origin::External, sha256(PNG))),
                    7 => d.records[0].cover = Some((Origin::Embedded, sha256(JPEG))),
                    8 => d.representative = 3,
                    9 => d.representative = usize::MAX,
                    10 => d.page.rows[1].artwork = None,
                    11 => d.page.rows.swap(0, 1),
                    12 => d.page.challenge.push('x'),
                    13 => d.page.expires = SystemTime::UNIX_EPOCH,
                    14 => d.page.peer.generation.push('x'),
                    15 => d.page.peer.publication.push('x'),
                    16 => d.page.rows[0].artwork = Some(cover(Origin::External)),
                    17 => d.page.rows[1].artwork.as_mut().unwrap().revision = "0".repeat(64),
                    18 => stop.withdraw(),
                    // Oversized and duplicated. This checks refusal, not an
                    // independent proof of the upper bound on unique members.
                    19 => d.records.resize_with(4097, || rows[0].clone()),
                    20 => d.page.rows[0].artwork = None,
                    _ => unreachable!(),
                }
                assert!(p.admit_edition(d).is_err(), "invalid decision {case}");
            }
        });
    }

    #[test]
    fn large_edition_retires_the_full_approval_on_refused_handoff_or_replacement() {
        album_trial(33, 2, &[], FRONT, |t| {
            let records = table(&t, 33, FRONT);
            fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
            let mut issuer = Issuer::default();
            for replace in [false, true] {
                let (p, _, d) = request(&t, &mut issuer, &[1, 0], &records, 0);
                let (visit, mut page) = p.admit_edition(d).unwrap();
                let mut calls = 0;
                let result = page.preview(&visit, 0, |pixels, n| {
                    assert_eq!(pixels.unwrap(), [12, 34, 56]);
                    assert_eq!(n, Some(33usize));
                    calls += 1;
                    replace
                });
                assert_eq!(calls, 1);
                if replace {
                    result.unwrap();
                    let file = t.files.state.join("library.mpx");
                    storage::store(&file, &fs::read(&file).unwrap()).unwrap();
                } else {
                    assert!(result.is_err());
                }
                assert!(page.preview(&visit, 0, |_, _| panic!()).is_err());
                assert!(page.metadata(&visit, 1, |_| panic!()).is_err());
            }
        });
    }
}

mod original_labels {
    use super::*;
    use crate::display::issuer::originals::{FieldGrant, Fields, OriginalsDecision};

    mod separate_labels {
        use super::*;
        use crate::display::issuer::{
            labels::{Field::*, LabelDecision, Permission},
            pictures::{PictureDecision, PictureRule},
        };

        fn request<'a>(
            trial: &'a Trial<'_>,
            issuer: &mut Issuer,
        ) -> (Pending<'a>, display::Withdrawal, LabelDecision) {
            let (request, stop, originals) = trial.request(issuer, &[1, 0], vec![]);
            let decision = originals.page;
            let permissions = decision
                .rows
                .iter()
                .enumerate()
                .map(|(i, r)| Permission {
                    track: r.track.clone(),
                    version: r.version.clone(),
                    fields: if i == 0 {
                        vec![
                            Title,
                            Album,
                            AlbumArtist,
                            AlbumArtistSpace,
                            DiscNumber,
                            Disc,
                            Composer,
                        ]
                    } else {
                        vec![]
                    },
                })
                .collect();
            let pictures = PictureDecision {
                peer: decision.peer,
                challenge: decision.challenge,
                expires: decision.expires,
                rows: decision
                    .rows
                    .into_iter()
                    .map(|r| PictureRule {
                        track: r.track,
                        version: r.version,
                        artwork: r.artwork.unwrap(),
                    })
                    .collect(),
            };
            (
                request,
                stop,
                LabelDecision {
                    pictures,
                    permissions,
                },
            )
        }

        #[test]
        fn original_keys_and_repeated_values_stay_separate() {
            let name = "音".repeat(512);
            let title = format!("title={name}");
            let album = format!("album={}", "🌒".repeat(300));
            trial(
                &[
                    FIRST,
                    &[
                        &title,
                        &album,
                        "albumartist=A",
                        "albumartist=B",
                        "album artist=A + B",
                        "discnumber=02",
                        "disc=02",
                        "comment=private",
                    ],
                ],
                |t| {
                    let mut issuer = Issuer::default();
                    let (p, _, ordinary) = t.request(&mut issuer, &[1], vec![]);
                    assert!(p.admit(ordinary.page).is_err());
                    let (p, stop, decision) = request(&t, &mut issuer);
                    let mut page = p.admit_labels(decision).unwrap();
                    let visit = page.visit().clone();
                    for _ in 0..2 {
                        page.present(&visit, 0, |v, slot, document, pixels, labels| {
                            assert!(v == &visit);
                            assert_eq!(slot, 0);
                            assert_eq!(pixels, [12, 34, 56]);
                            assert!(!document.contains("private") && !document.contains('音'));
                            assert_eq!(labels.len(), 7);
                            assert_eq!(
                                labels.iter().map(|l| l.field.key()).collect::<Vec<_>>(),
                                [
                                    "title",
                                    "album",
                                    "albumartist",
                                    "album artist",
                                    "discnumber",
                                    "disc",
                                    "composer"
                                ]
                            );
                            assert_eq!(labels[0].values, [name.as_str()]);
                            assert_eq!(labels[1].values, [&album["album=".len()..]]);
                            assert_eq!(labels[2].values, ["A", "B"]);
                            assert_eq!(labels[3].values, ["A + B"]);
                            assert_eq!(labels[4].values, ["02"]);
                            assert_eq!(labels[5].values, ["02"]);
                            assert!(labels[6].values.is_empty());
                            true
                        })
                        .unwrap();
                        page.present(&visit, 1, |_, _, _, _, labels| labels.is_empty())
                            .unwrap();
                    }
                    stop.withdraw();
                    assert!(page.present(&visit, 0, |_, _, _, _, _| panic!()).is_err());
                },
            );
        }

        #[test]
        fn admission_rejects_wrong_bindings_and_overbroad_requests() {
            trial(&[FIRST, SECOND], |t| {
                for change in 0..8 {
                    let mut issuer = Issuer::default();
                    let (p, stop, mut d) = request(&t, &mut issuer);
                    match change {
                        0 => d.permissions.swap(0, 1),
                        1 => d.permissions[0].version = "0".repeat(64),
                        2 => d.permissions[0].track = "0".repeat(32),
                        3 => d.permissions[0].fields.push(Title),
                        4 => d.permissions.truncate(1),
                        5 => d.pictures.challenge.push('x'),
                        6 => d.pictures.expires = std::time::SystemTime::UNIX_EPOCH,
                        _ => stop.withdraw(),
                    }
                    assert!(p.admit_labels(d).is_err());
                }
            });
        }

        #[test]
        fn labels_enforce_scalar_and_credit_limits_only_for_permitted_fields() {
            let too_long = format!("title={}", "a".repeat(513));
            let credit = format!("albumartist={}", "a".repeat(121));
            for invalid in [
                vec![&too_long[..]],
                vec![&credit[..]],
                vec!["title=A", "title=B"],
                vec!["disc=\u{202e}5"],
                vec!["album=\u{200b}"],
                vec!["albumartist=A"; 33],
            ] {
                trial(&[FIRST, &invalid], |t| {
                    let mut issuer = Issuer::default();
                    let (p, _, d) = request(&t, &mut issuer);
                    assert!(p.admit_labels(d).is_err());
                    let (p, _, mut d) = request(&t, &mut issuer);
                    d.permissions[0].fields.clear();
                    let mut page = p.admit_labels(d).unwrap();
                    let visit = page.visit().clone();
                    page.present(&visit, 0, |_, _, _, _, labels| labels.is_empty())
                        .unwrap();
                });
            }
        }

        #[test]
        fn stale_page_or_rejected_commit_never_delivers_again() {
            trial(&[FIRST, SECOND], |t| {
                let mut issuer = Issuer::default();
                let (p, _, d) = request(&t, &mut issuer);
                let mut old = p.admit_labels(d).unwrap();
                let past = old.visit().clone();
                let (p, _, d) = request(&t, &mut issuer);
                let mut fresh = p.admit_labels(d).unwrap();
                let active = fresh.visit().clone();
                assert!(old.present(&past, 0, |_, _, _, _, _| panic!()).is_err());
                assert!(fresh.present(&active, 0, |_, _, _, _, _| false).is_err());
                assert!(fresh.present(&active, 0, |_, _, _, _, _| panic!()).is_err());
            });
        }
    }

    const ALL: Fields = Fields {
        disc: true,
        track: true,
        catalog_number: true,
        media: true,
    };
    const FIRST: &[&str] = &[
        "title=One",
        "artist=Group",
        "edition=First",
        "version=Mono",
        "DISC=02/03",
        "TRACK=007/010",
        "CATALOGNUMBER=CT-001",
        "MEDIA=Vinyl",
        "comment=Unrelated",
    ];
    const SECOND: &[&str] = &[
        "title=Two",
        "disc=03",
        "track=008",
        "catalog_number=CT-002",
        "media=CD",
    ];

    struct Trial<'a> {
        files: Fixture,
        store: display::store::Store<'a>,
        peer: Peer,
        cutoff: Instant,
    }

    fn trial(tags: &[&[&str]], check: impl FnOnce(Trial<'_>)) {
        let files = Fixture::new();
        for (i, row) in tags.iter().enumerate() {
            files.put(&format!("{i:02}.flac"), &flac(row, true));
        }
        files.index(false, tags.len());
        let (view, visit, rows) = publisher(&files);
        let peer = attached(&files, &visit);
        let store = view
            .prepare_page(
                &visit.publication,
                rows.iter().map(|r| witness(r, Origin::Embedded)).collect(),
                || true,
                |_| Ok((1, 1, vec![12, 34, 56])),
            )
            .unwrap();
        assert_eq!(store.descriptors().len(), tags.len());
        assert!(store.descriptors().iter().all(|r| r.artwork.is_some()));
        fs::rename(&files.media, files.root.join("offline")).unwrap();
        fs::rename(files.state.join("art"), files.root.join("encoded")).unwrap();
        check(Trial {
            files,
            store,
            peer,
            cutoff: visit.deadline,
        });
    }

    impl Trial<'_> {
        fn request(
            &self,
            issuer: &mut Issuer,
            slots: &[usize],
            fields: Vec<Fields>,
        ) -> (Pending<'_>, display::Withdrawal, OriginalsDecision) {
            let (pending, stop) = issuer
                .begin(&self.store, self.peer.clone(), slots, self.cutoff)
                .unwrap();
            let rows: Vec<_> = slots
                .iter()
                .map(|&i| self.store.descriptors()[i].clone())
                .collect();
            let page = consent(&pending, &self.peer, &rows);
            let fields = fields
                .into_iter()
                .zip(&rows)
                .map(|(permit, row)| FieldGrant {
                    track: row.track.clone(),
                    version: row.version.clone(),
                    permit,
                })
                .collect();
            (pending, stop, OriginalsDecision { page, fields })
        }

        fn ordinary(&self, issuer: &mut Issuer, slot: usize) -> String {
            let (p, _, d) = self.request(issuer, &[slot], vec![]);
            let (v, mut page) = p.admit(d.page).unwrap();
            let mut document = None;
            page.metadata(&v, 0, |s| document = Some(s.to_owned()))
                .unwrap();
            document.unwrap()
        }
    }

    #[test]
    fn originals_exact_field_matrix_keeps_default_and_art_unchanged() {
        trial(&[FIRST], |t| {
            let mut issuer = Issuer::default();
            let baseline = t.ordinary(&mut issuer, 0);
            let ordinary = json::parse(&baseline).unwrap();
            assert_eq!(ordinary.get("schema").and_then(V::as_u64), Some(1));
            assert_eq!(ordinary.get("discNumber"), Some(&V::Null));
            assert_eq!(ordinary.get("trackNumber"), Some(&V::Null));
            assert_eq!(text(&ordinary, "edition"), "First");
            assert_eq!(text(&ordinary, "releaseVersion"), "Mono");
            for original in ["02/03", "007/010", "CT-001", "Vinyl", "Unrelated"] {
                assert!(!baseline.contains(original));
            }
            for mask in 0..16 {
                let permit = Fields {
                    disc: mask & 1 != 0,
                    track: mask & 2 != 0,
                    catalog_number: mask & 4 != 0,
                    media: mask & 8 != 0,
                };
                let (p, _, d) = t.request(&mut issuer, &[0], vec![permit]);
                let (visit, mut page) = p.admit_originals(d).unwrap();
                let mut reference = ordinary.clone();
                let V::Object(ref mut doc) = reference else {
                    panic!()
                };
                if permit.disc {
                    *doc.get_mut("discNumber").unwrap() = "02/03".into();
                }
                if permit.track {
                    *doc.get_mut("trackNumber").unwrap() = "007/010".into();
                }
                let mut calls = 0;
                page.metadata(&visit, 0, |s| {
                    assert_eq!(s, reference.stringify());
                    calls += 1;
                })
                .unwrap();
                page.preview(&visit, 0, |p| {
                    assert_eq!(p.unwrap(), [12, 34, 56]);
                    calls += 1;
                })
                .unwrap();
                let result = page.originals(&visit, 0, |x| {
                    assert!(permit.catalog_number || permit.media);
                    assert_eq!(x.catalog_number, permit.catalog_number.then_some("CT-001"));
                    assert_eq!(x.media, permit.media.then_some("Vinyl"));
                    calls += 1;
                });
                assert_eq!(result.is_ok(), mask & 12 != 0);
                assert_eq!(calls, 2 + usize::from(mask & 12 != 0));
            }
            assert_eq!(t.ordinary(&mut issuer, 0), baseline);
        });
    }

    #[test]
    fn originals_bind_permissions_to_visible_order_and_keep_catalog_fields_separate() {
        trial(
            &[FIRST, SECOND, &["catalog number=CT-003", "media=Digital"]],
            |t| {
                let mut issuer = Issuer::default();
                let slots = [1, 2, 0];
                let grants = vec![
                    Fields {
                        track: true,
                        catalog_number: true,
                        ..Fields::default()
                    },
                    ALL,
                    Fields {
                        disc: true,
                        media: true,
                        ..Fields::default()
                    },
                ];
                let (p, _, mut d) = t.request(&mut issuer, &slots, grants);
                // Authorize supplementary fields but explicitly narrow previews.
                d.page.rows[0].artwork = None;
                let (visit, mut page) = p.admit_originals(d).unwrap();
                let mut calls = 0;
                for (slot, (disc, track, catalog, media)) in [
                    (None, Some("008"), Some("CT-002"), None),
                    (None, None, Some("CT-003"), Some("Digital")),
                    (Some("02/03"), None, None, Some("Vinyl")),
                ]
                .into_iter()
                .enumerate()
                {
                    page.metadata(&visit, slot, |s| {
                        let doc = json::parse(s).unwrap();
                        assert_eq!(
                            text(&doc, "track"),
                            t.store.descriptors()[slots[slot]].track
                        );
                        assert_eq!(doc.get("discNumber").and_then(V::as_str), disc);
                        assert_eq!(doc.get("trackNumber").and_then(V::as_str), track);
                        assert_eq!(doc.get("art") == Some(&V::Null), slot == 0);
                        if slot < 2 {
                            assert_eq!(doc.get("edition"), Some(&V::Null));
                            assert_eq!(doc.get("releaseVersion"), Some(&V::Null));
                        }
                        assert!(!s.contains("CT-") && !s.contains("Digital"));
                        calls += 1;
                    })
                    .unwrap();
                    page.originals(&visit, slot, |x| {
                        assert_eq!(x.catalog_number, catalog);
                        assert_eq!(x.media, media);
                        calls += 1;
                    })
                    .unwrap();
                    page.preview(&visit, slot, |p| {
                        assert_eq!(p.is_some(), slot != 0);
                        calls += 1;
                    })
                    .unwrap();
                }
                assert_eq!(calls, 9);
                assert!(page.originals(&visit, 3, |_| panic!()).is_err());
            },
        );
    }

    #[test]
    fn originals_never_infer_from_canonical_or_unrelated_labels() {
        trial(
            &[
                &[
                    "discnumber=01",
                    "tracknumber=B7",
                    "edition=Legacy",
                    "version=Live",
                ],
                &[
                    "title=Track 3",
                    "disc_no=2",
                    "track_no=3",
                    "catalogue=Not approved",
                    "format=DVD",
                ],
            ],
            |t| {
                let mut issuer = Issuer::default();
                let baseline = [t.ordinary(&mut issuer, 0), t.ordinary(&mut issuer, 1)];
                let (p, _, d) = t.request(&mut issuer, &[0, 1], vec![ALL; 2]);
                let (visit, mut page) = p.admit_originals(d).unwrap();
                let mut calls = 0;
                for (i, original) in baseline.iter().enumerate() {
                    page.metadata(&visit, i, |s| {
                        assert_eq!(s, original.as_str());
                        let doc = json::parse(s).unwrap();
                        assert_eq!(
                            doc.get("discNumber").and_then(V::as_str),
                            (i == 0).then_some("01")
                        );
                        assert_eq!(
                            doc.get("trackNumber").and_then(V::as_str),
                            (i == 0).then_some("B7")
                        );
                        calls += 1;
                    })
                    .unwrap();
                    page.originals(&visit, i, |x| {
                        assert!(x.media.is_none() && x.catalog_number.is_none());
                        calls += 1;
                    })
                    .unwrap();
                }
                assert_eq!(calls, 4);
            },
        );
    }

    #[test]
    fn originals_refuse_collisions_and_bad_requested_labels_without_poisoning_defaults() {
        let long = format!("media={}", "x".repeat(121));
        for tags in [
            &["discnumber=1", "disc=2"][..],
            &["discnumber=1", "disc=1"],
            &["tracknumber=1", "track=2"],
            &["track=1", "track=1"],
            &["disc=1", "disc=2"],
            &["catalognumber=A", "catalog_number=A"],
            &["catalog_number=A", "catalog number=B"],
            &["catalog number=X", "catalog number=Y"],
            &["media=CD", "media=LP"],
            &["catalog_number=bad\u{202e}value"],
            &["media=A\u{200e}B"],
            &["catalog_number=A\u{200f}B"],
            &["disc=1\u{061c}2"],
            &["track=5\u{200f}"],
            &["media= \u{200b} "],
            &["media= "],
            &[long.as_str()],
        ] {
            trial(&[FIRST, tags], |t| {
                let mut issuer = Issuer::default();
                let baseline = t.ordinary(&mut issuer, 1);
                let (p, _, d) = t.request(&mut issuer, &[0, 1], vec![ALL; 2]);
                assert!(p.admit_originals(d).is_err());
                // The unrequested row stays on the ordinary projection.
                let (p, _, d) = t.request(&mut issuer, &[0, 1], vec![ALL, Fields::default()]);
                let (visit, mut page) = p.admit_originals(d).unwrap();
                let mut encoded = None;
                page.metadata(&visit, 1, |s| encoded = Some(s.to_owned()))
                    .unwrap();
                assert_eq!(encoded.unwrap(), baseline);
                assert!(page.originals(&visit, 1, |_| panic!()).is_err());
            });
        }
    }

    #[test]
    fn originals_keep_right_to_left_text_and_joiners() {
        trial(&[&["media=قرص\u{200b}أ", "catalog_number=א\u{200d}ב"]], |t| {
            let mut owner = Issuer::default();
            let (p, _, d) = t.request(&mut owner, &[0], vec![ALL]);
            let (visit, mut page) = p.admit_originals(d).unwrap();
            let mut called = false;
            page.originals(&visit, 0, |original| {
                assert_eq!(original.media, Some("قرص\u{200b}أ"));
                assert_eq!(original.catalog_number, Some("א\u{200d}ב"));
                called = true;
            })
            .unwrap();
            assert!(called);
        });
    }

    #[test]
    fn originals_never_consult_unapproved_siblings() {
        trial(
            &[&[
                "disc=09",
                "track=1",
                "track=2",
                "catalognumber=X",
                "catalog_number=Y",
                "media=Shellac",
            ]],
            |t| {
                let mut issuer = Issuer::default();
                let permit = Fields {
                    disc: true,
                    media: true,
                    ..Fields::default()
                };
                let (p, _, d) = t.request(&mut issuer, &[0], vec![permit]);
                let (v, mut page) = p.admit_originals(d).unwrap();
                let mut calls = 0;
                page.metadata(&v, 0, |s| {
                    let doc = json::parse(s).unwrap();
                    assert_eq!(text(&doc, "discNumber"), "09");
                    assert_eq!(doc.get("trackNumber"), Some(&V::Null));
                    calls += 1;
                })
                .unwrap();
                page.originals(&v, 0, |x| {
                    assert_eq!(x.media, Some("Shellac"));
                    assert!(x.catalog_number.is_none());
                    calls += 1;
                })
                .unwrap();
                assert_eq!(calls, 2);
            },
        );
    }

    #[test]
    fn originals_fail_closed_on_mismatched_order_scope_or_expiry() {
        trial(&[FIRST, SECOND], |t| {
            let mut issuer = Issuer::default();
            for case in 0..16 {
                let (p, stop, mut d) =
                    t.request(&mut issuer, &[1, 0], vec![ALL, Fields::default()]);
                match case {
                    0 => d.fields.clear(),
                    1 => d.fields.truncate(1),
                    2 => d.fields.push(d.fields[0].clone()),
                    3 => d.page.rows.swap(0, 1),
                    4 => d.page.peer.device.push('x'),
                    5 => d.page.peer.library.push('x'),
                    6 => d.page.peer.publication.push('x'),
                    7 => d.page.peer.generation.push('x'),
                    8 => d.page.challenge.push('x'),
                    9 => d.page.rows[0].version.push('x'),
                    10 => d.page.expires = SystemTime::UNIX_EPOCH,
                    11 => d.page.expires = SystemTime::now() + Duration::from_secs(600),
                    12 => stop.withdraw(),
                    13 => d.fields.swap(0, 1),
                    14 => d.fields[1].track.push('x'),
                    15 => d.fields[0].version.push('x'),
                    _ => unreachable!(),
                }
                assert!(p.admit_originals(d).is_err(), "invalid case {case}");
            }
            let (_, _, stale) = t.request(&mut issuer, &[0], vec![ALL]);
            let (p, _, _) = t.request(&mut issuer, &[0], vec![ALL]);
            assert!(p.admit_originals(stale).is_err());
        });
    }

    #[test]
    fn originals_limit_applies_only_to_opted_in_pages() {
        trial(&[FIRST; 17], |t| {
            let mut issuer = Issuer::default();
            let slots: Vec<_> = (0..17).collect();
            let (p, _, d) = t.request(&mut issuer, &slots, vec![ALL; 17]);
            assert!(p.admit_originals(d).is_err());
            let (p, _, d) = t.request(&mut issuer, &slots, vec![]);
            assert!(p.admit(d.page).is_ok());
            let (p, _, d) = t.request(&mut issuer, &slots[..16], vec![ALL; 16]);
            let (v, mut page) = p.admit_originals(d).unwrap();
            let mut called = false;
            page.originals(&v, 15, |x| {
                called = true;
                assert_eq!(x.catalog_number, Some("CT-001"));
            })
            .unwrap();
            assert!(called);
        });
    }

    #[test]
    fn originals_retire_on_narrowing_withdrawal_replacement_and_drop() {
        trial(&[FIRST, SECOND], |t| {
            let mut issuer = Issuer::default();
            let (p, old_stop, d) = t.request(&mut issuer, &[0], vec![ALL]);
            let (old, mut first) = p.admit_originals(d).unwrap();
            let mut reads = 0;
            first.originals(&old, 0, |_| reads += 1).unwrap();
            let narrow = Fields {
                media: true,
                ..Fields::default()
            };
            let (p, stop, d) = t.request(&mut issuer, &[0], vec![narrow]);
            let (v, mut second) = p.admit_originals(d).unwrap();
            assert!(first.originals(&old, 0, |_| panic!()).is_err());
            assert!(first.metadata(&old, 0, |_| panic!()).is_err());
            assert!(first.preview(&old, 0, |_| panic!()).is_err());
            assert!(second.originals(&old, 0, |_| panic!()).is_err());
            old_stop.withdraw();
            second
                .originals(&v, 0, |x| {
                    assert_eq!(x.media, Some("Vinyl"));
                    assert!(x.catalog_number.is_none());
                    reads += 1;
                })
                .unwrap();
            second
                .metadata(&v, 0, |s| {
                    let doc = json::parse(s).unwrap();
                    assert_eq!(doc.get("discNumber"), Some(&V::Null));
                    assert_eq!(doc.get("trackNumber"), Some(&V::Null));
                    reads += 1;
                })
                .unwrap();
            assert_eq!(reads, 3);
            stop.withdraw();
            assert!(second.originals(&v, 0, |_| panic!()).is_err());
            let (p, _, d) = t.request(&mut issuer, &[0], vec![ALL]);
            let (v, mut page) = p.admit_originals(d).unwrap();
            drop(issuer);
            assert!(page.originals(&v, 0, |_| panic!()).is_err());
            let mut fresh = Issuer::default();
            let (p, _, d) = t.request(&mut fresh, &[1], vec![ALL]);
            let (v, mut last) = p.admit_originals(d).unwrap();
            let file = t.files.state.join("library.mpx");
            storage::store(&file, &fs::read(&file).unwrap()).unwrap();
            assert!(last.originals(&v, 0, |_| panic!()).is_err());
            assert!(last.metadata(&v, 0, |_| panic!()).is_err());
            assert!(last.preview(&v, 0, |_| panic!()).is_err());
        });
    }
}

#[test]
fn withdrawn_display_ignores_later_catalog_outages() {
    let f = Fixture::new();
    f.put("sample.flac", &flac(&["artist=One"], true));
    f.index(false, 1);
    let (view, visit, mut rows) = publisher(&f);
    rows[0].artwork = Some(cover(Origin::Embedded));
    let (mut page, stop) = view.approve(visit.clone(), rows.clone()).unwrap();
    let mut live = visit.clone();
    live.visit = "visit-2".into();
    let (mut current, _) = view.approve(live.clone(), rows).unwrap();
    page.metadata(&visit, 0, |_| ()).unwrap();
    stop.withdraw();

    let inactive = f.root.join("inactive");
    fs::rename(&f.state, &inactive).unwrap();
    // An active page must still check the publication. Its first failure
    // retires the visit, even if the mount comes straight back.
    assert_eq!(current.metadata(&live, 0, |_| panic!()), Err(storage::IO));
    assert_eq!(page.metadata(&visit, 0, |_| panic!()), Err(storage::CHANGED));
    assert_eq!(
        page.preview(&visit, 0, |_, _| panic!(), |_| panic!()),
        Err(storage::CHANGED)
    );
    fs::rename(&inactive, &f.state).unwrap();
    assert_eq!(current.metadata(&live, 0, |_| panic!()), Err(storage::CHANGED));
    assert_eq!(page.metadata(&visit, 0, |_| panic!()), Err(storage::CHANGED));
}

mod gallery {
    use super::*;
    use display::issuer::{
        album::Member,
        gallery::{Association, GalleryDecision, Nomination},
        originals::{FieldGrant, Fields},
    };

    fn trial(count: usize, check: impl FnOnce(AlbumTrial<'_>)) {
        let mut tags = Vec::new();
        for row in 1..=count {
            tags.extend([
                (row, "catalog number=CT-010"),
                (row, "media=قرص"),
                (row, "discnumber="),
                (row, "disc=01"),
            ]);
        }
        // The last recording genuinely lacks a front.
        album_trial(count, count, &tags, None, check);
    }

    fn request<'a>(
        t: &'a AlbumTrial<'_>,
        issuer: &mut Issuer,
    ) -> (Pending<'a>, display::Withdrawal, GalleryDecision) {
        let (pending, stop, album) = t.request(issuer, &[2, 0, 1], vec![group(7, 1)]);
        let fields = album
            .page
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| FieldGrant {
                track: row.track.clone(),
                version: row.version.clone(),
                permit: Fields {
                    disc: i == 0,
                    catalog_number: i == 1,
                    media: i == 2,
                    ..Fields::default()
                },
            })
            .collect();
        let descriptors = t.store.descriptors();
        let association = if descriptors.len() <= 16 {
            Association::Albums(album.groups)
        } else {
            Association::Edition {
                records: descriptors
                    .iter()
                    .rev()
                    .map(|row| Member {
                        track: row.track.clone(),
                        version: row.version.clone(),
                        cover: row.artwork.as_ref().map(|a| (a.origin, a.source.clone())),
                    })
                    .collect(),
                representative: 1,
            }
        };
        (
            pending,
            stop,
            GalleryDecision {
                page: album.page,
                fields,
                association,
            },
        )
    }

    #[test]
    fn one_decision_binds_order_pixels_nomination_and_permitted_labels() {
        for count in [3, 22] {
            trial(count, |t| {
                fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
                fs::rename(t.files.state.join("art"), t.files.root.join("images")).unwrap();
                let mut issuer = Issuer::default();
                let (p, _, d) = request(&t, &mut issuer);
                let mut page = p.admit_gallery(d).unwrap();
                let key = page.visit().clone();
                let mut calls = 0;
                for _ in 0..2 {
                    for (i, slot) in [2, 0, 1].into_iter().enumerate() {
                        page.present(&key, i, |row| {
                            assert!(row.visit == &key);
                            assert_eq!(row.slot, i);
                            let doc = json::parse(row.document).unwrap();
                            let expected = &t.store.descriptors()[slot];
                            assert_eq!(text(&doc, "track"), expected.track);
                            assert_eq!(text(&doc, "version"), expected.version);
                            assert_eq!(
                                doc.get("discNumber").unwrap().as_str(),
                                (i == 0).then_some("01")
                            );
                            assert_eq!(
                                row.pixels,
                                expected.artwork.as_ref().map(|_| &[12, 34, 56][..])
                            );
                            assert_eq!(doc.get("art") == Some(&V::Null), row.pixels.is_none());
                            let proof = if count == 3 {
                                Nomination::Mask(7)
                            } else {
                                Nomination::Members(count)
                            };
                            assert_eq!(row.nomination, (i == 1).then_some(proof));
                            assert_eq!(row.originals.is_some(), i != 0);
                            if let Some(extra) = row.originals {
                                assert_eq!(extra.catalog_number, (i == 1).then_some("CT-010"));
                                assert_eq!(extra.media, (i == 2).then_some("قرص"));
                            }
                            calls += 1;
                            true
                        })
                        .unwrap();
                    }
                }
                assert_eq!(calls, 6);
            });
        }
    }

    #[test]
    fn field_table_and_page_cannot_be_substituted() {
        for count in [3, 22] {
            trial(count, |t| {
                let mut issuer = Issuer::default();
                for fault in 0..11 {
                    let (pending, stop, mut d) = request(&t, &mut issuer);
                    match fault {
                        0 => d.fields.swap(0, 2),
                        1 => d.fields[1].version = "0".repeat(64),
                        2 => {
                            d.fields.pop();
                        }
                        3 => d.fields.push(d.fields[1].clone()),
                        4 => d.page.peer.device.push('x'),
                        5 => d.page.peer.generation = "0".repeat(64),
                        6 => d.page.expires = SystemTime::UNIX_EPOCH,
                        7 => d.page.rows[1].artwork.as_mut().unwrap().source = "0".repeat(64),
                        8 => {
                            d.page.rows.swap(0, 2);
                            d.fields.swap(0, 2);
                        }
                        9 => stop.withdraw(),
                        _ => d.page.peer.publication = "0".repeat(64),
                    }
                    assert!(pending.admit_gallery(d).is_err(), "fault {fault}");
                }
                let (_, _, old) = request(&t, &mut issuer);
                let (next, _, _) = request(&t, &mut issuer);
                assert!(next.admit_gallery(old).is_err(), "challenge replay");
            });
        }
    }

    #[test]
    fn membership_proof_cannot_be_replaced_by_a_count_or_mask() {
        trial(22, |t| {
            let mut issuer = Issuer::default();
            for fault in 0..4 {
                let (p, _, mut d) = request(&t, &mut issuer);
                let Association::Edition {
                    ref mut records, ..
                } = d.association
                else {
                    panic!()
                };
                // The last recording in the catalog is hidden from this
                // visible page. Same count and same visible rows in 0..3.
                match fault {
                    0 => records[0].version = "0".repeat(64),
                    1 => records[0].cover = Some((Origin::Embedded, sha256(PNG))),
                    2 => records[0] = records[1].clone(),
                    _ => {
                        records.pop();
                    }
                }
                assert!(p.admit_gallery(d).is_err(), "roster fault {fault}");
            }
            let (p, _, mut d) = request(&t, &mut issuer);
            d.association = Association::Albums(vec![group(7, 1)]);
            let mut page = p.admit_gallery(d).unwrap();
            let key = page.visit().clone();
            page.present(&key, 1, |row| {
                assert!(row.pixels.is_some() && row.nomination.is_none());
                true
            })
            .unwrap();
        });
        trial(3, |t| {
            let mut issuer = Issuer::default();
            let (p, _, mut d) = request(&t, &mut issuer);
            d.association = Association::Albums(vec![group(7, 1), group(4, 2)]);
            assert!(p.admit_gallery(d).is_err(), "overlapping masks");
        });
    }

    #[test]
    fn narrowed_rows_and_missing_fields_do_not_borrow_authority() {
        album_trial(3, 3, &[], FRONT, |t| {
            let mut issuer = Issuer::default();
            for recordings_only in [false, true] {
                let (p, _, mut d) = request(&t, &mut issuer);
                if recordings_only {
                    d.association = Association::Recordings;
                } else {
                    d.page.rows[0].artwork = None;
                }
                let mut page = p.admit_gallery(d).unwrap();
                let key = page.visit().clone();
                for i in [1, 0] {
                    page.present(&key, i, |row| {
                        assert_eq!(row.pixels.is_some(), recordings_only || i == 1);
                        assert!(row.nomination.is_none());
                        if i == 1 {
                            let extra = row.originals.unwrap();
                            assert!(extra.catalog_number.is_none() && extra.media.is_none());
                        } else {
                            assert!(row.originals.is_none());
                        }
                        true
                    })
                    .unwrap();
                }
            }
        });
    }

    #[test]
    fn ambiguous_requested_alias_refuses_the_entire_page() {
        album_trial(3, 3, &[(3, "disc=1")], FRONT, |t| {
            let mut issuer = Issuer::default();
            let (p, _, mut d) = request(&t, &mut issuer);
            d.association = Association::Recordings;
            assert!(p.admit_gallery(d).is_err());
        });
    }

    #[test]
    fn replacement_fences_stale_work_and_failure_retires_current_page() {
        for count in [3, 22] {
            trial(count, |t| {
                let mut issuer = Issuer::default();
                let (p, _, d) = request(&t, &mut issuer);
                let mut old = p.admit_gallery(d).unwrap();
                let stale = old.visit().clone();
                old.present(&stale, 1, |_| true).unwrap();
                for stop_reason in 0..4 {
                    let (p, stop, d) = request(&t, &mut issuer);
                    let mut page = p.admit_gallery(d).unwrap();
                    let live = page.visit().clone();
                    assert!(old.present(&stale, 1, |_| panic!()).is_err());
                    assert!(page.present(&stale, 1, |_| panic!()).is_err());
                    page.present(&live, 1, |_| true).unwrap();
                    match stop_reason {
                        0 => assert!(page.present(&live, 1, |_| false).is_err()),
                        1 => assert!(page.present(&live, usize::MAX, |_| panic!()).is_err()),
                        2 => stop.withdraw(),
                        _ => drop(std::mem::take(&mut issuer)),
                    }
                    assert!(page
                        .present(&live, 1, |_| panic!("retired commit"))
                        .is_err());
                }
            });
        }
    }

    #[test]
    fn warm_page_cannot_revive_after_publication_loss() {
        trial(3, |t| {
            let mut issuer = Issuer::default();
            let (p, _, d) = request(&t, &mut issuer);
            let mut page = p.admit_gallery(d).unwrap();
            let live = page.visit().clone();
            page.present(&live, 1, |_| true).unwrap();
            let detached = t.files.root.join("detached");
            fs::rename(&t.files.state, &detached).unwrap();
            assert!(page.present(&live, 1, |_| panic!()).is_err());
            fs::rename(&detached, &t.files.state).unwrap();
            assert!(page.present(&live, 1, |_| panic!()).is_err());
        });
    }
}

mod pictures {
    use super::*;
    use display::issuer::pictures::{PictureDecision, PictureRule};

    // Independent fixture rules. Identical source and raster, different
    // row provenance. The optional final external cover is always explicit.
    fn request<'a>(
        t: &'a AlbumTrial<'_>,
        issuer: &mut Issuer,
        slots: &[usize],
        external: Option<usize>,
    ) -> (Pending<'a>, display::Withdrawal, PictureDecision) {
        let (p, stop) = issuer
            .begin(&t.store, t.peer.clone(), slots, t.cutoff)
            .unwrap();
        let d = PictureDecision {
            peer: t.peer.clone(),
            challenge: p.challenge().to_owned(),
            expires: SystemTime::now() + Duration::from_secs(30),
            rows: slots
                .iter()
                .map(|&slot| {
                    let row = &t.store.descriptors()[slot];
                    let origin = if external == Some(slot) {
                        Origin::External
                    } else {
                        Origin::Embedded
                    };
                    PictureRule {
                        track: row.track.clone(),
                        version: row.version.clone(),
                        artwork: cover(origin),
                    }
                })
                .collect(),
        };
        (p, stop, d)
    }

    #[test]
    fn exact_pictures_withhold_even_valid_labels_and_preserve_full_policy() {
        let edits = [
            (1, "title=One"),
            (1, "title=Two"),
            (1, "composer=Private"),
            (2, "title=Separate"),
            (2, "performer=Private"),
            (2, "media=Medium"),
            (2, "catalog_number=CT-01"),
        ];
        album_trial(2, 2, &edits, Some((Origin::External, PNG)), |t| {
            fs::rename(&t.files.media, t.files.root.join("offline")).unwrap();
            fs::rename(t.files.state.join("art"), t.files.root.join("images")).unwrap();
            let mut issuer = Issuer::default();
            let (p, _, full) = t.request(&mut issuer, &[0], vec![]);
            let prior = p.challenge().to_owned();
            assert!(
                p.admit(full.page).is_err(),
                "ordinary policy must still reject ambiguity"
            );
            let (p, _, mut stale) = request(&t, &mut issuer, &[0], None);
            stale.challenge = prior;
            assert!(
                p.admit_pictures(stale).is_err(),
                "ordinary challenge must not authorize pictures"
            );

            let (p, _, d) = request(&t, &mut issuer, &[1, 0], Some(1));
            let mut page = p.admit_pictures(d).unwrap();
            let visit = page.visit().clone();
            let mut calls = 0;
            for _ in 0..2 {
                for (i, slot) in [1, 0].into_iter().enumerate() {
                    page.present(&visit, i, |key, ordinal, bytes, rgb| {
                        assert!(key == &visit);
                        assert_eq!(ordinal, i);
                        let expected = &t.store.descriptors()[slot];
                        let doc = json::parse(bytes).unwrap();
                        assert_eq!(text(&doc, "track"), expected.track);
                        assert_eq!(text(&doc, "version"), expected.version);
                        for name in [
                            "title",
                            "album",
                            "edition",
                            "releaseVersion",
                            "date",
                            "year",
                            "originalDate",
                            "discNumber",
                            "trackNumber",
                        ] {
                            assert_eq!(doc.get(name), Some(&V::Null), "disclosed {name}");
                        }
                        assert_eq!(doc.get("credits"), Some(&V::Array(vec![])));
                        let absent = ["artist", "albumArtist", "performer", "composer", "arranger"];
                        assert_eq!(
                            doc.get("unavailable"),
                            Some(&V::Array(absent.map(V::from).into()))
                        );
                        assert!(doc.get("media").is_none() && doc.get("catalogNumber").is_none());
                        let art = doc.get("art").unwrap();
                        assert_eq!(text(art, "source"), sha256(PNG));
                        assert_eq!(
                            text(art, "origin"),
                            if i == 0 { "external" } else { "embedded" }
                        );
                        assert_eq!(text(art, "revision"), sha256(rgb));
                        assert_eq!(rgb, [12, 34, 56]);
                        calls += 1;
                        true
                    })
                    .unwrap();
                }
            }
            assert_eq!(calls, 4);
            let (p, _, full) = t.request(&mut issuer, &[1], vec![]);
            let (current, mut labels) = p.admit(full.page).unwrap();
            labels
                .metadata(&current, 0, |bytes| {
                    assert_eq!(text(&json::parse(bytes).unwrap(), "title"), "Separate");
                })
                .unwrap();
            assert!(page.present(&visit, 0, |_, _, _, _| panic!()).is_err());
        });
    }

    #[test]
    fn missing_front_and_wrong_exact_grants_refuse_the_whole_page() {
        album_trial(3, 3, &[], None, |t| {
            let mut issuer = Issuer::default();
            let (p, _, d) = request(&t, &mut issuer, &[0, 2], None);
            assert!(p.admit_pictures(d).is_err(), "missing prepared front");
            for fault in 0..13 {
                let (p, stop, mut d) = request(&t, &mut issuer, &[1, 0], None);
                match fault {
                    0 => d.rows[1].artwork.origin = Origin::External,
                    1 => d.rows[1].artwork.source = "0".repeat(64),
                    2 => d.rows[1].artwork.revision = "0".repeat(64),
                    3 => d.rows[1].artwork.width = 2,
                    4 => d.rows[0].version = "0".repeat(64),
                    5 => d.rows.swap(0, 1),
                    6 => d.peer.publication = "0".repeat(64),
                    7 => d.peer.device.push('x'),
                    8 => d.peer.generation = "0".repeat(64),
                    9 => d.peer.library.push('x'),
                    10 => d.expires = SystemTime::UNIX_EPOCH,
                    11 => stop.withdraw(),
                    _ => {
                        d.rows.pop();
                    }
                }
                assert!(p.admit_pictures(d).is_err(), "picture fault {fault}");
            }
        });
    }

    #[test]
    fn page_bound_and_ambiguous_credits_are_independent() {
        album_trial(17, 17, &[(1, "album_artist=Other")], FRONT, |t| {
            let mut issuer = Issuer::default();
            let (p, _, full) = t.request(&mut issuer, &[0], vec![]);
            assert!(p.admit(full.page).is_err());
            let slots: Vec<_> = (0..17).rev().collect();
            let (p, _, d) = request(&t, &mut issuer, &slots, None);
            assert!(p.admit_pictures(d).is_err(), "seventeenth picture");
            let (p, _, d) = request(&t, &mut issuer, &slots[1..], None);
            let mut page = p.admit_pictures(d).unwrap();
            let v = page.visit().clone();
            page.present(&v, 15, |_, i, _, bytes| i == 15 && bytes == [12, 34, 56])
                .unwrap();
        });
    }

    #[test]
    fn live_failures_are_terminal_and_old_calls_do_not_retire_the_successor() {
        album_trial(2, 2, &[], FRONT, |t| {
            let mut issuer = Issuer::default();
            let (p, _, d) = request(&t, &mut issuer, &[0], None);
            let mut old = p.admit_pictures(d).unwrap();
            let stale = old.visit().clone();
            old.present(&stale, 0, |_, _, _, _| true).unwrap();
            for fault in 0..5 {
                let (p, stop, d) = request(&t, &mut issuer, &[1, 0], None);
                let mut page = p.admit_pictures(d).unwrap();
                let v = page.visit().clone();
                assert!(old.present(&stale, 0, |_, _, _, _| panic!()).is_err());
                assert!(page.present(&stale, 0, |_, _, _, _| panic!()).is_err());
                page.present(&v, 0, |_, _, _, _| true).unwrap();
                match fault {
                    0 => assert!(page.present(&v, 0, |_, _, _, _| false).is_err()),
                    1 => assert!(page.present(&v, 2, |_, _, _, _| panic!()).is_err()),
                    2 => stop.withdraw(),
                    3 => drop(std::mem::take(&mut issuer)),
                    _ => {
                        let offline = t.files.root.join("retired");
                        fs::rename(&t.files.state, &offline).unwrap();
                        assert!(page.present(&v, 0, |_, _, _, _| panic!()).is_err());
                        fs::rename(&offline, &t.files.state).unwrap();
                    }
                }
                for i in 0..2 {
                    assert!(page
                        .present(&v, i, |_, _, _, _| panic!("late picture"))
                        .is_err());
                }
            }
        });
    }
}

mod attachment {
    use super::*;
    use crate::display::attachment::{
        self as optin, Cover, DisclosurePlan, Inspect, Intent, Preparation, Recording, Refusal,
        Rule,
    };
    use crate::display::attachment::{Action, Attachment, Channel, Digest};
    use crate::display::issuer::{Issuer, Peer};
    use crate::display::{Origin, Publication, Visit, Withdrawal};
    use std::cell::Cell;
    use std::time::{Duration, Instant, SystemTime};

    const IMAGE: &[u8] = PNG;
    const PIXEL: &[u8; 3] = &[5, 7, 11];

    fn raw(s: &str) -> Digest {
        std::array::from_fn(|n| u8::from_str_radix(&s[2 * n..2 * n + 2], 16).unwrap())
    }
    fn digest(bytes: &[u8]) -> Digest {
        raw(&sha256(bytes))
    }

    // Actual PCM container, 441 silent mono samples, embedded RIFF metadata.
    fn wav(title: &str) -> Vec<u8> {
        fn chunk(tag: &[u8; 4], content: &[u8]) -> Vec<u8> {
            let mut bytes = tag.to_vec();
            bytes.extend((content.len() as u32).to_le_bytes());
            bytes.extend(content);
            if bytes.len() % 2 != 0 {
                bytes.push(0);
            }
            bytes
        }
        let mut format = Vec::new();
        format.extend(1u16.to_le_bytes());
        format.extend(1u16.to_le_bytes());
        format.extend(44100u32.to_le_bytes());
        format.extend(88200u32.to_le_bytes());
        format.extend(2u16.to_le_bytes());
        format.extend(16u16.to_le_bytes());
        let mut info = b"INFO".to_vec();
        info.extend(chunk(b"INAM", title.as_bytes()));
        info.extend(chunk(b"IART", b"Band"));
        info.extend(chunk(b"IALB", b"One"));
        let mut body = b"WAVE".to_vec();
        body.extend(chunk(b"fmt ", &format));
        body.extend(chunk(b"LIST", &info));
        body.extend(chunk(b"data", &[0u8; 882]));
        chunk(b"RIFF", &body)
    }

    struct Decline {
        bound: Attachment,
        attempts: Vec<Vec<u8>>,
        challenges: Vec<String>,
        cleared: usize,
        resets: usize,
    }

    impl Decline {
        fn new(a: &Attachment) -> Self {
            Self {
                bound: a.clone(),
                attempts: vec![],
                challenges: vec![],
                cleared: 0,
                resets: 0,
            }
        }
    }
    impl Channel for Decline {
        fn reset(&mut self) {
            self.resets += 1;
        }
        fn current(&self) -> Option<&Attachment> {
            Some(&self.bound)
        }
        fn authorize(&mut self, b: &[u8], statement: &[u8], _: Withdrawal) -> Option<Digest> {
            assert_eq!(b.len(), 180);
            assert_eq!(&b[..4], b"MPXB");
            assert_eq!(&statement[21..53], &b[4..36]);
            let nonce = std::str::from_utf8(&b[4..36]).unwrap().to_owned();
            assert!(!self.challenges.contains(&nonce));
            self.challenges.push(nonce);
            self.attempts.push(statement.to_vec());
            None
        }
        fn stage(&mut self, _: &Visit, _: &[u8]) -> bool {
            panic!("payload before approval")
        }
        fn flush(&mut self, _: &Visit) -> bool {
            panic!("flush before approval")
        }
        fn action(&mut self, _: usize) -> Action {
            panic!("control before approval")
        }
        fn clear(&mut self, _: &str) {
            self.cleared += 1;
        }
    }

    struct Context {
        _files: Fixture,
        publication: Publication,
        inspection: Preparation,
        policy: DisclosurePlan,
        visible: Vec<Recording>,
    }
    fn projected(
        files: Fixture,
        pub_id: String,
        gen: String,
        keys: Vec<Recording>,
        origin: Origin,
        images: bool,
    ) -> Context {
        let publication = Publication::open(&files.state, &pub_id).unwrap();
        let peer = Peer {
            device: "phone".into(),
            library: "demo".into(),
            publication: pub_id,
            generation: gen,
        };
        let attachment = Attachment {
            peer: peer.clone(),
            server: digest(b"fixture server"),
            device: digest(b"fixture device"),
            server_key: digest(b"publisher key"),
            device_key: digest(b"device key"),
            operator: digest(b"fixture independent operator"),
            epoch: digest(b"fixture epoch"),
        };
        let inspection = Preparation {
            library: "demo".into(),
            publication: peer.publication,
            generation: peer.generation,
            rows: keys
                .iter()
                .map(|key| Inspect {
                    recording: key.clone(),
                    schema1: !images,
                    verify_edition: !images,
                    cover: Some(Cover {
                        origin,
                        source: sha256(IMAGE),
                    }),
                })
                .collect(),
        };
        let visible: Vec<_> = keys.into_iter().rev().collect();
        let issued = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 1;
        let policy = DisclosurePlan {
            attachment,
            issued,
            expires: issued + 60,
            cutoff: Instant::now() + Duration::from_secs(50),
            rows: visible
                .iter()
                .enumerate()
                .map(|(i, key)| {
                    let cover = Cover {
                        origin,
                        source: sha256(IMAGE),
                    };
                    let intent = if images {
                        Intent::Picture(cover)
                    } else {
                        Intent::Schema1 {
                            cover: Some(cover),
                            members: if i == 0 { 3 } else { 0 },
                        }
                    };
                    Rule {
                        recording: key.clone(),
                        intent,
                    }
                })
                .collect(),
        };
        Context {
            _files: files,
            publication,
            inspection,
            policy,
            visible,
        }
    }

    fn scan_wave(images: bool, long: bool) -> Context {
        let files = Fixture::new();
        let long_title = "Z".repeat(121);
        files.put("01.wav", &wav("Alpha"));
        files.put("02.wav", &wav(if long { &long_title } else { "Beta" }));
        files.put("cover.png", IMAGE);
        let db = files.index(false, 2);
        let gen = db.catalog_generation().unwrap();
        let pub_id = sha256(&fs::read(files.state.join("library.mpx")).unwrap());
        let keys = items(&search(&db, ""))
            .iter()
            .map(|item| Recording {
                track: text(item, "id").to_owned(),
                version: text(item, "version").to_owned(),
            })
            .collect();
        drop(db);
        fs::rename(&files.media, files.root.join("detached")).unwrap();
        projected(files, pub_id, gen, keys, Origin::External, images)
    }
    fn decode(b: &[u8]) -> Result<(usize, usize, Vec<u8>)> {
        assert_eq!(b, IMAGE);
        Ok((1, 1, PIXEL.to_vec()))
    }

    #[test]
    fn scanned_pcm_and_missing_permissions() {
        let t = scan_wave(false, false);
        let mut issuer = Issuer::default();
        let mut observer = Decline::new(&t.policy.attachment);
        for i in 0..16 {
            let mut inspection = t.inspection.clone();
            let mut policy = t.policy.clone();
            let mut visible = t.visible.clone();
            match i {
                0..=2 => {}
                3 => inspection.rows[0].schema1 = false,
                4 => inspection.rows[0].verify_edition = false,
                5 => inspection.rows[1].cover = None,
                6 => inspection.rows[0].cover.as_mut().unwrap().origin = Origin::Embedded,
                7 => inspection.rows[1].recording.version = "0".repeat(64),
                8 => inspection.publication = "0".repeat(64),
                9 => visible.reverse(),
                14 => {
                    // A reversed pair can also fail the duplicate check.
                    // Isolate the visible version with order left unchanged.
                    visible[1].version = "0".repeat(64);
                    assert_ne!(visible[1].version, t.visible[1].version);
                }
                10 => {
                    policy.rows[0].intent = Intent::Picture(Cover {
                        origin: Origin::External,
                        source: sha256(IMAGE),
                    })
                }
                11 => policy.attachment.peer.device.push('x'),
                12 => policy.expires = policy.issued + 301,
                13 => policy.rows[1].recording.track = policy.rows[0].recording.track.clone(),
                _ => policy.cutoff = Instant::now(),
            }
            let local = (i != 0).then_some(&inspection);
            let requested = (i != 1).then_some(&policy);
            let err = optin::publish(
                &mut issuer,
                &t.publication,
                &visible,
                local,
                requested,
                || i != 2,
                |_| panic!("unexpected decode {i}"),
                &mut observer,
            );
            assert_eq!(observer.resets, i + 1, "prior view not reset");
            assert!(
                matches!(err, Err(Refusal::Mismatch | Refusal::Disabled)),
                "policy {i}"
            );
            assert!(observer.attempts.is_empty());
        }
        let mut count = 0;
        assert_eq!(
            optin::publish(
                &mut issuer,
                &t.publication,
                &t.visible,
                Some(&t.inspection),
                Some(&t.policy),
                || true,
                |b| {
                    count += 1;
                    decode(b)
                },
                &mut observer
            ),
            Err(Refusal::Visit)
        );
        assert_eq!(count, 1);
        assert_eq!(observer.attempts.len(), 1);
        assert_eq!(observer.attempts[0].len(), 740);
    }

    #[test]
    fn withholding_never_uses_a_cached_source_or_fabricates_a_downgrade() {
        let mut t = scan_wave(false, true);
        let mut issuer = Issuer::default();
        let mut observer = Decline::new(&t.policy.attachment);
        let mut request = |c: &Context, slot: &mut Decline| {
            optin::publish(
                &mut issuer,
                &c.publication,
                &c.visible,
                Some(&c.inspection),
                Some(&c.policy),
                || true,
                decode,
                slot,
            )
        };
        assert_eq!(request(&t, &mut observer), Err(Refusal::Projection));
        assert!(observer.attempts.is_empty());
        for row in &mut t.policy.rows {
            row.intent = Intent::Picture(Cover {
                origin: Origin::External,
                source: sha256(IMAGE),
            });
        }
        for row in &mut t.inspection.rows {
            row.schema1 = false;
            row.verify_edition = false;
        }
        assert_eq!(request(&t, &mut observer), Err(Refusal::Visit));
        assert_eq!(observer.attempts.len(), 1);

        let mut text = scan_wave(false, false);
        for row in &mut text.policy.rows {
            row.intent = Intent::Schema1 {
                cover: None,
                members: 0,
            };
        }
        let mut observer = Decline::new(&text.policy.attachment);
        assert_eq!(
            optin::publish(
                &mut issuer,
                &text.publication,
                &text.visible,
                Some(&text.inspection),
                Some(&text.policy),
                || true,
                |_| panic!("text-only decode"),
                &mut observer
            ),
            Err(Refusal::Visit)
        );
        assert_eq!(observer.attempts.len(), 1);
        assert_eq!(observer.attempts[0].len(), 672);
    }

    #[test]
    fn missing_raster_and_preparation_withdrawal_are_terminal() {
        let t = scan_wave(true, false);
        for case in 0..3 {
            let mut observer = Decline::new(&t.policy.attachment);
            let active = Cell::new(true);
            let mut policy = t.policy.clone();
            let mut inspection = t.inspection.clone();
            if case == 2 {
                if let Intent::Picture(c) = &mut policy.rows[0].intent {
                    c.source = "a".repeat(64);
                }
                inspection.rows[1].cover.as_mut().unwrap().source = "a".repeat(64);
            }
            let outcome = optin::publish(
                &mut Issuer::default(),
                &t.publication,
                &t.visible,
                Some(&inspection),
                Some(&policy),
                || active.get(),
                |b| match case {
                    0 => Err("fixture"),
                    1 => {
                        active.set(false);
                        decode(b)
                    }
                    _ => panic!("decoded an unapproved source"),
                },
                &mut observer,
            );
            assert!(matches!(outcome, Err(Refusal::Source | Refusal::Disabled)));
            assert!(observer.attempts.is_empty());
        }
    }

    // Generated rows only. The real host must independently verify both approvals.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Outcome {
        Complete,
        Refuse,
        Wrong,
        Lose,
        Revoke,
        Cancel,
        Partial,
        FailedStage,
        FailedFlush,
        Stale,
        Extra,
        WithdrawFinal,
    }
    struct Memory {
        bound: Attachment,
        pass: Outcome,
        stop: Option<Withdrawal>,
        accepted: usize,
        pending: Option<Vec<u8>>,
        trace: Vec<Vec<u8>>,
        staged: usize,
        calls: std::rc::Rc<Cell<usize>>,
        lose_on: usize,
        authorizing: usize,
        nonce: String,
        clears: usize,
    }
    impl Memory {
        fn new(t: &Context, pass: Outcome) -> Self {
            Self {
                bound: t.policy.attachment.clone(),
                pass,
                stop: None,
                accepted: 0,
                pending: None,
                trace: vec![],
                staged: 0,
                calls: std::rc::Rc::new(Cell::new(0)),
                lose_on: 0,
                authorizing: 0,
                nonce: String::new(),
                clears: 0,
            }
        }
    }
    impl Channel for Memory {
        fn reset(&mut self) {
            self.pending = None;
            if let Some(stop) = self.stop.take() {
                stop.withdraw()
            }
        }
        fn current(&self) -> Option<&Attachment> {
            let n = self.calls.get() + 1;
            self.calls.set(n);
            (n != self.lose_on).then_some(&self.bound)
        }
        fn authorize(&mut self, b: &[u8], p: &[u8], stop: Withdrawal) -> Option<Digest> {
            assert!(self.stop.is_none() && self.pending.is_none());
            self.authorizing = self.calls.get();
            self.accepted += 1;
            assert_eq!(b.len(), 180);
            assert_eq!(&b[..4], b"MPXB");
            assert_eq!(&p[..21], b"MPX/display/origin/1\0");
            assert_eq!(&p[21..69], &b[4..52]);
            assert_eq!(&p[69..133], &b[52..116]);
            assert_eq!(&p[133..165], &self.bound.operator);
            assert_eq!(&p[165..197], &b[148..180]);
            assert_eq!(&p[165..197], &self.bound.epoch);
            let n = std::str::from_utf8(&b[4..36]).unwrap();
            assert_ne!(self.nonce, n);
            self.nonce = n.to_owned();
            self.stop = Some(stop.clone());
            match self.pass {
                Outcome::Refuse => return None,
                Outcome::Wrong => return Some(digest(p)),
                Outcome::Lose => self.bound.epoch = [0; 32],
                Outcome::Revoke => stop.withdraw(),
                _ => {}
            }
            Some(digest(b))
        }
        fn stage(&mut self, v: &Visit, frame: &[u8]) -> bool {
            assert_eq!(self.nonce, v.visit);
            self.staged += 1;
            assert!(self.pending.replace(frame.to_vec()).is_none());
            self.pass != Outcome::FailedStage
        }
        fn flush(&mut self, v: &Visit) -> bool {
            assert_eq!(self.nonce, v.visit);
            if self.pass == Outcome::FailedFlush {
                return false;
            }
            let frame = self.pending.take().unwrap();
            if self.trace.is_empty() {
                assert_eq!(&frame[..8], b"MPXT\x01\x02\0\0");
                assert_eq!(frame.len(), 136 + 2 * 164);
            } else {
                assert_eq!(&frame[..5], b"MPXD\x01");
                assert_eq!(&frame[16..48], v.visit.as_bytes());
                if frame[5] == 1 {
                    assert_eq!(frame[6] as usize, self.trace.len() - 1);
                    assert_eq!(&frame[frame.len() - 3..], PIXEL);
                } else {
                    assert_eq!(frame[5], 2);
                    assert_eq!(frame.len(), 48);
                }
            }
            self.trace.push(frame);
            if self.pass == Outcome::WithdrawFinal && self.trace.len() == 4 {
                self.stop.as_ref().unwrap().withdraw();
            }
            if self.pass == Outcome::Stale {
                self.bound.server_key = [0; 32];
            }
            true
        }
        fn action(&mut self, remaining: usize) -> Action {
            match self.pass {
                Outcome::Cancel => Action::Cancel,
                Outcome::Partial if remaining == 1 => Action::Retire,
                Outcome::Extra => Action::Row,
                _ if remaining == 0 => Action::Retire,
                _ => Action::Row,
            }
        }
        fn clear(&mut self, challenge: &str) {
            if self.nonce.is_empty() {
                assert_eq!(self.accepted, 0)
            } else {
                assert_eq!(challenge, self.nonce)
            }
            self.clears += 1;
            self.reset();
        }
    }

    #[test]
    fn whole_visit_or_clear_including_pending_bytes() {
        use Outcome::*;
        for picture in [true, false] {
            let t = scan_wave(picture, false);
            let mut issuer = Issuer::default();
            for (state, frames) in [
                (Complete, 4),
                (Refuse, 0),
                (Wrong, 0),
                (Lose, 0),
                (Revoke, 0),
                (Cancel, 1),
                (Partial, 3),
                (FailedStage, 0),
                (FailedFlush, 0),
                (Stale, 1),
                (Extra, 3),
                (WithdrawFinal, 4),
            ] {
                let mut c = Memory::new(&t, state);
                let result = optin::publish(
                    &mut issuer,
                    &t.publication,
                    &t.visible,
                    Some(&t.inspection),
                    Some(&t.policy),
                    || true,
                    decode,
                    &mut c,
                );
                assert_eq!(result.is_ok(), state == Complete, "delivery and retirement");
                assert_eq!(c.trace.len(), frames, "handoff count");
                assert!(
                    c.pending.is_none() && c.stop.is_none(),
                    "pending handoff survived"
                );
                assert_eq!((c.accepted, c.clears), (1, 1));
                if state == Complete {
                    let pair = &c.trace[1];
                    let len = u16::from_be_bytes([pair[10], pair[11]]) as usize;
                    assert_eq!(pair.len(), 48 + len + 3);
                    assert_eq!(&pair[8..10], if picture { &[0, 0] } else { &[0, 3] });
                    let doc = std::str::from_utf8(&pair[48..48 + len]).unwrap();
                    assert_eq!(doc.contains("Beta"), !picture);
                    assert!(doc.contains(&t.visible[0].track));
                    assert_eq!(c.trace[3][5], 2);
                }
            }
        }
    }

    #[test]
    fn endpoint_keys_must_be_distinct_before_inspection() {
        let t = scan_wave(true, false);
        for k in 0..6 {
            let mut policy = t.policy.clone();
            let a = &mut policy.attachment;
            match k {
                0 => a.server_key = a.device_key,
                1 => a.server_key = a.operator,
                2 => a.device_key = a.operator,
                3 => a.server_key = [0; 32],
                4 => a.device_key = [0; 32],
                _ => a.epoch = [0; 32],
            }
            let mut c = Memory::new(&t, Outcome::Complete);
            c.bound = a.clone();
            let result = optin::publish(
                &mut Issuer::default(),
                &t.publication,
                &t.visible,
                Some(&t.inspection),
                Some(&policy),
                || true,
                |_| panic!("invalid role reached decoder"),
                &mut c,
            );
            assert_eq!(result, Err(Refusal::Mismatch));
            assert_eq!(c.accepted, 0);
        }
    }

    #[test]
    fn incomplete_nomination_never_reaches_the_table() {
        let t = scan_wave(false, false);
        for representative in 0..2 {
            let mut c = Memory::new(&t, Outcome::Complete);
            let mut plan = t.policy.clone();
            for (i, rule) in plan.rows.iter_mut().enumerate() {
                if let Intent::Schema1 { members, .. } = &mut rule.intent {
                    *members = if i == representative { 1 << i } else { 0 }
                }
            }
            let result = optin::publish(
                &mut Issuer::default(),
                &t.publication,
                &t.visible,
                Some(&t.inspection),
                Some(&plan),
                || true,
                decode,
                &mut c,
            );
            assert_eq!(result, Err(Refusal::Visit));
            assert_eq!(c.staged, 0, "unverified album reached staging");
            assert!(c.pending.is_none() && c.trace.is_empty());
            assert_eq!((c.accepted, c.clears), (1, 1));
        }
    }

    #[test]
    fn withdrawal_at_decode_and_before_challenge_is_terminal() {
        let t = scan_wave(true, false);
        let mut issuer = Issuer::default();
        let mut base = Memory::new(&t, Outcome::Complete);
        let at_decode = Cell::new(0);
        let probe = base.calls.clone();
        optin::publish(
            &mut issuer,
            &t.publication,
            &t.visible,
            Some(&t.inspection),
            Some(&t.policy),
            || true,
            |b| {
                at_decode.set(probe.get());
                decode(b)
            },
            &mut base,
        )
        .unwrap();
        assert!(base.authorizing > at_decode.get() && at_decode.get() > 0);
        for (i, loss) in [at_decode.get(), base.authorizing].into_iter().enumerate() {
            let mut c = Memory::new(&t, Outcome::Complete);
            c.lose_on = loss;
            let result = optin::publish(
                &mut issuer,
                &t.publication,
                &t.visible,
                Some(&t.inspection),
                Some(&t.policy),
                || true,
                |b| {
                    assert_ne!(i, 0, "decoder called after cancellation");
                    decode(b)
                },
                &mut c,
            );
            assert!(result.is_err());
            assert_eq!(c.staged, 0);
            assert_eq!(c.accepted, 0);
            assert_eq!(c.clears, i);
            assert!(c.pending.is_none() && c.trace.is_empty());
        }
    }
}
