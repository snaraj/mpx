#!/bin/sh
# Trusted, offline macOS build. Personal configuration is never committed.
set -eu
umask 077
cd "$(dirname "$0")/../.."
if [ -n "${MPX_NATIVE_INDEX:-}" ]; then
    case "$MPX_NATIVE_INDEX" in /*) test -f "$MPX_NATIVE_INDEX/library.mpx" ;; *) exit 2 ;; esac
fi
if [ -n "${MPX_NATIVE_TRANSPORT:-}" ]; then
    case "$MPX_NATIVE_TRANSPORT" in /*) test -x "$MPX_NATIVE_TRANSPORT" ;; *) exit 2 ;; esac
fi
if [ -n "${MPX_NATIVE_NOTES:-}" ]; then
    case "$MPX_NATIVE_NOTES" in /*) test -f "$MPX_NATIVE_NOTES" ;; *) exit 2 ;; esac
fi
if [ -n "${MPX_NATIVE_IMPORT:-}" ]; then
    test -n "${MPX_NATIVE_TRANSPORT:-}"
    case "$MPX_NATIVE_IMPORT" in /*) test -x "$MPX_NATIVE_IMPORT" && test -f "$MPX_NATIVE_IMPORT" ;; *) exit 2 ;; esac
fi
mkdir -p .local
staging=$(mktemp -d "$PWD/.local/native-build.XXXXXXXX")
app="$staging/MPX.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp packaging/macos/Info.plist "$app/Contents/"
plutil -lint "$app/Contents/Info.plist" >/dev/null
cp packaging/macos/Mark.icns packaging/macos/Assets.car packaging/macos/icon-*.webp "$app/Contents/Resources/"
rustc --edition=2021 -C opt-level=3 -C strip=symbols -C panic=abort src/main.rs -o "$app/Contents/MacOS/MPX"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict "$app"
printf '%s\n' "$app"
