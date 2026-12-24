# First implementation decisions

## Identity and preservation

An item is a copy, with an opaque ID for an indexed path and a SHA-256 digest of all its file bytes. Two equal files at different paths remain separate items. Even if the title, artist and album match, a different directory, release ID or edition can produce a separate sleeve. Original tags are exposed as arrays with normalized keys. Format-specific tag readers can miss unsupported fields. Missing metadata does not authorize an external lookup. A changed file requires a rescan, and reads are pinned to the expected digest and file signature.

This is a conservative local grouping heuristic. A path reused with new contents keeps its ID, while a move to a new path creates a new ID. The digest lets clients detect a changed source. Offline versions use both source ID and source digest. An old edited copy remains independent when a new version is saved. Multi-disc albums in separate folders, compilations missing album-artist tags and inconsistent tags can split into multiple sleeves. Explicit reconciliation of compositions, recordings and releases needs actual collection evidence. The [MusicBrainz release model](https://musicbrainz.org/doc/Release) distinguishes editions and media. Its [recording style guide](https://musicbrainz.org/doc/Style/Recording) explains how remastering affects identity.

## Storage and search

The native scanner publishes a private, framed snapshot with per-record checksums. A stable sequence cursor survives rescans. Disconnected paths keep a hash, ID and sequence for when the recording returns. The media root is bound by directory identity. Incomplete replacement, changed roots and unsafe file substitutions fail without overwriting the last catalog. Mount a changed root only after checking it and choosing a new state directory. Back up state and media independently.

Full tags, artwork and bytes are fetched on demand. The resident search index shares repeated labels and stores folded word IDs per row. Search combines token prefixes and follows a stable cursor, returning up to 200 items per response. The desktop keeps summaries for browsing and renders bounded pages. The organizer builds its own field index on first use. A separate overlay file stores per-copy metadata edits. See [Organize](organizing.md) for its scope.

A full scan computes hashes before publication. With `--defer-hash`, preparation verifies the selected version before ranges are served. Cached checksums are bound to the copy ID and file signature. The scanner checks these signatures on reads and uses the same file descriptor during verification. This assumes trusted storage. Signature checks cannot detect a malicious device that lies about file identity.

The old SQLite databases remain a separate compatibility format. A one-time private export maps stable identities and playback state. The Rust runtime checks the manifest and startup transaction before it publishes a migrated catalog. Keep the old databases and local browser profiles for rollback.

## Transport and playback

For this prototype the process boundary supplies access control. Any client with pipe access can read the collection and control its transport. The backend accepts operations for catalog search, detail, artist credits, lyrics, artwork, bounded original-byte reads, state and commands. There are no remote shell, media write, delete or arbitrary file-path operations. The native macOS app uses a constrained WebKit scheme with fixed operations. A separate local Chromium test harness intercepts requests on a reserved synthetic origin. It maps fixed routes to the local interface and the private pipe. No website is deployed. Browser automation is a temporary adapter for testing the client contract across platforms.

Commands carry a revision. A stale command fails rather than overwriting a newer selection. A queue may contain repeated copies. Opening a second controller leaves ownership unchanged. Selecting a new recording can claim the output. A disconnected controller recovers a snapshot on reconnect. The transport describes requested state. The active player refreshes a 15-second lease. If it disappears, the next state check releases its output and pauses playback while retaining the queue. This build has no acknowledgment of audible output or timed position exchange. There is no remote guest session or real-time device handoff in this build.

## Queues, playlists and lyrics

The playback queue is shared by the controllers of one transport. Commands that edit queue positions check the revision, including repeated occurrences of the same ID. Starting a playlist validates every ID and replaces playback and the queue in one transaction. The saved playlist stays in IndexedDB, with a revision check inside the write transaction to prevent a stale window from overwriting edits. Playlist entries refer to indexed paths by opaque copy ID. They do not follow a file moved into a new directory.

The desktop bridge routes the optional folder and hosted player through separate source origins. The folder worker accepts a configured index and a fixed refresh command. The UI cannot supply paths or shell commands. Disk lyrics come from embedded text or a matching sibling LRC, with bounded reads and file signature checks. Text imports stay in the selected origin's IndexedDB. The artist page derives facts from local tags. Research links are constructed for copying only.

## Offline edits

The client reads original chunks with the selected source digest, checks the full digest, and commits the complete file, metadata and cover together in IndexedDB. A downloaded FLAC title edit replaces TITLE fields in the comment block, preserving non-title vectors and the remaining file bytes. The edited copy's source digest continues to identify the original. Alternative titles in multiple TITLE fields are intentionally replaced. Files without a supported comment layout fail closed. See the [FLAC format overview](https://www.xiph.org/flac/documentation_format_overview.html) and [Vorbis comment specification](https://www.xiph.org/vorbis/doc/v-comment.html).

Downloads and edits currently buffer the selected track in memory. Streaming uses bounded ranges. For large masters, measure peak memory before choosing a persistent chunk store. Resumable partial downloads, conflict resolution across multiple editable replicas and edits to server files remain future work.

## Decisions deliberately left open

Validate real media distributions, metadata preservation and startup latency on the source machines before committing to a permanent database or client stack. Physical output, mobile battery life, accessibility with assistive technology and listener enjoyment require direct evaluation. A public endpoint, licensing choice, or new path into a home network would require separate decisions.
