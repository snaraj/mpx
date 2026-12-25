# Private listening history

Open **Settings → History** in the library player. **Keep listening history**
starts off. Turn it on to record playback in this browser or app profile.
**Private session** pauses recording across this origin’s windows until you
resume it, including after restart. Turning history off also stops recording.
Neither switch deletes saved intervals or pauses the player.

Choose **View insights** while recording is off or paused to read the totals
and rankings on this device. Select tracks, albums, artists or genres to
see your top five by listening time. Hourly, weekday and calendar views
use the local offset recorded for each interval. A session that crosses
midnight contributes to both dates. Use Earlier and Later to move between
months with listening activity. The darkest cells mark the busiest times
within the selected view.

Each distinct playback counts once across pauses and seeks. Repeats count
additional plays of the same identified track, even with repeat mode off.
Ended and Skipped describe the last observed event of a play. An ending
does not prove every second of the track was heard. A track tagged with
several genres counts its full time in each genre. Unknown credits may
leave rankings incomplete. Interval data and the exact millisecond totals
remain available through export.

**Export JSON** is available while recording is off or paused. Confirm to
reveal the first page. Save or copy each page before choosing **Next page**.
Each page contains up to 250 intervals, oldest start time first. The native
Mac view offers selectable JSON for copying. **Clear history** asks for
confirmation, erases this origin’s intervals and turns recording off.
Previously exported files and clipboard contents remain outside MPX.

## Privacy and storage

The history feature makes no network requests. It does not send history to
the library, other players, system media controls or analytics. Normal
playback, room controls and the separate [system controls](media-controls.md)
preference work as before. Private session affects history only.

During a preference change, recording and exports pause in other windows.
A pending update cannot authorize a read or write. If the update is
interrupted and a storage warning persists, check available space and turn
off **Keep listening history** to retry access without recording. Opening a
new location at the same player address does not create a private profile.

The preference lives in local storage and the intervals in a separate
`mpx-history` IndexedDB database. Both use the player’s existing origin and
browser profile boundary. The local folder and hosted library have separate
origins. A replacement library served from the same origin in the same
profile shares this history. Sound presets are not user accounts. Anyone
with access to the profile or its local storage may be able to read the
history. MPX adds no encryption, identity service or device fingerprint.

There is no automatic history expiration or record cap. MPX updates the
current interval about every ten seconds and queues writes at boundaries,
normally at most once a second. It also tries to flush on hide and exit.
Up to 64 changed intervals can wait behind one write batch. If storage
fails or falls behind this limit, recording stops with a warning. Export
what is saved and check available space before enabling it again. A sudden
exit, a preference change in another tab or a failed write can lose recent
uncommitted progress. Clearing site data or browser eviction can remove
the database. The server cannot restore it.

## Reading an export

Each JSON page contains `format` (`mpx-history-v1`), `page` (starting at one)
and `intervals`. An interval describes one run of advancing output.

| Fields | Meaning |
| --- | --- |
| `play`, `interval` | Random local occurrence ID and sequence within that play. A repeated recording gets a new ID. A pause, seek or buffering break can split a play into several intervals. A new recording grant starts fresh. |
| `start_utc`, `end_utc`, `utc_offset_minutes` | UTC timestamps and local offset at interval start, positive east of UTC. |
| `from_ms`, `to_ms`, `duration_ms` | Start and exclusive end in the recording, plus full length when known. Unknown length is null. |
| `listened_ms`, `rate` | Elapsed output time and playback speed. At double speed, one second listened can cover two seconds of the recording. |
| `end_reason` | `ended`, `paused`, `skipped`, `seek`, `handoff`, `interrupted` or `unknown`. A checkpoint of a still-open interval uses `unknown`. |
| `track`, `version`, `release` | Catalog references when available. Offline copies use the original track ID. |
| `title`, `album`, `artist`, `album_artist`, `edition`, `genres` | Metadata already present at playback. Summaries often omit genres. No extra detail lookup is made. Text is limited to 256 UTF-16 units per field and up to eight genres. |
| `context` | Library or offline selection, media element or gapless clock, playlist flag, repeat setting and shuffle setting. The source describes the selection even when a cached copy serves a library play. |

For elapsed listening, sum `listened_ms`. For completion within a play,
merge overlapping content ranges before dividing their combined length
by the known recording duration. A seek contributes no range across the
jump. Replaying the same passage adds listening time without covering more
of the recording.

## Measurement limits

The library player observes standard media playback and the rolling FLAC
scheduler, including offline copies. The scheduler counts consumed frames
up to the output lease cutoff, including a successor already playing while
the queue reply is pending. A scheduled future track alone earns no time.
The media path checks advancing content against a monotonic clock and
playback rate. It drops ambiguous jumps and samples more than three seconds
apart. Seeks, waits, pauses, local mute and remote control do not earn time.
Browser throttling, clock changes and missing events can shorten a report.
Timestamps are estimates from the device clock. The player cannot establish
hardware volume, physical audibility or whether someone was listening.

The separate portable file player, command-line playback and other devices
do not contribute. Insights reads up to 500 intervals per page and checks
consent at each boundary. JSON export keeps its 250-interval pages. Each
read can fetch one extra row to detect another page. The summary still
scans the full history, with memory proportional to distinct plays, ranked
items and calendar days.
