"""Private container lifecycle and local player transport."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager, suppress
import fcntl
import hashlib
import json
import os
from pathlib import Path
import select
import signal
import socket
import sqlite3
import stat
import sys
import threading
import time

from .catalog import connect, lookup, scan
from .service import CONTROLS, HEALTH_REQUEST, OPERATIONS, REQUEST_ERRORS, room, serve

SOCKET_ROOT = Path('/tmp')
MAX_CLIENTS = 4
CLIENT_TIMEOUT = 60
OUTPUT_TIMEOUT = 2
SUMMARY_SECONDS = 60
LOG_INTERVAL = 10

_EVENTS = ('startup', 'index_start', 'index_complete', 'ready', 'connected',
           'closed', 'control', 'error', 'summary', 'shutdown')
_COUNTERS = ('connected', 'closed', 'active', 'requests', 'reads', 'read_bytes',
             'response_bytes', 'controls', 'errors', 'rejected', 'suppressed')
_NUMBERS = _COUNTERS + ('elapsed_ms', 'catalog_count', 'indexed', 'unchanged',
                        'skipped', 'unavailable')
_LABELS = {
    'stage': ('startup', 'index', 'listener', 'session', 'request', 'summary'),
    'operation': OPERATIONS + ('unknown',),
    'action': CONTROLS + ('unknown',),
    'error': REQUEST_ERRORS + ('permission', 'timeout', 'capacity', 'database',
                               'storage', 'io', 'busy'),
    'reason': ('stopped', 'interrupted', 'failed'),
}


def _emit(event, **fields):
    """Only fixed labels and aggregate measurements can reach stderr."""
    if event not in _EVENTS:
        return
    record = {'ts_ms': time.time_ns() // 1_000_000, 'event': event}
    for key, value in fields.items():
        if key in _NUMBERS and type(value) is int and 0 <= value < 2**63:
            record[key] = value
        elif key == 'healthy' and type(value) is bool:
            record[key] = value
        elif key in _LABELS and type(value) is str and value in _LABELS[key]:
            record[key] = value
    # One short write per record. Drop diagnostics if the log sink is full
    # or closed rather than blocking the listener or breaking playback.
    with suppress(Exception):
        line = json.dumps(record, separators=(',', ':')) + '\n'
        try:
            fd = sys.stderr.fileno()
        except (AttributeError, OSError):
            sys.stderr.write(line)
            sys.stderr.flush()
        else:
            if select.select([], [fd], [], 0)[1]:
                os.write(fd, line.encode('ascii'))


def _error_class(exc):
    for kind, label in ((PermissionError, 'permission'), (TimeoutError, 'timeout'),
                        (BlockingIOError, 'busy'), (sqlite3.Error, 'database'),
                        (OSError, 'io'), (ValueError, 'invalid')):
        if isinstance(exc, kind):
            return label
    return 'internal'


def _elapsed(start):
    return int((time.monotonic() - start) * 1000)


class _Activity:
    """Process totals. Only the first non-poll response opens a counted session."""

    def __init__(self):
        self.started = time.monotonic()
        self.lock = threading.Lock()
        self.totals = dict.fromkeys(_COUNTERS, 0)
        self.next_log = {}

    def _limited(self, event, **fields):
        # Called under the lock. The keys are bounded by the fixed vocabularies.
        key = (event, fields.get('error') or fields.get('action'))
        now = time.monotonic()
        if key in self.next_log and now < self.next_log[key]:
            self.totals['suppressed'] += 1
            return
        self.next_log[key] = now + LOG_INTERVAL
        _emit(event, **fields)

    def connection(self, opened):
        with self.lock:
            if opened:
                self.totals['connected'] += 1
                self.totals['active'] += 1
                self._limited('connected', active=self.totals['active'], connected=self.totals['connected'])
            else:
                self.totals['closed'] += 1
                self.totals['active'] -= 1
                self._limited('closed', **self.totals)

    def _failure(self, stage, error, **fields):
        self.totals['errors'] += 1
        if error == 'capacity':
            self.totals['rejected'] += 1
        self._limited('error', stage=stage, error=error, errors=self.totals['errors'], **fields)

    def failure(self, stage, error):
        with self.lock:
            self._failure(stage, error)

    def request(self, operation, action, error, read_bytes, response_bytes):
        with self.lock:
            self.totals['requests'] += 1
            self.totals['response_bytes'] += response_bytes
            if error:
                fields = {'action': action} if operation == 'control' else {}
                self._failure('request', error, operation=operation, **fields)
            elif operation == 'read':
                self.totals['reads'] += 1
                self.totals['read_bytes'] += read_bytes
            elif operation == 'control':
                self.totals['controls'] += 1
                self._limited('control', action=action, controls=self.totals['controls'])

    def report(self, event, **fields):
        with self.lock:
            _emit(event, elapsed_ms=_elapsed(self.started), **self.totals, **fields)

    def summary(self, volume):
        try:
            if _storage('check', volume):
                self.failure('summary', 'storage')
            else:
                with closing(_existing(volume / 'catalog.sqlite')) as db:
                    count = _catalog_count(db)
                self.report('summary', healthy=True, catalog_count=count)
                return
        except Exception as exc:
            self.failure('summary', _error_class(exc))
        self.report('summary', healthy=False)


def _socket_path(volume):
    # Keep the name short even for long mount paths, and isolate distinct volumes.
    scope = hashlib.sha256(os.fsencode(volume.resolve())).hexdigest()[:24]
    return SOCKET_ROOT / f'mpx-{os.geteuid()}-{scope}' / 'player.sock'


def _private(path, kind, mode):
    info = path.lstat()
    # A setgid /tmp (Kubernetes fsGroup) passes that bit to new directories.
    allowed = (mode, mode | stat.S_ISGID) if kind == stat.S_IFDIR else (mode,)
    if (info.st_uid != os.geteuid() or stat.S_IFMT(info.st_mode) != kind
            or stat.S_IMODE(info.st_mode) not in allowed
            or (kind == stat.S_IFSOCK and info.st_nlink != 1)):
        raise PermissionError


@contextmanager
def _client(volume, timeout):
    path = _socket_path(volume)
    _private(path.parent, stat.S_IFDIR, 0o700)
    _private(path, stat.S_IFSOCK, 0o600)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as peer:
        peer.settimeout(timeout)
        peer.connect(str(path))
        yield peer


@contextmanager
def _listener(volume):
    # Serialize startup and stale-socket recovery, including the initial scan.
    lock = os.open(volume, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        path = _socket_path(volume)
        path.parent.mkdir(mode=0o700, exist_ok=True)
        _private(path.parent, stat.S_IFDIR, 0o700)
        try:
            with _client(volume, 1):
                raise FileExistsError
        except FileNotFoundError:
            pass
        except ConnectionRefusedError:
            path.unlink()

        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            listener.bind(str(path))
            bound = path.lstat()
            try:
                path.chmod(0o600)
                yield listener
            finally:
                with suppress(FileNotFoundError):
                    if os.path.samestat(bound, path.lstat()):
                        path.unlink()
                with suppress(OSError):
                    path.parent.rmdir()
    finally:
        os.close(lock)


def _existing(path, mode='ro', timeout=1):
    return sqlite3.connect(path.absolute().as_uri() + '?mode=' + mode, uri=True, timeout=timeout)


def _session(peer, volume, activity):
    counted = False

    def observe(*measurements):
        nonlocal counted
        if not counted:
            activity.connection(True)
            counted = True
        activity.request(*measurements)

    try:
        # Never run schema setup or take the scanner's writer lock on the read path.
        with (peer, closing(_existing(volume / 'catalog.sqlite')) as db,
              closing(_existing(volume / 'transport.sqlite', 'rw', 4)) as ctl,
              peer.makefile('rb') as source, peer.makefile('w', encoding='utf-8') as output):
            peer.settimeout(CLIENT_TIMEOUT)
            db.row_factory = sqlite3.Row
            serve(db, ctl, source, output, observer=observe)
    except Exception as exc:
        activity.failure('session', _error_class(exc))
    finally:
        if counted:
            activity.connection(False)


def _serve_clients(listener, volume, activity, catalog_count):
    stopping = False

    def stop(*_):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGTERM, stop)
    listener.listen(MAX_CLIENTS)
    listener.settimeout(0.25)
    active = {}
    with ThreadPoolExecutor(max_workers=MAX_CLIENTS) as workers:
        _emit('ready', catalog_count=catalog_count, elapsed_ms=_elapsed(activity.started))
        next_summary = time.monotonic() + SUMMARY_SECONDS
        try:
            while not stopping:
                if time.monotonic() >= next_summary:
                    activity.summary(volume)
                    next_summary = time.monotonic() + SUMMARY_SECONDS
                try:
                    peer, _ = listener.accept()
                except TimeoutError:
                    continue
                except ConnectionAbortedError:
                    activity.failure('listener', 'io')
                    continue
                # Bound admitted sockets too. The executor's work queue is unbounded.
                active = {job: sock for job, sock in active.items() if not job.done()}
                if len(active) >= MAX_CLIENTS:
                    peer.close()
                    activity.failure('listener', 'capacity')
                    continue
                try:
                    active[workers.submit(_session, peer, volume, activity)] = peer
                except Exception:
                    peer.close()
                    raise
        finally:
            # Wake blocked readers and writers before joining the workers.
            for peer in active.values():
                with suppress(OSError):
                    peer.shutdown(socket.SHUT_RDWR)


def _start(volume):
    # Interrupt the initial scan (rolling back its transaction) even as PID 1.
    # Once workers start, terminate cooperatively and join them instead.
    activity = _Activity()
    reason = 'failed'
    stage = 'startup'
    previous = signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    try:
        _emit('startup')
        with _listener(volume) as listener:
            count = _index('init', volume, activity)
            if count is None:
                return 1
            stage = 'listener'
            _serve_clients(listener, volume, activity, count)
        reason = 'stopped'
        return 0
    except (KeyboardInterrupt, SystemExit):
        reason = 'interrupted'
        raise
    except Exception as exc:
        activity.failure(stage, _error_class(exc))
        return 1
    finally:
        signal.signal(signal.SIGTERM, previous)
        activity.report('shutdown', reason=reason)


@contextmanager
def _nonblocking_output():
    fd = sys.stdout.fileno()
    blocking = os.get_blocking(fd)
    os.set_blocking(fd, False)
    try:
        yield fd
    finally:
        os.set_blocking(fd, blocking)


def _write_output(fd, block):
    deadline = time.monotonic() + OUTPUT_TIMEOUT
    data = memoryview(block)
    while data:
        left = deadline - time.monotonic()
        if left <= 0 or not select.select([], [fd], [], left)[1]:
            raise TimeoutError
        try:
            data = data[os.write(fd, data):]
        except BlockingIOError:
            continue


def _proxy(volume):
    # Stream bounded chunks in both directions. The daemon frames requests
    # (64 KiB maximum), while cover and audio responses can span many chunks.
    with _client(volume, 2) as peer, _nonblocking_output() as output:
        peer.setblocking(False)
        source = sys.stdin.fileno()
        pending = b''
        outstanding = 0
        partial = False
        while True:
            readers = [peer]
            if source is not None and not pending:
                readers.append(source)
            ready, writable, _ = select.select(readers, [peer] if pending else [], [])
            if peer in ready:
                block = peer.recv(65536)
                if not block:
                    return int(source is not None or outstanding != 0)
                outstanding -= block.count(b'\n')
                _write_output(output, block)
            if source in ready:
                pending = os.read(source, 65536)
                if pending:
                    outstanding += pending.count(b'\n')
                    partial = not pending.endswith(b'\n')
                else:
                    # serve also handles a final unterminated line at EOF.
                    outstanding += int(partial)
                    peer.shutdown(socket.SHUT_WR)
                    source = None
            if writable:
                pending = pending[peer.send(pending):]


def _health(volume):
    if _storage('check', volume):
        return 1
    # A real request with a guaranteed empty page, without touching a player lease.
    with _client(volume, 1) as peer, peer.makefile('rb') as source:
        peer.sendall(json.dumps(HEALTH_REQUEST, separators=(',', ':')).encode('ascii') + b'\n')
        reply = source.readline(256)
        expected = {'ok': True, 'result': {'items': [], 'next': None}}
        return int(not reply.endswith(b'\n') or json.loads(reply) != expected)


def _ready(dbfile, channel):
    # Both settings are committed with the first successful scan. An interrupted
    # bootstrap can leave two databases with schemas but no catalog identity.
    try:
        with closing(_existing(dbfile)) as db:
            keys = db.execute("SELECT count(*) FROM settings WHERE key IN ('root','source_identity')")
            if keys.fetchone()[0] != 2:
                return False
            db.execute('SELECT id FROM copies LIMIT 1').fetchone()
            db.execute("SELECT rowid FROM words WHERE words MATCH 'mpx' LIMIT 1").fetchone()
        with closing(_existing(channel)) as ctl:
            return ctl.execute('SELECT rev,state FROM transport WHERE slot=1').fetchone() is not None
    except sqlite3.Error:
        return False


def _catalog_count(db):
    return db.execute('SELECT count(*) FROM copies WHERE present=1').fetchone()[0]


def _index(action, volume, activity):
    started = time.monotonic()
    _emit('index_start')
    stats = {}
    try:
        if _storage(action, volume, stats):
            activity.failure('index', 'storage')
            return None
        _emit('index_complete', elapsed_ms=_elapsed(started), catalog_count=stats['catalog_count'],
              indexed=stats['indexed'], unchanged=stats['unchanged'], skipped=stats['skipped'],
              unavailable=stats['unavailable'])
        return stats['catalog_count']
    except Exception as exc:
        activity.failure('index', _error_class(exc))
        return None


def _scan(db, library, stats):
    result = scan(db, library)
    lookup(db, limit=1)
    if stats is not None:
        stats.update(result)
        stats['catalog_count'] = _catalog_count(db)


def _storage(action, volume, stats=None):
    if action not in ('scan', 'serve', 'init', 'check'):
        return 2
    library = volume / 'media'
    dbfile = volume / 'catalog.sqlite'
    channel = volume / 'transport.sqlite'
    pending = volume / '.mpx-bootstrap'
    initialized = volume / '.mpx-initialized'
    if os.path.lexists(pending):
        return 1
    # Inspect both names before opening either. Never recreate one half of a
    # retained pair, even if a previous bootstrap left only an empty file.
    present = []
    for path in (dbfile, channel):
        try:
            info = path.lstat()
        except FileNotFoundError:
            continue
        if not stat.S_ISREG(info.st_mode) or not info.st_size:
            return 1
        present.append(path)
    if not present:
        if action in ('check', 'serve') or (action == 'scan' and not library.is_dir()):
            return 1
        if os.path.lexists(initialized) or any(volume.glob('*.sqlite-*')):
            return 1
        # An interrupted first scan leaves a pending marker. Refuse even a
        # read-only SQLite open in that case, since it can create WAL sidecars.
        try:
            pending.touch(mode=0o600, exist_ok=False)
        except FileExistsError:
            return 1
        library.mkdir(mode=0o700, exist_ok=True)
        with closing(connect(dbfile)) as db, closing(room(channel)):
            _scan(db, library, stats)
        pending.rename(initialized)
        return 0
    if len(present) != 2 or not library.is_dir() or not _ready(dbfile, channel):
        return 1
    if action == 'check':
        return 0
    with closing(_existing(dbfile, 'ro' if action == 'serve' else 'rw', 8)) as db:
        db.row_factory = sqlite3.Row
        if action == 'serve':
            with closing(_existing(channel, 'rw', 4)) as ctl:
                serve(db, ctl)
            return 0
        db.execute('PRAGMA foreign_keys=ON')
        _scan(db, library, stats)
    return 0


def run(action, volume):
    if action in ('init', 'scan'):
        return int(_index(action, volume, _Activity()) is None)
    handler = {'start': _start, 'proxy': _proxy, 'health': _health}.get(action)
    if handler is None:
        return _storage(action, volume)
    try:
        return handler(volume)
    except (OSError, ValueError, RuntimeError, sqlite3.Error):
        return 1


if __name__ == '__main__':
    os.umask(0o077)
    try:
        if len(sys.argv) > 2:
            sys.exit(2)
        sys.exit(run(sys.argv[1] if len(sys.argv) > 1 else 'start', Path('/var/lib/mpx')))
    except KeyboardInterrupt:
        sys.exit(130)
    except Exception as exc:
        _emit('error', stage='startup', error=_error_class(exc), errors=1)
        sys.exit(1)
