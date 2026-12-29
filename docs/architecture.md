# How MPX stores and plays music

## Identity and preservation

An item is a copy, with an opaque ID for an indexed path and a SHA-256 digest of all its file bytes. Two equal files at different paths remain separate items. Even if the title, artist and album match, a different directory, release ID or edition can produce a separate sleeve. Original tags are exposed as arrays with normalized keys. Format-specific tag readers can miss unsupported fields. Missing metadata does not authorize an external lookup. A changed file requires a rescan, and reads are pinned to the expected digest and file signature.

This is a conservative local grouping heuristic. A path reused with new contents keeps its ID, while a move to a new path creates a new ID. The digest lets clients detect a changed source. Offline versions use both source ID and source digest. An old edited copy remains independent when a new version is saved. Multi-disc albums in separate folders, compilations missing album-artist tags and inconsistent tags can split into multiple sleeves. Explicit reconciliation of compositions, recordings and releases needs actual collection evidence. The [MusicBrainz release model](https://musicbrainz.org/doc/Release) distinguishes editions and media. Its [recording style guide](https://musicbrainz.org/doc/Style/Recording) explains how remastering affects identity.

## Storage and search

The native scanner publishes a private, framed snapshot with per-record checksums. A stable sequence cursor survives rescans. Disconnected paths keep a hash, ID and sequence for when the recording returns. The media root is bound by directory identity. Incomplete replacement, changed roots and unsafe file substitutions fail without overwriting the last catalog. Mount a changed root only after checking it and choosing a new state directory. Back up state and media independently.

A scan writes and syncs the complete replacement first. On macOS and Linux it then waits up to 60 seconds for running servers. Each one holds a shared lock until it has loaded and checked the waiting file, with at most a third of one processor. Then the scan renames the file and the servers switch to the index they already hold. A server takes it only if that exact file was published unchanged. Any other file, a late server and every server on Windows load the published catalog on the first request. During the wait a server holds two indexes. See the [measurements](scale.md#replacing-the-catalog-during-playback).

Full tags, artwork and bytes are fetched on demand. The resident search index shares repeated labels and stores folded word IDs per row. Search combines token prefixes and follows a stable cursor, returning up to 200 items per response. The desktop keeps summaries for browsing and renders bounded pages. The organizer builds its own field index on first use. A separate overlay file stores per-copy metadata edits. See [Organize](organizing.md) for its scope.

A full scan computes hashes before publication. With `--defer-hash`, preparation verifies the selected version before ranges are served. Cached checksums are bound to the copy ID and file signature. The scanner checks these signatures on reads and uses the same file descriptor during verification. This assumes trusted storage. Signature checks cannot detect a malicious device that lies about file identity.

On macOS and Linux, a remounted image can repeat directory and file IDs.
When a file's change and modification times both land on whole seconds,
MPX hashes it at scan time even with `--defer-hash`. Reusing an unchanged
file stamp requires a matching digest. If an older deferred entry has no
digest, reconnect the original source and scan it again before playing.

For these recordings, preparation or a first uncached read verifies the
entire file. One running server keeps the last verified recording's
128 KiB block checksums for files up to 2 GiB. Preparing that recording
again rereads every byte and checks the full digest. A matching digest
and length let MPX reuse the block checksums. Each range reads and checks
the overlapping blocks before returning bytes. Larger recordings
require another full pass per request. No open handle holds the mount
between requests. [Check readability separately from browsing](ci.md#can-the-selected-recording-still-be-read).

The old SQLite databases remain a separate compatibility format. A one-time private export maps stable identities and playback state. The Rust runtime checks the manifest and startup transaction before it publishes a migrated catalog. Keep the old databases and local browser profiles for rollback.

## Transport and playback

For this prototype the process boundary supplies access control. Any client with pipe access can read the collection and control its transport. The backend accepts operations for catalog search, detail, artist credits, lyrics, artwork, bounded original-byte reads, state and commands. There are no remote shell, media write, delete or arbitrary file-path operations. The native macOS app uses a constrained WebKit scheme with fixed operations. A separate local Chromium test harness intercepts requests on a reserved synthetic origin. It maps fixed routes to the local interface and the private pipe. No website is deployed. The [legacy desktop launcher](portable.md#legacy-desktop-compatibility-launcher) also needs this browser automation at runtime.

The [standalone HTML player](portable.md#open-a-folder-on-mac-or-windows) instead uses the browser’s file picker, local blobs and audio decoder. Its collection and queue live in that page, with an optional copy in browser storage. It opens no pipe, server or external helper. Automation drives its development tests only.

Commands carry a revision. A stale command fails rather than overwriting a newer selection. A queue may contain repeated copies. Opening a second controller leaves ownership unchanged. Selecting a new recording can claim the output. A disconnected controller recovers a snapshot on reconnect. The transport describes requested state. The active player refreshes a 15-second lease. If it disappears, the next state check releases its output and pauses playback while retaining the queue. [Position checkpoints and explicit takeover](continuity.md) follow the active media clock. The server cannot confirm audible output.

## FLAC decoder v1

MPX owns one in-house Rust decoder in [`src/flac.rs`](../src/flac.rs).
[Issue #77](https://github.com/snaraj/mpx/issues/77) exposes the implementation
from [#45](https://github.com/snaraj/mpx/pull/45) with subsequent changes through
server revision `c7905ae03788f763d1452aca6039cb9546ba928e`.
The initial v1 source for local verification has SHA-256
`fefbcd2288b642905dbdcba8f96347fba2c743c4208841609093333de2b805e0`.
`src/main.rs` loads that file directly with `mod flac`. The CLI uses `decode`
and the [continuous writer](continuous.md) uses `Decoder` and `decode_frames`.
Sharing the same source keeps validation and sample packing in one place.
The client owns authenticated input, output queues and device configuration.
This interface grants no new rights. Resolve [provenance and terms](ownership.md)
before distributing or copying the module into another project.

`API_VERSION: u32 = 1` identifies the Rust source contract. Build the file
directly with the standard library and Rust 1.84 or later. For a local check
from the repository root, set `out` to a private build directory.

```sh
rustc --edition=2021 -Dwarnings --crate-name mpx_flac --crate-type=rlib -C opt-level=3 -C panic=abort src/flac.rs --out-dir "$out"
rustc --edition=2021 -Dwarnings --test src/flac.rs -o "$out/flac-tests"
"$out/flac-tests"
```

### From input to PCM

1. Give `Decoder::new` one native FLAC stream implementing `Read`. It checks
   STREAMINFO, skips remaining metadata and requires a byte after it. It may
   read ahead. Keep the returned decoder for playback. Frame checks happen
   later, before output from each frame.
2. `format()` returns `(rate_hz, valid_bits, channels)` as three `u32` values.
   The rate must be nonzero. Supported depths are 4–32 bits and channel counts
   are 1–8. `total_frames() -> Option<u64>` reports the declared sample frames
   per channel. Zero in STREAMINFO means `None`. Treat a declared count as
   provisional until decoding succeeds. For known and unknown lengths, the
   decoder rejects a block that would exceed 2³⁶ − 1 sample frames per channel
   with `invalid` before writing that block.
3. `decode_frames(decoder, &mut writer)` consumes the decoder through EOF
   without flushing. Alternatively, `decode(input, writer)` uses the same
   path and calls `flush` once on success. Both return the actual sample frames
   per channel as `u64`. The CLI and device layers manage their own buffers.

PCM is headerless, interleaved in FLAC channel order. Each signed little-endian
integer occupies `ceil(valid_bits / 8)` bytes, right-aligned and sign-extended.
For example, the 20-bit minimum is `00 00 f8` and the 32-bit minimum is
`00 00 00 80`. Multiply the returned count by channels and bytes per sample
using checked arithmetic. There is no conversion of rate, gain or precision.

### Streaming and failure

The synchronous decoder buffers 32 KiB of input, up to 8 × 65,535 signed
64-bit samples and 16 KiB of output. It writes checked PCM in whole sample
frames via `write_all`. A short write can split a word. Block the caller for
backpressure. Interrupted reads and writes retry. To cancel, return a terminal
I/O error such as `BrokenPipe` from the reader or writer. Read-ahead can delay
observation, so the caller must also unblock pending I/O and retire queued
output. There is no seek, resume, fallback decoder or mid-frame cancellation API.

Errors are static strings. No error rolls back bytes already accepted.

- `invalid` covers malformed input, premature EOF, failed frame numbering,
  header or frame CRC, and sample-count mismatch. A failed frame contributes
  no PCM. Earlier checked frames can remain. A final count failure can occur
  after output. With unknown length, clean EOF between complete frames can
  succeed even when the source stopped early. Verify source completeness and
  identity separately. The decoder skips the STREAMINFO MD5.
- `range` covers metadata over 64 MiB or 4,096 blocks, or exhausting a frame
  or input byte budget. Frames are limited to 16 MiB and any smaller declared
  maximum. Input is limited to 64 GiB with one extra byte for EOF detection.
- `unavailable` covers other read failures, failure to reserve sample storage,
  terminal write errors, zero-progress writes and any failed final flush.
  A failed write can leave a partial sample. Discard incomplete output before
  restarting from a fresh stream.

## Queues, playlists and lyrics

The playback queue is shared by the controllers of one transport. Commands that edit queue positions check the revision, including repeated occurrences of the same ID. Starting a playlist validates every ID and replaces playback and the queue in one transaction. Device-only lists stay in IndexedDB. Shared lists use a versioned library file. Both paths check the visible revision under a writer lock before saving or deleting a list. Playlist entries refer to indexed paths by opaque copy ID. They do not follow a file moved into a new directory.

The desktop bridge routes the optional folder and hosted player through separate source origins. The folder worker accepts a configured index and a fixed refresh command. The UI cannot supply paths or shell commands. Disk lyrics come from embedded text or a matching sibling LRC, with bounded reads and file signature checks. Text imports stay in the selected origin's IndexedDB. The artist page derives facts from local tags. Research links are constructed for copying only.

## Offline edits

The client reads original chunks with the selected source digest, checks the full digest, and commits the complete file, metadata and cover together in IndexedDB. A downloaded FLAC title edit replaces TITLE fields in the comment block, preserving non-title vectors and the remaining file bytes. The edited copy's source digest continues to identify the original. Alternative titles in multiple TITLE fields are intentionally replaced. Files without a supported comment layout fail closed. See the [FLAC format overview](https://www.xiph.org/flac/documentation_format_overview.html) and [Vorbis comment specification](https://www.xiph.org/vorbis/doc/v-comment.html).

[Resumable downloads](offline.md) checkpoint 512 KiB ranges and hash the stored bytes before publication. Editing can still require an entire recording in memory. The player leaves the server files unchanged.

## Limits of local testing

The [verification checks](verification.md) report results for the tested files
and platform. Test the intended storage and playback device separately for
startup time, metadata preservation and audio output. Battery use and
assistive technology support also depend on the device and player.
