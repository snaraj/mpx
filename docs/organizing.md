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

Replaced recordings require refreshing an older collection window before editing. The overlay affects Organize and the tags in track details. Catalog summaries, regular search, artist pages and audio properties continue to use the source catalog. Technical fields such as codec, sample rate, size and duration are read-only. Identifiers, paths, artwork and lyrics are excluded from edits.

MPX saves changes by copy ID in `organize.mpx` in the state directory. Edits survive row reordering and temporary absence if a copy returns with the same ID. A different ID will not inherit them. A writer rechecks the preview revision and count under a lock and publishes the checksummed overlay by atomic replacement. Keep this file with the state backup.

## Limits

- The interface shows 40 tracks per page and accepts up to 24 filters, 32 saved views per source and 32 values per edit. The service returns up to 200 facet entries. Use the column's Find box to surface less frequent values.
- The service allows 16 query words and 32 filters. Search uses substrings without a query language. Numeric thresholds compare finite numbers. Other thresholds compare lowercase text in lexical order.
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
