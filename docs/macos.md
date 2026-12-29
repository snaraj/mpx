# MPX on macOS

[Diagnose a playback problem](diagnostics.md) in **Settings → Developer**. Recording starts off.

Open the signed MPX.app from Applications or Spotlight. A configured server opens by default. A standalone build opens its own folder. Select the connection status for library details, scanning and access to older local copies. Each has its own queue and editing scope. Keep a network folder mounted while listening to it. The hosted source requires its existing private connection. Previously saved copies play from **Offline** when a source is unavailable.

## Add music

For an album already in your music folder, [scan the folder](project.md#add-an-album).
To copy new files into the library on an import-enabled Mac, first check
which library is open.

1. Select **Add music** (the **+** in the top bar). Drop recordings into
   the panel or click **Choose audio files**. You can also type details
   before attaching a recording.
2. Check the title, track number, album and album artist. **Suggest missing
   fields** offers guesses from file names and tags. Applying a suggestion
   changes only the draft.
3. Choose **Review import**, check the changes and select **Confirm import**.
4. In the Mac prompt, check whether the recording will go to your local
   music folder or the server library. Choose **Add music** to save the copy
   or **Cancel** to leave this recording out.
5. Repeat the review and both confirmations for each file. After the last
   one, wait for **Import complete** and choose **Done**. Open the sleeve
   in **Collection** and check the track list.

Each window stages one private copy at a time. Closing it discards the
unconfirmed draft. Earlier confirmed files remain in the library.
If confirmation fails, check the collection before retrying.

The native importer supports files up to 1 GiB each. FLAC and supported MP3 tags can be edited on the new copy. The editor shows the first credit for each field. Additional credits are preserved. MPX refuses edits that would discard them or require rewriting an unsupported tag layout. Additional supported formats can be previewed and copied unchanged. Source files are never edited. Local publication uses **MPX Imports** in your chosen writable music folder. Identical copies at the same destination are reused.

An operator can configure a hosted build with an absolute, trusted executable in `MPX_NATIVE_IMPORT` alongside the private transport. The app passes one validated suffix and the copy on stdin. Use the [fixed transfer adapter](transfer.md#confirmed-desktop-imports) to stage and publish. Without that adapter a hosted source is read-only for new recordings. Server builds keep the fallback folder read-only for imports. Never distribute a configured build.

## Start without private configuration

The [neutral preview](release.md) has a separate application identity.
On first launch, use the Mac folder picker to select a music folder and
choose **Open collection**. **Cancel** closes the app without creating an
index. Both actions are available through the macOS Accessibility API.

The first scan creates a private index under Application Support in
**MPX Local Library**. Reopening uses that index. Reconnect the original
folder if the drive is absent. Choose **Local library** and **Scan for new
music** to refresh it. The app never substitutes another folder for a
missing source.

## Build the configured app

Use macOS 13 or newer with the Apple command line tools, Make and Rust. Set one or both of the following absolute paths before building.

```sh
make native
.local/mpx-native index "$MUSIC_FOLDER" "$PWD/.local/collection"
export MPX_NATIVE_INDEX="$PWD/.local/collection"
# Optional for a configured hosted library
# export MPX_NATIVE_TRANSPORT="$PRIVATE_TRANSPORT"
make macos
```

The last output line identifies a newly built MPX.app. The builder checks its local ad hoc signature. Quit the previous build, preserve it for rollback, then install this one in your Applications folder. This is a private development build. It embeds paths to the selected resources. Keep the bundle private and the transport under your control. Never embed secrets.

The optional build setting `MPX_NATIVE_NOTES` points to a private curated notes file. Opening the recording details shows local facts even without authored notes. MPX does not send private tags to a search engine.

## Playback and recovery

The Rust process hosts Cocoa and a system WebKit view. The UI, styles and scripts are embedded. The WebKit store for this app is separate from the earlier Chromium player profile. Keep the earlier profile if it contains playlists, downloads or personal edits. Migrating server state does not transfer browser data.

For a local tool or AI, [share live diagnostic events](diagnostics.md#share-live-with-a-local-reader-on-mac) through an anonymous pipe. Choose the reader when launching, then authorize sharing in **Settings → Developer**.

For the separate lifecycle log, launch the installed executable directly with `MPX_DESKTOP_EVENTS=1` in the environment. Look for window, library and playback events. Do not post private logs.

For a hosted problem, compare the [server log](cluster.md#server-logs) and check the existing authorized connection. To re-index an external folder, check its mount first, then repeat the original index command against its existing state directory. Never point an existing index at a replacement root.

## Choose the icon

Open **Settings → Icon** and pick one of [six](icon.md#six-icons). The Dock shows it at once and again at every start. One choice serves all windows and both libraries. While MPX is closed, the Dock and Finder show Cobalt, the icon of the app itself. Changing that one would break the app's signature.

## Browsing quickly

Prepared catalogs send 96-pixel previews for quick recognition and up to 448-pixel grid images in bounded batches. When a derivative is missing, the player makes a local preview with a long edge of up to 512 pixels. Selecting an album still requests the full image. MPX gives visible covers priority over nearby rows and uses idle time to prepare more of the current grid. A warm cache can serve the grid without a new artwork request.

Each source uses separate device storage. The display cache holds up to 2,048 previews or 96 MiB of preview data, with a 24 MiB in-memory limit for compressed images. Decoded images, the full-size artwork cache, database overhead and the web view consume additional memory. A cover change creates a new key. Old previews do not become new album artwork.

The player remembers the first 240 album labels in library order. It uses them only after the live first page confirms the same catalog generation. A preview cannot play music or change the library. Each tile becomes interactive as its current row arrives. If the display store is unavailable, the connected player can load the grid directly.

Choose **Clear display cache** in the source menu to remove cached previews and labels for that source. This does not remove offline copies or playlists. Open windows can retain currently displayed images and may repopulate the cache. Close other MPX windows before clearing if needed.
