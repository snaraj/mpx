"""Black-box checks for one native folder host. No network, device or music needed."""

import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest
import wave


def message(op, **fields):
    return (json.dumps(dict(op=op, **fields)) + "\n").encode()


def recording(value):
    data = io.BytesIO()
    with wave.open(data, "wb") as audio:
        audio.setparams((2, 2, 44100, 0, "NONE", "NONE"))
        audio.writeframes(bytes([value, 0, 0, 0]) * 65536)
    return data.getvalue()


@unittest.skipUnless(os.environ.get("MPX_TEST_BINARY"), "native executable required")
class LocalLibrary(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.media = self.root / "Music"
        self.track = self.media / "Disco uno" / "Señal.wav"
        self.track.parent.mkdir(parents=True)
        self.track.write_bytes(recording(1))
        self.index = self.root / "Private index"
        self.catalog = self.index / "library.mpx"

    def host(self, *args, data=b"", fail=False):
        p = subprocess.run([os.environ["MPX_TEST_BINARY"], *args], input=data,
                           capture_output=True, timeout=30)
        self.assertEqual(p.returncode, int(fail), p.stderr[-256:])
        if fail:
            self.assertEqual(p.stdout, b"")
            self.assertEqual(json.loads(p.stderr.splitlines()[-1])["event"], "error")
        return p.stdout

    def items(self):
        line = self.host("serve", self.index, data=message("search", limit=32))
        return json.loads(line)["result"]["items"]

    @unittest.skipUnless(os.name == "posix", "Unix publication log readiness")
    def test_publication_survives_closed_or_full_log_pipe(self):
        # Each case needs a fresh catalog. An unchanged scan skips publication.
        command = [os.environ["MPX_TEST_BINARY"], "index", self.media]
        for state in ("full", "closed"):
            with self.subTest(state=state):
                self.index = self.root / state
                reader, writer = os.pipe()
                try:
                    if state == "closed":
                        os.close(reader)
                        reader = None
                    else:
                        os.set_blocking(writer, False)
                        for chunk in (bytes(4096), b"x"):
                            with self.assertRaises(BlockingIOError):
                                for _ in range(65536):
                                    os.write(writer, chunk)
                        os.set_blocking(writer, True)
                    result = subprocess.run([*command, self.index], input=b"", stdout=subprocess.PIPE,
                                            stderr=writer, timeout=5)
                    self.assertEqual(result.returncode, 0)
                finally:
                    os.close(writer)
                    if reader is not None:
                        os.close(reader)
                row, = self.items()
                self.check_selection(row, recording(1))
        result = subprocess.run([*command, self.root / "normal"], capture_output=True,
                                timeout=5, check=True)
        self.assertEqual(json.loads(result.stderr)["event"], "catalog_published")

    def selection(self, track, digest):
        def request(op, **fields):
            return message(op, protocol=1, **fields)

        lines = (request("capabilities") + request("state", session=1)
                 + request("search", query="", limit=32)
                 + request("detail", track=track, prepare=True))
        # Include a nonsequential read, two full blocks and a partial tail.
        offsets = (53, 0, 131072, 262144)
        for offset in offsets:
            lines += request("read_binary", track=track, sha256=digest,
                             offset=offset, count=131072)
        wire = self.host("listener", self.index, "demo", "1", "60", "--selected", data=lines)
        return offsets, io.BytesIO(wire)

    def check_selection(self, row, original):
        digest = hashlib.sha256(original).hexdigest()
        self.assertEqual(row["sha256"], digest)
        offsets, wire = self.selection(row["id"], digest)
        for _ in range(4):
            reply = json.loads(wire.readline())
            self.assertTrue(reply["ok"], reply)
        self.assertEqual(reply["result"]["sha256"], digest)
        for offset in offsets:
            self.assertEqual(wire.read(4), b"\0MPX")
            size = int.from_bytes(wire.read(4), "big")
            block = original[offset:offset+131072]
            self.assertEqual(size, len(block))
            self.assertTrue(wire.read(size) == block, "recording bytes differ")
            detail = json.loads(wire.readline())["result"]
            self.assertEqual((detail["track"], detail["offset"], detail["size"], detail["sha256"]),
                             (row["id"], offset, len(original), digest))
        self.assertEqual(wire.read(), b"")

    def timing_fixture(self):
        self.host("index", self.media, self.index)
        row, = self.items()
        track, digest = row["id"], row["sha256"]
        intro = (message("capabilities", protocol=1) + message("state", protocol=1, session=1)
                 + message("search", protocol=1, query="", limit=32)
                 + message("detail", protocol=1, track=track, prepare=True))
        request = dict(protocol=1, track=track, sha256=digest, offset=17, count=131072)
        return ("listener", self.index, "demo", "1", "60"), intro, request

    def test_range_timing_requires_both_opt_ins_and_stays_on_one_reply(self):
        args, intro, request = self.timing_fixture()
        pin = hashlib.sha256(self.catalog.read_bytes()).hexdigest()
        block = self.track.read_bytes()[17:17 + 131072]
        ordinary = message("read_binary", **request)
        timed = message("read_binary", **request, diagnostics_v1=True)
        baseline = None
        for profile in (("--selected",), ("--published", pin)):
            for switch in ((), ("--timing",)):
                wire = io.BytesIO(self.host(*args, *profile, *switch, data=intro + ordinary + timed + ordinary))
                for _ in range(4):
                    setup = json.loads(wire.readline())
                    self.assertEqual(set(setup), {"ok", "result"})
                    self.assertTrue(setup["ok"])
                for requested in (False, True, False):
                    self.assertEqual(wire.read(8), b"\0MPX" + len(block).to_bytes(4, "big"))
                    self.assertTrue(wire.read(len(block)) == block)
                    line = wire.readline()
                    self.assertLessEqual(len(line), 512)
                    self.assertTrue(line.endswith(b"\n"))
                    if baseline is None:
                        baseline = line
                        self.assertEqual(set(json.loads(line)), {"ok", "result"})
                    if requested and switch:
                        timing = json.loads(line)["diagnostics_v1"]
                        self.assertEqual(set(timing), {"server_us"})
                        us = timing["server_us"]
                        self.assertIs(type(us), int)
                        self.assertTrue(0 <= us <= 30_000_000)
                        prefix = b'{"diagnostics_v1":{"server_us":' + str(us).encode() + b'},'
                        self.assertEqual(line, prefix + baseline[1:])
                    else:
                        self.assertEqual(line, baseline)
                self.assertEqual(wire.read(), b"")

    def test_range_timing_preserves_denials_and_retirement(self):
        args, intro, request = self.timing_fixture()
        timed = message("read_binary", **request, diagnostics_v1=True)
        caps = message("capabilities", protocol=1)
        for flags in (("--timing",), ("--control", "--timing"), ("--timing", "--selected"),
                      ("--selected", "--timing", "--timing"), ("--published", "0" * 64, "--timing")):
            self.host(*args, *flags, data=caps, fail=True)
        for flags in ((), ("--control",)):
            output = self.host(*args, *flags, data=caps + timed)
            self.assertEqual(json.loads(output.splitlines()[-1]), {"ok": False, "error": "forbidden"})
        # Malformed or out-of-scope timing never reaches a second range.
        bad = [message("read_binary", **request, diagnostics_v1=value)
               for value in (False, None, "true", 1, {}, ["private-marker"])]
        bad.extend((
            timed.replace(b"{", b'{"diagnostics_v1":true,', 1),
            message("read_binary", **request, diagnostics_v1=True, client="private-marker"),
            message("read_binary", **dict(request, sha256="0" * 64), diagnostics_v1=True),
            message("read_binary", **dict(request, offset=999999), diagnostics_v1=True),
            message("read_binary", **dict(request, count=131073), diagnostics_v1=True),
            message("read_binary", **dict(request, protocol=2), diagnostics_v1=True),
            message("detail", protocol=1, track=request["track"], prepare=True, diagnostics_v1=True),
        ))
        for switch in ((), ("--timing",)):
            output = self.host(*args, "--selected", *switch, data=message(
                "capabilities", protocol=1, diagnostics_v1=True) + caps)
            self.assertEqual(json.loads(output), {"ok": False, "error": "forbidden"})
            for invalid in bad:
                output = self.host(*args, "--selected", *switch, data=intro + invalid + timed)
                self.assertNotIn(b"\0MPX", output)
                self.assertNotIn(b"diagnostics_v1", output)
                self.assertNotIn(b"private-marker", output)
                lines = output.splitlines()
                self.assertEqual(len(lines), 5)
                denial = json.loads(lines[-1])
                self.assertEqual(set(denial), {"ok", "error"})
                self.assertFalse(denial["ok"])

    def test_reopen_replace_and_remove(self):
        self.host("index", self.media, self.index)
        before = self.catalog.read_bytes()
        self.host("index", self.media, self.index)
        self.assertTrue(self.catalog.read_bytes() == before)
        row, = self.items()
        self.check_selection(row, recording(1))
        self.assertTrue(self.track.read_bytes() == recording(1))

        # Same name and length, new file. The previous selection must emit no bytes.
        replacement = self.root / "replacement.wav"
        replacement.write_bytes(recording(2))
        replacement.replace(self.track)
        _, denied = self.selection(row["id"], row["sha256"])
        self.assertNotIn(b"\0MPX", denied.getvalue())
        self.assertEqual(json.loads(denied.readlines()[-1])["error"], "changed")
        self.host("index", self.media, self.index)
        current, = self.items()
        self.check_selection(current, recording(2))
        # An empty source could be a disconnected volume. Preserve the catalog.
        before = self.catalog.read_bytes()
        self.track.unlink()
        self.host("index", self.media, self.index, fail=True)
        self.assertTrue(self.catalog.read_bytes() == before)
        (self.media / "Another.wav").write_bytes(recording(3))
        self.host("index", self.media, self.index)
        remaining, = self.items()
        self.assertNotEqual(remaining["id"], current["id"])
        self.check_selection(remaining, recording(3))

    def test_published_view_and_interrupted_first_use(self):
        self.host("index", self.media, self.index)
        row, = self.items()
        digest = hashlib.sha256(self.catalog.read_bytes()).hexdigest()
        args = ("listener", self.index, "demo", "1", "60", "--published")
        caps = message("capabilities", protocol=1)
        self.assertTrue(json.loads(self.host(*args, digest, data=caps))["ok"])
        self.host(*args, "0" * 64, data=caps, fail=True)
        # Simulate interruption after both outputs, just before the commit rename.
        marker = self.index / ".mpx-rust-initialized"
        pending = self.index / ".mpx-bootstrap"
        marker.rename(pending)
        self.host("serve", self.index, data=message("search"), fail=True)
        self.host(*args, digest, data=caps, fail=True)
        other = self.root / "Empty"
        other.mkdir()
        self.host("index", other, self.index, fail=True)
        self.assertTrue(pending.is_file())
        self.host("index", self.media, self.index)
        self.assertFalse(pending.exists())
        self.assertTrue(marker.is_file())
        self.assertEqual(self.items(), [row])
        self.check_selection(row, recording(1))

    def test_selection_survives_restart_and_refuses_removed_track(self):
        (self.media / "Retained.wav").write_bytes(recording(2))
        self.host("index", self.media, self.index)
        digest = hashlib.sha256(recording(1)).hexdigest()
        track = next(item["id"] for item in self.items() if item["sha256"] == digest)

        def request(op, **fields):
            return json.loads(self.host("serve", self.index, data=message(op, **fields)))

        def control(action, state):
            return request("control", action=action, client="desk", track=track,
                           occurrence=state["occurrence"], rev=state["rev"])

        selected = control("select", request("state")["result"])["result"]
        self.assertEqual(request("state")["result"]["track"], track)
        self.track.unlink()
        self.host("index", self.media, self.index)
        paused = control("pause", selected)["result"]
        self.assertEqual(control("play", paused)["error"], "missing")
        self.assertEqual(request("state")["result"], paused)

    def test_missing_and_replaced_folder_preserves_selection(self):
        # A directory rename models a missing mount. Never touch a real drive.
        original_time = self.track.stat().st_mtime_ns
        self.host("index", self.media, self.index)
        catalog = self.catalog.read_bytes()
        row, = self.items()
        original = recording(1)
        digest = hashlib.sha256(original).hexdigest()
        self.assertEqual(row["sha256"], digest)

        def call(op, **fields):
            return self.host("serve", self.index, data=message(op, **fields))

        def state():
            return json.loads(call("state"))["result"]

        queue = json.loads(call("control", action="enqueue", client="desk",
                                track=row["id"], rev=state()["rev"]))["result"]
        self.assertEqual(queue["queue"], [row["id"]])

        def check(*errors):
            self.assertEqual(self.items(), [row])
            wire = call("read_binary", track=row["id"], sha256=digest, offset=44, count=512)
            if errors:
                # Exactly one error and no payload, including any cached original bytes.
                self.assertFalse(wire.startswith(b"\0MPX"), "disconnected input returned audio")
                reply = json.loads(wire)
                self.assertIn(reply["error"], errors)
                self.assertEqual(reply, {"ok": False, "error": reply["error"]})
            else:
                self.assertEqual(wire[:8], b"\0MPX" + (512).to_bytes(4, "big"))
                self.assertEqual(wire[8:520], original[44:556])
                trailer = json.loads(wire[520:])["result"]
                self.assertEqual((trailer["track"], trailer["offset"], trailer["size"], trailer["sha256"]),
                                 (row["id"], 44, len(original), digest))
            self.assertEqual(state(), queue)
            self.assertTrue(self.catalog.read_bytes() == catalog)

        check()
        away = self.media.rename(self.root / "Disconnected")
        check("unavailable", "missing")
        self.track.parent.mkdir(parents=True)
        self.track.write_bytes(recording(2))
        other_time = self.track.stat().st_mtime_ns
        check("changed")
        self.host("index", self.media, self.index, fail=True)
        check("changed")
        self.assertTrue(self.track.read_bytes() == recording(2))
        self.assertEqual(self.track.stat().st_mtime_ns, other_time)
        self.media.rename(self.root / "Other")
        away.rename(self.media)
        check()
        self.assertTrue(self.track.read_bytes() == original)
        self.assertEqual(self.track.stat().st_mtime_ns, original_time)

    def test_open_player_observes_rescan(self):
        self.host("index", self.media, self.index)
        command = [os.environ["MPX_TEST_BINARY"], "serve", self.index]
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as player:
            timeout = threading.Timer(30, player.kill)
            timeout.start()
            try:
                for value in (1, 2):
                    if value == 2:
                        replacement = self.root / "next.wav"
                        replacement.write_bytes(recording(value))
                        replacement.replace(self.track)
                        self.host("index", self.media, self.index)
                    player.stdin.write(message("search", limit=1))
                    player.stdin.flush()
                    item, = json.loads(player.stdout.readline())["result"]["items"]
                    self.assertEqual(item["sha256"], hashlib.sha256(recording(value)).hexdigest())
                player.stdin.close()
                self.assertEqual(player.wait(timeout=5), 0)
            finally:
                timeout.cancel()
                if player.poll() is None:
                    player.kill()

    def test_refuse_linked_input_and_private_state(self):
        duplicate = self.root / "duplicate.wav"
        os.link(self.track, duplicate)
        self.host("index", self.media, self.index, fail=True)
        self.assertFalse(self.catalog.exists())
        duplicate.unlink()
        self.host("index", self.media, self.index)
        before = self.catalog.read_bytes()
        os.link(self.catalog, self.root / "duplicate.mpx")
        self.host("serve", self.index, data=message("search"), fail=True)
        self.assertTrue(self.catalog.read_bytes() == before)

    def test_separate_state_and_bound_source(self):
        nested = self.track.parent / "state"
        self.host("index", self.media, nested, fail=True)
        self.assertFalse(nested.exists())
        self.host("index", self.media, self.index)
        before = self.catalog.read_bytes()
        other = self.root / "Other"
        other.mkdir()
        self.host("index", other, self.index, fail=True)
        self.assertTrue(self.catalog.read_bytes() == before)
        self.assertTrue(self.track.read_bytes() == recording(1))


if __name__ == "__main__":
    if not os.environ.get("MPX_TEST_BINARY"):
        raise SystemExit("Set MPX_TEST_BINARY to the native executable")
    unittest.main()
