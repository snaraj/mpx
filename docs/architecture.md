# First implementation decisions

## Identity and preservation

An item is a copy, with an opaque ID for an indexed path and a SHA-256 digest of all its file bytes. Two equal files at different paths remain separate items. Even if the title, artist and album match, a different directory, release ID or edition can produce a separate sleeve. Original tags are exposed as arrays with normalized keys. The external probe can flatten some values. Missing metadata does not authorize an external lookup. A changed file requires a rescan, and reads are pinned to the expected digest and file signature.

This is a conservative local grouping heuristic. A path reused with new contents keeps its ID, while a move to a new path creates a new ID. The digest lets clients detect a changed source. Offline versions use both source ID and source digest. An old edited copy remains independent when a new version is saved. Multi-disc albums in separate folders, compilations missing album-artist tags and inconsistent tags can split into multiple sleeves. Explicit reconciliation of compositions, recordings and releases needs actual collection evidence. The [MusicBrainz release model](https://musicbrainz.org/doc/Release) distinguishes editions and media. Its [recording style guide](https://musicbrainz.org/doc/Style/Recording) explains how remastering affects identity.

## Storage and search

SQLite with WAL and FTS5 keeps a modest server self-contained. The scanner builds a temporary set of seen IDs, hashes changed audio files, deduplicates JPEG and PNG artwork by content, and marks missing items unavailable only at the end of a committed walk. A traversal failure aborts the transaction. Unrecognized individual files are skipped. The scanner checks the device and root directory identity across scans. A replaced root or an unexpectedly empty scan preserves the previous catalog and returns an error. If a remount legitimately changes the identity, verify the source and build a fresh index in a separate file.

Search uses normalized Unicode terms, token-prefix matches, an ordered FTS row cursor and keyset pagination. Results and HTTP-style byte ranges are bounded. The shelf groups the loaded tracks by release. Load more to include later tracks. Incremental scans reuse unchanged file signatures. Sidecar artwork is still read on rescans. When available, gdk-pixbuf-thumbnailer with prlimit or ImageMagick generates bounded shelf previews after the catalog commit. Smaller derivatives are cached separately. Selecting a sleeve and saving it offline use its original indexed bytes. A separate SQLite connection and sidecar database keep playback commands writable while the scanner holds the catalog writer lock. Search reads the most recent committed catalog. The benchmark isolates catalog and search cost. It excludes audio parsing, hashes, image retrieval and rendering.

## Transport and playback

For this prototype the process boundary supplies access control. Any client with pipe access can read the collection and control its transport. The backend accepts operations for catalog search, detail, artwork, bounded original-byte reads, state and commands. There are no remote shell, media write, delete or arbitrary file-path operations. A local Chromium harness intercepts requests on a reserved synthetic origin. It maps fixed routes to the local interface and the private pipe. No website is deployed. Browser automation is a temporary adapter for testing the client contract across platforms.

Commands carry a revision. A stale command fails rather than overwriting a newer selection. A queue may contain repeated copies. Opening a second controller leaves ownership unchanged. Selecting a new recording can claim the output. A disconnected controller recovers a snapshot on reconnect. The transport describes requested state. The active player refreshes a 15-second lease. If it disappears, the next state check releases its output and pauses playback while retaining the queue. This build has no acknowledgment of audible output or timed position exchange. There is no remote guest session or real-time device handoff in this build.

## Offline edits

The client reads original chunks with the selected source digest, checks the full digest, and commits the complete file, metadata and cover together in IndexedDB. A downloaded FLAC title edit replaces TITLE fields in the comment block, preserving non-title vectors and the remaining file bytes. The edited copy's source digest continues to identify the original. Alternative titles in multiple TITLE fields are intentionally replaced. Files without a supported comment layout fail closed. See the [FLAC format overview](https://www.xiph.org/flac/documentation_format_overview.html) and [Vorbis comment specification](https://www.xiph.org/vorbis/doc/v-comment.html).

Downloads and edits currently buffer the selected track in memory. Streaming uses bounded ranges. For large masters, measure peak memory before choosing a persistent chunk store. Resumable partial downloads, conflict resolution across multiple editable replicas and edits to server files remain future work.

## Decisions deliberately left open

Validate real media distributions, metadata preservation and startup latency on the source machines before committing to a permanent database or client stack. Physical output, mobile battery life, accessibility with assistive technology and listener enjoyment require direct evaluation. A public endpoint, licensing choice, or new path into a home network would require separate decisions.
