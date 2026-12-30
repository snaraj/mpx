//! Offline publisher for one page. Only a trusted host supplies witnesses,
//! fetches descriptors and grants an independent visit. No persistent cache.
#[path = "issuer.rs"]
pub mod issuer;
#[path = "overlap.rs"]
mod overlap;
pub use overlap::Pager;

use super::{
    hex, prepare, string, Approval, Artwork, Disclosure, Origin, Page, Publication, Result, Visit,
    Withdrawal, BAD, CHANGED,
};
use crate::{catalog::small, storage::private_file};
use std::collections::{HashMap, HashSet};

/// The host has approved this recording for offline preparation. Supplying
/// no cover witness keeps the row text only, even on a cache hit.
pub struct Witness {
    pub track: String,
    pub version: String,
    pub cover: Option<(Origin, String)>,
}

pub struct Store<'a> {
    publication: &'a Publication,
    rows: Vec<Approval>,
    pixels: HashMap<String, Box<[u8]>>,
    // One byte per preparation slot, scoped to this immutable publication.
    // Zero means uncounted. Seventeen represents all larger releases.
    release_sizes: [std::sync::atomic::AtomicU8; 32],
}

/// The page borrows the store so its read cannot reach any other snapshot.
pub struct StoredPage<'a> {
    page: Page<'a>,
    pixels: &'a HashMap<String, Box<[u8]>>,
    // A slot and its backing bytes are immutable for the entire borrow.
    // Never share this evidence with another page or visit.
    verified: [Option<&'a [u8]>; 32],
}

impl Publication {
    /// Offline, single decoder at a time. Check each source association
    /// independently before allowing reuse. The host checks preparation
    /// authority in current and interrupts a blocked decoder on withdrawal.
    pub fn prepare_page(
        &self,
        pin: &str,
        witnesses: Vec<Witness>,
        mut current: impl FnMut() -> bool,
        mut decode: impl FnMut(&[u8]) -> Result<(usize, usize, Vec<u8>)>,
    ) -> Result<Store<'_>> {
        if pin != self.pin || !(1..=32).contains(&witnesses.len()) {
            return Err(BAD);
        }
        let mut check = || {
            if !current() {
                return Err(CHANGED);
            }
            self.engine.active(true)
        };
        let mut seen = HashSet::new();
        let mut rows = Vec::with_capacity(witnesses.len());
        let mut pixels = HashMap::new();
        let mut sources: HashMap<String, Option<Artwork>> = HashMap::new();
        for Witness {
            track,
            version,
            cover,
        } in witnesses
        {
            if !hex(&track, 32) || !hex(&version, 64) || !seen.insert(track.clone()) {
                return Err(BAD);
            }
            let index = check()?;
            let entry = index.raw(index.entry(&track)?)?;
            let data = entry.get("data").ok_or(BAD)?;
            if string(data, "id")? != track || string(data, "version")? != version {
                return Err(CHANGED);
            }
            let verified = cover.filter(|(origin, source)| {
                hex(source, 64)
                    && string(data, "cover") == Ok(source.as_str())
                    && entry.get("embedded").and_then(|v| v.as_bool())
                        == Some(*origin == Origin::Embedded)
            });
            let mut row = Approval {
                track,
                version,
                artwork: None,
            };
            if let Some((origin, source)) = verified {
                if !sources.contains_key(&source) {
                    check()?;
                    let path = self.engine.dir.join("art").join(&source);
                    let encoded = private_file(&path).and_then(|mut f| small(&mut f, 2 << 20));
                    check()?;
                    let prepared = encoded.and_then(|b| prepare(&source, origin, &b, &mut decode));
                    check()?;
                    // Cache negative results too. No fallback to recording
                    // files, names, alternate images or a different snapshot.
                    let art = prepared.ok().map(|(art, rgb)| {
                        pixels
                            .entry(art.revision.clone())
                            .or_insert_with(|| rgb.into_boxed_slice());
                        art
                    });
                    sources.insert(source.clone(), art);
                }
                row.artwork = sources.get(&source).cloned().flatten().map(|mut art| {
                    // Provenance belongs to this row, never to the cached image.
                    art.origin = origin;
                    art
                });
            }
            rows.push(row);
        }
        check()?;
        Ok(Store {
            publication: self,
            rows,
            pixels,
            release_sizes: Default::default(),
        })
    }
}

impl Store<'_> {
    #[cfg(test)]
    pub(crate) fn counted_release(&self, slot: usize) -> u8 {
        self.release_sizes[slot].load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Descriptors for the publisher. This list conveys no visit authority.
    pub fn descriptors(&self) -> &[Approval] {
        &self.rows
    }

    /// The host must supply a fresh, independently authorized subset. A
    /// text-only approval may narrow an available picture to no picture.
    pub fn approve(
        &self,
        visit: Visit,
        rows: Vec<Approval>,
    ) -> Result<(StoredPage<'_>, Withdrawal)> {
        self.approve_with(visit, rows, Disclosure::Ordinary)
    }

    fn approve_with(
        &self,
        visit: Visit,
        rows: Vec<Approval>,
        disclosure: Disclosure,
    ) -> Result<(StoredPage<'_>, Withdrawal)> {
        if !(1..=self.rows.len()).contains(&rows.len()) {
            return Err(BAD);
        }
        for row in &rows {
            if !self.rows.iter().any(|known| {
                known.track == row.track
                    && known.version == row.version
                    && (row.artwork.is_none() || row.artwork == known.artwork)
            }) {
                return Err(BAD);
            }
        }
        let (page, stop) = self.publication.approve_with(visit, rows, disclosure)?;
        Ok((
            StoredPage {
                page,
                pixels: &self.pixels,
                verified: [None; 32],
            },
            stop,
        ))
    }
}

impl StoredPage<'_> {
    pub fn metadata(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(&str),
    ) -> Result<()> {
        self.page.metadata(visit, slot, commit)
    }

    pub fn preview(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(Option<&[u8]>),
    ) -> Result<()> {
        self.present(visit, slot, |_, pixels| commit(pixels))
    }

    // A stale worker cannot retire its replacement. Any failure to hand
    // off a current result withdraws the entire visit.
    pub(super) fn handoff(
        &mut self,
        expected: &Visit,
        slot: usize,
        commit: impl FnOnce(&Visit, usize, &str, Option<&[u8]>) -> bool,
    ) -> Result<()> {
        if expected != &self.page.visit {
            return Err(BAD);
        }
        let mut accepted = false;
        let delivered = self.present(expected, slot, |doc, pixels| {
            accepted = commit(expected, slot, doc, pixels);
        });
        if !accepted {
            self.page.stop.withdraw();
            return Err(CHANGED);
        }
        delivered
    }

    // One linearization point for the document and its exact pixels. A
    // text-only slot never borrows pixels from an identical approved cover.
    pub(super) fn present(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(&str, Option<&[u8]>),
    ) -> Result<()> {
        let tile = self.page.tiles.get(slot).ok_or(BAD)?;
        let verified = self.verified.get_mut(slot).ok_or(BAD)?;
        let active = self.page.checked(visit)?;
        if let (None, Some(art)) = (*verified, &tile.art) {
            // Hash outside the withdrawal latch. Only the immutable in-memory
            // store can reuse the slice. Page::preview still verifies every
            // result from a host-supplied reader.
            drop(active);
            *verified = self
                .pixels
                .get(&art.revision)
                .and_then(|bytes| verify(art, bytes));
            let _active = self.page.checked(visit)?;
            commit(&tile.document, *verified);
        } else {
            commit(&tile.document, *verified);
        }
        Ok(())
    }
}

fn verify<'a>(art: &Artwork, bytes: &'a [u8]) -> Option<&'a [u8]> {
    (bytes.len() == super::size(art.width, art.height).ok()?
        && super::sha256(bytes) == art.revision)
        .then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_slice_requires_dimensions_and_digest() {
        let rgb = [12, 34, 56];
        let mut art = Artwork {
            source: "0".repeat(64),
            origin: Origin::Embedded,
            revision: super::super::sha256(&rgb),
            width: 1,
            height: 1,
        };
        assert_eq!(verify(&art, &rgb), Some(rgb.as_slice()));
        assert!(verify(&art, &[12, 34, 57]).is_none());
        art.width = 2;
        assert!(verify(&art, &rgb).is_none());
    }
}
