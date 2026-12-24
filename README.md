# MPX 0.0.1

MPX is a private music player for collections you own. Pick a sleeve, compare editions, follow the credits, build a playlist or take a verified copy offline. The same Rust program indexes a local folder and serves a private hosted library.

## Start with a music folder

Build with a current stable Rust compiler on macOS or Linux. Choose a private directory outside the media tree for the index. No Cargo registry, Node, Python or database server is needed by the native program.

```sh
umask 077
make native
.local/mpx-native index "$MUSIC_FOLDER" "$PWD/.local/collection"
.local/mpx-native open "$PWD/.local/collection"  # macOS
```

Repeat the index command after changing the folder. For slow network storage, append `--defer-hash` to postpone full file verification until first use. For a headless check on either system, run

```sh
printf '%s\n' '{"op":"search","limit":1}' | .local/mpx-native serve "$PWD/.local/collection"
```

This returns real catalog data. Keep output private. See [Mac application setup](docs/macos.md) for the signed desktop bundle and [cluster installation](docs/cluster.md) for persistent hosting. A browser-only [portable player](docs/portable.md) remains available for other computers.

## Listen and organize

- Choose **Albums**, **Songs** or **Artists**. Use the information button to open the recording, artist and release notes. Credits and related records come from this collection. Curated writing appears when configured.
- Open **Organize** to narrow the library across several fields at once. Find missing tags, filter by resolution, save a live view or make a reviewed batch edit. [How organizing works](docs/organizing.md) explains which data changes.
- Press **L** for embedded, sidecar or imported lyrics. Use **+** or **Play next** to queue a track. Press **Q** to change the order and **?** for keyboard shortcuts.
- **Save offline** verifies the recording and cover before publishing a device copy. Keep that copy's title edits independent from the server.

## Project boundaries

The desktop uses system WebKit and the operating system's media stack. Format recognition, native FLAC decoding and endpoint playback are different tests. The hosted player uses an existing authorized operator channel. There is no inbound web service, public share link or mobile client in this build.

[Architecture](docs/architecture.md) · [Research](docs/listening-research.md) · [Verification](docs/verification.md) · [Local CI and Git delivery](docs/ci.md) · [Container](docs/container.md) · [Storage claims](docs/storage.md) · [File transfer](docs/transfer.md) · [Threat model](docs/threat-model.md) · [Ownership](docs/ownership.md)

The Python reference implementation and browser harness remain for migration, compatibility and regression testing. They are excluded from the native player and server image.
