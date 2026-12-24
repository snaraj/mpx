"""Offline recovery using synthetic MPX records and opaque, non-audio fixture bytes."""
from contextlib import redirect_stdout
import fcntl
from io import BytesIO, StringIO
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
if __name__ == "__main__":
    sys.path.insert(0, str(ROOT))

from tools import recovery as r

VERSION = "0.1.0"
ID = "a" * 32
ABSENT = "b" * 32
TRACK = "Disc/Example.flac"
MEDIA = b"opaque test bytes\0\n" * 60000
COVER = b"\xff\xd8\xfftest"
LIST = "playlists-v1/lists.json"


def scratch():
    base = ROOT / ".local"
    base.mkdir(mode=0o700, exist_ok=True)
    if base.is_symlink():
        raise ValueError("Unexpected scratch location")
    return tempfile.TemporaryDirectory(dir=base)


def put(path, data):
    with r.output(path) as out:
        out.write(data)


def fixture(root):
    state, media = root / "state", root / "source"
    for directory in (state, media, state / "art", state / "verified", state / "playlists-v1",
                      state / "organize.lock", media / "Disc", media / "empty"):
        directory.mkdir(mode=0o700)
    put(media / TRACK, MEDIA)
    put(media / "Disc/cover.jpg", COVER)
    put(media / "Disc/Example.lrc", b"fixture")
    put(state / "art" / r.sha(COVER), COVER)
    put(state / "verified" / ("c" * 64), b"not a trusted checksum")
    put(state / "room.lock", b"")
    put(state / r.MARKER, b"MPXBOOT1\n" + b"a" * 32 + b"\n" + (b"f" * 64 + b"\n") * 3)
    put(state / "room.json", r.encode(dict(rev=8, queue=[ID, ABSENT, ID], track=ID, playing=True,
                                          owner="fixture", occurrence=7, playlist=True, heartbeat=22.5,
                                          position_ms=4200, position_seq=3, seek_rev=6)))
    put(state / LIST, r.encode([dict(id="saved", name="Saved", rev=5, tracks=[ID, ABSENT, ID])]))
    overlay = f'MPXORG01 {"a"*32}\ngenre\t["Edited"]\t{ID} {ABSENT}\n'.encode()
    put(state / "organize.mpx", r.sha(overlay).encode() + b"\n" + overlay)
    sig = r.signature((media / TRACK).stat())
    header = dict(root=str(media), identity=r.identity(media.stat()))
    row = dict(path=TRACK, sig=sig, folder=r.signature((media / "Disc/cover.jpg").stat()),
               tags={"genre": ["Original"]}, words="example", embedded=False,
               data=dict(id=ID, seq=5, version=r.sha((ID + sig).encode()), sha256="", size=len(MEDIA),
                         mime="audio/flac", artist="Artist", album_artist="Artist", release="e" * 32,
                         album="Test", title="Example", year="", edition="", disc_no=1, track_no=1,
                         cover=r.sha(COVER), audio={}))
    tombstone = dict(id=ABSENT, seq=2, path=r.sha(b"absent"))
    one = (1).to_bytes(8, "little")
    put(state / "library.mpx", r.INDEX + r.framed(header) + one + r.framed(row) + one + r.framed(tombstone))
    return state, media


def rewrite_row(raw, change):
    # Preserve header, counts and tombstones. Recompute the frame checksum
    # so the reader must reject the row on its contents alone.
    stream = BytesIO(raw)
    stream.read(len(r.INDEX))
    r.frame(stream)
    stream.read(8)
    start = stream.tell()
    row = r.frame(stream)
    change(row)
    return raw[:start] + r.framed(row) + stream.read()


class RecoveryTests(unittest.TestCase):
    def setUp(self):
        tmp = scratch()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.state, self.media = fixture(self.root)
        self.backup = self.root / "backup"
        self.dest = self.root / "restore"

    def save(self):
        return r.backup(self.state, self.media, self.backup, VERSION, quiesced=True)

    def test_round_trip_and_second_backup(self):
        source = (self.state / "library.mpx").read_bytes()
        digest = self.save()
        r.restore(self.backup, digest, VERSION, self.dest)
        r.check(self.backup, digest, VERSION, self.dest)
        state = self.dest / "catalog"
        media = self.dest / "media"
        self.assertEqual((self.state / "library.mpx").read_bytes(), source)
        self.assertEqual((media / TRACK).read_bytes(), MEDIA)
        self.assertTrue((media / "empty").is_dir())
        self.assertEqual((media / "Disc/Example.lrc").read_bytes(), b"fixture")
        self.assertFalse((state / "verified").exists())
        self.assertFalse((state / "room.lock").exists())
        for key in (LIST, "organize.mpx", r.MARKER, "art/" + r.sha(COVER)):
            self.assertEqual((state / key).read_bytes(), (self.state / key).read_bytes())
            self.assertEqual(stat.S_IMODE((state / key).stat().st_mode), 0o600)
        self.assertEqual(stat.S_IMODE((state / "playlists-v1").stat().st_mode), 0o700)
        self.assertEqual(json.loads((state / "room.json").read_bytes()),
                         dict(rev=9, queue=[ID, ABSENT, ID], track=ID, owner=None, playing=False,
                              occurrence=7, playlist=True, position_ms=4200, position_seq=3, seek_rev=6))
        with (state / "library.mpx").open("rb") as stream:
            self.assertEqual(stream.read(8), b"MPXIDX02")
            self.assertEqual(r.frame(stream), dict(root=str(media), identity=r.identity(media.stat())))
            self.assertEqual(int.from_bytes(stream.read(8), "little"), 1)
            row = r.frame(stream)
            self.assertEqual(row["sig"], r.signature((media / TRACK).stat()))
            self.assertEqual(row["folder"], r.signature((media / "Disc/cover.jpg").stat()))
            self.assertEqual(row["data"]["version"], r.sha((ID + row["sig"]).encode()))
            self.assertEqual(row["data"]["sha256"], r.sha(MEDIA))
            self.assertEqual((row["data"]["id"], row["data"]["seq"]), (ID, 5))
            self.assertEqual(int.from_bytes(stream.read(8), "little"), 1)
            self.assertEqual(r.frame(stream)["id"], ABSENT)
        r.backup(state, media, self.root / "again", VERSION, quiesced=True)

    def test_cli_and_private_output(self):
        out = StringIO()
        with redirect_stdout(out):
            r.main(["backup", "--quiesced", "--catalog", str(self.state), "--media", str(self.media),
                    "--output", str(self.backup), "--version", VERSION])
            digest = out.getvalue().strip()
            args = ["--backup", str(self.backup), "--sha256", digest, "--version", VERSION]
            r.main(["verify", *args])
            r.main(["restore", *args, "--output", str(self.dest)])
            r.main(["check", *args, "--restored", str(self.dest)])
        self.assertRegex(digest, "^[a-f0-9]{64}$")
        self.assertNotIn(str(self.root), out.getvalue())

    def test_unapproved_version_digest_missing_extra_and_corrupt_content(self):
        digest = self.save()
        for checksum, version in [(digest, "0.1.1"), ("0" * 64, VERSION)]:
            with self.assertRaises(ValueError):
                r.verified(self.backup, checksum, version)
        for name in ["catalog/library.mpx", "catalog/room.json", "catalog/organize.mpx",
                     "catalog/" + LIST, "media/" + TRACK, "manifest.json"]:
            path = self.backup / name
            original = path.read_bytes()
            with self.subTest(file=name), self.assertRaises(ValueError):
                path.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
                r.verified(self.backup, digest, VERSION)
            path.write_bytes(original)
        put(self.backup / "media/extra", b"extra")
        with self.assertRaises(ValueError):
            r.verified(self.backup, digest, VERSION)
        (self.backup / "media/extra").unlink()
        (self.backup / "catalog" / LIST).unlink()
        with self.assertRaises(ValueError):
            r.verified(self.backup, digest, VERSION)

    def test_no_overwrite_or_overlapping_roots(self):
        with self.assertRaises(ValueError):
            r.backup(self.state, self.media, self.media / "new", VERSION, quiesced=True)
        digest = self.save()
        with self.assertRaises(FileExistsError):
            self.save()
        with self.assertRaises(ValueError):
            r.restore(self.backup, digest, VERSION, self.backup / "new")
        self.dest.mkdir()
        put(self.dest / "keep", b"untouched")
        with self.assertRaises(FileExistsError):
            r.restore(self.backup, digest, VERSION, self.dest)
        self.assertEqual((self.dest / "keep").read_bytes(), b"untouched")

    def test_lock_and_bootstrap_exclusion(self):
        with self.assertRaises(ValueError):
            r.backup(self.state, self.media, self.backup, VERSION, quiesced=False)
        for target in (self.state, self.state / "art", self.state / "playlists-v1", self.state / "organize.lock"):
            with r.directory(target) as fd, self.assertRaises(BlockingIOError):
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                self.save()
        put(self.state / ".mpx-bootstrap", b"pending")
        with self.assertRaises(ValueError):
            self.save()

    def test_unsafe_playlist_or_media_entries(self):
        for index, mode in enumerate(("mode", "link", "hardlink", "directory", "fifo", "media-link")):
            path = self.state / LIST
            with self.subTest(mode=mode), self.assertRaises((ValueError, OSError)):
                if mode == "mode":
                    path.chmod(0o640)
                elif mode == "link":
                    path.symlink_to(self.state / "room.json")
                elif mode == "hardlink":
                    os.link(self.state / "room.json", path)
                elif mode == "directory":
                    path.mkdir()
                elif mode == "fifo":
                    os.mkfifo(path)
                else:
                    (self.media / "link").symlink_to(self.state)
                r.backup(self.state, self.media, self.root / f"rejected-{index}", VERSION, quiesced=True)
            if path.is_dir():
                path.rmdir()
            elif mode != "media-link":
                path.unlink()

    def test_content_checks_before_sealing(self):
        for index, (name, data) in enumerate([
                ("organize.mpx", b"x\nMPXORG01 bad"), ("library.mpx", b"MPXIDX03"),
                ("library.mpx", (self.state / "library.mpx").read_bytes()[:-1]),
                ("room.json", b'{"rev":1,"rev":2}'), (LIST, b'[{"id":"wrong"}]'),
                (r.MARKER, b"bad"), ("art/" + r.sha(COVER), b"damaged")]):
            path = self.state / name
            old = path.read_bytes()
            output = self.root / f"invalid-{index}"
            with self.subTest(name=name), self.assertRaises(ValueError):
                path.write_bytes(data)
                r.backup(self.state, self.media, output, VERSION, quiesced=True)
            self.assertFalse((output / "manifest.json").exists())
            path.write_bytes(old)

    def test_recomputed_catalog_frames_require_native_fields_before_sealing(self):
        path = self.state / "library.mpx"
        original = path.read_bytes()
        summary = ("id", "seq", "size", "version", "sha256", "title", "artist", "album_artist",
                   "album", "year", "edition", "release", "mime", "audio", "disc_no", "track_no", "cover")
        for field in (*summary, "tags", "words", "folder", "path", "sig"):
            for missing in (True, False):
                def change(row):
                    container = row["data"] if field in summary else row
                    if missing:
                        del container[field]
                    else:
                        container[field] = False
                path.write_bytes(rewrite_row(original, change))
                output = self.root / f"bad-{field}-{missing}"
                with self.subTest(field=field, missing=missing), self.assertRaisesRegex(ValueError, "metadata"):
                    r.backup(self.state, self.media, output, VERSION, quiesced=True)
                self.assertFalse((output / "manifest.json").exists())

    def test_recomputed_manifest_cannot_restore_missing_title(self):
        self.save()
        path = self.backup / "catalog/library.mpx"
        raw = rewrite_row(path.read_bytes(), lambda row: row["data"].pop("title"))
        path.write_bytes(raw)
        manifest = self.backup / "manifest.json"
        inventory = json.loads(manifest.read_bytes())
        inventory["catalog"]["library.mpx"] = [len(raw), r.sha(raw)]
        manifest.write_bytes(r.encode(inventory))
        digest = r.sha(manifest.read_bytes())
        with self.assertRaisesRegex(ValueError, "metadata"):
            r.verified(self.backup, digest, VERSION)
        with self.assertRaisesRegex(ValueError, "metadata"):
            r.restore(self.backup, digest, VERSION, self.dest)
        self.assertFalse((self.dest / "catalog/library.mpx").exists())

    def test_native_json_frame_limits(self):
        nested = []
        for _ in range(62):
            nested = [nested]
        for valid, invalid in ((nested, [nested]), ([0] * 262142, [0] * 262143)):
            r.frame(BytesIO(r.framed({"value": valid})))
            with self.assertRaisesRegex(ValueError, "JSON budget"):
                r.frame(BytesIO(r.framed({"value": invalid})))

    def test_recomputed_checksum_does_not_authorize_invalid_edit_fields(self):
        overlay = self.state / "organize.mpx"
        body = overlay.read_bytes().split(b"\n", 1)[1]
        for index, key in enumerate((b"version", b"Album", b"albumartist", b"bad__field", b"lyrics")):
            changed = body.replace(b"genre", key)
            overlay.write_bytes(r.sha(changed).encode() + b"\n" + changed)
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "overlay field"):
                r.backup(self.state, self.media, self.root / f"bad-edit-{index}", VERSION, quiesced=True)

    def test_mutation_and_restore_drift(self):
        digest = self.save()
        r.restore(self.backup, digest, VERSION, self.dest)
        (self.dest / "catalog" / LIST).write_bytes(b"[]")
        with self.assertRaises(ValueError):
            r.check(self.backup, digest, VERSION, self.dest)
        (self.media / TRACK).write_bytes(b"replaced")
        with self.assertRaises(ValueError):
            r.backup(self.state, self.media, self.root / "later", VERSION, quiesced=True)

    def test_interrupted_restore_remains_blocked(self):
        digest = self.save()
        with patch.object(r, "compare", side_effect=ValueError), self.assertRaises(ValueError):
            r.restore(self.backup, digest, VERSION, self.dest)
        self.assertTrue((self.dest / "catalog/.mpx-bootstrap").exists())
        with self.assertRaises(ValueError):
            r.check(self.backup, digest, VERSION, self.dest)
        with self.assertRaises(FileExistsError):
            r.restore(self.backup, digest, VERSION, self.dest)

    def test_wrong_version_and_linked_backup_never_publish_an_index(self):
        digest = self.save()
        with self.assertRaises(ValueError):
            r.restore(self.backup, digest, "0.2.0", self.dest)
        self.assertFalse(self.dest.exists())
        folder = self.backup / "catalog/playlists-v1"
        folder.rename(self.root / "real-lists")
        folder.symlink_to(self.root / "real-lists", target_is_directory=True)
        with self.assertRaises((OSError, ValueError)):
            r.restore(self.backup, digest, VERSION, self.dest)
        self.assertFalse((self.dest / "catalog/library.mpx").exists())

    def test_pending_cursor_and_duplicate_playlist_rejected(self):
        path = self.state / "room.json"
        room = json.loads(path.read_bytes())
        del room["position_seq"]
        path.write_bytes(r.encode(room))
        with self.assertRaisesRegex(ValueError, "playback position"):
            self.save()
        room["position_seq"] = 3
        path.write_bytes(r.encode(room))
        lists = self.state / LIST
        lists.write_bytes(r.encode(json.loads(lists.read_bytes()) * 2))
        with self.assertRaisesRegex(ValueError, "playlist"):
            r.backup(self.state, self.media, self.root / "duplicate", VERSION, quiesced=True)

    def test_state_mutation_and_untrusted_header_detected(self):
        real = r.catalog
        def change(*args, **kwargs):
            (self.state / LIST).write_bytes(b"[]")
            return real(*args, **kwargs)
        with patch.object(r, "catalog", side_effect=change), self.assertRaisesRegex(ValueError, "Source changed"):
            self.save()
        self.assertFalse((self.backup / "manifest.json").exists())
        with self.assertRaisesRegex(ValueError, "bound to different media"):
            r.backup(self.state, self.media, self.root / "wrong", VERSION, quiesced=True,
                     recorded_root=self.root / "different")

    def test_mounted_layout_and_optional_state(self):
        # Bind-mount aliases can have a different path with the same root identity.
        previous = self.media
        mounted = self.state / "media"
        previous.rename(mounted)
        (self.state / LIST).unlink()
        (self.state / "playlists-v1").rmdir()
        (self.state / "organize.mpx").unlink()
        digest = r.backup(self.state, mounted, self.backup, VERSION, quiesced=True, recorded_root=previous)
        r.restore(self.backup, digest, VERSION, self.dest)
        self.assertFalse((self.dest / "catalog/playlists-v1").exists())
        self.assertEqual((self.dest / "media" / TRACK).read_bytes(), MEDIA)

    @unittest.skipUnless(os.environ.get("MPX_TEST_BINARY") == str(ROOT / "mpx-player"),
                         "requires the trusted native binary from tools/check.py")
    def test_native_reader_accepts_rebound_catalog(self):
        # Only the gate's own freshly compiled player, never a file from the backup.
        binary = ROOT / "mpx-player"
        self.assertFalse(binary.is_symlink())
        digest = self.save()
        r.restore(self.backup, digest, VERSION, self.dest)
        requests = [dict(op="search", query="example"), dict(op="state"),
                    dict(op="playlists", action="list"), dict(op="detail", track=ID),
                    dict(op="read", track=ID, offset=0, count=3, sha256=r.sha(MEDIA))]
        response = subprocess.run([binary, "serve", self.dest / "catalog"], cwd=self.root, check=True,
                                  input=b"".join(r.encode(item) + b"\n" for item in requests),
                                  capture_output=True, timeout=15)
        page, room, lists, detail, audio = [json.loads(line)["result"] for line in response.stdout.splitlines()]
        self.assertEqual([item["id"] for item in page["items"]], [ID])
        self.assertEqual(room["queue"], [ID, ABSENT, ID])
        self.assertEqual(lists["lists"][0]["tracks"], room["queue"])
        self.assertEqual(detail["tags"]["genre"], ["Edited"])
        self.assertEqual(audio["data"], "b3Bh")

        # Compare rejection against the same reader on this isolated copy.
        index = self.dest / "catalog/library.mpx"
        index.write_bytes(rewrite_row(index.read_bytes(), lambda row: row["data"].pop("title")))
        rejected = subprocess.run([binary, "serve", index.parent], cwd=self.root, input=b"",
                                  capture_output=True, timeout=15)
        self.assertEqual(rejected.returncode, 1)
        self.assertEqual(json.loads(rejected.stderr)["error"], "invalid")

    def test_directory_sync_error_cannot_report_success(self):
        with patch.object(r, "sync", side_effect=OSError), self.assertRaises(OSError):
            self.save()
        self.assertFalse((self.backup / "manifest.json").exists())


if __name__ == "__main__":
    unittest.main()
