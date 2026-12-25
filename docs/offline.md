# Offline copies

In the Mac player or connected browser, select the download icon beside Play.
Choose **Save selected song** to keep the recording shown in the dialog.
Choose **Save album** to keep the whole release, including tracks hidden by
a search. Wait for the collection to finish loading before saving an album.
A checkmark means the selected song is saved. Open it to see how much of
the album is available offline.

Open a playlist and choose
**Save playlist offline** to keep its name, order, repeats and exact recording
versions on this device. Each recording needs only one copy. Saving leaves
playback, the queue and the original playlist unchanged.

## Listen to an offline playlist

Open **Offline**, choose **Playlists** and select a saved playlist. Choose
**Play playlist** to start, or **Show tracks** to open it in the main player
and use **Play**. Next and Previous move by position, including consecutive
copies of the same song. Playback uses the saved recordings after a restart
even when the library is disconnected. The player itself must be available
on the device.

To refresh the snapshot, return to **Collection**, reopen the original
playlist and choose **Update offline playlist**. This replaces the saved
order and versions only after all downloads finish and the playlist revision
is checked again. If another window changed the copy, reopen the playlist
before retrying. A cancelled or failed update leaves the previous snapshot
intact. Completed recordings remain available separately.

In **Offline** → **Playlists**, choose **Remove offline playlist** and
confirm to delete only the saved list. Removing a recording separately can
leave a missing entry. Playback of an incomplete playlist is disabled until
you restore the exact version or update from the original playlist.

## Manage downloads

Downloads run one recording at a time. **Cancel download** stops the batch.
Completed copies stay available in **Offline**. Use **Incomplete downloads**
to **Resume** the interrupted recording or **Discard** its stored ranges.
To finish a batch after a cancellation, error or app restart, save the album
or playlist again. Existing versions keep their local edits. A changed source
requires a new download. Discard its old incomplete version to reclaim space.

In **Offline**, choose **Edit copy** to change a title locally. For FLAC this
also replaces the title in the playable copy's Vorbis comments. To delete the
selected version and its edits, choose **Remove copy**, then **Remove from
device**. Other versions, shared covers still in use and source files remain
intact.

## Storage and verification

- Copies belong to the current device, profile and source origin. Clearing
  website data or storage eviction can remove them. Private windows may
  discard data on exit. Keep the source library backed up.
- The Mac player and Apple browsers store new chunks as byte arrays.
  WebKit can accept Blob writes yet return truncated audio after a restart.
  An older incomplete copy may need removal and a fresh download. Check
  local title changes before removing it. Automatic repair is unavailable.
- IndexedDB upgrades existing single-Blob copies in place. Close older player
  windows and reload if they block an upgrade. On a quota error, free device
  storage, discard unwanted partial copies and retry.
- A checkpoint advances in the same transaction as its 512 KiB range.
  Responses must match the requested range, total length, media type and
  byte count. A new writer takes over the exact track and SHA-256 version.
  A stale response cannot advance or publish its replacement.
- Every completion reads the stored ranges in order and checks the entire
  recording against the source SHA-256, including any resumed prefix. A bad
  digest discards the partial audio. A failed cover check leaves the audio
  unpublished for retry. The catalog, audio descriptor and verified cover
  become visible together.
- The Mac scheme and browser use the same incremental verifier even where
  WebCrypto is unavailable. Download and verification buffers are bounded
  independently of track size. Artwork is limited to 8 MiB. Playback composes
  a Blob on demand. Browser Blob backing, playback memory and available
  storage depend on the engine and device. The Mac playback fallback also
  requires a complete, natively verified response Blob.

## Targeted checks

Run `node tests/offline.cjs --hash-only` to compare SHA-256 padding and the
512 MiB bit-length boundary with Node using one reusable block.

Run `node tests/offline.cjs --playlist-only` with the existing synthetic demo,
FFmpeg and Playwright Chromium for just the hash and playlist checks. The
playlist test uses the in-memory fixture bridge and a disposable profile.

For the graphical test, run `node tests/offline.cjs BINARY serve INDEX`
with the QA Playwright environment and a disposable, fully indexed demo.
The test uses the existing intercepted player routes and local child-process
pipes. It checks interruption and resume, corrupt data, stale writes, local
edits, cancellation, album saves and confirmed removal. A read-only playlist
fixture exercises updates, conflicts, missing entries and deletion. After a
disconnected browser restart the test drives Play, skips and automatic transitions
on a silent Web Audio graph with a controlled clock.

### Copy isolation across restarts

Use the [integration environment](ci.md) with the existing synthetic demo.
From the private temporary workspace created by `make integration`, the
test invocation is

```sh
node "$ROOT/tests/copy-isolation.cjs" "$PWD/mpx-player" serve "$CATALOG"
```

`ROOT` is the source checkout. Use a fresh, fully hashed catalog directly
under the workspace's `.local` directory. The test checks the build location,
demo binding, eight-track index and idle room before launching the server.
Never point it at a personal collection.

On macOS the same test also runs with `--webkit` before the binary path,
using a phone-sized WebKit viewport. A physical device is a separate test.

The test saves one FLAC through the player, restarts the browser, edits the
copy and disconnects. A second disposable profile sees the original title
and has no offline data. The first profile reopens offline, verifies the
edited FLAC title and unchanged audio frames, removes the copy and restarts
again to confirm removal. Only search, detail without preparation, cover
and range reads reach the native server. Room polls use the initial local
snapshot to avoid lease changes. Fresh server processes compare every source
byte, the complete detail response and the catalog listing before and after.
The test starts no playback and reports only the outcome or failing step.
