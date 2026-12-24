"""Trusted operator adapter for one confirmed copy, using the existing transfer protocol."""
import collections
import fcntl
import hashlib
import importlib.util
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile

spec = importlib.util.spec_from_file_location("transfer", Path(__file__).with_name("transfer.py"))
transfer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(transfer)


def send(source, suffix, receiver, refresh):
    # Neither an original path nor a filename supplied by the page can
    # become a transfer path. The native player already probed the copy.
    if suffix == ".wave":
        suffix = ".wav"
    if suffix not in {"." + ext for ext in transfer.AUDIO}:
        raise ValueError
    with tempfile.TemporaryDirectory(prefix="mpx-intake-") as work:
        root = Path(work).resolve(strict=True)
        folder = root / "MPX Imports"
        folder.mkdir(mode=0o700)
        scratch = root / "upload"
        digest, total = hashlib.sha256(), 0
        with scratch.open("xb") as dest:
            while chunk := source.read(transfer.BLOCK):
                total += len(chunk)
                if total > 1 << 30:
                    raise ValueError
                digest.update(chunk)
                dest.write(chunk)
        if not total:
            raise ValueError
        with scratch.open("rb") as inp:
            if inp.read(8).startswith(transfer.EXEC_HEADERS):
                raise ValueError
        name = digest.hexdigest() + suffix
        path = folder / name
        scratch.rename(path)
        item = transfer.Item((folder.name, name), transfer.signature(path.stat()))
        with transfer.root_dir(str(root)) as fd:
            result = transfer.copy(fd, [item], receiver, collections.Counter(), timeout=300)
        if result not in (["copied"], ["skipped"]):
            raise ValueError
        # A retry after a publication failure must still rescan a verified
        # identical file. A conflict must never publish or overwrite.
        refresh()


def main(args):
    os.umask(0o077)
    if len(args) < 5 or args[3] != "--":
        raise ValueError
    suffix, lock, publisher = args[:3]
    command = args[4:]
    if not all(os.path.isabs(path) for path in (lock, publisher, command[0])):
        raise ValueError
    def refresh():
        subprocess.run([publisher], check=True, timeout=1800, stdin=subprocess.DEVNULL,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    fd = os.open(lock, os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_uid != os.getuid():
            raise ValueError
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        send(sys.stdin.buffer, suffix, command, refresh)
    finally:
        os.close(fd)


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except Exception:
        sys.exit("Import unconfirmed. Check the destination before retrying.")
