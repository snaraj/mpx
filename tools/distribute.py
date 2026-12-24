"""Create or check a source-neutral, local MPX prerelease. No GitHub writes."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import plistlib
import re
import runpy
import stat
import subprocess
import sys
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
BUNDLE = "local.mpx.collection"
MAC_FILES = {"Contents/Info.plist", "Contents/Resources/Mark.icns",
             "Contents/MacOS/MPX", "Contents/_CodeSignature/CodeResources"}
CONFIG = ("MPX_NATIVE_INDEX", "MPX_NATIVE_TRANSPORT", "MPX_NATIVE_NOTES", "MPX_NATIVE_IMPORT")


def require(ok, msg):
    if not ok:
        raise ValueError(msg)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT).decode().strip()


def clean(revision):
    require(re.fullmatch("[0-9a-f]{40}", revision) and git("rev-parse", "HEAD") == revision
            and not git("status", "--porcelain", "--untracked-files=normal"),
            "Build from the specified clean revision")


def allowed(data):
    for marker in (b"/Users/", b"/private/var/folders/", b"/home/", b"PRIVATE KEY-----",
                   b"ghp_", b"github_pat_", b"pie-ssh-session", b"MPX_NATIVE_INDEX="):
        require(marker not in data, "Private build marker found")


def assets(root, revision, number):
    require(re.fullmatch(r"[1-9][0-9]{0,5}", number), "Use a positive prerelease number")
    version = runpy.run_path(str(root / "tools/version.py"))["check"](root)
    build = plistlib.loads((root / "packaging/macos/Info.plist").read_bytes())["CFBundleVersion"]
    tag = f"v{version}-alpha.{number}"
    charts = {}
    for name in ("mpx", "mpx-storage"):
        chart = root / "deploy" / name
        value = re.search(r"^version: ([0-9.]+)$", (chart / "Chart.yaml").read_text(), re.M)[1]
        charts[f"{name}-{value}.tgz"] = chart
    return {"tag": tag, "commit": revision, "version": version, "build": build,
            "platform": platform.machine()}, charts


def verify_app(app, meta):
    actual = set()
    for f in app.rglob("*"):
        require(not f.is_symlink(), "Linked bundle entry")
        if not f.is_dir():
            require(f.is_file() and f.stat().st_nlink == 1, "Unexpected bundle object")
            actual.add(f.relative_to(app).as_posix())
    require(actual == MAC_FILES, "Unexpected app contents")
    for name in MAC_FILES:
        allowed((app / name).read_bytes())
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    require(info["CFBundleIdentifier"] == BUNDLE
            and info["CFBundleVersion"] == meta["build"]
            and info["CFBundleShortVersionString"] == meta["version"], "Wrong application")
    require(os.access(app / "Contents/MacOS/MPX", os.X_OK), "Executable bit missing")
    subprocess.run(["codesign", "--verify", "--strict", app], check=True)


def check_chart(archive, chart):
    expected = {p.relative_to(chart.parent).as_posix(): p.read_bytes()
                for p in chart.rglob("*") if p.is_file() and not p.is_symlink()}
    seen = set()
    with tarfile.open(archive, "r|gz") as tar:
        for item in tar:
            require(item.isfile() and item.name in expected and item.name not in seen,
                    "Unexpected chart entry")
            data = expected[item.name]
            allowed(data)
            variants = {data}
            if item.name == chart.name + "/Chart.yaml":
                # Helm sorts this flat map and can unquote a SemVer string.
                lines = sorted(data.splitlines(keepends=True))
                variants.add(b"".join(lines))
                variants.add(re.sub(rb'(?m)^appVersion: "([0-9.]+)"$', rb'appVersion: \1',
                                    b"".join(lines)))
            require(item.size <= len(data) and tar.extractfile(item).read() in variants,
                    "Chart differs from reviewed source")
            seen.add(item.name)
    require(seen == set(expected), "Incomplete chart")


def mac_name(meta):
    return f"MPX-{meta['tag']}-macOS-{meta['platform']}.zip"


def html(root):
    return runpy.run_path(str(root / "tools/bundle.py"))["render"]().encode()


def trusted_digest(folder, expected):
    # The checksum list must be authenticated out of band. Never derive
    # this expected value from the archive being verified.
    f = folder / "SHA256SUMS"
    require(expected and re.fullmatch("[0-9a-f]{64}", expected)
            and not folder.is_symlink() and f.is_file() and not f.is_symlink()
            and f.stat().st_size < 4096 and sha(f.read_bytes()) == expected,
            "Release digest is missing or differs from the retained build")


def verify(root, folder, meta, charts, expected):
    # Do not execute anything from a candidate supplied for verification.
    portable = f"MPX-{meta['tag']}-portable.html"
    mac = mac_name(meta)
    files = {portable, mac, *charts, "release.json"}
    require(not folder.is_symlink() and {p.name for p in folder.iterdir()} == files | {"SHA256SUMS"},
            "Unexpected candidate files")
    for p in folder.iterdir():
        require(not p.is_symlink() and p.is_file() and p.stat().st_nlink == 1
                and p.stat().st_size <= 32 << 20, "Unexpected artifact")
    trusted_digest(folder, expected)
    require(sha(sums(folder, files)) == expected, "Checksum mismatch")
    require((folder / "release.json").read_bytes() == manifest(meta), "Unexpected revision")
    page = (folder / portable).read_bytes()
    require(page == html(root), "Portable application mismatch")
    allowed(page)
    for file, chart in charts.items():
        check_chart(folder / file, chart)
    with tempfile.TemporaryDirectory() as temp, zipfile.ZipFile(folder / mac) as archive:
        app = Path(temp) / "MPX.app"
        require(len(archive.infolist()) == len(MAC_FILES), "Unexpected ZIP size")
        for item in archive.infolist():
            name = item.filename.removeprefix("MPX.app/")
            require(item.filename == "MPX.app/" + name and name in MAC_FILES
                    and item.file_size <= 24 << 20 and stat.S_ISREG(item.external_attr >> 16),
                    "Unexpected ZIP entry")
            f = app / name
            f.parent.mkdir(parents=True, exist_ok=True)
            with f.open("xb") as dest:
                dest.write(archive.read(item))
            f.chmod((item.external_attr >> 16) & 0o755)
        verify_app(app, meta)


def manifest(meta):
    return (json.dumps(meta, sort_keys=True, indent=2) + "\n").encode()


def sums(folder, names):
    return "".join(f"{sha((folder / f).read_bytes())}  {f}\n" for f in sorted(names)).encode()


def build(root, dest, meta, charts):
    require(not any(os.environ.get(key) for key in CONFIG),
            "Unset local configuration before building distributable artifacts")
    require(not os.path.lexists(dest), "Candidate already exists")
    # Only the tracked snapshot is used. No native build, user HTML, state or
    # credentials can be imported from the operator's normal working tree.
    env = {k: os.environ[k] for k in ("PATH", "HOME", "TMPDIR", "LANG") if k in os.environ}
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        stage = Path(tmp) / "artifacts"
        stage.mkdir()
        stamp = root / "packaging/macos/Info.plist"
        info = plistlib.loads(stamp.read_bytes())
        info["CFBundleIdentifier"] = BUNDLE
        stamp.write_bytes(plistlib.dumps(info))
        code = subprocess.check_output(["sh", "packaging/macos/native.sh"],
                                       cwd=root, env=env, text=True)
        app = Path(code.strip().splitlines()[-1])
        require(app.resolve().is_relative_to(root / ".local") and app.name == "MPX.app",
                "Unexpected native build directory")
        verify_app(app, meta)
        with zipfile.ZipFile(stage / mac_name(meta), "x", zipfile.ZIP_DEFLATED) as z:
            for name in sorted(MAC_FILES):
                z.write(app / name, "MPX.app/" + name)
        (stage / f"MPX-{meta['tag']}-portable.html").write_bytes(html(root))
        for path in charts.values():
            subprocess.run(["helm", "package", path, "--destination", stage],
                           check=True, env=env, stdout=subprocess.DEVNULL)
        (stage / "release.json").write_bytes(manifest(meta))
        (stage / "SHA256SUMS").write_bytes(sums(stage, [f.name for f in stage.iterdir()]))
        digest = sha((stage / "SHA256SUMS").read_bytes())
        verify(root, stage, meta, charts, digest)
        clean(meta["commit"])
        require(not os.path.lexists(dest), "Candidate appeared during build")
        stage.rename(dest)
        print("Retain SHA256SUMS digest independently", digest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("revision")
    parser.add_argument("--number", required=True)
    parser.add_argument("--verify", type=Path)
    parser.add_argument("--expected", help="Independent SHA256SUMS digest from trusted build")
    args = parser.parse_args()
    if bool(args.verify) != bool(args.expected):
        parser.error("Supply --verify and --expected together")
    os.umask(0o077)
    clean(args.revision)
    out = ROOT / ".local"
    require(out.is_dir() and out.resolve() == out, "Use a real .local directory")
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        root = Path(tmp)
        src = subprocess.check_output(["git", "archive", "--format=tar", args.revision], cwd=ROOT)
        with tarfile.open(fileobj=io.BytesIO(src)) as archive:
            require(all(m.isfile() or m.isdir() for m in archive), "Unreviewed archive link")
            archive.extractall(root, filter="data")
        meta, charts = assets(root, args.revision, args.number)
        folder = out / f"{meta['tag']}-{args.revision[:12]}"
        if args.verify:
            verify(root, args.verify, meta, charts, args.expected)
        else:
            build(root, folder, meta, charts)
        clean(args.revision)
        print(f"Verified {meta['tag']} from {args.revision} with two charts, Mac and portable players")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        sys.exit(str(error) if isinstance(error, ValueError) else "Candidate verification failed")
