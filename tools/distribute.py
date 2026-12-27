"""Create or check a source-neutral, local MPX prerelease. No GitHub writes."""
import argparse
import hashlib
from html import unescape
from html.parser import HTMLParser
import io
import json
import os
from pathlib import Path
import platform
import plistlib
import re
import runpy
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import zipfile
import zlib

ROOT = Path(__file__).resolve().parents[1]
BUNDLE = "local.mpx.collection"
MAC_FILES = {"Contents/Info.plist", "Contents/Resources/Mark.icns", "Contents/Resources/Assets.car",
             "Contents/MacOS/MPX", "Contents/_CodeSignature/CodeResources",
             "Contents/Resources/icon-night.webp", "Contents/Resources/icon-silver.webp",
             "Contents/Resources/icon-graphite.webp", "Contents/Resources/icon-amethyst.webp",
             "Contents/Resources/icon-ultraviolet.webp"}
CONFIG = ("MPX_NATIVE_INDEX", "MPX_NATIVE_TRANSPORT", "MPX_NATIVE_NOTES", "MPX_NATIVE_IMPORT")
GUIDE_LIMIT = 96 << 20
IMAGE_LIMIT = 40 << 20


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


def assets(root, revision, number, channel="alpha"):
    require(re.fullmatch(r"[1-9][0-9]{0,5}", number), "Use a positive prerelease number")
    require(channel in ("alpha", "nightly"), "Unknown release channel")
    version = runpy.run_path(str(root / "tools/version.py"))["check"](root)
    # The neutral bundle has its own build sequence per marketing version.
    # Reserve 100 first-component values per channel for six decimal digits.
    high, low = divmod(int(number), 10000)
    build = f"{(200 if channel == 'alpha' else 100) + high}.{low // 100}.{low % 100}"
    tag = f"v{version}-{channel}.{number}"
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
            and info["LSMinimumSystemVersion"] == "13.0"
            and info["CFBundleShortVersionString"] == meta["version"], "Wrong application")
    executable = app / "Contents/MacOS/MPX"
    require(os.access(executable, os.X_OK), "Executable bit missing")
    require(subprocess.check_output(["lipo", "-archs", executable]).decode().strip()
            == meta["platform"], "Wrong Mac architecture")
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


def portable_name(meta):
    return f"MPX-{meta['tag']}-portable.html"


def extra_names(meta):
    stem = f"MPX-{meta['tag']}"
    return stem + "-linux-arm64.tar", stem + "-guide.zip"


class GuideHTML(HTMLParser):
    # A local document may reference sibling illustrations and section anchors.
    def __init__(self, names):
        super().__init__()
        self.names = names

    def handle_starttag(self, tag, attrs):
        require(tag in ("html head title meta style body header footer main nav article section "
                        "div span h1 h2 h3 h4 h5 h6 p a em strong b i small br hr ul ol li dl dt dd "
                        "figure figcaption img video source table thead tbody tr th td code pre kbd "
                        "aside blockquote details summary time picture mark label").split(),
                "Unexpected guide element")
        for key, value in attrs:
            require(not key.startswith("on") and key not in ("http-equiv", "srcset", "ping",
                    "background", "action", "formaction", "srcdoc"), "Active guide attribute")
            if key in ("src", "href", "poster"):
                require(value and (value.startswith("#") or value.removeprefix("./").split("#")[0]
                                   in self.names), "Unexpected guide link")


def check_png(data):
    require(data.startswith(b"\x89PNG\r\n\x1a\n"), "Invalid guide PNG")
    pos, pixels = 8, False
    while pos + 12 <= len(data):
        size = int.from_bytes(data[pos:pos + 4], "big")
        kind = data[pos + 4:pos + 8]
        end = pos + 8 + size
        require(end + 4 <= len(data) and zlib.crc32(data[pos + 4:end])
                == int.from_bytes(data[end:end + 4], "big"), "Damaged guide PNG")
        if pos == 8:
            require(kind == b"IHDR" and size == 13 and all(
                0 < int.from_bytes(data[i:i + 4], "big") <= 16384 for i in (16, 20)),
                "Invalid screenshot dimensions")
        elif kind == b"IEND":
            require(pixels and not size and end + 4 == len(data), "Invalid PNG ending")
            return
        else:
            require(kind in (b"IDAT", b"PLTE", b"tRNS", b"sRGB", b"pHYs", b"gAMA", b"cHRM"),
                    "Unexpected screenshot metadata")
            pixels |= kind == b"IDAT" and size > 0
        pos = end + 4
    raise ValueError("Incomplete guide PNG")


def check_guide(raw):
    # Bound the central directory before ZipFile allocates its entry list.
    require(len(raw) <= GUIDE_LIMIT and raw.startswith(b"PK\x03\x04")
            and raw[-22:-18] == b"PK\x05\x06" and int.from_bytes(raw[-10:-6], "little") <= 32768,
            "Unexpected guide ZIP envelope")
    allowed(raw)
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        entries = archive.infolist()
        names = set(archive.namelist())
        require(1 <= len(entries) <= 128 and len({n.lower() for n in names}) == len(entries)
                and not archive.comment and sum(e.file_size for e in entries) <= GUIDE_LIMIT,
                "Duplicate, oversized or unexpected guide entries")
        require(any(n.endswith((".html", ".md")) for n in names)
                and any(n.endswith(".png") for n in names), "Incomplete illustrated guide")
        for item in entries:
            name = item.filename
            limit = {".webm": GUIDE_LIMIT, ".png": 16 << 20}.get(Path(name).suffix, 1 << 20)
            require(name == item.orig_filename and re.fullmatch(
                    r"(?:[A-Za-z0-9][A-Za-z0-9_. -]{0,120}\.(?:md|html|png)|walkthrough\.webm)", name)
                    and not item.comment and not item.extra and not item.flag_bits & 1
                    and item.compress_type in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED)
                    and stat.S_IFMT(item.external_attr >> 16) in (0, stat.S_IFREG)
                    and 0 < item.file_size <= limit,
                    "Unexpected guide entry")
            data = archive.read(item)
            allowed(data)
            if name.endswith(".png"):
                check_png(data)
            elif name == "walkthrough.webm":
                require(data.startswith(b"\x1aE\xdf\xa3") and len(data) > 4, "Invalid guide video")
            else:
                document = data.decode("utf-8")
                text = unescape(document)
                allowed(text.encode())
                require(text.strip() and not re.search(
                                      r"[\x00-\x08\x0b\x0c\x0e-\x1f]|//|\w@[\w.-]+\.\w+|"
                                      r"\b(?:javascript:|data:\w+/|file:/|mailto:)|@import|url\s*\(|"
                                      r"\bMPX_NATIVE_\w+|\b(?:\d{1,3}\.){3}\d{1,3}\b", text, re.I),
                        "Private or external guide content")
                parser = GuideHTML(names)
                parser.feed(document)
                parser.close()


def check_pin_revision(revision, source, pin_bytes):
    # Both the build archive and updates.py's temporary candidate are outside
    # the Git tree. Resolve the actual commit and its pin in the trusted checkout.
    def read_git(*args):
        return subprocess.check_output(["git", "--no-replace-objects", *args], cwd=ROOT)

    require(all(isinstance(value, str) and re.fullmatch("[0-9a-f]{40}", value)
                for value in (revision, source)), "Expected full pin and source revisions")
    parents = read_git("rev-list", "--parents", "-1", revision, "--").split()
    require(parents == [revision.encode(), source.encode()],
            "Full release must be the immediate single-parent child of the image source")
    changed = read_git("diff-tree", "-r", "--no-commit-id", "--no-renames", "--no-ext-diff",
                       "--ignore-submodules=none", "--name-only", "-z", source, revision, "--")
    require(changed == b"deploy/library.json\0", "Full release must change only deploy/library.json")
    require(read_git("cat-file", "blob", revision + ":deploy/library.json") == pin_bytes,
            "Deployment pin differs from the release commit")


def check_extras(root, folder, meta, stage=None):
    image, guide = extra_names(meta)
    if stage is not None:
        require(folder.resolve() == folder.absolute() and {p.name for p in folder.iterdir()}
                == {image, guide}, "Expected a dedicated extras directory with both artifacts")
    # Read only regular, single-link files. The trusted source snapshot supplies
    # the pin and verifier. Never load code or extract the staged archives.
    read = runpy.run_path(str(ROOT / "packaging/verify.py"))["read_archive"]
    pin_bytes = (root / "deploy/library.json").read_bytes()
    pin = json.loads(pin_bytes)
    raw = read(folder / image, IMAGE_LIMIT)
    require(isinstance(pin, dict) and sha(raw) == pin.get("archive"),
            "Linux archive differs from the source revision's deployment pin")
    check_pin_revision(meta["commit"], pin.get("source"), pin_bytes)
    if stage is not None:
        (stage / image).write_bytes(raw)
    raw = read(folder / guide, GUIDE_LIMIT)
    check_guide(raw)
    if stage is not None:
        (stage / guide).write_bytes(raw)
    return pin["source"]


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
    portable = portable_name(meta)
    mac = mac_name(meta)
    files = {portable, mac, *charts, "release.json"}
    image, guide = extra_names(meta)
    require(not folder.is_symlink(), "Linked candidate")
    actual = {p.name for p in folder.iterdir()}
    if image in actual or guide in actual:
        files.update((image, guide))
    require(actual == files | {"SHA256SUMS"}, "Unexpected candidate files")
    for p in folder.iterdir():
        limit = {image: IMAGE_LIMIT, guide: GUIDE_LIMIT}.get(p.name, 32 << 20)
        require(not p.is_symlink() and p.is_file() and p.stat().st_nlink == 1
                and p.stat().st_size <= limit, "Unexpected artifact")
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
    return check_extras(root, folder, meta) if image in files else None


def manifest(meta):
    return (json.dumps(meta, sort_keys=True, indent=2) + "\n").encode()


def sums(folder, names):
    return "".join(f"{sha((folder / f).read_bytes())}  {f}\n" for f in sorted(names)).encode()


def write_mac(app, target):
    with zipfile.ZipFile(target, "x") as archive:
        for name in sorted(MAC_FILES):
            # ZIP stores local time without a zone. Use its earliest legal
            # date so neither the build clock nor the host zone affects it.
            item = zipfile.ZipInfo("MPX.app/" + name, (1980, 1, 1, 0, 0, 0))
            item.compress_type = zipfile.ZIP_DEFLATED
            with (app / name).open("rb") as source:
                item.external_attr = os.fstat(source.fileno()).st_mode << 16
                with archive.open(item, "w") as output:
                    shutil.copyfileobj(source, output)


def build(root, dest, meta, charts, extras=None):
    require(not any(os.environ.get(key) for key in CONFIG),
            "Unset local configuration before building distributable artifacts")
    require(not os.path.lexists(dest), "Candidate already exists")
    # Build the players and charts only from the tracked snapshot.
    env = {k: os.environ[k] for k in ("PATH", "HOME", "TMPDIR", "LANG") if k in os.environ}
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        stage = Path(tmp) / "artifacts"
        stage.mkdir()
        if extras is not None:
            check_extras(root, extras, meta, stage)
        stamp = root / "packaging/macos/Info.plist"
        info = plistlib.loads(stamp.read_bytes())
        info["CFBundleIdentifier"] = BUNDLE
        info["CFBundleVersion"] = meta["build"]
        stamp.write_bytes(plistlib.dumps(info))
        code = subprocess.check_output(["sh", "packaging/macos/native.sh"],
                                       cwd=root, env=env, text=True)
        app = Path(code.strip().splitlines()[-1])
        require(app.resolve().is_relative_to(root / ".local") and app.name == "MPX.app",
                "Unexpected native build directory")
        verify_app(app, meta)
        write_mac(app, stage / mac_name(meta))
        (stage / portable_name(meta)).write_bytes(html(root))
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


def check_merge(revision, merge):
    require(re.fullmatch("[0-9a-f]{40}", merge), "Use the full merge commit SHA")
    parents = git("--no-replace-objects", "rev-list", "-1", "--parents", merge).split()
    require(len(parents) == 3 and parents[0] == merge and parents[2] == revision,
            "Expected a two-parent merge with the candidate as second parent")
    trees = git("--no-replace-objects", "rev-parse", merge + "^{tree}", revision + "^{tree}").split()
    require(len(trees) == 2 and trees[0] == trees[1], "Merge tree differs from candidate")


def release_notes(meta, charts, digest, merge, image_source=None):
    require(meta["platform"] == "arm64", "Release notes require the Apple Silicon candidate")
    chart = {path.name: name for name, path in charts.items()}
    count, checks, additional = "six", "five", ""
    if image_source:
        image, guide = extra_names(meta)
        count, checks = "eight", "seven"
        additional = (f"| `{guide}` | **Illustrated guide** — unzip and open the local guide with its screenshots. |\n"
                      f"| `{image}` | **Linux ARM64** — pinned OCI server image including the MPX CLI. "
                      f"Image source `{image_source}`. |\n")
    highlights = ""
    if meta["tag"] == "v0.3.0-alpha.5":
        highlights = ("\nTry optional private listening history and on-device insights in Settings. "
                      "History starts off. Organize can display a local collection coverage snapshot.\n")
    elif meta["tag"] == "v0.3.0-alpha.6":
        highlights = ("\n## What changed\n\n"
                      "- **Organize → Review credits** checks proposals for one recording copy. "
                      "Inspect the sources, decline, add a missing credit or undo it before moving on.\n"
                      "- **Lyrics** previews device imports and asks before replacing or clearing them. "
                      "The indexed player and server leave original files untouched.\n"
                      "- The Rust FLAC decoder processes buffered input in larger chunks. "
                      "Album thumbnails cancel earlier when the player reloads.\n\n"
                      "Use the indexed player for credit review and lyric imports. "
                      "The standalone portable player is unchanged in this preview.\n")
    elif meta["tag"] == "v0.4.0-alpha.1":
        highlights = ("\n## Local listener protocol 1\n\n"
                      "The native CLI now supports a scoped, expiring channel over local standard "
                      "input and output. It starts read-only. Playback control requires explicit "
                      "opt-in. This preview includes no remote listener endpoint or mobile pairing.\n")
    return f"""# MPX {meta['tag']}

This preview describes the verified release candidate. It does not install an update or
establish which version is running on a Mac or server. No private settings, music,
catalog or hosted connection are included.
{highlights}
## What to download

| File | Use |
| --- | --- |
| `{mac_name(meta)}` | **Mac player** for macOS 13+ on Apple Silicon (arm64), build {meta['build']}. Unzip, keep this separate local app alongside any configured copy and choose a music folder on first launch. Ad hoc signed, unnotarized. macOS may block it. |
| `{portable_name(meta)}` | **Portable player** for local files. Open in a browser that runs JavaScript from local HTML. File previews may be inert. Codec support, folder selection and offline storage depend on the browser and device. |
{additional}| `{chart['mpx']}` | **Operators** — Helm chart for the service. Supply a separate container image and configuration. |
| `{chart['mpx-storage']}` | **Operators** — optional Helm chart for storage claims. Neither chart contains an image, credentials or library data. |
| `release.json` | Candidate source, version, build and platform metadata. |
| `SHA256SUMS` | SHA-256 checksums of the other {checks} files. |

## Verify before opening

Download all {count} files into one directory. Run `shasum -a 256 SHA256SUMS` there.
Compare the result with the independently retained digest below, then run
`shasum -a 256 -c SHA256SUMS` and require all {checks} checks to pass.
Obtain the digest through a trusted channel independent of the download.

- SHA256SUMS digest `{digest}`
- Source revision `{meta['commit']}`
- Merge commit `{merge}` (identical tree, source is the second parent)
"""


def write_notes(output, candidate, text):
    parent = output.parent.resolve(strict=True)
    require(not parent.samefile(candidate) and not parent.is_relative_to(candidate.resolve(strict=True)),
            "Write release notes outside the candidate")
    with (parent / output.name).open("x", encoding="utf-8") as file:
        file.write(text)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("revision")
    parser.add_argument("--number", required=True)
    parser.add_argument("--channel", choices=("alpha", "nightly"), default="alpha")
    parser.add_argument("--verify", type=Path)
    parser.add_argument("--extras", type=Path, help="Build with the pinned OCI tar and offline guide ZIP")
    parser.add_argument("--expected", help="Independent SHA256SUMS digest from trusted build")
    parser.add_argument("--notes", type=Path, help="Create a new Markdown file outside the candidate")
    parser.add_argument("--merge", help="Full SHA of the matching two-parent merge")
    args = parser.parse_args()
    if args.verify and args.extras:
        parser.error("--extras is for builds only. Verification detects the pair automatically")
    if (args.verify is None) != (args.expected is None):
        parser.error("Supply --verify and --expected together")
    if (args.notes is None) != (args.merge is None) or (args.notes and not args.verify):
        parser.error("Use --notes and --merge together with --verify and --expected")
    os.umask(0o077)
    clean(args.revision)
    out = ROOT / ".local"
    require(out.is_dir() and out.resolve() == out, "Use a real .local directory")
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        root = Path(tmp)
        src = subprocess.check_output(["git", "--no-replace-objects", "archive", "--format=tar",
                                       args.revision], cwd=ROOT)
        with tarfile.open(fileobj=io.BytesIO(src)) as archive:
            require(all(m.isfile() or m.isdir() for m in archive), "Unreviewed archive link")
            archive.extractall(root, filter="data")
        meta, charts = assets(root, args.revision, args.number, args.channel)
        folder = out / f"{meta['tag']}-{args.revision[:12]}"
        if args.verify:
            image_source = verify(root, args.verify, meta, charts, args.expected)
        else:
            build(root, folder, meta, charts, args.extras)
        clean(args.revision)
        if args.notes:
            check_merge(args.revision, args.merge)
            notes = release_notes(meta, charts, args.expected, args.merge, image_source)
            write_notes(args.notes, args.verify, notes)
        print(f"Verified {meta['tag']} from {args.revision} with two charts, Mac and portable players")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError, zipfile.BadZipFile, zlib.error) as error:
        sys.exit(str(error) if type(error) is ValueError else "Candidate verification failed")
