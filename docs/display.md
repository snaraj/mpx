# Approved display pages

The [display module](../src/catalog/display.rs) is an opt-in Rust library
boundary for a trusted publisher and host. The [selected listener](listener.md)
still supports exactly three scopes. It cannot request these pages. No endpoint,
enrollment, signing authority, operator access or device UI is included.

## Rescan older catalogs

An earlier catalog can have a cover checksum without a record of where
the picture came from. The next explicit scan reads them again, even
if their timestamps and folder artwork are unchanged. Allow for this
one-time read before preparing a publication. The scanner retains verified
recording checksums. Run a full scan before publishing a deferred catalog.
A new snapshot needs a new publication pin and separate display approval.
Never fill in a missing origin from a matching image checksum.

Linux startup still detects media and sidecar changes. A restart alone does
not rewrite an otherwise unchanged retained catalog to fill missing origins.
Before an explicit scan, coordinate any reader that pins the catalog file.
Preserve its previous publication and rollback data. Recheck the new file
and its independent approvals before making it available to that reader.

## Prepare covers offline

1. Start with a complete, immutable publication and an independent source
   witness for each association. Use the explicit embedded flag from the catalog.
   A missing flag means no artwork. Require separate approval for external
   artwork even if it matches an embedded image. Never fetch a tag URL, infer
   permission from a matching hash or search the recording's siblings.
2. Pass the approved source SHA-256, origin and at most 2 MiB of stored cover
   bytes to `display::prepare`. Use an approved decoder. Reject multiple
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

### Portable JPEG previews

The optional [Rust decoder](../src/catalog/display/portable.rs) works without a
platform image framework. Choose a decoder before preparing a publication.
For example, an approved untagged JFIF source can use

```rust
let (cover, pixels) = display::prepare(source, origin, encoded, |bytes| {
    display::portable::decode(bytes, &mut current)
})?;
```

The host supplies the exact approved bytes, a verified source association and
a fast cancellation check. Use a separate serial worker. Check the same
authority again before committing the result. A failed check makes the
preview unavailable. Never retry a refused profile as untagged RGB.

- Accept a single 8-bit grayscale, 4:4:4 or 4:2:0 JFIF with sequential or
  progressive Huffman coding. Limit input to 2 MiB, dimensions to 2,048 on
  each side, outer markers to 256 and scans to 32. Unsupported encodings
  including PNG, CMYK and Adobe markers require a different approved
  publisher. The existing macOS workflow above remains available.
- Allow only a bounded classic EXIF subset with explicit normal orientation.
  Inspect the extents of the optional thumbnail without decoding its pixels.
  Discard annotations, reject overlapping directories and reject unsupported
  rendering instructions. An additional EXIF profile copy must equal the
  complete APP2 profile.
- The default entry point refuses embedded profiles. A trusted publisher
  may explicitly call `decode_approved(bytes, &mut current, accept_profile)`
  instead. Compare the entire profile with an independently verified
  allowlist. Neither a profile name nor its presence in an approved cover
  establishes this permission. If policy requires a profile, the caller
  must enforce that requirement separately.
- Some older v2 profiles end one byte beyond their last tag in an
  unfinished four-byte word. For a separately verified source with exactly
  one nonzero byte in that position, choose
  `decode_legacy_v2(bytes, &mut current, approved_profile, approve_padding)`
  before starting. It requires both an exact match to the whole approved
  profile including that byte and separate approval for this layout. It
  refuses ordinary and untagged input. Never use it to retry a failed
  decode. Do not infer approval from the layout or treat the source as
  its own reference.
- Allow at most eight contiguous ICC segments totaling 128 KiB. Support a
  limited RGB display or scanner matrix and curve transform from ICC v2 or
  v4 with a D50 XYZ connection space. Unsupported lookup tables, conflicting
  color instructions and invalid transforms make the preview unavailable.
  Validation covers only the supported transform and framing. It cannot
  establish the correctness of arbitrary optional profile metadata.
- Reconstruct each block by columns, then rows. The inverse transform
  keeps two fractional bits between passes and rounds exact ties toward
  positive infinity. The rounding affects the pixel revision. After any
  decoder change, recompute and approve the new raster before display.
- Convert to sRGB with clipping before area averaging. Preserve small
  dimensions and reduce the longest edge to at most 128 pixels. Derive the
  revision from these exact output bytes. Different decoders can produce
  different revisions for the same source.
- Budget up to 24 MiB for coefficient storage, 384 KiB for the area
  accumulator and 49,152 bytes for the final raster. Also budget the input,
  profile, tables, runtime and any retained previews. Polling is cooperative.
  A blocked host callback can delay cancellation.

Disable this option by using the previous authorized decoder or omitting the
preview. Playback, the restricted listener and the approved source stay intact.

## Approve one display attachment

A trusted host can use [attachment::publish](../src/catalog/display/attachment.rs)
for a single ordered page. The application supplies no default channel.
Do not expose the API to a listener. Pairing, selecting a recording and
authority to inspect a local cache are each insufficient for disclosure.

1. Authenticate the device, server and independent operator. Use SHA-256 of
   the verified certificate bytes for each endpoint identity. Check the three
   public keys for equality using the same canonical public key encoding.
   Supply their distinct SHA-256 digests over DER SubjectPublicKeyInfo.
   Derive a new channel binding on both sides. Never trust peer-supplied
   identities or digests. Retire the old attachment before reuse.
2. Require a separate local inspection policy for each original row,
   including the exact source and permission to check an edition when
   applicable. Supply an independent display plan and match the complete
   visible order. Choose either schema 1 or pictures only for all rows.
   Neither mode releases supplemental fields or supports a cross-page
   group. An incompatible profile must fail without a retry.
3. Provide a monotonic cutoff and a wall-clock interval of at most 300
   seconds. Check continued eligibility during local preparation. The host
   must verify both signatures over the same fresh 180-byte binding and
   compare the local statement against independent policy. Return the
   digest of the binding that was actually approved. Never send the
   statement or its private source associations to the device.
4. Stage a single payload at a time with no I/O or reentry. Check authority
   during the separate flush, interrupt pending operations on loss and
   clear staged and visible copies synchronously. Do not wait for the next
   request. Only a complete page followed by retirement reports success.

The local handoff uses a version 1 table of at most 16 rows, followed by
ordered recording frames of at most 81,968 bytes each and a 48-byte
retirement. The receiver must independently validate the binding, slots,
recording identities, documents, pixels and whole membership before
presentation. Never infer permission from the table. Disable the host
adapter and withdraw any outstanding visit to revert to the prior flow.

The 180-byte approval binding is the ASCII marker `MPXB`, the 32 ASCII
hex digits of the one-use challenge, two big-endian u64 Unix times in
seconds (issued, expires), then four 32-byte values in order. They are
the server certificate digest, device certificate digest, table digest
and channel binding. The table commits to the local statement, including
the independent operator key digest. Verify this binding on both peers
before the first handoff. Never take the channel binding or trust anchors
from the statement. Old signatures cannot approve a replacement.

The host owns the final transfer and interruption. It must serialize the
handoff with withdrawal, release the publication latch before doing I/O
and discard any buffered payload on loss. A return from the flush callback
after withdrawal does not count as success. Receivers must observe expiry
and clear on disconnect even when a retirement cannot be delivered.

A proposed album cover applies only if the publisher confirms the entire
membership. If even one nomination is absent, abandon the attachment before
sending the table. Individual recording approvals cannot repair that table.
Any different set of rows requires fresh approval.

The eligibility predicate can run under the publication latch. Use a
nonblocking local check with no I/O or reentry. Invalidate the transport
outside the latch. Clearance can precede the approval callback if the
host loses eligibility while it prepares the challenge.

## Prepare a page in memory

The optional [publisher store](../src/catalog/display/store.rs) reads only
the pinned catalog and its private, digest-named art files. Use it on a
trusted offline host. It never starts automatically. Prepare one page at a
time, off the playback worker.

1. Independently authorize offline preparation. Pass the publication digest
   and 1–32 distinct `store::Witness` values to `Publication::prepare_page`.
   Each contains a track ID, a recording version and optionally the approved
   origin and encoded image digest. Omit the cover witness for text only.
   Supply a `current` callback that checks preparation authority and any
   expiry. Interrupt outstanding work on withdrawal.
2. Supply a trusted bounded decoder. On macOS build the ImageIO adapter
   above. Authenticate the installed helper once, protect its directory
   and executable against replacement, and give its absolute path to
   [`raster::Decoder::new`](../src/catalog/display/raster.rs). Never use
   a path from a catalog, client or environment variable. The helper
   must be the single-process adapter with no descendants. Use
   `|encoded| decoder.decode(encoded, current)` with the same fast,
   shared withdrawal check used during preparation. Keep withdrawal
   permanent. The adapter polls during the decode. It clears
   the child environment, caps the input and frame, checks EOF, and
   stops and reaps a stalled helper after a ten-second budget per image.
   The decoder sees only encoded cover bytes. Other hosts must supply a
   separately validated adapter or keep covers unavailable.
3. The store checks source and origin per row before reuse. A decoder
   failure, missing artwork, invalid witness association or overlarge
   file leaves that row without artwork. A changed catalog, stale recording
   version, duplicate recording or withdrawal aborts the page. Decode
   each distinct source at most once per preparation. Up to 32 unique
   RGB rasters occupy at most 1,572,864 bytes, excluding descriptors,
   reader and decoder memory. The store retains no encoded images.
4. Use `descriptors` only on the trusted publisher. Separately approve
   the current peer, visit and exact rows as described below. Supply
   that authorization to `Store::approve`. Never copy the descriptor
   list into an approval without that independent decision. A subset
   can omit artwork. Adding or substituting a picture fails. Read
   `StoredPage::metadata` and `StoredPage::preview` by approved slot.
   On the first preview for each approved slot, check dimensions, length
   and digest, then recheck authority before committing. The page borrows
   these immutable pixels for later reads of the same slot. Every read
   checks the visit, deadline, withdrawal and current catalog. Changing
   pages discards all 32 possible references. No recording or encoded
   image is reopened. The general `Page::preview` callback still validates
   every response from its external reader.
5. Withdraw and drop the page and discard the store on loss of eligibility.
   Retire visible client content independently. The store provides no
   route, peer authentication or additional listening permission.

### Reuse covers on overlapping pages

A trusted offline publisher can call `Publication::pager(pin, current, decode)`
for a single uninterrupted preparation permission. Pin one trusted decoder
and make both it and `current` observe the same permanent withdrawal signal.
Use `advance` with 1–16 independently witnessed recordings, even if only
one row changed. This API grants no display rights. Each visible page
still needs a fresh decision.

A successful call lends the current store. Finish all reads, withdraw that
visit and clear its copies before asking for another page. On cancellation,
expiry or a change of publisher, publication, decoder or permission, interrupt
the decoder and retire or drop the pager. An idle pager does no polling.
The host must act on revocation even when no requests arrive. An error
from `advance` retires the pager. Missing or invalid art still leaves an
individual row without pixels.

Only a verified raster in the immediately preceding window can save a decode.
The publisher reopens the source and checks the actual content, origin and
association every time. It moves matching pixels into the new page and drops
everything left over, including negative results. Reuse never carries over a
row's previous provenance or a visit's permissions. If two different encoded
sources share one raster, one may require another decode after the move.

One 16-image window holds at most 786,432 bytes of RGB. During replacement
the two windows together hold at most 1,572,864 bytes of RGB. Budget the
source read, decoder and descriptors separately. Use `prepare_page` directly
for unrelated requests or to disable reuse.

## Admit a single visible page

The [optional issuer](../src/catalog/display/issuer.rs) serializes approval
for one authenticated attachment. It opens no channel. A trusted host
must authenticate both the attachment and the **entire** independent
display decision. Never construct either from a listener request, a
remembered pairing, an image descriptor or a listening grant. Without
that authority keep the existing text shelf.

1. Keep one `display::issuer::Issuer` per attachment. Call `begin` with
   the prepared store, the authenticated `Peer`, distinct visible store
   slots in presentation order and the host's monotonic cutoff.
   The complete publication SHA-256 and the listening catalog generation
   are different values. The issuer checks both. Beginning another page
   withdraws the preceding page or pending request even on failure.
2. Send the fresh `Pending::challenge()` to the trusted display authority
   with the exact binding and desired rows. The challenge uses the platform
   random source. It is a correlation value. It conveys no permission.
   A trusted decision must name the same challenge, device, library,
   publication and catalog generation. Supply the independently approved
   track IDs and versions in exactly that order, including only explicitly
   approved picture descriptors. A row may be approved as text alone.
3. Call `Pending::admit` once. The absolute expiry must be after the
   current wall time and within 300 seconds of the challenge. The earlier
   of the host cutoff and the monotonic budget measured from the start
   applies. The returned visit and stored page are inseparable. Use the
   **display order**, starting at zero, for metadata and preview calls.
   Recheck at presentation. Never substitute another visit for a queued
   request. A wall clock regression observed during a check, expiry,
   withdrawal or a failed publication check retires the page. Restoring
   the same files still requires a new decision.
4. On disconnect, suspend, permission loss or a replacement, withdraw
   immediately. The handle returned by `begin` works during approval
   and after admission. Dropping the issuer withdraws its active page.
   Discard the old page, queued replies and visible content before a
   replacement. A commit holds the withdrawal latch. Only copy into a
   bounded local slot there. Never reenter the issuer or perform transport
   I/O from the callback. The host must cancel any writes already admitted
   separately. Never persist or reconstruct a pending challenge.

The lower-level `Store::approve` remains available for trusted integrations
that enforce their own lifecycle. It does not consume a visit. Do not
fall back to it after an issuer rejection.

## Approve a gallery page

Use the optional [local host](../src/catalog/display/host.rs) when a trusted
publisher and operator control the same process. It is disabled unless a host
calls it. Only an operator authorized to disclose this publication may supply
the policy. Authentication of that operator, the attachment and the complete
decision belongs to the host. Without all three, show the existing shelf.

1. Select up to 16 distinct recording IDs and versions in the pinned catalog.
   The publisher calls `Publication::candidates` with its trusted generation
   and live inspection check. Each result identifies an association. It
   grants neither preparation nor display rights. Approve offline preparation
   separately as described above. A missing source cannot be guessed.
2. Keep one `host::Host` per independently authenticated attachment. Call
   `open` with the verified peer, prepared store, visible slots in order
   and a monotonic cutoff. The trusted control receives a fresh challenge
   and an immediate withdrawal handle. Require explicit opt-in for this
   device, library, publication, generation, challenge and absolute expiry.
   Never use a listening receipt, previous visit, address or device label.
3. Supply one `Rule` per visible slot. Each permits all schema 1 text
   for that recording ID and version. Exclude the row if any of its text
   is outside the permission. Optional pixels require the exact encoded
   digest and origin, including separate approval for external images.
   Without a cover rule the slot is text only even on a warm hit. A missing
   or mismatched requested image denies the decision. A separately approved
   text-only page can replace it.
4. Capture the session visit when scheduling. Call `present` with that
   visit and the zero-based **visible** slot. On success the callback gets
   both the canonical document and optional verified pixels together.
   Only make a short synchronous local copy. A refused copy ends the page.
   Never block, reenter or write to a transport under the withdrawal latch.
   Check the visit and row again before drawing. Keep one request in flight.
   Sixteen 128-pixel square images occupy at most 786,432 RGB bytes before
   any copies. The documents add at most 524,288 bytes.
5. On cancellation, replacement, suspension, expiry or loss of authority,
   withdraw and clear the pending and visible copies. A failed replacement
   also retires the prior page. Ignore late work carrying the previous
   visit. Restart with a fresh independent decision. Never downgrade to
   direct approval after a refusal.

## Associate a cover with an approved album

A recording decision says nothing about reuse on an album tile. Only an
authority that independently knows the edition and may verify complete
membership can authorize this opt-in operation. Use the existing text shelf
if that authority is absent. The recording-only API is unchanged.

1. During the same fresh challenge authenticate a single
   `display::issuer::album::AlbumDecision`. Bind its entire `page` decision
   and its ordered `groups` together. Each `Group` names one complete
   edition and one explicitly approved `representative`. Use the zero-based
   slot of the representative. In `members`, bit 0 means the first approved
   row and bit 15 means the sixteenth. For example, positions 0 and 2 use
   mask 5. Reject a different order, another grouping or a different visit.
   Do not use a client label or a search result as the decision.
2. Call `Pending::admit_albums` once in place of `admit`. This accepts
   1–16 distinct rows and at least one disjoint, nonempty group. The
   representative must belong to its group. A malformed policy rejects
   the page. A page mask cannot approve a larger group.
   The host checks the pinned index for complete release membership in one
   pass, checking cancellation between batches of at most 4,096 release keys.
   Only the approved group members need additional raw catalog reads.
   No media or cover is fetched during association. On the same immutable
   store each nominee can reuse a count from a completed scan. The 32-byte
   table stores 0 for unknown and 17 for all larger counts. Every new
   decision still checks all member tags, positions and covers. Dropping
   the store drops its counts. No permission or previous grouping is cached.
3. An incomplete set, mixed catalog keys, missing original album or artist
   identity, incompatible edition tags or duplicate disc and track position
   suppresses the association. Declared totals must agree for the edition's
   discs and separately for the tracks of each disc. A publication may
   contain fewer tracks than the stated total. Every indexed front in the
   group must be individually approved, present and identical in source, origin and
   verified descriptor. A member with no indexed front may be included.
   Never promote a thumbnail or try another member after a refusal.
   Catalog grouping cannot prove a commercial edition by itself.
4. Use `AlbumPage::metadata` and `AlbumPage::preview` for the exact visit
   and slot. Only the nominated row can return an additional membership
   mask with its verified pixels. No other recording gains those pixels.
   Return false from the synchronous preview commit to retire the page.
   The host must match the complete set of recording IDs and versions in
   the displayed album to the approved slots before drawing, including
   after filtering. Otherwise keep the album placeholder. Apply every
   withdrawal, expiry and clearing rule above to album copies as well.

To stop using associations, withdraw the visit and clear pending and visible
copies. A subsequent recording-only page requires its own fresh approval.
The synthetic `album_page` catalog tests include missing covers, conflicting
editions, reversed slots, bit 15, a seventeenth recording and replacement.

### Verify an edition spanning multiple pages

A partial mask must never stand in for a larger group. For 17–4,096 members,
authenticate a separate `display::issuer::album::EditionDecision`. Bind all
of the following in one decision under the same challenge and deadline.

- The ordinary display page with 1–16 approved rows, all from that edition.
- The complete ordered list of unique `Member` identities and versions, with
  an explicit source digest and origin for every indexed front. A missing
  witness is valid only for a recording with no indexed artwork.
- One zero-based representative in the visible page. That exact row must be
  approved for both its preview and this presentation of the complete album.

Use `Pending::admit_edition` only while every contributing page remains
current and independently verified. Do not combine grants from different
visits. Reject conflicts, missing members and unavailable evidence. The
additional scan reads at most 32 MiB of framed catalog data across the
entire list, one bounded row at a time, then checks complete membership in
the pinned index. It fetches no additional artwork or recordings. Keep this
work off the audio thread and stop on cancellation.

Use `EditionPage::metadata` and `EditionPage::preview` on visible rows only.
The nominated preview alone includes the verified count. This is a
consistency check against the authenticated roster. Neither a count nor a
page mask supplies the roster. The consumer must verify exact identity and
version for the whole displayed edition, even if sorted differently.
Withhold the cover on incomplete, merged or stale groupings. Clear the
entire presentation if any contributing page is lost, or on any existing
withdrawal condition. A failed preview callback retires this visit.

## Approve additional original tags

Use this optional operation only with an independent decision about the exact
original tags. An existing recording approval cannot grant a new label. Keep
the original page path when those fields have no separate approval.

1. For one challenge, authenticate the entire
   `display::issuer::originals::OriginalsDecision`. Bind the existing page,
   its expiry, peer and publication and one ordered `FieldGrant` per visible
   row. Each repeats the track ID and version. Explicitly grant only the
   needed `Fields`. All four permissions default to false.
2. Call `Pending::admit_originals` for 1–16 rows. The host checks the complete
   order before reading additional tags from the pinned catalog. No cover or
   recording file is read. A malformed grant, conflicting spelling, repeated
   scalar or unsupported requested label rejects the page.
   Additional labels reject Unicode bidirectional controls, including the
   Arabic, left-to-right and right-to-left marks. Ordinary right-to-left
   text remains valid. A zero-width space alone cannot supply a label.
   Keep it inside actual text. Do not rewrite a tag to force a match.
3. `OriginalsPage::metadata` has the same document shape and limit as the
   ordinary page. With the respective approval, a single original `disc`
   or `track` tag may fill an absent `discNumber` or `trackNumber`. Preserve
   the string, including leading zeroes and totals. Include the approved
   values in the receiving client's independent typed comparison.
4. Call `originals` only if a catalog number or medium is approved. The
   callback borrows those two optional labels independently. It accepts
   one of `catalognumber`, `catalog_number` or `catalog number`, and
   separately `media`. Missing and withheld labels are both absent. Neither
   replaces the edition or release version. Do not substitute a filename,
   path, comment or catalog fallback. A client without an independently
   approved channel for these fields cannot display them.
5. Follow the same withdrawal and callback rules for all fields and previews.
   To revert, withdraw, discard all visible and pending copies and request a
   fresh ordinary decision. No stored authorization changes.

## Present approved fields and covers together

Use [gallery](../src/catalog/display/gallery.rs) when a single display
decision covers recording labels, optional original fields and album art.
This is a local Rust interface. The host still authenticates the operator,
the attachment and the complete decision. Keep display disabled without
that authority. The selected listener has no display operation.

1. Begin a fresh challenge with the issuer for this attachment. Authenticate
   one `display::issuer::gallery::GalleryDecision` binding the peer, pinned
   publication, generation, challenge, expiry, ordered page, association
   and ordered field grants together. Include each exact track, version and
   approved image descriptor. Never join decisions from separate visits.
2. Include one `FieldGrant` per visible slot, even for a slot with no
   additional permissions. Choose `Association::Recordings` to show each
   recording on its own, `Albums` for disjoint complete groups within the
   1–16 visible rows, or `Edition` for one separately verified roster of
   17–4,096 recordings. Use the same membership checks described above.
   Only a representative can carry the extra album permission.
3. Call `Pending::admit_gallery` once. Capture `GalleryPage::visit()` with
   each scheduled slot. Call `present` on the serial worker. The callback
   receives the exact visit, zero-based visible slot, canonical document,
   verified RGB if approved, optional original fields and any nomination.
   The originals are present only for a catalog number or medium grant.
   A permitted but missing value remains absent. A declined small-group
   association leaves only the individually approved rows available.
4. Copy the bounded values synchronously. Never block, reenter the issuer
   or send over a transport from the callback. Return false on failure.
   Recheck the authenticated visit before transport and presentation.
   Verify the complete current group before using `Nomination::Mask` or
   `Nomination::Members`. A count alone cannot prove membership. Keep
   unapproved track thumbnails empty even when the album has a cover.
5. A refused handoff, invalid current slot, withdrawal, expiry, replacement
   or loss of publication ends the page. Discard in-flight, staged and
   visible data for that visit immediately. A delayed call with an old visit
   cannot clear the replacement. To return to a simpler presentation,
   withdraw and request a fresh decision for the narrower set of fields.

## Approve only the recording’s picture

The trusted publisher can authorize a recording’s own cover independently
of every original label. This works even when a label is ambiguous or too
long for the ordinary display. Nothing retries a failed text decision.
The selected listener has no picture operation.

1. Prepare the exact sources as above. Obtain a fresh challenge with
   `Issuer::begin`. Independently authenticate picture-only scope, peer,
   publication, generation, expiry, challenge and ordered rules together.
   Never infer permission from preparation, an earlier decision or playback.
2. Supply one `display::issuer::pictures::PictureDecision` for 1–16
   visible rows. Each `PictureRule` names a track, version and required
   `Artwork` descriptor, including its exact source, origin, pixel revision
   and dimensions. An unavailable or mismatched front rejects the decision.
   Call `Pending::admit_pictures` once. The ordinary text policy stays strict.
3. Capture the returned page’s `visit()` when scheduling the slot. Call
   `PicturePage::present` on the serial worker. Its callback receives the
   visit, zero-based slot, canonical schema 1 document and verified RGB
   together. The document contains the exact track, version and picture.
   All nine original labels are null. Credits are empty and all five roles
   appear in `unavailable` in schema order. This describes disclosure only.
   It says nothing about the presence of original tags in the library.
4. Use the [same handoff and retirement rules](#admit-a-single-visible-page).
   Only copy the bounded result in the callback. Return false on failure.
   Recheck the independent visit at presentation and clear pending and
   visible data immediately on withdrawal. No album association, other
   recording, original field or later visit inherits this permission.
   To show labels, withdraw and request a new decision for the desired fields.

## Keep original spellings with a picture

Use [labels](../src/catalog/display/labels.rs) only when the operator has
separately approved a recording's picture and the precise original keys
to show with it. This preserves long titles and different album artist
credits under their own keys. The ordinary page and its limits stay the
same. A failed request grants no alternative access.

1. Authenticate one complete `display::issuer::labels::LabelDecision`.
   Bind the peer, publication, generation, one fresh challenge, deadline
   and all ordered picture rules and field permissions. Require one
   `Permission` per slot with the same track and version. For 1–16 rows
   explicitly name each allowed `Field` once in the desired order.
   An empty field list approves only the picture.
2. Call `Pending::admit_labels` once. Treat any error as a refusal for
   the entire page. Each chosen key keeps its own ordered values.
   `albumartist`, `album_artist` and `album artist` are separate choices.
   A missing approved key has no values. A withheld key has no entry.
   Do not choose between spellings, fill gaps or infer an album grant.
3. Check the exact original key and values against the independent plan.
   Title and album allow one value each of up to 512 Unicode scalars and
   2,048 UTF-8 bytes. Other values allow 120 scalars and 480 bytes.
   Artist, the three album artist spellings, performer, composer and
   arranger allow 32 credits in total. All other keys are single valued.
   Blank values, controls and bidirectional formatting marks fail closed.
4. Call `LabelPage::present` with the same visit and slot. The callback
   receives the picture document, RGB bytes and separate labels together.
   Keep the callback short and nonblocking. Stage only for this visit and
   refuse any mismatch. Clear every pending and visible copy on failure,
   withdrawal, expiry, replacement or disconnect. To return to ordinary
   pages withdraw the visit and obtain a fresh ordinary decision.

This local operation supplies no transport, enrollment or listening rights.

### Verify a common front with original labels

An approved recording can show its own front while its album still needs
an illustration. To use one front for the album, authenticate a separate
`LabelAlbumDecision`. Bind the same visit and original field plan to the
exact stored release key, the complete ordered roster of 2–4,096 copies
and one nominated visible slot. Use a fresh challenge. Keep each member's
recording ID, version, origin and original cover digest together. A member
with no source picture needs an explicit absent witness.

Call `Pending::admit_label_album` once with this decision. Every visible
recording must belong to the release. All copies, including those beyond
the current page, must agree on the release evidence and the front when
present. Different spellings of album artist stay separate. If two disc
or track keys occur together, their full values must agree. A shared
title or a matching pixel digest alone cannot establish membership.

Stage the entire visible page before display. Only the nominated
`LabelAlbumPage::present` callback includes the approved release key.
A verification-only member supplies no visible recording details. Retire
the entire page when any contributing identity, approval or visit changes.
For conflicting artwork, keep the illustration until a separate decision
permits each recording to present its own front.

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
A withdrawn page rejects late work before consulting the catalog again.
Do not retry it when the mount returns. Active requests still check the
publication and recheck withdrawal at commit.
A catalog change detected before commit rejects the result. Never reissue old
approvals on restart. Fall back to the existing text shelf on failure.

Run the catalog display tests through `make check`. The macOS raster test also
checks color order, dimensions, stripping, truncation, CRCs and animation.
These checks use generated data and do not establish live device authority.
