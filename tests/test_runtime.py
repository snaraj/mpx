from pathlib import Path
import os
import tempfile
from mpx import sleeves
import unittest
import wave
from unittest.mock import patch
from mpx.runtime import run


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
            with wave.open(str(root / 'media' / 'fixture.wav'), 'wb') as audio:
                audio.setparams((1, 2, 44100, 0, 'NONE', 'NONE'))
                audio.writeframes(bytes(4096))
            self.assertEqual(run('scan', root), 0)
            with patch('mpx.runtime.serve') as start:
                self.assertEqual(run('serve', root), 0)
                start.assert_called_once()
            self.assertEqual(run('check', root), 0)
            (root / 'transport.sqlite').rename(root / 'missing')
            self.assertEqual(run('serve', root), 1)
            self.assertFalse((root / 'transport.sqlite').exists())
            self.assertEqual(run('check', root), 1)
