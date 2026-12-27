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
import platform
import re
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import tomllib


DOCS = Path("/usr/share/doc")
OCI = "application/vnd.oci.image."
PLATFORM = {"architecture": "arm64", "os": "linux"}


def require(ok):
    if not ok:
        raise ValueError("Verification failed")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def read_archive(path, limit, *, allow_empty=False):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and 0 <= info.st_size <= limit
                and (allow_empty or info.st_size > 0))
        data = stream.read(info.st_size + 1)
        require(len(data) == info.st_size)
        return data


def input_name(name):
    require(len(name) <= 240 and re.fullmatch(
        r"(?:src/(?:[a-zA-Z0-9_-]+/)*[a-zA-Z0-9_-]+\.rs"
        r"|web/(?:[a-zA-Z0-9_-]+/)*[a-zA-Z0-9_-][a-zA-Z0-9_.-]*\.(?:html|css|js)"
        r"|web/(?:favicon\.svg|wizard\.png))", name))


def release(files):
    raw = files.get("src/version.rs", b"")
    match = re.fullmatch(rb'pub const VERSION: &str = "((?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2})";\n', raw)
    require(match)
    return match[1].decode("ascii")


def check_sources(files):
    """Only plain Rust modules and literal references to staged web assets."""
    require(files.get("src/main.rs") and files.get("web/index.html"))
    for name, data in files.items():
        if not name.endswith(".rs"):
            continue
        source = data.decode("utf-8")
        # No external crates, procedural macros, out-of-tree modules or
        # assembler inputs. Do not permit macro aliases or computed includes.
        # macOS-only option_env! has no value in the sanitized environment.
        # Any actual environment dependencies are rejected with the dep-info.
        require(not re.search(r"\b(?:proc_macro(?:_attribute|_derive)?|include|asm|global_asm)\b"
                              r"|\benv\s*!|\bproc-macro\b", source))
        # Comments can separate tokens in an attribute or extern declaration.
        gap = r"(?:\s|//[^\n]*\n|/\*(?:[^*]|\*(?!/))*\*/)*"
        require(not re.search(r"\bextern\b" + gap + r"crate\b", source))
        for attr in re.finditer(r"(?:\[|,)" + gap + r"(?:r#)?path" + gap + "=", source):
            literal = re.compile(r'\s*"([A-Za-z0-9_-]+\.rs)"\s*\]').match(source, attr.end())
            require(literal and name.rpartition("/")[0] + "/" + literal[1] in files)
        for token in re.finditer(r"\binclude_(?:bytes|str)\b", source):
            literal = re.compile(r'\s*!\s*\(\s*"((?:\.\./)+web/[a-zA-Z0-9_./-]+)"\s*,?\s*\)').match(
                source, token.end())
            require(literal)
            relative = literal[1]
            prefix = "../" * name.count("/")
            require(relative.startswith(prefix) and relative[len(prefix):] in files)


def source_files(path, revision, expected):
    raw = read_archive(path, 64 << 20)
    require(sha(raw) == expected)
    # The trusted caller supplies both the signed revision and its archive
    # checksum. Git puts the commit in a global PAX comment before any paths.
    require(raw[156:157] == tarfile.XGLTYPE)
    files = {}
    seen = set()
    remaining = 32 << 20
    with tarfile.open(fileobj=BytesIO(raw), mode="r:") as archive:
        require(archive.pax_headers.get("comment") == revision)
        for entry in archive:
            name = entry.name
            require(name not in seen and len(seen) < 4096 and len(name) <= 240
                    and entry.pax_headers.get("comment") == revision
                    and all(part not in ("", ".", "..") for part in name.split("/")))
            seen.add(name)
            if entry.isdir():
                require(entry.size == 0)
                continue
            require(entry.type == tarfile.REGTYPE and entry.sparse is None)
            if name.startswith(("src/", "web/")):
                input_name(name)
                require(0 <= entry.size <= min(remaining, 8 << 20))
                files[name] = archive.extractfile(entry).read()
                require(len(files[name]) == entry.size)
                remaining -= entry.size
        require(archive.pax_headers.get("comment") == revision)
    check_sources(files)
    return files


def environment(work):
    return {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "HOME": str(work),
            "TMPDIR": str(work), "SOURCE_DATE_EPOCH": "0"}


def host_compiler(work, env):
    # Only the caller's trusted search path selects rustc. A rustup proxy may
    # be a hard link. Resolve the installed native toolchain without invoking
    # rustup, honoring overrides from the archive, or fetching any component.
    selected = Path(shutil.which("rustc") or "")
    require(selected.is_absolute() and selected.is_file())
    proxy = selected.with_name("rustup")
    if selected.resolve().name == "rustup" or (proxy.is_file() and selected.samefile(proxy)):
        home = Path(os.environ.get("RUSTUP_HOME") or Path.home() / ".rustup")
        require(home.is_absolute())
        toolchain = os.environ.get("RUSTUP_TOOLCHAIN")
        if not toolchain:
            with (home / "settings.toml").open("rb") as settings:
                toolchain = tomllib.load(settings)["default_toolchain"]
        target = "-aarch64-unknown-linux-gnu"
        if not toolchain.endswith(target):
            toolchain += target
        require(re.fullmatch(r"(?:stable|1\.\d+(?:\.\d+)?)" + target, toolchain))
        selected = home / "toolchains" / toolchain / "bin/rustc"
    compiler = selected.resolve(strict=True)
    require(compiler.name == "rustc" and os.access(compiler, os.X_OK))
    version = subprocess.check_output([compiler, "-vV"], cwd=work, env=env, timeout=15,
                                      stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                      text=True)
    release = re.search(r"^release: (1\.(\d+)\.\d+)$", version, re.M)
    require(release and int(release[2]) >= 84
            and "host: aarch64-unknown-linux-gnu" in version.splitlines())
    return compiler, release[1]


def check_dependencies(work, files):
    # rustc emits a Make rule for each output. Only simple relative source
    # names are allowed. Normalize nested src/module/../../web/... references.
    rules = read_archive(work / "mpx.d", 1 << 20).decode("ascii").splitlines()
    found = set()
    for line in rules:
        if not line:
            continue
        target, colon, deps = line.partition(":")
        require(colon)
        for name in deps.split():
            require(not name.startswith("/") and os.path.normpath(name) in files)
        if deps.strip():
            require(target in ("mpx", "mpx.d") and "src/main.rs" in deps.split())
            found.add(target)
        else:
            require(os.path.normpath(target) in files)
    require("mpx" in found)


def static_elf(data):
    """Check ELF program headers in memory. Never execute a candidate or run ldd."""
    require(data[:7] == b"\x7fELF\x02\x01\x01" and len(data) >= 64)
    kind, machine, version, entry, offset = struct.unpack_from("<HHIQQ", data, 16)
    size, stride, count = struct.unpack_from("<HHH", data, 52)
    require(kind in (2, 3) and machine == 183 and version == 1 and entry > 0
            and size == 64 and stride == 56 and 0 < count <= 256
            and size <= offset <= len(data) - stride * count)
    executable = False
    for index in range(count):
        segment, flags, start, address, _, length, memory, _ = struct.unpack_from(
            "<IIQQQQQQ", data, offset + index * stride)
        require(segment != 3 and start + length <= len(data))  # no PT_INTERP
        if segment == 1:  # PT_LOAD
            require(memory >= length and flags & 3 != 3)
            if flags & 1 and address <= entry < address + length:
                executable = True
        if segment == 2:  # static PIEs can still need a local relocation table
            require(0 < length <= 65536 and length % 16 == 0)
            tags = [struct.unpack_from("<Q", data, p)[0] for p in range(start, start + length, 16)]
            require(0 in tags and 1 not in tags)  # DT_NULL, no DT_NEEDED
    require(executable)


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


def file_hash(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def linked_inputs(work, compiler):
    """Account for static GNU link inputs outside the disposable object tree."""
    rustlib = compiler.parents[1] / "lib/rustlib/aarch64-unknown-linux-gnu/lib"
    native, rust, packages = {}, {}, {}
    for line in read_archive(work / "mpx.map", 64 << 20).splitlines():
        if not line.startswith(b"LOAD "):
            continue
        # GNU BFD marks its generated AArch64 veneers with this exact
        # synthetic LOAD record. Never exempt a real file or any other name.
        if line == b"LOAD linker stubs":
            require(not os.path.lexists(work / "linker stubs"))
            continue
        path = (work / os.fsdecode(line[5:].strip())).resolve()
        if path.is_relative_to(work):
            require(path.suffix == ".o")
        elif path.is_relative_to(rustlib):
            require(path.suffix in (".rlib", ".a", ".o"))
            rust[path.name] = file_hash(path)
        else:
            require(path.is_relative_to("/usr/lib") and path.suffix in (".o", ".a"))
            name = str(path.relative_to("/usr/lib"))
            if name in native:
                continue
            package = owner(path)
            if package not in packages:
                packages[package] = package_info(package)
            native[name] = {**packages[package], "sha256": file_hash(path)}
    require(any(name.startswith("libstd-") for name in rust)
            and any(name.endswith("/libc.a") for name in native))
    return native, rust


def rebuild(files, binary):
    # This command and its freshly materialized inputs are independent of
    # build.py, the extracted checkout, and the contents of the image.
    with tempfile.TemporaryDirectory(prefix="mpx-verify-") as tmp:
        work = Path(tmp).resolve()
        for name, data in files.items():
            path = work / name
            path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            with path.open("xb") as out:
                out.write(data)
        env = environment(work)
        compiler, version = host_compiler(work, env)
        subprocess.run([
            compiler, "--edition=2021", "--crate-type=bin", "-C", "opt-level=3", "-C", "strip=symbols",
            "-C", "panic=abort", "-C", "target-feature=+crt-static", "-C", "codegen-units=1",
            "-C", "link-arg=-fuse-ld=bfd", "-C", "link-arg=-Wl,--build-id=none", "--crate-name=mpx",
            "--remap-path-prefix=" + str(work) + "=/build",
            "--emit=link=mpx,dep-info=mpx.d", "-C", "link-arg=-Wl,-Map=mpx.map", "src/main.rs",
        ], cwd=work, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
           stderr=subprocess.DEVNULL, timeout=600, check=True)
        check_dependencies(work, files)
        require(read_archive(work / "mpx", 32 << 20) == binary)
        native, rust = linked_inputs(work, compiler)
        toolchain = {"version": version, "sha256": file_hash(compiler), "libraries": rust}
        return native, toolchain, compiler.parents[1] / "share/doc/rust"


def members(data):
    """Accept only the builder's plain GNU headers, modes and zero padding."""
    seen = set()
    end = 0
    # Inspect one block at a time. Do not let the tar reader follow extension
    # headers, sparse maps or attacker-supplied PAX sizes in an untrusted OCI.
    while any(header := data[end:end + 512]):
        entry = tarfile.TarInfo.frombuf(header, "ascii", "strict")
        require(len(seen) < 5 and entry.name not in seen
                and entry.type in (tarfile.REGTYPE, tarfile.DIRTYPE))
        seen.add(entry.name)
        start = end + 512
        require(0 <= entry.size <= len(data) - start)
        canonical = tarfile.TarInfo(entry.name)
        canonical.type, canonical.size, canonical.mode = entry.type, entry.size, entry.mode
        require(header == canonical.tobuf(tarfile.GNU_FORMAT))
        stop = start + entry.size
        end = stop + (-stop % 512)
        require(not any(data[stop:end]))
        yield entry, data[start:stop]
    # Reject hidden payloads, concatenated archives and truncated trailers.
    length = end + 1024
    require(len(data) == length + (-length % tarfile.RECORDSIZE) and not any(data[end:]))


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def image_layer(raw, revision, inputs):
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
    require(len(index) <= 4096)
    item, = json.loads(index)["manifests"]
    require(index == canonical({"schemaVersion": 2, "manifests": [item]}))
    manifest = blob(item, "manifest.v1+json")
    require(len(manifest) <= 4096)
    obj = json.loads(manifest)
    layer, = obj["layers"]
    require(manifest == canonical({"mediaType": OCI + "manifest.v1+json", "schemaVersion": 2,
                                   "config": obj["config"], "layers": [layer]}))
    config = blob(obj["config"], "config.v1+json")
    content = blob(layer, "layer.v1.tar")
    require(not blobs)
    require(len(config) <= 8192)
    version = json.loads(config)["config"]["Labels"]["org.opencontainers.image.version"]
    require(isinstance(version, str))
    declaration = f'pub const VERSION: &str = "{version}";\n'.encode("ascii")
    require(release({"src/version.rs": declaration}) == version
            and inputs.get("src/version.rs") == sha(declaration))
    require(config == canonical({
        **PLATFORM, "rootfs": {"type": "layers", "diff_ids": [layer["digest"]]},
        "config": {
            "User": "65532:65532", "WorkingDir": "/app",
            "Entrypoint": ["/app/mpx"],
            "Env": ["PATH=/app", "HOME=/tmp", "TMPDIR=/tmp"],
            "Labels": {"org.opencontainers.image.revision": revision,
                       "org.opencontainers.image.version": version,
                       "io.mpx.inputs": "sha256:" + sha(canonical(inputs))},
        },
    }))
    return item["digest"], content


def verify_layer(layer):
    dirs = {"tmp", "var/lib/mpx", "app", "etc"}
    binary = None
    for entry, data in members(layer):
        if entry.isdir():
            require(entry.name in dirs and entry.mode == 0o755 and not data)
            dirs.remove(entry.name)
        else:
            require(entry.name == "app/mpx" and entry.mode == 0o555 and binary is None)
            static_elf(data)
            binary = data
    require(not dirs and binary)
    return binary


def preserve_notices(directory, runtime, rust_docs, rollback):
    """Copy Debian copyright files and the installed Rust toolchain notices."""
    directory.mkdir(mode=0o700)
    rollback.callback(directory.rmdir)
    notices = {}
    owners = {}

    def copy_notice(key, owner_name, source, name):
        data = read_archive(source, 16 << 20)
        dest = directory / name
        fd = os.open(dest, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        rollback.callback(dest.unlink)
        with os.fdopen(fd, "wb") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
        notices[key] = {"status": "preserved", "owner": owner_name,
                        "path": "notices/" + dest.name, "sha256": sha(data)}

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
        copy_notice(package, owners[source], source, name + ".copyright")

    for name in ("COPYRIGHT", "LICENSE-APACHE", "LICENSE-MIT"):
        source = rust_docs / name
        key = "rust-" + name
        if not source.exists():
            notices[key] = {"status": "missing"}
        else:
            require(source.resolve(strict=True) == source)
            copy_notice(key, "rust", source, key)
    return notices


def verify(image, revision, source, expected):
    require(os.getuid() != 0 and os.geteuid() != 0 and platform.system() == "Linux"
            and platform.machine() == "aarch64")
    require(re.fullmatch("[0-9a-f]{40}", revision) and re.fullmatch("[0-9a-f]{64}", expected))
    app = source_files(source, revision, expected)
    inputs = {name: sha(data) for name, data in app.items()}
    digest, layer = image_layer(read_archive(image, 40 << 20), revision, inputs)
    binary = verify_layer(layer)
    native, toolchain, rust_docs = rebuild(app, binary)
    inventory = {
        "digest": digest, "revision": revision, **PLATFORM, "source_sha256": expected,
        "app": inputs, "runtime": {"app/mpx": {"sha256": sha(binary), "static": True}},
        "toolchain": toolchain, "native": native,
    }
    # Private output only. Link atomically without replacing another build's report.
    target = image.with_name("inventory.json")
    with ExitStack() as rollback, tempfile.NamedTemporaryFile(dir=image.parent) as report:
        inventory["notices"] = preserve_notices(image.with_name("notices"),
                                                native, rust_docs, rollback)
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
    os.umask(0o077)
    sys.exit(main(sys.argv[1:]))
