"""Private container lifecycle. Playback clients start a separate stdio server."""
import os
from pathlib import Path
import signal
import sqlite3
import sys
from contextlib import closing

from .catalog import connect, lookup, scan
from .service import room, serve


def run(action, volume):
    library = volume / 'media'
    dbfile = volume / 'catalog.sqlite'
    channel = volume / 'transport.sqlite'
    if action == 'check':
        # Verify the mounted source and schema without creating missing files.
        if not library.is_dir() or not dbfile.is_file() or not channel.is_file():
            return 1
        with closing(sqlite3.connect(dbfile.as_uri()+'?mode=ro', uri=True, timeout=1)) as db:
            db.execute('SELECT id FROM copies LIMIT 1').fetchone()
            db.execute("SELECT rowid FROM words WHERE words MATCH 'mpx' LIMIT 1").fetchone()
        with closing(sqlite3.connect(channel.as_uri()+'?mode=ro', uri=True, timeout=1)) as ctl:
            if not ctl.execute('SELECT rev FROM transport WHERE slot=1').fetchone():
                return 1
        return 0
    if action not in ('start', 'scan', 'serve', 'init'):
        return 2
    if action in ('start', 'init'):
        library.mkdir(mode=0o700, exist_ok=True)
    if not library.is_dir():
        return 1
    if action == 'serve' and (not dbfile.is_file() or not channel.is_file()):
        return 1
    with closing(connect(dbfile)) as db, closing(room(channel)) as ctl:
        if action == 'serve':
            serve(db, ctl)
            return 0
        scan(db, library)
        lookup(db, limit=1)
    if action == 'start':
        signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
        while True:
            signal.pause()
    return 0


if __name__ == '__main__':
    os.umask(0o077)
    try:
        if len(sys.argv) > 2:
            sys.exit(2)
        sys.exit(run(sys.argv[1] if len(sys.argv) > 1 else 'start', Path('/var/lib/mpx')))
    except (OSError, ValueError, sqlite3.Error):
        sys.exit('Cannot open the private MPX volume or index')
