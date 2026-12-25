"""Capture an offline guide from the actual indexed player, using only reviewed fixtures."""
import argparse
from hashlib import sha256
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def load(name, relative):
    spec = importlib.util.spec_from_file_location(name, ROOT / relative)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def build(dest, revision, tag):
    dist = load("guide_release", "tools/distribute.py")
    fixtures = load("guide_fixtures", "tests/stress.py")
    dist.clean(revision)
    raw = (ROOT / "docs/guide.html").read_text()
    path = dest / ("MPX-" + tag + "-guide.zip")
    dist.require(dest.is_dir() and dest.resolve() == dest and not os.path.lexists(path),
                 "Use a new private output path")
    audio, art = fixtures.fixtures(ROOT / ".local/demo")
    # Fixture bytes have been independently checked for distribution. Changing
    # demo metadata or covers requires reviewing the rendered guide again.
    manifest = sha256("".join(sorted([*audio, *art])).encode()).hexdigest()
    dist.require(manifest == "fb72773a21341d5a424828ff4f8dff3915baec24b3ea816e3dac55259003b76f", "Review fixture changes before capturing")
    with tempfile.TemporaryDirectory(dir=ROOT / ".local") as temp:
        work = Path(temp)
        media, state = work / "media", work / "index"
        player, pages = work / "mpx", work / "pages"
        fixtures.stage(media, audio, art)
        pages.mkdir()
        subprocess.run(["rustc", "--edition=2021", "-C", "opt-level=2", "-C", "panic=abort",
                        "src/main.rs", "-o", player], cwd=ROOT, timeout=300, check=True)
        subprocess.run([player, "index", media, state], cwd=work, check=True, timeout=30)
        subprocess.run(["node", ROOT / "tools/guide.cjs", player, state, pages],
                       cwd=ROOT, check=True, timeout=150)
        (pages / "index.html").write_text(raw.replace("MPX_TAG", tag).replace("MPX_REV", revision))
        capture = work / "guide.zip"
        with zipfile.ZipFile(capture, "x", zipfile.ZIP_DEFLATED) as archive:
            for f in sorted(pages.iterdir()):
                dist.require(f.is_file() and not f.is_symlink(), "Unexpected capture")
                archive.write(f, f.name)
        dist.check_guide(capture.read_bytes())
        dist.clean(revision)
        os.link(capture, path)
    print("Verified offline walkthrough", tag)


if __name__ == "__main__":
    import re
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("revision")
    parser.add_argument("tag")
    args = parser.parse_args()
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+-(alpha|nightly)\.[1-9][0-9]{0,5}", args.tag):
        parser.error("Pass an exact preview tag")
    build(args.directory.absolute(), args.revision, args.tag)
