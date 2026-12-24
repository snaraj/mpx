"""Exercise a disposable MPX folder, with header-only fixtures and no network."""
import base64
import importlib.util
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location('portable', ROOT / 'tools/portable.py')
portable = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(portable)
# Empty PCM container. No samples, music or external tools required.
HEADER = bytes.fromhex('52494646 24000000 57415645 666d7420 10000000 01000100 '
                       '44ac0000 88580100 02001000 64617461 00000000')


class PortableTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name).resolve()
        self.app = self.work / 'MPX & Écoute 音'
        self.music = self.work / 'Musique & 静'
        self.music.mkdir()
        self.track = self.music / 'Étude 01.wav'
        self.track.write_bytes(HEADER)
        for name in ('mpx/__init__.py', 'mpx/catalog.py', 'mpx/service.py', 'mpx/probe.py',
                     'mpx/sleeves.py', 'tools/client.cjs', 'tools/portable.py', 'MPX.command', 'MPX.cmd'):
            target = self.app / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / name, target)
        self.cli = [sys.executable, '-I', '-B', str(self.app / 'tools/portable.py')]
        self.env = {k: os.environ[k] for k in ('PATH', 'SYSTEMROOT', 'WINDIR', 'TEMP', 'TMP', 'TMPDIR')
                    if k in os.environ}
        self.env.update(HOME=str(self.work), USERPROFILE=str(self.work))

    def run_cli(self, *args, status=0, stdin=b'', command=None):
        reply = subprocess.run([*(command or self.cli), *map(str, args)], cwd=self.work,
                               env=self.env, input=stdin, capture_output=True, timeout=15)
        self.assertEqual(reply.returncode, status, reply.stderr)
        self.assertNotIn(str(self.work).encode(), reply.stdout + reply.stderr)
        return reply

    def test_headless_rescan_and_local_stdio(self):
        stamp = self.track.stat().st_mtime_ns
        report = self.run_cli('--index-only', self.music.name)
        self.assertEqual(json.loads(report.stdout)['indexed'], 1)
        self.assertEqual(json.loads(self.run_cli('--index-only', self.music).stdout)['unchanged'], 1)

        def call(**request):
            data = json.dumps(request).encode() + b'\n'
            reply = self.run_cli('--serve', '--', self.music, stdin=data)
            return json.loads(reply.stdout)['result']

        track, = call(op='search')['items']
        self.assertEqual(track['title'], self.track.stem)
        chunk = call(op='read', track=track['id'], sha256=track['sha256'], offset=0, count=100)
        self.assertEqual(base64.b64decode(chunk['data']), HEADER)
        call(op='control', action='enqueue', client='test', rev=0, track=track['id'])
        self.assertEqual(call(op='state')['queue'], [track['id']])
        self.assertEqual(self.track.read_bytes(), HEADER)
        self.assertEqual(self.track.stat().st_mtime_ns, stamp)
        self.assertEqual(list(self.music.iterdir()), [self.track])
        (self.music / '追加.wav').write_bytes(HEADER)
        again = json.loads(self.run_cli('--index-only', self.music).stdout)
        self.assertEqual((again['indexed'], again['unchanged']), (1, 1))

    def test_separate_stable_data_and_profiles(self):
        other = self.work / 'Second'
        other.mkdir()
        (other / 'copy.wav').write_bytes(HEADER)
        for root in (self.music, other):
            self.run_cli('--index-only', root)
            key = portable.profile_name(root.resolve())
            self.assertRegex(key, '^[a-z0-9][a-z0-9-]{0,32}$')
            private = self.app / '.local'
            db = private / 'portable' / key / 'catalog.sqlite'
            self.assertTrue(db.is_file())
            connection = sqlite3.connect(db)
            try:
                self.assertEqual(connection.execute("SELECT value FROM settings WHERE key='root'").fetchone(),
                                 (str(root.resolve()),))
            finally:
                connection.close()
            marker = private / 'profiles' / key / 'test-marker'
            marker.write_bytes(b'preserve')
            self.run_cli('--index-only', root)
            self.assertEqual(marker.read_bytes(), b'preserve')
        self.assertEqual(len(list((private / 'profiles').iterdir())), 2)
        self.assertEqual(len(list((private / 'portable').iterdir())), 2)

    def test_missing_cancelled_broad_and_unexpected_arguments(self):
        for root in ('', '.', self.music.anchor, self.work, self.app, self.track, self.work / 'missing'):
            with self.subTest(root=root):
                self.run_cli('--index-only', root, status=1)
        self.run_cli('--index-only', status=2)
        self.run_cli('--serve', status=2)
        self.run_cli(self.music, '--', 'other', status=2)
        with mock.patch.object(portable, 'choose_folder', return_value=''), \
                mock.patch.object(portable, 'preflight') as scan:
            self.assertEqual(portable.main([]), 0)
            scan.assert_not_called()
        self.assertFalse((self.app / '.local').exists())

    def test_tree_guard_and_windows_reader(self):
        with mock.patch.object(portable, 'ENTRY_LIMIT', 0):
            with self.assertRaises(portable.Problem):
                portable.preflight(self.music, False)
            portable.preflight(self.music, True)
        with portable.windows_source(self.music, self.track.name) as stream:
            self.assertFalse(stream.writable())
            self.assertEqual(stream.read(), HEADER)
        for path in ('../example.wav', 'a/../b.wav', '/outside.wav', 'x\\y.wav', 'C:drive.wav'):
            with self.assertRaises(OSError):
                portable.windows_source(self.music, path)
        self.assertTrue(portable.redirected(mock.Mock(st_mode=0, st_file_attributes=1024)))

    def test_picker_keeps_path_literal_and_handles_cancel(self):
        selected = str(self.music)
        with mock.patch.object(sys, 'platform', 'darwin'), mock.patch.object(subprocess, 'run') as run:
            run.return_value = mock.Mock(returncode=0, stdout=(selected + '\n').encode())
            self.assertEqual(portable.choose_folder(), selected)
            self.assertNotIn(selected, str(run.call_args))
            run.return_value.stdout = b'\n'
            self.assertEqual(portable.choose_folder(), '')
        tk = mock.Mock()
        tk.filedialog.askdirectory.return_value = selected
        with mock.patch.object(sys, 'platform', 'win32'), mock.patch.dict(sys.modules, tkinter=tk):
            self.assertEqual(portable.choose_folder(), selected)
            tk.Tk.return_value.destroy.assert_called_once()

    def test_missing_source_preserves_existing_index(self):
        self.run_cli('--index-only', self.music)
        db, = (self.app / '.local/portable').glob('*/catalog.sqlite')
        original = db.read_bytes()
        self.music.rename(self.work / 'disconnected')
        self.run_cli('--index-only', self.music, status=1)
        self.assertEqual(db.read_bytes(), original)

    @unittest.skipIf(os.name == 'nt', 'Creating symlinks can require privileges on Windows')
    def test_refuse_linked_sources_and_state(self):
        link = self.music / 'linked'
        link.symlink_to(self.app, target_is_directory=True)
        self.run_cli('--index-only', self.music, status=1)
        link.unlink()
        (self.app / '.local').symlink_to(self.music, target_is_directory=True)
        self.run_cli('--index-only', self.music, status=1)
        self.assertEqual(list(self.music.iterdir()), [self.track])

    def test_fixed_client_command_and_scoped_environment(self):
        profile = portable.profile_name(self.music)
        node = self.app / 'runtime/bin' / ('node.exe' if os.name == 'nt' else 'node')
        node.parent.mkdir(parents=True)
        node.touch()
        for directory in ('node_modules', 'browsers'):
            (self.app / 'runtime' / directory).mkdir()
        with mock.patch.object(portable, 'APP', self.app), mock.patch.object(portable, 'RUNTIME', self.app / 'runtime'), \
                mock.patch.dict(os.environ, MPX_PROFILE='different', NODE_OPTIONS='test-only'), \
                mock.patch.object(subprocess, 'run', return_value=mock.Mock(returncode=0)) as run:
            self.assertEqual(portable.launch(self.music, profile), 0)
        args, opts = run.call_args
        self.assertEqual(args[0], [str(node), str(self.app / 'tools/client.cjs'), *self.cli,
                                   '--serve', '--', str(self.music)])
        self.assertFalse(opts['shell'])
        self.assertEqual(opts['env']['MPX_PROFILE'], profile)
        self.assertEqual(opts['env']['NODE_PATH'], str(self.app / 'runtime/node_modules'))
        self.assertEqual(opts['env']['PLAYWRIGHT_BROWSERS_PATH'], str(self.app / 'runtime/browsers'))
        self.assertNotIn('NODE_OPTIONS', opts['env'])

    @unittest.skipUnless(shutil.which('node'), 'Local Node runtime unavailable')
    def test_existing_node_bridge(self):
        self.run_cli('--index-only', self.music)
        script = """
const {Bridge} = require(process.argv[1]);
const peer = new Bridge(process.argv.slice(2));
peer.call({op:'search'}).then(reply => {
  if (!reply.ok || reply.result.items.length !== 1) process.exitCode = 1;
}).catch(() => { process.exitCode = 1; }).finally(() => peer.close());
"""
        self.run_cli('--serve', '--', self.music,
                     command=[shutil.which('node'), '-e', script, str(self.app / 'tools/client.cjs'), *self.cli])

    @unittest.skipUnless(sys.platform == 'darwin', 'Finder launcher')
    def test_command_in_moved_bundle(self):
        result = self.run_cli('--index-only', self.music, command=['/bin/sh', str(self.app / 'MPX.command')])
        self.assertEqual(json.loads(result.stdout)['indexed'], 1)


if __name__ == '__main__':
    unittest.main()
