import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

from tools import transfer, watch
from tests.test_transfer import fixture, CLI


class WatchTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.music = self.root / "music"
        self.music.mkdir()
        self.dest = self.root / "received"
        self.state = self.root / "state"
        self.verify = Mock()
        self.publish = Mock()
        self.receiver = CLI + ["receive", str(self.dest)]

    def cycle(self):
        return watch.cycle(self.music, self.state, self.verify, self.receiver,
                           self.publish, batch_size=2)

    def test_quiet_partial_add_conflict_sidecar_and_disconnection(self):
        track = fixture(self.music / "A" / "1.flac", b"fLaCfixture")
        fixture(self.music / "A" / "wait.mp3", age=0)
        fixture(self.music / "A" / "other.lrc")
        fixture(self.music / "B" / "bad.flac", b"bad")
        (self.music / "redirect").symlink_to(self.root)
        result = self.cycle()
        self.assertEqual([result[k] for k in ("copied","deferred","rejected")], [1,1,1])
        self.assertEqual(self.cycle()["unchanged"], 1)
        self.publish.assert_called_once()
        fixture(self.music / "A" / "1.lrc")
        self.assertEqual(self.cycle()["copied"], 1)
        fixture(track, b"fLaCother")
        self.assertEqual(self.cycle()["conflicts"], 1)
        track.unlink()
        self.cycle()
        self.assertEqual((self.dest / "A/1.flac").read_bytes(), b"fLaCfixture")
        self.verify.side_effect = RuntimeError()
        with self.assertRaises(RuntimeError):
            self.cycle()

    def test_sidecars_require_confirmed_track(self):
        track = fixture(self.music / "song.flac", b"bad")
        fixture(self.music / "song.lrc")
        fixture(self.music / "cover.jpg", bytes.fromhex("ffd8ff") + b"fixture")
        result = self.cycle()
        self.assertEqual((result["deferred"], result["rejected"]), (2, 1))
        self.publish.assert_not_called()
        fixture(self.dest / "song.flac", b"fLaCprior")
        fixture(track, b"fLaCreplacement")
        result = self.cycle()
        self.assertEqual((result["conflicts"], result["deferred"]), (1, 2))
        self.assertEqual(list(self.dest.iterdir()), [self.dest / "song.flac"])
        fixture(track, b"fLaCprior")
        result = self.cycle()
        self.assertEqual((result["skipped"],result["copied"]), (1, 2))
        self.assertEqual(self.cycle()["unchanged"], 3)

    def test_pending_recording_holds_folder_sidecars_until_verified(self):
        fixture(self.music / "stable.flac", b"fLaCstable")
        pending = fixture(self.music / "new.flac", b"fLaCnew", age=0)
        fixture(self.dest / "new.flac", b"fLaCold")
        fixture(self.music / "cover.jpg", bytes.fromhex("ffd8ff") + b"fixture")
        fixture(self.music / "disc.cue")
        first = self.cycle()
        self.assertEqual((first["copied"], first["deferred"]), (1, 3))
        fixture(pending, b"fLaCnew")
        second = self.cycle()
        self.assertEqual((second["conflicts"], second["deferred"]), (1, 2))
        self.assertFalse((self.dest / "disc.cue").exists())
        self.assertFalse((self.dest / "cover.jpg").exists())

    def test_resume_after_lost_publication(self):
        fixture(self.music / "1.mp3")
        self.publish.side_effect = RuntimeError()
        with self.assertRaises(RuntimeError):
            self.cycle()
        self.publish.side_effect = None
        result = self.cycle()
        self.assertEqual((result["published"],result["skipped"]), (1,1))
        self.assertEqual(self.cycle()["unchanged"], 1)

    def test_batch_budget_is_not_a_library_limit(self):
        for i in range(9):
            fixture(self.music / str(i) / "1.mp3")
        with patch.object(transfer, "MAX_ENTRIES", 3):
            self.assertEqual(self.cycle()["published"], 9)
        self.assertEqual(self.publish.call_count, 5)

    def test_deny_insecure_checkpoint(self):
        self.state.mkdir()
        os.chmod(self.state, 0o755)
        with self.assertRaises(transfer.Invalid):
            self.cycle()
