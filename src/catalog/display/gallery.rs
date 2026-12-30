//! One independent approval for display rows, album associations and
//! supplemental fields. The host must authenticate the entire decision
//! together with the attachment before calling this module.
use super::{
    album::{AlbumDecision, EditionDecision, Group, Member},
    originals::{FieldGrant, Originals, OriginalsPage, Projection},
    Decision, Pending, Result, Visit, Withdrawal, BAD,
};

/// Association authority applies to the album image only. The order of
/// visible slots is the order of the independently approved page.
pub enum Association {
    Recordings,
    Albums(Vec<Group>),
    Edition {
        records: Vec<Member>,
        representative: usize,
    },
}

/// Authenticate as one unit. Supply one field grant per visible row, even
/// if every permission on that row is false. A listening visit is ineligible.
pub struct GalleryDecision {
    pub page: Decision,
    pub association: Association,
    pub fields: Vec<FieldGrant>,
}

/// Only returned on the approved representative. The count checks a
/// separately authenticated roster and cannot replace that roster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nomination {
    Mask(u16),
    Members(usize),
}

/// Borrowed under the visit's withdrawal latch for a short, local copy.
pub struct Presentation<'a> {
    pub visit: &'a Visit,
    pub slot: usize,
    pub document: &'a str,
    pub pixels: Option<&'a [u8]>,
    pub originals: Option<Originals<'a>>,
    pub nomination: Option<Nomination>,
}

pub struct GalleryPage<'a> {
    visit: Visit,
    stop: Withdrawal,
    labels: OriginalsPage<'a>,
    nominations: [Option<Nomination>; 16],
}

impl<'a> Pending<'a> {
    /// Consume exactly one challenge. Validate the field order before
    /// admission, then apply the optional projection to that same page.
    pub fn admit_gallery(self, decision: GalleryDecision) -> Result<GalleryPage<'a>> {
        let GalleryDecision {
            page,
            association,
            fields,
        } = decision;
        let projection = Projection::new(&self, &page, fields)?;
        let stop = self.stop.clone();
        let mut nominations = [None; 16];
        let (visit, checked) = match association {
            Association::Recordings => self.admit(page)?,
            Association::Albums(groups) => {
                let (visit, albums) = self.admit_albums(AlbumDecision { page, groups })?;
                let (checked, masks) = albums.into_parts();
                nominations = masks.map(|mask| mask.map(Nomination::Mask));
                (visit, checked)
            }
            Association::Edition {
                records,
                representative,
            } => {
                let (visit, edition) = self.admit_edition(EditionDecision {
                    page,
                    records,
                    representative,
                })?;
                let (checked, slot, count) = edition.into_parts();
                nominations[slot] = Some(Nomination::Members(count));
                (visit, checked)
            }
        };
        let labels = projection.apply(&visit, checked)?;
        Ok(GalleryPage {
            visit,
            stop,
            labels,
            nominations,
        })
    }
}

impl GalleryPage<'_> {
    /// Capture this exact visit before scheduling any work.
    pub fn visit(&self) -> &Visit {
        &self.visit
    }

    /// Never perform I/O or reenter the host from the callback. A failed
    /// handoff invalidates this visit. Stale work cannot retire a successor.
    pub fn present(
        &mut self,
        expected: &Visit,
        slot: usize,
        commit: impl FnOnce(Presentation<'_>) -> bool,
    ) -> Result<()> {
        if expected != &self.visit {
            return Err(BAD);
        }
        let result = self
            .labels
            .present(expected, slot, |document, pixels, originals| {
                commit(Presentation {
                    visit: expected,
                    slot,
                    document,
                    pixels,
                    originals,
                    nomination: self.nominations[slot],
                })
            });
        if result.is_err() {
            self.stop.withdraw();
        }
        result
    }
}

impl Drop for GalleryPage<'_> {
    fn drop(&mut self) {
        self.stop.withdraw();
    }
}
