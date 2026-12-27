//! The pending file is a write-ahead record. Before it names both synchronized
//! outputs a retry can rebuild private staging files. Afterwards it can only
//! finish the recorded renames. No recovery path replaces published state.
use super::{inspect, INITIALIZED, IO, PENDING};
use crate::{
    codec::{digest, sha256},
    json::Value,
    room::Initialization,
    storage::{self, identity, private_file, signature, Root, CHANGED},
    Engine, Result,
};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const CATALOG: &str = "library.mpx";
const ROOM: &str = "room.json";
const MANIFEST: &str = "migration.mpx";
const MAX_RECORD: u64 = 512;

#[derive(PartialEq)]
struct Transaction {
    id: String,
    inputs: String,
    outputs: Option<(String, String)>,
}

fn check(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(CHANGED)
    }
}

fn exists(dir: &Path, name: &str) -> Result<bool> {
    Ok(inspect(&dir.join(name))?.is_some())
}

fn hex(s: &str, size: usize) -> bool {
    s.len() == size
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

// A crash in the first store() can leave a partial record before PENDING
// exists. Never promote or delete it, or accept named transaction outputs.
pub(super) fn orphan_marker(dir: &Path, name: &str) -> Result<bool> {
    // A stopped exporter may leave an unpublished partial file.
    // Never read it as a manifest or remove it during bootstrap.
    if name
        .strip_prefix(".mpx-export-")
        .is_some_and(|id| hex(id, 32))
    {
        let m = private_file(&dir.join(name))?.metadata().map_err(|_| IO)?;
        return Ok(m.mode() & 0o7777 == 0o600);
    }
    if !name.strip_prefix(".mpx-").is_some_and(|id| hex(id, 32)) {
        return Ok(false);
    }
    let meta = private_file(&dir.join(name))?.metadata().map_err(|_| IO)?;
    Ok(meta.mode() & 0o7777 == 0o600 && meta.len() <= MAX_RECORD)
}

// Compare the file identity as well as its bytes. A rename changes ctime,
// whereas a replacement with identical bytes has a different identity.
fn fingerprint(path: &Path) -> Result<String> {
    let mut f = private_file(path)?;
    let meta = f.metadata().map_err(|_| IO)?;
    check(meta.mode() & 0o7777 == 0o600)?;
    let hash = digest(&mut f).map_err(|_| IO)?;
    let current = private_file(path)?.metadata().map_err(|_| IO)?;
    check(signature(&current) == signature(&meta))?;
    Ok(sha256(format!("{}:{hash}", identity(&meta)).as_bytes()))
}

fn inputs(dir: &Path, source: &Path, id: &str) -> Result<String> {
    let volume = identity(&dir.symlink_metadata().map_err(|_| IO)?);
    let media = Root::bind(source, None)?;
    let path = sha256(source.as_os_str().as_bytes());
    let manifest = if exists(dir, MANIFEST)? {
        fingerprint(&dir.join(MANIFEST))?
    } else {
        "-".to_owned()
    };
    Ok(sha256(
        format!("{id}:{volume}:{}:{path}:{manifest}", media.id).as_bytes(),
    ))
}

impl Transaction {
    fn stage(&self, name: &str) -> String {
        format!(".mpx-{}-{name}", self.id)
    }

    fn save(&self, dir: &Path) -> Result<()> {
        let (room, catalog) = self
            .outputs
            .as_ref()
            .map(|(r, c)| (r.as_str(), c.as_str()))
            .unwrap_or(("-", "-"));
        let record = format!(
            "MPXBOOT1\n{}\n{}\n{room}\n{catalog}\n",
            self.id, self.inputs
        );
        storage::store(&dir.join(PENDING), record.as_bytes())
    }

    fn read(dir: &Path) -> Result<Self> {
        check(!exists(dir, INITIALIZED)?)?;
        Self::parse(private_file(&dir.join(PENDING))?)
    }

    fn parse(file: File) -> Result<Self> {
        check(file.metadata().map_err(|_| IO)?.mode() & 0o7777 == 0o600)?;
        let mut data = String::new();
        file.take(MAX_RECORD + 1)
            .read_to_string(&mut data)
            .map_err(|_| IO)?;
        check(data.len() as u64 <= MAX_RECORD)?;
        let fields: Vec<_> = data.split('\n').collect();
        let ["MPXBOOT1", id, inputs, room, catalog, ""] = fields[..] else {
            return Err(CHANGED);
        };
        check(hex(id, 32) && hex(inputs, 64))?;
        let outputs = if room == "-" && catalog == "-" {
            None
        } else {
            check(hex(room, 64) && hex(catalog, 64))?;
            Some((room.to_owned(), catalog.to_owned()))
        };
        Ok(Self {
            id: id.to_owned(),
            inputs: inputs.to_owned(),
            outputs,
        })
    }

    fn validate(&self, dir: &Path, source: &Path) -> Result<()> {
        check(self.inputs == inputs(dir, source, &self.id)?)?;
        if self.outputs.is_none() {
            check(!exists(dir, ROOM)? && !exists(dir, CATALOG)?)?;
        }
        Ok(())
    }

    fn published(&self, dir: &Path, name: &str, expected: &str) -> Result<bool> {
        let stage = self.stage(name);
        let installed = exists(dir, name)?;
        check(installed != exists(dir, &stage)?)?;
        let path = dir.join(if installed { name } else { &stage });
        check(fingerprint(&path)? == expected)?;
        Ok(installed)
    }

    fn commit(&self, dir: &Path, source: &Path, lock: &Initialization) -> Result<usize> {
        let (room, catalog) = self.outputs.as_ref().ok_or(CHANGED)?;
        check(Self::read(dir)? == *self)?;
        self.validate(dir, source)?;
        // Validate BOTH before moving either. A catalog without its room is
        // never a reachable intermediate state of this transaction.
        let has_room = self.published(dir, ROOM, room)?;
        let has_catalog = self.published(dir, CATALOG, catalog)?;
        check(has_room || !has_catalog)?;
        // A restart can observe the ready record after its rename but before
        // the corresponding directory sync. Make the recovery point durable.
        super::sync_dir(dir)?;
        if !has_room {
            lock.publish(&self.stage(ROOM), ROOM)?;
            #[cfg(test)]
            super::tests::interrupt("room")?;
        }
        if !has_catalog {
            lock.publish(&self.stage(CATALOG), CATALOG)?;
            #[cfg(test)]
            super::tests::interrupt("catalog")?;
        }
        let engine = Engine::open(dir)?;
        check(engine.source()? == source)?;
        let count = engine.count();
        // A previous attempt may have crashed after rename but before the
        // directory sync. Persist both names before clearing the read barrier.
        check(Self::read(dir)? == *self)?;
        lock.publish(PENDING, INITIALIZED)?;
        Ok(count)
    }
}

pub(super) fn begin(dir: &Path, source: &Path) -> Result<()> {
    check(
        !exists(dir, PENDING)?
            && !exists(dir, INITIALIZED)?
            && !exists(dir, ROOM)?
            && !exists(dir, CATALOG)?,
    )?;
    let id = storage::nonce()?;
    let inputs = inputs(dir, source, &id)?;
    Transaction {
        id,
        inputs,
        outputs: None,
    }
    .save(dir)
}

// A collection label is local to this installation, not a recording hash,
// listener identity or credential. Copies restored to new roots start with
// fresh consent. Missing legacy markers leave history unavailable.
pub(crate) fn collection_label(dir: &Path, stamp: &str, media: &str) -> Result<String> {
    let parent = storage::state_fd(dir)?;
    storage::check_catalog(&parent, stamp)?;
    let committed = || matches!(storage::private_leaf(&parent, PENDING), Err("missing"));
    check(committed())?;
    let marker = || storage::private_leaf(&parent, INITIALIZED);
    let file = marker()?;
    let before = signature(&file.metadata().map_err(|_| IO)?);
    let txn = Transaction::parse(file)?;
    check(txn.outputs.is_some() && txn.id != "0".repeat(32))?;
    check(signature(&marker()?.metadata().map_err(|_| IO)?) == before)?;
    let volume = identity(&parent.metadata().map_err(|_| IO)?);
    check(identity(&storage::state_fd(dir)?.metadata().map_err(|_| IO)?) == volume)?;
    storage::check_catalog(&parent, stamp)?;
    check(committed())?;
    Ok(sha256(
        format!("mpx-collection-v1:{}:{volume}:{media}", txn.id).as_bytes(),
    ))
}

pub(super) fn validate_pending(dir: &Path, source: &Path) -> Result<()> {
    Transaction::read(dir)?.validate(dir, source)
}

/// Called under the catalog writer lock, before opening an old index.
pub(crate) fn resume_catalog(dir: &Path, source: &Path) -> Result<Option<usize>> {
    if !exists(dir, PENDING)? {
        if !exists(dir, CATALOG)? {
            // Standalone index needs the same durable first-use record even
            // without a manifest. Otherwise losing the catalog resets all IDs.
            let _owner = storage::lock(dir)?;
            check(!exists(dir, "catalog.sqlite")? || exists(dir, MANIFEST)?)?;
            begin(dir, source)?;
        }
        return Ok(None);
    }
    let txn = Transaction::read(dir)?;
    if txn.outputs.is_none() {
        txn.validate(dir, source)?;
        return Ok(None);
    }
    let lock = Initialization::lock(dir)?;
    txn.commit(dir, source, &lock).map(Some)
}

/// Only first-use and migration publications need the two-file transaction.
/// Normal rescans retain the existing single atomic catalog replacement.
pub(crate) fn publish_catalog(
    dir: &Path,
    source: &Path,
    state: Option<&Value>,
    fill: impl FnOnce(&mut File) -> Result<()>,
) -> Result<()> {
    if !exists(dir, PENDING)? {
        check(state.is_none() && exists(dir, CATALOG)?)?;
        // Scanning and syncing the candidate leave playback controls free.
        // Serialize only its rename against admission and the room commit.
        return storage::publish_checked(&dir.join(CATALOG), fill, |parent| {
            // Lock the directory renameat will use, even if its name changed
            // during the scan. Never acquire a lock in a replacement library.
            let lock = Initialization::lock_parent(parent)?;
            let current = storage::state_fd(dir)?;
            check(
                identity(&parent.metadata().map_err(|_| IO)?)
                    == identity(&current.metadata().map_err(|_| IO)?),
            )?;
            Ok(lock)
        });
    }
    let mut txn = Transaction::read(dir)?;
    check(txn.outputs.is_none() && state.is_some() == exists(dir, MANIFEST)?)?;
    txn.validate(dir, source)?;
    let stage = dir.join(txn.stage(CATALOG));
    if inspect(&stage)?.is_some() {
        private_file(&stage)?;
    }
    storage::publish(&stage, fill)?;
    let lock = Initialization::lock(dir)?;
    check(Transaction::read(dir)? == txn)?;
    txn.validate(dir, source)?;
    lock.stage(&txn.stage(ROOM), state)?;
    #[cfg(test)]
    super::tests::interrupt("staged")?;
    txn.outputs = Some((
        fingerprint(&dir.join(txn.stage(ROOM)))?,
        fingerprint(&stage)?,
    ));
    txn.save(dir)?;
    #[cfg(test)]
    super::tests::interrupt("ready")?;
    txn.commit(dir, source, &lock)?;
    Ok(())
}
