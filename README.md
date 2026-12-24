# MPX 0.0.1

An early private player for music you own. Open a sleeve, choose an edition, send a song to the queue, or take a verified copy offline. The file server can run on a different machine from the player.

## Open the Mac app

Launch **MPX** in Spotlight or open **MPX.app** in Applications. The signed
local development app opens the private library without a Terminal window.
Select **Collection** to refresh after an import. Use **Offline** to play
downloaded copies. See [macOS setup and player logs](docs/macos.md) and
[server logs](docs/cluster.md#server-logs).

## Explore the desktop library

Choose **Albums**, **Songs** or **Artists**. The counter updates as pages
arrive. Select an artist for their releases, dates, genres, labels and credits.
Press **L** for the current song's lyrics or import your own timed or plain
text file. Use the playlist button next to **Save offline** to start a list.
Use **+** for the shared queue and the track menu for **Play next**. Press
**Q** to edit the running order or **?** to see keyboard shortcuts.

With a second folder index configured, the Mac source menu distinguishes the
Windows collection from the recordings already copied to the Pi. See the
[desktop guide](docs/macos.md) for what each source stores.

## Pick a setup

| Setup | Start here | What stays on disk |
| --- | --- | --- |
| Single-file player | Open **MPX Portable.html**, choose a folder or tracks and press Play. To build the HTML from source run `make portable`. | Only your original files. Choose the folder again next time. |
| Local catalog | [Open the desktop folder launcher](docs/portable.md) on a computer with the required runtimes. | A private SQLite library, queue and offline profile. |
| Hosted library | [Install MPX](docs/cluster.md) with two existing claims or [provision separate claims](docs/storage.md). | Read-only music, a persistent catalog and playback state. |

The portable HTML is built at `.local/MPX Portable.html`. Copy that one file
to another computer with a modern desktop browser. It works without Python,
Node, a cloud account, an internet connection or an MPX server at playback time.
Audio codecs depend on the browser. Search, queue and metadata stay in memory.
The desktop and server modes add persistence, device controls and offline copies.

## Connect to an installed private library

Run `tools/play-cluster` with the existing authenticated transport configured as
`MPX_TRANSPORT`. The player stays on this computer. A long-running server reads
a dedicated read-only music volume and maintains a separate persistent catalog.
See [installation and recovery](docs/cluster.md) and [signed delivery](docs/ci.md).
A network listener, cloud account and hosted runner are unnecessary.

## Listen to the demo

Use a trusted Python 3.12+ on macOS or Linux with SQLite FTS5. The desktop launcher needs Node and a locally available Playwright installation with its matching Chromium build. The generator uses local fonts, ImageMagick 7 and FFmpeg. It composes eight original recordings and six sleeves, including two distinct editions of *Soft Meridian*. It refuses to use a nonempty folder. Skip generation if the demo already exists.

```sh
umask 077
python3 tools/demo.py .local/demo
python3 -m mpx scan .local/demo
python3 -m mpx summary
tools/play
```

Use **Collection** to search titles, artists, albums, years, genres or edition labels. Try searching for “Light Between Islands”. Select either sleeve, then use the information button to compare the two copies. The first is 16-bit at 44.1 kHz and the second is 24-bit at 96 kHz.

Use **Play** to listen here. Click **+** to queue a song. Open the device icon in the bottom bar and choose **Open a second controller**. The round transport button can pause or resume the current player. While another output owns playback, Play and Pause control it. Use the device button to take over explicitly. Taking over an output restarts playback at the beginning.

Use **Save offline** on a selected track. Open **Offline** and choose **Edit copy**. In a supported FLAC with an existing Vorbis comment block, this changes the downloaded file's title. Other formats keep the title in device metadata. The source stays untouched. If that source is later replaced, **Save new version** retains the earlier device copy and its edits. Reopen the same player profile to retain saved media. Private browsing, clearing browser storage or device storage pressure can remove saved files. Keep your originals.

## Index a dedicated folder

Use a separate private database per source root. Set the optional MPX_PROFILE environment variable to a short lowercase profile name to keep offline collections separate. The default is player. Store it outside the music folder. Running the scan command again indexes changes.

```sh
python3 -m mpx --db .local/music.sqlite scan "$MUSIC_FOLDER"
python3 -m mpx --db .local/music.sqlite summary
tools/play python3 -m mpx --db .local/music.sqlite serve
```

The scanner opens regular media read-only and refuses symlinks during file access. Keep the folder private and limited to your own music. The index contains private paths, media tags, artwork, content hashes and queued selections. Keep the database, associated WAL files and the entire `.local` directory out of version control.

The built-in readers support native FLAC, common RIFF/WAVE and a limited subset of MPEG-1 Layer III. Supported additional formats depend on an installed FFprobe and the browser's playback capabilities. Missing or unsupported files are reported as skipped. MPX does not transcode or rewrite server files.

## Run a private server

`python3 -m mpx serve` exchanges newline-delimited requests and responses over standard input and output. Use an already authenticated private pipe to a trusted machine. The launcher accepts a command and arguments that start the server at the other end. It serves the UI locally and passes only data requests across the pipe. No inbound listener, new network route, remote installed service or public endpoint is needed. In standalone mode each connection starts a process and closing the last connection stops the active processes. The catalog and transport state persist in SQLite.

Use the [incremental transfer guide](docs/transfer.md) to copy stable files to private storage, preview a sample and verify repeat copies. The server never needs credentials for the original source. Keep the sample and the synthetic library in separate directories and indexes.

## Check the work

```sh
python3 -m unittest discover -v
python3 tools/bench.py 10000 100000
node tests/player.cjs
python3 tools/verify_audio.py
```

The browser and decoder tests expect the generated demo in `.local/demo` and a matching demo index. Use only a test server for browser integration because the test changes the playback queue. Both take optional private transport commands as arguments. Set `MPX_ONE_PIPE=1` to test two separate browser profiles over a single transport. The decoder comparison tool requires macOS Core Audio plus FFmpeg. Browser tests require FFmpeg and FFprobe. See [verification results and limitations](docs/verification.md).

## Design and evidence

- [Source and integration checks](docs/ci.md)
- [Offline OCI build](docs/container.md)
- [Restricted development deployment](docs/cluster.md)
- [Workload threat model](docs/threat-model.md)
- [Architecture and boundaries](docs/architecture.md)
- [Direct listener reports and product documentation](docs/listening-research.md)
- [Ownership and publication options](docs/ownership.md)

This is a development build. It has one trusted playback group, no public serving or guest access, and no physical-device certification. No license or publication decision has been made.
