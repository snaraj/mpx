from base64 import b64decode
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, redirect_stderr
import hashlib
import io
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


class PublishedListener(unittest.TestCase):
    @unittest.skipUnless(os.environ.get('MPX_TEST_BINARY'), 'native executable required')
    def test_launch_binds_publication_before_first_reply(self):
        binary = os.environ['MPX_TEST_BINARY']
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            view = root / 'view'
            view.mkdir(mode=0o700)
            index = view / 'library.mpx'
            for name in ('approved', 'other'):
                media = root / name
                media.mkdir()
                fixture(media / (name + '.wav'))
                subprocess.run([binary, 'index', media, root / (name + '-index')],
                               capture_output=True, check=True, timeout=10)
            approved = (root / 'approved-index' / 'library.mpx').read_bytes()
            pin = hashlib.sha256(approved).hexdigest()
            index.write_bytes(approved)
            index.chmod(0o400)
            probe = (b'{"op":"capabilities","protocol":1}\n'
                     b'{"op":"state","protocol":1,"session":2}\n'
                     b'{"op":"search","protocol":1,"query":"","limit":32}\n')

            def launch(*args):
                return subprocess.run([binary, 'listener', view, 'demo', '2', '60',
                                       '--published', *args], input=probe,
                                      capture_output=True, timeout=10)

            view.chmod(0o500)
            try:
                ok = launch(pin)
                self.assertEqual(ok.returncode, 0)
                caps, state, page = map(json.loads, ok.stdout.splitlines())
                self.assertEqual(caps['result']['scopes'],
                                 ['catalog.read', 'session.observe', 'audio.read'])
                self.assertEqual(state['result']['queue'], [])
                self.assertEqual(page['result']['items'][0]['title'], 'approved')
                self.assertEqual(list(view.iterdir()), [index])
                self.assertEqual(index.read_bytes(), approved)
            finally:
                view.chmod(0o700)
            for args in [(), ('invalid',), (pin, '--control'), (pin, '--selected')]:
                bad = launch(*args)
                self.assertNotEqual(bad.returncode, 0)
                self.assertEqual(bad.stdout, b'')
            (root / 'other-index' / 'library.mpx').replace(index)
            changed = launch(pin)
            self.assertNotEqual(changed.returncode, 0)
            self.assertEqual(changed.stdout, b'')
            self.assertEqual(list(view.iterdir()), [index])


class ContainerLifecycle(unittest.TestCase):
    def test_logging_rejects_unapproved_fields_labels_and_exception_details(self):
        with redirect_stderr(io.StringIO()) as output:
            runtime._emit('private-event', client='private-client')
            runtime._emit('error', stage='index', error='private-code', path='private-path',
                          action='private-action', operation='private-op', requests='private',
                          errors=1, healthy=123, elapsed_ms=-1)
        record = json.loads(output.getvalue())
        self.assertIs(type(record.pop('ts_ms')), int)
        self.assertEqual(record, {'event': 'error', 'stage': 'index', 'errors': 1})

    def test_index_failure_is_classified_and_broken_stderr_is_harmless(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            broken = io.StringIO()
            broken.close()
            with redirect_stderr(broken):
                self.assertEqual(run('init', root), 0)
            for exc, label in ((sqlite3.DatabaseError('private'), 'database'),
                               (PermissionError('private'), 'permission'),
                               (Exception('private'), 'internal')):
                with (patch.object(runtime, 'scan', side_effect=exc),
                      redirect_stderr(io.StringIO()) as output):
                    self.assertEqual(run('scan', root), 1)
                events = list(map(json.loads, output.getvalue().splitlines()))
                self.assertEqual([r['event'] for r in events], ['index_start', 'error'])
                self.assertEqual((events[-1]['stage'], events[-1]['error']), ('index', label))
                self.assertNotIn('private', output.getvalue())

    def test_summary_clock_and_error_throttling(self):
        self.assertEqual(runtime.SUMMARY_SECONDS, 60)
        with (patch.object(runtime.time, 'monotonic', return_value=100) as clock,
              redirect_stderr(io.StringIO()) as output):
            activity = runtime._Activity()
            for _ in range(100):
                activity.failure('session', 'io')
            clock.return_value += runtime.LOG_INTERVAL
            activity.failure('session', 'io')
            with tempfile.TemporaryDirectory() as tmp:
                activity.summary(Path(tmp))
        records = list(map(json.loads, output.getvalue().splitlines()))
        self.assertEqual([r['event'] for r in records], ['error', 'error', 'error', 'summary'])
        self.assertEqual([r['errors'] for r in records], [1, 101, 102, 102])
        self.assertEqual(records[-1]['suppressed'], 99)
        self.assertFalse(records[-1]['healthy'])
        self.assertNotIn('catalog_count', records[-1])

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
if len(sys.argv) > 3:
    runtime.SUMMARY_SECONDS = float(sys.argv[3])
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
        self.assertEqual(result.returncode, code)
        if name in ('start', 'init', 'scan'):
            records = self.logs(result.stderr)
            if code:
                self.assertIn('error', [r['event'] for r in records])
        else:
            self.assertEqual(result.stderr, b'')
        return result.stdout

    def logs(self, stderr):
        self.assertTrue(stderr.endswith(b'\n'))
        self.assertNotIn(os.fsencode(self.root), stderr)
        self.assertNotIn(b'private-', stderr)
        self.assertNotIn(b'Traceback', stderr)
        records = list(map(json.loads, stderr.splitlines()))
        for record in records:
            self.assertIn(record['event'], runtime._EVENTS)
            self.assertIs(type(record['ts_ms']), int)
            for key, value in record.items():
                if key in ('event', 'ts_ms'):
                    continue
                if key in runtime._LABELS:
                    self.assertIn(value, runtime._LABELS[key])
                elif key == 'healthy':
                    self.assertIs(type(value), bool)
                else:
                    self.assertIn(key, runtime._NUMBERS)
                    self.assertIs(type(value), int)
                    self.assertGreaterEqual(value, 0)
        return records

    def stop(self, process):
        if process.poll() is None:
            process.terminate()
        try:
            streams = process.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.communicate()
            self.fail('Daemon did not shut down')
        self.assertEqual((process.returncode, streams[0]), (0, b''))
        records = self.logs(streams[1])
        self.assertEqual([r['event'] for r in records[:4]],
                         ['startup', 'index_start', 'index_complete', 'ready'])
        self.assertEqual(records[-1]['event'], 'shutdown')
        self.assertEqual(records[-1]['reason'], 'stopped')
        return records

    def ready(self):
        deadline = time.monotonic() + 5
        while run('health', self.root):
            if self.process.poll() is not None or time.monotonic() >= deadline:
                self.fail('Daemon did not become ready')
            time.sleep(0.02)

    def start(self, interval=60, *, probe=True):
        self.process = subprocess.Popen([*self.command, 'start', str(interval)], stdin=subprocess.DEVNULL,
                                        **self.options)
        self.addCleanup(self.stop, self.process)
        if probe:
            self.ready()

    def client(self):
        peer = self.enterContext(socket.socket(socket.AF_UNIX, socket.SOCK_STREAM))
        peer.settimeout(2)
        peer.connect(str(self.path))
        return peer, self.enterContext(peer.makefile('rb'))

    def test_idle_summaries_exclude_health_and_poll_only_connections(self):
        self.start(interval=0.05)
        for _ in range(3):
            self.assertEqual(run('health', self.root), 0)
        polls = b'{"op":"state","client":"private-client"}\n' * 25
        self.assertEqual(len(self.action('proxy', polls).splitlines()), 25)
        time.sleep(0.4)
        records = self.stop(self.process)
        self.assertEqual(records[3]['catalog_count'], 0)
        self.assertGreaterEqual(records[3]['elapsed_ms'], 0)
        self.assertTrue(records[4:-1])
        for summary in records[4:-1]:
            self.assertEqual(summary['event'], 'summary')
            self.assertTrue(summary['healthy'])
            self.assertEqual(summary['catalog_count'], 0)
        for key in runtime._COUNTERS:
            self.assertEqual(records[-1][key], 0)

    def test_session_exceptions_are_classified_without_exception_text(self):
        with redirect_stderr(io.StringIO()) as output:
            self.assertEqual(run('init', self.root), 0)
            activity = runtime._Activity()
            for exc in (TimeoutError('private-timeout'), Exception('private-failure')):
                peer, other = socket.socketpair(socket.AF_UNIX)
                with other, patch.object(runtime, 'serve', side_effect=exc):
                    runtime._session(peer, self.root, activity)
                    self.assertEqual(other.recv(1), b'')
        records = self.logs(output.getvalue().encode())
        errors = [(r['stage'], r['error']) for r in records if r['event'] == 'error']
        self.assertEqual(errors, [('session', 'timeout'), ('session', 'internal')])
        self.assertEqual(activity.totals['active'], 0)

    def test_resident_activity_totals_redaction_and_rate_limits(self):
        (self.root / 'media').mkdir()
        fixture(self.root / 'media' / 'private-title.wav')
        self.start(interval=0.05)
        peer, source = self.client()
        peer.sendall(b'{"op":"search","query":"private-title"}\n')
        page = source.readline()
        item = json.loads(page)['result']['items'][0]
        read = dict(op='read', track=item['id'], sha256=item['sha256'], offset=0, count=31)
        command = dict(op='control', client='private-client', action='enqueue', track=item['id'])
        requests = [read, dict(command, rev=0), dict(command, rev=1), dict(command, rev=0)]
        peer.sendall(b''.join(json.dumps(r).encode() + b'\n' for r in requests)
                     + b'{"op":"private-operation"}\n' * 25)
        replies = [source.readline() for _ in range(29)]
        time.sleep(0.4)
        records = self.stop(self.process)
        self.assertNotIn(item['id'], json.dumps(records))
        self.assertNotIn(item['sha256'], json.dumps(records))
        self.assertEqual(records[2]['indexed'], 1)
        self.assertEqual(records[3]['catalog_count'], 1)
        self.assertTrue(any(r['event'] == 'summary' and r['active'] == 1 for r in records))
        self.assertEqual([r['action'] for r in records if r['event'] == 'control'], ['enqueue'])
        self.assertEqual([r['error'] for r in records if r['event'] == 'error'], ['changed', 'invalid'])
        self.assertEqual([r['event'] for r in records if r['event'] in ('connected', 'closed')],
                         ['connected', 'closed'])
        expected = dict(connected=1, closed=1, active=0, requests=30, reads=1,
                        read_bytes=31, response_bytes=len(page) + sum(map(len, replies)),
                        controls=2, errors=26, rejected=0, suppressed=25)
        self.assertEqual({key: records[-1][key] for key in expected}, expected)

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

        with (patch.object(runtime, 'scan', interrupt), redirect_stderr(io.StringIO()) as output,
              self.assertRaises(SystemExit) as stopped):
            run('start', self.root)
        records = self.logs(output.getvalue().encode())
        self.assertEqual([r['event'] for r in records], ['startup', 'index_start', 'shutdown'])
        self.assertEqual(records[-1]['reason'], 'interrupted')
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
        # A successful health check can still occupy a worker until it sees EOF.
        # Use the first sustained client for readiness so no probe competes for
        # the last slot. Never retry an accepted connection or a failed frame.
        self.start(probe=False)
        deadline = time.monotonic() + 5
        while True:
            try:
                first = self.enterContext(runtime._client(self.root, 2))
                break
            except (FileNotFoundError, ConnectionRefusedError, PermissionError):
                # The socket exists for a moment before it becomes private.
                if self.process.poll() is not None or time.monotonic() >= deadline:
                    self.fail('Daemon did not accept the first client')
                time.sleep(0.01)
        clients = [(first, self.enterContext(first.makefile('rb')))]
        clients.extend(self.client() for _ in range(runtime.MAX_CLIENTS - 1))
        for peer, source in clients:
            peer.sendall(b'{"op":"search"}\n' * 8)
        for peer, source in clients:
            for _ in range(8):
                self.assertTrue(json.loads(source.readline())['ok'])
        self.assertEqual(run('health', self.root), 1)
        peer.sendall(b' ' * 65537)
        self.assertEqual(json.loads(source.readline()), {'ok': False, 'error': 'invalid'})
        self.assertEqual(source.read(), b'')
        self.ready()
        records = self.stop(self.process)
        final = records[-1]
        self.assertEqual(final['requests'], runtime.MAX_CLIENTS * 8 + 1)
        self.assertEqual(final['connected'], runtime.MAX_CLIENTS)
        self.assertEqual(final['closed'], runtime.MAX_CLIENTS)
        self.assertEqual(final['active'], 0)
        self.assertGreaterEqual(final['rejected'], 1)
        self.assertEqual(final['errors'], final['rejected'] + 1)
        self.assertEqual([r['event'] for r in records].count('connected'), 1)
        self.assertEqual([r['event'] for r in records].count('closed'), 1)
