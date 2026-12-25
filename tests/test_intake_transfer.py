"""Single-copy delivery exercises only a private local stdio receiver."""
import hashlib
import io
from pathlib import Path
import sys
import tempfile
import unittest

from tools import intake_transfer as intake


class IntakeTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.receiver = [sys.executable, "-IB", intake.transfer.__file__, "receive", str(self.root)]
        self.data = b"fLaC" + bytes(range(256)) * 1300
        self.target = self.root / "MPX Imports" / (hashlib.sha256(self.data).hexdigest() + ".flac")
        self.calls = 0

    def publish(self):
        self.assertEqual(self.target.read_bytes(), self.data)
        self.calls += 1

    def test_interrupted_publication_can_resume_without_overwriting(self):
        def unavailable():
            raise OSError
        with self.assertRaises(OSError):
            intake.send(io.BytesIO(self.data), ".flac", self.receiver, unavailable)
        before = self.target.stat().st_ino
        intake.send(io.BytesIO(self.data), ".flac", self.receiver, self.publish)
        self.assertEqual(before, self.target.stat().st_ino)
        self.assertEqual(self.calls, 1)
        self.target.write_bytes(b"changed")
        with self.assertRaises(ValueError):
            intake.send(io.BytesIO(self.data), ".flac", self.receiver, self.publish)
        self.assertEqual(self.target.read_bytes(), b"changed")
        self.assertEqual(self.calls, 1)

    def test_invalid_copies_never_publish(self):
        for data, ext in [(b"", ".flac"), (b"#!", ".wav"), (self.data, "../bad")]:
            with self.assertRaises(ValueError):
                intake.send(io.BytesIO(data), ext, self.receiver, self.publish)
        self.assertEqual(self.calls, 0)
        self.assertFalse(self.target.exists())
