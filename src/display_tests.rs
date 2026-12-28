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
