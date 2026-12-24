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

## Build from a trusted checkout

Use macOS 13 or newer, the Apple command-line developer tools, Python 3,
jq, Node and a trusted local Playwright installation with its Chromium binary.
Set `MPX_TRANSPORT` to the full path of the existing authenticated operator
tool. Set `NODE_PATH` to the directory containing the Playwright module.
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
