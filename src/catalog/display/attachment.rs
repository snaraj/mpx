//! Optional display attachment for a trusted publisher. See docs/display.md.
//! This translates already authenticated local policy. It offers no input
//! parser, enrollment, signatures, credential handling or endpoint.
#![forbid(unsafe_code)]
use super::{
    hex,
    issuer::{originals::Fields, Issuer},
    project,
    store::{Store, Witness},
    token, Disclosure, Origin, Publication, Result, Visit, Withdrawal,
};
#[path = "attachment/origin.rs"]
mod origin;
pub use origin::{Action, Attachment, Channel, Digest};
use origin::{Plan, Scope, Selection};
use std::cell::Cell;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, PartialEq, Eq)]
pub struct Recording {
    pub track: String,
    pub version: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Cover {
    pub origin: Origin,
    pub source: String,
}

/// Local permission for catalog inspection, optionally the exact original
/// schema 1 labels and/or cache entry. No permission to share any result.
#[derive(Clone)]
pub struct Inspect {
    pub recording: Recording,
    pub schema1: bool,
    /// Allows local release proof, never export of its extra inputs.
    pub verify_edition: bool,
    pub cover: Option<Cover>,
}

#[derive(Clone)]
pub struct Preparation {
    pub library: String,
    pub publication: String,
    pub generation: String,
    /// Immutable required set in preparation order. Never a wildcard.
    pub rows: Vec<Inspect>,
}

/// Operator-chosen intent to approve, still subject to a fresh decision.
/// Schema1 includes the complete permitted original role set. It cannot
/// express a partial grant for an alias, credit, catalog or medium.
#[derive(Clone)]
pub enum Intent {
    Schema1 { cover: Option<Cover>, members: u16 },
    Picture(Cover),
}

#[derive(Clone)]
pub struct Rule {
    pub recording: Recording,
    pub intent: Intent,
}

#[derive(Clone)]
pub struct DisclosurePlan {
    pub attachment: Attachment,
    pub issued: u64,
    pub expires: u64,
    pub cutoff: Instant,
    /// Exact presentation order, including each independent nomination.
    pub rows: Vec<Rule>,
}

/// Host-local failure stages only. Never report which identities, labels
/// or source bytes were missing or invalid to the requesting peer.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Disabled,
    Mismatch,
    Source,
    Projection,
    Visit,
}
type Outcome<T> = std::result::Result<T, Refusal>;

impl Intent {
    fn cover(&self) -> Option<&Cover> {
        match self {
            Self::Schema1 { cover, .. } => cover.as_ref(),
            Self::Picture(c) => Some(c),
        }
    }
    fn mask(&self) -> u16 {
        match self {
            Self::Schema1 { members, .. } => *members,
            Self::Picture(_) => 0,
        }
    }
    fn scope(&self) -> Scope {
        match self {
            Self::Schema1 { .. } => Scope::Schema1,
            Self::Picture(_) => Scope::Pictures,
        }
    }
}

fn match_rules(
    source: &Preparation,
    plan: &DisclosurePlan,
    visible: &[Recording],
) -> Option<Vec<usize>> {
    let identity = &plan.attachment;
    let peer = &identity.peer;
    let n = visible.len();
    if !(1..=16).contains(&n)
        || source.rows.len() != n
        || plan.rows.len() != n
        || !token(&peer.device)
        || !token(&peer.library)
        || !hex(&peer.publication, 64)
        || !hex(&peer.generation, 64)
        || source.library != peer.library
        || source.publication != peer.publication
        || source.generation != peer.generation
        || !(1..=300).contains(&plan.expires.checked_sub(plan.issued)?)
        || identity.server == identity.device
        || identity.server_key == identity.operator
        || identity.operator == identity.device_key
        || identity.server_key == identity.device_key
        || [
            identity.server,
            identity.device,
            identity.server_key,
            identity.device_key,
            identity.operator,
            identity.epoch,
        ]
        .contains(&[0; 32])
    {
        return None;
    }
    let mut order = Vec::with_capacity(n);
    let mut used = 0;
    for (i, rule) in plan.rows.iter().enumerate() {
        let key = &rule.recording;
        let slot = source.rows.iter().position(|s| s.recording == *key)?;
        let permitted = &source.rows[slot];
        let mask = rule.intent.mask();
        let image = rule.intent.cover();
        if !hex(&key.track, 32)
            || !hex(&key.version, 64)
            || *key != visible[i]
            || visible[..i].iter().any(|r| r.track == key.track)
            || rule.intent.scope() != plan.rows[0].intent.scope()
            || (rule.intent.scope() == Scope::Schema1 && !permitted.schema1)
            || image.is_some_and(|c| !hex(&c.source, 64) || permitted.cover.as_ref() != Some(c))
            || (mask != 0
                && (image.is_none()
                    || mask & (1 << i) == 0
                    || u32::from(mask) >> n != 0
                    || used & mask != 0))
        {
            return None;
        }
        used |= mask;
        order.push(slot);
    }
    if order
        .iter()
        .enumerate()
        .any(|(i, &slot)| used & (1 << i) != 0 && !source.rows[slot].verify_edition)
    {
        return None;
    }
    Some(order)
}

// Recheck both independent eligibility decisions and identity throughout
// preparation and the real attachment. A failed current check is terminal.
struct Gated<'a, C, F> {
    channel: &'a mut C,
    plan: &'a DisclosurePlan,
    eligible: F,
    prior: Cell<Option<SystemTime>>,
}

impl<C: Channel, F: Fn() -> bool> Channel for Gated<'_, C, F> {
    fn current(&self) -> Option<&Attachment> {
        let sample = |last: SystemTime| {
            let now = SystemTime::now();
            let seconds = now.duration_since(UNIX_EPOCH).ok()?.as_secs();
            (now >= last
                && (self.plan.issued..self.plan.expires).contains(&seconds)
                && Instant::now() < self.plan.cutoff)
                .then_some(now)
        };
        let before = sample(self.prior.take()?)?;
        let peer = self.channel.current()?;
        if *peer != self.plan.attachment || !(self.eligible)() {
            return None;
        }
        self.prior.set(Some(sample(before)?));
        Some(peer)
    }
    fn authorize(&mut self, binding: &[u8], statement: &[u8], stop: Withdrawal) -> Option<Digest> {
        self.current()?;
        let accepted = self.channel.authorize(binding, statement, stop)?;
        self.current()?;
        Some(accepted)
    }
    fn stage(&mut self, visit: &Visit, bytes: &[u8]) -> bool {
        self.current().is_some() && self.channel.stage(visit, bytes)
    }
    fn flush(&mut self, visit: &Visit) -> bool {
        self.current().is_some()
            && Instant::now() < visit.deadline
            && self.channel.flush(visit)
            && self.current().is_some()
            && Instant::now() < visit.deadline
    }
    fn action(&mut self, remaining: usize) -> Action {
        self.channel.action(remaining)
    }
    fn reset(&mut self) {
        self.channel.reset();
    }
    fn clear(&mut self, challenge: &str) {
        self.channel.clear(challenge);
    }
}

fn hash(bytes: &[u8]) -> Digest {
    let hex = crate::codec::sha256(bytes);
    std::array::from_fn(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).expect("digest"))
}

// The prepared result has no public data access. This computes only a
// prospective comparison value. Independent policy must verify or reject
// that value with the rest of the pending challenge before any handoff.
fn draft<'a>(
    publication: &'a Publication,
    source: &Preparation,
    plan: &DisclosurePlan,
    order: &[usize],
    current: impl Fn() -> bool,
    decode: impl FnMut(&[u8]) -> Result<(usize, usize, Vec<u8>)>,
) -> Outcome<(Store<'a>, Plan)> {
    use Refusal::{Disabled, Mismatch, Projection, Source};
    if !current() {
        return Err(Disabled);
    }
    let peer = &plan.attachment.peer;
    let ordered: Vec<_> = source
        .rows
        .iter()
        .map(|entry| {
            plan.rows
                .iter()
                .find(|r| r.recording == entry.recording)
                .ok_or(Mismatch)
        })
        .collect::<Outcome<_>>()?;
    let wanted: Vec<_> = ordered
        .iter()
        .filter_map(|rule| {
            rule.intent.cover().map(|c| {
                (
                    (
                        rule.recording.track.as_str(),
                        rule.recording.version.as_str(),
                    ),
                    c,
                )
            })
        })
        .collect();
    if !wanted.is_empty() {
        let keys: Vec<_> = wanted.iter().map(|(key, _)| *key).collect();
        let actual = publication
            .candidates(&peer.publication, &peer.generation, &keys, &current)
            .map_err(|_| Source)?;
        if actual.len() != wanted.len()
            || actual
                .iter()
                .zip(wanted)
                .any(|(got, ((track, version), approved))| {
                    got.track != track
                        || got.version != version
                        || got.cover.as_ref().is_none_or(|(kind, digest)| {
                            *kind != approved.origin || *digest != approved.source
                        })
                })
        {
            return Err(Source);
        }
    }
    let witnesses = ordered
        .iter()
        .map(|r| Witness {
            track: r.recording.track.clone(),
            version: r.recording.version.clone(),
            cover: r.intent.cover().map(|c| (c.origin, c.source.clone())),
        })
        .collect();
    let index = publication
        .engine
        .selected_index(&peer.generation)
        .map_err(|_| Source)?;
    let mut decode = decode;
    let store = publication
        .prepare_page(&peer.publication, witnesses, &current, |bytes| {
            // Source validation may have taken place since the previous poll.
            if !current() {
                return Err(super::CHANGED);
            }
            decode(bytes)
        })
        .map_err(|_| Source)?;
    let mut rows = Vec::with_capacity(order.len());
    let scope = plan.rows[0].intent.scope();
    for (&slot, rule) in order.iter().zip(&plan.rows) {
        if !current() {
            return Err(Disabled);
        }
        let row = store.descriptors().get(slot).ok_or(Source)?;
        if row.track != rule.recording.track
            || row.version != rule.recording.version
            || row.artwork.is_some() != rule.intent.cover().is_some()
            || row
                .artwork
                .as_ref()
                .zip(rule.intent.cover())
                .is_some_and(|(art, c)| art.source != c.source || art.origin != c.origin)
        {
            return Err(Source);
        }
        let entry = index
            .raw(index.entry(&row.track).map_err(|_| Source)?)
            .map_err(|_| Source)?;
        if !current() {
            return Err(Disabled);
        }
        let disclosure = if scope == Scope::Pictures {
            Disclosure::Pictures
        } else {
            Disclosure::Ordinary
        };
        let tile = project(&entry, row.clone(), disclosure).map_err(|_| Projection)?;
        if tile.art != row.artwork {
            return Err(Projection);
        }
        rows.push(Selection {
            slot,
            row: row.clone(),
            document: hash(tile.document.as_bytes()),
            mask: rule.intent.mask(),
            fields: Fields::default(),
        });
    }
    publication
        .engine
        .selected_index(&peer.generation)
        .map_err(|_| Source)?;
    if !current() {
        return Err(Disabled);
    }
    Ok((
        store,
        Plan {
            attachment: plan.attachment.clone(),
            scope,
            rows,
            issued: plan.issued,
            expires: plan.expires,
            cutoff: plan.cutoff,
        },
    ))
}

/// The host authenticates preparation and disclosure separately. Its
/// eligibility callback must continuously check both, including withdrawal,
/// outside and inside short callbacks. It can run under the publication
/// latch. Never block, do I/O or call back into withdrawal there.
/// A hint from the listening client
/// has no place here. Clear the prior attachment before starting, interrupt
/// on loss and never retry under a narrower scope automatically.
pub fn publish(
    issuer: &mut Issuer,
    publication: &Publication,
    visible: &[Recording],
    inspection: Option<&Preparation>,
    proposed: Option<&DisclosurePlan>,
    eligible: impl Fn() -> bool,
    decode: impl FnMut(&[u8]) -> Result<(usize, usize, Vec<u8>)>,
    channel: &mut impl Channel,
) -> Outcome<()> {
    issuer.withdraw();
    channel.reset();
    let source = inspection.ok_or(Refusal::Disabled)?;
    let plan = proposed.ok_or(Refusal::Disabled)?;
    if publication.pin != source.publication {
        return Err(Refusal::Mismatch);
    }
    let order = match_rules(source, plan, visible).ok_or(Refusal::Mismatch)?;
    let mut link = Gated {
        channel,
        plan,
        eligible,
        prior: Cell::new(Some(SystemTime::now())),
    };
    let (store, proposal) = draft(
        publication,
        source,
        plan,
        &order,
        || link.current().is_some(),
        decode,
    )?;
    origin::serve(issuer, &store, &proposal, &mut link)
        .then_some(())
        .ok_or(Refusal::Visit)
}
