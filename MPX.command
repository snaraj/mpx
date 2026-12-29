#!/bin/sh
set -eu
umask 077
app=$(CDPATH='' cd -P "$(dirname "$0")" && pwd)
# Finder's PATH may not include either Homebrew prefix.
PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
export PATH
python="$app/runtime/bin/python3"
if [ ! -x "$python" ]; then
    python=$(command -v python3 || :)
fi
if [ -z "$python" ]; then
    printf '%s\n' 'The legacy player needs Python 3.12+. For a separate session, open the MPX Portable HTML file in Safari.' >&2
    exit 1
fi
exec "$python" -I -B "$app/tools/portable.py" "$@"
