//! Separately authorized pictures. No recording labels or album grants.
use super::{Approval, Decision, Disclosure, Peer, Pending, Result, StoredPage, Visit, BAD};
use crate::display::{string, Artwork, CHANGED, V};
use std::time::SystemTime;

/// Permission for this copy's exact, independently approved picture.
/// An absent image cannot be substituted with another recording's front.
pub struct PictureRule {
    pub track: String,
    pub version: String,
    pub artwork: Artwork,
}

/// Authenticate picture-only scope and all ordered rules together with
/// the peer, fresh challenge and expiry. Never derive this decision from
/// a failed label approval, a preparation witness or playback.
pub struct PictureDecision {
    pub peer: Peer,
    pub challenge: String,
    pub expires: SystemTime,
    pub rows: Vec<PictureRule>,
}

/// No individual metadata, original tag or album association operation.
pub struct PicturePage<'a> {
    page: StoredPage<'a>,
    generation: String,
    rows: Vec<&'a Approval>,
}

impl PicturePage<'_> {
    pub(super) fn verified_page(&self) -> &StoredPage<'_> {
        &self.page
    }

    pub fn visit(&self) -> &Visit {
        &self.page.page.visit
    }

    // Only for an issuer sibling admitting a separately authenticated,
    // narrower projection. Its caller must bind its complete field plan
    // into this same fresh challenge and discard the page on any failure.
    // Keep raw values internal. No operation on an existing public visit
    // can grant a new permission.
    pub(super) fn project<T>(&self, slot: usize, map: impl FnOnce(&V) -> Result<T>) -> Result<T> {
        let expected = self.rows.get(slot).ok_or(BAD)?;
        let page = &self.page.page;
        drop(page.checked(self.visit())?);
        let index = page.publication.engine.selected_index(&self.generation)?;
        let entry = index.raw(index.entry(&expected.track)?)?;
        let data = entry.get("data").ok_or(BAD)?;
        if string(data, "id")? != expected.track || string(data, "version")? != expected.version {
            return Err(CHANGED);
        }
        let tags = entry.get("tags").ok_or(BAD)?;
        if !matches!(tags, V::Object(_)) {
            return Err(BAD);
        }
        drop(page.checked(self.visit())?);
        let projected = map(tags)?;
        drop(page.checked(self.visit())?);
        Ok(projected)
    }

    /// Commit a canonical label-free document and exact RGB together.
    /// Never block, perform I/O or reenter the host from this callback.
    /// Missing pixels or a refused commit retire this visit.
    pub fn present(
        &mut self,
        expected: &Visit,
        slot: usize,
        commit: impl FnOnce(&Visit, usize, &str, &[u8]) -> bool,
    ) -> Result<()> {
        self.page
            .handoff(expected, slot, |visit, index, doc, pixels| {
                pixels.is_some_and(|rgb| commit(visit, index, doc, rgb))
            })
    }
}

impl Drop for PicturePage<'_> {
    fn drop(&mut self) {
        self.page.page.stop.withdraw();
    }
}

impl<'a> Pending<'a> {
    /// Consume a separately approved picture-only decision for 1–16
    /// visible copies. No implicit retry or narrowing of another decision.
    pub fn admit_pictures(self, decision: PictureDecision) -> Result<PicturePage<'a>> {
        if !(1..=16).contains(&decision.rows.len()) {
            return Err(BAD);
        }
        let page = Decision {
            peer: decision.peer,
            challenge: decision.challenge,
            expires: decision.expires,
            rows: decision
                .rows
                .into_iter()
                .map(|rule| Approval {
                    track: rule.track,
                    version: rule.version,
                    artwork: Some(rule.artwork),
                })
                .collect(),
        };
        let generation = self.peer.generation.clone();
        let slots = self.slots.clone();
        let store = self.store;
        let (_, page) = self.admit_with(page, Disclosure::Pictures)?;
        let rows = slots.into_iter().map(|slot| &store.rows[slot]).collect();
        Ok(PicturePage {
            page,
            generation,
            rows,
        })
    }
}
