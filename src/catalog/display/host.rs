//! Trusted publisher and display host. No listener, client request or
//! playback receipt can supply the operator's separate approval.
use super::{
    hex,
    issuer::{Decision, Issuer, Peer},
    store::{Store, StoredPage},
    string, Origin, Publication, Result, Visit, Withdrawal, BAD, CHANGED,
};
use std::time::{Instant, SystemTime};

const MAX_ROWS: usize = 16;

/// Only for a publisher independently authorized to inspect this catalog.
/// A candidate contains no label or path and conveys no display permission.
pub struct Candidate {
    pub track: String,
    pub version: String,
    pub cover: Option<(Origin, String)>,
}

impl Publication {
    /// Inspect only the exact copies chosen by the local publisher. The
    /// caller must separately authorize preparation, even for a cache hit.
    pub fn candidates(
        &self,
        pin: &str,
        generation: &str,
        recordings: &[(&str, &str)],
        mut current: impl FnMut() -> bool,
    ) -> Result<Vec<Candidate>> {
        if pin != self.pin || !(1..=MAX_ROWS).contains(&recordings.len()) || !current() {
            return Err(BAD);
        }
        let index = self.engine.selected_index(generation)?;
        let mut rows = Vec::with_capacity(recordings.len());
        for (i, &(track, version)) in recordings.iter().enumerate() {
            if !hex(track, 32)
                || !hex(version, 64)
                || recordings[..i].iter().any(|r| r.0 == track)
                || !current()
            {
                return Err(BAD);
            }
            let entry = index.raw(index.entry(track)?)?;
            let data = entry.get("data").ok_or(BAD)?;
            if string(data, "id")? != track || string(data, "version")? != version {
                return Err(CHANGED);
            }
            let cover = match (
                string(data, "cover"),
                entry.get("embedded").and_then(|v| v.as_bool()),
            ) {
                (Ok(digest), Some(embedded)) if hex(digest, 64) => Some((
                    if embedded {
                        Origin::Embedded
                    } else {
                        Origin::External
                    },
                    digest.into(),
                )),
                _ => None,
            };
            rows.push(Candidate {
                track: track.into(),
                version: version.into(),
                cover,
            });
        }
        self.engine.active(true)?;
        if !current() {
            return Err(CHANGED);
        }
        Ok(rows)
    }
}

/// An explicit local decision for schema 1 text on every listed copy.
/// Each optional cover independently names the permitted encoded source
/// and origin. No wildcard, implied images or permissions for other fields.
pub struct Rule {
    pub track: String,
    pub version: String,
    pub cover: Option<(Origin, String)>,
}

/// One decision. A preparation witness cannot serve as a display rule.
pub struct Consent {
    pub peer: Peer,
    pub challenge: String,
    pub expires: SystemTime,
    pub rows: Vec<Rule>,
}

/// Keep one host per authenticated attachment. Dropping the host also
/// withdraws any active page, including a page held by a different worker.
#[derive(Default)]
pub struct Host(Issuer);

pub struct Session<'a> {
    visit: Visit,
    page: StoredPage<'a>,
    stop: Withdrawal,
}

impl Host {
    pub fn withdraw(&mut self) {
        self.0.withdraw();
    }

    /// The host authenticates the peer independently. Only a trusted local
    /// control may supply consent. It receives no proposed decisions or
    /// descriptors from this function. The callback may retain a withdrawal
    /// handle for immediate revocation, including during approval.
    pub fn open<'a>(
        &mut self,
        store: &'a Store<'a>,
        peer: Peer,
        slots: &[usize],
        cutoff: Instant,
        authorize: impl FnOnce(&str, Withdrawal) -> Option<Consent>,
    ) -> Result<Session<'a>> {
        self.withdraw();
        if slots.len() > MAX_ROWS {
            return Err(BAD);
        }
        let (request, stop) = self.0.begin(store, peer, slots, cutoff)?;
        let policy = authorize(request.challenge(), stop.clone()).ok_or(BAD)?;
        if policy.rows.len() != slots.len() {
            return Err(BAD);
        }
        let mut rows = Vec::with_capacity(slots.len());
        for (rule, &slot) in policy.rows.into_iter().zip(slots) {
            let prepared = &store.descriptors()[slot];
            if prepared.track != rule.track || prepared.version != rule.version {
                return Err(CHANGED);
            }
            let mut row = prepared.clone();
            match rule.cover {
                None => row.artwork = None,
                Some((origin, source)) => {
                    let art = row.artwork.as_ref().ok_or(CHANGED)?;
                    if art.origin != origin || art.source != source {
                        return Err(CHANGED);
                    }
                }
            }
            rows.push(row);
        }
        let (visit, page) = request.admit(Decision {
            peer: policy.peer,
            challenge: policy.challenge,
            expires: policy.expires,
            rows,
        })?;
        Ok(Session { visit, page, stop })
    }
}

impl Session<'_> {
    /// Capture this value when scheduling work. Never relabel an old slot.
    pub fn visit(&self) -> &Visit {
        &self.visit
    }

    /// Synchronous, non-reentrant local handoff under the withdrawal latch.
    /// Never perform I/O, block, or call withdraw here. A failed handoff
    /// invalidates the page. Callers clear their visible copies separately.
    pub fn present(
        &mut self,
        expected: &Visit,
        slot: usize,
        commit: impl FnOnce(&Visit, usize, &str, Option<&[u8]>) -> bool,
    ) -> Result<()> {
        if expected != &self.visit {
            return Err(BAD);
        }
        let mut accepted = false;
        let delivered = self.page.present(expected, slot, |doc, pixels| {
            accepted = commit(expected, slot, doc, pixels);
        });
        if !accepted {
            self.stop.withdraw();
            return Err(CHANGED);
        }
        delivered
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.stop.withdraw();
    }
}
