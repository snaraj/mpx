#!/bin/sh
# Assemble a machine-local macOS application. No download or automatic install.
set -eu
umask 077
cd "$(dirname "$0")/../.."
folder_binding=
if [ -n "${MPX_FOLDER_INDEX:-}" ]; then
    # Reject unsafe state before building assets or creating a staging tree.
    folder_binding=$(python3 -IB -c '
import sys
sys.path[:0] = ["packaging/macos", "."]
from folder import build_binding
print(build_binding(sys.argv[1]))' "$MPX_FOLDER_INDEX")
fi
: "${MPX_TRANSPORT:?Set the existing private operator transport}"
: "${NODE_PATH:?Set an absolute path to the local Playwright modules}"
case "$MPX_TRANSPORT" in /*) test -x "$MPX_TRANSPORT" ;; *) exit 2 ;; esac
case "$NODE_PATH" in /*) test -d "$NODE_PATH" ;; *) exit 2 ;; esac
node -e 'const fs=require("node:fs"); fs.accessSync(require("playwright").chromium.executablePath(),fs.constants.X_OK)'
python3 -IB tools/bundle.py
staging=$(mktemp -d "$PWD/.local/mac-build.XXXXXXXX")
app="$staging/MPX.app"
resources="$app/Contents/Resources"
mkdir -p "$resources/web" "$resources/tools" "$app/Contents/MacOS" "$staging/Mark.iconset" "$PWD/.local/profiles"
cp packaging/macos/Info.plist "$app/Contents/"
cp packaging/macos/desktop.cjs "$resources/"
cp web/index.html web/intake.js web/intake.css web/sound.css web/history.js web/insights.js web/insights.css web/sound.js web/guide.js web/dsp.js web/profiles.js web/style.css web/app.js web/gapless.js web/local.js web/explore.js web/lists.js \
   web/explore.css web/lists.css web/sources.js web/visual.js web/organize.js web/organize.css "$resources/web/"
if [ -n "${MPX_FOLDER_INDEX:-}" ]; then
    mkdir "$resources/mpx"
    cp mpx/__init__.py mpx/catalog.py mpx/probe.py mpx/service.py mpx/sleeves.py "$resources/mpx/"
    cp packaging/macos/folder.py "$resources/"
fi
cp tools/client.cjs "$resources/tools/"
cp '.local/MPX Portable.html' "$resources/"
jq -n --arg node "$(command -v node)" --arg profile "$PWD/.local/profiles/music" \
    --arg modules "$NODE_PATH" --arg transport "$MPX_TRANSPORT" \
    --arg folderIndex "${MPX_FOLDER_INDEX:-}" --arg folderBinding "$folder_binding" --arg python "$(command -v python3)" \
    '{node:$node,transport:$transport,profile:$profile,modules:$modules,folderIndex:$folderIndex,folderBinding:$folderBinding,python:$python}' > "$resources/configuration.json"
plutil -lint "$app/Contents/Info.plist"
clang -fobjc-arc -framework Cocoa -mmacosx-version-min=13 -o "$staging/Mark" packaging/macos/Mark.m
(cd "$staging" && ./Mark && iconutil -c icns Mark.iconset -o "$resources/Mark.icns")
clang -fobjc-arc -framework Cocoa -mmacosx-version-min=13 -o "$app/Contents/MacOS/MPX" packaging/macos/MPX.m
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict "$app"
printf 'Verified local application at %s\n' "$app"
