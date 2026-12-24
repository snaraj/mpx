"""Metadata-first desktop library and stable recording selection."""
from contextlib import closing
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import subprocess
import sys
from tempfile import TemporaryDirectory
from unittest import TestCase, mock

from mpx import catalog, service
from tests.test_portable import HEADER

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location('mac_folder', ROOT / 'packaging/macos/folder.py')
folder = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(folder)


class FolderTests(TestCase):
    def setUp(self):
        work = self.enterContext(TemporaryDirectory())
        root = Path(work).resolve()
        self.folder = root / 'Records'
        self.folder.mkdir()
        self.file = self.folder / 'Recording.wav'
        self.file.write_bytes(HEADER)
        self.db = self.enterContext(closing(catalog.connect(root / 'catalog.sqlite')))
        with mock.patch.object(hashlib, 'file_digest', side_effect=AssertionError):
            catalog.scan(self.db, self.folder, defer_hash=True)
        self.track, = catalog.lookup(self.db)['items']
        self.key = self.track['id']

    def prepare(self):
        return service.handle(self.db, None, dict(op='detail', track=self.key, prepare=True))

    def test_metadata_first_and_playback_digest(self):
        self.assertEqual(self.track['sha256'], '')
        self.assertNotIn('sig', self.track)
        self.assertNotIn('path', self.track)
        self.assertTrue(self.track['version'])
        with self.assertRaises(RuntimeError):
            catalog.chunk(self.db, self.key, 0, 10, '')
        self.assertFalse(catalog.detail(self.db, self.key)['sha256'])
        prepared = self.prepare()
        self.assertEqual(prepared['sha256'], hashlib.sha256(HEADER).hexdigest())
        self.assertEqual(prepared['version'], self.track['version'])
        self.assertEqual(catalog.chunk(self.db, self.key, 0, 10, prepared['sha256'])[0], HEADER[:10])
        with mock.patch.object(hashlib, 'file_digest', side_effect=AssertionError):
            self.assertEqual(catalog.scan(self.db, self.folder, defer_hash=True)['unchanged'], 1)
            self.assertEqual(self.prepare(), prepared)

    def test_rescan_and_generation_change(self):
        self.file.write_bytes(HEADER + b'\0\0')
        with self.assertRaises(OSError):
            self.prepare()
        self.assertFalse(catalog.detail(self.db, self.key)['sha256'])
        self.file.write_bytes(HEADER)
        self.file.touch()
        stamp = self.file.stat().st_mtime
        os.utime(self.file,(stamp-60,stamp-60))
        self.assertEqual(catalog.scan(self.db, self.folder)['indexed'], 1)
        current = catalog.detail(self.db, self.key)
        self.assertNotEqual(current['version'], self.track['version'])
        self.assertEqual(current['sha256'], hashlib.sha256(HEADER).hexdigest())

    def test_normal_scan_prepares_everything(self):
        self.assertEqual(catalog.scan(self.db, self.folder)['indexed'], 1)
        self.assertEqual(catalog.detail(self.db,self.key)['sha256'],hashlib.sha256(HEADER).hexdigest())

    def test_changed_during_read(self):
        original = hashlib.file_digest
        def interrupt(stream, algo):
            result = original(stream, algo)
            self.file.rename(self.file.with_suffix('.removed'))
            self.file.write_bytes(HEADER)
            return result
        with mock.patch.object(hashlib, 'file_digest', side_effect=interrupt), self.assertRaises(OSError):
            self.prepare()
        self.assertFalse(catalog.detail(self.db, self.key)['sha256'])


class PackagedFolderTests(TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.state = self.work / 'Private & Écoute'
        self.state.mkdir(mode=0o700)
        self.index = self.state / 'folder.sqlite'
        self.queue = Path(str(self.index) + '.room.sqlite')
        self.media = self.state / 'windows-readonly'
        self.media.mkdir()
        self.song = self.media / 'Fixture.wav'
        self.song.write_bytes(HEADER)
        self.resources = self.work / 'MPX.app/Contents/Resources'
        (self.resources / 'mpx').mkdir(parents=True)
        for name in ('__init__', 'catalog', 'service', 'probe', 'sleeves'):
            shutil.copyfile(ROOT / f'mpx/{name}.py', self.resources / f'mpx/{name}.py')
        self.worker = self.resources / 'folder.py'
        shutil.copyfile(ROOT / 'packaging/macos/folder.py', self.worker)
        self.env = dict(HOME=str(self.work), TMPDIR=str(self.work), PATH=os.defpath)
        self.command = [sys.executable, '-IB', str(self.worker)]
        self.options = dict(cwd=self.resources, env=self.env, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE)
        self.create_index(self.index)
        self.configure(self.index)

    def create_index(self, path):
        with closing(catalog.connect(path)) as db:
            catalog.scan(db, self.media, defer_hash=True)
            self.key = catalog.lookup(db)['items'][0]['id']

    def configure(self, index):
        binding = folder.build_binding(str(index))
        (self.resources / 'configuration.json').write_text(
            json.dumps(dict(folderIndex=str(index), folderBinding=binding)), encoding='utf-8')

    def invoke(self, index, *args, data=b'', status=0):
        result = subprocess.run([*self.command, str(index), *args], input=data,
                                timeout=8, **self.options)
        self.assertEqual((result.returncode, result.stderr), (status, b''))
        return result.stdout

    def snapshot(self):
        files = {}
        for path in self.state.rglob('*'):
            info = path.lstat()
            data = path.read_bytes() if stat.S_ISREG(info.st_mode) else None
            files[path.relative_to(self.state)] = (catalog.signature(info), data)
        return files, self.state.stat().st_mtime_ns

    def rejected(self, index=None, *, selected=True):
        index = index or self.index
        before = self.snapshot()
        if selected:
            with self.assertRaises(SystemExit):
                folder.build_binding(str(index))
        for args in ((), ('--refresh',)):
            self.assertEqual(self.invoke(index, *args, status=1), b'')
            self.assertEqual(self.snapshot(), before)

    def test_readonly_media_sibling_refresh_and_two_serving_workers(self):
        self.song.chmod(0o444)
        self.media.chmod(0o555)
        self.addCleanup(self.media.chmod, 0o700)
        before = catalog.signature(self.song.stat())
        self.assertEqual(self.invoke(self.index, '--refresh'), b'')
        self.assertFalse(self.queue.exists())
        with subprocess.Popen([*self.command, str(self.index)], stdin=subprocess.PIPE,
                              **self.options) as player:
            try:
                player.stdin.write(b'{"op":"search"}\n')
                player.stdin.flush()
                item, = json.loads(player.stdout.readline())['result']['items']
                self.assertEqual((item['id'], item['sha256']), (self.key, ''))
                enqueue = dict(op='control', action='enqueue', client='fixture', track=self.key, rev=0)
                player.stdin.write(json.dumps(enqueue).encode() + b'\n')
                player.stdin.flush()
                self.assertEqual(json.loads(player.stdout.readline())['result']['rev'], 1)
                prepare = dict(op='detail', track=self.key, prepare=True)
                data = json.dumps(prepare).encode() + b'\n{"op":"state"}\n'
                detail, state = map(json.loads, self.invoke(self.index, data=data).splitlines())
                self.assertEqual(detail['result']['sha256'], hashlib.sha256(HEADER).hexdigest())
                self.assertEqual(state['result']['queue'], [self.key])
                self.assertEqual(self.invoke(self.index, '--refresh'), b'')
                self.assertEqual(player.communicate(timeout=5), (b'', b''))
                self.assertEqual(player.returncode, 0)
            finally:
                if player.poll() is None:
                    player.kill()
        self.assertEqual(catalog.signature(self.song.stat()), before)
        self.assertEqual(self.song.read_bytes(), HEADER)
        self.assertEqual(list(self.media.iterdir()), [self.song])

    def test_build_and_worker_reject_unrelated_database_before_any_writes(self):
        self.index.unlink()
        with closing(sqlite3.connect(self.index)) as db:
            db.execute('CREATE TABLE unrelated(private TEXT)')
        before = self.snapshot()
        result = subprocess.run(['/bin/sh', str(ROOT / 'packaging/macos/build.sh')],
                                env=dict(self.env, MPX_FOLDER_INDEX=str(self.index),
                                         PATH=str(Path(sys.executable).parent) + ':' + os.defpath),
                                capture_output=True, timeout=5)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stderr, b'Invalid MPX folder index, source or queue\n')
        self.assertEqual(self.snapshot(), before)
        self.rejected()

    def test_other_selected_index_and_replacement_are_not_authorized(self):
        other = self.state / 'other.sqlite'
        self.create_index(other)
        self.rejected(other, selected=False)
        other.replace(self.index)
        self.rejected(selected=False)
        self.rejected(self.song)

    def test_missing_or_mismatched_identity_and_disconnected_root(self):
        for key, value in (('source_identity', '[0,0]'), ('source_identity', None), ('root', None)):
            with self.subTest(key=key, value=value):
                with closing(sqlite3.connect(self.index)) as db, db:
                    original = db.execute('SELECT value FROM settings WHERE key=?', (key,)).fetchone()[0]
                    if value is None:
                        db.execute('DELETE FROM settings WHERE key=?', (key,))
                    else:
                        db.execute('UPDATE settings SET value=? WHERE key=?', (value, key))
                self.rejected()
                with closing(sqlite3.connect(self.index)) as db, db:
                    db.execute('INSERT OR REPLACE INTO settings VALUES(?,?)', (key, original))
        self.media.rename(self.state / 'absent')
        self.rejected()
        self.media.mkdir()
        self.rejected()

    def test_reject_index_inside_media_or_matching_media_parent(self):
        for root in (self.state, self.work):
            with closing(sqlite3.connect(self.index)) as db, db:
                info = root.stat()
                db.execute("UPDATE settings SET value=? WHERE key='root'", (str(root),))
                db.execute("UPDATE settings SET value=? WHERE key='source_identity'",
                           (json.dumps([info.st_dev, info.st_ino]),))
            self.rejected()

    def test_index_queue_and_companions_reject_links_and_orphans(self):
        target = self.state / 'untouched'
        target.write_bytes(b'fixture')
        with closing(service.room(self.queue)):
            pass
        for path in (self.index, self.queue):
            alias = self.state / 'alias'
            alias.hardlink_to(path)
            self.rejected()
            alias.unlink()
            path.rename(alias)
            path.symlink_to(alias)
            self.rejected()
            path.unlink()
            alias.rename(path)
            for suffix in ('-wal', '-shm', '-journal'):
                companion = Path(str(path) + suffix)
                companion.symlink_to(target)
                self.rejected()
                companion.unlink()
                companion.hardlink_to(target)
                self.rejected()
                companion.unlink()
        self.queue.unlink()
        self.queue.symlink_to(self.state / 'absent')
        self.rejected()
        self.queue.unlink()
        Path(str(self.queue) + '-wal').touch()
        self.rejected()

    def test_parent_links_and_writable_parent_rejected(self):
        alias = self.work / 'alias'
        alias.symlink_to(self.state, target_is_directory=True)
        self.rejected(alias / self.index.name)
        self.state.chmod(0o777)
        self.rejected()

    def test_non_mpx_queue_and_unexpected_schema_rejected(self):
        with closing(sqlite3.connect(self.queue)) as db:
            db.execute('CREATE TABLE unrelated(value TEXT)')
        self.rejected()
        self.queue.unlink()
        with closing(service.room(self.queue)) as db, db:
            db.execute('DELETE FROM transport')
        self.rejected()
        self.queue.unlink()
        with closing(sqlite3.connect(self.index)) as db:
            db.execute('CREATE TRIGGER extra AFTER UPDATE ON copies BEGIN DELETE FROM settings; END')
        self.rejected()

    def test_validation_is_read_only_even_with_live_wal_and_uncheckpointed_identity(self):
        with closing(catalog.connect(self.index)) as db, closing(service.room(self.queue)):
            with db:
                db.execute("UPDATE copies SET title='Pending'")
            before = self.snapshot()
            self.assertEqual(folder.validate(self.index)[0], self.media)
            self.assertEqual(self.snapshot(), before)
            with db:
                db.execute("DELETE FROM settings WHERE key='source_identity'")
            self.rejected()
