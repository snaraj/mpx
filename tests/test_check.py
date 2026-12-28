"""Exercise the source gate with synthetic capacity and compiler results only."""
from contextlib import redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest
from unittest.mock import patch

from tools import check

IDLE_CORES = check.idle_cores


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
        use(patch.object(check, "idle_cores", return_value=8))
        use(patch.object(check.shutil, "which", return_value="/fixture/rustc"))
        self.lookup = use(patch.object(check.subprocess, "check_output", return_value=str(self.work)))
        use(patch.object(check.subprocess, "run", self.run_command))
        self.compiles, self.completed, self.executed = [], [], []
        self.barrier = self.failure = None

    def run_command(self, args, *, cwd, env, **kwargs):
        self.assertEqual(cwd, self.work)
        if args[0] == "nice":
            self.assertEqual(tuple(args[:3]), check.GENTLY)
            args = args[3:]
        if args[0] == "/fixture/rustc":
            self.assertTrue(kwargs["check"])
            self.assertEqual(kwargs["timeout"], 600)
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
                if self.failure == "empty":
                    output.touch()
                    return
                if self.failure == "linked":
                    backing = output.with_suffix(".fixture")
                    backing.write_bytes(b"fixture")
                    output.symlink_to(backing)
                    return
                if self.failure == "hardlink":
                    backing = output.with_suffix(".fixture")
                    backing.write_bytes(b"fixture")
                    output.hardlink_to(backing)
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
            self.assertEqual(self.lookup.call_args.kwargs["timeout"], 30)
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

    def test_gate_runs_import_audio_and_scale_before_python(self):
        # Drive the actual gate with a synthetic import and command recorder.
        demo = self.work / ".local/demo/album"
        demo.mkdir(parents=True)
        (demo / "one.flac").write_bytes(b"fixture")
        (self.work / "tests").mkdir()
        (self.work / "tests/test_one.py").touch()
        (self.work / "tests/__init__.py").touch()
        calls = []
        verified = []

        class Recorded(subprocess.CompletedProcess):
            def check_returncode(self):
                verified.append(self.args[-1])
                super().check_returncode()

        def command(args, **kwargs):
            if "/fixture/rustc" in args:
                return self.run_command(args, **kwargs)
            self.assertTrue(kwargs.get("check") or kwargs.get("stdout") == subprocess.PIPE)
            if args[0] == self.work / "native-tests":
                self.assertCountEqual(self.completed, self.names)
                if args[-1] in ("synthetic_100k", "full_catalog_100k"):
                    self.assertTrue(kwargs["check"])
            if args[0] == self.work / "native-import-tests":
                self.assertTrue(kwargs["check"])
                self.assertTrue((self.work / "mpx-fixture-launcher").is_file())
                dest = self.work / "incoming/MPX Imports"
                dest.mkdir()
                (dest / "one.flac").write_bytes(b"reviewed fixture")
            calls.append((args[-1], kwargs.get("timeout")))
            return Recorded(args, 0, stdout="1 passed;\n")

        self.lookup.side_effect = [str(self.work), "MPX 0.0.1\n"]
        with (patch.object(check, "snapshot", return_value=[]),
              patch.object(check.runpy, "run_path", side_effect=[
                  {"sources": lambda: None}, {"check": lambda: "0.0.1"}]),
              patch.object(check.subprocess, "run", command)):
            check.run_gate(self.work, self.env, "auto")
        self.assertEqual(calls, [
            (".", None), ("--quiet", None),
            ("mac::assets::tests::embedded_player_javascript_parses", None),
            ("mac::intake::tests::reviewed_copy_round_trip", None),
            ("audio_tests::verify_audio", 120), ("synthetic_100k", None),
            ("full_catalog_100k", None),
            ("mac::intake::tests::hosted_copy_through_fixture_launcher", 30),
            ("packaging/smoke.sh", None), ("tests.test_one", None)])
        self.assertEqual(verified, [name for name, _ in calls[2:5]])

    def test_lookup_timeout_and_invalid_outputs_stop_before_testing(self):
        self.lookup.side_effect = subprocess.TimeoutExpired("rustc", 30)
        with self.assertRaises(subprocess.TimeoutExpired):
            check.native(self.work, self.env, test=True)
        self.assertFalse(self.compiles)
        self.lookup.side_effect = None
        for self.failure in ("empty", "linked", "hardlink"):
            with self.assertRaisesRegex(OSError, "invalid compiler output"):
                check.native(self.work, self.env, test=True)
            self.assertFalse(self.executed)
            self.assertFalse(list(self.work.iterdir()))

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


class Lanes(unittest.TestCase):
    def setUp(self):
        self.log = self.enterContext(redirect_stdout(io.StringIO()))
        self.idle = self.enterContext(patch.object(check, "idle_cores", return_value=8))

    def test_a_busy_machine_runs_one_lane_at_a_time(self):
        with tempfile.TemporaryDirectory() as tmp:
            code = ("import os,sys,time\nos.mkdir(sys.argv[1])\ntime.sleep(.3)\nos.rmdir(sys.argv[1])")
            lanes = [[(f"alone {n}", [check.sys.executable, "-c", code, f"{tmp}/busy"], {})] for n in range(3)]
            self.idle.return_value = 0.5
            with patch.object(check.time, "sleep", lambda seconds, real=check.time.sleep: real(min(seconds, .05))):
                check.run_lanes(lanes, 3)
            self.assertEqual(self.log.getvalue().count(": passed in"), 3)
            # The same lanes do overlap, and so collide, when processors are idle
            # or when a lane has waited long enough.
            for idle, clock in ((8, check.time.monotonic), (0.5, iter(range(0, 10**6, 11)).__next__)):
                self.idle.return_value = idle
                with patch.object(check.time, "monotonic", clock), self.assertRaises(subprocess.CalledProcessError):
                    check.run_lanes(lanes, 3)

    def test_idle_processors_are_measured(self):
        self.enterContext(patch.object(check, "idle_cores", IDLE_CORES))
        self.assertTrue(0 <= check.idle_cores(.05) <= (check.os.cpu_count() or 1))

    def test_steps_keep_their_order_and_lanes_overlap(self):
        # Each lane waits for the other, so they pass only when both are running.
        with tempfile.TemporaryDirectory() as tmp:
            code = ("import pathlib,sys,time\nmine,other=map(pathlib.Path,sys.argv[1:])\nmine.touch()\n"
                    "end=time.monotonic()+20\nwhile not other.exists():\n assert time.monotonic()<end\n time.sleep(.01)\n"
                    "print('met',mine.name)")
            def step(mine, other):
                return mine, [check.sys.executable, "-c", code, f"{tmp}/{mine}", f"{tmp}/{other}"], {}
            check.run_lanes([[step("a1", "b1"), step("a2", "b2")], [step("b1", "a1"), step("b2", "a2")]], 2)
        log = self.log.getvalue()
        self.assertLess(log.index("met a1"), log.index("met a2"))
        self.assertLess(log.index("met b1"), log.index("met b2"))
        self.assertEqual(log.count(": passed in"), 4)

    def test_failure_and_timeout_show_output_and_start_nothing_more(self):
        for code, options, error in (("print('why',flush=True);raise SystemExit(3)", {}, subprocess.CalledProcessError),
                                     ("import time;print('why',flush=True);time.sleep(20)", {"timeout": 1},
                                      subprocess.TimeoutExpired)):
            bad = ("bad", [check.sys.executable, "-c", code], options)
            with self.assertRaises(error):
                check.run_lanes([[bad, ("late", [check.sys.executable, "-c", "print('late')"], {})]], 1)
            self.assertIn("== bad: FAILED", self.log.getvalue())
            self.assertIn("why", self.log.getvalue())
            self.assertNotIn("late", self.log.getvalue())
            self.log.seek(0)
            self.log.truncate()

    def test_a_late_failure_is_never_lost(self):
        good = ("good", [check.sys.executable, "-c", ""], {})
        bad = ("bad", [check.sys.executable, "-c", "raise SystemExit(4)"], {})
        for lanes in ([[good], [good, bad]], [[bad], [good]], [[good, good], [bad]]):
            for workers in (1, 2):
                with self.assertRaises(subprocess.CalledProcessError):
                    check.run_lanes(lanes, workers)

    def test_a_helper_left_running_does_not_hold_the_gate(self):
        code = "import subprocess,sys;subprocess.Popen([sys.executable,'-c','import time;time.sleep(20)']);print('done')"
        started = check.time.monotonic()
        check.run_lanes([[("leaves a helper", [check.sys.executable, "-c", code], {})]], 1)
        self.assertLess(check.time.monotonic() - started, 10)
        self.assertIn("done", self.log.getvalue())

    def test_lanes_run_exactly_what_discovery_finds(self):
        def modules(suite):
            for test in suite:
                yield from modules(test) if isinstance(test, unittest.TestSuite) else [type(test).__module__]
        found = set(modules(unittest.TestLoader().discover(check.ROOT / "tests", top_level_dir=check.ROOT)))
        lanes = check.unit_lanes(check.ROOT, {})
        self.assertEqual(sorted(args[-1] for lane in lanes for _, args, _ in lane), sorted(found))
        self.assertEqual([lane[0][0] for lane in lanes[:-1]], list(check.SLOW_MODULES))

    def test_tests_that_would_not_run_are_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            tests = Path(tmp) / "tests"
            tests.mkdir()
            (tests / "__init__.py").touch()
            with self.assertRaisesRegex(SystemExit, "Missing Python tests"):
                check.unit_lanes(Path(tmp), {})
            (tests / "test_one.py").touch()
            self.assertEqual(len(check.unit_lanes(Path(tmp), {})), 1)
            (tests / "__init__.py").write_text("import unittest\n")
            with self.assertRaisesRegex(SystemExit, "would not run"):
                check.unit_lanes(Path(tmp), {})
            (tests / "__init__.py").write_text("")
            (tests / "more").mkdir()
            (tests / "more/__init__.py").touch()
            with self.assertRaisesRegex(SystemExit, "would not run"):
                check.unit_lanes(Path(tmp), {})

    def test_worker_bounds(self):
        for cpus, mib, setting, lanes, expected in ((10, 32768, "auto", 30, 5), (10, 32768, "1", 30, 1), (10, 32768, "3", 30, 3),
                                                    (0, 0, "auto", 30, 1), (4, 32768, "auto", 30, 2),
                                                    (10, 4096, "auto", 30, 3), (10, 32768, "auto", 4, 4)):
            with patch.object(check, "capacity", return_value=(cpus, mib, "fixture")):
                self.assertEqual(check.lane_workers(setting, lanes), expected)

    @unittest.skipUnless(check.shutil.which("node"), "needs Node")
    def test_the_browser_probe_reads_what_the_suites_import(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(check.os.environ, NODE_PATH=tmp):
            for name in ("playwright", "playwright-core"):
                (Path(tmp) / name).mkdir()
                # Like the real packages, these do not export the browser list.
                (Path(tmp) / name / "package.json").write_text(
                    json.dumps({"name": name, "version": "1", "exports": {"./package.json": "./package.json"}}))
            browsers = Path(tmp) / "playwright-core/browsers.json"
            browsers.write_text("one")
            first = check.ask("node", "-p", check.PLAYWRIGHT)
            browsers.write_text("two")
            self.assertNotEqual(first, check.ask("node", "-p", check.PLAYWRIGHT))
            (Path(tmp) / "playwright/package.json").unlink()
            with self.assertRaises(subprocess.CalledProcessError):
                check.ask("node", "-p", check.PLAYWRIGHT)

    def test_the_file_cache_counts_as_available_only_without_pressure(self):
        with patch.object(check.subprocess, "check_output") as read:
            for reply, normal in (("17179869184\n50\n", 5), ("8589934592\n40\n", 2), ("17179869184\n101\n", 1),
                                  ("garbled", 1), (PermissionError(), 1)):
                read.side_effect = [reply]
                with patch.object(check, "capacity", return_value=(10, 1800, "normal")):
                    self.assertEqual(check.lane_workers("auto", 30), normal, reply)
                with patch.object(check, "capacity", return_value=(10, 0, "pressure")):
                    self.assertEqual(check.lane_workers("auto", 30), 1)


class Receipts(unittest.TestCase):
    """Only a landed merge that kept its branch's exact tree may skip the gate."""

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.enterContext(patch.object(check, "ROOT", self.root))
        self.log = self.enterContext(redirect_stdout(io.StringIO()))
        self.tools, self.browsers, original = "tool 1", "start", subprocess.check_output

        def output(args, **options):
            if args[0] == "git":
                return original(args, **options)
            if self.tools is None or args[:2] == ("node", "-e") and self.browsers is None:
                raise FileNotFoundError(args[0])
            return self.tools

        self.enterContext(patch.object(check.subprocess, "check_output", output))
        self.enterContext(patch.object(check.shutil, "which", return_value="/fixture/tool"))
        self.snapshot = self.enterContext(patch.object(check, "snapshot"))
        self.enterContext(patch.object(check, "integration", return_value=[]))
        self.gate = self.enterContext(patch.object(check, "run_gate"))
        # A hook or rebase exports GIT_DIR. These commits must never reach that repository.
        self.environment = {key: value for key, value in check.os.environ.items() if not key.startswith(("GIT_", "MPX_"))}
        self.environment |= {"GIT_CONFIG_GLOBAL": "/dev/null", "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
                             "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t"}
        self.enterContext(patch.dict(check.os.environ, self.environment, clear=True))
        self.environment = check.os.environ
        self.demo = self.root / ".local/demo/a.flac"
        self.demo.parent.mkdir(parents=True)
        self.demo.write_bytes(b"one")
        self.git("init", "-qb", "main")
        self.commit(".gitignore", ".local\n")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.git("switch", "-qc", "topic")
        self.commit("a", "topic")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True, stdout=subprocess.DEVNULL)

    def commit(self, name, text):
        (self.root / name).write_text(text)
        self.git("add", name)
        self.git("commit", "-qm", name)

    def ran(self, *mode):
        self.gate.reset_mock()
        with patch.object(check.sys, "argv", ["check.py", *(mode or ("--ci",))]):
            check.main()
        return self.gate.called

    def fails(self, *mode):
        self.gate.side_effect = subprocess.CalledProcessError(1, ["node"])
        with self.assertRaises(subprocess.CalledProcessError):
            self.ran(*mode)
        self.gate.side_effect = None

    def merge(self, *, landed=True):
        self.git("switch", "-q", "main")
        self.git("merge", "-q", "--no-ff", "-m", "merge", "topic")
        if landed:
            self.git("update-ref", "refs/remotes/origin/main", "HEAD")

    def test_identical_landed_merge_is_the_only_reuse(self):
        self.assertTrue(self.ran())
        self.assertTrue(self.ran(), "the same branch commit always runs again")
        self.merge(landed=False)
        self.assertTrue(self.ran(), "a test merge of an open pull request")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.assertFalse(self.ran())
        self.assertIn("same source tree", self.log.getvalue())
        self.environment["MPX_FRESH"] = "1"
        self.assertTrue(self.ran())

    def test_a_newer_failure_cancels_the_pass(self):
        for mode in ((), ("check",)):  # The whole gate, or only its source checks.
            self.assertTrue(self.ran())
            with patch.object(check.argparse.ArgumentParser, "parse_args", return_value=check.argparse.Namespace(
                    ci=not mode, integration=False, time_native=None)):
                self.fails()
            self.merge()
            self.assertTrue(self.ran(), "failed on the branch after it passed")
            self.assertFalse(self.ran(), "the merge itself passed since")
            self.environment["MPX_FRESH"] = "1"
            self.fails()
            del self.environment["MPX_FRESH"]
            self.assertTrue(self.ran(), "failed on the merge after the branch passed")
            self.git("switch", "-q", "topic")
            self.commit(f"next{len(mode)}", "another change")

    def test_a_failure_with_other_tools_or_settings_counts(self):
        def tool(): self.tools = "tool 2"
        def missing(): self.tools = None
        def setting(): self.environment["MPX_CHECK_JOBS"] = "1"
        def unreadable(): (self.root / f".git/mpx-gates/{check.git('rev-parse', 'HEAD')}-other.json").write_text("")
        for number, change in enumerate((tool, missing, setting, unreadable)):
            with self.subTest(change.__name__):
                self.assertTrue(self.ran())
                before = dict(self.environment)
                change()
                if change is not unreadable:
                    self.fails()
                self.tools = "tool 1"
                self.environment.clear()
                self.environment.update(before)
                self.merge()
                self.assertTrue(self.ran())
                self.git("switch", "-q", "topic")
                self.commit(f"more{number}", "another change")

    def test_an_agents_own_path_folder_does_not_prevent_reuse(self):
        self.assertTrue(self.ran())
        self.merge()
        self.environment["PATH"] = "/session/1:" + self.environment["PATH"]
        self.assertFalse(self.ran())
        with patch.object(check.shutil, "which", return_value="/session/1/node"):
            self.assertTrue(self.ran(), "a tool found elsewhere")

    def test_a_failure_of_a_parallel_run_wins(self):
        def other(*args, **options):
            check.Results(check.git("rev-parse", "HEAD")).record("failed")
        self.gate.side_effect = other
        self.assertTrue(self.ran())
        self.gate.side_effect = None
        self.merge()
        self.assertTrue(self.ran())

    def test_a_skip_still_refuses_what_a_full_run_refuses(self):
        self.assertTrue(self.ran())
        self.merge()
        self.assertFalse(self.ran())
        self.browsers = None
        self.assertTrue(self.ran(), "a browser that does not start needs the full run")
        self.browsers = "start"
        self.assertFalse(self.ran())
        self.snapshot.side_effect = SystemExit("Refusing linked or non-regular input")
        with self.assertRaisesRegex(SystemExit, "linked"):
            self.ran()
        self.snapshot.side_effect = None
        moved = self.root / ".local/moved"
        self.demo.parent.rename(moved)
        self.demo.parent.symlink_to(moved)
        self.assertTrue(self.ran(), "the full run refuses this link itself")
        self.demo.parent.unlink()
        moved.rename(self.demo.parent)
        self.assertTrue(self.ran())
        self.assertFalse(self.ran())
        (self.root / ".local").rename(self.root / ".git/moved")
        (self.root / ".local").symlink_to(self.root / ".git/moved")
        (self.root / ".git/info").mkdir(exist_ok=True)
        (self.root / ".git/info/exclude").write_text(".local\n")  # Git does not report this link.
        with self.assertRaisesRegex(SystemExit, "synthetic demo"):
            self.ran()

    def test_merge_without_an_earlier_pass_runs(self):
        self.merge()
        self.assertTrue(self.ran())

    def test_a_result_is_kept_only_when_nothing_moved(self):
        def fail(*args, **options): raise subprocess.CalledProcessError(1, ["node"])
        def edit(*args, **options): (self.root / "a").write_text("changed while running")
        def upgrade(*args, **options): self.tools = "tool 2"
        def fixture(*args, **options): self.demo.write_bytes(b"two")
        for change in (fail, edit, upgrade, fixture):
            self.gate.side_effect = change
            try:
                self.assertTrue(self.ran())
            except subprocess.CalledProcessError:
                self.assertIs(change, fail)
            self.assertFalse(self.passes(), change.__name__)
            self.git("checkout", "-q", "a")
        self.gate.side_effect = None
        (self.root / "extra").touch()
        self.assertTrue(self.ran())
        self.assertFalse(self.passes())
        (self.root / "extra").unlink()
        self.assertTrue(self.ran())
        self.assertTrue(self.passes())

    def passes(self):
        return [path for path in (self.root / ".git/mpx-gates").glob("*") if "passed" in path.read_text()]

    def test_a_missing_tool_never_fails_a_passing_gate(self):
        self.tools = None
        self.assertTrue(self.ran())
        self.assertIn("cannot be reused", self.log.getvalue())
        self.merge()
        self.assertTrue(self.ran())

    def test_a_fixture_behind_a_link_keeps_no_result(self):
        (self.root / ".local/other").mkdir()
        self.demo.with_name("album").symlink_to(self.root / ".local/other")
        self.assertTrue(self.ran())
        self.merge()
        self.assertTrue(self.ran())

    def test_any_difference_runs_the_gate(self):
        def dirty(): (self.root / "a").write_text("edited")
        def untracked(): (self.root / "new").touch()
        def tools(): self.tools = "tool 2"
        def setting(): self.environment["MPX_CHECK_JOBS"] = "1"
        def home(): self.environment["XDG_CACHE_HOME"] = "/other"
        def path(): self.environment["PLAYWRIGHT_BROWSERS_PATH"] = "/other"
        def fixture(): self.demo.write_bytes(b"two")
        def hidden():
            self.git("update-index", "--skip-worktree", "a")
            (self.root / "a").write_text("edited")
        def later(): self.commit("b", "after the merge")
        self.assertTrue(self.ran())
        self.merge()
        self.assertFalse(self.ran())
        for change in (dirty, untracked, tools, setting, home, path, fixture, hidden, later):
            before = dict(self.environment)
            change()
            self.assertTrue(self.ran(), change.__name__)
            self.git("update-index", "--no-skip-worktree", "a")
            self.git("reset", "-q", "--hard")
            self.git("clean", "-qf")
            self.demo.write_bytes(b"one")
            self.tools = "tool 1"
            for key in set(self.environment) - set(before):
                del self.environment[key]

    def test_moved_base_runs_the_gate(self):
        self.assertTrue(self.ran())
        self.git("switch", "-q", "main")
        self.commit("c", "another change landed first")
        self.merge()
        self.assertTrue(self.ran())
