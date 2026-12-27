# Organizing a collection in MPX

Open **Organize** in a connected collection. **An edit applies to every matching track across all pages.** With no filters or search terms, that means the whole collection. MPX stores edits separately and leaves the media files unchanged.

## Find and review a group

1. Choose a field above each of the three columns. Try **Genre**, **Album artist** and **Year**. Use **Other field…** for a custom key. Each value shows a count of tracks. **Missing** selects tracks with no usable value for that field.
2. Click a value to filter the tracks. Click it again to remove that filter. Use **+ Filter** for an exact match, a substring, a range comparison or a missing field. All filters must match. Selecting two genres requires a track to have both.
3. Search in the main box to narrow the tracks. Each whitespace-separated word must appear somewhere in the indexed values. Words can match different fields. **Find** within one column only narrows the suggestions. Check the overall match count before editing.
4. **Save view** keeps the query, filters, columns and sort choices on this device for this source. Reopening a view runs the criteria again. A saved view contains no frozen selection or pending edit.
5. Open the editor, choose one field and a mode, then enter each value separately with **Add value**. Select **Preview changes**, check the criteria, field, values and total, then confirm. A changed selection or concurrent edit requires a fresh preview. After an interrupted request, refresh and inspect the result before retrying.

### Examples

- **Build a listening shortlist.** Filter by `year` greater than `1999` and `genre` is `Jazz`. Add `Evening` and `Quiet` as separate values of `My Group`. Save a view with `my_group` is `Evening` to find that group again.
- **Fill a gap.** Filter by `label` is missing and an exact album name. Check the total and replace `label` with the intended text. The edited tracks leave the missing group immediately.
- **Return to the source tags.** Select the same copies using a field that still matches, such as album. Choose **Reset** for the edited field. Reset removes all MPX changes to that field for these tracks. There is no edit history or single-step undo.

## What MPX stores

| Mode | Effect on each matching track |
| --- | --- |
| Add | Keep existing values in order and append new ones once. |
| Replace | Store the supplied list as the complete value of the field. |
| Remove | Drop matching values. Removing the last one makes the field missing, even if a source tag exists. |
| Reset | Discard the override and use the current catalog value again. |

Values are trimmed. Comparisons use Unicode lowercase and preserve accents. Repeated spellings count once per track in a facet. Different values on a track can each contribute to a count, so counts can sum to more than the number of tracks. Adding only existing values or removing only absent ones leaves that track alone. A changed list keeps the first spelling of each value. A stored list overrides the entire field, so later source changes to that field become visible after reset.

Field names are lowercased. Spaces, hyphens, underscores and dots become a single underscore between words. For example, `My Group` and `my-group` both become `my_group`. Common aliases include `ALBUMARTIST` for `album_artist` and `Record Label` for `label`. MPX collects usable values from tag arrays first and fills missing standard fields from the catalog. Blank strings, nulls and absent fields contribute no value. Track and disc numbers of zero in catalog summaries are treated as missing.

Refresh an older collection window before editing replaced recordings. Edits change what MPX displays and searches. Copy IDs, release membership, track order, audio bytes, recording versions and artwork stay the same. Two editions keep their original groups even if you give them the same name. Technical fields such as codec, sample rate, size and duration are read-only. Identifiers, paths, artwork and lyrics are excluded from edits.

MPX saves changes by copy ID in `organize.mpx` in the state directory. Edits survive row reordering and temporary absence if a copy returns with the same ID. A different ID will not inherit them. A writer rechecks the preview revision and count under a lock and publishes the checksummed overlay by atomic replacement. Keep this file with the state backup.

## Where changes appear

Choose **Collection** again to refresh a previously loaded view. Open **Recording details** to see which fields have MPX edits. Saved offline copies keep their own metadata.

- Collection summaries use the first value of title, artist, album artist, album, year and edition. To replace a caption, choose **Replace**. **Add** keeps the original first value.
- Normal library search matches word prefixes across those six fields, genre and composer. All edited values in those fields can match. Replacing a value removes its old search terms unless another field still supplies them. Use Organize to search arbitrary fields.
- An artist edit also changes the album artist caption when the recording inherited it from the artist. An explicit album artist credit stays independent. A year override takes precedence over an edited date. A catalogue number can supply the edition when no edition or version tag was present.
- Artist pages use edited credits, dates, genres, labels and local biographical text. Release counts still use the original release IDs. The gallery and release list use the first matching copy for captions. Edit the entire release for a consistent album name.

If an edit file cannot be verified, MPX shows source data and flags the fallback in details. It leaves the damaged file untouched and refuses organizer writes. Preparing a recording for playback still uses its original bytes.

## Songwriter and producer credits

Open **Recording details** to see the selected copy’s **Songwriter** and **Producer** under **Credits & release**. The artist page combines credits from matching recordings under **Collection credits**. A name can appear in both roles. Repeated names within a role appear once. **Vocalist** (including `vocals`), **Composers**, **Lyricist** and **Writer** stay separate. MPX never infers songwriting or production from another role.

Use **Organize** to add `songwriter` or `producer` to the library, one name per value. To change an existing credit, choose its actual field. The display recognizes singular and plural tags and ignores case, spaces, hyphens and underscores. Organize keeps distinct source fields separate. Artist replies still use the existing list of labeled credit strings, so older controllers can show the roles under **Credits**. The library artist summary includes up to 64 distinct credits with values up to 256 characters.

On this device, **Offline** uses the tags saved with each copy and combines only the available saved recordings for an artist. Library edits do not rewrite saved copies. The standalone player labels explicit credits in **Recording details** when its local tag reader can read them. Neither view needs an external lookup.

### Review credits for one copy

In the connected collection open **Organize → Review credits → Choose proposals**. Select a private UTF-8 JSON or text file. This view uses the recording named in each proposal, independently of the active filters. It never looks up a recording by title.

1. Verify the title, release, edition, disc, track and copy ID. Read the proposed names and each citation. Sources are supplied by whoever prepared the file. MPX checks agreement and scope. It cannot authenticate a citation.
2. **Decline** skips the suggestion without writing. **Add credit** changes just the empty field on this copy in the shared MPX catalog. **Undo** restores it before you advance. You can use Tab and Enter throughout. Closing the panel discards pending suggestions and keeps confirmed edits.
3. **Next** advances without saving a decision log. Keep the evidence file privately if you need it later. If the catalog changed, regenerate the proposals. If confirmation fails, reopen Recording details before retrying.

For a local tool preparing proposals, read the published recording's `id`, `version`, `release` and `catalog_generation` from one search snapshot. Verify the edition and track against your own evidence first. Use the following tuple layout, replacing the four uppercase placeholders with the actual values. Version and generation are full lowercase digests.

```json
["MPXCREDITS1", "GENERATION", [
  ["ID", "VERSION", "RELEASE", "producer", [
    ["Session log", "recording", "Log 17", ["A. Example"]],
    ["Booklet", "track", "Page 4, track 3", ["A. Example"]]
  ]]
]]
```

The file may contain up to 2,000 proposals in 2 MiB. Each needs 2–8 distinct sources and references agreeing on the same ordered list of 1–32 names. Use up to 128 characters per name or citation. At least one citation must be for the exact `track`. Additional evidence can refer to the `recording` for a producer, or a directly `linked-work` for a composer, songwriter or lyricist. An album-wide credit or an uncertain link is insufficient. Omit ambiguous matches. Repeated proposals for one copy and role are held back together.

The application treats citations as plain text. The connected server checks the proposed role and names, original file identity, catalog generation, release and current edit revision. It receives no source references. A prior override, even an intentionally hidden field, prevents filling the gap. For a correction to an existing credit, use the regular edit preview.

## Local notes and lyrics

Enter short text through **Other field…** or use existing tags. To change a source entry, select the field listed in its tags. The following fields have dedicated places in the recording and artist views.

| Field | Where it appears |
| --- | --- |
| `track_notes`, `description`, `comment` | Recording notes for that copy |
| `album_notes`, `liner_notes`, `album_description` | Album notes in recording details |
| `artist_notes`, `artist_bio` | Artist and recording details |
| `artist_alias`, `artist_origin`, `artist_country` | Artist information |
| `work`, `movement`, `recording_location`, `language` | Recording facts, alongside credits and dates |

The connected recording view also looks for album notes on up to 32 other tracks in the same release, reading at most 2 MiB of catalog records and showing up to four distinct entries of at most 8 KiB each. A comment on a different track stays with that track. MPX uses local tags and supplied notes. It never looks up a biography or fetches lyrics.

**Lyrics** shows a device import for this recording version first. Otherwise the connected view prefers timed embedded text, then a timed sibling file with the same base name and a `.lrc` or `.LRC` extension, then embedded plain text or the sibling text. Sibling files are limited to 256 KiB and support UTF-8 or UTF-16 with a byte order mark. Saved copies can use their embedded text and device imports.

If both names exist, MPX checks `.lrc` first. It tries `.LRC` if the first file is blank, contains a null character or cannot be decoded. Valid plain text keeps its place even when the other file has timestamps. A read error or a file over the limit stops the search. Embedded text remains available.

LRC line timestamps support offsets, repeated times and simultaneous lines. Enhanced LRC markers such as `<00:12.50>` can highlight individual words where the file supplies their times. Select a line to seek when the same recording is playing on this device. Plain text remains readable without timing.

To add your own text, choose **Import lyrics** and a UTF-8 `.lrc` or `.txt` file up to 512 KiB. Check the edition, disc and track when available. Compare **Current** with **After saving**. MPX detects timing from the text and shows **Word markers** when it can highlight parts of a line. A plain import hides original timing until cleared. Replacing a timed device import discards that import.

Choose **Save lyrics** or **Cancel**. Replacing, removing or copying an earlier unversioned import also requires confirmation. A change in another window blocks a stale save. Reopen Lyrics to see the latest copy. Device imports do not update the server or its coverage counts.

## Check collection coverage locally

Run `mpx coverage INDEX_DIR` with the existing private index directory and its media root available. The command prints one JSON object of integer counts after the whole catalog passes. It does not print names, paths, text or identifiers. Keep even these totals private. It reads catalog metadata, Organize edits and eligible local lyric files without preparing audio, writing hashes or changing the collection.

### View a snapshot on this device

1. In a private directory outside the media tree, choose a new filename. Run `mpx coverage INDEX_DIR > coverage.txt` and check that the command succeeds. The file contains JSON. The Mac app’s text picker accepts `.txt` and the browser also accepts `.json`.
2. Open **Collection → Organize → Coverage**. Select **Choose snapshot** and open the file you saved. MPX reads up to 4 KiB locally. It does not upload the file, save a copy or scan the library when you open this view.
3. Read the totals for the whole catalog at the time of the report. They are independent of your filters. The file has no source identifier or timestamp, so MPX cannot tell whether it belongs to the current collection or is up to date. Regenerate the file after changes.
4. Use **Back to filters** or press **Escape** in Coverage to discard the displayed totals and return to your selection. Closing Organize also discards them. The original file remains on your device.

Counts use recording copies unless the row refers to releases, album artist labels or a particular lyric source. Under **Selected lyric sources**, each source has its own total. The plain count is that total minus the copies with recognized timing. A zero denominator means there were no items in that group. An older snapshot without either credit count shows **Not reported** for both roles. Invalid, incomplete, oversized and unreadable reports show an error and clear previous results. Only the complete counts below or the earlier format omitting both credit counts are accepted.

### What the counts mean

| Counts | Meaning |
| --- | --- |
| `tracks`, `releases`, `cover_references` | Published copies, distinct catalog releases and copies referencing artwork. Shared artwork counts once per copy. The image bytes are not checked. |
| `missing_title_tag`, `missing_artist_tag`, `missing_album_tag` | Copies without a nonblank value in that tag after Organize edits. A filename, folder, performer or inherited display label cannot fill a missing tag. |
| `tracks_with_songwriter`, `tracks_with_producer` | Library copies with a nonblank explicit tag for each role after Organize edits. A copy counts once per role across people and spellings, even beyond the artist summary limit. Free-form credits and device-only copies do not contribute. |
| `lyrics_any`, `lyrics_none`, `lyrics_embedded`, `lyrics_sidecar` | One result per copy using the connected view’s preference above, excluding device imports. A timed sidecar can win over plain embedded text. |
| `lyrics_timed`, `lyrics_embedded_timed`, `lyrics_sidecar_timed` | Subsets of the selected lyrics with a recognized LRC line time and lyric text. Headers and empty cues alone do not count. |
| `releases_with_album_notes` | Distinct releases with recognized album notes on any indexed copy, including copies beyond the recording view’s sibling window. |
| `album_artists`, `album_artists_with_bio_or_notes`, `album_artists_without_bio_or_notes` | Distinct nonblank primary album artist labels after edits and fallbacks, trimmed and lowercased. A label qualifies if any copy carrying it has a recognized artist biography or note. These labels can include “Unknown artist” and do not identify unique people. |

Run after indexing finishes and keep the source stable. Coverage measures the published catalog only. It cannot reconstruct files skipped during indexing or verify the source tree. Sibling lyrics are read live using the player’s size, decoding and fallback rules. There is no collection-wide snapshot of those files.

The command uses one immutable catalog and one edit revision for the entire pass. It tracks paths to reject duplicate source entries, validates raw tags before applying edits and reads one copy’s details and lyrics at a time. It allows up to 1,048,576 distinct keys each for releases and album artists, with 64 MiB of key text combined. A failed catalog read, incomplete traversal, pending bootstrap, damaged edits, detected catalog or edit change, or exceeded limit returns a nonzero exit with no partial report.

## Limits

- The interface shows 40 tracks per page and accepts up to 24 filters, 32 saved views per source and 32 values per edit. The service returns up to 200 facet entries. Use the column's Find box to surface less frequent values.
- Organize allows 16 query words and 32 filters. Its search uses substrings without a query language. Numeric thresholds compare finite numbers. Other thresholds compare lowercase text in lexical order.
- Normalized field names are limited to 64 UTF-8 bytes. The index accepts up to 64 distinct original strings per track and field, each up to 1,024 bytes. Oversized source values stay in the original tags. Add and Remove refuse to overwrite an incompletely indexed field. Keep long notes outside the organizer.
- The overlay is limited to 64 MiB, 128 edited fields, one million track-field overrides and eight million value assignments. An empty override still occupies a track-field entry. Absent copies still count toward the limits.

## 100K benchmark

An early Mac measurement of `full_catalog_100k` before the final organizer changes reached **168,263,680 bytes peak RSS** (160.47 MiB). Load took 1,437 ms, prefix lookup 6.877 ms, first facet 2,344.19 ms, filtered lookup 0.951 ms, distinct titles 25.36 ms and reload 1,437 ms. This is one synthetic catalog run. The first facet includes building the organizer on demand.

For a narrower comparison, `organize::tests::synthetic_100k` constructs 100,000 synthetic copies with 1.1 million indexed values, including unique titles and two genres per track. It checks counts, filtered search, the 200-title cap, a collection-wide edit and a reload with only one copy present. Before compaction, three fresh optimized test processes on macOS peaked at 67.98, 64.84 and 68.34 MiB. These measurements include the test process and exclude the rest of the live catalog, UI and playback. They cannot establish a memory ceiling on ARM Linux.

### Reproduce locally

From the repository root, this uses the installed Rust compiler and Python's standard library to run the ignored synthetic test in its own process three times. The compiler's memory is excluded. The test creates private temporary state and requires no media or network.

```sh
python3 -I -B -S - <<'PY'
import os, subprocess, sys, tempfile
with tempfile.TemporaryDirectory() as tmp:
    binary = os.path.join(tmp, "mpx-tests")
    subprocess.run(["rustc", "--edition", "2021", "-O", "--test",
                    "src/main.rs", "-o", binary], check=True)
    name = "organize::tests::synthetic_100k"
    for _ in range(3):
        child = subprocess.Popen([binary, "--exact", "--ignored", "--nocapture",
                                  "--test-threads=1", name])
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
        if child.returncode:
            raise SystemExit(child.returncode)
        divisor = 1048576 if sys.platform == "darwin" else 1024
        print(f"Peak RSS {usage.ru_maxrss / divisor:.2f} MiB", flush=True)
PY
```
