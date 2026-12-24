"""Build the local ARM64 OCI archive offline from a reviewed MPX source tree."""
import argparse
import hashlib
from io import BytesIO
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import stat
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
TYPES = "application/vnd.oci.image."

# In isolated Python mode the script directory is not on sys.path. Share the
# host and input safety checks. The verifier never imports the builder.
spec = importlib.util.spec_from_file_location("mpx_checks", ROOT / "packaging/verify.py")
checks = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checks)


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def encoded(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def insert(archive, name, data, mode=0o444):
    item = tarfile.TarInfo(name)
    item.mode = mode
    item.size = len(data)
    archive.addfile(item, BytesIO(data))


def sources():
    files = {}
    remaining = 32 << 20
    pending = [ROOT / "src", ROOT / "web"]
    count = 0
    while pending:
        directory = pending.pop()
        if not stat.S_ISDIR(directory.lstat().st_mode):
            raise ValueError
        for path in directory.iterdir():
            name = path.relative_to(ROOT).as_posix()
            count += 1
            if count > 2048 or len(name) > 240:
                raise ValueError
            if stat.S_ISDIR(path.lstat().st_mode):
                if not re.fullmatch(r"[A-Za-z0-9_-]+", path.name):
                    raise ValueError
                pending.append(path)
                continue
            checks.input_name(name)
            files[name] = checks.read_archive(path, min(remaining, 8 << 20), allow_empty=True)
            remaining -= len(files[name])
    checks.check_sources(files)
    return files


def compile_binary(files):
    with tempfile.TemporaryDirectory(prefix="mpx-build-") as tmp:
        work = Path(tmp).resolve()
        for name, data in files.items():
            dest = work / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(data)
        env = checks.environment(work)
        compiler, _ = checks.host_compiler(work, env)
        subprocess.run([
            compiler, "--edition=2021", "--crate-type=bin", "-C", "opt-level=3", "-C", "strip=symbols",
            "-C", "panic=abort", "-C", "target-feature=+crt-static", "-C", "codegen-units=1",
            "-C", "link-arg=-fuse-ld=bfd", "-C", "link-arg=-Wl,--build-id=none", "--crate-name=mpx",
            "--remap-path-prefix=" + str(work) + "=/build",
            "--emit=link=mpx,dep-info=mpx.d", "-C", "link-arg=-Wl,-Map=mpx.map", "src/main.rs",
        ], cwd=work, env=env, check=True, timeout=600, stdin=subprocess.DEVNULL,
           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        checks.check_dependencies(work, files)
        binary = checks.read_archive(work / "mpx", 32 << 20)
        checks.static_elf(binary)
        return binary


def layer(binary):
    output = BytesIO()
    with tarfile.open(fileobj=output, mode="w", format=tarfile.GNU_FORMAT) as tar:
        for folder in ("tmp", "var/lib/mpx", "app", "etc"):
            directory = tarfile.TarInfo(folder)
            directory.type = tarfile.DIRTYPE
            directory.mode = 0o755
            tar.addfile(directory)
        insert(tar, "app/mpx", binary, 0o555)
    return output.getvalue()


def descriptor(media, data):
    return dict(mediaType=TYPES + media, digest=digest(data), size=len(data))


def build(out, revision):
    if (os.getuid() == 0 or os.geteuid() == 0 or platform.system() != "Linux"
            or platform.machine() != "aarch64" or not re.fullmatch("[0-9a-f]{40}", revision)):
        raise ValueError
    files = sources()
    inputs = {name: hashlib.sha256(data).hexdigest() for name, data in files.items()}
    data = layer(compile_binary(files))
    settings = dict(User="65532:65532", WorkingDir="/app",
                    Env=["PATH=/app", "HOME=/tmp", "TMPDIR=/tmp"],
                    Entrypoint=["/app/mpx"],
                    Labels={"org.opencontainers.image.revision": revision,
                            "org.opencontainers.image.version": checks.release(files),
                            "io.mpx.inputs": digest(encoded(inputs))})
    config = encoded(dict(architecture="arm64", os="linux", config=settings,
                          rootfs=dict(type="layers", diff_ids=[digest(data)])))
    manifest = encoded(dict(schemaVersion=2, mediaType=TYPES + "manifest.v1+json",
                            config=descriptor("config.v1+json", config),
                            layers=[descriptor("layer.v1.tar", data)]))
    item = descriptor("manifest.v1+json", manifest)
    item["platform"] = dict(architecture="arm64", os="linux")
    item["annotations"] = {"org.opencontainers.image.ref.name": revision,
                           "io.containerd.image.name": "localhost/mpx:" + revision}
    with tarfile.open(out, mode="x", format=tarfile.GNU_FORMAT) as tar:
        insert(tar, "oci-layout", encoded({"imageLayoutVersion": "1.0.0"}))
        insert(tar, "index.json", encoded(dict(schemaVersion=2, manifests=[item])))
        for blob in (manifest, config, data):
            insert(tar, "blobs/" + digest(blob).replace(":", "/"), blob)
    print("localhost/mpx@" + digest(manifest))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("revision")
    args = parser.parse_args()
    os.umask(0o077)
    try:
        build(args.archive, args.revision)
    except Exception:
        sys.exit("MPX image build failed")
