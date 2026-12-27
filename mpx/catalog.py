"""A private, read-only media index. Store copies independently of content identity."""
from __future__ import annotations

import hashlib
from contextlib import contextmanager, nullcontext
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import time
import unicodedata
import uuid

from . import probe as metadata, sleeves

FORMATS = {'.flac': 'audio/flac', '.wav': 'audio/wav', '.mp3': 'audio/mpeg',
           '.m4a': 'audio/mp4', '.aac': 'audio/aac', '.opus': 'audio/ogg',
           '.ogg': 'audio/ogg', '.aiff': 'audio/aiff', '.alac': 'audio/mp4',
           '.aif': 'audio/aiff', '.wv': 'audio/wavpack', '.ape': 'audio/ape',
           '.oga': 'audio/ogg', '.wma': 'audio/x-ms-wma'}
COVERS = ['cover.jpg', 'cover.png', 'folder.jpg', 'folder.png', 'front.jpg', 'front.png']
MAX_ART = 8 * 1024 * 1024
SCHEMA = """
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS art(hash TEXT PRIMARY KEY, mime TEXT NOT NULL, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS previews(hash TEXT PRIMARY KEY REFERENCES art(hash), data BLOB);
CREATE TABLE IF NOT EXISTS copies(
 seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, path TEXT NOT NULL UNIQUE,
 sig TEXT NOT NULL, folder_sig TEXT NOT NULL, present INTEGER NOT NULL,
 sha256 TEXT NOT NULL, size INTEGER NOT NULL, mime TEXT NOT NULL,
 title TEXT NOT NULL, artist TEXT NOT NULL, album TEXT NOT NULL, album_artist TEXT NOT NULL,
 year TEXT NOT NULL, edition TEXT NOT NULL, release TEXT NOT NULL,
 disc_no INTEGER NOT NULL, track_no INTEGER NOT NULL, cover TEXT REFERENCES art(hash),
 audio TEXT NOT NULL, tags TEXT NOT NULL, search TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS browse ON copies(present,seq);
CREATE INDEX IF NOT EXISTS by_release ON copies(present,release,disc_no,track_no);
CREATE INDEX IF NOT EXISTS by_content ON copies(sha256);
CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5(search, content='copies',content_rowid='seq',
 tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER IF NOT EXISTS added AFTER INSERT ON copies BEGIN
 INSERT INTO words(rowid,search) VALUES(new.seq,new.search);
END;
CREATE TRIGGER IF NOT EXISTS changed AFTER UPDATE OF search ON copies BEGIN
 INSERT INTO words(words,rowid,search) VALUES('delete',old.seq,old.search);
 INSERT INTO words(rowid,search) VALUES(new.seq,new.search);
END;
"""
PUBLIC = """seq,id,sig,sha256,size,mime,title,artist,album,album_artist,year,edition,
 release,disc_no,track_no,cover,audio"""


class _Index(sqlite3.Connection):
    """Pin the local index separately from its contents and the recordings."""
    location = None


def _location(db):
    name = db.execute('PRAGMA database_list').fetchone()[2]
    if name:
        try:
            info = Path(name).lstat()
        except OSError:
            return None
        if stat.S_ISREG(info.st_mode) and info.st_ino:
            return f'{info.st_dev}/{info.st_ino}'
    return None


def collection_label(db):
    location = getattr(db, 'location', None)
    if not location or location != _location(db):
        return None
    row = db.execute("SELECT value FROM settings WHERE key='collection'").fetchone()
    if row and isinstance(row[0], str) and re.fullmatch('[0-9a-f]{32}', row[0]) and int(row[0], 16):
        return hashlib.sha256(f'mpx-collection-sql-v1:{row[0]}:{location}'.encode()).hexdigest()
    return None


def connect(path):
    db = sqlite3.connect(path, timeout=8, factory=_Index)
    db.location = _location(db)
    db.row_factory = sqlite3.Row
    db.execute('PRAGMA foreign_keys=ON')
    db.execute('PRAGMA journal_mode=WAL')
    db.executescript(SCHEMA)
    return db


def signature(info):
    return f'{info.st_dev}/{info.st_ino}/{info.st_size}/{info.st_mtime_ns}/{info.st_ctime_ns}'


def open_source(root, rel):
    """Walk components with no-follow at open time, including media subdirectories."""
    if not rel or any(x in ('', '.', '..') for x in rel.split('/')):
        raise ValueError('invalid media path')
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    fd = os.open(root, flags | os.O_DIRECTORY)
    try:
        parts = rel.split('/')
        for part in parts[:-1]:
            nxt = os.open(part, flags | os.O_DIRECTORY, dir_fd=fd)
            os.close(fd)
            fd = nxt
        stream = os.fdopen(os.open(parts[-1], flags, dir_fd=fd), 'rb')
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            stream.close()
            raise OSError('unexpected media type')
        return stream
    finally:
        os.close(fd)


def image_type(raw):
    if not raw or len(raw) > MAX_ART:
        return None
    if raw.startswith(b'\xff\xd8\xff'):
        return 'image/jpeg'
    if raw.startswith(b'\x89PNG\r\n\x1a\n'):
        return 'image/png'
    return None


def put_art(db, raw):
    mime = image_type(raw)
    if mime:
        key = hashlib.sha256(raw).hexdigest()
        db.execute('INSERT OR IGNORE INTO art VALUES(?,?,?)', (key, mime, raw))
        return key
    return None


def text(tag_map, *keys, default=''):
    for key in keys:
        for value in tag_map.get(key, []):
            if str(value).strip():
                return str(value).strip()[:1024]
    return default


def number(v):
    m = re.match(r'\d{1,8}', v)
    return int(m.group()) if m else 0


@contextmanager
def snapshot(root, path, expected):
    """Even a failed probe must distinguish unstable input from unsupported media."""
    with open_source(root, path.relative_to(root).as_posix()) as stream:
        if signature(os.fstat(stream.fileno())) != expected:
            raise OSError('source changed before inspection')
        try:
            yield stream
        finally:
            # The descriptor can still refer to the old file after a path replacement.
            if (signature(os.fstat(stream.fileno())) != expected
                    or signature(path.lstat()) != expected):
                raise OSError('source changed during inspection')


def read_copy(db, root, path, sig, folder_sig, side_art, old, *, defer_hash=False):
    suffix = path.suffix.lower()
    rel = path.relative_to(root).as_posix()
    with snapshot(root, path, sig) as f:
        info = metadata.probe(f, suffix)
        f.seek(0)
        digest = '' if defer_hash else hashlib.file_digest(f, 'sha256').hexdigest()
        st = os.fstat(f.fileno())
    tags = info.pop('tags')
    art = put_art(db, info.pop('art', None)) or side_art
    artist = text(tags, 'artist', 'performer', 'album_artist', 'albumartist', default='Unknown artist')
    aa = text(tags, 'albumartist', 'album_artist', 'album artist', default=artist)
    album = text(tags, 'album', default=path.parent.name)
    title = text(tags, 'title', default=path.stem)
    year = text(tags, 'date', 'year', 'originaldate')[:4]
    edition = text(tags, 'edition', 'version', 'catalognumber', 'catalog_number', 'catalog number', 'media')
    # Local grouping is reversible. Never infer a recording or mastering from its title.
    group = [path.parent.relative_to(root).as_posix(), album, aa, edition,
             text(tags, 'musicbrainz_albumid', 'musicbrainz album id')]
    release = hashlib.sha256(json.dumps(group).encode()).hexdigest()[:32]
    search = unicodedata.normalize('NFC', ' '.join((title, artist, aa, album, year, edition,
                                                  text(tags,'genre'), text(tags,'composer'))))
    fields = dict(id=old['id'] if old else uuid.uuid4().hex, path=rel, sig=sig,
                  folder_sig=folder_sig, present=1, sha256=digest, size=st.st_size, mime=FORMATS[suffix],
                  title=title, artist=artist, album=album, album_artist=aa, year=year, edition=edition,
                  release=release, disc_no=number(text(tags,'discnumber','disc')),
                  track_no=number(text(tags,'tracknumber','track')),
                  cover=art, audio=json.dumps(info,allow_nan=False), tags=json.dumps(tags), search=search)
    keys = ','.join(fields)
    params = ','.join(':'+k for k in fields)
    updates = ','.join(k+'=excluded.'+k for k in fields if k not in ('id','path'))
    db.execute(f'INSERT INTO copies({keys}) VALUES({params}) ON CONFLICT(path) DO UPDATE SET {updates}', fields)


def scan(db, source, *, defer_hash=False):
    started = time.monotonic()
    root = Path(source).resolve(strict=True)
    root_id = root.stat().st_dev, root.stat().st_ino
    if not root.is_dir() or root == Path(root.anchor):
        raise ValueError('select a specific music directory')
    db_file = db.execute('PRAGMA database_list').fetchone()[2]
    if db_file and Path(db_file).resolve().is_relative_to(root):
        raise ValueError('keep the private index outside the music folder')
    stats = dict(indexed=0, unchanged=0, skipped=0, unavailable=0, formats={})
    def fail(error):
        raise error
    with db:
        db.execute("BEGIN IMMEDIATE")
        db.execute("INSERT OR IGNORE INTO settings VALUES('root',?)", (str(root),))
        if db.execute("SELECT value FROM settings WHERE key='root'").fetchone()[0] != str(root):
            raise ValueError('this index belongs to another folder')
        identity = json.dumps(root_id)
        db.execute("INSERT OR IGNORE INTO settings VALUES('source_identity',?)", (identity,))
        stored = db.execute("SELECT value FROM settings WHERE key='source_identity'").fetchone()[0]
        if identity != stored:
            raise ValueError('source volume or root changed, verify mount or build a separate index')
        db.execute("INSERT OR IGNORE INTO settings VALUES('collection',?)", (uuid.uuid4().hex,))
        db.execute('CREATE TEMP TABLE IF NOT EXISTS seen(seq INTEGER PRIMARY KEY)')
        db.execute('DELETE FROM seen')
        for folder, dirs, names in os.walk(root, onerror=fail):
            directory = Path(folder)
            dirs[:] = sorted(d for d in dirs if not d.startswith('.') and not (directory/d).is_symlink())
            files = [directory/n for n in sorted(names) if not n.startswith('.') and Path(n).suffix.lower() in FORMATS]
            if not files:
                continue
            covers = {n.lower():n for n in names if n.lower() in COVERS}
            side = None
            folder_sig = ''
            for name in COVERS:
                if name not in covers:
                    continue
                art_path = directory/covers[name]
                art_stat = art_path.lstat()
                if not stat.S_ISREG(art_stat.st_mode):
                    continue
                folder_sig = signature(art_stat)
                with snapshot(root, art_path, folder_sig) as f:
                    side = put_art(db, f.read(MAX_ART + 1))
                if side:
                    break
            for path in files:
                st = path.lstat()
                rel = path.relative_to(root).as_posix()
                old = db.execute('SELECT id,seq,sig,folder_sig,present,sha256 FROM copies WHERE path=?',(rel,)).fetchone()
                if not stat.S_ISREG(st.st_mode):
                    if old:
                        raise OSError('cataloged source is no longer a regular file')
                    continue
                sig = signature(st)
                if (old and old['sig'] == sig and old['folder_sig'] == folder_sig and old['present']
                        and (old['sha256'] or defer_hash)):
                    stats['unchanged'] += 1
                else:
                    try:
                        read_copy(db, root, path, sig, folder_sig, side, old, defer_hash=defer_hash)
                    except (ValueError, EOFError, OverflowError) as error:
                        if old:
                            raise OSError('cannot inspect cataloged source') from error
                        stats['skipped'] += 1
                        continue
                    stats['indexed'] += 1
                kind = path.suffix.lower()[1:]
                stats['formats'][kind] = stats['formats'].get(kind,0) + 1
                db.execute('INSERT INTO seen SELECT seq FROM copies WHERE path=?', (rel,))
        if root_id != (root.stat().st_dev,root.stat().st_ino):
            raise OSError('source changed during scan')
        if not db.execute('SELECT 1 FROM seen LIMIT 1').fetchone() and db.execute(
                'SELECT 1 FROM copies WHERE present=1 LIMIT 1').fetchone():
            raise ValueError('unexpected empty scan, preserving the last available catalog')
        stats['unavailable'] = db.execute(
            'UPDATE copies SET present=0 WHERE present=1 AND seq NOT IN (SELECT seq FROM seen)').rowcount
    sleeves.build(db)
    stats['elapsed_ms'] = round((time.monotonic()-started)*1000,2)
    return stats


def lookup(db, query='', after=0, limit=48, release=None):
    if not isinstance(query,str) or len(query)>256 or type(limit) is not int or not 1 <= limit <= 200:
        raise ValueError('invalid search')
    if type(after) is not int or not 0 <= after < 2**63:
        raise ValueError('invalid cursor')
    table, cursor = "copies", "seq"
    args = [after]
    terms = re.findall(r'[^\W_]+', unicodedata.normalize('NFC',query))
    if terms:
        # Let the FTS cursor stop at the page boundary. IN materializes all matching ids.
        table = 'words CROSS JOIN copies ON copies.seq=words.rowid'
        cursor = 'words.rowid'
        args.append(' AND '.join(f'"{t}"*' for t in terms))
    where = f'present=1 AND {cursor}>?'
    if terms:
        where += ' AND words MATCH ?'
    if release is not None:
        where += ' AND release=?'
        args.append(release)
    rows = db.execute(f'SELECT {PUBLIC} FROM {table} WHERE {where} ORDER BY {cursor} LIMIT ?', (*args,limit+1)).fetchall()
    items = [public(row) for row in rows[:limit]]
    return {'items':items, 'next':items[-1]['seq'] if len(rows)>limit else None}


def public(row):
    if not row:
        raise LookupError('missing copy')
    item = dict(row)
    # This opaque generation identifies an indexed file revision, never its content.
    item['version'] = hashlib.sha256((item['id'] + item.pop('sig')).encode()).hexdigest()
    item['audio'] = json.loads(item['audio'])
    if 'tags' in item:
        item['tags'] = json.loads(item['tags'])
    return item


def available(db, copy):
    """Check current catalog availability without loading tags or artwork."""
    return db.execute('SELECT 1 FROM copies WHERE id=? AND present=1', (copy,)).fetchone() is not None


def detail(db, copy, *, prepare=False):
    if prepare:
        row = db.execute("SELECT path,sig,sha256 FROM copies WHERE id=? AND present=1", (copy,)).fetchone()
        if row and not row['sha256']:
            # Folder sources can index tags immediately. Only a stable, fully hashed
            # recording may enter the range reader or offline cache.
            root = Path(db.execute("SELECT value FROM settings WHERE key='root'").fetchone()[0])
            with snapshot(root, root / row['path'], row['sig']) as stream:
                digest = hashlib.file_digest(stream, 'sha256').hexdigest()
            # A labelled request reads the row and collection together.
            # Keep an outer transaction open until its owner completes it.
            with nullcontext() if db.in_transaction else db:
                if not db.execute("UPDATE copies SET sha256=? WHERE id=? AND present=1 AND sig=?",
                                  (digest, copy, row['sig'])).rowcount:
                    raise RuntimeError('changed')
    return public(db.execute(f'SELECT {PUBLIC},tags FROM copies WHERE id=? AND present=1',(copy,)).fetchone())


def chunk(db, copy, offset, count, expected=None):
    if type(count) is not int or not 1 <= count <= 1024*1024 or type(offset) is not int or offset<0:
        raise ValueError('invalid byte range')
    row = db.execute('SELECT path,sig,size,mime,sha256 FROM copies WHERE id=? AND present=1',(copy,)).fetchone()
    if not row:
        raise LookupError
    if not row['sha256'] or (expected is not None and expected != row['sha256']):
        raise RuntimeError('changed')
    if offset >= row['size']:
        raise IndexError
    root = db.execute("SELECT value FROM settings WHERE key='root'").fetchone()[0]
    with open_source(root, row['path']) as stream:
        if signature(os.fstat(stream.fileno())) != row['sig']:
            raise RuntimeError('changed')
        stream.seek(offset)
        block = stream.read(min(count, row['size'] - offset))
        if not block or signature(os.fstat(stream.fileno())) != row['sig']:
            raise RuntimeError('changed')
    return block, row['size'], row['mime'], row['sha256']
