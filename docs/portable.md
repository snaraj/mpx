# Portable options

[Diagnose a playback problem](diagnostics.md) in **Settings → Developer**. Recording starts off.

## Open a folder on Mac or Windows

Use the `MPX-<TAG>-portable.html` download from a [verified MPX build](release.md#choose-a-download).
Save that one file in a private local folder. Keep it separate from your music.
The player works offline and asks you to select the music yourself.

1. Choose the browser explicitly. On a Mac, Control-click the HTML file
   in Finder and choose **Open With → Safari**. On Windows, right-click
   the HTML file in File Explorer and choose **Open with → Microsoft Edge**.
   Leave the default file association alone. A mail or file preview can
   show a picture of the player without working controls. If your browser
   is unavailable or local JavaScript is blocked, keep those protections
   in place. Use another trusted browser that supports local files.
2. Choose **Open folder**. When this button has focus, press **Enter**.
   Select a dedicated music folder and check the browser's confirmation
   before granting access. A browser may call this an upload. MPX reads
   the files locally. **Choose files** works without a folder picker.
3. Check the track count. Press **Play**. Use **+** twice beside one
   track, then **Next track**. One copy should remain in **Up next**.
   Close and reopen the same HTML. Select the folder again or use
   [Keep offline](#keep-an-offline-copy) to reopen a saved copy paused.

This builds an in-memory collection, separate from the Mac app, Windows
folder host and legacy launcher. It does not import their indexes, edits
or queues. Keep an existing setup intact. A successful new selection
replaces the active collection and queue. If a track becomes unreadable
during the opening scan, MPX keeps the previous selection. Reconnect
the drive and choose the folder again, or select just the available files.
Opening checks headers, so a later read can still fail. Keep the drive
connected while listening. A saved copy can play without the source.

## One file for phones and computers

To build locally, run `make portable` or `python3 -IB tools/bundle.py`
from the project root. Transfer **only** the resulting
`.local/MPX Portable.html` to the device. Open in a browser that runs
JavaScript in local files. The HTML includes its own player, styles and
icons. It needs no server, network access or install. The
[Android build](android.md) is a separate local-file wrapper.

On a computer, drop tracks or a music folder onto the opening screen.
MPX reads nested music folders when the browser supports directory drops.
If the browser cannot open a directory, use **Open folder**. For a drive
with more than 100,000 entries, choose a smaller folder. After opening,
use the pickers to replace a collection. Dropping onto a playing collection
leaves the music and queue in place.

1. Tap **Choose files** and select audio already on the device. Include
   `cover.jpg`, `folder.png` or a matching image if desired. **Open folder**
   is available with a compatible picker. Select only the music folder.
2. Browse by sleeve or track, or search for a title, artist or format.
   Tap a sleeve to select the release. Tap a track or **Play** to listen. For a long track list, scroll to see
   more or use **Earlier tracks** and **More tracks**. Search covers the
   entire collection.
   Matching FLAC tracks [play continuously](gapless.md) when the browser supports the source rate. Other codecs depend on the browser and operating system.
3. The bottom bar has previous, play/pause, next, seek and **Up next**.
   Use **+** beside any song to queue it, including repeats. In **Up next**,
   tap the arrows to reorder, **×** to remove or a title to play it now.
   Queued songs take priority over normal track order.
4. For headset or lock-screen controls, turn on **Settings → Devices →
   System playback controls** and start playback. This is off by default.
   [Track details](media-controls.md#privacy) such as title, artist and album
   may be visible to others. MPX sends no artwork. Available controls vary
   by browser and device.

### Keep an offline copy

The default is **Session only**. Closing or reloading discards the selection
and queue. For a device you control, tap **Keep offline**, review the size
and choose **Save on this device**. Wait for **Saved in this browser**.
The browser keeps a separate copy of the audio, associated covers, names,
relative folder labels and listening state in IndexedDB. No file permissions
are retained. The original files and the HTML remain unchanged.

Reopen the same HTML at the same location in the same browser profile.
The player restores the queue and last track paused. Progress is saved
periodically and on playback changes. Until a write finishes, the tab also
keeps queue and track indices and the playback position in session storage
for immediate reload. An abrupt close can lose recent progress. Use one
active tab to avoid competing queue updates.

Opening different files starts a temporary session. Tap **Saved copy** and
**Replace saved copy** to change what reopens next time. The new selection and
its queue commit together. A failed save leaves the previous copy intact.
Some local-file browsers disable storage or cannot store large media. MPX
reads the audio and artwork before saving. Selections up to 32 MiB also work
in stores that support byte buffers but reject blobs. Try fewer tracks or stay in session mode if saving fails.

To remove the copy, tap **Manage offline** or **Saved copy**, then **Delete
offline copy** and **Delete now**. This removes saved audio, artwork and
listening state and stops playback of the saved collection in that tab.
Close any other open tabs holding copies in memory. Delete before moving or
renaming the HTML. Removing the HTML alone leaves browser storage behind.

Use a private profile and trusted local files. Browser storage has no separate
MPX password or encryption. Other users of the profile or pages sharing the
same browser origin may have access. Clearing browser data, storage pressure
and private browsing can discard a copy. Keep the originals and a backup.

### Verify offline operation

The HTML player needs the browser's local picker, File API and audio
decoder. Saving also needs browser storage. The Mac app, Windows
[command-line host](../README.md#windows-folder-host) and
[legacy launcher](#legacy-desktop-compatibility-launcher) are separate
choices. Only the legacy player needs browser automation at runtime.

From a trusted checkout, run
`python3 -B -m unittest -v tests.test_portable`. The dependency test
builds the HTML from just the bundler and web assets with Python site
packages disabled and an empty tool path. It also exercises legacy
indexing without Node. The browser tests below use automation only for
testing. They cannot establish that Finder, File Explorer, Safari, Edge,
a removable drive or an audio device works on a particular computer.

With the [local browser test prerequisites](ci.md) and the existing demo
fixtures, rebuild the HTML and run `node tests/portable.cjs`. The test runs
offline and exercises touch layouts, queue changes, reload after removing
temporary fixture copies, failed replacement and deletion. It invokes Media
Session handlers directly.

Run `node tests/portable-resume.cjs` on the same build to check native playback
in Chromium and, on macOS, WebKit. The test opens a two-track folder,
skips to a queued repeat, simulates an interrupted read, checks retry and
reopen, then alternates Pause and Play 1,000
times on a silent WAV and checks that the media clock keeps moving. Pause
takes effect immediately. During a rapid burst, MPX waits 35 ms before
resuming, so a later Pause, Stop or track change can cancel that request.
First play and ordinary resumes still start in the original gesture.

On each target phone, also test opening the HTML
in airplane mode, reloading after closing the browser, seeking and skipping
with the screen locked, and deleting the saved selection.

For a persistent Rust index and the full organizer use [native setup](../README.md).

## Legacy desktop compatibility launcher

The older launcher below still uses the reference engine, Python and a Chromium harness. It has a separate catalog and profile.

Keep MPX in one writable application folder on a trusted local drive. Your
music stays in its own folder. Double-click **MPX.command** on macOS or
**MPX.cmd** on Windows and choose that music folder. Cancel exits without a
scan. Select the same folder next time to rescan changes and reopen the same
collection, queue and offline profile. Close the player before relaunching it.

From a terminal in the MPX application folder, use an explicit path or omit
the path for the folder picker. On Windows use `python` instead of `python3`.

```sh
python3 -I -B tools/portable.py "/Volumes/Archive/Musique & Café"
python3 -I -B tools/portable.py --index-only "/Volumes/Archive/Musique & Café"
```

`--index-only` requires a path. It prints aggregate JSON counts and uses
neither Node nor a graphical interface. A nonzero exit means the operation
failed. If a drive is unavailable, reconnect it and choose the original
folder. A missing folder never triggers a fallback scan.

On macOS this launcher offers opt-in [listening history](history.md) for
verified local SQLite indexes up to 32 MiB. The scanner records a random
collection label and the exact index digest and file identities in
`catalog.history-source` beside the database. This file contains no
listening records or preferences. The reader checks the opened files and
loads the verified bytes into a private, read-only memory database. The
player and preparation worker each need memory for their own snapshot.

Close the player before rescanning. A replacement, pending database journal
or change during playback can stop recording. Export history before
restoring an index. A different index needs fresh consent. Keep the state
directory private and under your control. These checks protect against
accidental restores. Anyone who can rewrite local state can also change
the verification record.

Windows, Linux, larger indexes and installations without SQLite image
support retain playback and access to earlier history without recording
new intervals. The native player supports collection history independently.

## What to include

- Keep the existing `mpx/` Python package, `web/`, `tools/client.cjs`,
  `tools/portable.py` and both double-click launchers together. Preserve the
  executable bit on `MPX.command`.
- Use Python 3.12+ with SQLite FTS5. Windows and Linux use Tk for the picker.
  macOS uses the system AppKit panel through a fixed local script.
- Optional legacy metadata tools are FFprobe for additional formats and
  FFmpeg for embedded artwork. Preview generation can use
  `gdk-pixbuf-thumbnailer` with `prlimit`, or ImageMagick's `magick`.
  The standalone HTML calls none of these tools.
- The legacy desktop player needs Node, Playwright and the matching Chromium build
  already available locally. The launcher never installs or fetches them.
  Existing `NODE_PATH` and `PLAYWRIGHT_BROWSERS_PATH` are supported.
- A trusted, platform-specific runtime may sit alongside the application.
  Place working interpreters under `runtime/bin/` as `python3` and `node`
  (Windows `python.exe` and `node.exe`). Keep their complete runtime libraries.
  Optional `runtime/node_modules/playwright` and `runtime/browsers/` take
  precedence over the corresponding environment paths. No binaries ship
  with this prototype. Use a full Python distribution with Tk for the
  Windows picker. The terminal path form works without Tk.

## Boundaries

Select a dedicated, stable, local directory. Avoid synced folders, placeholders,
mapped drives and network mounts. The launcher rejects filesystem roots,
general home folders, application ancestors, links and nested volumes. The
initial safety walk stops after 50,000 entries. For a known large collection
use `--allow-large` with an explicit path after checking your selection.
The normal incremental catalog scan still reads new recordings to hash them.

MPX opens original recordings and artwork read-only. The Windows adapter checks
for reparse points and compares file identity before and after opening. Keep the
tree under trusted control while scanning and listening. The adapter does not
provide POSIX descriptor-relative traversal on Windows.

The player talks to a fixed local Python process over standard input and output.
The existing client intercepts the page and media requests inside Chromium.
There is no listening port, remote host, cloud account or background service.

A short identifier derived from the resolved music path selects both stores:

- `.local/portable/<profile>/` holds the catalog, artwork and queue databases.
- `.local/profiles/<profile>/` holds the persistent browser profile, including
  **Save offline** copies and edits. Clearing browser data can remove them.

Keep the entire `.local/` tree private. Never distribute a used copy of MPX.
Moving the application with its state preserves the profile when the music path
stays the same. A new music path or drive letter selects a separate profile.
Keep original files and backups. The local stores contain private library data.

Run `python3 -B -m unittest -v tests.test_portable` in an assembled tree.
The tests use disposable directories and empty WAV headers. They cover
indexing, the local pipe and profile selection. Check the actual picker,
browser persistence and playback separately on each target OS.
