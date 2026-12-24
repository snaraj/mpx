# First implementation decisions

## Identity and preservation

An item is a copy, with an opaque ID for an indexed path and a SHA-256 digest of all its file bytes. Two equal files at different paths remain separate items. Even if the title, artist and album match, a different directory, release ID or edition can produce a separate sleeve. Original tags are exposed as arrays with normalized keys. The external probe can flatten some values. Missing metadata does not authorize an external lookup. A changed file requires a rescan, and reads are pinned to the expected digest and file signature.

This is a conservative local grouping heuristic. A path reused with new contents keeps its ID, while a move to a new path creates a new ID. The digest lets clients detect a changed source. Offline versions use both source ID and source digest. An old edited copy remains independent when a new version is saved. Multi-disc albums in separate folders, compilations missing album-artist tags and inconsistent tags can split into multiple sleeves. Explicit reconciliation of compositions, recordings and releases needs actual collection evidence. The [MusicBrainz release model](https://musicbrainz.org/doc/Release) distinguishes editions and media. Its [recording style guide](https://musicbrainz.org/doc/Style/Recording) explains how remastering affects identity.

## Storage and search

SQLite with WAL and FTS5 keeps a modest server self-contained. The scanner builds a temporary set of seen IDs, hashes changed audio files, deduplicates JPEG and PNG artwork by content, and marks missing items unavailable only at the end of a committed walk. A traversal failure aborts the transaction. Unrecognized individual files are skipped. The scanner checks the device and root directory identity across scans. A replaced root or an unexpectedly empty scan preserves the previous catalog and returns an error. If a remount legitimately changes the identity, verify the source and build a fresh index in a separate file.

Search uses normalized Unicode terms, token-prefix matches, an ordered FTS row cursor and keyset pagination. Results and HTTP-style byte ranges are bounded. The desktop player automatically follows cursors in batches of 200. It appends unique tracks, groups sleeves by release and explicitly reports an incomplete response. The client still retains track summaries in memory and the song list creates one DOM row per result. This design needs virtualization before very large collections. Incremental scans reuse unchanged file signatures. Sidecar artwork is still read on rescans. When available, gdk-pixbuf-thumbnailer with prlimit or ImageMagick generates bounded shelf previews after the catalog commit. Smaller derivatives are cached separately. Selecting a sleeve and saving it offline use its original indexed bytes. A separate SQLite connection and sidecar database keep playback commands writable while the scanner holds the catalog writer lock. Search reads the most recent committed catalog. The benchmark isolates catalog and search cost. It excludes audio parsing, hashes, image retrieval and rendering.

### Optional metadata-first scan

A folder index can defer reading all audio bytes until the recording is first used. An empty digest denotes an unprepared item. An opaque generation derived from the copy ID and file signature lets the player detect a rescan between browsing and preparation. Preparation pins the file during hashing and updates the database only if the same signature is still present. The range reader rejects an empty digest. The default server scan still hashes all changed recordings before publication.

The desktop uses a separate, time-limited process for deferred preparation. A slow hash leaves polling and playback control available. The owner must still hold the same playback occurrence after preparation before sound starts. At track end, the player retains the pending transition through a concurrent queue edit. A pause, replacement or transfer invalidates that transition.

## Transport and playback

For this prototype the process boundary supplies access control. Any client with pipe access can read the collection and control its transport. The backend accepts operations for catalog search, detail, artist credits, lyrics, artwork, bounded original-byte reads, state and commands. There are no remote shell, media write, delete or arbitrary file-path operations. A local Chromium harness intercepts requests on a reserved synthetic origin. It maps fixed routes to the local interface and the private pipe. No website is deployed. Browser automation is a temporary adapter for testing the client contract across platforms.

Commands carry a revision. A stale command fails rather than overwriting a newer selection. A queue may contain repeated copies. Opening a second controller leaves ownership unchanged. Selecting a new recording can claim the output. A disconnected controller recovers a snapshot on reconnect. The transport describes requested state. The active player refreshes a 15-second lease. If it disappears, the next state check releases its output and pauses playback while retaining the queue. This build has no acknowledgment of audible output or timed position exchange. There is no remote guest session or real-time device handoff in this build.

## Queues, playlists and lyrics

The playback queue is shared by the controllers of one transport. Commands that edit queue positions check the revision, including repeated occurrences of the same ID. Starting a playlist validates every ID and replaces playback and the queue in one transaction. The saved playlist stays in IndexedDB, with a revision check inside the write transaction to prevent a stale window from overwriting edits. Playlist entries refer to indexed paths by opaque copy ID. They do not follow a file moved into a new directory.

The desktop bridge routes the optional folder and hosted player through separate synthetic origins. The folder worker accepts a configured index and a fixed refresh command. The UI cannot supply paths or shell commands. Disk lyrics come from embedded text or a matching sibling LRC, with bounded reads and file signature checks. Text imports stay in the selected origin's IndexedDB. The artist page derives facts from local tags. Research links are constructed for copying only.

## Offline edits

The client reads original chunks with the selected source digest, checks the full digest, and commits the complete file, metadata and cover together in IndexedDB. A downloaded FLAC title edit replaces TITLE fields in the comment block, preserving non-title vectors and the remaining file bytes. The edited copy's source digest continues to identify the original. Alternative titles in multiple TITLE fields are intentionally replaced. Files without a supported comment layout fail closed. See the [FLAC format overview](https://www.xiph.org/flac/documentation_format_overview.html) and [Vorbis comment specification](https://www.xiph.org/vorbis/doc/v-comment.html).

Downloads and edits currently buffer the selected track in memory. Streaming uses bounded ranges. For large masters, measure peak memory before choosing a persistent chunk store. Resumable partial downloads, conflict resolution across multiple editable replicas and edits to server files remain future work.

## Decisions deliberately left open

Validate real media distributions, metadata preservation and startup latency on the source machines before committing to a permanent database or client stack. Physical output, mobile battery life, accessibility with assistive technology and listener enjoyment require direct evaluation. A public endpoint, licensing choice, or new path into a home network would require separate decisions.
