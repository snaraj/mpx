"""Verify the offline MPX ARM64 image against a trusted Git tar and local Debian.

Run on the build node, in a private staging directory. The caller authenticates
the revision and source hash independently. Never import builder or image code.
Use fresh sibling paths for notices/ and inventory.json. The inventory is
published last and records any dependency notices absent from the node.
"""
from contextlib import ExitStack
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tarfile
import tempfile


APP = frozenset({
    "mpx/__init__.py", "mpx/__main__.py", "mpx/catalog.py", "mpx/probe.py",
    "mpx/runtime.py", "mpx/service.py", "mpx/sleeves.py", "tools/transfer.py",
})
PACKAGES = ("python3.12-minimal", "libpython3.12-minimal", "libpython3.12-stdlib")
EXTENSIONS = frozenset("""
_bisect _blake2 _bz2 _csv _datetime _decimal _hashlib _heapq _json _lzma
_md5 _multibytecodec _opcode _pickle _posixsubprocess _random _sha1 _sha2
_sha3 _socket _sqlite3 _ssl _statistics _struct _typing array binascii fcntl
grp math mmap select unicodedata zlib
""".split())
LIB = Path("/usr/lib/python3.12")
PYTHON = Path("/usr/bin/python3.12")
DOCS = Path("/usr/share/doc")
OCI = "application/vnd.oci.image."
PLATFORM = {"architecture": "arm64", "os": "linux"}


def require(ok):
    if not ok:
        raise ValueError("Verification failed")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def read_archive(path, limit):
    with path.open("rb") as stream:
        info = os.fstat(stream.fileno())
        require(stat.S_ISREG(info.st_mode) and 0 < info.st_size <= limit)
        data = stream.read(info.st_size + 1)
        require(len(data) == info.st_size)
        return data


def source_files(path, revision, expected):
    raw = read_archive(path, 64 << 20)
    require(sha(raw) == expected)
    # Git puts the commit in a global PAX comment, before any paths.
    require(raw[156:157] == tarfile.XGLTYPE)
    files = {}
    seen = set()
    with tarfile.open(fileobj=BytesIO(raw), mode="r:") as archive:
        require(archive.pax_headers.get("comment") == revision)
        for entry in archive:
            require(entry.name not in seen and entry.pax_headers.get("comment") == revision)
            seen.add(entry.name)
            if entry.isdir():
                continue
            require(entry.type == tarfile.REGTYPE and entry.sparse is None)
            if entry.name in APP:
                files[entry.name] = archive.extractfile(entry).read()
        require(archive.pax_headers.get("comment") == revision and files.keys() == APP)
    return files


def command(*args):
    return subprocess.check_output(args, text=True, stderr=subprocess.DEVNULL,
                                   env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"},
                                   timeout=30).splitlines()


def owner(path):
    # Merged-/usr systems may still register the resolved library under /lib.
    candidates = [path]
    if path.is_relative_to("/usr/lib"):
        alias = Path("/") / path.relative_to("/usr")
        if alias.resolve() == path:
            candidates.append(alias)
    for name in candidates:
        try:
            lines = command("/usr/bin/dpkg-query", "-S", str(name))
        except subprocess.CalledProcessError as error:
            if error.returncode == 1:
                continue
            raise
        package, sep, location = lines[0].partition(": ")
        require(len(lines) == 1 and sep and location == str(name)
                and re.fullmatch(r"[a-z0-9][a-z0-9+.-]*(?::arm64)?", package))
        return package
    raise ValueError("Unowned runtime file")


def package_name(package):
    require(re.fullmatch(r"[a-z0-9][a-z0-9+.-]*(?::arm64)?", package))
    return package.removesuffix(":arm64")


def package_info(package):
    fmt = "${db:Status-Status}\t${binary:Package}\t${Version}\t${Architecture}\n"
    line, = command("/usr/bin/dpkg-query", "-W", "-f=" + fmt, package)
    status, name, version, arch = line.split("\t")
    require(status == "installed" and package_name(name) == package_name(package)
            and version and arch in ("arm64", "all"))
    return {"package": name, "version": version, "architecture": arch}


def dependencies(executable):
    # ldd is only given installed, package-listed executables, never image bytes.
    lines = command("/usr/bin/ldd", str(executable))
    # A distribution extension can have no DT_NEEDED entries on ARM64.
    if (executable.suffix == ".so" and len(lines) == 1
            and lines[0].strip() == "statically linked"):
        return
    require(lines)
    for line in lines:
        parts = line.split("=>")[-1].split()
        if not parts or parts[0].startswith("linux-vdso."):
            continue
        require(len(parts) == 2 and parts[0].startswith("/")
                and re.fullmatch(r"\(0x[0-9A-Fa-f]+\)", parts[1]))
        path = Path(parts[0])
        real = path.resolve(strict=True)
        require((path.is_relative_to("/lib") or path.is_relative_to("/usr/lib")) and ".." not in path.parts
                and real.is_relative_to("/usr/lib") and ".so" in path.name)
        yield path, real


def runtime_files():
    """Map exact image paths to installed bytes and package metadata."""
    installed = {}
    for package in PACKAGES:
        for entry in command("/usr/bin/dpkg-query", "-L", package):
            path = Path(entry)
            if path != PYTHON and not path.is_relative_to(LIB):
                continue
            if path.is_symlink() or not path.is_file():
                continue
            if (path == PYTHON or (path.suffix == ".py" and path.name not in
                                   ("sitecustomize.py", "usercustomize.py"))
                    or (path.suffix == ".so" and path.name.split(".")[0] in EXTENSIONS)):
                require(path.resolve(strict=True) == path)
                installed[path] = package
    require(installed.get(PYTHON) == "python3.12-minimal" and LIB / "os.py" in installed)
    require(any(p.name.startswith("_sqlite3.") for p in installed))
    with PYTHON.open("rb") as stream:
        header = stream.read(20)
    # ELF64, little endian, EM_AARCH64.
    require(header[:6] == b"\x7fELF\x02\x01" and header[18:20] == b"\xb7\x00")
    files = {("usr/bin/python3" if p == PYTHON else str(p)[1:]): (p, pkg)
             for p, pkg in installed.items()}
    for path in installed:
        if path != PYTHON and path.suffix != ".so":
            continue
        for target, real in dependencies(path):
            key = str(target)[1:]
            if key in files:
                require(files[key][0] == real)
            else:
                files[key] = real, owner(real)
    require("lib/ld-linux-aarch64.so.1" in files)
    for package in PACKAGES:
        notice = DOCS / package / "copyright"
        real = notice.resolve(strict=True)
        require(real.is_relative_to(DOCS) and real.name == "copyright")
        files[str(notice)[1:]] = real, owner(real)
    # Deduplicate before invoking dpkg. Prefer an explicit architecture when
    # -S names the same package as -L with an additional :arm64 suffix.
    packages = sorted({pkg for _, pkg in files.values()})
    queries = {package_name(pkg): pkg for pkg in packages}
    versions = {name: package_info(pkg) for name, pkg in queries.items()}
    return {name: (path, versions[package_name(pkg)]) for name, (path, pkg) in files.items()}


def members(data):
    """Accept only the builder's plain GNU headers, modes and zero padding."""
    seen = set()
    end = 0
    with tarfile.open(fileobj=BytesIO(data), mode="r:") as archive:
        for entry in archive:
            require(entry.name not in seen and entry.type in (tarfile.REGTYPE, tarfile.DIRTYPE))
            seen.add(entry.name)
            require(0 <= entry.size <= len(data) - entry.offset_data)
            canonical = tarfile.TarInfo(entry.name)
            canonical.type, canonical.size, canonical.mode = entry.type, entry.size, entry.mode
            require(data[end:entry.offset_data] == canonical.tobuf(tarfile.GNU_FORMAT))
            start = entry.offset_data
            stop = start + entry.size
            end = stop + (-stop % 512)
            require(not any(data[stop:end]))
            yield entry, data[start:stop]
        # Reject hidden payloads, concatenated archives and truncated trailers.
        length = end + 1024
        require(len(data) == length + (-length % tarfile.RECORDSIZE) and not any(data[end:]))


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def image_layer(raw, revision):
    blobs = {}
    for entry, data in members(raw):
        require(entry.type == tarfile.REGTYPE and entry.mode == 0o444 and len(blobs) < 5)
        blobs[entry.name] = data

    def blob(desc, kind):
        digest = desc["digest"]
        require(re.fullmatch("sha256:[0-9a-f]{64}", digest))
        data = blobs.pop("blobs/sha256/" + digest[7:])
        expected = {"mediaType": OCI + kind, "size": len(data), "digest": "sha256:" + sha(data)}
        if kind == "manifest.v1+json":
            expected.update(platform=PLATFORM, annotations={
                "org.opencontainers.image.ref.name": revision,
                "io.containerd.image.name": "localhost/mpx:" + revision,
            })
        require(canonical(desc) == canonical(expected))
        return data

    require(blobs.pop("oci-layout") == canonical({"imageLayoutVersion": "1.0.0"}))
    index = blobs.pop("index.json")
    item, = json.loads(index)["manifests"]
    require(index == canonical({"schemaVersion": 2, "manifests": [item]}))
    manifest = blob(item, "manifest.v1+json")
    obj = json.loads(manifest)
    layer, = obj["layers"]
    require(manifest == canonical({"mediaType": OCI + "manifest.v1+json", "schemaVersion": 2,
                                   "config": obj["config"], "layers": [layer]}))
    config = blob(obj["config"], "config.v1+json")
    content = blob(layer, "layer.v1.tar")
    require(not blobs)
    require(config == canonical({
        **PLATFORM, "rootfs": {"type": "layers", "diff_ids": [layer["digest"]]},
        "config": {
            "User": "65532:65532", "WorkingDir": "/app",
            "Entrypoint": ["/usr/bin/python3", "-m", "mpx.runtime"],
            "Env": ["PATH=/usr/bin", "HOME=/tmp", "PYTHONDONTWRITEBYTECODE=1", "PYTHONUNBUFFERED=1"],
            "Labels": {"org.opencontainers.image.revision": revision},
        },
    }))
    return item["digest"], content


def verify_layer(layer, app):
    fixed = {"etc/passwd": b"mpx:x:65532:65532:MPX:/tmp:/sbin/nologin\n",
             "etc/group": b"mpx:x:65532:\n", **{"app/" + k: v for k, v in app.items()}}
    dirs = {"tmp", "var/lib/mpx", "app", "etc"}
    runtime = runtime_files()
    inventory = {}
    for entry, data in members(layer):
        name = entry.name
        if entry.isdir():
            require(name in dirs and entry.mode == 0o755 and not data)
            dirs.remove(name)
        elif name in fixed:
            require(entry.mode == 0o444 and data == fixed.pop(name))
        else:
            require(name in runtime)
            path, info = runtime.pop(name)
            require(entry.mode == (0o555 if os.access(path, os.X_OK) else 0o444))
            require(path.read_bytes() == data)
            inventory[name] = {**info, "sha256": sha(data)}
    require(not dirs and not fixed and not runtime)
    return inventory


def preserve_notices(directory, runtime, rollback):
    """Copy Debian copyright files once per owner, including shared doc trees."""
    directory.mkdir(mode=0o700)
    rollback.callback(directory.rmdir)
    notices = {}
    owners = {}
    for package in sorted({info["package"] for info in runtime.values()}):
        name = package_name(package)
        try:
            source = (DOCS / name / "copyright").resolve(strict=True)
        except FileNotFoundError:
            notices[package] = {"status": "missing"}
            continue
        require(source.is_relative_to(DOCS) and source.name == "copyright")
        if source not in owners:
            owners[source] = owner(source)
        data = read_archive(source, 16 << 20)
        dest = directory / (name + ".copyright")
        fd = os.open(dest, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        rollback.callback(dest.unlink)
        with os.fdopen(fd, "wb") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
        notices[package] = {"status": "preserved", "owner": owners[source],
                            "path": "notices/" + dest.name, "sha256": sha(data)}
    return notices


def verify(image, revision, source, expected):
    require(re.fullmatch("[0-9a-f]{40}", revision) and re.fullmatch("[0-9a-f]{64}", expected))
    app = source_files(source, revision, expected)
    digest, layer = image_layer(read_archive(image, 128 << 20), revision)
    inventory = {
        "digest": digest, "revision": revision, **PLATFORM, "source_sha256": expected,
        "app": {name: sha(data) for name, data in app.items()},
        "runtime": verify_layer(layer, app),
    }
    # Private output only. Link atomically without replacing another build's report.
    target = image.with_name("inventory.json")
    with ExitStack() as rollback, tempfile.NamedTemporaryFile(dir=image.parent) as report:
        inventory["notices"] = preserve_notices(image.with_name("notices"),
                                                inventory["runtime"], rollback)
        report.write(canonical(inventory) + b"\n")
        report.flush()
        os.fsync(report.fileno())
        os.link(report.name, target)
        rollback.pop_all()
    return "localhost/mpx@" + digest


def main(argv):
    try:
        image, revision, source, expected = argv
        reference = verify(Path(image), revision, Path(source), expected)
    except Exception:
        # Archive names, package inventory and local diagnostics are private.
        print("MPX image verification failed", file=sys.stderr)
        return 1
    print(reference)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
