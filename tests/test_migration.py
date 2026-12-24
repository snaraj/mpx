"""Exercise the offline migration with real SQLite files and metadata-only FLACs."""
from contextlib import closing
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from mpx import catalog, service
from tests.test_probe import _comments, _flac


EXPORTER = Path(__file__).resolve().parents[1] / 'tools/migrate.py'
BINARY = os.environ.get('MPX_TEST_BINARY')
native_test = unittest.skipUnless(BINARY, 'MPX_TEST_BINARY is required for native migration tests')
FIXTURE = _flac((4, _comments(b'TITLE=Fixture')))


class MigrationTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.media = self.root / 'media'
        self.media.mkdir()
        self.catalog = self.root / 'catalog.sqlite'
        self.channel = self.root / 'transport.sqlite'
        self.manifest = self.root / 'migration.mpx'
        self.returning = self.media / 'second.flac'
        (self.media / 'first.flac').write_bytes(FIXTURE)
        self.returning.write_bytes(FIXTURE)
        with closing(catalog.connect(self.catalog)) as db:
            catalog.scan(db, self.media)
            self.first, self.second = catalog.lookup(db)['items']
            self.returning.unlink()
            self.assertEqual(catalog.scan(db, self.media)['unavailable'], 1)
        a, b = self.first['id'], self.second['id']
        self.room = dict(track=b, queue=[b, a, b], playing=False, owner=None, occurrence=3)
        self.save_room()

    def save_room(self, **changes):
        with closing(service.room(self.channel)) as db, db:
            db.execute('UPDATE transport SET rev=7, state=? WHERE slot=1',
                       (json.dumps(dict(self.room, **changes)),))

    def export(self, status=0):
        run = subprocess.run([sys.executable, '-IB', EXPORTER, self.catalog, self.channel, self.root],
                             capture_output=True, timeout=10)
        self.assertEqual(run.returncode, status, run.stderr)

    def test_retry_after_link_and_after_cleanup(self):
        self.export()
        original = self.manifest.stat()
        orphan = self.root / ('.mpx-export-' + 'a' * 32)
        orphan.hardlink_to(self.manifest)
        self.save_room(queue=[])
        self.export(status=1)
        self.assertTrue(orphan.samefile(self.manifest))
        self.save_room()
        self.export()
        self.assertEqual(list(self.root.glob('.mpx-export-*')), [])
        self.assertEqual(self.manifest.stat().st_nlink, 1)
        self.export()
        self.assertEqual(self.manifest.stat().st_ino, original.st_ino)
        self.assertEqual(self.manifest.stat().st_mtime_ns, original.st_mtime_ns)

    def test_refuse_unexpected_links_permissions_and_changed_bytes(self):
        self.export()
        other = self.root / '.mpx-export-unrelated'
        other.hardlink_to(self.manifest)
        self.export(status=1)
        self.assertTrue(other.samefile(self.manifest))
        other.unlink()
        self.manifest.chmod(0o644)
        self.export(status=1)
        self.manifest.chmod(0o600)
        self.manifest.rename(other)
        self.manifest.symlink_to(other)
        self.export(status=1)
        self.assertTrue(self.manifest.is_symlink())
        self.manifest.unlink()
        changed = other.read_bytes() + b'\n'
        self.manifest.write_bytes(changed)
        self.manifest.chmod(0o600)
        self.export(status=1)
        self.assertEqual(self.manifest.read_bytes(), changed)

    def test_unknown_ids_and_corrupt_queue_never_publish(self):
        unknown = '0' * 32
        known = self.first['id']
        for case, changes in enumerate((dict(track=unknown), dict(queue=[known, unknown]),
                                        dict(queue=known), dict(queue=[None]), dict(queue=[known] * 501))):
            with self.subTest(case=case):
                self.save_room(**changes)
                self.export(status=1)
                self.assertFalse(self.manifest.exists())
                self.assertEqual(list(self.root.glob('.mpx-export-*')), [])

    @native_test
    def test_native_round_trip_and_restoration(self):
        self.export()

        def check_scan(*expected):
            subprocess.run([BINARY, 'index', self.media, self.root], check=True,
                           capture_output=True, timeout=10)
            run = subprocess.run([BINARY, 'serve', self.root], check=True, timeout=10,
                                 input=b'{"op":"state"}\n{"op":"search"}\n', capture_output=True)
            state, page = (json.loads(line)['result'] for line in run.stdout.splitlines())
            self.assertEqual(state, dict(self.room, rev=7))
            for item, old in zip(page['items'], expected, strict=True):
                for key in ('id', 'seq', 'title', 'sha256'):
                    self.assertEqual(item[key], old[key])

        check_scan(self.first)
        self.returning.write_bytes(FIXTURE)
        check_scan(self.first, self.second)

    @native_test
    def test_native_rejects_corrupted_export_before_publication(self):
        self.export()
        header, rows = self.manifest.read_bytes().split(b'\n', 1)
        for case, changes in enumerate((dict(queue=['0' * 32]), dict(track='0' * 32), dict(queue=[None]))):
            with self.subTest(case=case):
                # Each rejected import can leave a pending bootstrap transaction.
                dest = self.root / str(case)
                dest.mkdir(mode=0o700)
                data = json.loads(header)
                data['room'].update(changes)
                manifest = dest / 'migration.mpx'
                manifest.write_bytes(json.dumps(data).encode() + b'\n' + rows)
                manifest.chmod(0o600)
                run = subprocess.run([BINARY, 'index', self.media, dest], capture_output=True, timeout=10)
                self.assertEqual(run.returncode, 1, run.stderr)
                self.assertFalse((dest / 'library.mpx').exists())
                self.assertFalse((dest / 'room.json').exists())
