//! Separately authorized pictures. No recording labels or album grants.
use super::{Approval, Decision, Disclosure, Peer, Pending, Result, StoredPage, Visit, BAD};
use crate::display::Artwork;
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
}

impl PicturePage<'_> {
    pub fn visit(&self) -> &Visit {
        &self.page.page.visit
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
        let (_, page) = self.admit_with(page, Disclosure::Pictures)?;
        Ok(PicturePage { page })
    }
}
