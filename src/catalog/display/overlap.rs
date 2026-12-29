//! Prepare consecutive windows under one uninterrupted offline authorization.
use super::super::{sha256, Publication, Result, BAD, CHANGED};
use super::{Store, Witness};

type Raster = (usize, usize, Vec<u8>);

/// A trusted publisher owns one pager per preparation permission and decoder.
/// This carries no display grants or visits. Drop it on permission loss.
pub struct Pager<'a, C, D> {
    publication: &'a Publication,
    current: C,
    decode: D,
    previous: Option<Store<'a>>,
    retired: bool,
}

impl Publication {
    /// Supply a permanent withdrawal check and a fixed trusted decoder.
    /// The decoder must monitor the same check during I/O.
    pub fn pager<C, D>(&self, pin: &str, mut current: C, decode: D) -> Result<Pager<'_, C, D>>
    where
        C: FnMut() -> bool,
        D: FnMut(&[u8]) -> Result<Raster>,
    {
        if pin != self.pin || !current() {
            return Err(BAD);
        }
        self.engine.active(true)?;
        Ok(Pager {
            publication: self,
            current,
            decode,
            previous: None,
            retired: false,
        })
    }
}

impl<'a, C, D> Pager<'a, C, D>
where
    C: FnMut() -> bool,
    D: FnMut(&[u8]) -> Result<Raster>,
{
    pub fn retire(&mut self) {
        self.retired = true;
        self.previous = None;
    }

    /// Replace the previous window. The borrow forces all dependent pages
    /// to finish before reuse. Withdraw visits and clear visible copies too.
    /// Every new witness is checked even when the pixels are reusable.
    pub fn advance(&mut self, rows: Vec<Witness>) -> Result<&Store<'a>> {
        if self.retired {
            return Err(CHANGED);
        }
        self.retired = true;
        let mut old = self.previous.take();
        if !(1..=16).contains(&rows.len()) {
            return Err(BAD);
        }
        let publication = self.publication;
        let decode = &mut self.decode;
        let next =
            publication.prepare_page(&publication.pin, rows, &mut self.current, |encoded| {
                // prepare_page has already checked this exact source, origin,
                // container and digest against a new witness and a fresh read.
                if let Some(previous) = &mut old {
                    let source = sha256(encoded);
                    let known = previous
                        .rows
                        .iter()
                        .filter_map(|r| r.artwork.as_ref())
                        .find(|art| art.source == source);
                    if let Some(art) = known {
                        if let Some(rgb) = previous.pixels.remove(&art.revision) {
                            return Ok((art.width, art.height, rgb.into_vec()));
                        }
                    }
                }
                decode(encoded)
            })?;
        self.retired = false;
        Ok(self.previous.insert(next))
    }
}
