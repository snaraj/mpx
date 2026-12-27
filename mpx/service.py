"""One JSON line per request. The authorized process/SSH pipe is the trust boundary."""
from __future__ import annotations
from base64 import b64encode
from contextlib import nullcontext
import json
from pathlib import Path
import re
import sqlite3
import stat
import sys
import time
from urllib.parse import urlsplit
from . import catalog

ROOM_SCHEMA = """
CREATE TABLE IF NOT EXISTS transport(
 slot INTEGER PRIMARY KEY CHECK(slot=1), rev INTEGER NOT NULL, state TEXT NOT NULL
);
INSERT OR IGNORE INTO transport VALUES(1,0,'{"track":null,"playing":false,"queue":[],"owner":null,"occurrence":0}');
"""
LEASE_SECONDS = 15
HEARTBEAT_SECONDS = 3
HEALTH_REQUEST = {'op': 'search', 'after': 2**63 - 1, 'limit': 1}
OPERATIONS = ('search', 'detail', 'lyrics', 'artist', 'cover', 'read', 'state', 'control')
CONTROLS = ('select', 'enqueue', 'prepend', 'sequence', 'move', 'remove',
            'next', 'clear', 'take', 'play', 'pause')
REQUEST_ERRORS = ('invalid', 'range', 'missing', 'changed', 'unavailable', 'internal')
MAX_QUEUE = 500
MAX_LYRICS = 256 * 1024


def room(path):
    """A separate writer keeps controls responsive during a long index transaction."""
    channel = sqlite3.connect(path, timeout=4)
    channel.execute('PRAGMA journal_mode=WAL')
    channel.executescript(ROOM_SCHEMA)
    return channel


def _decode_room(data):
    payload = json.loads(data)
    payload.setdefault('occurrence', 0)  # Rooms saved before occurrence tracking.
    return payload


def state(channel, client=None, *, now=None):
    """Only the active player can refresh its lease. Expiration preserves the queue."""
    now = time.time() if now is None else now
    for _ in range(3):
        rev, data = channel.execute('SELECT rev,state FROM transport WHERE slot=1').fetchone()
        payload = _decode_room(data)
        last = payload.pop('heartbeat', 0)
        owner = payload['owner']
        stale = owner and (now < last or now - last >= LEASE_SECONDS)
        refresh = owner and owner == client and now - last >= HEARTBEAT_SECONDS
        if not (stale or refresh):
            return dict(payload, rev=rev)
        if stale:
            payload.update(owner=None, playing=False)
        updated = dict(payload, heartbeat=now)
        with channel:
            count = channel.execute(
                'UPDATE transport SET state=?,rev=? WHERE slot=1 AND rev=? AND state=?',
                (json.dumps(updated), rev + int(bool(stale)), rev, data)).rowcount
        if count:
            return dict(payload, rev=rev + int(bool(stale)))
    raise RuntimeError('Concurrent update')


def _start(current, item):
    # A new occurrence restarts even the same recording. Queue edits only change rev.
    current.update(track=item, playing=True, occurrence=current['occurrence'] + 1)


def _track_id(item):
    if not isinstance(item, str) or not re.fullmatch('[a-zA-Z0-9-]{1,64}', item):
        raise ValueError
    return item


def _sequence(db, tracks):
    if not isinstance(tracks, list) or not 1 <= len(tracks) <= MAX_QUEUE:
        raise ValueError
    # Check the whole selection against one catalog snapshot. Repeats matter
    # for playback, but only need one availability check.
    unique = {_track_id(item) for item in tracks}
    placeholders = ','.join('?' for _ in unique)
    found = db.execute(f'SELECT count(*) FROM copies WHERE present=1 AND id IN ({placeholders})',
                       tuple(unique)).fetchone()[0]
    if found != len(unique):
        raise LookupError
    return tracks


def _position(index, queue):
    if type(index) is not int or not 0 <= index < len(queue):
        raise ValueError
    return index


def control(db, channel, req, *, now=None):
    """Commands are conditional on the last state observed by this client."""
    now = time.time() if now is None else now
    client, action = req['client'], req['action']
    if not isinstance(client,str) or not re.fullmatch('[a-zA-Z0-9-]{1,64}',client):
        raise ValueError
    state(channel, now=now)
    with channel:
        channel.execute('BEGIN IMMEDIATE')
        rev, data = channel.execute('SELECT rev,state FROM transport WHERE slot=1').fetchone()
        current = _decode_room(data)
        if type(req['rev']) is not int or rev != req['rev']:
            raise RuntimeError
        queue = current['queue']
        if action in ('select', 'sequence'):
            if type(req.get('here', False)) is not bool:
                raise ValueError
            if action == 'sequence':
                tracks = _sequence(db, req.get('tracks'))
                item = tracks[0]
                current['queue'] = tracks[1:]
                current['playlist'] = True
            else:
                current.pop('playlist', None)
                item = _track_id(req.get('track'))
                if not catalog.available(db, item):
                    raise LookupError
            _start(current, item)
            if req.get('here'):
                current['owner'] = client
        elif action in ('enqueue', 'prepend'):
            item = _track_id(req.get('track'))
            if len(queue) >= MAX_QUEUE:
                raise ValueError
            if not catalog.available(db, item):
                raise LookupError
            queue.insert(0 if action == 'prepend' else len(queue), item)
        elif action in ('move', 'remove'):
            index = _position(req.get('index'), queue)
            if action == 'move':
                to = _position(req.get('to'), queue)
                queue.insert(to, queue.pop(index))
            else:
                queue.pop(index)
        elif action == 'next':
            for index, item in enumerate(queue):
                if catalog.available(db, item):
                    _start(current, item)
                    del queue[:index + 1]
                    break
            else:
                queue.clear()
                current['playing'] = False
        elif action == 'clear':
            current['queue'] = []
        elif action == 'take' and current['track']:
            current['owner'] = client
        elif action in ('play','pause') and current['track']:
            current['playing'] = action == 'play'
        else:
            raise ValueError
        if current['playing'] and not current['owner']:
            current['owner'] = client
        if current['owner'] == client:
            current['heartbeat'] = now
        channel.execute('UPDATE transport SET rev=rev+1,state=? WHERE slot=1',(json.dumps(current),))
        current.pop('heartbeat',None)
        return dict(current,rev=rev+1)


def _tags(raw):
    for key, values in json.loads(raw).items():
        key = key.casefold()
        # FFprobe can suffix lyrics with an ID3 language. Do not mistake a
        # separate lyrics URL field for the text itself.
        if re.fullmatch(r'lyrics[-_](?!url)[a-z]{3}', key):
            key = 'lyrics'
        key = re.sub(r'[-_ ]', '', key)
        for value in values:
            if isinstance(value, str) and value.strip():
                yield key, value


def _lyrics(db, track):
    row = db.execute('SELECT path,sig,tags FROM copies WHERE id=? AND present=1',
                     (_track_id(track),)).fetchone()
    if not row:
        raise LookupError
    for key, value in _tags(row['tags']):
        if key in ('lyrics', 'uslt', 'unsyncedlyrics', 'unsynchronizedlyrics',
                   'syncedlyrics', 'synchronizedlyrics', 'lrc', '©lyr'):
            if '\0' not in value and len(value.encode('utf-8')) <= MAX_LYRICS:
                return dict(text=value, source='embedded')

    root = Path(db.execute("SELECT value FROM settings WHERE key='root'").fetchone()[0])
    path = root / row['path']
    # Keep the indexed copy pinned throughout the sidecar read. Neither the
    # caller nor the tags can supply a filename, directory or URL.
    with catalog.snapshot(root, path, row['sig']):
        for suffix in ('.lrc', '.LRC'):
            sidecar = path.with_suffix(suffix)
            try:
                info = sidecar.lstat()
            except FileNotFoundError:
                continue
            if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                    or not 0 < info.st_size <= MAX_LYRICS):
                continue
            with catalog.snapshot(root, sidecar, catalog.signature(info)) as stream:
                data = stream.read(MAX_LYRICS + 1)
            if len(data) != info.st_size:
                raise OSError
            try:
                text = data.decode('utf-16' if data.startswith((b'\xff\xfe', b'\xfe\xff')) else 'utf-8-sig')
            except UnicodeDecodeError:
                continue
            if text.strip() and '\0' not in text:
                return dict(text=text, source='sidecar')
    return dict(text='', source='none')


_CREDITS = {
    spelling: role
    for role in ('Songwriter', 'Producer', 'Vocalist', 'Composer', 'Lyricist', 'Writer',
                 'Performer', 'Conductor', 'Engineer', 'Arranger', 'Remixer')
    for spelling in (role.lower(), role.lower() + 's')
}
_CREDITS['vocals'] = 'Vocalist'


def _web_link(value):
    # Return explicit web references as data only. Never follow a link.
    if len(value) > 2048 or re.search(r'[\s\x00-\x1f\x7f\\]', value):
        return False
    try:
        url = urlsplit(value)
        return (url.scheme in ('http', 'https') and url.hostname and url.username is None
                and url.port != 0)
    except ValueError:
        return False


def _artist(db, name):
    if not isinstance(name, str) or not 1 <= len(name) <= 1024 or '\0' in name or not name.strip():
        raise ValueError
    name = name.strip()
    # Stream in release order to count distinct releases without retaining
    # every track, tag map or identifier. Match whole artist credits only.
    rows = db.execute('''SELECT release,year,tags FROM copies WHERE present=1
                         AND (artist=? COLLATE NOCASE OR album_artist=? COLLATE NOCASE)
                         ORDER BY release,disc_no,track_no''', (name, name))
    tracks = releases = 0
    previous = None
    years, genres, labels, credits, links = set(), set(), set(), set(), set()
    bio = ''
    for row in rows:
        tracks += 1
        if row['release'] != previous:
            previous = row['release']
            releases += 1
        if re.fullmatch('[0-9]{4}', row['year']):
            years.add(row['year'])
        for key, raw in _tags(row['tags']):
            value = raw.strip()
            if key in ('artistbio', 'artistbiography', 'biography', 'bio') and not bio:
                bio = value[:8192]
            elif key in ('artisturl', 'artistwebsite', 'website', 'url', 'woar', 'www'):
                if len(links) < 16 and _web_link(value):
                    links.add(value)
            elif len(value) <= 256:
                if key == 'genre' and len(genres) < 64:
                    genres.add(value)
                elif key in ('label', 'recordlabel', 'organization', 'publisher') and len(labels) < 64:
                    labels.add(value)
                elif key in _CREDITS and len(credits) < 64:
                    credits.add(f'{_CREDITS[key]} — {value}')
                elif key == 'credits' and len(credits) < 64:
                    credits.add(value)
    return dict(name=name, tracks=tracks, releases=releases, years=sorted(years),
                genres=sorted(genres), labels=sorted(labels), credits=sorted(credits),
                bio=bio, links=sorted(links))


def handle(db, channel, req):
    if req.get('collection') is not True or req['op'] not in ('search', 'detail', 'state'):
        return _handle(db, channel, req)
    # Read the label in the same SQLite snapshot as the page. A restored
    # database can have the same file identity and an entirely new catalog.
    # Leave existing caller-owned transactions intact.
    opened = not db.in_transaction
    with db if opened else nullcontext():
        if opened:
            db.execute('BEGIN')
        answer = _handle(db, channel, req)
        label = catalog.collection_label(db)
        if label:
            answer['collection'] = label
        return answer


def _handle(db, channel, req):
    op = req['op']
    if op == 'search':
        return catalog.lookup(db, req.get('query',''), req.get('after',0), req.get('limit',48),req.get('release'))
    if op == 'detail':
        return catalog.detail(db, req['track'], prepare=req.get('prepare') is True)
    if op == 'lyrics':
        return _lyrics(db, req.get('track'))
    if op == 'artist':
        return _artist(db, req.get('name'))
    if op == 'cover':
        if req.get('preview') is True:
            preview = db.execute('SELECT data FROM previews WHERE hash=?',(req['hash'],)).fetchone()
            if preview and preview[0]:
                return dict(data=b64encode(preview[0]).decode(),mime='image/png')
        row = db.execute('SELECT data,mime FROM art WHERE hash=?',(req['hash'],)).fetchone()
        if not row:
            raise LookupError
        return dict(data=b64encode(row[0]).decode(),mime=row[1])
    if op == 'read':
        data, size, mime, digest = catalog.chunk(db,req['track'],req['offset'],req['count'],req['sha256'])
        return dict(data=b64encode(data).decode(),size=size,mime=mime,sha256=digest)
    # Seeking is a backend capability, never part of the stored room.
    if op == 'state':
        return dict(state(channel, req.get('client')), local_seek_only=True)
    if op == 'control':
        return dict(control(db, channel, req), local_seek_only=True)
    raise ValueError


def _observe(observer, request, error, result, response_bytes):
    # Never hand a logger the request, response, client, or exception.
    if not error and request == HEALTH_REQUEST:
        return
    op = request.get('op') if isinstance(request, dict) else None
    if op not in OPERATIONS:
        op = 'unknown'
    if not error and op == 'state':
        return
    action = request.get('action') if op == 'control' else None
    if action not in CONTROLS:
        action = 'unknown'
    read_bytes = 0
    if op == 'read' and not error:
        # Count actual bytes (including short EOF reads) without decoding audio.
        data = result['data']
        read_bytes = len(data) // 4 * 3 - data.endswith('=') - data.endswith('==')
    observer(op, action, error, read_bytes, response_bytes)


def serve(db, channel, source=sys.stdin.buffer, output=sys.stdout, *, observer=None):
    while True:
        line = source.readline(65537)
        if not line:
            return
        request = result = error = None
        try:
            if len(line)>65536:
                raise ValueError
            request = json.loads(line)
            result = handle(db, channel, request)
            encoded = json.dumps({'ok':True,'result':result},allow_nan=False,separators=(',',':'))
        except (TypeError,ValueError,KeyError,OverflowError,RecursionError,sqlite3.ProgrammingError):
            error = 'invalid'
        except IndexError:
            error = 'range'
        except (LookupError,FileNotFoundError):
            error = 'missing'
        except RuntimeError:
            error = 'changed'
        except (OSError,sqlite3.Error):
            error = 'unavailable'
        except Exception:
            error = 'internal'
        if error:
            public = 'unavailable' if error == 'internal' else error
            encoded = '{"ok":false,"error":"' + public + '"}'
        print(encoded,file=output,flush=True)
        if observer is not None:
            try:
                # JSON is ASCII-escaped. Include the framing newline.
                _observe(observer, request, error, result, len(encoded) + 1)
            except Exception:
                # A failed observer must never change the player protocol.
                pass
        if len(line)>65536:
            return
