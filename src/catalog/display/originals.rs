//! Optional original tags for one display attachment.
//! The authenticated publisher must bind the ordered field table together
//! with the exact page, peer, challenge, expiry and row identities. A table
//! alone, a listener request or prior pairing is never a decision.

use super::{Decision, Pending, Result, StoredPage, Visit, BAD, CHANGED};
use crate::catalog::display::{string, values, V};

/// Disc and track flags concern only the additional original spellings.
/// Existing schema 1 fields keep their original page authorization.
#[derive(Clone, Copy, Default)]
pub struct Fields {
    pub disc: bool,
    pub track: bool,
    pub catalog_number: bool,
    pub media: bool,
}

/// Target identity from the authenticated decision, not a slot lookup.
#[derive(Clone)]
pub struct FieldGrant {
    pub track: String,
    pub version: String,
    pub permit: Fields,
}

/// A single separately authenticated local decision. fields[i] applies
/// only to page.rows[i] in the exact admitted order, never a store offset.
pub struct OriginalsDecision {
    pub page: Decision,
    pub fields: Vec<FieldGrant>,
}

/// Short borrowed values, only for the approved slot during the callback.
/// Missing and withheld values are both None. Neither is an edition.
pub struct Originals<'a> {
    pub catalog_number: Option<&'a str>,
    pub media: Option<&'a str>,
}

struct Extra {
    catalog_number: Option<String>,
    media: Option<String>,
}

pub struct OriginalsPage<'a> {
    page: StoredPage<'a>,
    extra: Vec<Option<Extra>>,
}

fn single<'a>(tags: &'a V, keys: &[&str]) -> Result<Option<&'a str>> {
    match values(tags, keys)? {
        [] => Ok(None),
        [one] => {
            let text = one.as_str().ok_or(BAD)?;
            // The ordinary label check already excludes embeddings, overrides
            // and isolates. Reject direction marks in the optional fields too.
            // Treat a zero-width space as whitespace for the blank-label
            // check only. Never strip it from meaningful original text.
            if text.chars().all(|c| c.is_whitespace() || c == '\u{200b}')
                || text
                    .chars()
                    .any(|c| matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}'))
            {
                return Err(BAD);
            }
            Ok(Some(text))
        }
        _ => Err(BAD),
    }
}

fn alias<'a>(
    tags: &'a V,
    permitted: bool,
    canonical: &str,
    other: &str,
) -> Result<Option<&'a str>> {
    if !permitted {
        return Ok(None);
    }
    // Check both names before preserving the canonical value. Even two
    // equal spellings cannot establish which was the intended original.
    let label = single(tags, &[canonical, other])?;
    Ok(label.filter(|_| tags.get(canonical).is_none()))
}

fn fill(document: &mut String, tags: &V, permit: Fields) -> Result<()> {
    let disc = alias(tags, permit.disc, "discnumber", "disc")?;
    let track = alias(tags, permit.track, "tracknumber", "track")?;
    if disc.is_none() && track.is_none() {
        return Ok(());
    }
    // Start only with the already approved schema 1 tile. Retain every
    // other field including the exact (possibly narrowed) art descriptor.
    let mut doc = crate::json::parse(document)?;
    let V::Object(fields) = &mut doc else {
        return Err(BAD);
    };
    for (name, label) in [("discNumber", disc), ("trackNumber", track)] {
        if let Some(value) = label {
            let field = fields.get_mut(name).ok_or(BAD)?;
            if *field != V::Null {
                return Err(BAD);
            }
            *field = value.into();
        }
    }
    let encoded = doc.stringify();
    if encoded.len() > 32768 {
        return Err(BAD);
    }
    *document = encoded;
    Ok(())
}

fn originals(tags: &V, permit: Fields) -> Result<Option<Extra>> {
    if !permit.catalog_number && !permit.media {
        return Ok(None);
    }
    let catalog_number = if permit.catalog_number {
        single(tags, &["catalognumber", "catalog_number", "catalog number"])?.map(str::to_owned)
    } else {
        None
    };
    let media = if permit.media {
        single(tags, &["media"])?.map(str::to_owned)
    } else {
        None
    };
    Ok(Some(Extra {
        catalog_number,
        media,
    }))
}

impl<'a> Pending<'a> {
    /// No extension to the ordinary projection. Only this opt-in admission
    /// may expose the named original labels. Refuse ambiguity as a unit.
    pub fn admit_originals(
        self,
        decision: OriginalsDecision,
    ) -> Result<(Visit, OriginalsPage<'a>)> {
        let OriginalsDecision { page, fields } = decision;
        if !(1..=16).contains(&fields.len()) || fields.len() != self.slots.len() {
            return Err(BAD);
        }
        if fields.len() != page.rows.len()
            || fields
                .iter()
                .zip(&page.rows)
                .any(|(grant, row)| grant.track != row.track || grant.version != row.version)
        {
            return Err(BAD);
        }
        let store = self.store;
        let slots = self.slots.clone();
        let generation = self.peer.generation.clone();
        // Authenticate the entire ordinary approval before looking up any
        // additional tag. This consumes the challenge and retains the
        // original monotonic deadline, wall clock and withdrawal latch.
        let (visit, mut page) = self.admit(page)?;
        let index = store.publication.engine.selected_index(&generation)?;
        let mut extra = Vec::with_capacity(fields.len());
        for (i, (slot, grant)) in slots.into_iter().zip(fields).enumerate() {
            let permit = grant.permit;
            if !permit.disc && !permit.track && !permit.catalog_number && !permit.media {
                extra.push(None);
                continue;
            }
            drop(page.page.checked(&visit)?);
            let approved = &store.rows[slot];
            let entry = index.raw(index.entry(&approved.track)?)?;
            let data = entry.get("data").ok_or(BAD)?;
            if string(data, "id")? != approved.track || string(data, "version")? != approved.version
            {
                return Err(CHANGED);
            }
            let tags = entry.get("tags").ok_or(BAD)?;
            if !matches!(tags, V::Object(_)) {
                return Err(BAD);
            }
            fill(&mut page.page.tiles[i].document, tags, permit)?;
            extra.push(originals(tags, permit)?);
        }
        drop(page.page.checked(&visit)?);
        Ok((visit, OriginalsPage { page, extra }))
    }
}

impl OriginalsPage<'_> {
    pub fn metadata(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(&str),
    ) -> Result<()> {
        self.page.metadata(visit, slot, commit)
    }

    /// No callback without explicit permission for a supplementary field.
    /// Same short, non-reentrant, no-I/O commit as the regular page.
    pub fn originals(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(Originals<'_>),
    ) -> Result<()> {
        let entry = self.extra.get(slot).and_then(Option::as_ref).ok_or(BAD)?;
        let _active = self.page.page.checked(visit)?;
        commit(Originals {
            catalog_number: entry.catalog_number.as_deref(),
            media: entry.media.as_deref(),
        });
        Ok(())
    }

    pub fn preview(
        &mut self,
        visit: &Visit,
        slot: usize,
        commit: impl FnOnce(Option<&[u8]>),
    ) -> Result<()> {
        self.page.preview(visit, slot, commit)
    }
}
