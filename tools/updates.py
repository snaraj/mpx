"""Package a reviewed merge or apply an authenticated, locally selected update."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, ROOT / path)
    obj = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(obj)
    return obj


dist = module("mpx_distribution", "tools/distribute.py")
operator = module("mpx_operator", "deploy/reconcile.py")
require = dist.require


def git(*args):
    return dist.git("--no-replace-objects", *args)


def select(channel, tag):
    if channel == "manual":
        return None
    match = re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}-(alpha|nightly)\.([1-9][0-9]{0,5})", tag)
    require(channel in ("alpha", "nightly") and match and match[1] == channel,
            "Select an exact tag from the enabled update channel")
    return match[2]


def local_release(channel):
    """Select only a unique candidate on the local main tip. Never fetch or check out."""
    require(channel in ("alpha", "nightly"), "An update channel is required")
    revision = git("rev-parse", "--verify", "HEAD")
    merge = git("rev-parse", "--verify", "refs/remotes/origin/main")
    tags = git("for-each-ref", "--format=%(refname:strip=2) %(objectname)",
               "--points-at=" + merge, "refs/tags/v*-" + channel + ".*").splitlines()
    require(len(tags) == 1, "Expected one local release in this channel at the main tip")
    tag, obj = tags[0].split(" ")
    select(channel, tag)
    require(re.fullmatch("[0-9a-f]{40}", obj), "Unexpected release object")
    return revision, merge, tag, obj


def approved(revision, merge, signers):
    require(signers.is_absolute() and signers.is_file(), "Trusted signer policy required")
    require(re.fullmatch("[a-f0-9]{40}", revision) and re.fullmatch("[a-f0-9]{40}", merge),
            "Specify both reviewed revisions")
    dist.clean(revision)
    dist.check_merge(revision, merge)
    require(git("rev-parse", "refs/remotes/origin/main") == merge,
            "The selected merge is not the locally approved main tip")
    git("-c", "gpg.format=ssh", "-c", "gpg.ssh.allowedSignersFile=" + str(signers),
        "verify-commit", revision)


def signed_digest(tag, revision, merge, signers, expected=None):
    # Resolve once. A concurrently moved ref cannot substitute another tag payload.
    obj = git("rev-parse", "--verify", "refs/tags/" + tag + "^{tag}")
    require(expected is None or obj == expected, "Release tag changed during selection")
    git("-c", "gpg.format=ssh", "-c", "gpg.ssh.allowedSignersFile=" + str(signers),
        "verify-tag", obj)
    raw = git("cat-file", "tag", obj)
    body = raw.partition("-----BEGIN SSH SIGNATURE-----")[0].splitlines()
    require(len(body) == 8 and body[:3] == ["object " + merge, "type commit", "tag " + tag]
            and body[5] == "MPX " + tag + " private preview", "Unexpected release signature target")
    match = re.fullmatch(r"Reviewed source ([0-9a-f]{40}) in PR #[1-9][0-9]*\. SHA256SUMS digest ([0-9a-f]{64})\.", body[7])
    require(match and match[1] == revision, "Tag does not authenticate this candidate")
    return match[2]


def package(meta, number, channel, folder, merge, extras):
    tool = [sys.executable, "-IB", ROOT / "tools/distribute.py", meta["commit"],
            "--number", number, "--channel", channel]
    build = tool.copy()
    if extras:
        extras = extras.absolute()
        subprocess.run([sys.executable, "-IB", ROOT / "tools/guide.py", extras,
                        meta["commit"], meta["tag"]], cwd=ROOT, check=True)
        build += ["--extras", extras]
    result = subprocess.check_output(build, cwd=ROOT, text=True)
    receipt = re.findall("^Retain SHA256SUMS digest independently ([a-f0-9]{64})$", result, re.M)
    require(len(receipt) == 1, "Missing candidate evidence")
    notes = folder.with_suffix(folder.suffix + ".md")
    subprocess.run([*tool, "--verify", folder, "--expected", receipt[0],
                    "--notes", notes, "--merge", merge], cwd=ROOT, check=True)
    print("Verified package and release notes", meta["tag"], receipt[0])


def publish_mac_build(staged, target):
    """Make the complete version visible at once, never replacing a racing build."""
    import ctypes
    rename = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True).renamex_np
    rename.argtypes = (ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint)
    rename.restype = ctypes.c_int
    # Darwin RENAME_EXCL also refuses an empty destination directory.
    if rename(os.fsencode(staged), os.fsencode(target), 0x00000004):
        raise OSError(ctypes.get_errno(), "Could not publish the verified Mac build")


def install_mac(folder, meta, dest, digest):
    # No system locations or existing MPX.app are overwritten. The selected
    # app is a symlink in the operator's private, dedicated preview directory.
    require(dest and dest.is_absolute() and dest.resolve(strict=True) == dest
            and dest.is_dir() and dest.stat().st_uid == os.getuid()
            and dest.stat().st_mode & 0o077 == 0, "Use a private installation directory")
    link = dest / "MPX.app"
    require(not os.path.lexists(link) or link.is_symlink(), "Refusing to replace a configured app")
    name = "build-" + digest
    target = dest / name
    if link.is_symlink():
        old = os.readlink(link)
        require(re.fullmatch(r"build-[a-f0-9]{64}/MPX\.app", old), "Unknown installation")
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        tmp = Path(tmp)
        staged = tmp / "build"
        staged.mkdir(mode=0o700)
        app = staged / "MPX.app"
        # Read only the exact paths verified by the release tool.
        with zipfile.ZipFile(folder / dist.mac_name(meta)) as archive:
            for path in dist.MAC_FILES:
                out = app / path
                out.parent.mkdir(parents=True, exist_ok=True)
                item = archive.getinfo("MPX.app/" + path)
                require(item.file_size <= 24 << 20, "Unexpected Mac entry size")
                out.write_bytes(archive.read(item))
                out.chmod((item.external_attr >> 16) & 0o755)
        dist.verify_app(app, meta)
        if os.path.lexists(target):
            require(not target.is_symlink() and not (target / "MPX.app").is_symlink(),
                    "Unexpected installation link")
            dist.verify_app(target / "MPX.app", meta)
            for path in dist.MAC_FILES:
                require((target / "MPX.app" / path).read_bytes() == (app / path).read_bytes(),
                        "Installed release changed")
        else:
            publish_mac_build(staged, target)
        pointer = tmp / "selected"
        pointer.symlink_to(name + "/MPX.app")
        os.replace(pointer, link)
    print("Mac player selected. Reopen to use the new version.")


def activate(args, meta, folder, charts, signers):
    digest = signed_digest(args.tag, args.revision, args.merge, signers, args.follow_object)

    def ready(**details):
        if args.follow_object:
            require(local_release(args.channel) == (args.revision, args.merge, args.tag, args.follow_object),
                    "Local release changed during verification")
            dist.clean(args.revision)
        if args.plan:
            print(json.dumps(dict(target=args.action, tag=args.tag, revision=args.revision,
                                  merge=args.merge, checksums=digest, **details), sort_keys=True))
        return not args.plan

    if args.action == "mac":
        # Snapshot the authenticated bytes once. Never re-open the caller's
        # candidate between verification and extraction.
        with tempfile.TemporaryDirectory() as tmp:
            copy = Path(tmp)
            dist.trusted_digest(folder, digest)
            names = {"release.json", "SHA256SUMS", *charts, dist.mac_name(meta), dist.portable_name(meta)}
            image, guide = dist.extra_names(meta)
            if (folder / image).exists() or (folder / guide).exists():
                names.update((image, guide))
            require({p.name for p in folder.iterdir()} == names, "Unexpected release layout")
            for name in names:
                f = folder / name
                require(not f.is_symlink() and f.is_file() and f.stat().st_nlink == 1
                        and f.stat().st_size <= {image: dist.IMAGE_LIMIT, guide: dist.GUIDE_LIMIT}.get(name, 32 << 20), "Unexpected release file")
                (copy / name).write_bytes(f.read_bytes())
            dist.verify(ROOT, copy, meta, charts, digest)
            if ready():
                install_mac(copy, meta, args.prefix, digest)
    else:
        # The signed pin is an immediate child of the tested application
        # source. A normal client-only merge can never change this workload.
        pin = operator.verify_git(args.revision, str(signers))
        operator.render(pin)
        require(args.previous and re.fullmatch("[0-9a-f]{40}", args.previous),
                "Specify the current approved deployment revision")
        git("merge-base", "--is-ancestor", args.previous, args.revision)
        old = operator.read_pin(git("show", args.previous + ":" + operator.PIN))
        if not ready(previous=args.previous, previousImage=old["image"], pin=pin):
            return
        env = dict(os.environ, MPX_HEAD=args.revision, MPX_EXPECTED_IMAGE=old["image"])
        subprocess.run([sys.executable, "-IB", ROOT / "deploy/reconcile.py", "--ensure-image",
                        "--apply"], cwd=ROOT, env=env, check=True)


def publish(args, meta, folder, charts, signers):
    """Publish a pre-authorized signed alpha only after the remote draft round trip."""
    repo = os.environ.get("MPX_PRIVATE_REPO", "")
    require(args.channel == "alpha" and re.fullmatch(r"v0\..+", args.tag)
            and re.fullmatch(r"[a-zA-Z0-9-]+/mpx", repo), "Select a private MPX alpha repository")
    require(os.environ.get("GH_HOST", "github.com") == "github.com", "Unexpected Git host")
    tag = args.tag
    require(git("remote", "get-url", "--push", "origin") in {
        f"{prefix}{repo}{suffix}" for prefix in ("https://github.com/", "git@github.com:")
        for suffix in ("", ".git")}, "Repository differs from origin")
    obj = git("rev-parse", "--verify", "refs/tags/" + tag + "^{tag}")
    digest = signed_digest(tag, args.revision, args.merge, signers)
    require(obj == git("rev-parse", "--verify", "refs/tags/" + tag + "^{tag}"),
            "Local release tag changed")

    def gh(*cmd):
        return subprocess.check_output(["gh", *cmd], cwd=ROOT,
            stderr=subprocess.DEVNULL, timeout=300, env=dict(os.environ, GH_PROMPT_DISABLED="1"))

    def api(path, *extra):
        return json.loads(gh("api", "--hostname", "github.com", "repos/" + repo + path, *extra))

    def gate():
        remote = api("")
        require(remote["private"] is True and remote["visibility"] == "private"
                and not remote["archived"] and not remote["fork"]
                and remote["full_name"] == repo and remote["permissions"]["admin"] is True,
                "Private repository gate failed")
        require(api("/branches/main")["commit"]["sha"] == args.merge
                and api("/git/ref/tags/" + tag)["object"]["sha"] == obj,
                "Signed tag or reviewed main changed")

    def matching():
        matches = [r for r in api("/releases?per_page=100") if r["tag_name"] == tag]
        require(len(matches) <= 1, "Ambiguous release")
        return matches[0] if matches else None

    # Copy only known files to isolated names and verify again, so a later
    # change in the build directory cannot alter the upload.
    with tempfile.TemporaryDirectory() as tmp:
        snapshot = Path(tmp)
        source = dist.verify(ROOT, folder, meta, charts, digest)
        require(source, "Private publication requires both server and guide")
        names = sorted(["SHA256SUMS", "release.json", dist.mac_name(meta),
                        dist.portable_name(meta), *dist.extra_names(meta), *charts])
        for name in names:
            (snapshot / name).write_bytes((folder / name).read_bytes())
        dist.verify(ROOT, snapshot, meta, charts, digest)
        notes = dist.release_notes(meta, charts, digest, args.merge, source)
        title = "MPX " + tag + " · Private preview"
        gate()
        record = matching()
        if record is None:
            with tempfile.TemporaryDirectory() as aux:
                note = Path(aux) / "notes.md"
                note.write_text(notes, encoding="utf-8")
                gh("release", "create", tag, "--repo", "github.com/" + repo,
                   "--draft", "--prerelease", "--verify-tag", "--title", title,
                   "--notes-file", str(note), *(str(snapshot / n) for n in names))
            record = matching()
        require(record and type(record["id"]) is int and record["id"] > 0, "Missing release")
        url = "/releases/" + str(record["id"])

        def verify_remote():
            gate()
            state = api(url)
            require(state["tag_name"] == tag and state["prerelease"] is True
                    and state["name"] == title and state["body"].replace("\r\n", "\n").strip() == notes.strip()
                    and type(state["draft"]) is bool, "Release metadata changed")
            assets = state["assets"]
            require(sorted(a["name"] for a in assets) == names, "Unexpected asset list")
            for item in assets:
                path = snapshot / item["name"]
                require(item["state"] == "uploaded" and type(item["id"]) is int and item["id"] > 0
                        and item["size"] == path.stat().st_size, "Asset incomplete")
                data = gh("api", "--hostname", "github.com", "repos/" + repo +
                          "/releases/assets/" + str(item["id"]), "-H", "Accept: application/octet-stream")
                require(data == path.read_bytes(), "Downloaded artifact mismatch")
            latest = api(url)
            for observed in (latest, state):
                for item in observed["assets"]:
                    item.pop("download_count", None)
                observed.pop("updated_at", None)
            require(latest == state, "Release changed during validation")
            return state["draft"]

        if verify_remote():
            gate()
            api(url, "--method", "PATCH", "-F", "draft=false", "-F", "prerelease=true",
                "-f", "make_latest=false")
            require(not verify_remote(), "Publication incomplete")
        print("Private prerelease verified", tag, len(names), "assets")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("action", choices=["package", "mac", "server", "publish"])
    parser.add_argument("--channel", choices=["manual", "alpha", "nightly"],
                        default=os.environ.get("MPX_UPDATE_CHANNEL", "manual"))
    parser.add_argument("--tag", default="")
    parser.add_argument("--revision", default="")
    parser.add_argument("--merge", default="")
    parser.add_argument("--follow", action="store_true",
                        help="select the local channel release for mac or server from the reviewed checkout")
    parser.add_argument("--plan", action="store_true",
                        help="verify local update inputs and print JSON without installing or contacting a server")
    parser.add_argument("--previous")
    parser.add_argument("--extras", type=Path, default=os.environ.get("MPX_EXTRAS") or None)
    parser.add_argument("--prefix", type=Path)
    args = parser.parse_args()
    if args.channel == "manual":
        print("Manual updates selected. No changes.")
        return
    require(not (args.follow or args.plan) or args.action in ("mac", "server"),
            "Selection and plans are only available for updates")
    os.umask(0o077)
    os.environ["GIT_NO_REPLACE_OBJECTS"] = "1"
    signers = Path(os.environ["MPX_SIGNERS"])
    args.follow_object = None
    if args.follow:
        require(not (args.tag or args.revision or args.merge), "Cannot follow with a fixed selection")
        args.revision, args.merge, args.tag, args.follow_object = local_release(args.channel)
    number = select(args.channel, args.tag)
    approved(args.revision, args.merge, signers)
    meta, charts = dist.assets(ROOT, args.revision, number, args.channel)
    require(args.tag == meta["tag"], "Tag and application versions differ")
    folder = ROOT / ".local" / (args.tag + "-" + args.revision[:12])
    if args.action == "package":
        package(meta, number, args.channel, folder, args.merge, args.extras)
    elif args.action == "publish":
        publish(args, meta, folder, charts, signers)
    else:
        activate(args, meta, folder, charts, signers)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, ValueError, subprocess.SubprocessError, zipfile.BadZipFile):
        sys.exit("Update stopped. Check channel, reviewed revisions, signatures, files and deployment state.")
