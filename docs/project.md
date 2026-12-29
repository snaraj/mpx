# Playback options

[Diagnose a playback problem](diagnostics.md) in **Settings → Developer**. Recording starts off.

To listen to files already on your device, start with the portable player.
For an indexed collection, use the Mac app or connect to an existing private
library. Check the [files included with your build](release.md#choose-a-download)
before installing.

| Where the music is | How to start | What to check |
| --- | --- | --- |
| Files on a phone or computer | Open [MPX Portable](portable.md#open-a-folder-on-mac-or-windows) in a browser. On a computer, choose **Open folder** or drop a folder onto the opening screen. For individual tracks, use **Choose files**. Tap a track to play it, or select an album cover and press **Play**. | A file preview may show a static page. Open the HTML in a browser that supports local JavaScript. |
| An indexed folder on a Mac | Open the [standalone Mac preview](macos.md#start-without-private-configuration) and select the folder. | The first scan builds an index. Reconnect the drive if the folder becomes unavailable. |
| Local files on Android | In the [Android app](android.md), tap **Choose files** and select recordings in the system picker. | This separate build plays local files. It requires Android 9 or later and a current WebView. |
| An existing private library | Open a [configured Mac app](macos.md) and check the connection status before selecting an album. | Keep the library reachable or [save music offline](offline.md) before disconnecting. |

## Add an album

Start with recordings you own. In the examples, *Soft Meridian* already
has a Night Edition. We’ll add the Day Edition with two songs.

**Adding a folder.** Copy the whole release into the music folder MPX
already scans. Keep the originals backed up. Give each edition its own
folder. Here’s one way to arrange the files.

```text
Music/
  Iona Lume/
    Soft Meridian (Day Edition)/
      01 - Light Between Islands.flac
      02 - Low Sun Choir.flac
      cover.jpg
```

The names are examples. The cover is optional. Check that the drive is
mounted and the files are visible before scanning.

- **Standalone Mac.** Select **Local library → Scan for new music**.
  Wait for **Scan complete**. To bring in files from elsewhere instead,
  use the [Mac importer](macos.md#add-music). Use one method per album
  to avoid indexing two copies.
- **Command line.** From the [original checkout](../README.md#start-with-a-music-folder),
  repeat `.local/mpx-native index "$MUSIC_FOLDER" "$PWD/.local/collection"`
  with the **same** music folder and index as before. Reopen the player
  on that index.
- **Connected library.** The browser cannot upload music. Use a Mac
  configured for imports, or have the library manager
  [copy the files](transfer.md#preview-sample-repeat) and
  [rescan the server](cluster.md#rescan-and-playback). Choosing files
  in Portable keeps them on that device.

**Check the result.** Return to **Collection → Albums**. Clear search
and filters, find *Soft Meridian* and open the **Day Edition** sleeve.
Both songs should appear together, in order. The Night Edition still has
its own sleeve. **Save album** downloads an existing release for offline use.

If songs split across sleeves, check their folder, album, album artist,
edition and MusicBrainz release ID. A compilation can have different track
artists but needs a consistent album artist. After correcting the source,
scan again. If a track is missing, check the drive, source and edition
before importing another copy.

## Make a playlist

In **Collection**, open an album. To try this with any two songs, add
the first twice and the second once.

1. Beside *Light Between Islands*, choose **… → Add to playlist**.
   Check the title and edition. The song title starts playback and the
   adjacent **+** adds to **Up next**.
2. Choose **New playlist** and enter **Sunday set**. When available,
   **Sync with this library and its connected players** starts checked.
   Everyone controlling that library can see and edit the list. Clear
   the box to keep it on this device. Choose **Create and add**.
3. Repeat **… → Add to playlist** for the same song. Choose **Sunday set**
   with the **+** beside its name. Do the same for *Low Sun Choir*.
   Each selection adds one entry. A list holds up to 500.
4. Open **Playlists → Sunday set**. Use **↑** on row 3 to move
   *Low Sun Choir* between the two copies of *Light Between Islands*.
   **↓** moves one entry down. **×** removes just that entry. Each edit
   saves immediately.
5. Close the list and return to **Collection → Playlists**. Check the
   **Library** or **Device** label beside **Sunday set**, then open it
   to verify the order. **Play playlist** replaces the current queue,
   including on a connected output.

To start empty, choose **Playlists → New playlist**, name it and select
**Create playlist**. Close it to add songs from the collection. If another
player edits a shared list, reopen it and check the order before retrying.
**Copy to library** makes a separate shared copy of a device list.

Saving a list alone leaves the audio at its source. For a trip, choose
**Save playlist offline**. Play the snapshot from **Offline → Playlists**.
After later edits, open the original under **Collection** and choose
[Update offline playlist](offline.md#listen-to-an-offline-playlist).

## One app, four independent roles

The **server** indexes the library and supplies recordings. The **client**
plays the audio. A **session** holds the queue, position and current output.
A **controller** lets you browse and change that session.

Opening a second controller leaves the current output in place. To move
playback, open **Playback** on the second controller and choose **Take over here**. A paused track stays paused. If you select the track again instead,
it starts at the beginning. See [device handoff](continuity.md) for recovery
after a lost connection.

Portable and offline playback use local files. They do not take over a
connected session. For a trip, open **Offline** and try playing a saved track
with the library disconnected. Keep a separate backup of the original files.
