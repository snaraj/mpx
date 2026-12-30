//! Optional album associations, available only under an explicit trusted
//! decision. This is independent of permission to show each recording.
use super::{Decision, Pending, Result, Store, StoredPage, Visit, BAD, CHANGED};
use crate::catalog::display::{hex, string, values, Origin, V};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering::Relaxed;

/// One complete, independently attested edition. Bit i identifies the
/// zero-based position in the ordered decision, never the store or catalog.
#[derive(Clone, Copy)]
pub struct Group {
    pub members: u16,
    pub representative: usize,
}

/// Authenticate both parts as one unit. The local authority separately
/// permits edition verification and reuse of each named row on its album.
pub struct AlbumDecision {
    pub page: Decision,
    pub groups: Vec<Group>,
}

pub struct AlbumPage<'a> {
    page: StoredPage<'a>,
    masks: [Option<u16>; 16],
}

impl<'a> Pending<'a> {
    /// Preserve individual approvals when a group has no provable cover.
    /// A structurally invalid policy fails the entire request.
    pub fn admit_albums(self, decision: AlbumDecision) -> Result<(Visit, AlbumPage<'a>)> {
        let AlbumDecision { page, groups } = decision;
        let n = self.slots.len();
        if n > 16 || groups.is_empty() || groups.len() > n {
            return Err(BAD);
        }
        let mut seen = 0;
        for group in &groups {
            if group.representative >= n
                || group.members & (1 << group.representative) == 0
                || u32::from(group.members) >> n != 0
                || seen & group.members != 0
            {
                return Err(BAD);
            }
            seen |= group.members;
        }
        let store = self.store;
        let slots = self.slots.clone();
        let generation = self.peer.generation.clone();
        let (visit, page) = self.admit(page)?;
        let index = store.publication.engine.selected_index(&generation)?;
        let mut masks = [None; 16];
        // Only count the release keys of requested groups. Never read
        // unapproved rows, other tags, media files or candidate images.
        let mut counts = HashMap::new();
        let mut candidates = Vec::new();
        for group in groups {
            let mut release = None;
            let mut proof = Edition::default();
            let mut eligible = page.page.tiles[group.representative].art.is_some();
            for (i, &slot) in slots.iter().enumerate() {
                if !eligible || group.members & (1 << i) == 0 {
                    continue;
                }
                drop(page.page.checked(&visit)?);
                let approved = &store.rows[slot];
                let row = index.entry(&approved.track)?;
                let key = row.release.as_ref();
                let entry = index.raw(row)?;
                let data = entry.get("data").ok_or(BAD)?;
                if string(data, "id")? != approved.track
                    || string(data, "version")? != approved.version
                    || string(data, "release")? != key
                    || !hex(key, 32)
                {
                    return Err(CHANGED);
                }
                eligible = *release.get_or_insert(key) == key
                    && proof.accept(&entry, page.page.tiles[i].art.as_ref());
            }
            if eligible {
                let key = release.ok_or(BAD)?;
                // Reuse a cardinality only. No slot in a new decision
                // can reuse an earlier mask, authorization or descriptor.
                let slot = slots[group.representative];
                let known = store.release_sizes[slot].load(Relaxed);
                if known == 0 {
                    counts.insert(key, 0usize);
                    candidates.push((group, key));
                } else if u32::from(known) == group.members.count_ones() {
                    masks[group.representative] = Some(group.members);
                }
            }
        }
        if !counts.is_empty() {
            // One pass for all groups. Check withdrawal between batches
            // without holding a latch across the scan.
            for batch in index.rows.chunks(4096) {
                drop(page.page.checked(&visit)?);
                for row in batch {
                    if row.release.len() != 32 {
                        continue;
                    }
                    if let Some(n) = counts.get_mut(row.release.as_ref()) {
                        *n += 1;
                    }
                }
            }
            let _active = page.page.checked(&visit)?;
            for (group, key) in candidates {
                // Each cell is an independent fact of the immutable index.
                // Concurrent scans can only publish the same result.
                store.release_sizes[slots[group.representative]]
                    .store(counts[key].min(17) as u8, Relaxed);
                if counts[key] == group.members.count_ones() as usize {
                    masks[group.representative] = Some(group.members);
                }
            }
        }
        drop(page.page.checked(&visit)?);
        Ok((visit, AlbumPage { page, masks }))
    }
}

impl<'a> AlbumPage<'a> {
    pub(super) fn into_parts(self) -> (StoredPage<'a>, [Option<u16>; 16]) {
        (self.page, self.masks)
    }

    pub fn metadata(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(&str),
    ) -> Result<()> {
        self.page.metadata(visit, slot, commit)
    }

    /// One synchronous commit under the page's withdrawal latch. Only a
    /// verified nominated image carries a mask. Never search for a fallback.
    /// A refused handoff retires the whole page. No I/O or reentry here.
    pub fn preview(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(Option<&[u8]>, Option<u16>) -> bool,
    ) -> Result<()> {
        let mask = *self.masks.get(slot).ok_or(BAD)?;
        let mut accepted = false;
        self.page.preview(visit, slot, |bytes| {
            accepted = commit(bytes, bytes.and(mask));
        })?;
        if !accepted {
            self.page.page.stop.withdraw();
            return Err(CHANGED);
        }
        Ok(())
    }
}

// The stored release key alone can collapse conflicting secondary fields.
// Compare original ordered values and reject ambiguous or fallback labels.
// None of these comparisons add fields to the disclosure.
#[derive(Default)]
struct Edition {
    labels: Option<Vec<Vec<V>>>,
    positions: HashSet<(u32, u32)>,
    discs: Numbering,
    tracks: HashMap<u32, (usize, Numbering)>,
    front: Option<crate::display::Artwork>,
}

impl Edition {
    fn accept(&mut self, entry: &V, art: Option<&crate::display::Artwork>) -> bool {
        self.check(entry, art).is_ok()
    }

    fn check(&mut self, entry: &V, art: Option<&crate::display::Artwork>) -> Result<()> {
        self.check_fields(entry, art, false)
    }

    fn check_fields(
        &mut self,
        entry: &V,
        art: Option<&crate::display::Artwork>,
        native: bool,
    ) -> Result<()> {
        let tags = entry.get("tags").ok_or(BAD)?;
        let fields = [
            &["album"][..],
            &["albumartist", "album_artist", "album artist"],
            &["edition"],
            &["version"],
            &["media"],
            &["catalognumber", "catalog_number", "catalog number"],
            &["musicbrainz_albumid", "musicbrainz album id"],
            &["musicbrainz_releasegroupid", "musicbrainz release group id"],
            &["date"],
            &["year"],
            &["originaldate"],
            &["barcode"],
            &["asin"],
        ];
        let mut labels = Vec::with_capacity(fields.len());
        if native {
            // These four exact field slots also preserve absence. Never
            // silently merge artist spellings or use a fallback performer.
            labels = super::labels::album_identity(tags)?;
        }
        for (i, keys) in fields.iter().enumerate().skip(if native { 2 } else { 0 }) {
            let field = values(tags, keys)?;
            if (i == 0 && field.is_empty()) || (i != 1 && field.len() > 1) {
                return Err(BAD);
            }
            labels.push(field.to_vec());
        }
        if native {
            for key in ["originalyear", "upc"] {
                let field = values(tags, &[key])?;
                if field.len() > 1 {
                    return Err(BAD);
                }
                labels.push(field.to_vec());
            }
        } else if labels[1].is_empty() {
            let artist = values(tags, &["artist"])?;
            if artist.is_empty() {
                return Err(BAD);
            }
            // Keep the distinction between track artist and album artist.
            labels.push(artist.to_vec());
        }
        if self.labels.as_ref().is_some_and(|other| *other != labels) {
            return Err(BAD);
        }
        self.labels.get_or_insert(labels);

        let disc = self
            .discs
            .observe(
                tags,
                &["discnumber", "disc"],
                &["disctotal", "totaldiscs"],
                native,
            )?
            .unwrap_or(1);
        let (members, numbering) = self.tracks.entry(disc).or_default();
        *members += 1;
        if let Some(track) = numbering.observe(
            tags,
            &["tracknumber", "track"],
            &["tracktotal", "totaltracks"],
            native,
        )? {
            if !self.positions.insert((disc, track)) {
                return Err(BAD);
            }
        }
        if numbering.total.is_some_and(|n| (n as usize) < *members) {
            return Err(BAD);
        }
        let cover = entry.get("data").and_then(|d| d.get("cover"));
        let embedded = entry.get("embedded").and_then(V::as_bool);
        match (cover, embedded, art) {
            (Some(V::Null), Some(false), None) => Ok(()),
            (Some(V::Str(id)), Some(flag), Some(current))
                if *id == current.source && flag == (current.origin == Origin::Embedded) =>
            {
                if self.front.get_or_insert_with(|| current.clone()) != current {
                    return Err(BAD);
                }
                Ok(())
            }
            _ => Err(BAD),
        }
    }
}

// Compare stated totals within their own numbering domain. A publication
// can contain only part of a release, so gaps alone are not contradictions.
#[derive(Default)]
struct Numbering {
    highest: u32,
    total: Option<u32>,
}

impl Numbering {
    fn observe(
        &mut self,
        tags: &V,
        ordinal: &[&str],
        total: &[&str],
        native: bool,
    ) -> Result<Option<u32>> {
        let number = |part: &str| {
            if !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(BAD);
            }
            part.parse::<u32>().ok().filter(|n| *n != 0).ok_or(BAD)
        };
        let mut declare = |n| {
            if *self.total.get_or_insert(n) != n {
                return Err(BAD);
            }
            Ok(())
        };
        match values(tags, total)? {
            [] => {}
            [v] => declare(number(v.as_str().ok_or(BAD)?)?)?,
            _ => return Err(BAD),
        }
        let positions = if native && ordinal.iter().all(|k| tags.get(k).is_some()) {
            let first = values(tags, &ordinal[..1])?;
            if first != values(tags, &ordinal[1..])? {
                return Err(BAD);
            }
            first
        } else {
            values(tags, ordinal)?
        };
        let position = match positions {
            [] => None,
            [v] => {
                let s = v.as_str().ok_or(BAD)?;
                let part = if let Some((part, count)) = s.split_once('/') {
                    declare(number(count)?)?;
                    part
                } else {
                    s
                };
                let n = number(part)?;
                self.highest = self.highest.max(n);
                Some(n)
            }
            _ => return Err(BAD),
        };
        if self.total.is_some_and(|n| n < self.highest) {
            return Err(BAD);
        }
        Ok(position)
    }
}

/// A separate membership witness. This cannot prepare a preview or
/// authorize access to an individual recording.
#[derive(Clone)]
pub struct Member {
    pub track: String,
    pub version: String,
    pub cover: Option<(Origin, String)>,
}

/// Authenticate the ordered roster and visible page together. Recheck
/// every participating page before presentation and withdraw on any loss.
pub struct EditionDecision {
    pub page: Decision,
    pub records: Vec<Member>,
    pub representative: usize,
}

pub struct EditionPage<'a> {
    page: StoredPage<'a>,
    representative: usize,
    members: usize,
}

impl<'a> Pending<'a> {
    pub fn admit_edition(self, policy: EditionDecision) -> Result<(Visit, EditionPage<'a>)> {
        let EditionDecision {
            page,
            records,
            representative,
        } = policy;
        let n = records.len();
        if !(17..=4096).contains(&n)
            || !(1..=16).contains(&self.slots.len())
            || representative >= self.slots.len()
        {
            return Err(BAD);
        }
        let roster = Roster::from(&self);
        let (visit, page) = self.admit(page)?;
        roster.verify(&page, &records, representative, None)?;
        Ok((
            visit,
            EditionPage {
                page,
                representative,
                members: n,
            },
        ))
    }
}

// Capture only immutable publication facts before the pending challenge
// is consumed. Both callers must admit the same visible page first.
pub(super) struct Roster<'a> {
    store: &'a Store<'a>,
    generation: String,
    slots: Vec<usize>,
}

impl<'a> From<&Pending<'a>> for Roster<'a> {
    fn from(request: &Pending<'a>) -> Self {
        Self {
            store: request.store,
            generation: request.peer.generation.clone(),
            slots: request.slots.clone(),
        }
    }
}

impl Roster<'_> {
    pub(super) fn verify(
        &self,
        page: &StoredPage<'_>,
        records: &[Member],
        representative: usize,
        expected: Option<&str>,
    ) -> Result<()> {
        let Self {
            store,
            generation,
            slots,
        } = self;
        let n = records.len();
        let visit = &page.page.visit;
        let index = store.publication.engine.selected_index(generation)?;
        let nominee = page.page.tiles[representative].art.as_ref().ok_or(BAD)?;
        let mut evidence = Edition::default();
        let mut key = None;
        let mut seen = HashMap::with_capacity(n);
        let mut remaining = 32_u64 << 20;
        let file = index.reader()?;
        for w in records {
            if !hex(&w.track, 32)
                || !hex(&w.version, 64)
                || seen.insert(w.track.as_str(), w).is_some()
            {
                return Err(BAD);
            }
            drop(page.page.checked(visit)?);
            let row = index.entry(&w.track)?;
            let release = row.release.as_ref();
            if !hex(release, 32) || *key.get_or_insert(release) != release {
                return Err(BAD);
            }
            let mut input =
                std::io::Read::take(crate::catalog::Cursor(&file, row.offset), remaining);
            let frame = crate::catalog::read_frame(&mut input, None)?;
            remaining = input.limit();
            let entry = crate::catalog::parse(&frame.bytes)?;
            let data = entry.get("data").ok_or(BAD)?;
            if string(data, "id")? != w.track
                || string(data, "version")? != w.version
                || string(data, "release")? != release
            {
                return Err(CHANGED);
            }
            // One normalized image. Never read another raster on this path.
            // Every source witness must agree with its raw association. A
            // missing witness only works for a genuinely missing raw cover.
            let art = match &w.cover {
                Some((origin, source))
                    if *origin == nominee.origin && *source == nominee.source =>
                {
                    Some(nominee)
                }
                None => None,
                _ => return Err(BAD),
            };
            evidence.check_fields(&entry, art, expected.is_some())?;
        }
        for (i, &slot) in slots.iter().enumerate() {
            let prepared = &store.rows[slot];
            let Some(member) = seen.get(prepared.track.as_str()) else {
                return Err(BAD);
            };
            let descriptor = page.page.tiles[i].art.as_ref();
            if prepared.version != member.version
                || descriptor.is_some_and(|front| front != nominee)
                || descriptor.is_some() != member.cover.is_some()
            {
                return Err(BAD);
            }
        }
        let release = key.ok_or(BAD)?;
        if expected.is_some_and(|id| id != release) {
            return Err(BAD);
        }
        let mut count = 0usize;
        for batch in index.rows.chunks(4096) {
            drop(page.page.checked(visit)?);
            count += batch
                .iter()
                .filter(|r| r.release.as_ref() == release)
                .count();
            if count > n {
                return Err(BAD);
            }
        }
        if count != n {
            return Err(BAD);
        }
        drop(page.page.checked(visit)?);
        Ok(())
    }
}

impl<'a> EditionPage<'a> {
    pub(super) fn into_parts(self) -> (StoredPage<'a>, usize, usize) {
        (self.page, self.representative, self.members)
    }

    pub fn metadata(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(&str),
    ) -> Result<()> {
        self.page.metadata(visit, slot, commit)
    }

    /// Count is a consistency check for the separately authenticated table.
    /// No page bitmask and no authorization may be derived from this value.
    pub fn preview(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(Option<&[u8]>, Option<usize>) -> bool,
    ) -> Result<()> {
        let group = (slot == self.representative).then_some(self.members);
        let mut accepted = false;
        self.page.preview(visit, slot, |bytes| {
            accepted = commit(bytes, bytes.and(group));
        })?;
        if !accepted {
            self.page.page.stop.withdraw();
            return Err(CHANGED);
        }
        Ok(())
    }
}
