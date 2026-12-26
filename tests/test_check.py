"""Exercise the source gate with synthetic capacity and compiler results only."""
from contextlib import redirect_stderr, redirect_stdout
import io
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest
from unittest.mock import patch

from tools import check


class Capacity(unittest.TestCase):
    def test_settings_and_bounds(self):
        with patch.object(check.os, "environ", {}):
            self.assertEqual(check.job_limit(), "auto")
            for setting in ("auto", "1", "2", "3"):
                check.os.environ["MPX_CHECK_JOBS"] = setting
                self.assertEqual(check.job_limit(), setting)
            for setting in ("", "0", "4", "01", "-1", " 2", "2\n", "１", "AUTO", "9" * 5000):
                check.os.environ["MPX_CHECK_JOBS"] = setting
                with self.assertRaisesRegex(SystemExit, "MPX_CHECK_JOBS"):
                    check.job_limit()
        for cpus, mib, setting, targets, expected in (
                (0, 16384, "auto", 3, 1), (8, 0, "3", 3, 1), (3, 8192, "3", 3, 1),
                (8, 5119, "auto", 3, 1), (4, 5120, "auto", 3, 2), (6, 7168, "auto", 3, 3),
                (64, 32768, "1", 3, 1), (8, 8192, "2", 3, 2), (8, 8192, "3", 2, 2)):
            with (patch.object(check, "capacity", return_value=(cpus, mib, "fixture")),
                  redirect_stdout(io.StringIO())):
                self.assertEqual(check.build_workers(setting, targets), expected)

    def test_mac_free_and_speculative_pages(self):
        header = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n"
        with (patch.object(check.sys, "platform", "darwin"),
              patch.object(check.os, "process_cpu_count", return_value=8, create=True),
              patch.object(check.subprocess, "check_output") as read):
            for free, speculative, mib in ((220620, 969082, 18589), (524288, 0, 8192),
                                           (0, 524288, 8192), (63, 1, 1), (0, 0, 0)):
                vm = (f"{header}Pages free:  {free}.\nPages inactive: 999999.\n"
                      f"Pages speculative:  {speculative}.\n")
                read.side_effect = ["1\n", vm]
                self.assertEqual(check.capacity(), (8, mib, "normal"))
            for field in ("free", "speculative"):
                other = "free" if field == "speculative" else "speculative"
                for bad in ("", "-1.", "5.5", "100", "abc.", "1.\nPages " + field + ": 2."):
                    row = f"Pages {field}: {bad}\n" if bad else ""
                    read.side_effect = ["1\n", f"{header}Pages {other}: 524288.\n{row}"]
                    self.assertEqual(check.capacity(), (0, 0, "unknown"))

    def test_mac_pressure_and_unavailable_probes(self):
        vm = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n"
        vm += "Pages free: 220620.\nPages speculative: 969082.\n"
        with (patch.object(check.sys, "platform", "darwin"),
              patch.object(check.os, "process_cpu_count", return_value=8, create=True),
              patch.object(check.subprocess, "check_output") as read,
              redirect_stdout(io.StringIO())):
            read.side_effect = ["1\n", vm]
            self.assertEqual(check.build_workers("auto", 3), 3)
            for call in read.call_args_list:
                self.assertEqual(call.kwargs["env"], {"LC_ALL": "C"})
                self.assertEqual(call.kwargs["timeout"], 3)
            for replies in (["2\n"], ["4\n"], ["1\n", "truncated"], [PermissionError()],
                            [subprocess.TimeoutExpired("probe", 3)]):
                read.side_effect = replies
                self.assertEqual(check.build_workers("auto", 3), 1)

    def test_nested_limits_and_malformed_records(self):
        with (tempfile.TemporaryDirectory(dir=check.ROOT) as tmp,
              patch.object(check.os, "sched_getaffinity", return_value=range(6), create=True)):
            proc = Path(tmp)
            (proc / "self").mkdir()
            membership = proc / "self/cgroup"
            (proc / "meminfo").write_bytes(b"MemAvailable: 16777216 kB\n")
            root = proc / "groups"
            parent, leaf = root / "team.slice", root / "team.slice/build"
            leaf.mkdir(parents=True)
            for group in (root, parent, leaf):
                (group / "cgroup.controllers").touch()
            membership.write_bytes(b"0::/\n")
            self.assertEqual(check.linux_capacity(10, proc, root), (6, 16384))
            for path in ("//", "//outside", "/team.slice//build", "/../build", "/.", "/build/"):
                membership.write_bytes(f"0::{path}\n".encode())
                with self.assertRaises(ValueError):
                    check.linux_capacity(10, proc, root)
            membership.write_bytes(b"0::/team.slice/build\n")
            (parent / "cpu.max").write_bytes(b"450000 100000\n")
            (parent / "memory.max").write_bytes(b"max\n")
            (leaf / "cpu.max").write_bytes(b"max 100000\n")
            (leaf / "memory.max").write_bytes(b"8589934592\n")
            (leaf / "memory.current").write_bytes(b"1073741824\n")
            self.assertEqual(check.linux_capacity(10, proc, root), (4, 7168))
            for name, bad in (("cpu.max", b"max\n"), ("cpu.max", b"max 10000"),
                              ("cpu.max", b"max 0\n"), ("cpu.max", b"5 1 extra\n"),
                              ("memory.max", b"max"), ("memory.max", b"9999999999"),
                              ("memory.current", b"-1\n"), ("memory.current", b"10"),
                              ("memory.max", b"001\n"), ("memory.current", b"1\n2\n")):
                path = leaf / name
                original = path.read_bytes()
                path.write_bytes(bad)
                with self.assertRaises(ValueError):
                    check.linux_capacity(10, proc, root)
                path.write_bytes(original)


class NativeBuilds(unittest.TestCase):
    names = ("native-tests", "mpx-player", "native-import-tests")

    def setUp(self):
        use = self.enterContext
        self.work = Path(use(tempfile.TemporaryDirectory(dir=check.ROOT)))
        self.env = {"PATH": "/fixture", "HOME": str(self.work)}
        self.log = use(redirect_stdout(io.StringIO()))
        self.errors = use(redirect_stderr(io.StringIO()))
        use(patch.object(check, "ROOT", self.work))
        use(patch.object(check.os, "environ", {"MPX_NATIVE_IMPORT": "wrong", "EXTRA": "wrong"}))
        use(patch.object(check.sys, "platform", "darwin"))
        use(patch.object(check, "capacity", return_value=(10, 16384, "fixture")))
        use(patch.object(check.shutil, "which", return_value="/fixture/rustc"))
        self.lookup = use(patch.object(check.subprocess, "check_output", return_value=str(self.work)))
        use(patch.object(check.subprocess, "run", self.run_command))
        self.compiles, self.completed, self.executed = [], [], []
        self.barrier = self.failure = None

    def run_command(self, args, *, cwd, env, **kwargs):
        self.assertEqual(cwd, self.work)
        if args[0] == "/fixture/rustc":
            self.assertTrue(kwargs["check"])
            self.assertEqual(kwargs["stdin"], subprocess.DEVNULL)
            output = args[-1]
            name = output.name
            self.assertEqual(args[-3:-1], ["src/main.rs", "-o"])
            self.assertEqual(env["HOME"], str(output.parent))
            self.assertEqual(env["TMPDIR"], str(output.parent))
            self.assertNotIn("EXTRA", env)
            self.assertEqual("DYLD_LIBRARY_PATH" in env, check.sys.platform == "darwin")
            binding = str(self.work / "mpx-fixture-launcher") if name == self.names[2] else None
            self.assertEqual(env.get("MPX_NATIVE_IMPORT"), binding)
            self.compiles.append((name, args[1:-3], output.parent))
            if self.barrier and name in self.names[:self.barrier.parties]:
                self.barrier.wait(timeout=5)
            if name == "mpx-player" and self.failure:
                if self.failure == "missing":
                    return
                raise self.failure
            output.write_bytes(name.encode())
            self.completed.append(name)
        else:
            expected = self.names if check.sys.platform == "darwin" else self.names[:2]
            self.assertCountEqual(self.completed, expected)
            self.assertEqual(args[0], self.work / "native-tests")
            self.executed.append(args[1:])
            return subprocess.CompletedProcess(args, 0, stdout="1 passed;\n")

    def test_serial_parallel_parity_and_join_before_tests(self):
        optimized = ["--edition=2021", "-C", "opt-level=3", "-Dwarnings"]
        for workers in (1, 2, 3):
            self.barrier = threading.Barrier(workers) if workers > 1 else None
            with patch.object(check, "ThreadPoolExecutor", wraps=check.ThreadPoolExecutor) as pool:
                player = check.native(self.work, self.env, test=True, jobs=str(workers))
                if workers == 1:
                    pool.assert_not_called()
                else:
                    pool.assert_called_once_with(max_workers=workers)
            self.assertEqual(player, self.work / "mpx-player")
            self.assertEqual(player.read_bytes(), b"mpx-player")
            self.assertNotIn("EXTRA", self.lookup.call_args.kwargs["env"])
            self.assertEqual(len({folder for _, _, folder in self.compiles}), 3)
            self.assertCountEqual([(name, flags) for name, flags, _ in self.compiles], [
                ("native-tests", [*optimized, "--test"]),
                ("mpx-player", [*optimized, "-C", "panic=abort", "-C", "strip=symbols"]),
                ("native-import-tests", ["--edition=2021", "-Dwarnings", "--test"])])
            self.assertEqual(self.executed, [
                ["--quiet"], ["--ignored", "--exact", "mac::assets::tests::embedded_player_javascript_parses"],
                ["--ignored", "--nocapture", "synthetic_100k"],
                ["--ignored", "--nocapture", "full_catalog_100k"]])
            self.compiles.clear()
            self.completed.clear()
            self.executed.clear()

    def test_linux_only_builds_two_targets(self):
        self.barrier = threading.Barrier(2)
        with patch.object(check.sys, "platform", "linux"):
            check.native(self.work, self.env, test=True)
        self.assertCountEqual(self.completed, self.names[:2])
        self.assertEqual([args[-1] for args in self.executed], ["--quiet", "synthetic_100k", "full_catalog_100k"])

    def test_parallel_error_is_terminal_and_reaps_peers(self):
        for error in (subprocess.CalledProcessError(7, ["rustc"]), OSError(),
                      subprocess.TimeoutExpired("rustc", 5), "missing"):
            self.failure = error
            self.barrier = threading.Barrier(3)
            with self.assertRaises(FileNotFoundError if error == "missing" else type(error)):
                check.native(self.work, self.env, test=True)
            self.assertCountEqual(self.completed, ("native-tests", "native-import-tests"))
            self.assertFalse(self.executed)
            self.assertFalse(list(self.work.iterdir()))
            self.assertIn("Native build failed: mpx-player", self.errors.getvalue())
            self.completed.clear()

    def test_timing_order_and_disposal(self):
        for order, counts in (("serial-first", [1, 3]), ("serial-last", [3, 1])):
            check.native(self.work, self.env, test=True, timing=order)
            self.assertEqual(self.lookup.call_count, 1)
            self.assertCountEqual(self.completed, self.names * 2)
            self.assertFalse(self.executed)
            self.assertFalse(list(self.work.iterdir()))
            lines = self.log.getvalue().splitlines()
            self.assertEqual([line.split()[2] for line in lines if line.startswith("Native batch:")],
                             [f"workers={count}" for count in counts])
            self.lookup.reset_mock()
            self.completed.clear()
            self.log.seek(0)
            self.log.truncate()

    def test_failed_pair_stops_before_next_build(self):
        self.failure = subprocess.CalledProcessError(7, ["rustc"])
        with self.assertRaises(subprocess.CalledProcessError):
            check.native(self.work, self.env, test=True, timing="serial-first")
        self.assertEqual(self.completed, ["native-tests"])
        self.assertFalse(self.executed)
        self.assertFalse(list(self.work.iterdir()))

    def test_integration_builds_only_the_player(self):
        with patch.object(check, "capacity", side_effect=AssertionError):
            check.native(self.work, self.env)
        self.assertEqual(self.completed, ["mpx-player"])
        self.assertFalse(self.executed)
