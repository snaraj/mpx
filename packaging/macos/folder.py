"""Open only the desktop library selected when this application was built."""
from contextlib import closing, contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import stat
import sys

RESOURCES = Path(__file__).resolve().parent
if __name__ == '__main__':
    sys.path.insert(0, str(RESOURCES))

from mpx import catalog, service


def _require(condition):
    if not condition:
        raise ValueError('Invalid MPX folder selection')


def _identity(info):
    return info.st_dev, info.st_ino


def _directory(path):
    _require(path.is_absolute() and path != Path(path.anchor) and path.resolve(strict=True) == path)
    info = path.lstat()
    _require(stat.S_ISDIR(info.st_mode))
    return info


def _file(path):
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    _require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1
             and info.st_uid == os.geteuid() and not info.st_mode & 0o022)
    return info


def _destination(path):
    # SQLite opens companion names itself. Check both databases' destinations
    # before opening either one, including broken links and orphaned sidecars.
    main = _file(path)
    wal = _file(Path(str(path) + '-wal'))
    shm = _file(Path(str(path) + '-shm'))
    _require(_file(Path(str(path) + '-journal')) is None)
    if main is None:
        _require(wal is None and shm is None)
        return None
    _require(main.st_size >= 100)
    if wal and wal.st_size:
        with open(str(path) + '-wal', 'rb') as stream:
            _require(stream.read(4) in (b'7\x7f\x06\x82', b'7\x7f\x06\x83'))
    if shm:
        _require(shm.st_size > 0 and shm.st_size % 32768 == 0 and wal is not None)
    return (catalog.signature(main), catalog.signature(wal) if wal else None,
            _identity(shm) if shm else None)


def _schema(db):
    return db.execute('SELECT type,name,tbl_name,sql FROM sqlite_schema '
                      'ORDER BY type,name LIMIT 64').fetchall()


@contextmanager
def _inspect(path, schema):
    # Immutable reads never create WAL/SHM files, but ignore pending commits.
    # For a live WAL use SQLite's private in-memory WAL index, without locking
    # or modifying the shared one. The caller checks both generations afterward.
    wal = _file(Path(str(path) + '-wal'))
    option = 'vfs=unix-none' if wal and wal.st_size else 'immutable=1'
    with closing(sqlite3.connect(path.as_uri() + '?mode=ro&' + option, uri=True, timeout=0)) as db:
        db.execute('PRAGMA locking_mode=EXCLUSIVE')
        db.execute('PRAGMA query_only=ON')
        db.execute('PRAGMA trusted_schema=OFF')
        # Compare actual tables, columns, indexes, triggers and FTS definitions
        # with the packaged schema, instantiated only in a disposable database.
        with closing(sqlite3.connect(':memory:')) as expected:
            expected.executescript(schema)
            _require(_schema(db) == _schema(expected))
        yield db


def _media(db, parent):
    settings = dict(db.execute("SELECT key,value FROM settings WHERE key IN ('root','source_identity')"))
    root = Path(settings['root'])
    info = _directory(root)
    _require(str(root) == settings['root'] and settings['source_identity'] == json.dumps(_identity(info)))
    # A media mount can be a sibling of the index file in a private state
    # directory. Neither the databases nor their sidecars may be under media.
    _require(not parent.is_relative_to(root))
    _require(not RESOURCES.is_relative_to(root))
    return root, _identity(info)


def _queue(db):
    row = db.execute('SELECT rev,state FROM transport WHERE slot=1').fetchone()
    _require(row and type(row[0]) is int and row[0] >= 0)
    state = json.loads(row[1])
    _require(isinstance(state, dict) and type(state['playing']) is bool
             and isinstance(state['queue'], list) and len(state['queue']) <= service.MAX_QUEUE
             and all(isinstance(item, str) for item in state['queue'])
             and (state['track'] is None or isinstance(state['track'], str))
             and (state['owner'] is None or isinstance(state['owner'], str)))


def validate(index):
    parent = _directory(index.parent)
    _require(parent.st_uid == os.geteuid() and not parent.st_mode & 0o022)
    _require(not index.name.endswith(('-wal', '-shm', '-journal', '.room.sqlite')))
    queue = Path(str(index) + '.room.sqlite')
    before = _destination(index), _destination(queue)
    _require(before[0] is not None)
    identity = _identity(index.lstat())
    with _inspect(index, catalog.SCHEMA) as db:
        root, source = _media(db, index.parent)
    if before[1] is not None:
        with _inspect(queue, service.ROOM_SCHEMA) as db:
            _queue(db)
    _require(before == (_destination(index), _destination(queue)))
    _require(_identity(_directory(index.parent)) == _identity(parent))
    _require(_identity(_directory(root)) == source)
    # Bind the signed configuration to the chosen files, not just a pathname.
    # Hash preparation and refresh change the content but preserve the identity.
    binding = json.dumps([str(index), _identity(parent), identity, str(root), source])
    return root, queue, hashlib.sha256(binding.encode()).hexdigest()


def build_binding(value):
    try:
        return validate(Path(value))[2]
    except (OSError, ValueError, TypeError, KeyError, RuntimeError, sqlite3.Error):
        raise SystemExit('Invalid MPX folder index, source or queue') from None


def _open(path):
    return sqlite3.connect(path.as_uri() + '?mode=rw', uri=True, timeout=8)


def main(args):
    if len(args) != 1 and not (len(args) == 2 and args[1] == '--refresh'):
        return 2
    config = json.loads((RESOURCES / 'configuration.json').read_text(encoding='utf-8'))
    _require(args[0] == config['folderIndex'])
    index = Path(args[0])
    # The player and the preparation worker can arrive together on first use.
    # Serialize initialization only, never a playback session or scan.
    fd = os.open(index.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        root, queue, binding = validate(index)
        _require(binding == config['folderBinding'])
        if len(args) == 1 and _file(queue) is None:
            os.close(os.open(queue, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600))
            with closing(service.room(queue)):
                pass
    finally:
        os.close(fd)

    with closing(_open(index)) as db:
        db.row_factory = sqlite3.Row
        db.execute('PRAGMA foreign_keys=ON')
        if len(args) == 2:
            catalog.scan(db, root, defer_hash=True)
        else:
            with closing(_open(queue)) as channel:
                service.serve(db, channel)
    return 0


if __name__ == '__main__':
    os.umask(0o077)
    try:
        sys.exit(main(sys.argv[1:]))
    except (OSError, ValueError, TypeError, KeyError, RuntimeError, sqlite3.Error):
        sys.exit(1)
