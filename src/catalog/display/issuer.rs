//! In-process admission for one authenticated display attachment. The host
//! authenticates the peer and obtains a separate, trusted policy decision.
//! No value in a listener request is evidence of either.
#[path = "album.rs"]
pub mod album;

#[path = "gallery.rs"]
pub mod gallery;

#[path = "originals.rs"]
pub mod originals;

#[path = "labels.rs"]
pub mod labels;

#[path = "pictures.rs"]
pub mod pictures;

use super::super::Disclosure;
use super::{Approval, Result, Store, StoredPage, Visit, Withdrawal, BAD, CHANGED};
use crate::storage::nonce;
use std::time::{Duration, Instant, SystemTime};

const LIMIT: Duration = Duration::from_secs(300);

#[derive(Clone, PartialEq, Eq)]
pub struct Peer {
    pub device: String,
    pub library: String,
    /// Digest of the complete immutable publication.
    pub publication: String,
    /// Generation of the catalog used to populate the shelf.
    pub generation: String,
}

/// Obtained from the trusted display authority, never from the requesting
/// device. The host must authenticate the complete decision as a unit.
pub struct Decision {
    pub peer: Peer,
    pub challenge: String,
    pub expires: SystemTime,
    pub rows: Vec<Approval>,
}

/// One owner for the active or pending page. Replacing a page, dropping
/// this owner or explicitly withdrawing retires any outstanding work.
#[derive(Default)]
pub struct Issuer {
    active: Option<Withdrawal>,
}

pub struct Pending<'a> {
    store: &'a Store<'a>,
    peer: Peer,
    slots: Vec<usize>,
    challenge: String,
    start: Instant,
    wall: SystemTime,
    cutoff: Instant,
    stop: Withdrawal,
}

pub(in crate::catalog::display) struct Window {
    last: SystemTime,
    expires: SystemTime,
}

impl Window {
    pub(in crate::catalog::display) fn current(&mut self, now: SystemTime) -> bool {
        if now < self.last || now >= self.expires {
            return false;
        }
        self.last = now;
        true
    }
}

impl Drop for Issuer {
    fn drop(&mut self) {
        self.withdraw();
    }
}

impl Issuer {
    pub fn withdraw(&mut self) {
        if let Some(stop) = self.active.take() {
            stop.withdraw();
        }
    }

    /// Begin with the host's independently authenticated binding, earlier
    /// transport cutoff and exact visible slots in display order. Even a
    /// failed replacement ends the previous page.
    pub fn begin<'a>(
        &mut self,
        store: &'a Store<'a>,
        peer: Peer,
        slots: &[usize],
        cutoff: Instant,
    ) -> Result<(Pending<'a>, Withdrawal)> {
        self.withdraw();
        let start = Instant::now();
        let wall = SystemTime::now();
        if cutoff <= start
            || !super::super::token(&peer.device)
            || !super::super::token(&peer.library)
            || peer.publication != store.publication.pin
            || peer.generation != store.publication.engine.catalog_generation()?
            || !(1..=store.rows.len()).contains(&slots.len())
        {
            return Err(BAD);
        }
        let mut seen = [false; 32];
        for &slot in slots {
            if slot >= store.rows.len() || std::mem::replace(&mut seen[slot], true) {
                return Err(BAD);
            }
        }
        let challenge = nonce()?;
        let stop = Withdrawal(Default::default());
        self.active = Some(stop.clone());
        Ok((
            Pending {
                store,
                peer,
                slots: slots.into(),
                challenge,
                start,
                wall,
                cutoff,
                stop: stop.clone(),
            },
            stop,
        ))
    }
}

impl<'a> Pending<'a> {
    /// Correlates one decision. Knowledge of this value grants no access.
    pub fn challenge(&self) -> &str {
        &self.challenge
    }

    /// Consumes this request on success or failure. A later decision needs
    /// a new challenge, including after a host restart. Never extend the
    /// lifetime by time spent waiting for consent or preparing the page.
    pub fn admit(self, decision: Decision) -> Result<(Visit, StoredPage<'a>)> {
        self.admit_with(decision, Disclosure::Ordinary)
    }

    fn admit_with(
        self,
        decision: Decision,
        disclosure: Disclosure,
    ) -> Result<(Visit, StoredPage<'a>)> {
        if decision.peer != self.peer
            || decision.challenge != self.challenge
            || decision.rows.len() != self.slots.len()
        {
            return Err(BAD);
        }
        let remaining = decision
            .expires
            .duration_since(self.wall)
            .map_err(|_| BAD)?;
        if remaining.is_zero() || remaining > LIMIT {
            return Err(BAD);
        }
        let deadline = self
            .cutoff
            .min(self.start.checked_add(remaining).ok_or(BAD)?);
        {
            let mut stop = self.stop.0.lock().map_err(|_| CHANGED)?;
            let mut window = Window {
                last: self.wall,
                expires: decision.expires,
            };
            if stop.withdrawn || Instant::now() >= deadline || !window.current(SystemTime::now()) {
                return Err(CHANGED);
            }
            stop.wall = Some(window);
        }
        for (&slot, row) in self.slots.iter().zip(&decision.rows) {
            let known = &self.store.rows[slot];
            if row.track != known.track || row.version != known.version {
                return Err(BAD);
            }
        }
        let visit = Visit {
            device: self.peer.device,
            library: self.peer.library,
            publication: self.peer.publication,
            visit: self.challenge,
            deadline,
        };
        // Both modes require the prepared descriptor for every approved
        // picture. Only ordinary rows allow a text-only narrowing.
        let (mut stored, _) = self
            .store
            .approve_with(visit.clone(), decision.rows, disclosure)?;
        stored.page.stop = self.stop;
        drop(stored.page.checked(&visit)?);
        Ok((visit, stored))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wall_time_does_not_move_back_or_reach_expiry() {
        let t = SystemTime::UNIX_EPOCH;
        let mut w = Window {
            last: t,
            expires: t + Duration::from_secs(2),
        };
        assert!(w.current(t + Duration::from_secs(1)));
        assert!(!w.current(t));
        assert!(!w.current(w.expires));
    }
}
