"""Preview or incrementally copy an explicitly selected library over a private pipe."""

import argparse
import fcntl
import hashlib
import json
import os
import re
import secrets
import select as readiness
import stat
import subprocess
import sys
import time
import unicodedata
from collections import defaultdict
from contextlib import contextmanager
from typing import NamedTuple

AUDIO = set("aac aif aiff alac ape dff dsf flac m4a m4b mka mp3 mpc oga ogg opus wav wma wv".split())
ART = {"jpg", "jpeg", "png", "webp"}
SIDECAR = ART | {"cue", "lrc"}
BLOCK = 256 * 1024
HEADER_LIMIT = 32768
QUIET_SECONDS = 60
MIB = 1024 * 1024
RESERVE = 128 * MIB
MAX_ENTRIES = 100_000
MAX_DEPTH = 48
MAX_FILE = 64 * 1024 * MIB
STAGING = re.compile(r"\.mpx-[0-9a-f]{32}")
DEVICE = re.compile(r"(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³]|conin\$|conout\$)", re.I)
UNSAFE_SUFFIX = set(("app bat bin cmd com cpl dll exe hta jar js lnk msi pif ps1 py "
                     "scf scr sh url vbs command desktop download part partial crdownload tmp").split())
EXEC_HEADERS = (
    b"#!", b"MZ", b"\x7fELF", b"\xcf\xfa\xed\xfe", b"\xce\xfa\xed\xfe",
    b"\xfe\xed\xfa\xcf", b"\xfe\xed\xfa\xce", b"\xca\xfe\xba\xbe", b"\xca\xfe\xba\xbf",
)


class Invalid(ValueError):
    """Refuse unsafe inputs or a malformed conversation."""


class Changed(Exception):
    """The offered snapshot no longer exists."""


def check(condition):
    if not condition:
        raise Invalid()


def safe_name(name):
    return (isinstance(name, str) and bool(name) and name[0] not in ".- "
            and name[-1] not in ". " and len(name.encode("utf8", "replace")) <= 255
            and not any(c in '/\\:*?"<>|' or unicodedata.category(c).startswith("C")
                        or c in "\u2028\u2029" for c in name)
            and not DEVICE.fullmatch(name.split(".")[0].rstrip())
            and UNSAFE_SUFFIX.isdisjoint(p.rstrip() for p in name.casefold().split(".")[1:]))


def extension(name):
    return name.rpartition(".")[2].casefold() if "." in name else ""


def reparse(info):
    return bool(getattr(info, "st_file_attributes", 0) & 0x400)


def info_at(directory, name):
    return os.stat(name, dir_fd=directory, follow_symlinks=False)


def open_dir(parent, name, create=False, budget=None):
    try:
        before = info_at(parent, name)
    except FileNotFoundError:
        if not create:
            raise
        if budget is not None:
            budget.charge(parent, 0)
        os.mkdir(name, 0o700, dir_fd=parent)
        os.fsync(parent)
        before = info_at(parent, name)
    check(stat.S_ISDIR(before.st_mode) and not reparse(before))
    fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
    if not os.path.samestat(before, os.fstat(fd)):
        os.close(fd)
        raise Invalid()
    return fd


@contextmanager
def walk_dirs(root, parts, create=False, budget=None):
    fd = os.dup(root)
    try:
        for part in parts:
            check(safe_name(part))
            child = open_dir(fd, part, create, budget)
            os.close(fd)
            fd = child
            check(os.fstat(fd).st_dev == os.fstat(root).st_dev)
        yield fd
    finally:
        os.close(fd)


@contextmanager
def root_dir(path, create=False):
    # The explicitly supplied root may itself be a mount. Never resolve links.
    check(path and not path.startswith("-") and ".." not in path.split("/"))
    parts = [p for p in path.split("/") if p not in ("", ".")]
    check(parts or not path.startswith("/"))
    fd = os.open("/" if path.startswith("/") else ".", os.O_RDONLY | os.O_DIRECTORY)
    try:
        for i, part in enumerate(parts):
            child = open_dir(fd, part, create and i == len(parts) - 1)
            os.close(fd)
            fd = child
        yield fd
    finally:
        os.close(fd)


def regular(info):
    return (stat.S_ISREG(info.st_mode) and not reparse(info)
            and not (info.st_mode & 0o111) and info.st_nlink == 1)


def signature(info):
    return (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns)


def verify(file, directory, name, expected):
    if (signature(os.fstat(file.fileno())) != expected
            or signature(info_at(directory, name)) != expected):
        raise Changed()


@contextmanager
def reader(directory, name, expected):
    info = info_at(directory, name)
    if not regular(info) or signature(info) != expected:
        raise Changed()
    flags = os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW
    with os.fdopen(os.open(name, flags, dir_fd=directory), "rb") as file:
        verify(file, directory, name, expected)
        yield file


class Item(NamedTuple):
    parts: tuple
    snapshot: tuple

    @property
    def size(self):
        return self.snapshot[2]


def scan(directory, prefix, cutoff, report, remaining):
    device = os.fstat(directory).st_dev
    check(len(prefix) < MAX_DEPTH)
    names = []
    with os.scandir(directory) as entries:
        for entry in entries:
            check(remaining[0] > 0)
            remaining[0] -= 1
            names.append(entry.name)
    for name in sorted(names):
        try:
            if not safe_name(name):
                report["excluded"] += 1
                continue
            info = info_at(directory, name)
            parts = prefix + (name,)
            if reparse(info) or info.st_dev != device:
                report["excluded"] += 1
            elif stat.S_ISDIR(info.st_mode):
                with walk_dirs(directory, (name,)) as child:
                    yield from scan(child, parts, cutoff, report, remaining)
            elif not regular(info) or extension(name) not in AUDIO | SIDECAR:
                report["excluded"] += 1
            elif not info.st_size or info.st_mtime_ns > cutoff:
                report["deferred"] += 1
            else:
                snapshot = signature(info)
                with reader(directory, name, snapshot) as file:
                    if file.read(8).startswith(EXEC_HEADERS):
                        report["excluded"] += 1
                        continue
                    verify(file, directory, name, snapshot)
                yield Item(parts, snapshot)
        except (FileNotFoundError, Changed):
            report["deferred"] += 1
        except OSError:
            report["errors"] += 1


def sample(formats, maximum):
    # Allocate slots round-robin, then spread each format's picks across paths.
    if maximum is None:
        for group in formats.values():
            yield from group
        return
    groups = [formats[ext] for ext in sorted(formats)]
    slots = [0] * len(groups)
    while maximum:
        previous = maximum
        for i, group in enumerate(groups):
            if slots[i] < len(group):
                slots[i] += 1
                maximum -= 1
                if maximum == 0:
                    break
        if previous == maximum:
            break
    for group, count in zip(groups, slots):
        for i in range(count):
            yield group[i * (len(group) - 1) // max(1, count - 1)]


def select(root, maximum, report):
    formats = defaultdict(list)
    extras = defaultdict(list)
    cutoff = time.time_ns() - QUIET_SECONDS * 10**9
    for item in scan(root, (), cutoff, report, [MAX_ENTRIES]):
        ext = extension(item.parts[-1])
        if ext in AUDIO:
            formats[ext].append(item)
        else:
            extras[item.parts[:-1]].append(item)
    albums = defaultdict(set)
    for item in sample(formats, maximum):
        albums[item.parts[:-1]].add(item.parts[-1].rsplit(".", 1)[0].casefold())
        report["tracks"] += 1
        yield item
    for folder, stems in albums.items():
        for item in extras[folder]:
            name = item.parts[-1]
            if extension(name) == "lrc" and name.rsplit(".", 1)[0].casefold() not in stems:
                continue
            report["sidecars"] += 1
            yield item


def digest(file, size):
    result = hashlib.sha256()
    while size:
        block = file.read(min(BLOCK, size))
        check(block)
        result.update(block)
        size -= len(block)
    return result.hexdigest()


class Pipe:
    """Bound each wait for progress, including partial lines and blocked writes."""
    def __init__(self, stream, timeout, writing=False):
        self.fd = stream.fileno()
        self.timeout = timeout * 1000
        self.poll = readiness.poll()
        self.poll.register(self.fd, readiness.POLLOUT if writing else readiness.POLLIN)
        self.buffer = bytearray()

    def wait(self):
        if not self.poll.poll(self.timeout):
            raise TimeoutError()

    def read(self, count):
        if self.buffer:
            data = bytes(self.buffer[:count])
            del self.buffer[:count]
            return data
        self.wait()
        return os.read(self.fd, count)

    def readline(self, limit):
        while b"\n" not in self.buffer and len(self.buffer) < limit:
            self.wait()
            data = os.read(self.fd, limit - len(self.buffer))
            check(data)
            self.buffer.extend(data)
        end = self.buffer.find(b"\n") + 1 or limit
        line = bytes(self.buffer[:end])
        del self.buffer[:end]
        return line

    def write(self, data):
        view = memoryview(data)
        while view:
            self.wait()
            # Sender data uses a nonblocking pipe. Receiver replies fit in PIPE_BUF.
            try:
                count = os.write(self.fd, view)
            except BlockingIOError:
                continue
            check(count)
            view = view[count:]


def send(pipe, message):
    line = json.dumps(message, ensure_ascii=False).encode() + b"\n"
    check(len(line) <= HEADER_LIMIT)
    pipe.write(line)


def read(pipe):
    line = pipe.readline(HEADER_LIMIT + 1)
    check(len(line) <= HEADER_LIMIT and line.endswith(b"\n"))
    return json.loads(line.decode("utf8"))


def offer(root, item, outbound, inbound):
    name = item.parts[-1]
    with walk_dirs(root, item.parts[:-1]) as directory:
        with reader(directory, name, item.snapshot) as file:
            sha = digest(file, item.size)
            verify(file, directory, name, item.snapshot)
            send(outbound, [item.parts, item.size, sha])
            reply = read(inbound)
            if reply in ("skipped", "conflicts"):
                verify(file, directory, name, item.snapshot)
                return reply
            check(reply == "send")
            file.seek(0)
            remaining = item.size
            while remaining:
                block = file.read(min(remaining, BLOCK))
                check(block)
                outbound.write(block)
                remaining -= len(block)
            # Without this trailer the receiver must discard its staging file.
            verify(file, directory, name, item.snapshot)
            send(outbound, "commit")
            reply = read(inbound)
            check(reply in ("copied", "conflicts", "skipped"))
            return reply


class Budget:
    """Charge existing contents once, then reserve space before each creation."""
    def __init__(self, root, capacity_mib):
        self.block = max(os.fstatvfs(root).f_frsize, 4096)
        self.remaining = capacity_mib * MIB - RESERVE
        self.entries = self.remaining // self.block  # capacity bounds the complete inventory
        self.inventory(root, 0)

    def allocation(self, size):
        return max(1, (size + self.block - 1) // self.block) * self.block

    def inventory(self, directory, depth):
        check(depth < MAX_DEPTH)
        device = os.fstat(directory).st_dev
        with os.scandir(directory) as entries:
            for entry in entries:
                check(self.entries > 0)
                self.entries -= 1
                info = info_at(directory, entry.name)
                check(info.st_dev == device)
                self.remaining -= max(self.allocation(info.st_size), info.st_blocks * 512)
                if stat.S_ISDIR(info.st_mode):
                    child = open_dir(directory, entry.name)
                    try:
                        self.inventory(child, depth + 1)
                    finally:
                        os.close(child)

    def charge(self, directory, size):
        cost = self.allocation(size)
        check(self.entries > 0 and cost <= self.remaining)
        check_space(directory, cost)
        self.remaining -= cost
        self.entries -= 1


def check_space(directory, needed):
    stats = os.fstatvfs(directory)
    check(stats.f_bavail * stats.f_frsize >= needed + RESERVE)


def recover_link(directory, name, info, sha):
    # A kill between link and unlink leaves two names for the same complete file.
    # Only remove the private staging alias; never remove a lone partial stage.
    if (info.st_nlink != 2 or info.st_uid != os.geteuid()
            or info.st_mode != (stat.S_IFREG | 0o600)):
        return
    with os.scandir(directory) as entries:
        for entry in entries:
            if not STAGING.fullmatch(entry.name) or not os.path.samestat(info, info_at(directory, entry.name)):
                continue
            flags = os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW
            with os.fdopen(os.open(name, flags, dir_fd=directory), "rb") as file:
                verify(file, directory, name, signature(info))
                if digest(file, info.st_size) != sha:
                    return
                verify(file, directory, name, signature(info))
                verify(file, directory, entry.name, signature(info))
                os.fsync(directory)
                os.unlink(entry.name, dir_fd=directory)
                os.fsync(directory)
                return


def existing(directory, name, size, sha):
    try:
        info = info_at(directory, name)
    except FileNotFoundError:
        return None
    if info.st_nlink == 2 and info.st_size == size:
        recover_link(directory, name, info, sha)
        info = info_at(directory, name)
    if not regular(info) or info.st_size != size:
        return "conflicts"
    try:
        with reader(directory, name, signature(info)) as file:
            same = digest(file, size) == sha
            verify(file, directory, name, signature(info))
            if same:
                os.fsync(directory)
            return "skipped" if same else "conflicts"
    except (Changed, FileNotFoundError):
        return "conflicts"


def stage(root, directory, parts, size, sha, inbound, outbound):
    name = parts[-1]
    temp = ".mpx-" + secrets.token_hex(16)
    flags = os.O_RDWR | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
    fd = os.open(temp, flags, 0o600, dir_fd=directory)
    created = os.fstat(fd)
    try:
        with os.fdopen(fd, "w+b") as file:
            send(outbound, "send")
            remaining = size
            while remaining:
                block = inbound.read(min(remaining, BLOCK))
                check(block)
                check_space(directory, remaining)
                file.write(block)
                remaining -= len(block)
            check(read(inbound) == "commit")
            file.flush()
            os.fsync(fd)
            check_space(directory, 0)
            file.seek(0)
            check(not file.read(8).startswith(EXEC_HEADERS))
            file.seek(0)
            check(digest(file, size) == sha)
            staged = os.fstat(fd)
            check(regular(staged) and staged.st_size == size)
            check(os.path.samestat(staged, info_at(directory, temp)))
            # A parent may have been moved while the transfer was in flight.
            with walk_dirs(root, parts[:-1]) as current:
                check(os.path.samestat(os.fstat(current), os.fstat(directory)))
            # A same-directory hard link publishes all bytes at once, or fails.
            try:
                os.link(temp, name, src_dir_fd=directory, dst_dir_fd=directory,
                        follow_symlinks=False)
            except FileExistsError:
                return existing(directory, name, size, sha) or "conflicts"
            os.fsync(directory)
            return "copied"
    finally:
        if os.path.samestat(created, info_at(directory, temp)):
            os.unlink(temp, dir_fd=directory)
            os.fsync(directory)


def receive(root, inbound, outbound, capacity_mib=512):
    fcntl.flock(root, fcntl.LOCK_EX | fcntl.LOCK_NB)
    budget = Budget(root, capacity_mib)
    for number in range(MAX_ENTRIES + 1):
        message = read(inbound)
        if message == "done":
            send(outbound, "done")
            return
        check(number < MAX_ENTRIES and isinstance(message, list) and len(message) == 3)
        parts, size, sha = message
        check(isinstance(parts, list) and 0 < len(parts) <= MAX_DEPTH and all(map(safe_name, parts)))
        name = parts[-1]
        check(extension(name) in AUDIO | SIDECAR)
        check(type(size) is int and 0 < size <= min(MAX_FILE, capacity_mib * MIB - RESERVE))
        check(isinstance(sha, str) and re.fullmatch("[a-f0-9]{64}", sha))
        with walk_dirs(root, parts[:-1], create=True, budget=budget) as directory:
            result = existing(directory, name, size, sha)
            if result is None:
                budget.charge(directory, size)
                result = stage(root, directory, parts, size, sha, inbound, outbound)
            send(outbound, result)


def copy(root, items, command, report, timeout=120):
    env = {key: os.environ[key] for key in ("HOME", "PATH") if key in os.environ}
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, shell=False, env=env, bufsize=0) as proc:
        try:
            os.set_blocking(proc.stdin.fileno(), False)
            outbound = Pipe(proc.stdin, timeout, writing=True)
            inbound = Pipe(proc.stdout, timeout)
            outcomes = []
            for item in items:
                check(item.size <= MAX_FILE)
                result = offer(root, item, outbound, inbound)
                outcomes.append(result)
                report[result] += 1
                if result == "copied":
                    report["copied_bytes"] += item.size
            send(outbound, "done")
            check(read(inbound) == "done")
            proc.stdin.close()
            check(proc.wait(timeout=10) == 0)
            return outcomes
        finally:
            # Prompt EOF lets the peer clean up an interrupted file.
            try:
                proc.stdin.close()
            except BrokenPipeError:
                pass
            try:
                proc.wait(timeout=1)
            except subprocess.TimeoutExpired:
                proc.kill()


class Parser(argparse.ArgumentParser):
    def error(self, message):
        self.print_usage(sys.stderr)
        self.exit(2, "Invalid arguments. See --help.\n")


def main(argv):
    parser = Parser(description=__doc__, allow_abbrev=False, usage=(
        "%(prog)s FOLDER [--max-tracks N] [--idle-seconds N] [--copy -- COMMAND ARG ...]\n"
        "       %(prog)s receive DEST [--capacity-mib N] [--idle-seconds N]"))
    parser.add_argument("folder")
    parser.add_argument("--idle-seconds", type=int, default=120)
    receiving = argv[:1] == ["receive"]
    cut = argv.index("--") if "--" in argv else len(argv)
    command = argv[cut + 1:]
    if receiving:
        parser.add_argument("--capacity-mib", type=int, default=512)
        args = parser.parse_args(argv[1:])
        if not args.folder or args.folder.startswith("-") or not 128 < args.capacity_mib <= 2**43:
            parser.error("")
    else:
        parser.add_argument("--copy", action="store_true", help="start the supplied private pipe")
        parser.add_argument("--max-tracks", type=int, help="positive format-diverse sample size")
        args = parser.parse_args(argv[:cut])
        if (args.copy != bool(command) or (not args.copy and cut < len(argv))
                or (args.max_tracks is not None and not 0 < args.max_tracks <= sys.maxsize)):
            parser.error("")
    if not 1 <= args.idle_seconds <= 3600:
        parser.error("")
    report = dict(tracks=0, sidecars=0, selected_bytes=0, excluded=0, deferred=0,
                  copied=0, copied_bytes=0, skipped=0, conflicts=0, errors=0)
    try:
        check(os.name == "posix" and hasattr(os, "O_NOFOLLOW"))
        if receiving:
            with root_dir(args.folder, create=True) as root:
                receive(root, Pipe(sys.stdin.buffer, args.idle_seconds),
                        Pipe(sys.stdout.buffer, args.idle_seconds, writing=True), args.capacity_mib)
            return 0
        report["mode"] = "copy" if args.copy else "preview"
        with root_dir(args.folder) as root:
            items = list(select(root, args.max_tracks, report))
            report["selected_bytes"] = sum(item.size for item in items)
            if args.copy:
                copy(root, items, command, report, args.idle_seconds)
    except (OSError, ValueError, Changed, RecursionError, subprocess.SubprocessError):
        if receiving:
            return 1
        report["errors"] += 1
    print(json.dumps(report, sort_keys=True))
    return int(bool(report["errors"] or report["conflicts"]))


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except KeyboardInterrupt:
        sys.exit(130)
