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

from .catalog import connect, lookup, scan
from .service import room, serve

SOCKET_ROOT = Path('/tmp')
MAX_CLIENTS = 4
CLIENT_TIMEOUT = 60


def _socket_path(volume):
    # Keep the name short even for long mount paths, and isolate distinct volumes.
    scope = hashlib.sha256(os.fsencode(volume.resolve())).hexdigest()[:24]
    return SOCKET_ROOT / f'mpx-{os.geteuid()}-{scope}' / 'player.sock'


def _private(path, kind, mode):
    info = path.lstat()
    if info.st_uid != os.geteuid() or info.st_mode != (kind | mode):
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


def _session(peer, volume):
    # Never run schema setup or take the scanner's writer lock on the read path.
    with (suppress(OSError, sqlite3.Error), peer,
          closing(_existing(volume / 'catalog.sqlite')) as db,
          closing(_existing(volume / 'transport.sqlite', 'rw', 4)) as ctl,
          peer.makefile('rb') as source, peer.makefile('w', encoding='utf-8') as output):
        peer.settimeout(CLIENT_TIMEOUT)
        db.row_factory = sqlite3.Row
        serve(db, ctl, source, output)


def _serve_clients(listener, volume):
    stopping = False

    def stop(*_):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGTERM, stop)
    listener.listen(MAX_CLIENTS)
    listener.settimeout(0.25)
    active = {}
    with ThreadPoolExecutor(max_workers=MAX_CLIENTS) as workers:
        try:
            while not stopping:
                try:
                    peer, _ = listener.accept()
                except (TimeoutError, ConnectionAbortedError):
                    continue
                # Bound admitted sockets too. The executor's work queue is unbounded.
                active = {job: sock for job, sock in active.items() if not job.done()}
                if len(active) >= MAX_CLIENTS:
                    peer.close()
                    continue
                try:
                    active[workers.submit(_session, peer, volume)] = peer
                except RuntimeError:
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
    previous = signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    try:
        with _listener(volume) as listener:
            if _storage('init', volume):
                return 1
            _serve_clients(listener, volume)
        return 0
    finally:
        signal.signal(signal.SIGTERM, previous)


def _proxy(volume):
    # Stream bounded chunks in both directions. The daemon frames requests
    # (64 KiB maximum), while cover and audio responses can span many chunks.
    with _client(volume, 2) as peer:
        peer.setblocking(False)
        source = sys.stdin.fileno()
        output = sys.stdout.fileno()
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
                data = memoryview(block)
                while data:
                    data = data[os.write(output, data):]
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
        peer.sendall(b'{"op":"search","after":9223372036854775807,"limit":1}\n')
        reply = source.readline(256)
        expected = {'ok': True, 'result': {'items': [], 'next': None}}
        return int(not reply.endswith(b'\n') or json.loads(reply) != expected)


def _storage(action, volume):
    library = volume / 'media'
    dbfile = volume / 'catalog.sqlite'
    channel = volume / 'transport.sqlite'
    if action == 'check':
        # Verify the mounted source and schema without creating missing files.
        if not library.is_dir() or not dbfile.is_file() or not channel.is_file():
            return 1
        with closing(_existing(dbfile)) as db:
            db.execute('SELECT id FROM copies LIMIT 1').fetchone()
            db.execute("SELECT rowid FROM words WHERE words MATCH 'mpx' LIMIT 1").fetchone()
        with closing(_existing(channel)) as ctl:
            if not ctl.execute('SELECT rev FROM transport WHERE slot=1').fetchone():
                return 1
        return 0
    if action not in ('scan', 'serve', 'init'):
        return 2
    if action == 'init':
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
    return 0


def run(action, volume):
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
    except (OSError, ValueError, sqlite3.Error):
        sys.exit('Cannot open the private MPX volume or index')
