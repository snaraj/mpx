//! Separately authorized native labels with an exact picture decision.
//! The host authenticates both tables together before admission. Neither a
//! picture alone nor an ordinary display page grants access to these tags.
use super::{
    pictures::{PictureDecision, PicturePage},
    Pending, Result, Visit, BAD,
};
use crate::catalog::display::V;

/// Preserve the native key as well as value order. In particular, two
/// album-artist keys with distinct spellings have no common source order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Title,
    Album,
    Artist,
    AlbumArtist,
    AlbumArtistUnderscore,
    AlbumArtistSpace,
    Performer,
    Composer,
    Arranger,
    Edition,
    Version,
    Date,
    OriginalDate,
    OriginalYear,
    Year,
    DiscNumber,
    Disc,
    TrackNumber,
    Track,
    CatalogNumber,
    CatalogNumberUnderscore,
    CatalogNumberSpace,
    Media,
}

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Album => "album",
            Self::Artist => "artist",
            Self::AlbumArtist => "albumartist",
            Self::AlbumArtistUnderscore => "album_artist",
            Self::AlbumArtistSpace => "album artist",
            Self::Performer => "performer",
            Self::Composer => "composer",
            Self::Arranger => "arranger",
            Self::Edition => "edition",
            Self::Version => "version",
            Self::Date => "date",
            Self::OriginalDate => "originaldate",
            Self::OriginalYear => "originalyear",
            Self::Year => "year",
            Self::DiscNumber => "discnumber",
            Self::Disc => "disc",
            Self::TrackNumber => "tracknumber",
            Self::Track => "track",
            Self::CatalogNumber => "catalognumber",
            Self::CatalogNumberUnderscore => "catalog_number",
            Self::CatalogNumberSpace => "catalog number",
            Self::Media => "media",
        }
    }

    fn credit(self) -> bool {
        matches!(
            self,
            Self::Artist
                | Self::AlbumArtist
                | Self::AlbumArtistUnderscore
                | Self::AlbumArtistSpace
                | Self::Performer
                | Self::Composer
                | Self::Arranger
        )
    }
}

const MAX_FIELDS: usize = 23;

pub struct Permission {
    pub track: String,
    pub version: String,
    pub fields: Vec<Field>,
}

pub struct LabelDecision {
    pub pictures: PictureDecision,
    /// One entry per approved slot, including an empty field list when
    /// the decision permits only the picture for a particular recording.
    pub permissions: Vec<Permission>,
}

pub struct Original {
    pub field: Field,
    /// Empty only for an approved key missing in the recording.
    pub values: Vec<String>,
}

pub struct LabelPage<'a> {
    pictures: PicturePage<'a>,
    labels: Vec<Vec<Original>>,
}

fn project(tags: &V, fields: &[Field]) -> Result<Vec<Original>> {
    if !matches!(tags, V::Object(_)) || fields.len() > MAX_FIELDS {
        return Err(BAD);
    }
    let mut remaining = 32768usize;
    let mut credits = 32usize;
    let mut originals = Vec::new();
    for (index, &field) in fields.iter().enumerate() {
        if fields[..index].contains(&field) {
            return Err(BAD);
        }
        let mut values = Vec::new();
        if let Some(raw) = tags.get(field.key()) {
            let labels = raw.as_array().ok_or(BAD)?;
            if labels.is_empty() {
                return Err(BAD);
            }
            if field.credit() {
                credits = credits.checked_sub(labels.len()).ok_or(BAD)?;
            } else if labels.len() != 1 {
                return Err(BAD);
            }
            let limit = if matches!(field, Field::Title | Field::Album) {
                512
            } else {
                120
            };
            for label in labels {
                let s = label.as_str().ok_or(BAD)?;
                remaining = remaining.checked_sub(s.len()).ok_or(BAD)?;
                if s.len() > 4 * limit
                    || s.chars().count() > limit
                    || s.chars().all(|c| c.is_whitespace() || c == '\u{200b}')
                    || s.chars().any(|c| {
                        c.is_control()
                            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}'
                                | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    })
                {
                    return Err(BAD);
                }
                values.push(s.to_owned());
            }
        }
        originals.push(Original { field, values });
    }
    Ok(originals)
}

impl<'a> Pending<'a> {
    /// The entire decision belongs to a single signed challenge and expiry.
    /// Validate exact row order before asking the publication for any tags.
    pub fn admit_labels(self, decision: LabelDecision) -> Result<LabelPage<'a>> {
        let LabelDecision {
            pictures,
            permissions,
        } = decision;
        if permissions.len() != pictures.rows.len()
            || !(1..=16).contains(&permissions.len())
            || permissions.iter().zip(&pictures.rows).any(|(p, row)| {
                p.track != row.track || p.version != row.version || p.fields.len() > MAX_FIELDS
            })
        {
            return Err(BAD);
        }
        let pictures = self.admit_pictures(pictures)?;
        let mut labels = Vec::with_capacity(permissions.len());
        for (slot, p) in permissions.iter().enumerate() {
            if p.fields.is_empty() {
                labels.push(Vec::new());
            } else {
                labels.push(pictures.project(slot, |tags| project(tags, &p.fields))?);
            }
        }
        Ok(LabelPage { pictures, labels })
    }
}

impl LabelPage<'_> {
    pub fn visit(&self) -> &Visit {
        self.pictures.visit()
    }

    /// Deliver label values only alongside their exact admitted image,
    /// under the same lifetime and withdrawal check. The callback must be
    /// short, non-reentrant, and discard all staging on rejection.
    pub fn present(
        &mut self,
        expected: &Visit,
        slot: usize,
        commit: impl FnOnce(&Visit, usize, &str, &[u8], &[Original]) -> bool,
    ) -> Result<()> {
        let labels = &self.labels;
        self.pictures
            .present(expected, slot, |visit, i, document, pixels| {
                i == slot
                    && labels
                        .get(i)
                        .is_some_and(|row| commit(visit, i, document, pixels, row))
            })
    }
}

// Keep the position of each native key even when it is absent. This is
// verification only. The visible fields still require separate permission.
pub(super) fn album_identity(tags: &V) -> Result<Vec<Vec<V>>> {
    use Field::*;
    let labels = project(
        tags,
        &[Album, AlbumArtist, AlbumArtistUnderscore, AlbumArtistSpace],
    )?;
    if labels[0].values.is_empty() || labels[1..].iter().all(|row| row.values.is_empty()) {
        return Err(BAD);
    }
    Ok(labels
        .into_iter()
        .map(|row| row.values.into_iter().map(V::Str).collect())
        .collect())
}

/// Authenticate as one independent decision. Each member describes
/// verification evidence, never permission to display that member.
pub struct LabelAlbumDecision {
    pub page: LabelDecision,
    pub release: String,
    pub records: Vec<super::album::Member>,
    /// Zero-based slot of the nominated image on this visible page.
    pub representative: usize,
}

pub struct LabelAlbumPage<'a> {
    page: LabelPage<'a>,
    release: String,
    representative: usize,
}

impl<'a> Pending<'a> {
    /// An ordinary, picture-only or labels-only decision cannot be
    /// upgraded to an album decision after admission.
    pub fn admit_label_album(self, policy: LabelAlbumDecision) -> Result<LabelAlbumPage<'a>> {
        let LabelAlbumDecision {
            page,
            release,
            records,
            representative,
        } = policy;
        if !(2..=4096).contains(&records.len())
            || representative >= self.slots.len()
            || !crate::catalog::display::hex(&release, 32)
        {
            return Err(BAD);
        }
        let roster = super::album::Roster::from(&self);
        let page = self.admit_labels(page)?;
        roster.verify(
            page.pictures.verified_page(),
            &records,
            representative,
            Some(&release),
        )?;
        Ok(LabelAlbumPage {
            page,
            release,
            representative,
        })
    }
}

impl LabelAlbumPage<'_> {
    pub fn visit(&self) -> &Visit {
        self.page.visit()
    }

    /// Only the representative callback carries the approved release key.
    /// Stage the entire page under this visit before displaying anything.
    /// The callback is synchronous and must not block or reenter.
    pub fn present(
        &mut self,
        expected: &Visit,
        slot: usize,
        commit: impl FnOnce(&Visit, usize, &str, &[u8], &[Original], Option<&str>) -> bool,
    ) -> Result<()> {
        let release = (slot == self.representative).then_some(self.release.as_str());
        self.page
            .present(expected, slot, |visit, i, doc, pixels, labels| {
                commit(visit, i, doc, pixels, labels, release)
            })
    }
}
