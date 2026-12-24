from base64 import b64decode
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
import os
from pathlib import Path
import select
import signal
import socket
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch
import wave

from mpx import runtime, sleeves
from mpx.runtime import run


def fixture(path):
    with wave.open(str(path), 'wb') as audio:
        audio.setparams((1, 2, 44100, 0, 'NONE', 'NONE'))
        audio.writeframes(bytes(4096))


class ContainerLifecycle(unittest.TestCase):
    def test_artwork_workers_have_private_environments(self):
        for tool in ('gdk', 'magick'):
            with patch.dict(os.environ, MPX_ISOLATION_SENTINEL='synthetic'), patch(
                    'mpx.sleeves.subprocess.run') as runner:
                sleeves.render(tool, b'fixture', 'image/png')
                env = runner.call_args.kwargs['env']
                self.assertEqual(set(env), {'PATH', 'HOME', 'TMPDIR', 'LC_ALL'})
                self.assertEqual(env['HOME'], env['TMPDIR'])
                self.assertFalse(Path(env['TMPDIR']).exists())

    def test_check_never_initializes_missing_storage(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            self.assertEqual(run('check', root), 1)
            self.assertEqual(run('serve', root), 1)
            self.assertEqual(run('other', root), 2)
            self.assertEqual(list(root.iterdir()), [])

    def test_mount_initialization_and_stdio(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            self.assertEqual(run('init', root), 0)
            self.assertEqual(run('check', root), 0)
            fixture(root / 'media' / 'fixture.wav')
            self.assertEqual(run('scan', root), 0)
            with patch('mpx.runtime.serve') as start:
                self.assertEqual(run('serve', root), 0)
                start.assert_called_once()
            self.assertEqual(run('check', root), 0)
            (root / 'transport.sqlite').rename(root / 'missing')
            self.assertEqual(run('serve', root), 1)
            self.assertFalse((root / 'transport.sqlite').exists())
            self.assertEqual(run('check', root), 1)


# Exercise real signals and pipes without using the container's mount or socket.
CHILD = """
import os, sys
from pathlib import Path
sys.path.insert(0, os.getcwd())
from mpx import runtime
os.umask(0o077)
root = Path(sys.argv[1])
runtime.SOCKET_ROOT = root.parent
sys.exit(runtime.run(sys.argv[2], root))
"""


class PrivateDaemon(unittest.TestCase):
    def setUp(self):
        tmp = self.enterContext(tempfile.TemporaryDirectory(dir='/tmp'))
        self.root = Path(tmp) / 'volume'
        self.root.mkdir()
        self.enterContext(patch.object(runtime, 'SOCKET_ROOT', Path(tmp)))
        self.path = runtime._socket_path(self.root)
        self.command = [sys.executable, '-I', '-B', '-u', '-c', CHILD, str(self.root)]
        self.options = dict(cwd=Path(__file__).resolve().parents[1],
                            env={'HOME': tmp, 'TMPDIR': tmp, 'PATH': ''},
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def action(self, name, data=b'', code=0):
        result = subprocess.run([*self.command, name], input=data, timeout=5, **self.options)
        self.assertEqual((result.returncode, result.stderr), (code, b''))
        return result.stdout

    def stop(self, process):
        if process.poll() is None:
            process.terminate()
        try:
            streams = process.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.communicate()
            self.fail('Daemon did not shut down')
        self.assertEqual((process.returncode, streams), (0, (b'', b'')))

    def ready(self):
        deadline = time.monotonic() + 5
        while run('health', self.root):
            if self.process.poll() is not None or time.monotonic() >= deadline:
                self.fail('Daemon did not become ready')
            time.sleep(0.02)

    def start(self):
        self.process = subprocess.Popen([*self.command, 'start'], stdin=subprocess.DEVNULL,
                                        **self.options)
        self.addCleanup(self.stop, self.process)
        self.ready()

    def client(self):
        peer = self.enterContext(socket.socket(socket.AF_UNIX, socket.SOCK_STREAM))
        peer.settimeout(2)
        peer.connect(str(self.path))
        return peer, self.enterContext(peer.makefile('rb'))

    def test_health_requires_both_databases_and_a_responsive_daemon(self):
        self.assertEqual(run('health', self.root), 1)
        self.assertEqual(self.action('proxy', code=1), b'')
        self.assertEqual(list(self.root.iterdir()), [])
        self.assertFalse(self.path.parent.exists())
        self.assertEqual(run('init', self.root), 0)
        self.assertEqual(run('health', self.root), 1)
        self.start()
        self.assertEqual(self.action('health'), b'')
        for name in ('transport.sqlite', 'catalog.sqlite'):
            db = self.root / name
            saved = db.rename(self.root / 'missing')
            self.assertEqual(run('health', self.root), 1)
            self.assertFalse(db.exists())
            saved.rename(db)
        self.ready()

    def test_start_recovers_stale_socket_and_terminates_with_idle_clients(self):
        self.path.parent.mkdir(mode=0o700)
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stale:
            stale.bind(str(self.path))
            self.path.chmod(0o600)
        self.start()
        self.assertIn(stat.S_IMODE(self.path.parent.stat().st_mode), (0o700, 0o2700))
        self.assertEqual(self.path.lstat().st_mode, stat.S_IFSOCK | 0o600)
        self.assertEqual(self.action('start', code=1), b'')
        self.ready()
        peer, source = self.client()
        peer.sendall(b'{"op":"state"}\n{"op":')
        self.assertTrue(json.loads(source.readline())['ok'])
        self.stop(self.process)
        self.assertEqual(source.read(), b'')
        self.assertFalse(self.path.parent.exists())
        self.assertEqual(run('check', self.root), 0)
        self.assertEqual(run('health', self.root), 1)

    def test_directory_mode_and_owner_policy(self):
        # Some non-Linux filesystems silently clear setgid on chmod.
        info = list(self.root.lstat())
        for mode in (0o700, 0o2700, 0o1700, 0o4700, 0o2710, 0o701):
            info[stat.ST_MODE] = stat.S_IFDIR | mode
            with patch.object(Path, 'lstat', return_value=os.stat_result(info)):
                if mode in (0o700, 0o2700):
                    runtime._private(self.root, stat.S_IFDIR, 0o700)
                else:
                    with self.assertRaises(PermissionError):
                        runtime._private(self.root, stat.S_IFDIR, 0o700)
        info[stat.ST_MODE] = stat.S_IFDIR | 0o2700
        info[stat.ST_UID] += 1
        with patch.object(Path, 'lstat', return_value=os.stat_result(info)), self.assertRaises(PermissionError):
            runtime._private(self.root, stat.S_IFDIR, 0o700)

    def test_setgid_directory_restart_and_strict_socket_permissions(self):
        for _ in range(2):
            self.path.parent.mkdir(mode=0o700)
            self.path.parent.chmod(0o2700)
            self.start()
            if sys.platform == 'linux':
                self.assertEqual(self.path.parent.lstat().st_mode, stat.S_IFDIR | 0o2700)
            self.assertTrue(json.loads(self.action('proxy', b'{"op":"state"}\n'))['ok'])
            self.path.chmod(0o660)
            self.assertEqual(run('health', self.root), 1)
            self.assertEqual(self.action('proxy', code=1), b'')
            self.path.chmod(0o600)
            self.ready()
            self.stop(self.process)
            self.assertFalse(self.path.parent.exists())

    def test_missing_half_never_rebuilds_or_changes_the_survivor(self):
        self.root.joinpath('media').mkdir()
        fixture(self.root / 'media' / 'fixture.wav')
        self.start()
        search = b'{"op":"search"}\n'
        track = json.loads(self.action('proxy', search))['result']['items'][0]['id']
        request = dict(op='control', client='one', action='enqueue', rev=0, track=track)
        state = json.loads(self.action('proxy', json.dumps(request).encode() + b'\n'))
        self.assertEqual(state['result']['queue'], [track])
        self.assertEqual(state['result']['rev'], 1)
        self.stop(self.process)
        for name in ('catalog.sqlite', 'transport.sqlite'):
            with self.subTest(missing=name):
                missing = self.root / name
                saved = missing.rename(self.root / 'saved')
                self.assert_storage_refused()
                self.assertFalse(missing.exists())
                saved.rename(missing)
        catalog = (self.root / 'catalog.sqlite').rename(self.root / 'saved-catalog')
        channel = (self.root / 'transport.sqlite').rename(self.root / 'saved-transport')
        self.assert_storage_refused()
        catalog.rename(self.root / 'catalog.sqlite')
        channel.rename(self.root / 'transport.sqlite')
        self.start()
        self.assertEqual(json.loads(self.action('proxy', search))['result']['items'][0]['id'], track)
        self.assertEqual(json.loads(self.action('proxy', b'{"op":"state"}\n')), state)

    def assert_storage_refused(self):
        def snapshot():
            return {p.name: (p.stat().st_mtime_ns, p.read_bytes())
                    for p in self.root.iterdir() if p.is_file()}

        before = snapshot()
        for action in ('init', 'scan', 'start'):
            self.assertEqual(self.action(action, code=1), b'')
            self.assertEqual(snapshot(), before)

    def test_interrupted_bootstrap_before_second_database(self):
        with patch.object(runtime, 'room', side_effect=OSError):
            self.assertEqual(run('start', self.root), 1)
        self.assertTrue((self.root / 'catalog.sqlite').exists())
        self.assertFalse((self.root / 'transport.sqlite').exists())
        self.assert_storage_refused()

    def test_termination_during_initial_scan_rolls_back_and_cleans_up(self):
        previous = signal.getsignal(signal.SIGTERM)

        def interrupt(db, library):
            with db:
                db.execute("INSERT INTO settings VALUES('temporary','pending')")
                signal.getsignal(signal.SIGTERM)(signal.SIGTERM, None)
                self.fail('Startup scan continued after termination')

        with patch.object(runtime, 'scan', interrupt), self.assertRaises(SystemExit) as stopped:
            run('start', self.root)
        self.assertEqual(stopped.exception.code, 0)
        self.assertEqual(signal.getsignal(signal.SIGTERM), previous)
        self.assertFalse(self.path.parent.exists())
        with closing(sqlite3.connect(self.root / 'catalog.sqlite')) as db:
            self.assertIsNone(db.execute("SELECT value FROM settings WHERE key='temporary'").fetchone())
        self.assert_storage_refused()

    def test_unsafe_socket_paths_are_left_untouched(self):
        self.path.parent.mkdir(mode=0o700)
        self.path.write_bytes(b'keep')
        self.assertEqual(self.action('start', code=1), b'')
        self.assertEqual(self.path.read_bytes(), b'keep')
        self.path.unlink()
        self.path.symlink_to(self.root / 'absent')
        self.assertEqual(self.action('start', code=1), b'')
        self.assertTrue(self.path.is_symlink())
        self.path.unlink()
        for mode in (0o755, 0o2770, 0o1700):
            self.path.parent.chmod(mode)
            self.assertEqual(self.action('start', code=1), b'')
            self.assertFalse(self.path.exists())
        self.path.parent.rmdir()
        self.path.parent.symlink_to(self.root)
        self.assertEqual(self.action('start', code=1), b'')
        self.assertTrue(self.path.parent.is_symlink())

    def test_proxy_preserves_protocol_and_streams_large_replies(self):
        self.start()
        original = bytes(range(256)) * 1024
        with closing(sqlite3.connect(self.root / 'catalog.sqlite')) as db, db:
            db.execute('INSERT INTO art VALUES(?,?,?)', ('fixture', 'image/png', original))
        frames = (b'!\n{"op":"cover","hash":"fixture"}\n'
                  b'{"op":"control","client":"one","action":"clear","rev":0}\n')
        invalid, cover, control = map(json.loads, self.action('proxy', frames).splitlines())
        self.assertEqual(invalid, {'ok': False, 'error': 'invalid'})
        self.assertEqual(b64decode(cover['result']['data']), original)
        self.assertEqual(control['result']['rev'], 1)
        state = json.loads(self.action('proxy', b'{"op":"state"}'))
        self.assertEqual(state, control)

    def test_interactive_proxy_flushes_and_exits_when_daemon_stops(self):
        self.start()
        with subprocess.Popen([*self.command, 'proxy'], stdin=subprocess.PIPE,
                              **self.options) as proxy:
            try:
                for frame in (b'{"op":"state"}\n', b'{"op":"search"}\n'):
                    proxy.stdin.write(frame)
                    proxy.stdin.flush()
                    self.assertTrue(select.select([proxy.stdout], [], [], 2)[0])
                    self.assertTrue(json.loads(proxy.stdout.readline())['ok'])
                self.stop(self.process)
                self.assertEqual(proxy.wait(timeout=2), 1)
                self.assertEqual(proxy.stderr.read(), b'')
            finally:
                if proxy.poll() is None:
                    proxy.kill()

    def test_stalled_interactive_stdout_cannot_prevent_shutdown(self):
        self.start()
        with closing(sqlite3.connect(self.root / 'catalog.sqlite')) as db, db:
            db.execute("INSERT INTO art VALUES('large','image/png',zeroblob(4194304))")
        with subprocess.Popen([*self.command, 'proxy'], stdin=subprocess.PIPE,
                              **self.options) as proxy:
            try:
                proxy.stdin.write(b'{"op":"cover","hash":"large"}\n')
                proxy.stdin.flush()
                self.assertTrue(select.select([proxy.stdout], [], [], 3)[0])
                # Keep stdin open and never drain the response.
                self.stop(self.process)
                self.assertEqual(proxy.wait(timeout=runtime.OUTPUT_TIMEOUT + 2), 1)
                self.assertEqual(proxy.stderr.read(), b'')
            finally:
                if proxy.poll() is None:
                    proxy.kill()

    def test_proxy_detects_lost_reply_and_health_rejects_invalid_response(self):
        self.assertEqual(run('init', self.root), 0)
        self.path.parent.mkdir(mode=0o700)
        request = b'{"op":"state"}\n'
        with (socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener,
              ThreadPoolExecutor(max_workers=1) as workers):
            listener.bind(str(self.path))
            self.path.chmod(0o600)
            listener.listen(1)
            listener.settimeout(2)
            result = workers.submit(self.action, 'proxy', request, 1)
            peer, _ = listener.accept()
            with peer, peer.makefile('rb') as source:
                self.assertEqual(source.read(), request)
            self.assertEqual(result.result(), b'')
            health = workers.submit(run, 'health', self.root)
            peer, _ = listener.accept()
            with peer:
                peer.recv(1024)
                peer.sendall(b'{"ok":true}\n')
            self.assertEqual(health.result(), 1)

    def test_catalog_readers_and_controls_during_scan(self):
        self.start()
        peer, source = self.client()
        fixture(self.root / 'media' / 'fixture.wav')
        search = b'{"op":"search","query":"fixture"}\n'
        peer.sendall(search)
        self.assertEqual(json.loads(source.readline())['result']['items'], [])
        self.assertEqual(run('scan', self.root), 0)
        peer.sendall(search)
        item, = json.loads(source.readline())['result']['items']
        # Reproduce the scanner's open transaction while a new player attaches.
        with closing(sqlite3.connect(self.root / 'catalog.sqlite')) as writer:
            writer.execute('BEGIN IMMEDIATE')
            writer.execute('UPDATE copies SET present=0')
            self.assertEqual(run('health', self.root), 0)
            requests = [
                dict(op='detail', track=item['id']),
                dict(op='read', track=item['id'], offset=0, count=4, sha256=item['sha256']),
                dict(op='control', client='one', action='select', rev=0, track=item['id']),
            ]
            frames = search + b''.join(json.dumps(req).encode() + b'\n' for req in requests)
            page, detail, chunk, control = map(json.loads, self.action('proxy', frames).splitlines())
            self.assertEqual(page['result']['items'], [item])
            self.assertEqual(detail['result']['id'], item['id'])
            self.assertEqual(b64decode(chunk['result']['data']), b'RIFF')
            self.assertEqual(control['result']['track'], item['id'])
        peer.sendall(b'{"op":"state"}\n')
        self.assertEqual(json.loads(source.readline()), control)

    def test_bounded_connections_and_frames_recover(self):
        self.start()
        for _ in range(runtime.MAX_CLIENTS):
            peer, source = self.client()
            peer.sendall(b'{"op":"state"}\n')
            self.assertTrue(json.loads(source.readline())['ok'])
        self.assertEqual(run('health', self.root), 1)
        peer.sendall(b' ' * 65537)
        self.assertEqual(json.loads(source.readline()), {'ok': False, 'error': 'invalid'})
        self.assertEqual(source.read(), b'')
        self.ready()
