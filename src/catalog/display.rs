//! Host-only, separately approved display pages. Never a listener operation.
//! See docs/display.md for the trusted inputs and presentation contract.
#![forbid(unsafe_code)]
pub mod attachment;
pub mod host;
pub mod portable;
#[cfg(target_os = "macos")]
pub mod raster;
pub mod store;
use super::{hex, object, sha256, string, Engine, Result, BAD, CHANGED, V};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
pub use store::issuer;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Embedded,
    External,
}

/// Produced offline from one verified source, then included in the host's
/// approval. Only normalized pixels may be stored under the revision.
#[derive(Clone, PartialEq, Eq)]
pub struct Artwork {
    pub source: String,
    pub origin: Origin,
    pub revision: String,
    pub width: usize,
    pub height: usize,
}

fn size(width: usize, height: usize) -> Result<usize> {
    if !(1..=128).contains(&width) || !(1..=128).contains(&height) {
        return Err(BAD);
    }
    Ok(width * height * 3)
}

/// Publisher only. Use an approved decoder with the source limits
/// in docs/display.md. The returned raster has no container or metadata.
pub fn prepare(
    source: &str,
    origin: Origin,
    encoded: &[u8],
    decode: impl FnOnce(&[u8]) -> Result<(usize, usize, Vec<u8>)>,
) -> Result<(Artwork, Vec<u8>)> {
    if encoded.len() > 2 << 20 || super::image(encoded).is_err() || sha256(encoded) != source {
        return Err(BAD);
    }
    let (width, height, pixels) = decode(encoded)?;
    if size(width, height)? != pixels.len() {
        return Err(BAD);
    }
    Ok((
        Artwork {
            source: source.into(),
            origin,
            revision: sha256(&pixels),
            width,
            height,
        },
        pixels,
    ))
}

#[derive(Clone, PartialEq, Eq)]
pub struct Visit {
    pub device: String,
    pub library: String,
    pub publication: String,
    pub visit: String,
    pub deadline: Instant,
}

#[derive(Clone)]
pub struct Approval {
    pub track: String,
    pub version: String,
    /// None approves text alone, including when the recording has a cover.
    pub artwork: Option<Artwork>,
}

// The public approval paths always request ordinary labels. Only the
// separate, one-use picture decision can withhold them all.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Disclosure {
    Ordinary,
    Pictures,
}

struct Tile {
    document: String,
    art: Option<Artwork>,
}

#[derive(Default)]
struct Latch {
    withdrawn: bool,
    wall: Option<issuer::Window>,
}

#[derive(Clone)]
pub struct Withdrawal(Arc<Mutex<Latch>>);

impl Withdrawal {
    /// Serialize with the final commit, never with the preview read.
    pub fn withdraw(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).withdrawn = true;
    }
}

/// Verify the publication once, independently of the number of pages.
pub struct Publication {
    engine: Engine,
    pin: String,
}

pub struct Page<'a> {
    publication: &'a Publication,
    visit: Visit,
    tiles: Vec<Tile>,
    stop: Withdrawal,
}

fn token(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl Publication {
    pub fn open(dir: &Path, pin: &str) -> Result<Self> {
        Ok(Self {
            engine: Engine::open_published(dir, pin)?,
            pin: pin.into(),
        })
    }

    /// Only the trusted host supplies this exact, current page after checking
    /// separate display authority. Never fill it from a peer request.
    pub fn approve(&self, visit: Visit, rows: Vec<Approval>) -> Result<(Page<'_>, Withdrawal)> {
        self.approve_with(visit, rows, Disclosure::Ordinary)
    }

    fn approve_with(
        &self,
        visit: Visit,
        rows: Vec<Approval>,
        disclosure: Disclosure,
    ) -> Result<(Page<'_>, Withdrawal)> {
        if !token(&visit.device)
            || !token(&visit.library)
            || !token(&visit.visit)
            || visit.publication != self.pin
            || !(1..=32).contains(&rows.len())
            || visit.deadline.saturating_duration_since(Instant::now()) > Duration::from_secs(300)
        {
            return Err(BAD);
        }
        let index = self.engine.active(true)?;
        let mut tiles = Vec::with_capacity(rows.len());
        let mut seen = std::collections::HashSet::new();
        for row in rows {
            if Instant::now() >= visit.deadline
                || !hex(&row.track, 32)
                || !hex(&row.version, 64)
                || !seen.insert(row.track.clone())
            {
                return Err(BAD);
            }
            let entry = index.raw(index.entry(&row.track)?)?;
            tiles.push(project(&entry, row, disclosure)?);
        }
        self.engine.active(true)?;
        let stop = Withdrawal(Arc::default());
        Ok((
            Page {
                publication: self,
                visit,
                tiles,
                stop: stop.clone(),
            },
            stop,
        ))
    }
}

impl Page<'_> {
    fn checked(&self, visit: &Visit) -> Result<std::sync::MutexGuard<'_, Latch>> {
        if visit != &self.visit {
            return Err(BAD);
        }
        // Retired work must not touch a missing or slow catalog. Release
        // the latch before I/O and still check it at the final commit.
        if self.stop.0.lock().map_err(|_| CHANGED)?.withdrawn {
            return Err(CHANGED);
        }
        // A temporarily missing mount can return with the original stamp.
        // Once this visit observes a loss of currency it cannot revive.
        self.publication
            .engine
            .active(true)
            .inspect_err(|_| self.stop.withdraw())?;
        let mut stopped = self.stop.0.lock().map_err(|_| CHANGED)?;
        if stopped.withdrawn
            || Instant::now() >= self.visit.deadline
            || stopped
                .wall
                .as_mut()
                .is_some_and(|w| !w.current(std::time::SystemTime::now()))
        {
            stopped.withdrawn = true;
            return Err(CHANGED);
        }
        Ok(stopped)
    }

    /// One short, non-reentrant local commit. Keep transport writes outside
    /// the latch. The caller must check the visit again at presentation.
    pub fn metadata(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(&str),
    ) -> Result<()> {
        let tile = self.tiles.get(slot).ok_or(BAD)?;
        let _active = self.checked(visit)?;
        commit(&tile.document);
        Ok(())
    }

    /// Single-flight, separate from playback. Reader must supply exactly one
    /// entire stored RGB object, rejecting trailing bytes and short reads.
    pub fn preview(
        &mut self,
        visit: &Visit,
        slot: usize,
        read: impl FnOnce(&str, &mut [u8]) -> Result<()>,
        commit: impl FnOnce(Option<&[u8]>),
    ) -> Result<()> {
        let tile = self.tiles.get(slot).ok_or(BAD)?;
        drop(self.checked(visit)?);
        let pixels = if let Some(art) = &tile.art {
            let mut buf = vec![0; size(art.width, art.height)?];
            (read(&art.revision, &mut buf).is_ok() && sha256(&buf) == art.revision).then_some(buf)
        } else {
            None
        };
        let _active = self.checked(visit)?;
        commit(pixels.as_deref());
        Ok(())
    }
}

// A native field keeps its value order. The catalog does not retain order
// across different spellings, so conflicting aliases cannot be combined.
fn values<'a>(tags: &'a V, aliases: &[&str]) -> Result<&'a [V]> {
    let mut keys = aliases.iter().filter_map(|k| tags.get(k));
    let Some(field) = keys.next() else {
        return Ok(&[]);
    };
    let labels = field.as_array().ok_or(BAD)?;
    if keys.next().is_some() || !(1..=32).contains(&labels.len()) {
        return Err(BAD);
    }
    for v in labels {
        let s = v.as_str().ok_or(BAD)?;
        if s.len() > 480
            || s.trim().is_empty()
            || s.chars().count() > 120
            || s.chars().any(|c| {
                c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return Err(BAD);
        }
    }
    Ok(labels)
}

fn project(entry: &V, row: Approval, disclosure: Disclosure) -> Result<Tile> {
    let data = entry.get("data").ok_or(BAD)?;
    if string(data, "id")? != row.track || string(data, "version")? != row.version {
        return Err(CHANGED);
    }
    // Use the same canonical serializer and role order for both modes.
    // A picture approval never projects or validates a recording label.
    let withheld = V::Object(Default::default());
    let tags = match disclosure {
        Disclosure::Ordinary => entry.get("tags").ok_or(BAD)?,
        Disclosure::Pictures => &withheld,
    };
    if !matches!(tags, V::Object(_)) {
        return Err(BAD);
    }
    let mut credits = Vec::new();
    let mut absent = Vec::new();
    for (role, aliases) in [
        ("artist", &["artist"][..]),
        (
            "albumArtist",
            &["albumartist", "album_artist", "album artist"],
        ),
        ("performer", &["performer"]),
        ("composer", &["composer"]),
        ("arranger", &["arranger"]),
    ] {
        let labels = values(tags, aliases)?;
        if labels.is_empty() {
            absent.push(role.into());
        }
        if credits.len() + labels.len() > 32 {
            return Err(BAD);
        }
        for (position, value) in labels.iter().enumerate() {
            credits.push(object([
                ("role", role.into()),
                ("position", (position + 1).into()),
                ("source", "embedded".into()),
                ("label", value.clone()),
            ]));
        }
    }
    let label = |key| match values(tags, &[key])? {
        [] => Ok(V::Null),
        [one] => Ok(one.clone()),
        _ => Err(BAD),
    };
    let art = row.artwork.filter(|a| {
        hex(&a.source, 64)
            && hex(&a.revision, 64)
            && size(a.width, a.height).is_ok()
            && string(data, "cover") == Ok(a.source.as_str())
            && entry.get("embedded").and_then(V::as_bool) == Some(a.origin == Origin::Embedded)
    });
    if disclosure == Disclosure::Pictures && art.is_none() {
        return Err(CHANGED);
    }
    let picture = match &art {
        Some(a) => object([
            ("source", a.source.as_str().into()),
            (
                "origin",
                match a.origin {
                    Origin::Embedded => "embedded",
                    Origin::External => "external",
                }
                .into(),
            ),
            ("revision", a.revision.as_str().into()),
            ("width", a.width.into()),
            ("height", a.height.into()),
            ("bytes", size(a.width, a.height)?.into()),
            ("format", "rgb8-srgb".into()),
        ]),
        None => V::Null,
    };
    let document = object([
        ("schema", 1usize.into()),
        ("track", row.track.into()),
        ("version", row.version.into()),
        ("source", "embedded".into()),
        ("title", label("title")?),
        ("album", label("album")?),
        ("edition", label("edition")?),
        ("releaseVersion", label("version")?),
        ("date", label("date")?),
        ("originalDate", label("originaldate")?),
        ("year", label("year")?),
        ("discNumber", label("discnumber")?),
        ("trackNumber", label("tracknumber")?),
        ("credits", V::Array(credits)),
        ("unavailable", V::Array(absent)),
        ("art", picture),
    ])
    .stringify();
    if document.len() > 32768 {
        return Err(BAD);
    }
    Ok(Tile { document, art })
}

#[cfg(test)]
mod pictures {
    use super::*;

    #[test]
    fn picture_projection_requires_explicit_origin_and_exact_source() {
        let row = Approval {
            track: "a".repeat(32),
            version: "b".repeat(64),
            artwork: Some(Artwork {
                source: "c".repeat(64),
                origin: Origin::Embedded,
                revision: "d".repeat(64),
                width: 1,
                height: 1,
            }),
        };
        for (origin, source) in [(V::Null, "c"), (false.into(), "c"), (true.into(), "e")] {
            let data = object([
                ("id", row.track.clone().into()),
                ("version", row.version.clone().into()),
                ("cover", source.repeat(64).into()),
            ]);
            let entry = object([("data", data), ("embedded", origin)]);
            assert!(
                project(&entry, row.clone(), Disclosure::Pictures).is_err(),
                "unverified front"
            );
        }
    }
}
