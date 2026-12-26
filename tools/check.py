"""Offline checks for a trusted local MPX checkout."""

import argparse
import os
import runpy
import shlex
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]

# Explicit public inputs. Never walk the repository, export Git state or copy
# private runtime data into the scan. Update this list when adding source.
PUBLIC = {
    "": ("Makefile", "MPX.command", "MPX.cmd", "README.md", "AGENTS.md", "CONTRIBUTING.md",
         ".gitignore", ".gitattributes"),
    ".github": ("pull_request_template.md",),
    ".github/ISSUE_TEMPLATE": ("work-item.md",),
    "docs": ("listener.md", "guide.html", "updates.md", "project.md", "history.md", "scale.md", "media-controls.md", "listening-tools.md", "android.md", "release.md", "alpha.md", "recovery.md", "offline.md", "gapless.md", "continuity.md", "continuous.md", "device.md", "flux.md", "playback-validation.md", "gallery.md",
             "architecture.md", "organizing.md", "portable.md", "storage.md", "ci.md", "listening-research.md",
             "macos.md", "ownership.md", "transfer.md", "verification.md", "cluster.md", "container.md", "threat-model.md"),
    "src": ("session_cli.rs", "version.rs", "continuous.rs", "output.rs", "transport.rs", "intake_transfer.rs",
             "audio_tests.rs", "catalog.rs", "catalog_tests.rs", "codec.rs", "desktop.rs", "extra.rs", "flac.rs", "json.rs", "mac.rs", "main.rs", "organize.rs", "playlists.rs", "probe.rs", "room.rs", "runtime.rs", "scale_tests.rs", "storage.rs"),
    "src/mac": ("intake.rs", "tags.rs", "publish.rs", "choose.rs", "assets.rs", "bridge.rs", "native.rs", "objc.rs", "tasks.rs"),
    "src/probe": ("aac.rs", "aiff.rs", "ape.rs", "asf.rs", "flac.rs", "mp3.rs", "mp4.rs", "ogg.rs", "tests.rs", "wave.rs"),
    "src/runtime/listener": ("selection.rs",),
    "src/runtime": ("listener.rs", "listener_tests.rs", "activity.rs", "bootstrap.rs", "linux.rs", "proxy.rs", "tests.rs"),
    "mpx": ("__init__.py", "__main__.py", "catalog.py", "probe.py",
            "service.py", "sleeves.py", "runtime.py"),
    "tests": ("test_updates.py", "insights.cjs", "history.cjs", "test_scale.py", "weight.cjs", "listening.cjs", "dsp.cjs", "profiles.cjs", "sound-check.cjs", "test_intake_transfer.py", "intake.cjs", "toolbar.cjs", "test_distribution.py", "test_android.py", "test_rehearse.py", "automatic.cjs", "normal-play.cjs", "blocks.cjs", "rolling.cjs", "queue-store.cjs", "copy-isolation.cjs", "queue-player.cjs",
              "test_recovery.py", "gapless.cjs", "offline.cjs", "test_watch.py", "stress.py", "join.py", "test_flux_plan.py",
             "__init__.py", "visual.cjs", "large.cjs", "organize.cjs", "test_folder.py", "test_migration.py", "collection.cjs", "slow.cjs", "lyric-versions.cjs", "portable.cjs", "test_portable.py", "player.cjs", "test_probe.py", "test_server.py",
              "test_transfer.py", "test_runtime.py", "test_reconcile.py", "test_image.py", "recovery.cjs"),
    "tools": ("guide.cjs", "guide.py", "updates.py", "scale.py", "intake_transfer.py", "distribute.py", "rehearse.py", "recovery.py", "watch.py", "version.py", "preview.py", "flux_plan.py",
             "migrate.py", "portable.py", "bundle.py", "bench.py", "check.py", "delivery.sh", "client.cjs", "demo.py", "play", "play-cluster",
              "transfer.py"),
    "packaging/android": ("AndroidManifest.xml", "PlayerActivity.java", "build.py"),
    "packaging/android/res/drawable": ("record.xml",),
    "packaging/android/res/xml": ("extraction.xml",),
    "packaging/macos": ("Info.plist", "folder.py", "Mark.m", "MPX.m", "native.sh", "desktop.cjs", "build.sh"),
    "packaging": ("build.py", "verify.py", "smoke.sh"),
    "deploy/flux": ("library.yaml.in",),
    "deploy": ("namespace.yaml", "verify-storage.sh", "verify.sh", "library.json", "reconcile.py"),
    "deploy/mpx-storage": ("values.schema.json", "Chart.yaml", "values.yaml"),
    "deploy/mpx-storage/templates": ("_helpers.tpl", "claims.yaml"),
    "deploy/mpx": ("values.schema.json", "Chart.yaml", "values.yaml"),
    "deploy/mpx/templates": ("_helpers.tpl", "deployment.yaml", "networkpolicy.yaml"),
    "web": ("insights.css", "history.js", "insights.js", "sound.js", "guide.js", "sound.css", "dsp.js", "profiles.js", "intake.js", "intake.css", "gapless.js", "app.js", "visual.js", "organize.js", "organize.css", "lists.js", "lists.css", "explore.js", "explore.css", "sources.js", "portable.js", "index.html", "local.js", "style.css"),
}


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


def native(work, env, test=False):
    compiler = shutil.which("rustc")
    if not compiler:
        raise SystemExit("Install rustc 1.84 or newer")
    # Resolve rustup before entering the throwaway HOME. The proxy otherwise
    # tries to install a toolchain in the empty directory.
    root = subprocess.check_output([compiler, "--print", "sysroot"], text=True,
                                   env={**os.environ, "RUSTUP_AUTO_INSTALL": "0"}).strip()
    if (Path(root) / "bin/rustc").is_file():
        compiler = Path(root) / "bin/rustc"
    out = work / ("native-tests" if test else "mpx-player")
    flags = ["--test"] if test else ["-C", "panic=abort", "-C", "strip=symbols"]
    build_env = dict(env)
    if sys.platform == "darwin":
        build_env["DYLD_LIBRARY_PATH"] = str(Path(root) / "lib")
    subprocess.run([compiler, "--edition=2021", "-C", "opt-level=3", "-Dwarnings", *flags,
                    "src/main.rs", "-o", out], cwd=work, env=build_env, check=True)
    if test:
        subprocess.run([out, "--quiet"], cwd=work, env=env, check=True)
        if sys.platform == "darwin":
            # The default asset tests must retain the unconfigured build.
            # Bind only the isolated launcher test to this temporary path.
            subprocess.run([compiler, "--edition=2021", "-Dwarnings", "--test",
                            "src/main.rs", "-o", work / "native-import-tests"],
                           cwd=work, check=True, env={**build_env,
                           "MPX_NATIVE_IMPORT": str(work / "mpx-fixture-launcher")})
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
    return out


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


def run_gate(work, env):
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
    native(work, env, test=True)
    player = native(work, env)
    if sys.platform == "darwin":
        check_hosted_import(work, env, work / "native-import-tests", player)
    env = {**env, 'MPX_TEST_BINARY': str(player)}
    release = runpy.run_path(str(work / "tools/version.py"))["check"]()
    actual = subprocess.check_output([env["MPX_TEST_BINARY"], "--version"], env=env, text=True)
    if actual != f"MPX {release}\n":
        sys.exit("Native release metadata drift")
    for rel in paths:
        if rel.suffix == ".py":
            compile((work / rel).read_bytes(), str(rel), "exec", dont_inherit=True)
        elif rel.suffix in {".js", ".mjs", ".cjs"}:
            mode = "commonjs" if rel.suffix == ".cjs" else "module"
            print(f"Checking {rel}", flush=True)
            subprocess.run(["node", "--check", f"--input-type={mode}"],
                           input=(work / rel).read_bytes(), cwd=work, env=env, check=True)
    subprocess.run(["shellcheck", "--norc", "MPX.command", "packaging/macos/build.sh", "packaging/macos/native.sh", "deploy/verify-storage.sh", "tools/play", "tools/play-cluster", "deploy/verify.sh", "tools/delivery.sh", "packaging/smoke.sh"], cwd=work, env=env, check=True)
    subprocess.run([sys.executable, "-B", "-m", "unittest", "discover",
                    "-s", "tests", "-t", ".", "-v"], cwd=work, env=env, check=True)


def integration(work, env):
    demo = ROOT / ".local" / "demo"
    if (demo.parent.is_symlink() or demo.is_symlink() or not demo.is_dir()
            or not any(demo.iterdir())):
        raise SystemExit("Expected the existing synthetic demo in .local/demo")
    for exe in ("ffmpeg", "ffprobe"):
        if not shutil.which(exe):
            raise SystemExit(f"Missing local prerequisite: {exe}")
    # The player reads its reference FLAC relative to cwd and writes screenshots
    # there. Both stdio servers must share the disposable index and queue.
    local = work / ".local"
    local.mkdir()
    (local / "demo").symlink_to(demo, target_is_directory=True)
    subprocess.run([sys.executable, "-IB", "tools/bundle.py"], cwd=ROOT, env=env, check=True)
    subprocess.run(["node", "tests/weight.cjs"], cwd=ROOT, env=env, check=True, timeout=30)
    subprocess.run(["node", "tests/profiles.cjs"], cwd=ROOT, env=env, check=True, timeout=30)
    subprocess.run(["node", "tests/sound-check.cjs"], cwd=ROOT, env=env, check=True, timeout=120)
    subprocess.run(["node", "tests/portable.cjs"], cwd=ROOT, env=env, check=True, timeout=120)
    subprocess.run(["node", "tests/gapless.cjs", "--browser"], cwd=ROOT, env=env, check=True, timeout=120)
    for test in ("insights", "history", "intake", "blocks", "rolling", "automatic", "queue-store"):
        subprocess.run(["node", f"tests/{test}.cjs"], cwd=ROOT, env=env, check=True, timeout=120)
    snapshot(work)
    binary = native(work, env)
    for test in ("join", "stress"):
        subprocess.run([sys.executable, "-IB", f"tests/{test}.py", binary, demo],
                       cwd=work, env=env, check=True, timeout=100)
    subprocess.run([sys.executable, "-IB", "tools/rehearse.py", binary, demo],
                   cwd=ROOT, env=env, check=True, timeout=100)
    def new(name, deferred=False):
        dst = local / name
        subprocess.run([binary,"index",demo,dst,*(["--defer-hash"] if deferred else [])],
                       cwd=work,env=env,check=True)
        return [binary,"serve",dst]
    server, folder = new("server"), new("folder", True)
    queue, slow = new("queue"), new("slow", True)
    if sys.platform == "darwin":
        subprocess.run(["node", ROOT / "tests/toolbar.cjs", *new("toolbar")],
                       cwd=work, env=env, check=True, timeout=90)
    subprocess.run(["node", ROOT / "tests/queue-player.cjs", *new("saturated", True)],
                   cwd=work,env=env,check=True,timeout=90)
    subprocess.run(["node", ROOT / "tests/normal-play.cjs", *new("normal-play")],
                   cwd=work, env=env, check=True, timeout=120)
    subprocess.run(["node", ROOT / "tests/large.cjs"], cwd=work,env=env,check=True,timeout=150)
    subprocess.run(["node", ROOT / "tests/organize.cjs", *new("organizer")],
                   cwd=work,env=env,check=True,timeout=90)
    subprocess.run(["node", ROOT / "tests/collection.cjs", *folder, "--hosted",
                    *server, "--queue", *queue, "--slow", *slow],
                   cwd=work, env=env, check=True, timeout=100)
    subprocess.run(["node", ROOT / "tests/offline.cjs", *new("offline")],
                   cwd=work, env=env, check=True, timeout=150)
    subprocess.run(["node", ROOT / "tests/copy-isolation.cjs", *new("isolation")],
                   cwd=work, env=env, check=True, timeout=150)
    if sys.platform == "darwin":
        subprocess.run(["node", ROOT / "tests/copy-isolation.cjs", "--webkit", *new("webkit-isolation")],
                       cwd=work, env=env, check=True, timeout=150)
    subprocess.run(["node", ROOT / "tests/player.cjs", *server],
                   cwd=work, env=env, check=True, timeout=120)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--integration", action="store_true")
    args = parser.parse_args()
    if sys.version_info < (3, 12):
        raise SystemExit("Python 3.12+ required")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="mpx-check-") as tmp:
        work = Path(tmp).resolve()
        env = dict(PATH=os.environ["PATH"], HOME=str(work), RUSTUP_AUTO_INSTALL="0", PYTHONNOUSERSITE="1",
                   PYTHONDONTWRITEBYTECODE="1", TZ="UTC")
        if args.integration:
            for key in ("HOME", "NODE_PATH", "PLAYWRIGHT_BROWSERS_PATH", "XDG_CACHE_HOME"):
                if key in os.environ:
                    env[key] = os.environ[key]
            integration(work, env)
        else:
            run_gate(work, env)
    print("MPX player integration passed" if args.integration else "MPX local checks passed")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as exc:
        sys.exit(f"{Path(exc.cmd[0]).name} failed (exit {exc.returncode})")
    except (OSError, subprocess.TimeoutExpired, UnicodeError) as exc:
        sys.exit(f"Check failed: {exc}")
