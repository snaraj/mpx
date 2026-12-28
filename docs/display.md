# Approved display pages

The [display module](../src/catalog/display.rs) is an opt-in Rust library
boundary for a trusted publisher and host. The [selected listener](listener.md)
still supports exactly three scopes. It cannot request these pages. No endpoint,
enrollment, signing authority, operator access or device UI is included.

## Prepare covers offline

1. Start with a complete, immutable publication and an independent source
   witness for each association. Use the explicit embedded flag from the catalog.
   A missing flag means no artwork. Require separate approval for external
   artwork even if it matches an embedded image. Never fetch a tag URL, infer
   permission from a matching hash or search the recording's siblings.
2. Pass the approved source SHA-256, origin and at most 2 MiB of stored cover
   bytes to `display::prepare`. Use a trusted platform decoder. Reject multiple
   images, incomplete or corrupt containers, dimensions outside 1–4096 or more
   than 4,194,304 source pixels before decoding. If decoding fails or the
   platform has no suitable decoder, omit the descriptor.
3. On macOS build the optional [ImageIO adapter](../tools/display.swift) with
   `swiftc -O tools/display.swift -o .local/display-raster` in a trusted
   checkout with a private .local directory. The decoder callback supplies
   exactly one encoded image on standard input, closes it and reads standard
   output with a 49,156-byte bound including the four-byte header. Reject a
   timeout, failure status or extra output. Interpret the first four bytes as
   two unsigned big-endian 16-bit integers, width then height. Return those
   values and the remaining bytes. The adapter applies orientation, flattens
   on black and emits top-down tightly packed sRGB RGB8. It uses Apple
   Compression to validate bounded PNG scanlines. Interlaced PNGs, iCCP,
   iTXt and zTXt chunks, animations and unsupported JPEG variants are
   unavailable. Container checks cannot identify every valid-looking
   alteration. Always verify the publisher's digest. A 128-pixel square
   needs 49,152 bytes. The tradeoff is predictable size over compression.
   Keep decoding off the playback worker.
4. Keep one immutable copy per pixel revision in the host's bounded private
   preview store. Reuse the descriptor only after checking **each** association.
   Budget storage and concurrent decodes separately. Keep originals out of the
   preview store. Publish trusted descriptors together with the exact authorized
   device, library, visit, publication digest, track ID and recording version.

## Serve an approved page

The host must authenticate the peer, check current display authority, enforce
wall time and provide an earlier monotonic cutoff. An approved catalog digest
alone cannot establish currency or authority. Never accept an approval,
deadline, storage path or digest from a requesting client.

Open one `Publication` using the trusted SHA-256 of the complete catalog.
Call `approve` with one fresh visit and 1–32 distinct approved recordings.
Device, library and visit identifiers each contain 1–64 ASCII letters, digits
or hyphens. Track IDs use 32 lowercase hexadecimal digits. Versions and
SHA-256 values use 64. The visit lasts at most 300 seconds. Only this host
holds the page and its withdrawal handle. Use one active page per visit.
A page slot is a zero-based offset into that exact approval list.

`metadata` delivers one UTF-8 JSON object of at most 32 KiB. Keep the object
inside its authenticated visit and slot. Schema 1 contains the following.

- `track` and `version` select the precise copy. Equal titles, release text or
  pixels do not identify a recording. Keep user edits separate.
- `source` is `embedded`. The original fields `title`, `album`, `edition`,
  `releaseVersion`, `date`, `originalDate`, `year`, `discNumber` and
  `trackNumber` are nullable strings. Display no inferred folder or filename.
- `credits` has up to 32 entries. Each contains `role`, one-based `position`
  within that role, `label` and `source`. Role groups are artist, albumArtist,
  performer, composer and arranger, in that order. Preserve repeated values
  and punctuation. The index retains order within a normalized key only.
  `unavailable` lists absent roles. Never infer an instrument or split a name.
  Mixed album-artist spellings, repeated scalar fields, blank values, control
  characters or labels over 120 Unicode scalars reject the page. The host
  can submit a new approval excluding the unsupported row.
- `art` is null or contains `source` (encoded SHA-256), `origin` (embedded or
  external), `revision` (RGB SHA-256), `width`, `height`, `bytes` and
  `format` (`rgb8-srgb`). The source and origin must match that exact row.
  Use a neutral placeholder on absence, invalid pixels or withdrawal.

`preview` reads one bounded object by approved revision. The host read
callback must fill the entire slice and reject trailing bytes. Only a verified
payload reaches the local commit. One page has one synchronous request in
flight. The host can withdraw during I/O. Commit callbacks run under the
withdrawal latch and must perform only a short, non-reentrant assignment.
Recheck the current authenticated visit at transport and presentation.
On source change, suspension, permission loss or restart, withdraw, interrupt
I/O, discard pending work and clear all copies, including visible pixels.
A catalog change detected before commit rejects the result. Never reissue old
approvals on restart. Fall back to the existing text shelf on failure.

Run the catalog display tests through `make check`. The macOS raster test also
checks color order, dimensions, stripping, truncation, CRCs and animation.
These checks use generated data and do not establish live device authority.
