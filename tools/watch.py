"""Incremental, copy-only import through the existing authenticated transfer pipe.

The caller owns source verification, receiver arguments and publication. Never
derive commands from a share. Checkpoint only after a successful publication.
"""
import fcntl
import hashlib
import os
from pathlib import Path
import sqlite3
import stat
import time

from tools import transfer as t

COVERS = {name + "." + suffix for name in ("cover", "front", "folder", "album")
          for suffix in ("jpg", "jpeg", "png")}


def key(item):
    return hashlib.sha256("/".join(item.parts).encode("utf8")).digest()


def stamp(item):
    # Network mount device numbers can change. The caller verifies mount identity.
    return hashlib.sha256(repr(tuple(item.snapshot[1:])).encode("ascii")).digest()


def discover(fd, report, cutoff, prefix=()):
    """Bound temporary storage to one directory and never follow a mount or link."""
    t.check(len(prefix) < t.MAX_DEPTH)
    device = os.fstat(fd).st_dev
    tracks, extras, subfolders = [], [], []
    pending = set()
    with os.scandir(fd) as entries:
        for entry in entries:
            name = entry.name
            if not t.safe_name(name):
                continue
            try:
                info = t.info_at(fd, name)
            except FileNotFoundError:
                report["deferred"] += 1
                continue
            if info.st_dev != device or t.reparse(info):
                continue
            if stat.S_ISDIR(info.st_mode):
                subfolders.append(name)
                continue
            if not t.regular(info):
                continue
            ext = t.extension(name)
            if ext not in t.AUDIO and ext not in {"lrc", "cue"} and name.lower() not in COVERS:
                continue
            if info.st_mtime_ns > cutoff or not 0 < info.st_size <= t.MAX_FILE:
                if ext in t.AUDIO:
                    pending.add(name.rsplit(".", 1)[0].casefold())
                report["deferred"] += 1
                continue
            item = t.Item(prefix + (name,), t.signature(info))
            (tracks if ext in t.AUDIO else extras).append(item)
    if tracks:
        yield from tracks
        stems = {item.parts[-1].rsplit(".", 1)[0].casefold() for item in tracks}
        for item in extras:
            name = item.parts[-1]
            stem = name.rsplit(".", 1)[0].casefold()
            if pending and (t.extension(name) != "lrc" or stem in pending):
                report["deferred"] += 1
                continue
            if t.extension(name) != "lrc" or stem in stems:
                yield item
    del tracks, extras
    for name in subfolders:
        with t.walk_dirs(fd, (name,)) as child:
            yield from discover(child, report, cutoff, prefix + (name,))


def eligible(fd, item):
    name = item.parts[-1]
    ext = t.extension(name)
    with t.walk_dirs(fd, item.parts[:-1]) as folder, t.reader(folder, name, item.snapshot) as f:
        header = f.read(12)
        t.verify(f, folder, name, item.snapshot)
    if header.startswith(t.EXEC_HEADERS):
        return False
    if ext == "flac":
        return header.startswith((b"fLaC", b"ID3"))
    if ext in {"jpg", "jpeg"}:
        return header.startswith(bytes.fromhex("ffd8ff"))
    if ext == "png":
        return header.startswith(bytes.fromhex("89504e47"))
    return True


def cycle(root, state, verify, receiver, publish, *, batch_size=128, now=None):
    """A failed copy or scan is safe to retry. A missing source never deletes data."""
    t.check(1 <= batch_size <= t.MAX_ENTRIES)
    root, state = Path(root), Path(state)
    t.check(state.is_absolute() and root.resolve(strict=True) == root
            and state.resolve() == state and not state.is_relative_to(root))
    verify()
    state.mkdir(mode=0o700, exist_ok=True)
    meta = state.lstat()
    t.check(stat.S_ISDIR(meta.st_mode) and meta.st_uid == os.geteuid() and not meta.st_mode & 0o077)
    report = dict(copied=0, skipped=0, conflicts=0, copied_bytes=0, unchanged=0,
                  deferred=0, rejected=0, published=0)
    cutoff = (time.time_ns() if now is None else now) - t.QUIET_SECONDS * 10**9
    with t.root_dir(str(root)) as fd, t.root_dir(str(state)) as saved:
        fcntl.flock(saved, fcntl.LOCK_EX | fcntl.LOCK_NB)
        db = state / "imports.sqlite"
        if os.path.lexists(db):
            meta = db.lstat()
            t.check(stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1 and meta.st_uid == os.geteuid())
        conn = sqlite3.connect(db)
        try:
            conn.execute("PRAGMA trusted_schema=OFF")
            conn.execute("CREATE TABLE IF NOT EXISTS seen (k BLOB PRIMARY KEY,s BLOB NOT NULL) WITHOUT ROWID")
            batch = []

            def flush():
                if not batch:
                    return
                verify()
                results = t.copy(fd, batch, receiver, report, timeout=300)
                t.check(len(results) == len(batch))
                successful = [i for i, r in zip(batch, results) if r in ("skipped", "copied")]
                if successful:
                    # An earlier run may have staged the last batch then lost its
                    # publication acknowledgment. Even a skipped item needs publish.
                    publish()
                    verify()
                    with conn:
                        conn.executemany("INSERT OR REPLACE INTO seen VALUES (?,?)",
                                         ((key(i), stamp(i)) for i in successful))
                    report["published"] += len(successful)
                batch.clear()

            def committed(item):
                row = conn.execute("SELECT s FROM seen WHERE k=?", (key(item),)).fetchone()
                return row == (stamp(item),)

            folder = None
            tracks = {}
            for item in discover(fd, report, cutoff):
                if folder != item.parts[:-1]:
                    folder, tracks = item.parts[:-1], {}
                    extras = False
                name = item.parts[-1]
                ext = t.extension(name)
                stem = name.rsplit(".", 1)[0].casefold()
                if ext in t.AUDIO:
                    tracks.setdefault(stem, []).append(item)
                if committed(item):
                    report["unchanged"] += 1
                    continue
                if not eligible(fd, item):
                    report["rejected"] += 1
                    continue
                if ext not in t.AUDIO:
                    # Discovery yields a directory's recordings before its extras.
                    # Only attach metadata to confirmed, unambiguous sources.
                    # A rejected/conflicting track has no matching checkpoint.
                    if not extras:
                        flush()
                        extras = True
                    if ext == "lrc":
                        related = tracks.get(stem, [])
                        allowed = len(related) == 1 and committed(related[0])
                    else:
                        allowed = bool(tracks) and all(committed(track)
                                                       for group in tracks.values() for track in group)
                    if not allowed:
                        report["deferred"] += 1
                        continue
                batch.append(item)
                if len(batch) == batch_size:
                    flush()
            flush()
            verify()
        finally:
            conn.close()
    return report
