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

mod original_labels {
    use super::*;
    use crate::display::issuer::originals::{FieldGrant, Fields, OriginalsDecision};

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
