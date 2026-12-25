"""Single-copy delivery exercises only a private local stdio receiver."""
import fcntl
import hashlib
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

from tools import intake_transfer as intake
from tools import watch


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


BINARY = os.environ.get("MPX_TEST_BINARY")
PUBLISHER = """#!/usr/bin/env python3
import fcntl, os, sys, time
from pathlib import Path
assert len(sys.argv) == 1 and not sys.stdin.buffer.read(1)
base = Path(__file__).parent
assert Path(os.environ["HOME"]) == base and os.environ["PATH"]
assert "MPX_IMPORT_PARENT" not in os.environ and "MPX_TEST_MARKER" not in os.environ
assert "TMPDIR" not in os.environ and "PYTHONDONTWRITEBYTECODE" not in os.environ
with (base / 'import lock').open('rb') as lock:
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        pass
    else:
        sys.exit(2)
print('publisher output')
print('publisher diagnostics', file=sys.stderr)
with (base / 'calls').open('ab') as calls:
    calls.write(b'P')
if (base / 'stall').exists():
    (base / 'started').write_text(str(os.getpid()))
    time.sleep(60)
sys.exit(int((base / 'fail').exists()))
"""


@unittest.skipUnless(BINARY, "set MPX_TEST_BINARY to the local MPX executable")
class NativeIntakeTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.scratch = self.root / "scratch"
        self.dest = self.root / "empty destination"
        self.scratch.mkdir(mode=0o700)
        self.dest.mkdir(mode=0o700)
        self.lock = self.root / "import lock"
        self.calls = self.root / "calls"
        self.started = self.root / "started"
        self.publisher = self.root / "publish copy"
        self.publisher.write_text(PUBLISHER)
        self.publisher.chmod(0o700)
        self.receiver = [sys.executable, "-IB", intake.transfer.__file__, "receive", str(self.dest)]
        self.env = dict(HOME=str(self.root), PATH=os.environ["PATH"], TMPDIR=str(self.scratch),
                        MPX_TEST_MARKER="local-fixture", PYTHONDONTWRITEBYTECODE="1")
        self.data = b"fixture" + bytes(range(256)) * 1300
        self.digest = hashlib.sha256(self.data).hexdigest()
        self.target = self.dest / "MPX Imports" / (self.digest + ".flac")

    def command(self, suffix=".flac", receiver=None):
        return [BINARY, "intake-transfer", suffix, str(self.lock), str(self.publisher),
                "--", *(self.receiver if receiver is None else receiver)]

    def run_copy(self, success, *, data=None, source=None, command=None):
        if source is None:
            # Match the native launcher, including the anonymous descriptor.
            with tempfile.TemporaryFile(dir=self.scratch) as stream:
                stream.write(self.data if data is None else data)
                stream.seek(0)
                return self.run_copy(success, source=stream, command=command)
        result = subprocess.run(command or self.command(), cwd=self.root, env=self.env,
                                stdin=source, capture_output=True, timeout=16)
        self.assertEqual(result.stdout, b"")
        self.assertEqual(result.returncode, 0 if success else 1)
        self.assertEqual(result.stderr, b"" if success else
                         b'{"event":"error","error":"import_unconfirmed"}\n')
        self.assertEqual(list(self.scratch.iterdir()), [])
        self.assertFalse(list(self.dest.rglob(".mpx-*")))

    def peer(self, code, *args):
        return self.command(receiver=[sys.executable, "-IB", "-c", code, *args])

    def test_private_descriptor_retry_and_same_size_conflict(self):
        failed = self.root / "fail"
        failed.touch()
        self.run_copy(False)
        self.assertEqual(self.target.read_bytes(), self.data)
        self.assertEqual(self.target.stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.lock.stat().st_mode & 0o777, 0o600)
        before = self.target.stat()
        failed.unlink()
        self.run_copy(True)
        self.assertTrue(os.path.samestat(self.target.stat(), before))
        self.assertEqual(self.target.stat().st_mtime_ns, before.st_mtime_ns)
        self.assertEqual(self.calls.read_bytes(), b"PP")
        other = b"X" * len(self.data)
        self.target.write_bytes(other)
        self.run_copy(False)
        self.assertEqual(self.target.read_bytes(), other)
        self.assertEqual(self.calls.read_bytes(), b"PP")

    def test_wave_alias_interoperates_with_legacy_sender(self):
        self.run_copy(True, command=self.command(".wave"))
        target = self.target.with_suffix(".wav")
        self.assertEqual(target.read_bytes(), self.data)
        before = target.stat()
        intake.send(io.BytesIO(self.data), ".wav", self.receiver, lambda: None)
        self.assertTrue(os.path.samestat(before, target.stat()))
        self.assertEqual(self.calls.read_bytes(), b"P")

    def test_fixed_argv_environment_and_exact_wire(self):
        self.env["MPX_IMPORT_PARENT"] = str(os.getpid())
        literal = "one argument ; $() * --"
        code = r'''
import hashlib, json, os, sys
from pathlib import Path
assert sys.argv[1:] == ["one argument ; $() * --"]
assert Path(os.environ["HOME"]) == Path.cwd()
assert os.environ["PATH"] and "MPX_TEST_MARKER" not in os.environ and "TMPDIR" not in os.environ
assert "MPX_IMPORT_PARENT" not in os.environ and "PYTHONDONTWRITEBYTECODE" not in os.environ
assert not list(Path("scratch").iterdir())
print("receiver diagnostics", file=sys.stderr)
src = sys.stdin.buffer
line = src.readline()
parts, size, digest = json.loads(line)
assert line == json.dumps([["MPX Imports", digest + ".flac"], size, digest]).encode() + b"\n"
print('"send"', flush=True)
data = src.read(size)
assert len(data) == size and hashlib.sha256(data).hexdigest() == digest
assert src.readline() == b'"commit"\n'
print('"skipped"', flush=True)
assert src.readline() == b'"done"\n'
print('"done"', flush=True)
assert not src.read(1)
'''
        self.run_copy(True, command=self.peer(code, literal))
        self.assertEqual(self.calls.read_bytes(), b"P")

    def test_parent_marker_must_match_before_lock_or_receiver(self):
        peer = self.peer("from pathlib import Path; Path('started').touch()")
        for marker in ("", "0", "-1", "1", str(os.getpid()+1), "0"+str(os.getpid()), b"\xff"):
            self.env["MPX_IMPORT_PARENT"] = marker
            self.run_copy(False, command=peer)
        self.assertFalse(self.lock.exists())
        self.assertFalse(self.started.exists())
        self.assertFalse(self.calls.exists())

    def test_rejects_bad_headers_suffixes_and_oversize_before_contact(self):
        peer = self.peer("from pathlib import Path; Path('started').touch()")
        for data in [b"", *intake.transfer.EXEC_HEADERS]:
            with self.subTest(length=len(data)):
                self.run_copy(False, data=data, command=peer)
        for suffix in ("", ".FLAC", "flac", ".flac.exe", ".flac\n", "../x", ".png", "--"):
            args = peer.copy()
            args[2] = suffix
            self.run_copy(False, command=args)
        with tempfile.TemporaryFile(dir=self.scratch) as stream:
            stream.truncate((1 << 30) + 1)
            self.run_copy(False, source=stream, command=peer)
        self.assertFalse(self.started.exists())
        self.assertFalse(self.calls.exists())

    def test_lock_contention_links_fifo_and_bad_command_shape(self):
        args = self.command()
        for index in (3, 4, 5, 6):
            broken = args.copy()
            broken[index] = "relative"
            self.run_copy(False, command=broken)
        self.run_copy(False, command=self.command(receiver=[]))
        self.assertFalse(self.lock.exists())
        original = self.root / "existing"
        original.write_bytes(b"unchanged")
        for make in (lambda: self.lock.symlink_to(original), lambda: os.link(original, self.lock),
                     lambda: os.mkfifo(self.lock)):
            make()
            self.run_copy(False)
            self.lock.unlink()
        self.assertEqual(original.read_bytes(), b"unchanged")
        with self.lock.open("xb") as f:
            fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.run_copy(False)
        self.assertFalse(self.calls.exists())
        self.assertEqual(list(self.dest.iterdir()), [])

    def test_destination_link_refused(self):
        self.target.parent.mkdir()
        original = self.root / "untouched"
        original.write_bytes(self.data)
        self.target.symlink_to(original)
        self.run_copy(False)
        self.assertTrue(self.target.is_symlink())
        self.assertFalse(self.calls.exists())

    def test_external_watcher_lock_excludes_sender_through_publication(self):
        source = self.root / "watched"
        source.mkdir()
        track = source / "fixture.flac"
        track.write_bytes(b"fLaCfixture")
        os.utime(track, (1, 1))
        state = self.root / "watch state"
        peer = self.peer("from pathlib import Path; Path('started').touch()")

        def publish():
            self.assertEqual((self.dest / track.name).read_bytes(), b"fLaCfixture")
            self.run_copy(False, command=peer)
            self.assertFalse(self.started.exists())

        # The operator holds the shared file across the complete cycle.
        # watch.cycle separately locks its own state directory.
        with self.lock.open("xb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            result = watch.cycle(source, state, lambda: None, self.receiver, publish)
            self.assertEqual(result["published"], 1)
            self.assertFalse(self.calls.exists())
        self.run_copy(True)
        self.assertEqual(self.calls.read_bytes(), b"P")

    def interrupted_receiver(self, point, source=None):
        # Interrupt the reference receiver only at a specified reply. Its
        # real stage, commit, unlink, digest and skip logic remain intact.
        code = r'''
import importlib.util, os, sys
from pathlib import Path
spec = importlib.util.spec_from_file_location("transfer", sys.argv[1])
transfer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(transfer)
original = transfer.send
def reply(pipe, value):
    point = sys.argv[3]
    if point == "change" and value == "send":
        path = Path("confirmed")
        path.write_bytes(b"x" * path.stat().st_size)
        os.utime(path, (1, 1))
        Path("started").touch()
    elif point == value:
        Path("started").touch()
        if value == "send":
            Path("import lock").rename("old lock")
            Path("import lock").touch()
        else:
            raise OSError
    original(pipe, value)
transfer.send = reply
sys.exit(transfer.main(["receive", sys.argv[2]]))
'''
        self.run_copy(False, source=source,
                      command=self.peer(code, intake.transfer.__file__, str(self.dest), point))
        self.assertTrue(self.started.exists())
        self.assertFalse(self.calls.exists())

    def test_changed_lock_withholds_commit_and_discards_stage(self):
        self.interrupted_receiver("send")
        self.assertEqual(list(self.target.parent.iterdir()), [])

    def test_same_size_source_change_after_offer_discards_stage(self):
        path = self.root / "confirmed"
        path.write_bytes(self.data)
        with path.open("rb") as stream:
            self.interrupted_receiver("change", stream)
        self.assertEqual(list(self.target.parent.iterdir()), [])

    def test_lost_final_acknowledgment_retries_as_verified_skip(self):
        self.interrupted_receiver("done")
        before = self.target.stat()
        self.run_copy(True)
        self.assertTrue(os.path.samestat(before, self.target.stat()))
        self.assertEqual(self.target.read_bytes(), self.data)
        self.assertEqual(self.calls.read_bytes(), b"P")

    def test_truncated_or_open_pipe_never_contacts_receiver(self):
        peer = self.peer("from pathlib import Path; Path('started').touch()")
        for closed in (True, False):
            read, write = os.pipe()
            with os.fdopen(read, "rb") as stream, os.fdopen(write, "wb", buffering=0) as producer:
                producer.write(self.data[:128])
                if closed:
                    producer.close()
                self.run_copy(False, source=stream, command=peer)
                producer.close()
                self.assertTrue(os.get_blocking(read))
                self.assertEqual(stream.read(128), self.data[:128])
        self.assertFalse(self.started.exists())
        self.assertFalse(self.calls.exists())
        self.assertEqual(list(self.dest.iterdir()), [])

    def test_input_must_be_rewound_single_link_and_nonexecutable(self):
        peer = self.peer("from pathlib import Path; Path('started').touch()")
        path = self.root / "confirmed"
        path.write_bytes(self.data)
        with path.open("rb") as stream:
            stream.seek(1)
            self.run_copy(False, source=stream, command=peer)
            stream.seek(0)
            path.chmod(0o700)
            self.run_copy(False, source=stream, command=peer)
            path.chmod(0o600)
            os.link(path, self.root / "alias")
            self.run_copy(False, source=stream, command=peer)
        self.assertFalse(self.started.exists())
        self.assertFalse(self.calls.exists())

    def terminate_desktop(self, launcher, peer, *, marked=True):
        # Signal only the fixture desktop. Its child replaces itself via exec.
        desktop = r'''
import os, subprocess, sys
if sys.argv[1] == "marked":
    os.environ["MPX_IMPORT_PARENT"] = str(os.getpid())
sys.exit(subprocess.call(sys.argv[2:]))
'''
        cmd = [sys.executable, "-IB", "-c", desktop, "marked" if marked else "direct",
               sys.executable, "-IB", "-c", launcher, *self.peer(peer)]
        with tempfile.TemporaryFile(dir=self.scratch) as stream:
            stream.write(self.data)
            stream.seek(0)
            with subprocess.Popen(cmd, env=self.env, cwd=self.root, stdin=stream,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                try:
                    end = time.monotonic() + 8
                    while not self.started.exists() and time.monotonic() < end:
                        self.assertIsNone(proc.poll())
                        time.sleep(.02)
                    self.assertTrue(self.started.exists())
                finally:
                    proc.terminate()
                    # The sender inherited these handles through exec. EOF
                    # waits for its cleanup even after the desktop exits.
                    out, err = proc.communicate(timeout=5)
        self.assertEqual(out, b"")
        self.assertEqual(err, b'{"event":"error","error":"import_unconfirmed"}\n')
        self.assertFalse(self.calls.exists())
        self.assertEqual(list(self.scratch.iterdir()), [])
        self.assertEqual(list(self.dest.iterdir()), [])

    def test_desktop_exit_before_delayed_exec_rejects_reparented_launcher(self):
        launcher = r'''
import os, sys, time
from pathlib import Path
expected = int(os.environ["MPX_IMPORT_PARENT"])
assert os.getppid() == expected
Path("started").touch()
deadline = time.monotonic() + 6
while os.getppid() == expected:
    assert time.monotonic() < deadline
    time.sleep(.01)
Path("reparented").touch()
os.execv(sys.argv[1], sys.argv[1:])
'''
        peer = "from pathlib import Path; Path('contacted').touch()"
        self.terminate_desktop(launcher, peer)
        self.assertTrue((self.root / "reparented").exists())
        self.assertFalse(self.lock.exists())
        self.assertFalse((self.root / "contacted").exists())

    def test_desktop_exit_cancels_running_sender_with_or_without_marker(self):
        launcher = "import os, sys; os.execv(sys.argv[1], sys.argv[1:])"
        peer = r'''
import select, sys
from pathlib import Path
src = sys.stdin.buffer
assert src.readline()
Path("started").touch()
if select.select([src], [], [], 6)[0] and not src.read(1):
    Path("closed").touch()
'''
        for marked in (True, False):
            with self.subTest(marked=marked):
                self.terminate_desktop(launcher, peer, marked=marked)
                self.started.unlink()
                (self.root / "closed").unlink()
                with self.lock.open("rb") as lock:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)

    def test_no_publish_on_invalid_conversation_or_nonzero_exit(self):
        code = r'''
import sys
src = sys.stdin.buffer
src.readline()
mode = sys.argv[1]
if mode == "copied":
    print('"copied"', flush=True)
elif mode == "long":
    print(" " * 32768 + '"skipped"', flush=True)
elif mode == "partial":
    sys.stdout.write('"skipped"')
else:
    print('"skipped"', flush=True)
    assert src.readline() == b'"done"\n'
    print('"wrong"' if mode == "wrong" else '"done"', flush=True)
    if mode == "extra":
        print('"extra"', flush=True)
    if mode == "failed":
        sys.exit(1)
'''
        for mode in ("copied", "long", "partial", "wrong", "extra", "failed"):
            with self.subTest(mode=mode):
                self.run_copy(False, command=self.peer(code, mode))
        self.assertFalse(self.calls.exists())

    def test_receiver_exit_timeout(self):
        code = r'''
import sys, time
src = sys.stdin.buffer
src.readline()
print('"skipped"', flush=True)
assert src.readline() == b'"done"\n'
print('"done"', flush=True)
assert not src.read(1)
time.sleep(60)
'''
        self.run_copy(False, command=self.peer(code))
        self.assertFalse(self.calls.exists())

    def test_cancel_blocked_read_write_and_publisher(self):
        code = r'''
import os, sys, time
from pathlib import Path
sys.stdin.buffer.readline()
if sys.argv[1] == "write":
    print('"send"', flush=True)
else:
    sys.stdout.write('"sk')
    sys.stdout.flush()
Path("started").write_text(str(os.getpid()))
time.sleep(60)
'''
        for mode in ("read", "write", "publish"):
            with self.subTest(mode=mode):
                if mode == "publish":
                    (self.root / "stall").touch()
                cmd = self.command() if mode == "publish" else self.peer(code, mode)
                with tempfile.TemporaryFile(dir=self.scratch) as f:
                    f.write(self.data if mode == "publish" else b"x" * (2 << 20))
                    f.seek(0)
                    with subprocess.Popen(cmd, env=self.env, cwd=self.root, stdin=f,
                                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                        try:
                            end = time.monotonic() + 8
                            while not self.started.exists() and time.monotonic() < end:
                                self.assertIsNone(proc.poll())
                                time.sleep(.02)
                            self.assertTrue(self.started.exists())
                            time.sleep(.1)
                            pid = int(self.started.read_text())
                            if mode == "publish":
                                # A watcher cannot take the external lock even
                                # after the receiver has finished and exited.
                                with self.lock.open("rb") as lock, self.assertRaises(BlockingIOError):
                                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                            proc.terminate()
                            proc.communicate(timeout=4)
                            self.assertEqual(proc.returncode, 1)
                            with self.assertRaises(ProcessLookupError):
                                os.kill(pid, 0)
                        finally:
                            if proc.poll() is None:
                                proc.kill()
                                proc.wait()
                self.started.unlink()
                self.assertEqual(list(self.scratch.iterdir()), [])
                with self.lock.open("rb") as lock:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                self.assertEqual(self.calls.exists(), mode == "publish")
