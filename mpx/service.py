"""One JSON line per request. The authorized process/SSH pipe is the trust boundary."""
from __future__ import annotations
from base64 import b64encode
import json
import re
import sqlite3
import sys
import time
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
OPERATIONS = ('search', 'detail', 'cover', 'read', 'state', 'control')
CONTROLS = ('select', 'enqueue', 'next', 'clear', 'take', 'play', 'pause')
REQUEST_ERRORS = ('invalid', 'range', 'missing', 'changed', 'unavailable', 'internal')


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
        if action in ('select','enqueue'):
            item = req['track']
            if not isinstance(item, str) or not catalog.available(db, item):
                raise LookupError
            if action == 'select':
                _start(current, item)
                if req.get('here'):
                    current['owner'] = client
            elif len(current['queue']) < 500:
                current['queue'].append(item)
            else:
                raise ValueError
        elif action == 'next':
            queue = current['queue']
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


def handle(db, channel, req):
    op = req['op']
    if op == 'search':
        return catalog.lookup(db, req.get('query',''), req.get('after',0), req.get('limit',48),req.get('release'))
    if op == 'detail':
        return catalog.detail(db,req['track'])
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
    if op == 'state':
        return state(channel,req.get('client'))
    if op == 'control':
        return control(db,channel,req)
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
