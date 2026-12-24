"""Metadata-first desktop library and stable recording selection."""
from contextlib import closing
import hashlib
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase, mock

from mpx import catalog, service
from tests.test_portable import HEADER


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
        import os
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
