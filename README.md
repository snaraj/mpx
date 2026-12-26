# MPX 0.4.0

[Five-minute start and illustrated guide](docs/guide.html) · [Updates](docs/updates.md) · [Session CLI](docs/continuity.md#agent-cli) · [Local listener](docs/listener.md) · [Playback options](docs/project.md)

For screenshots and the silent walkthrough, unpack the matching guide ZIP and open index.html. The source template references captures generated at release time.

MPX is a private music player for collections you own. Pick a sleeve, compare editions, follow the credits, build a playlist or take a verified copy offline. The same Rust program indexes a local folder and serves a private hosted library.

To play local files on a phone or computer, open [MPX Portable](docs/portable.md) and select **Choose files**. The [standalone Mac preview](docs/macos.md#start-without-private-configuration) asks for a music folder at first launch. A configured Mac app opens its existing library.

Open [Settings](docs/listening-tools.md) to tune this player. Try Warm, compare A and B, or adjust the 31 bands and individual filters. Processing starts off and never edits your recordings.

[Match the level of two profiles](docs/listening-tools.md#compare-the-same-passage), enable [system and headset controls](docs/media-controls.md), or [benchmark your hardware](docs/scale.md) with disposable metadata.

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

## Playback and operations

- [Automatic playback](docs/gapless.md) covers album and queue transitions. [Continuous FLAC](docs/continuous.md) describes the gapless PCM writer. [Core Audio](docs/device.md) covers the opt-in macOS commands and how to check the current output.
- [Gallery delivery](docs/gallery.md) explains optional host-generated sleeves, responsive loading and cache fallback.
- [Playback validation](docs/playback-validation.md) covers load, interruption and physical-device checks. [Flux handoff](docs/flux.md) describes the gated alternative to local reconciliation.

## Listening and recovery

Follow the [0.4.0 walkthrough](docs/alpha.md) for playlist sync, device handoff, gapless playback, portable listening, incremental imports and restore tests.

## Release versions

The canonical application version lives in `src/version.rs`. Use MAJOR.MINOR.PATCH and run `python3 -IB tools/version.py` to check the release metadata. During 0.x, increment the minor version for new features or incompatible changes and document compatibility. Increment the patch version for compatible fixes. After 1.0, incompatible public API changes require a major increment. Never reuse a published version for different release contents.

The Helm package version and bundle build number advance independently. The deployment and pod annotation `mpx.local/version` and OCI label `org.opencontainers.image.version` describe the application. Kubernetes rollout revision is a counter. The immutable image digest remains the deployment identity.

## Project boundaries

The desktop uses system WebKit and the operating system's media stack. Format recognition, native FLAC decoding and endpoint playback are different tests. The hosted player uses an existing authorized operator channel. There is no inbound web service, public share link or hosted mobile client. [Android packaging](docs/android.md) targets local files and requires a separate build and device check.

[Architecture](docs/architecture.md) · [Find the right recording](docs/listening-research.md) · [Verification](docs/verification.md) · [Local CI and Git delivery](docs/ci.md) · [Container](docs/container.md) · [Storage claims](docs/storage.md) · [File transfer](docs/transfer.md) · [Threat model](docs/threat-model.md) · [Ownership](docs/ownership.md)

The Python reference implementation and browser harness remain for migration, compatibility and regression testing. They are excluded from the native player and server image.
