<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/icon/wizard-night.gif">
  <img src="docs/icon/wizard-day.gif" width="96" height="96" alt="The MPX wizard with musical notes drifting from his pipe.">
</picture>

# MPX 0.8.0

Music Library Management and Streaming

[![Source version 0.8.0](docs/version.svg)](src/version.rs)
[![Helm chart 0.9.0](docs/chart.svg)](deploy/mpx/Chart.yaml)

**[Portable](docs/portable.md)** · [Mac](docs/macos.md) · [Android](docs/android.md) · [Add an album](docs/project.md#add-an-album) · [Playlists](docs/project.md#make-a-playlist) · [Roadmap](#project-roadmap) · [Builds](docs/release.md#choose-a-download)

[![Illustrated track controls. Choose the three dots beside a song for Add to playlist. The plus queues it.](docs/track-options.svg)](docs/project.md#make-a-playlist)

</div>

This guide covers the development tree. [Historical downloads](https://github.com/snaraj/mpx/releases)
belong to their tags. [New previews](docs/release.md#publish-and-verify)
require an authorized private destination.

| Where is your music? | Start here |
| --- | --- |
| A folder on Mac or Windows, without an install | Open the [Portable HTML file](docs/portable.md#open-a-folder-on-mac-or-windows) in Safari on Mac or Microsoft Edge on Windows. Choose **Open folder**, select a music folder and press **Play**. |
| Tracks on this device | Open [MPX Portable](docs/portable.md) in a browser. Drop tracks onto the opening screen or use **Choose files**. Tap a track to play it. |
| An indexed folder on a Mac | Open the [standalone app](docs/macos.md#start-without-private-configuration) and select the folder. A configured app opens its existing library. |
| An indexed collection | [Build an index](#start-with-a-music-folder) or use an existing [private library](docs/project.md). |

Portable starts in **Session only**. Reloading clears the selection.
On your own device, choose **Keep offline**, then **Save on this device**.
Wait for **Saved in this browser**.

For screenshots and a silent tour, find `MPX-<TAG>-guide.zip` among
the assets for your exact build, unzip it and open
`index.html`. Some builds omit the guide. Read the
[playlist walkthrough](docs/project.md#make-a-playlist) here. Screenshots
ship in the matching ZIP. [Guide source](docs/guide.html) ·
[Refresh the guide](docs/release.md#refresh-the-illustrated-guide)

## Start with a music folder

From a trusted checkout on macOS or Linux, use Make and stable Rust.
Set `MUSIC_FOLDER` to your music directory. Keep the private index outside
the music tree.

```sh
umask 077
export MUSIC_FOLDER="$HOME/Music"
make native
.local/mpx-native index "$MUSIC_FOLDER" "$PWD/.local/collection"
```

On macOS, run `.local/mpx-native open "$PWD/.local/collection"`.
On either system, check for a result without opening a window.

```sh
printf '%s\n' '{"op":"search","limit":1}' | .local/mpx-native serve "$PWD/.local/collection"
```

`serve` reads and writes JSON lines over standard input and output.
Keep responses private. [Rescan after adding files](docs/project.md#add-an-album).
On slow storage, add `--defer-hash` to the end of the `index` command to
delay full verification until first use. If file timestamps have only
whole seconds, MPX checks those recordings [during the scan](docs/architecture.md#storage-and-search)
even with this option.

### Windows folder host

For a local folder on a fixed NTFS drive, build the command-line host from a
trusted checkout with stable 64-bit Rust and its linker. In PowerShell, set
`$music` to a dedicated folder. Let MPX create a new private index outside
that folder.

```powershell
rustc --edition=2021 -O src/main.rs -o mpx.exe
$music = Join-Path $HOME "Music"
$index = Join-Path $env:LOCALAPPDATA "MPX-library"
.\mpx.exe index $music $index
.\mpx.exe coverage $index
'{"op":"search","limit":1}' | .\mpx.exe serve $index
```

Run the same index command after adding music. Keep both folders local.
MPX refuses network shares, junctions, linked recordings and state shared
with other users. If a reader holds a file open and the rescan fails, close
that reader and repeat the scan. The host opens no player or
network service. The [native folder test](docs/ci.md#native-folder-host)
checks rescans and reads synthetic recordings over private pipes.

## First listen in the indexed player

Open the [Mac app](docs/macos.md) or a [private library](docs/project.md).

1. Choose an album and **Play**. By keyboard, press **Tab** to reveal
   **Skip to results**, then **Enter**. Tab between sleeves. Press **Enter**
   on a sleeve to focus **Play**, then **Enter** to listen.
2. Choose **+** beside a track and wait for **Added to queue**. Press
   **Q** outside text fields for **Up next**, then **Escape** to return.
3. To keep a sequence, use **… → Add to playlist → New playlist** beside
   a song. [Name, reorder and reopen the list](docs/project.md#make-a-playlist).
4. For offline playback, choose **Save offline** beside **Play**, then
   **Save selected song** or **Save album**. Wait for verification to
   finish. Disconnect the source and try the recording under **Offline**
   in the same player and profile.

[Resume a download or update a playlist](docs/offline.md). Title edits to
saved copies stay local. Clearing site data can erase those copies.
Keep the originals backed up.

## Listen and organize

- [Organize](docs/organizing.md) combines filters, saved views and reviewed
  batch edits. Open information for credits and notes. Press **L** for
  lyrics or **?** for shortcuts.
- [Listening tools](docs/listening-tools.md) let you compare profiles
  and adjust 31 bands. Processing starts off and leaves recordings intact.
- [History](docs/history.md) starts off per collection. Turning it off
  later leaves earlier records in place.

## Playback and operations

[Album transitions](docs/gapless.md) · [Continuous FLAC](docs/continuous.md) ·
[Mac output](docs/device.md) · [Headset controls](docs/media-controls.md) ·
[Cover art](docs/gallery.md) · [Session CLI](docs/continuity.md#agent-cli)

## Listening and recovery

[Playlist sync and handoff](docs/alpha.md) · [Restore an index](docs/recovery.md) ·
[Playback checks](docs/playback-validation.md) · [Library benchmarks](docs/scale.md)

<a id="project-boundaries"></a>

## Project roadmap

MPX is in alpha testing. You can [index albums and make playlists](docs/project.md)
or [play local files](docs/portable.md). No complete playback path is fully
supported yet. Recognizing a file, decoding it and measuring sound at a
[physical output](docs/playback-validation.md#physical-device-checklist) are separate tests.

| Status | What you can expect |
| --- | --- |
| Verified on emulators | [Android](docs/android.md) opened the local player on cold start and after a forced stop on four ARM64 images with [WebView 124](https://github.com/snaraj/mpx/issues/146#issuecomment-8138687643) and [149](https://github.com/snaraj/mpx/issues/146#issuecomment-8139314083) at `cee7299`. Both starts passed on all four images. |
| Tested on one phone | [MPX Client](https://github.com/snaraj/mpx-client) build 12 showed a tappable album [1.405 s after the request to reopen it on an iPhone](https://github.com/snaraj/mpx-client/issues/102#issuecomment-8147652669). The return test included automation time and used an existing pairing. It did not play audio. |
| In progress | [Phone cover previews and performer credits](https://github.com/snaraj/mpx/issues/118), [first pairing over Wi-Fi](https://github.com/snaraj/mpx/issues/148) and [keeping playback responsive during rescans](https://github.com/snaraj/mpx/issues/69). |
| Planned | [Reconnect across networks](https://github.com/snaraj/mpx/issues/149). [Independent phone streaming](https://github.com/snaraj/mpx/issues/37) remains blocked. |
| Deferred | [Recurring backup checks and restore tests](https://github.com/snaraj/mpx/issues/68) are outside this alpha. |
| Unsupported | Public sharing links. Hosted libraries require authorized access. |

See the [live roadmap](https://github.com/snaraj/mpx/issues/61) for changes since this revision.

## When Play is silent

Open **Settings → Developer → Enable diagnostics** and try the same action
again. Use [Preview report](docs/diagnostics.md) to share just that attempt
with a person or tool you choose. Mac users can also
[share new events with a local reader](docs/diagnostics.md#share-live-with-a-local-reader-on-mac)
for up to five minutes. Recording starts off. MPX uploads nothing.

## Run your own library

Start with [one library](docs/cluster.md). For declarative updates, follow
[the Flux guide](docs/flux.md). For optional server summaries and dashboard
examples, see [operator observability](docs/observability.md). Each works
independently. Listening requires no monitoring account or collector.

## Release versions

[Updates](docs/updates.md) follow the [application version](src/version.rs).
Chart and bundle numbers advance separately. Run `python3 -IB tools/version.py`
to check metadata. See [local checks and compile timing](docs/ci.md#native-build-concurrency).
On a 10-core Mac, [two paired builds at `7a1a07c`](https://github.com/snaraj/mpx/issues/94#issuecomment-8107292122)
timed three native targets. With two workers the batch took 21.8 s
versus 27.8 s serially. With three it took 17.9 s versus 28.7 s.
Load varied and the second pair reversed the order. Both excluded test execution.

For `make integration`, use the eight synthetic tracks from the
[Weft Editions demo](tools/demo.py) in `.local/demo`. Keep personal music
out of test runs.

## Technical references

[Architecture](docs/architecture.md) · [Local listener](docs/listener.md) ·
[Hosting](docs/cluster.md) · [Container](docs/container.md) · [Storage](docs/storage.md) ·
[Flux](docs/flux.md) · [Transfers](docs/transfer.md) · [Recording selection](docs/listening-research.md) ·
[Verification](docs/verification.md) · [Threat model](docs/threat-model.md) ·
[Ownership](docs/ownership.md) · [The wizard](docs/icon.md)
