# MPX on macOS

Open the signed MPX.app from Applications or Spotlight. The first configured source opens automatically. Use the source selector to switch libraries. Each has its own queue and editing scope. Keep a network folder mounted while listening to it. The hosted source requires its existing private connection. Previously saved copies play from **Offline** when a source is unavailable.

## Build the app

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

For diagnostics launch the installed executable directly with `MPX_DESKTOP_EVENTS=1` in the environment. Look for window, library and playback events. Do not post private logs. For a hosted problem, compare the [server log](cluster.md#server-logs) and check the existing authorized connection. To re-index an external folder, check its mount first, then repeat the original index command against its existing state directory. Never point an existing index at a replacement root.
