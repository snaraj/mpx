"""Offline failure checks. The full CLI rehearsal uses the real demo in integration."""
import base64
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from tests.test_recovery import COVER, ID, MEDIA
from tools import rehearse as r


class RehearsalTests(unittest.TestCase):
    def setUp(self):
        self.digest = r.recovery.sha(MEDIA)
        self.cover = r.recovery.sha(COVER)
        self.audio = {self.digest: (MEDIA, self.cover, "audio/flac")}
        self.art = {self.cover: COVER}
        self.row = dict(id=ID, size=len(MEDIA), sha256=self.digest, cover=self.cover,
                        mime="audio/flac", version="1" * 64)
        self.tags = {"title": ["Source"], r.FIELD: r.VALUES}
        self.reads = []
        self.corrupt = False

    def reply(self, player, op, **args):
        if op == "search":
            return dict(items=[self.row], next=None)
        if op == "detail":
            return dict(self.row, tags=self.tags, edited_fields=[r.FIELD])
        if op == "cover":
            self.assertEqual(args["hash"], self.cover)
            return dict(mime="image/jpeg", data=base64.b64encode(COVER))
        self.assertEqual(op, "read")
        self.assertEqual((args["track"], args["sha256"]), (ID, self.row["sha256"]))
        start, count = args["offset"], args["count"]
        self.assertEqual(start, sum(self.reads))
        self.assertTrue(0 < count <= r.demo.CHUNK)
        self.reads.append(count)
        chunk = MEDIA[start:start + count]
        if self.corrupt and start + count == len(MEDIA):
            chunk = chunk[:-1] + bytes([chunk[-1] ^ 1])
        return dict(self.row, data=base64.b64encode(chunk))

    def test_full_read_and_rebound_version(self):
        with patch.object(r, "call", self.reply):
            original = r.catalog(None, self.audio, self.art)
            self.assertGreater(len(self.reads), 1)
            self.assertEqual(sum(self.reads), len(MEDIA))
            self.reads.clear()
            self.row["version"] = "2" * 64
            self.assertEqual(r.catalog(None, self.audio, self.art), original)
            self.assertEqual(sum(self.reads), len(MEDIA))
            self.assertEqual(original[0]["tags"], self.tags)

    def test_bad_last_byte_even_with_matching_header(self):
        self.corrupt = True
        with patch.object(r, "call", self.reply), self.assertRaisesRegex(r.demo.Failure, "range"):
            r.catalog(None, self.audio, self.art)
        self.assertEqual(sum(self.reads), len(MEDIA))

    def test_wrong_digest_even_with_correct_bytes(self):
        self.row["sha256"] = "0" * 64
        with patch.object(r, "call", self.reply), self.assertRaisesRegex(r.demo.Failure, "checksum"):
            r.verify_media(None, self.row, MEDIA)

    def test_overlay_and_catalog_cannot_silently_disappear(self):
        self.tags.pop(r.FIELD)
        with patch.object(r, "call", self.reply), self.assertRaisesRegex(r.demo.Failure, "overlay"):
            r.catalog(None, self.audio, self.art)
        with patch.object(r, "call", return_value=dict(items=[self.row, self.row], next=None)):
            with self.assertRaisesRegex(r.demo.Failure, "duplicated"):
                r.catalog(None, self.audio, self.art)

    def test_lost_duplicates_revision_cursor_or_lease(self):
        playlist = dict(id="saved", rev=1, tracks=[ID, ID])
        room = dict(playing=False, owner=None, occurrence=2, queue=[ID, ID], position_ms=4200)
        for changed in (dict(playlist, rev=0), dict(playlist, tracks=[ID])):
            with patch.object(r, "call", return_value={"lists": [changed]}):
                with self.assertRaisesRegex(r.demo.Failure, "playlist"):
                    r.verify_state(None, playlist, room)
        for field, value in (("queue", [ID]), ("owner", "old"), ("playing", True),
                             ("occurrence", 1), ("position_ms", 0)):
            replies = [{"lists": [playlist]}, dict(room, **{field: value})]
            with self.subTest(field=field), patch.object(r, "call", side_effect=replies):
                with self.assertRaisesRegex(r.demo.Failure, "room"):
                    r.verify_state(None, playlist, room)

    def test_executable_snapshot_survives_replacement(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            source = root / "original"
            source.write_bytes(b"original")
            dest = r.stage_binary(source, root / "staged")
            source.write_bytes(b"replaced")
            self.assertEqual(dest.read_bytes(), b"original")
            self.assertEqual(dest.stat().st_mode & 0o777, 0o500)

    def test_refuse_untrusted_paths_before_launch(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(r, "identify") as launch:
            work = Path(tmp).resolve()
            with self.assertRaises(r.demo.Failure):
                r.rehearse(work / "binary", work / "other", None, work)
            launch.assert_not_called()
            binary = work / "binary"
            binary.touch(mode=0o700)
            linked = work / "linked"
            linked.symlink_to(binary)
            with self.assertRaises(ValueError):
                r.executable(linked, work / "demo")
            with self.assertRaisesRegex(r.demo.Failure, "inside demo"):
                r.executable(binary, work)
            binary.chmod(0o722)
            with self.assertRaisesRegex(r.demo.Failure, "unsafe"):
                r.executable(binary, work / "demo")

    def test_failure_reports_phase_without_child_data(self):
        with self.assertRaises(r.demo.Failure) as failure:
            with r.phase("previous restored readback"):
                raise ValueError("untrusted child output")
        self.assertEqual(str(failure.exception), "previous restored readback")


if __name__ == "__main__":
    unittest.main()
