"""Export the legacy identity map once. Run offline with playback stopped.

Read only the two selected legacy databases. The new player never opens SQLite.
No media, credentials, or absolute paths are stored in this transition file.
"""
from contextlib import closing, contextmanager
from pathlib import Path
import hashlib
import json
import os
import sqlite3
import stat
import sys


def existing(path):
    info = path.lstat()
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid() or
            info.st_nlink != 1 or info.st_mode & 0o022 or path.resolve() != path):
        raise ValueError
    db = sqlite3.connect(path.as_uri() + '?mode=ro', uri=True, timeout=4)
    db.execute('PRAGMA trusted_schema=OFF')
    db.execute('PRAGMA query_only=ON')
    db.execute('BEGIN')
    if db.execute('PRAGMA quick_check').fetchone() != ('ok',):
        raise ValueError
    return db


def state_mode(mode, same_group):
    return mode & 0o077 == 0 or (same_group and stat.S_IMODE(mode) == 0o2770)


@contextmanager
def destination(dest):
    if not dest.is_absolute() or dest.resolve() != dest:
        raise ValueError
    fd = os.open(dest, os.O_DIRECTORY | os.O_RDONLY | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if (info.st_uid != os.geteuid() or
                not state_mode(info.st_mode, info.st_gid == os.getegid())):
            raise ValueError
        for name in ('library.mpx', 'migration.mpx', 'room.json', '.mpx-bootstrap'):
            try:
                os.stat(name, dir_fd=fd, follow_symlinks=False)
            except FileNotFoundError:
                continue
            raise ValueError
        yield fd
    finally:
        os.close(fd)


@contextmanager
def manifest(directory):
    # Keep creation, no-replace publication and cleanup in the checked directory.
    tmp = '.mpx-export-' + os.urandom(16).hex()
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=directory)
    try:
        with os.fdopen(fd, 'w', encoding='ascii') as out:
            yield out
            out.flush()
            os.fsync(out.fileno())
        os.link(tmp, 'migration.mpx', src_dir_fd=directory, dst_dir_fd=directory,
                follow_symlinks=False)
    finally:
        os.unlink(tmp, dir_fd=directory)
    os.fsync(directory)


def export(catalog, channel, dest):
    with (destination(dest) as directory, closing(existing(catalog)) as db,
          closing(existing(channel)) as ctl):
        cfg = dict(db.execute('SELECT key,value FROM settings'))
        media = Path(cfg['root'])
        if dest.is_relative_to(media) or media.resolve() != media or not media.is_dir():
            raise ValueError
        st = media.stat()
        if [st.st_dev, st.st_ino] != json.loads(cfg['source_identity']):
            raise ValueError
        revision, raw = ctl.execute('SELECT rev,state FROM transport WHERE slot=1').fetchone()
        room = json.loads(raw)
        room['rev'] = revision
        entries, count = db.execute(
            'SELECT count(*), count(CASE WHEN present=1 THEN 1 END) FROM copies'
        ).fetchone()
        with manifest(directory) as out:
            def write(record):
                out.write(json.dumps(record, allow_nan=False, separators=(',', ':')) + '\n')
            write(dict(room=room, entries=entries, count=count, identity=f'{st.st_dev}/{st.st_ino}'))
            for path, token, sig, digest, seq, present in db.execute(
                    'SELECT path,id,sig,sha256,seq,present FROM copies ORDER BY seq'):
                # Preserve the original sparse cursor exactly, including absent
                # copies. Reject values the native reader cannot represent.
                if (type(seq) is not int or not 0 < seq < 2**53 or
                        type(present) is not int or present not in (0, 1)):
                    raise ValueError
                write(dict(path=hashlib.sha256(path.encode()).hexdigest(), id=token,
                           sig=sig, sha256=digest, seq=seq, present=bool(present)))
        print('Ready for native scan. Legacy files retained. Mapped tracks', entries)


if __name__ == '__main__':
    os.umask(0o077)
    try:
        export(*(Path(p).absolute() for p in sys.argv[1:]))
    except Exception as exc:
        print('Migration stopped safely', type(exc).__name__, file=sys.stderr)
        sys.exit(1)
