# Playback options

To listen to files already on your device, start with the portable player.
For an indexed collection, use the Mac app or connect to an existing private
library. Check the [files included with your build](release.md#choose-a-download)
before installing.

| Where the music is | How to start | What to check |
| --- | --- | --- |
| Files on a phone or computer | Open [MPX Portable](portable.md) in a browser, select **Choose files**, select a track and press **Play**. | A file preview may show a static page. Open the HTML in a browser that supports local JavaScript. |
| A folder on a Mac | Open the [standalone Mac preview](macos.md#start-without-private-configuration) and select the folder. | The first scan builds an index. Reconnect the drive if the folder becomes unavailable. |
| Local files on Android | In the [Android app](android.md), tap **Choose files** and select recordings in the system picker. | This separate build plays local files. It requires Android 9 or later and a current WebView. |
| An existing private library | Open a [configured Mac app](macos.md) and check the connection status before selecting an album. | Keep the library reachable or [save music offline](offline.md) before disconnecting. |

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
