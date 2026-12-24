"""Use only the local music index selected at build time. Never accept a path from the UI."""
from contextlib import closing
import os
from pathlib import Path
import sys

if __name__ == '__main__':
    os.umask(0o077)
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from mpx import catalog, service
    index = Path(sys.argv[1])
    if not index.is_absolute() or index.is_symlink() or not index.is_file():
        raise SystemExit(1)
    with closing(catalog.connect(index)) as db:
        if sys.argv[2:] == ['--refresh']:
            root = db.execute("SELECT value FROM settings WHERE key='root'").fetchone()[0]
            catalog.scan(db, root, defer_hash=True)
        else:
            with closing(service.room(str(index) + '.room.sqlite')) as channel:
                service.serve(db, channel)
