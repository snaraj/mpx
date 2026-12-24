# Portable options

For the single-file version run `make portable` and open `.local/MPX Portable.html` in a modern browser. Select local files for the current session. No installation or internet connection is needed for playback. Browser codec support varies. For a persistent Rust index and the full organizer use [native setup](../README.md).

## Legacy desktop compatibility launcher

The older launcher below still uses the reference engine, Python and a Chromium harness. It has a separate catalog and profile.

Keep MPX in one writable application folder on a trusted local drive. Your
music stays in its own folder. Double-click **MPX.command** on macOS or
**MPX.cmd** on Windows and choose that music folder. Cancel exits without a
scan. Select the same folder next time to rescan changes and reopen the same
collection, queue and offline profile. Close the player before relaunching it.

From a terminal in the MPX application folder, use an explicit path or omit
the path for the folder picker. On Windows use `python` instead of `python3`.

```sh
python3 -I -B tools/portable.py "/Volumes/Archive/Musique & Café"
python3 -I -B tools/portable.py --index-only "/Volumes/Archive/Musique & Café"
```

`--index-only` requires a path. It prints aggregate JSON counts and uses
neither Node nor a graphical interface. A nonzero exit means the operation
failed. If a drive is unavailable, reconnect it and choose the original
folder. A missing folder never triggers a fallback scan.

## What to include

- Keep the existing `mpx/` Python package, `web/`, `tools/client.cjs`,
  `tools/portable.py` and both double-click launchers together. Preserve the
  executable bit on `MPX.command`.
- Use Python 3.12+ with SQLite FTS5. Windows and Linux use Tk for the picker.
  macOS uses the system AppKit panel through a fixed local script.
- The desktop player needs Node, Playwright and the matching Chromium build
  already available locally. The launcher never installs or fetches them.
  Existing `NODE_PATH` and `PLAYWRIGHT_BROWSERS_PATH` are supported.
- A trusted, platform-specific runtime may sit alongside the application.
  Place working interpreters under `runtime/bin/` as `python3` and `node`
  (Windows `python.exe` and `node.exe`). Keep their complete runtime libraries.
  Optional `runtime/node_modules/playwright` and `runtime/browsers/` take
  precedence over the corresponding environment paths. No binaries ship
  with this prototype. Use a full Python distribution with Tk for the
  Windows picker. The terminal path form works without Tk.

## Boundaries

Select a dedicated, stable, local directory. Avoid synced folders, placeholders,
mapped drives and network mounts. The launcher rejects filesystem roots,
general home folders, application ancestors, links and nested volumes. The
initial safety walk stops after 50,000 entries. For a known large collection
use `--allow-large` with an explicit path after checking your selection.
The normal incremental catalog scan still reads new recordings to hash them.

MPX opens original recordings and artwork read-only. The Windows adapter checks
for reparse points and compares file identity before and after opening. Keep the
tree under trusted control while scanning and listening. The adapter does not
provide POSIX descriptor-relative traversal on Windows.

The player talks to a fixed local Python process over standard input and output.
The existing client intercepts the page and media requests inside Chromium.
There is no listening port, remote host, cloud account or background service.

A short identifier derived from the resolved music path selects both stores:

- `.local/portable/<profile>/` holds the catalog, artwork and queue databases.
- `.local/profiles/<profile>/` holds the persistent browser profile, including
  **Save offline** copies and edits. Clearing browser data can remove them.

Keep the entire `.local/` tree private. Never distribute a used copy of MPX.
Moving the application with its state preserves the profile when the music path
stays the same. A new music path or drive letter selects a separate profile.
Keep original files and backups. The local stores contain private library data.

Run `python3 -B -m unittest -v tests.test_portable` in an assembled tree.
The tests use disposable directories and empty WAV headers. They cover
indexing, the local pipe and profile selection. Check the actual picker,
browser persistence and playback separately on each target OS.
