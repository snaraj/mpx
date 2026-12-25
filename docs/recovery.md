# Offline recovery of a native MPX library

Run `tools/recovery.py` with Python 3.12+ as the library owner, in a
trusted offline environment. It creates a full private directory backup and
can rehearse recovery in an entirely new location. It never invokes programs
from the backup, runs migrations, activates workloads or replaces a volume.

## Rehearse a binary rollback on the demo

Use a reviewed checkout, the existing eight-track synthetic `.local/demo`
and an independently verified native MPX binary for this host. Supply a
separately verified previous executable to test rollback. Use canonical
paths to regular, single-link executables outside the demo. Never execute
anything supplied by a backup. Run from the checkout root.

```bash
python3 -IB tests/test_rehearse.py -v
python3 -IB tools/rehearse.py "$CURRENT" .local/demo
python3 -IB tools/rehearse.py "$CURRENT" .local/demo --previous "$PREVIOUS"
```

The first CLI invocation checks same-version recovery. The second repeats
the restore for the previous binary, using the **current** release and
manifest digest to verify the backup both times. A newer target is refused.
An equal version is reported as `same-version`, even with two executables.
Check the reported executable hashes against independent build records.
The tool records hashes and version strings but cannot authenticate a build.

The rehearsal validates and stages the demo in a private temporary directory.
Only these copies go to the native indexer. It writes a two-value tag edit,
a revisioned playlist and a queue with repeats and a saved seek position.
It reopens the catalog, checks the source, stops all writers, captures a
backup and moves the disposable source aside. Each target gets a fresh
restore and a structural comparison before its first native read.

Each pass compares the catalog, full track details and tags, all six covers,
playlist revision and order, and every byte of every recording via bounded
`read` requests and whole-file SHA-256. Recording versions are rebound on
restore. The room must preserve queue order, duplicates, occurrence and
cursor while releasing the lease and pausing. A new queue edit must then
survive another restart. All commands use local pipes without a listener
or audio output. The rehearsal removes its temporary copies on exit.

Keep the JSON report with the private test results. A failure blocks that
rollback candidate. Check the failing phase, retain the existing release
and backup, and retry with a compatible binary in isolation. A demo pass
does not establish compatibility with a particular private collection or
authorize a rollout. Follow the capture and restore procedure below before
any real recovery.

## Capture a consistent copy

1. Verify the current release independently from the signed deployment and
   running image. Set `VERSION` to that release (for example `0.3.0`).
   This value is an operator assertion. The tool checks it on subsequent
   reads alongside the backup format and native file formats.
2. Finish any migration or pending bootstrap. Complete a rescan if indexed
   media or sidecars have changed. Fence all reconcilers, stop the workload,
   and confirm all catalog, playlist and media writers have stopped. Merely
   suspending Flux leaves pods running. Hold the freeze throughout capture.
   Local locks and a second metadata pass are additional checks.
3. Use canonical paths with no symlinks. `STATE` is the private catalog
   directory or the approved group-owned MPX volume root. `MEDIA` is the
   matching media root, separate or mounted at `$STATE/media`. Use only
   trusted, stable filesystem trees with no other mounts or concurrent
   mutations. Each output must be a new, disjoint directory under an
   existing private parent. Allow space for full copies, including artwork
   and unindexed media. Use independently protected offline storage.

```bash
python3 -IBS tools/recovery.py backup --quiesced --version "$VERSION" \
  --catalog "$STATE" --media "$MEDIA" --output "$BACKUP"
```

When inspecting the same backing storage under another mount name, add
`--recorded-root /var/lib/mpx/media` if that is the exact absolute path in
the original index. This only supplies a label. The backing device, inode
and indexed file signatures must still match.

Retain the printed SHA-256 of the exact `manifest.json` bytes independently
with the approved version. Protect that record against replacement. A hash
stored alongside a replaceable backup cannot authenticate its origin.
The backup contains private listening state and media in plaintext. Never
put it, the paths or the manifest in a Git or Flux artifact.

## Verify, restore and compare

Use the independently retained digest and original release for all commands.
Keep the backup immutable. Run the following from the reviewed project root.

```bash
inputs=(--backup "$BACKUP" --version "$VERSION" --sha256 "$BACKUP_SHA256")
python3 -IBS tools/recovery.py verify "${inputs[@]}"
python3 -IBS tools/recovery.py restore "${inputs[@]}" --output "$REHEARSAL"
python3 -IBS tools/recovery.py check "${inputs[@]}" --restored "$REHEARSAL"
python3 -IBS tests/test_recovery.py -v
```

Only use an output after successful completion and comparison. A failed run
may leave a partial directory. Isolate it and retry in a fresh destination.
Never clear a bootstrap marker to bypass a failure. Existing destinations,
links, special files and unexpected state entries are refused. Output
directories and files are created with modes `0700` and `0600`.

- `MPXRECOVERY1` inventories both trees, including empty directories,
  byte lengths and SHA-256 for every retained file. Traversal uses actual
  directory entries. Limits include 128 directory levels, two million
  entries per tree, a 256 MiB manifest and 4 MiB index frames.
  Each frame must fit the native JSON limits of 64 nested containers and
  262,144 values. Capture, verification and restore check the search fields,
  tag arrays and playback metadata even when every checksum matches.
  Title, artist, album artist, album, year and edition must be strings.
  Empty year and edition strings are valid. Genre and composer are optional.
- Retained state includes `.mpx-rust-initialized` (`MPXBOOT1`), framed
  `library.mpx` (`MPXIDX02`), `room.json`, content-addressed `art/`,
  optional `organize.mpx` (`MPXORG01`) and private `playlists-v1/` with
  optional `lists.json` (mode `0600`). Preserve the entire media tree,
  including sidecars. Locks, regenerated caches, previous SQLite files
  and migration records are excluded. Retain separate pre-migration backups.
  Client-only preferences are outside this snapshot.
- `check` rereads both trees and compares the two expected transformations.
  The restored index binds to the absolute `$REHEARSAL/media` root, its
  actual file identities, signatures and hashes, including previously
  deferred hashes. Stable track IDs and tombstones remain intact. The room
  keeps queue order, duplicates, occurrence and saved position. Recovery
  pauses playback, clears the old lease and heartbeat, and increments the
  revision when releasing an owner or stopping playback.

Keep `$REHEARSAL/catalog` and `$REHEARSAL/media` pristine for the
[rollback check](flux.md#verified-rollback). Run another restore into a
different new directory for application testing. Even a reader can create
lock files. Use the independently verified target binary in isolation with
that second pair of paths. Confirm catalog reads, edits, artwork, playlists,
queue and cursor, and validate representative playback before approval.
Structural verification alone cannot prove release compatibility. Moving the
restored files changes identities and invalidates the index. Any production
cutover requires separate review, a correct final-path binding and fresh
storage, admission and readiness checks. Keep the originals intact.
