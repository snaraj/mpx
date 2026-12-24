# MPX 0.0.1 on macOS

On a configured Mac, open **MPX** in Spotlight. Opening the app again returns
to its player window. Choose **Collection** after an import to refresh your
shelf. Choose an album and press **Play**. The player uses your existing private
transport. No local web server or public endpoint is opened.

This development app combines a native macOS launcher with a sandboxed
Chromium player. It keeps its interface in the app bundle, uses the same local
profile as the desktop player and relies on the installed runtime. Close other
windows using that profile before opening MPX. If the host connection expires,
saved copies remain available. The MPX application menu can also open the
standalone portable player for files on this computer.

## Find your music

The default install shows the hosted library. A two-source install opens
**Windows**, the complete index of the shared music folder. Use the source
menu in the header to choose **Open Pi library**. Its count shows the music
already imported to the server. Choose **Collection** to refresh after a batch.
**Scan for new music** in the Windows menu re-reads tags on the connected
drive. It never transfers or modifies files. The server import is a separate
operation. The Windows computer and its shared drive must be available for
uncached playback from that source. The Pi can play its own copies independently.

**Albums** shows covers. **Songs** lists individual recordings. **Artists**
opens an index, and selecting the artist on a sleeve opens details and releases.
Use the information button for the selected recording's tags and technical
properties. MPX shows what the files contain. With no biography, you can copy
a Wikipedia or MusicBrainz search link and open it yourself. No search runs
in the background.

**L** opens the current recording's lyrics. MPX reads supported embedded text
and matching UTF-8 LRC files. Import a UTF-8 LRC or TXT file to supply or
override lyrics locally. Clearing the import restores the underlying text. Imports apply to a specific recording version. An earlier saved copy keeps its own text when the file is replaced.
Timed lines follow local playback. Ordinary text has no inferred timestamps.

Use **Add to playlist** on a recording or the track menu. In **Playlists**,
open a list to rename it, reorder or remove tracks, or play it. Playback replaces
the queue. The plus button appends a song, while **Play next** inserts it at
the front. Press **Q** to edit the queue. Reordering or clearing the queue
leaves the saved playlist intact. Each list and the queue hold up to 500 songs
in this build. The limit does not apply to the music catalog.

Each source has its own playback state. Controllers of one source share its
queue. Playlists, lyric imports and offline copies stay in the local browser
profile for that source. Switching sources stops playback in this window.
Opening the portable HTML player uses a separate, session-only collection.

## Build from a trusted checkout

Use macOS 13 or newer, the Apple command-line developer tools, Python 3,
jq, Node and a trusted local Playwright installation with its Chromium binary.
Set `MPX_TRANSPORT` to the full path of the existing authenticated operator
tool. Set `NODE_PATH` to the directory containing the Playwright module.
To enable the additional shared folder, index a dedicated read-only mount
before building. Point the build at the private database, never the media tree.

```sh
python3 -B -m mpx --db .local/folder.sqlite scan --defer-hash "$MUSIC_FOLDER"
export MPX_FOLDER_INDEX="$PWD/.local/folder.sqlite"
```

The build checks the existing database, its media root, and any existing queue
before signing the selection. Keep the database outside the music tree in
a private directory you own. If a drive remount changes its identity, confirm
the correct source and build a new index and app. Preserve the previous index
and profile until you have checked the replacement.

Run `make macos`. It creates a new private staging directory, compiles the
launcher and icon, assembles the local assets, signs the bundle ad hoc and
checks its signature. Copy the resulting MPX.app to the current user's
Applications folder. No installer package or external hosting is needed.

The resulting bundle contains local configuration paths and depends on this
Mac's runtime and profile. Never publish it or commit it. For a different
computer, build locally or use the portable HTML. Ad hoc signing verifies
local bundle integrity. Distribution and notarization have not been performed.

## Diagnose startup

Use **Show Player Log** in the MPX app menu or Finder's **Go to Folder** with
`~/Library/Logs/MPX`. The JSON lines in `player.log` report startup,
window creation, connection state, visible album count, artwork load state,
failures and closing. The previous log rolls over after 1 MiB. These records
omit track titles, artwork, media, paths, raw errors and credentials.
Compare them with the server events documented in the cluster guide.
