"""Offline checks for a trusted local MPX checkout."""

import argparse
import ctypes
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import threading
import time


ROOT = Path(__file__).resolve().parents[1]

# Explicit public inputs. Never walk the repository, export Git state or copy
# private runtime data into the scan. Update this list when adding source.
PUBLIC = {
    "": ("Makefile", "MPX.command", "MPX.cmd", "README.md", "AGENTS.md", "CONTRIBUTING.md",
         ".gitignore", ".gitattributes"),
    ".github": ("pull_request_template.md",),
    ".github/ISSUE_TEMPLATE": ("work-item.md",),
    "docs": ("icon.md", "listener.md", "guide.html", "updates.md", "project.md", "history.md", "scale.md", "media-controls.md", "listening-tools.md", "android.md", "release.md", "alpha.md", "recovery.md", "offline.md", "gapless.md", "continuity.md", "continuous.md", "device.md", "flux.md", "playback-validation.md", "gallery.md",
             "architecture.md", "organizing.md", "portable.md", "storage.md", "ci.md", "listening-research.md",
             "macos.md", "ownership.md", "transfer.md", "verification.md", "cluster.md", "container.md", "threat-model.md"),
    "docs/icon": ("colors.tokens.json", "wizard.txt", "six.png", "wizard-day.png", "wizard-night.png",
                  "wizard-day.gif", "wizard-night.gif", "palette.svg"),
    "src": ("session_cli.rs", "version.rs", "wizard.rs", "continuous.rs", "output.rs", "transport.rs", "intake_transfer.rs",
             "audio_tests.rs", "catalog.rs", "catalog_tests.rs", "codec.rs", "desktop.rs", "extra.rs", "flac.rs", "json.rs", "mac.rs", "main.rs", "organize.rs", "playlists.rs", "probe.rs", "room.rs", "runtime.rs", "scale_tests.rs", "storage.rs"),
    "src/mac": ("intake.rs", "tags.rs", "publish.rs", "choose.rs", "assets.rs", "bridge.rs", "native.rs", "objc.rs", "tasks.rs"),
    "src/probe": ("aac.rs", "aiff.rs", "ape.rs", "asf.rs", "flac.rs", "mp3.rs", "mp4.rs", "ogg.rs", "tests.rs", "wave.rs"),
    "src/runtime/listener": ("selection.rs",),
    "src/runtime": ("listener.rs", "listener_tests.rs", "activity.rs", "bootstrap.rs", "linux.rs", "proxy.rs", "tests.rs"),
    "mpx": ("__init__.py", "__main__.py", "catalog.py", "probe.py",
            "service.py", "sleeves.py", "runtime.py"),
    "tests": ("test_icon.py", "test_updates.py", "insights.cjs", "history.cjs", "test_scale.py", "weight.cjs", "listening.cjs", "dsp.cjs", "profiles.cjs", "sound-check.cjs", "test_intake_transfer.py", "intake.cjs", "toolbar.cjs", "test_distribution.py", "test_android.py", "test_rehearse.py", "automatic.cjs", "normal-play.cjs", "blocks.cjs", "rolling.cjs", "queue-store.cjs", "copy-isolation.cjs", "queue-player.cjs",
              "test_check.py", "test_recovery.py", "gapless.cjs", "offline.cjs", "test_watch.py", "stress.py", "join.py", "test_flux_plan.py",
             "__init__.py", "visual.cjs", "large.cjs", "organize.cjs", "test_folder.py", "test_migration.py", "collection.cjs", "slow.cjs", "lyric-versions.cjs", "portable.cjs", "test_portable.py", "player.cjs", "test_probe.py", "test_server.py",
              "test_transfer.py", "test_runtime.py", "test_reconcile.py", "test_image.py", "recovery.cjs"),
    "tools": ("icon.py", "guide.cjs", "guide.py", "updates.py", "scale.py", "intake_transfer.py", "distribute.py", "rehearse.py", "recovery.py", "watch.py", "version.py", "preview.py", "flux_plan.py",
             "migrate.py", "portable.py", "bundle.py", "bench.py", "check.py", "delivery.sh", "client.cjs", "demo.py", "play", "play-cluster",
              "transfer.py"),
    "packaging/android": ("AndroidManifest.xml", "PlayerActivity.java", "build.py"),
    "packaging/android/res/drawable": ("icon.xml", "icon_sky.xml", "icon_wizard.xml", "icon_mono.xml"),
    "packaging/android/res/xml": ("extraction.xml",),
    "packaging/macos": ("Info.plist", "folder.py", "Mark.icns", "Assets.car", "icon-night.webp", "icon-silver.webp", "icon-graphite.webp", "icon-amethyst.webp", "icon-ultraviolet.webp", "MPX.m", "native.sh", "desktop.cjs", "build.sh"),
    "packaging": ("build.py", "verify.py", "smoke.sh"),
    "deploy/flux": ("library.yaml.in",),
    "deploy": ("namespace.yaml", "verify-storage.sh", "verify.sh", "library.json", "reconcile.py"),
    "deploy/mpx-storage": ("values.schema.json", "Chart.yaml", "values.yaml"),
    "deploy/mpx-storage/templates": ("_helpers.tpl", "claims.yaml"),
    "deploy/mpx": ("values.schema.json", "Chart.yaml", "values.yaml"),
    "deploy/mpx/templates": ("_helpers.tpl", "deployment.yaml", "networkpolicy.yaml"),
    "web": ("favicon.svg", "wizard.png", "insights.css", "history.js", "insights.js", "sound.js", "guide.js", "icons.js", "sound.css", "dsp.js", "profiles.js", "intake.js", "intake.css", "gapless.js", "app.js", "visual.js", "organize.js", "organize.css", "lists.js", "lists.css", "explore.js", "explore.css", "sources.js", "portable.js", "index.html", "local.js", "style.css"),
}


# These take longest, so each has its own lane. The others share one.
SLOW_MODULES = ("test_intake_transfer", "test_runtime", "test_transfer")


def snapshot(dest):
    paths = []
    for folder, names in PUBLIC.items():
        source = ROOT / folder
        if not stat.S_ISDIR(source.lstat().st_mode):
            raise SystemExit(f"Expected a real source directory: {folder}")
        # A new test or module must never silently disappear from the gate.
        if folder:
            for entry in source.iterdir():
                if (entry.name not in names and not entry.name.startswith(".")
                        and entry.suffix in {".py", ".rs", ".js", ".mjs", ".cjs", ".sh"}):
                    raise SystemExit(f"Review new source in {folder}/ and update PUBLIC")
        (dest / folder).mkdir(parents=True, exist_ok=True)
        for name in names:
            rel = Path(folder) / name
            path = ROOT / rel
            info = path.lstat()
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                raise SystemExit(f"Refusing linked or non-regular input: {rel}")
            data = path.read_bytes()
            if path.suffix == ".md" and not data.decode("utf-8").strip():
                raise SystemExit(f"Empty required document: {rel}")
            (dest / rel).write_bytes(data)
            paths.append(rel)
    return paths


def job_limit():
    setting = os.environ.get("MPX_CHECK_JOBS", "auto")
    if setting not in ("auto", "1", "2", "3"):
        raise SystemExit("MPX_CHECK_JOBS must be auto, 1, 2 or 3")
    return setting


def linux_capacity(cpus, proc=Path("/proc"), root=Path("/sys/fs/cgroup")):
    """Intersect affinity and host memory with each visible cgroup v2 limit."""
    mem = re.search(rb"^MemAvailable:[ \t]+(0|[1-9]\d{0,19}) kB\n", (proc / "meminfo").read_bytes(), re.M)
    group = re.fullmatch(rb"0::/([a-zA-Z0-9_.:@-]+(?:/[a-zA-Z0-9_.:@-]+)*)?\n",
                         (proc / "self/cgroup").read_bytes())
    if not mem or not group:
        raise ValueError
    parts = group[1].decode("ascii").split("/") if group[1] else []
    if "." in parts or ".." in parts:
        raise ValueError
    available = int(mem[1]) // 1024
    cpus = min(cpus, len(os.sched_getaffinity(0)))
    directory = root

    # Only the hierarchy root may omit limits. Require complete kernel
    # records, including the LF, even for unlimited bandwidth or memory.
    def record(name, pattern):
        try:
            data = (directory / name).read_bytes()
        except FileNotFoundError:
            if directory == root and name in ("cpu.max", "memory.max"):
                return None
            raise
        match = re.fullmatch(pattern + rb"\n", data)
        if not match:
            raise ValueError
        return match

    for part in ["", *parts]:
        directory = directory / part
        if not stat.S_ISDIR(directory.lstat().st_mode):
            raise ValueError
        (directory / "cgroup.controllers").stat()
        cpu = record("cpu.max", rb"(max|[1-9]\d{0,19}) ([1-9]\d{0,19})")
        if cpu and cpu[1] != b"max":
            cpus = min(cpus, int(cpu[1]) // int(cpu[2]))
        limit = record("memory.max", rb"(max|0|[1-9]\d{0,19})")
        if limit and limit[1] != b"max":
            used = record("memory.current", rb"(0|[1-9]\d{0,19})")
            available = min(available, max(0, int(limit[1]) - int(used[1])) >> 20)
    return cpus, available


def capacity():
    """Logical CPUs and available MiB. Unknown limits permit only serial work."""
    try:
        cpus = getattr(os, "process_cpu_count", os.cpu_count)()
        if not cpus:
            raise ValueError
        if sys.platform == "darwin":
            def probe(*cmd):
                return subprocess.check_output(cmd, text=True, timeout=3,
                                               env={"LC_ALL": "C"}, stderr=subprocess.DEVNULL)

            if probe("/usr/sbin/sysctl", "-n", "kern.memorystatus_vm_pressure_level") != "1\n":
                return cpus, 0, "pressure"
            vm = probe("/usr/bin/vm_stat")
            size = re.search(r"page size of ([1-9][0-9]*) bytes", vm)

            def pages(kind):
                value, = re.findall(rf"^Pages {kind}:(.*)$", vm, re.M)
                if not re.fullmatch(r"[ \t]+(?:0|[1-9][0-9]{0,19})\.", value):
                    raise ValueError
                return int(value[:-1])

            if size:
                # vm_stat subtracts speculative pages from its displayed free count.
                count = pages("free") + pages("speculative")
                return cpus, int(size[1]) * count >> 20, "normal"
        elif sys.platform == "linux":
            return (*linux_capacity(cpus), "cgroup-v2")
    except (AttributeError, OSError, ValueError, subprocess.SubprocessError):
        pass
    return 0, 0, "unknown"


def build_workers(setting, targets):
    cpus, mib, status = capacity()
    limit = targets if setting == "auto" else int(setting)
    # rustc can itself use several threads. Leave memory for the host.
    workers = max(1, min(limit, targets, cpus // 2, (mib - 1024) // 2048))
    print(f"Native builds: requested={setting} capacity={status} cpus={cpus} available_mib={mib} "
          f"targets={targets} workers={workers}", flush=True)
    return workers


# Compilers use every processor. Other gates on this machine may be running
# tests that must keep time, so builds only take what those leave.
GENTLY = ("nice", "-n", "10")


def compile_batch(work, compiler, env, targets, workers, *, publish):
    started = time.monotonic()
    with tempfile.TemporaryDirectory(dir=work) as tmp:
        # The compilations share only immutable snapshot inputs. Isolate
        # same-crate intermediates, compiler caches and the import binding.
        def build(name):
            directory = Path(tmp) / name
            directory.mkdir()
            build_env = dict(env, HOME=str(directory), TMPDIR=str(directory))
            if name == "native-import-tests":
                build_env["MPX_NATIVE_IMPORT"] = str(work / "mpx-fixture-launcher")
            start = time.monotonic()
            try:
                subprocess.run([*GENTLY, compiler, "--edition=2021", *targets[name], "src/main.rs",
                                "-o", directory / name], cwd=work, env=build_env,
                               stdin=subprocess.DEVNULL, check=True, timeout=600)
                info = (directory / name).lstat()
                if not stat.S_ISREG(info.st_mode) or not info.st_size or info.st_nlink != 1:
                    raise OSError("invalid compiler output")
            except (OSError, subprocess.SubprocessError):
                print(f"Native build failed: {name}", file=sys.stderr, flush=True)
                raise
            return time.monotonic() - start

        if workers == 1:
            times = list(map(build, targets))
        else:
            with ThreadPoolExecutor(max_workers=workers) as pool:
                times = list(pool.map(build, targets))
        # Join even on failure. Publish only after the entire batch passed.
        for name, elapsed in zip(targets, times, strict=True):
            if publish:
                (Path(tmp) / name / name).replace(work / name)
            print(f"Native build: {name} seconds={elapsed:.3f}", flush=True)
    print(f"Native batch: workers={workers} seconds={time.monotonic() - started:.3f}", flush=True)


def reclaimable():
    """MiB that macOS can hand out now, by the kernel's own percentage. Free pages
    alone leave out the file cache, which can be most of an idle Mac's memory."""
    try:
        size, level = map(int, subprocess.check_output(
            ["/usr/sbin/sysctl", "-n", "hw.memsize", "kern.memorystatus_level"], text=True, timeout=3,
            env={"LC_ALL": "C"}, stderr=subprocess.DEVNULL).split())
        return (size * level // 100 >> 20) if 0 <= level <= 100 else 0
    except (OSError, ValueError, subprocess.SubprocessError):
        return 0


def lane_workers(setting, lanes):
    """Browser and unit test lanes average under one core and 1 GiB each."""
    cpus, mib, status = capacity()
    if status == "normal":
        mib = max(mib, reclaimable())
    limit = lanes if setting == "auto" else int(setting)
    workers = max(1, min(limit, lanes, cpus // 2, (mib - 1024) // 1024))
    print(f"Test lanes: requested={setting} capacity={status} lanes={lanes} workers={workers}", flush=True)
    return workers


def idle_cores(sample=0.2):
    """Processors that were idle just now. Other systems report all of them."""
    count = os.cpu_count() or 1
    if sys.platform != "darwin":
        return count
    system = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
    system.mach_host_self.restype = ctypes.c_uint32

    def ticks():  # user, system, idle, nice
        values, size = (ctypes.c_uint32 * 4)(), ctypes.c_uint32(4)
        if system.host_statistics(system.mach_host_self(), 3, values, ctypes.byref(size)):
            raise OSError("CPU counters unavailable")
        return list(values)

    before = ticks()
    time.sleep(sample)
    spent = [(after - start) % (1 << 32) for start, after in zip(before, ticks())]
    return count * spent[2] / max(1, sum(spent))


def run_lanes(lanes, workers):
    """Run independent lanes side by side. Steps in a lane keep their order.

    A lane starts when three processors are idle, no other lane is running or it
    waited ten seconds. A busy machine so spreads the starts, which keeps the
    sound tests on time and leaves room for other work.

    A step is (label, command, options). It prints its own output in one piece,
    also when it fails or times out. After a failure no further step starts, and
    running ones are joined. Output goes through a file, so a helper process that
    outlives its step cannot hold the gate open.
    """
    printing, failed = threading.Lock(), threading.Event()
    door, running = threading.Lock(), []

    def lane(steps):
        with door:
            patience = time.monotonic() + 10
            while running and not failed.is_set() and idle_cores() < 3 and time.monotonic() < patience:
                time.sleep(0.5)
            running.append(steps)
        try:
            run(steps)
        finally:
            running.remove(steps)

    def run(steps):
        for label, args, options in steps:
            if failed.is_set():
                return
            started, result = time.monotonic(), "FAILED"
            with tempfile.TemporaryFile() as log:
                try:
                    subprocess.run(args, check=True, stdout=log, stderr=subprocess.STDOUT, **options)
                    result = "passed"
                finally:
                    if result == "FAILED":
                        failed.set()
                    log.seek(0)
                    with printing:
                        print(f"== {label}: {result} in {time.monotonic() - started:.1f}s", flush=True)
                        sys.stdout.write(log.read().decode("utf-8", "replace"))
                        sys.stdout.flush()

    with ThreadPoolExecutor(max_workers=workers) as pool:
        for result in [pool.submit(lane, steps) for steps in lanes]:
            result.result()


def native(work, env, *, test=False, jobs="auto", timing=None):
    compiler = shutil.which("rustc", path=env["PATH"])
    if not compiler:
        raise SystemExit("Install rustc 1.84 or newer")
    # Only toolchain selection needs the caller's rustup settings.
    lookup = {key: os.environ[key] for key in ("HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN")
              if key in os.environ}
    root = subprocess.check_output([compiler, "--print", "sysroot"], text=True, stdin=subprocess.DEVNULL,
                                   env=dict(lookup, PATH=env["PATH"], RUSTUP_AUTO_INSTALL="0"),
                                   timeout=30).strip()
    if (Path(root) / "bin/rustc").is_file():
        compiler = Path(root) / "bin/rustc"
    build_env = dict(PATH=env["PATH"], RUSTUP_AUTO_INSTALL="0", TZ="UTC",
                     PYTHONNOUSERSITE="1", PYTHONDONTWRITEBYTECODE="1")
    if sys.platform == "darwin":
        build_env["DYLD_LIBRARY_PATH"] = str(Path(root) / "lib")
    optimized = ["-C", "opt-level=3", "-Dwarnings"]
    targets = {}
    if test:
        targets["native-tests"] = [*optimized, "--test"]
    targets["mpx-player"] = [*optimized, "-C", "panic=abort", "-C", "strip=symbols"]
    if test and sys.platform == "darwin":
        targets["native-import-tests"] = ["-Dwarnings", "--test"]

    order = (jobs,)
    if timing:
        order = ("1", jobs) if timing == "serial-first" else (jobs, "1")
    for setting in order:
        workers = build_workers(setting, len(targets)) if test else 1
        compile_batch(work, compiler, build_env, targets, workers, publish=not timing)
    if timing:
        return

    if test:
        out = work / "native-tests"
        subprocess.run([out, "--quiet"], cwd=work, env=env, check=True)
        if sys.platform == "darwin":
            # Keep subprocesses out of parallel tests that depend on pipe EOF.
            syntax = subprocess.run(
                [out, "--ignored", "--exact", "mac::assets::tests::embedded_player_javascript_parses"],
                cwd=work, env=env, stdout=subprocess.PIPE, text=True)
            print(syntax.stdout, end="")
            syntax.check_returncode()
            if "1 passed;" not in syntax.stdout:
                raise SystemExit("Missing Mac embedded player syntax check")
            demo = ROOT / ".local/demo"
            if demo.is_dir() and not demo.is_symlink():
                paths = sorted(path for path in demo.glob("*/*.flac")
                               if path.resolve() == path and path.stat().st_size < 16 << 20)
                if not paths:
                    raise SystemExit("Missing FLAC import fixture")
                verified = subprocess.run(
                    [out, "--ignored", "--exact", "mac::intake::tests::reviewed_copy_round_trip"],
                    cwd=work, env={**env, "MPX_INTAKE_FIXTURE": str(paths[0])},
                    stdout=subprocess.PIPE, text=True)
                print(verified.stdout, end="")
                verified.check_returncode()
                if "1 passed;" not in verified.stdout:
                    raise SystemExit("Missing Mac file import test")
                if shutil.which("ffmpeg", path=env["PATH"]):
                    audio = subprocess.run(
                        [out, "--ignored", "--exact", "--nocapture", "audio_tests::verify_audio"],
                        cwd=ROOT, env=env, stdout=subprocess.PIPE, text=True, timeout=120)
                    print(audio.stdout, end="")
                    audio.check_returncode()
                    if "1 passed;" not in audio.stdout:
                        raise SystemExit("Missing native audio verification")
        subprocess.run([out, "--ignored", "--nocapture", "synthetic_100k"], cwd=work, env=env, check=True)
        subprocess.run([out, "--ignored", "--nocapture", "full_catalog_100k"], cwd=work, env=env, check=True)
    return work / "mpx-player"


def check_hosted_import(work, env, tests, player):
    # The test binary is bound only to this throwaway launcher. The real
    # CLI sender and protocol receiver run over pipes with no network job.
    dest = work / "incoming"
    dest.mkdir(mode=0o700)
    launcher = work / "mpx-fixture-launcher"
    args = shlex.join([str(work / "fixture.lock"), "/usr/bin/true", "--",
                       sys.executable, "-IB", str(work / "tools/transfer.py"), "receive", str(dest)])
    with launcher.open("x", encoding="utf-8") as script:
        script.write('#!/bin/sh\nset -eu\n[ "$MPX_IMPORT_PARENT" = "$PPID" ]\n'
                     f'exec {shlex.quote(str(player))} intake-transfer "$1" {args}\n')
    launcher.chmod(0o700)
    result = subprocess.run(
        [tests, "--ignored", "--exact", "mac::intake::tests::hosted_copy_through_fixture_launcher"],
        cwd=work, env={**env, "TMPDIR": str(work)}, check=True, timeout=30,
        stdout=subprocess.PIPE, text=True)
    print(result.stdout, end="")
    copies = list((dest / "MPX Imports").glob("*.flac"))
    if ("1 passed;" not in result.stdout or len(copies) != 1 or
            copies[0].read_bytes() != b"reviewed fixture"):
        raise SystemExit("Mac confirmed import did not reach the test receiver")


def run_gate(work, env, jobs, timing=None, extra=lambda player: []):
    paths = snapshot(work)
    if (ROOT / ".git").exists():
        files = subprocess.check_output(["git", "ls-files", "--cached", "-z"],
                                        cwd=ROOT, env=env)
        if set(files.rstrip(b"\0").split(b"\0")) != {os.fsencode(path) for path in paths}:
            sys.exit("Tracked files differ from the public manifest. Review coverage before continuing.")
    print(f"Gitleaks: {len(paths)} public files", flush=True)
    subprocess.run(["gitleaks", "dir", "--redact=100", "--no-banner",
                    "--no-color", "--ignore-gitleaks-allow", "."],
                   cwd=work, env=env, check=True)

    # Audit the exact staged compiler inputs before uploading any archive.
    runpy.run_path(str(work / "packaging/build.py"))["sources"]()
    player = native(work, env, test=True, jobs=jobs, timing=timing)
    if timing:
        return
    if sys.platform == "darwin":
        check_hosted_import(work, env, work / "native-import-tests", player)
    env = {**env, 'MPX_TEST_BINARY': str(player)}
    release = runpy.run_path(str(work / "tools/version.py"))["check"]()
    actual = subprocess.check_output([env["MPX_TEST_BINARY"], "--version"], env=env, text=True)
    if actual != f"MPX {release}\n":
        sys.exit("Native release metadata drift")
    syntax = []
    for rel in paths:
        if rel.suffix == ".py":
            compile((work / rel).read_bytes(), str(rel), "exec", dont_inherit=True)
        elif rel.suffix in {".js", ".mjs", ".cjs"}:
            mode = "commonjs" if rel.suffix == ".cjs" else "module"
            syntax.append((f"syntax {rel}", ["node", "--check", f"--input-type={mode}"],
                           dict(input=(work / rel).read_bytes(), cwd=work, env=env)))
    subprocess.run(["shellcheck", "--norc", "MPX.command", "packaging/macos/build.sh", "packaging/macos/native.sh", "deploy/verify-storage.sh", "tools/play", "tools/play-cluster", "deploy/verify.sh", "tools/delivery.sh", "packaging/smoke.sh"], cwd=work, env=env, check=True)
    lanes = [*unit_lanes(work, env), syntax, *extra(player)]
    run_lanes(lanes, lane_workers(jobs, len(lanes)))


def unit_lanes(work, env):
    """One process per test module. Every module that discovery would load runs."""
    tests = work / "tests"
    modules = sorted(path.stem for path in tests.glob("test*.py"))
    if not modules:
        raise SystemExit("Missing Python tests")
    if (tests / "__init__.py").read_bytes().strip() or list(tests.glob("*/__init__.py")):
        raise SystemExit("Keep tests in tests/test*.py. Tests in a package would not run.")
    steps = {name: (name, [sys.executable, "-B", "-m", "unittest", "-v", f"tests.{name}"], dict(cwd=work, env=env))
             for name in modules}
    slow = [[steps.pop(name)] for name in SLOW_MODULES if name in steps]
    return [*slow, list(steps.values())]


def fixtures():
    """The synthetic library and tools that the player suites need."""
    demo = ROOT / ".local" / "demo"
    if (demo.parent.is_symlink() or demo.is_symlink() or not demo.is_dir()
            or not any(demo.iterdir())):
        raise SystemExit("Expected the existing synthetic demo in .local/demo")
    for exe in ("ffmpeg", "ffprobe"):
        if not shutil.which(exe):
            raise SystemExit(f"Missing local prerequisite: {exe}")
    return demo


def integration(work, env, player=None):
    """Lanes for the player suite. Builds the player unless the gate just did."""
    demo = fixtures()
    # The player reads its reference FLAC relative to cwd and writes screenshots
    # there. Every lane has its own index and queue in the disposable folder.
    local = work / ".local"
    local.mkdir()
    (local / "demo").symlink_to(demo, target_is_directory=True)
    subprocess.run([sys.executable, "-IB", "tools/bundle.py"], cwd=ROOT, env=env, check=True)
    snapshot(work)
    binary = player or native(work, env)

    def python(name, *args, cwd=work):
        return name, [sys.executable, "-IB", name, *args], dict(cwd=cwd, env=env, timeout=100)

    def page(name, *args, cwd=ROOT, timeout=120):
        label = " ".join([name, *(arg for arg in args if arg in ("--webkit", "webkit", "chromium"))])
        return label, ["node", ROOT / f"tests/{name}.cjs", *args], dict(cwd=cwd, env=env, timeout=timeout)

    def played(name, *args, timeout):
        return page(name, *args, cwd=work, timeout=timeout)

    def new(name, deferred=False):
        dst = local / name
        subprocess.run([binary, "index", demo, dst, *(["--defer-hash"] if deferred else [])],
                       cwd=work, env=env, check=True)
        return [binary, "serve", dst]

    mac = sys.platform == "darwin"
    return [
        [played("player", *new("player"), timeout=120)],
        [played("collection", *new("folder", True), "--hosted", *new("server"),
                "--queue", *new("queue"), "--slow", *new("slow", True), timeout=100)],
        [page("sound-check", "webkit")],
        [page("sound-check", "chromium")],
        *([[played("toolbar", *new("toolbar"), timeout=90)]] if mac else []),
        [played("queue-player", *new("saturated", True), timeout=90)],
        [page("portable"), page("gapless", "--browser")],
        [played("large", timeout=150), played("normal-play", *new("normal-play"), timeout=120)],
        [played("offline", *new("offline"), timeout=150), played("organize", *new("organizer"), timeout=90)],
        [played("copy-isolation", *new("isolation"), timeout=150),
         *([played("copy-isolation", "--webkit", *new("webkit-isolation"), timeout=150)] if mac else [])],
        [page("weight", timeout=30), page("profiles", timeout=30),
         *(page(name) for name in ("insights", "history", "intake", "blocks", "rolling", "automatic", "queue-store"))],
        [python("tests/join.py", binary, demo), python("tests/stress.py", binary, demo),
         python("tools/rehearse.py", binary, demo, cwd=ROOT)],
    ]


def git(*args):
    return subprocess.check_output(["git", "--no-replace-objects", *args], cwd=ROOT, text=True,
                                   stdin=subprocess.DEVNULL).strip()


def clean_head():
    """The checked-out commit when nothing differs from it, otherwise None."""
    # Git leaves files marked "skip worktree" or "assume unchanged" out of status.
    hidden = any(line[0] != "H" for line in git("ls-files", "-v").splitlines())
    return None if hidden or git("status", "--porcelain", "--untracked-files=normal") else git("rev-parse", "HEAD")


def merged_topic():
    """The branch commit whose exact tree this clean, landed merge has, otherwise None.

    Only merges on the fetched main count. A reviewer's test merge of an open
    pull request runs the whole gate."""
    head, main = clean_head(), git("for-each-ref", "--format=%(objectname)", "refs/remotes/origin/main")
    if not head or not main or head not in git("rev-list", "--first-parent", "-n500", main).split():
        return None
    parents = git("rev-list", "--parents", "-n1", head).split()[1:]
    same = len(parents) == 2 and git("rev-parse", f"{head}^{{tree}}") == git("rev-parse", f"{parents[1]}^{{tree}}")
    return parents[1] if same else None


# Everything the gate takes from its caller. Other variables never reach a step.
# PATH is bound by where it finds each tool: agents add a folder of their own to
# it in every session.
SETTINGS = ("PATH", "HOME", "NODE_PATH", "PLAYWRIGHT_BROWSERS_PATH", "XDG_CACHE_HOME", "KUBECONFORM_SCHEMA_DIR",
            "MPX_REQUIRE_SCHEMA", "MPX_CHECK_JOBS", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN")


# The package that the suites import, the core it loads and the core's browser list.
PLAYWRIGHT = """
const {dirname, join} = require('path'), own = require.resolve('playwright/package.json');
const core = require.resolve('playwright-core/package.json', {paths: [dirname(own)]});
[own, core, join(dirname(core), 'browsers.json')].map(file => file + require('fs').readFileSync(file)).join()"""


def ask(*command, timeout=30):
    return subprocess.check_output(command, cwd=ROOT, text=True, timeout=timeout, stdin=subprocess.DEVNULL,
                                   stderr=subprocess.DEVNULL)


def receipt(commit):
    """The name of this commit's result, or None if a pass could not be bound.

    The name binds the tools, browser packages, settings, schemas and synthetic
    library that the gate uses, besides the commit itself."""
    tools = (("rustc", "-vV"), ("node", "--version"), ("shellcheck", "--version"), ("gitleaks", "version"),
             ("helm", "version"), ("kubeconform", "-v"), ("yq", "--version"), ("jq", "--version"),
             ("bash", "--version"), ("make", "--version"), ("git", "--version"), ("ffmpeg", "-version"), ("ffprobe", "-version"),
             ("node", "-p", PLAYWRIGHT))
    demo = ROOT / ".local/demo"
    try:
        seen = [sys.version, sqlite3.sqlite_version, *os.uname()[::2]]
        for tool in tools:
            seen += [shutil.which(tool[0]), ask(*tool)]
        for folder in (demo, Path(os.environ.get("KUBECONFORM_SCHEMA_DIR") or demo)):
            for path in (folder, *sorted(folder.rglob("*"))):
                if path.is_symlink():
                    return None
                if path.is_file():
                    seen.append(f"{path.relative_to(folder)} {hashlib.sha256(path.read_bytes()).hexdigest()}")
    except (OSError, subprocess.SubprocessError):
        return None
    seen += [f"{key}={os.environ.get(key)}" for key in SETTINGS if key != "PATH"]
    return f"{commit}-{hashlib.sha256(json.dumps(seen).encode()).hexdigest()[:32]}.json"


class Results:
    """The last results of some commits, shared by all worktrees.

    A new full run first drops every earlier result of its commits. A failure
    counts whatever its tools and settings were."""

    def __init__(self, *commits):
        self.folder = (ROOT / git("rev-parse", "--git-common-dir")).resolve() / "mpx-gates"
        self.commits = [commit for commit in commits if commit]

    def read(self, commit, name=None):
        found = []
        for path in self.folder.glob(name or commit + "-*.json"):
            try:
                found.append(json.loads(path.read_text()))
            except FileNotFoundError:
                pass
            except ValueError:
                found.append({"failed": "unreadable"})
        return found

    def failed(self):
        return any("failed" in result for commit in self.commits for result in self.read(commit))

    def passed(self, commit, name):
        """When the full run with exactly this name passed, unless one failed since."""
        return None if self.failed() else next((result.get("passed") for result in self.read(commit, name)), None)

    def drop(self):
        for commit in self.commits:
            for path in self.folder.glob(commit + "-*.json"):
                path.unlink(missing_ok=True)

    def record(self, result, name=None):
        self.folder.mkdir(exist_ok=True)
        for commit in self.commits:
            path = self.folder / (commit + name[len(commit):] if name else commit + "-failed.json")
            with tempfile.NamedTemporaryFile("w", dir=self.folder, delete=False) as file:
                json.dump({result: time.strftime("%Y-%m-%d %H:%M:%S %z")}, file)
            os.replace(file.name, path)


def ready():
    """The quick refusals of a full run, and whether both browsers start."""
    with tempfile.TemporaryDirectory(prefix="mpx-check-") as tmp:
        snapshot(Path(tmp))
    fixtures()
    try:
        ask("node", "-e", "const p=require('playwright');(async()=>{for(const b of [p.chromium,p.webkit])"
                          "await (await b.launch({headless:true})).close()})().catch(()=>process.exit(1))", timeout=60)
    except (OSError, subprocess.SubprocessError):
        return False
    return True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--integration", action="store_true")
    mode.add_argument("--ci", action="store_true", help="source checks, chart and player integration together")
    mode.add_argument("--time-native", choices=("serial-first", "serial-last"),
                      help="time two native builds on one audited snapshot without running the gate")
    args = parser.parse_args()
    if sys.version_info < (3, 12):
        raise SystemExit("Python 3.12+ required")
    os.umask(0o077)
    results = None
    if not args.time_native and (ROOT / ".git").exists() and (head := clean_head()):
        name, topic = receipt(head), merged_topic()
        results = Results(head, topic)
        if (args.ci and topic and name and os.environ.get("MPX_FRESH") != "1"
                and (when := results.passed(topic, topic + name[len(head):])) and ready()):
            print(f"MPX gate not repeated. This merge has the same source tree as {topic},\n"
                  f"which passed here at {when} with the same tools, settings and\n"
                  "fixtures. Run MPX_FRESH=1 make ci to repeat it.")
            return
        if args.ci:
            results.drop()
    try:
        full_run(args)
    except BaseException:
        if results:
            results.record("failed")
        raise
    # Keep a pass only if the commit, tools and fixtures are still those it started
    # with. If another run of the same source failed meanwhile, that failure counts.
    if args.ci and results and name and clean_head() == head and receipt(head) == name:
        results.record("passed", name)
    elif args.ci:
        print("This pass cannot be reused after a merge: the checkout changed, or a tool, setting or fixture\n"
              "changed or could not be identified.")


def full_run(args):
    with tempfile.TemporaryDirectory(prefix="mpx-check-") as tmp:
        work = Path(tmp).resolve()
        env = dict(PATH=os.environ["PATH"], HOME=str(work), RUSTUP_AUTO_INSTALL="0", PYTHONNOUSERSITE="1",
                   PYTHONDONTWRITEBYTECODE="1", TZ="UTC")
        browser = {**env, **{key: os.environ[key] for key in (
            "HOME", "NODE_PATH", "PLAYWRIGHT_BROWSERS_PATH", "XDG_CACHE_HOME") if key in os.environ}}
        jobs = job_limit()
        if args.integration:
            lanes = integration(work, browser)
            run_lanes(lanes, lane_workers(jobs, len(lanes)))
        elif args.ci:
            source, suite = (Path(tempfile.mkdtemp(prefix="mpx-check-", dir=work)) for _ in range(2))
            chart = [("chart", ["make", "chart"], dict(cwd=ROOT, env={
                key: os.environ[key] for key in SETTINGS if key in os.environ}))]
            run_gate(source, {**env, "HOME": str(source)}, jobs, extra=lambda player: [
                *integration(suite, browser, shutil.copy2(player, suite / "mpx-player")), chart])
        else:
            run_gate(work, env, jobs, args.time_native)
    if args.time_native:
        print("Native timing only. No test results.")
        return
    if not args.integration:
        print("MPX local checks passed")
    if args.integration or args.ci:
        print("MPX player integration passed")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as exc:
        sys.exit(f"{Path(exc.cmd[0]).name} failed (exit {exc.returncode})")
    except (OSError, subprocess.TimeoutExpired, UnicodeError) as exc:
        sys.exit(f"Check failed: {exc}")
