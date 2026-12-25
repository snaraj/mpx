# Incremental music copy

Run from the project directory with Python 3.9+ on macOS or Linux. Use the same
`tools/transfer.py` on both ends. Choose a dedicated music folder and a private,
receiver-owned destination on a filesystem supporting hard links. Use physical
paths without symlink components or `..`. The destination's parent must exist.
The receiver needs directory locking and directory `fsync` support. Use one
receiver per dedicated tree and keep other writers out during transfer.

## Preview, sample, repeat

Set `SOURCE` to the local folder and `DEST` to the destination path on the
receiving system. Preview reads local files only. It never starts a transport
and cannot predict how many files already exist remotely.

```sh
python3 tools/transfer.py "$SOURCE" --max-tracks 12
python3 tools/transfer.py "$SOURCE"
```

For copy, replace `PRIVATE_PIPE` with the existing private transport executable
and its required arguments. It must run the receiver in the remote project
directory with binary, bidirectional stdin/stdout, no terminal and no banners.
The receiver command is `python3 tools/transfer.py receive DEST`. The sender
passes everything after `--` as an argument vector without invoking a shell.
Use a trusted transport that preserves argument boundaries, including spaces.
The child inherits only `HOME` and `PATH` for the existing private session
helper. Transport diagnostics are suppressed. Use an already authenticated
helper that can run without prompting or additional environment variables.

```sh
python3 tools/transfer.py "$SOURCE" --max-tracks 12 --copy -- PRIVATE_PIPE python3 tools/transfer.py receive "$DEST"
python3 tools/transfer.py "$SOURCE" --copy -- PRIVATE_PIPE python3 tools/transfer.py receive "$DEST"
```

Run the second copy command again after new downloads finish. The transfer is
one-way and additive. Removing or renaming a source never removes the old
destination. A different file at the same relative path stays a conflict until
you resolve it separately. There is no overwrite option.

## Receiver capacity and timeouts

The unchanged receiver command defaults to the **512 MiB sample**. It reserves
128 MiB for the catalog, artwork, SQLite sidecars and playback state. Existing
destination contents (including hidden stages), directories and incoming data
share at most 384 MiB. The receiver rounds up to allocation blocks, checks live
free space before requesting bytes, during staging and after flushing, and
fails closed on a shortfall. A second receiver on the same root fails promptly.
The budget counts the destination tree. It cannot enforce a shared volume
quota against unrelated writers or database growth outside that tree.

For a different volume set the **total** capacity on the receiver, in whole
MiB above 128. For example, on a dedicated 2 GiB volume:

```sh
python3 tools/transfer.py receive "$DEST" --capacity-mib 2048 --idle-seconds 180
```

Each side defaults to 120 seconds without pipe progress. Set `--idle-seconds`
from 1 to 3600 independently on each side, before `--copy` on the sender.
Allow time for the peer to hash large recordings. This bounds pipe waits,
not filesystem stalls. Each tree is limited to 100,000 entries and 48 relative
path components. A run accepts up to 100,000 offers and 64 GiB per file,
subject to capacity. Split larger collections into separate bounded trees.

## Selection

- The sample allocates tracks round-robin across alphabetically sorted audio
  extensions, then spaces the picks across sorted paths within each format.
  A fixed tree of eligible files gives the same selection each time.
- Audio extensions are `aac aif aiff alac ape dff dsf flac m4a m4b mka mp3 mpc
  oga ogg opus wav wma wv`. Matching ignores case.
- Selected track folders include adjacent JPG, JPEG, PNG, WebP and CUE files
  plus LRC lyrics matching selected track stems. All images in those folders
  qualify, so keep unrelated pictures outside the music tree. Sidecars do
  not consume track slots.
- Empty files and files modified in the past 60 seconds are deferred. Use
  a separate download directory or temporary extension until downloads finish.
  A paused writer or a downloader that backdates files can defeat an age check.
- Only single-link regular files qualify. The scanner excludes links, reported
  reparse points, nested devices, special files, hidden names, path separators
  inside components, control characters, device names, suspicious extensions,
  executable permission bits and common executable headers. These are filters,
  not media validation. Use a trusted source. A network mount must itself block
  server-side link or junction traversal if it hides that information.
- The scan reads candidate headers and keeps file metadata in memory. A sample
  bounds the selected tracks, not the scan. Every copy run hashes selected
  sources and same-size destination candidates, even on an unchanged library.

## Integrity and recovery

The private pipe supplies authentication and confidentiality. It carries
relative path components, sizes and SHA-256 digests. File bodies travel only
when the destination is missing. Each side opens path components relative to
directory descriptors without following symlinks. Keep both trees under trusted
local control while copying.

The sender checks file identity, size and timestamps before and after reading.
The receiver writes a private temporary file in the destination directory,
requires a final sender confirmation, flushes and rereads it to verify SHA-256,
then atomically links it to the requested name without replacing anything.
New directory entries are synced in their parents. The receiver syncs the
directory after publication and again after unlinking the staging name before
acknowledging success. A sync failure can leave a complete unacknowledged file.
Only file bytes and relative layout are copied. Source permissions, extended
attributes and filesystem timestamps stay local.

A disconnect before confirmation discards the unfinished stage on EOF. Earlier
files and newly created directories may remain. If an acknowledgement was lost,
repeat the command. An already published identical file will be skipped. A
machine crash or forced kill can leave a hidden staging file. Reserve names
matching `.mpx-` followed by 32 lowercase hex digits for this tool. A retry
can remove a staging alias only when it shares the verified target's inode,
has exactly two links, belongs to the receiver and has mode 0600. Lone stages
are never automatically deleted or published. They count against capacity
until inspected separately with the receiver stopped. Never use a
shared writable destination or rely on this tool for backups of overwritten
versions.

Transfer integrity covers bytes. Catalog inspection determines playability.
An unsupported new recording can be skipped. A changed snapshot or failed
inspection of an indexed recording aborts the scan and restores the prior
catalog and search index. Stabilize the source before rescanning.

## Reading the result

The sender prints one aggregate JSON object. `tracks`, `sidecars` and
`selected_bytes` describe selection. `excluded` counts rejected entries and
`deferred` counts unsettled candidates. `copied` and `copied_bytes` count
acknowledged new files. `skipped` counts identical destinations. `conflicts`
counts occupied paths that could not be accepted. `errors` covers scan,
transport, verification and protocol failures. Counts may be partial on
failure. Transport stderr is suppressed to avoid exposing private paths.

Exit status 0 means no errors or conflicts, even if some candidates were
deferred. Status 1 means errors or conflicts. Status 2 means invalid usage.
A changed source or unsafe parent can stop a run. Retry after the tree settles.

Run the isolated local tests with `python3 -B -m unittest -v tests.test_transfer`.

## Incremental import

On a trusted Mac, a scheduler can call `tools.watch.cycle(root, state, verify, receiver, publish)` every five minutes. Supply a canonical read-only source directory, a separate private state directory, a function that checks mount identity and restrictions on every call, a fixed argument array for the existing authenticated transfer receiver, and a blocking publication function. Raise on any failure. Never build commands from share contents. Use the same lock as manual imports.

The watcher examines stable tracks and their local artwork, cue sheets and matching lyrics. It skips links and nested mounts, defers recent writes, compares recorded file signatures and transfers new items in bounded batches. It cannot detect a content change that preserves every signature field. The receiver compares bytes before accepting an existing name. A conflicting file stays untouched. A successful publish must refresh the index before the watcher records the batch. Lost acknowledgments cause safe retries. Removals on Windows never delete hosted music.

Retain the private checkpoint and review aggregate conflict and rejection counts. A missing share or expired transport delays work until the next successful run. This is a copy-only importer. Correcting an existing recording requires a separate decision about which copy to preserve.

## Confirmed desktop imports

The installed Mac player can send a reviewed copy through an operator-configured executable. Configure that executable privately and bind its paths to a reviewed revision. It must accept one suffix argument and a seekable, read-only input stream. It must never run a command supplied by the picker, a path from a tag or a fetched script.

The adapter usage is `python3 -IB tools/intake_transfer.py SUFFIX LOCK PUBLISHER -- RECEIVER ARG...`. Only the suffix comes from the application. Supply absolute trusted paths for the import lock shared with the watcher, the synchronous catalog publisher, and the existing private receiver transport. The fixed receiver command must run the normal transfer protocol in the approved staging directory. The publisher must check copied bytes and permissions, install the additions without overwrite and refresh the resident catalog before returning success.

The adapter creates a private temporary copy, names it using a digest under **MPX Imports**, and transfers only that copy. It retries publication for an identical verified file, refuses conflicts and leaves any partial success unconfirmed until the publisher succeeds. It never takes an arbitrary source or destination from the page. A busy watcher, missing operator access or a failed rescan can block publication. Check the catalog and retry. The mounted application media remains read-only.
