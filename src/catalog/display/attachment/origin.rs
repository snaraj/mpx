//! In-process MPXT/MPXD v1 producer. It never authenticates,
//! enrolls or opens a stream. Attach only to a separately trusted host.
#![forbid(unsafe_code)]
#[path = "encode.rs"]
mod encode;
#[path = "policy.rs"]
mod policy;
use crate::display::{
    issuer::{
        album::Group,
        gallery::{Association, GalleryDecision, GalleryPage, Nomination},
        originals::{FieldGrant, Fields},
        pictures::{PictureDecision, PicturePage, PictureRule},
        Decision, Issuer, Peer, Pending,
    },
    store::Store,
    Approval, Origin, Visit, Withdrawal,
};
use policy::{digest, Endpoints, Expected, Offer, Row};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub type Digest = [u8; 32];

#[derive(Clone, PartialEq, Eq)]
pub struct Attachment {
    pub peer: Peer,
    /// Fingerprints of the verified server and device certificates.
    pub server: Digest,
    pub device: Digest,
    /// SHA-256 of each authenticated role's canonical public key (SPKI).
    /// Derive the endpoint keys from their verified certificates. Require
    /// distinct keys, including a separately provisioned operator key.
    pub server_key: Digest,
    pub device_key: Digest,
    pub operator: Digest,
    /// Fresh channel binding established independently on both peers.
    pub epoch: Digest,
}

/// A trusted host chooses the preparation slot. Identity, version, source
/// grant and frame digests must come from its independent expected policy.
#[derive(Clone)]
pub struct Selection {
    pub slot: usize,
    pub row: Approval,
    pub mask: u16,
    pub document: Digest,
    pub fields: Fields,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Schema1,
    Pictures,
}

#[derive(Clone)]
pub struct Plan {
    pub attachment: Attachment,
    pub scope: Scope,
    pub rows: Vec<Selection>,
    pub issued: u64,
    pub expires: u64,
    pub cutoff: Instant,
}

pub enum Action {
    Row,
    Retire,
    Cancel,
}

/// The host must already have authenticated this exact attachment. It
/// serializes cancellation and final local staging with current authority,
/// interrupts pending work on loss and clears staged and visible copies.
/// Never wait for another callback to notice that the connection was lost.
pub trait Channel {
    /// Called before validating a replacement, even when no offer can be prepared.
    fn reset(&mut self);
    /// Current host-owned binding, independent of the plan. No I/O or locks.
    fn current(&self) -> Option<&Attachment>;

    /// Verify independently pinned device and operator signatures over
    /// the 180-byte binding and spend the challenge once. Check exact plan
    /// bytes against independent policy. Never send the local plan to peers.
    /// Return SHA-256 of the independently approved binding on success.
    /// On rejection or doubt return None. Hashing this argument alone is
    /// never evidence of approval. Keep the stop handle until clearance.
    fn authorize(&mut self, binding: &[u8], plan: &[u8], stop: Withdrawal) -> Option<Digest>;

    /// A synchronous copy of one whole payload under the publication latch.
    /// No I/O, blocking or reentry. Reject if the attachment has changed.
    fn stage(&mut self, visit: &Visit, payload: &[u8]) -> bool;

    /// Outside the latch. Recheck the exact staged visit and current
    /// transport, enforce cancellation and both deadlines during transfer.
    fn flush(&mut self, visit: &Visit) -> bool;

    /// The host drives the sequence. There is no device-selected index.
    fn action(&mut self, remaining: usize) -> Action;

    /// Retire only this attempted attachment, including any partial output.
    /// May run before authorize if the attempted challenge was abandoned.
    fn clear(&mut self, challenge: &str);
}

fn wall() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |d| d.as_secs())
}

fn raw(hex: &str) -> Option<Digest> {
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return None;
    }
    let mut d = [0u8; 32];
    for (byte, pair) in d.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(d)
}

fn live(link: &impl Channel, p: &Plan, issued: u64) -> Option<u64> {
    let t = wall();
    (link.current() == Some(&p.attachment)
        && Instant::now() < p.cutoff
        && (issued..p.expires).contains(&t))
    .then_some(t)
}

impl Plan {
    // Canonical local operator statement. Exact all-or-nothing field
    // policy for v1. No supplemental field can be silently dropped.
    fn statement<'a>(&'a self, challenge: &str, issued: u64) -> Option<(Vec<u8>, Vec<Row<'a>>)> {
        let a = &self.attachment;
        let pictures = self.scope == Scope::Pictures;
        let mut bytes = b"MPX/display/origin/1\0".to_vec();
        bytes.extend(challenge.as_bytes());
        bytes.extend(issued.to_be_bytes());
        bytes.extend(self.expires.to_be_bytes());
        for d in [a.server, a.device, a.operator, a.epoch] {
            bytes.extend(d);
        }
        for s in [
            &a.peer.device,
            &a.peer.library,
            &a.peer.publication,
            &a.peer.generation,
        ] {
            bytes.push(u8::try_from(s.len()).ok()?);
            bytes.extend(s.as_bytes());
        }
        bytes.extend([if pictures { 2 } else { 1 }, self.rows.len() as u8]);
        let mut rows = Vec::with_capacity(self.rows.len());
        for (i, chosen) in self.rows.iter().enumerate() {
            let f = chosen.fields;
            if f.disc || f.track || f.catalog_number || f.media {
                return None;
            }
            let r = &chosen.row;
            let mask = chosen.mask;
            bytes.extend([i as u8, u8::try_from(chosen.slot).ok()?, 0]);
            bytes.extend(mask.to_be_bytes());
            bytes.extend(r.track.as_bytes());
            bytes.extend(r.version.as_bytes());
            bytes.extend(chosen.document);
            let pixels = match &r.artwork {
                Some(art) => {
                    if !(1..=128).contains(&art.width) || !(1..=128).contains(&art.height) {
                        return None;
                    }
                    bytes.extend([
                        match art.origin {
                            Origin::Embedded => 1,
                            Origin::External => 2,
                        },
                        art.width as u8,
                        art.height as u8,
                    ]);
                    bytes.extend(raw(&art.source)?);
                    raw(&art.revision)?
                }
                None if pictures => return None,
                None => {
                    bytes.push(0);
                    digest(&[])
                }
            };
            bytes.extend(pixels);
            rows.push(Row {
                track: &r.track,
                version: &r.version,
                mask,
                picture_only: pictures,
                document: chosen.document,
                pixels,
            });
        }
        Some((bytes, rows))
    }

    fn open<'s>(&self, pending: Pending<'s>, challenge: &str) -> Option<Approved<'s>> {
        let expires = UNIX_EPOCH.checked_add(Duration::from_secs(self.expires))?;
        let peer = self.attachment.peer.clone();
        let challenge = challenge.to_owned();
        match self.scope {
            Scope::Pictures => {
                let rows = self
                    .rows
                    .iter()
                    .map(|chosen| {
                        let r = &chosen.row;
                        Some(PictureRule {
                            track: r.track.clone(),
                            version: r.version.clone(),
                            artwork: r.artwork.clone()?,
                        })
                    })
                    .collect::<Option<Vec<_>>>()?;
                pending
                    .admit_pictures(PictureDecision {
                        peer,
                        challenge,
                        expires,
                        rows,
                    })
                    .ok()
                    .map(Approved::Pictures)
            }
            Scope::Schema1 => {
                let rows = self.rows.iter().map(|s| s.row.clone()).collect();
                let page = Decision {
                    peer,
                    challenge,
                    expires,
                    rows,
                };
                let fields = self
                    .rows
                    .iter()
                    .map(|s| FieldGrant {
                        track: s.row.track.clone(),
                        version: s.row.version.clone(),
                        permit: s.fields,
                    })
                    .collect();
                let groups: Vec<_> = self
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.mask != 0)
                    .map(|(representative, s)| Group {
                        members: s.mask,
                        representative,
                    })
                    .collect();
                let association = if groups.is_empty() {
                    Association::Recordings
                } else {
                    Association::Albums(groups)
                };
                pending
                    .admit_gallery(GalleryDecision {
                        page,
                        fields,
                        association,
                    })
                    .ok()
                    .map(Approved::Gallery)
            }
        }
    }
}

enum Approved<'a> {
    Gallery(GalleryPage<'a>),
    Pictures(PicturePage<'a>),
}
impl Approved<'_> {
    fn visit(&self) -> &Visit {
        match self {
            Self::Gallery(p) => p.visit(),
            Self::Pictures(p) => p.visit(),
        }
    }

    fn present(
        &mut self,
        v: &Visit,
        slot: usize,
        callback: impl FnOnce(&str, Option<&[u8]>, Option<u16>) -> bool,
    ) -> bool {
        match self {
            Self::Gallery(p) => p.present(v, slot, |r| {
                if r.visit != v || r.slot != slot || r.originals.is_some() {
                    return false;
                }
                let mask = match r.nomination {
                    Some(Nomination::Members(_)) => return false,
                    Some(Nomination::Mask(mask)) => Some(mask),
                    None => None,
                };
                callback(r.document, r.pixels, mask)
            }),
            Self::Pictures(p) => p.present(v, slot, |key, i, d, rgb| {
                key == v && i == slot && callback(d, Some(rgb), None)
            }),
        }
        .is_ok()
    }
}

// Outside the staging latch only. The platform host must also interrupt
// the transport while a flush is pending. Neither check substitutes for it.
fn retained(stop: &Withdrawal) -> bool {
    stop.0.lock().is_ok_and(|latch| !latch.withdrawn)
}

/// One fresh challenge and one authorization. Return true only for complete
/// delivery followed by explicit retirement. Every other result clears.
pub fn serve(issuer: &mut Issuer, store: &Store<'_>, p: &Plan, link: &mut impl Channel) -> bool {
    issuer.withdraw();
    let a = &p.attachment;
    let issued = p.issued;
    if live(link, p, issued).is_none()
        || !(1..=16).contains(&p.rows.len())
        || a.server_key == a.operator
        || a.device_key == a.operator
        || a.server_key == a.device_key
        || a.server == a.device
        || [
            a.server,
            a.device,
            a.server_key,
            a.device_key,
            a.operator,
            a.epoch,
        ]
        .contains(&[0; 32])
    {
        return false;
    }
    for chosen in &p.rows {
        let Some(known) = store.descriptors().get(chosen.slot) else {
            return false;
        };
        let r = &chosen.row;
        if known.track != r.track
            || known.version != r.version
            || (r.artwork.is_some() && r.artwork != known.artwork)
        {
            return false;
        }
    }
    let slots: Vec<_> = p.rows.iter().map(|s| s.slot).collect();
    let Ok((pending, stop)) = issuer.begin(store, a.peer.clone(), &slots, p.cutoff) else {
        return false;
    };
    let challenge = pending.challenge().to_owned();
    let result = (|| -> Option<bool> {
        let (statement, rows) = p.statement(&challenge, issued)?;
        let offer = Offer::new(
            &challenge,
            Expected {
                publication: digest(a.peer.publication.as_bytes()),
                generation: digest(a.peer.generation.as_bytes()),
                library: digest(a.peer.library.as_bytes()),
                policy: digest(&statement),
                rows: &rows,
            },
            Endpoints {
                host: a.server,
                device: a.device,
                epoch: a.epoch,
            },
            issued,
            p.expires,
            p.cutoff,
        )?;
        live(link, p, issued)?;
        let request = offer.binding();
        if request.len() != 180
            || request[4..36] != *challenge.as_bytes()
            || request[36..44] != issued.to_be_bytes()
            || request[44..52] != p.expires.to_be_bytes()
        {
            return None;
        }
        let mut policy = offer.spend(
            |binding| link.authorize(binding, &statement, stop.clone()) == Some(digest(binding)),
            wall,
        )?;
        live(link, p, issued)?;
        let mut approved = p.open(pending, &challenge)?;
        let visit = approved.visit().clone();
        // A gallery may retain recording rights when a proposed group
        // cannot be proved. The signed table cannot be narrowed in place.
        // Compare all nominations before staging even the table header.
        for (slot, expected) in p.rows.iter().enumerate() {
            if expected.mask != 0 {
                live(link, p, issued)?;
                if !approved.present(&visit, slot, |_, pixels, mask| {
                    pixels.is_some() && mask == Some(expected.mask)
                }) {
                    return None;
                }
            }
        }
        let count = rows.len();
        let mut index = 0;
        let mut table = true;
        loop {
            live(link, p, issued)?;
            let retire = if table {
                false
            } else {
                match link.action(count - index) {
                    Action::Retire => true,
                    Action::Row if index < count => false,
                    _ => return None,
                }
            };
            let slot = if retire { 0 } else { index };
            // The server's withdrawal latch covers the exact local handoff,
            // including the table and the voluntary retirement envelope.
            if !approved.present(&visit, slot, |document, pixels, mask| {
                let mut staged = None;
                let stage = |bytes: &[u8]| {
                    staged = Some(bytes.to_vec());
                    true
                };
                let check = || live(link, p, issued);
                let valid = if table {
                    policy.table(check, stage)
                } else {
                    let frame = if retire {
                        encode::retire(&challenge)
                    } else {
                        encode::row(&challenge, index, count, mask, document, pixels)
                    };
                    let Some(frame) = frame else { return false };
                    policy.next(check, &frame, stage)
                };
                valid
                    && Instant::now() < visit.deadline
                    && live(link, p, issued).is_some()
                    && staged.is_some_and(|body| link.stage(&visit, &body))
            }) || live(link, p, issued).is_none()
                || Instant::now() >= visit.deadline
                || !retained(&stop)
                || !link.flush(&visit)
                || !retained(&stop)
            {
                policy.stop();
                return None;
            }
            if retire {
                return Some(index == count);
            }
            if table {
                table = false
            } else {
                index += 1
            }
        }
    })();
    stop.withdraw();
    link.clear(&challenge);
    result == Some(true)
}
