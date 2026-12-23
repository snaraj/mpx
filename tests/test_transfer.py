"""Black-box transfer tests. All media and both endpoints are temporary."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest


TOOL = Path(__file__).resolve().parents[1] / "tools" / "transfer.py"
CLI = [sys.executable, "-B", str(TOOL)]


def frame(value):
    return json.dumps(value).encode() + b"\n"


def header(parts, data):
    return frame([parts, len(data), hashlib.sha256(data).hexdigest()])


def fixture(path, data=b"synthetic", age=180):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    then = time.time() - age
    os.utime(path, (then, then))
    return path


def snapshot(root):
    return {p.relative_to(root): (p.read_bytes(), p.stat().st_mode, p.stat().st_mtime_ns)
            for p in root.rglob("*") if p.is_file()}


class TransferTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.base = Path(temporary.name).resolve()
        self.source = self.base / "private library"
        self.source.mkdir()
        self.dest = self.base / "private receiver"
        self.dest.mkdir()
        self.peer = CLI + ["receive", str(self.dest)]

    def invoke(self, *options, copy=False, rc=0):
        args = CLI + [str(self.source), *options]
        if copy:
            args.extend(["--copy", "--", *self.peer])
        result = subprocess.run(args, capture_output=True, timeout=12)
        self.assertEqual(result.returncode, rc, (result.stdout, result.stderr))
        self.assertEqual(result.stderr, b"")
        self.assertNotIn(b"private", result.stdout)
        return json.loads(result.stdout)

    def test_incremental_integrity_and_equal_size_conflict(self):
        album = self.source / "Björk's private recordings"
        fixture(album / "01.flac", bytes(range(256)) * 3000)
        fixture(album / "02.flac", b"123456")
        fixture(album / "Cover.JPG")
        fixture(album / "02.lrc")
        fixture(album / "Album.cue")
        original = snapshot(self.source)
        preview = self.invoke()
        self.assertEqual((preview["tracks"], preview["sidecars"]), (2, 3))
        self.assertEqual(preview["copied"], 0)
        self.assertFalse(list(self.dest.iterdir()))
        first = self.invoke(copy=True)
        self.assertEqual(first["copied"], 5)
        self.assertEqual(first["copied_bytes"], preview["selected_bytes"])
        for path, (data, _, _) in original.items():
            self.assertEqual((self.dest / path).read_bytes(), data)
        unchanged = snapshot(self.dest)
        second = self.invoke(copy=True)
        self.assertEqual((second["skipped"], second["copied_bytes"]), (5, 0))
        self.assertEqual(snapshot(self.dest), unchanged)
        conflict = self.dest / album.name / "02.flac"
        conflict.write_bytes(b"654321")
        fixture(self.dest / "unrelated.mp3")
        third = self.invoke(copy=True, rc=1)
        self.assertEqual((third["conflicts"], third["skipped"]), (1, 4))
        self.assertEqual(conflict.read_bytes(), b"654321")
        self.assertTrue((self.dest / "unrelated.mp3").exists())
        self.assertEqual(snapshot(self.source), original)
        fixture(self.source / "new.ogg")
        self.assertEqual(self.invoke(copy=True, rc=1)["copied"], 1)

    def test_format_sample_and_sidecars(self):
        for name in ("a/1.flac", "a/2.flac", "a/1.lrc", "a/2.lrc", "a/folder.png",
                     "b/3.mp3", "b/album.cue", "c/4.mp3", "c/cover.jpg", "loose.jpg"):
            fixture(self.source / name)
        report = self.invoke("--max-tracks", "2", copy=True)
        self.assertEqual((report["tracks"], report["sidecars"]), (2, 3))
        self.assertEqual({str(p) for p in snapshot(self.dest)},
                         {"a/1.flac", "a/1.lrc", "a/folder.png", "b/3.mp3", "b/album.cue"})
        self.assertEqual(self.invoke("--max-tracks", "2", copy=True)["skipped"], 5)

    def test_source_filters(self):
        fixture(self.source / "track.m4a")
        fixture(self.source / "busy.mp3", age=0)
        fixture(self.source / "empty.aac", b"")
        for name in ("foo.part.flac", ".hidden.flac", "bad.exe", "x.exe.mp3",
                     "bad\nname.mp3", "CON.mp3", "no.html", "cover.svg", "-bad.wav"):
            fixture(self.source / name)
        fixture(self.source / "program.wav").chmod(0o755)
        fixture(self.source / "script.wav", b"#!/bin/sh")
        fixture(self.source / "disguised.flac", b"\x7fELF")
        outside = fixture(self.base / "outside" / "track.flac")
        (self.source / "file.wav").symlink_to(outside)
        (self.source / "folder").symlink_to(outside.parent)
        os.link(outside, self.source / "link.flac")
        os.mkfifo(self.source / "pipe.mp3")
        report = self.invoke(copy=True)
        self.assertEqual(report["deferred"], 2)
        self.assertEqual(list(self.dest.iterdir()), [self.dest / "track.m4a"])

    def test_sample_spans_single_format_and_literal_names(self):
        for album in ("A", "B", "Z"):
            fixture(self.source / album / "Track $(example) & 1.flac")
        self.invoke("--max-tracks", "2", copy=True)
        self.assertEqual(sorted(p.name for p in self.dest.iterdir()), ["A", "Z"])

    def test_retry_after_download_settles(self):
        path = fixture(self.source / "new.mp3", age=0)
        self.assertEqual(self.invoke(copy=True)["deferred"], 1)
        self.assertFalse(list(self.dest.iterdir()))
        fixture(path, b"complete")
        self.assertEqual(self.invoke(copy=True)["copied"], 1)
        self.assertEqual((self.dest / path.name).read_bytes(), b"complete")

    def test_source_and_destination_root_symlinks(self):
        fixture(self.source / "song.wav")
        alias = self.base / "alias"
        alias.symlink_to(self.source)
        result = subprocess.run(CLI + [str(alias)], capture_output=True, timeout=8)
        self.assertEqual(result.returncode, 1)
        self.peer[-1] = str(alias / "new")
        self.assertEqual(self.invoke(copy=True, rc=1)["errors"], 1)
        self.assertFalse((self.source / "new").exists())

    def test_destination_symlink_conflicts(self):
        outside = fixture(self.base / "outside" / "song.wav")
        fixture(self.source / "song.wav")
        (self.dest / "song.wav").symlink_to(outside)
        self.assertEqual(self.invoke(copy=True, rc=1)["conflicts"], 1)
        fixture(self.source / "disc" / "next.wav")
        (self.dest / "disc").symlink_to(outside.parent)
        self.assertEqual(self.invoke(copy=True, rc=1)["errors"], 1)
        self.assertFalse((outside.parent / "next.wav").exists())
        self.assertEqual(outside.read_bytes(), b"synthetic")

    def reject(self, payload):
        result = subprocess.run(self.peer, input=payload, capture_output=True, timeout=8)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stderr, b"")
        self.assertFalse(list(self.dest.iterdir()))

    def test_receiver_validates_untrusted_offers(self):
        for parts in ([], [""], ["..", "escape.wav"], ["a/b.wav"], [".", "a.wav"],
                      ["/bad.mp3"], ["a\\bad.wav"], ["D:stream.mp3"], ["bad.exe"],
                      ["evil\x00.wav"], ["\u202e.mp3"], ["secret.lnk.flac"], ["a.wav "],
                      ["-bad.wav"], ["bad\n.mp3"], ["private", 3], ["x.js", "a.wav"]):
            with self.subTest(parts=parts):
                self.reject(header(parts, b"x"))
        self.reject(b"x" * 33000)
        self.reject(frame([["a.wav"], -1, "0" * 64]))
        self.reject(frame([["a.wav"], 10, "incorrect"]))
        self.assertFalse((self.base / "escape.wav").exists())

    def test_receiver_discards_unverified_and_disconnected_stages(self):
        data = b"real bytes"
        request = header(["private.wav"], data)
        self.reject(request + data[:2])
        self.reject(request + data)
        self.reject(request + data + frame("stop"))
        self.reject(request + b"X" * len(data) + frame("commit"))
        self.reject(header(["private.wav"], b"MZabc") + b"MZabc" + frame("commit"))

    def test_no_clobber_if_peer_creates_target_during_copy(self):
        with subprocess.Popen(self.peer, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as peer:
            data = b"source"
            peer.stdin.write(header(["song.wav"], data))
            peer.stdin.flush()
            self.assertEqual(json.loads(peer.stdout.readline()), "send")
            target = fixture(self.dest / "song.wav", b"winner")
            out, err = peer.communicate(data + frame("commit") + frame("done"), timeout=8)
            self.assertEqual((peer.returncode, err), (0, b""))
            self.assertEqual(out, frame("conflicts") + frame("done"))
            self.assertEqual(target.read_bytes(), b"winner")
            self.assertEqual(list(self.dest.iterdir()), [target])

    def test_sender_withholds_commit_on_source_change(self):
        path = fixture(self.source / "private.flac", b"first")
        peer = """
import sys
sys.stdin.buffer.readline()
with open(sys.argv[1], 'wb') as f:
    f.write(b'other')
print('"send"', flush=True)
data = sys.stdin.buffer.read()
if b'commit' in data:
    open(sys.argv[2], 'wb').close()
"""
        mark = self.base / "unexpected"
        self.peer = [sys.executable, "-B", "-c", peer, str(path), str(mark)]
        self.assertEqual(self.invoke(copy=True, rc=1)["errors"], 1)
        self.assertFalse(mark.exists())
        self.assertEqual(path.read_bytes(), b"other")

    def test_unchanged_sends_header_only_and_preserves_argv(self):
        fixture(self.source / "private.flac", b"never sent")
        peer = """
import json, sys
assert sys.argv[1:] == ["one argument", "--", "$unexpanded"]
parts, size, sha = json.loads(sys.stdin.buffer.readline())
assert parts == ["private.flac"] and size == 10
print('"skipped"', flush=True)
assert json.loads(sys.stdin.buffer.readline()) == "done"
print('"done"', flush=True)
"""
        self.peer = [sys.executable, "-B", "-c", peer, "one argument", "--", "$unexpanded"]
        result = self.invoke(copy=True)
        self.assertEqual((result["skipped"], result["copied_bytes"]), (1, 0))

    def test_destination_created_and_private(self):
        fixture(self.source / "one.flac")
        new = self.dest / "new folder"
        self.peer[-1] = str(new)
        self.assertEqual(self.invoke(copy=True)["copied"], 1)
        self.assertEqual(new.stat().st_mode & 0o077, 0)
        self.assertEqual((new / "one.flac").stat().st_mode & 0o177, 0)

    def test_replaced_parent_during_copy_aborts(self):
        moved = self.base / "moved"
        outside = self.base / "outside"
        outside.mkdir()
        with subprocess.Popen(self.peer, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as peer:
            data = b"bytes"
            peer.stdin.write(header(["album", "song.flac"], data))
            peer.stdin.flush()
            self.assertEqual(json.loads(peer.stdout.readline()), "send")
            (self.dest / "album").rename(moved)
            (self.dest / "album").symlink_to(outside)
            _, err = peer.communicate(data + frame("commit"), timeout=8)
            self.assertEqual((peer.returncode, err), (1, b""))
            self.assertFalse(list(moved.iterdir()))
            self.assertFalse(list(outside.iterdir()))

    def test_explicit_copy_and_pipe_failures(self):
        fixture(self.source / "private.wav")
        for args in ([], [str(self.source), "--copy"], [str(self.source), "--", *self.peer],
                     [str(self.source), "--c", "--", *self.peer],
                     [str(self.source), "--max-tracks", "0"]):
            result = subprocess.run(CLI + args, capture_output=True, timeout=8)
            self.assertEqual(result.returncode, 2)
            self.assertNotIn(b"private", result.stderr)
        self.peer = [sys.executable, "-B", "-c", "import sys;sys.exit(3)"]
        self.assertEqual(self.invoke(copy=True, rc=1)["errors"], 1)
        self.assertFalse(list(self.dest.iterdir()))


if __name__ == "__main__":
    unittest.main()
