"""Offline backup and isolated rehearsal for a quiesced native MPX library."""
import argparse
from contextlib import contextmanager, ExitStack
import fcntl
import hashlib
import json
import math
import os
from pathlib import Path
import re
import stat
import sys

FORMAT = "MPXRECOVERY1"
INDEX = b"MPXIDX02"
MARKER = ".mpx-rust-initialized"
REQUIRED = {"library.mpx", "room.json", MARKER, "art"}
OPTIONAL = {"organize.mpx", "playlists-v1"}
# Transient locks, regenerated caches and the separate pre-migration history.
OMIT = {"room.lock", "organize.lock", "verified", "sleeves-v1", "migration.mpx",
        ".mpx-initialized", "catalog.sqlite", "transport.sqlite"}
MAX_MANIFEST = 256 << 20
MAX_ROW = 4 << 20
MAX_FILES = 2_000_000
FLAGS = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
HEX = re.compile("[0-9a-f]{64}")
TRACK = re.compile("[0-9a-f]{32}")
VERSION = re.compile(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}")


def require(ok, message="Invalid recovery data"):
    if not ok:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False,
                      allow_nan=False).encode("utf-8")


def decode(data):
    def unique(pairs):
        result = dict(pairs)
        require(len(result) == len(pairs), "Duplicate JSON key")
        return result

    def finite(number):
        n = float(number)
        require(math.isfinite(n))
        return n

    return json.loads(data.decode("utf-8"), object_pairs_hook=unique,
                      parse_float=finite, parse_constant=finite)


def identity(info):
    return f"{info.st_dev}/{info.st_ino}"


def signature(info):
    # Same device/inode and nanosecond encoding as src/storage.rs.
    return f"{identity(info)}/{info.st_size}/{info.st_mtime_ns}/{info.st_ctime_ns}"


def canonical(path):
    path = Path(path).absolute()
    require(".." not in path.parts and path.parent != path and path.resolve(strict=True) == path,
            "Expected a canonical, unlinked path")
    return path


def fresh(path, *sources):
    path = Path(path).absolute()
    require(path.name not in ("", ".", "..") and canonical(path.parent) == path.parent)
    for source in sources:
        require(not path.is_relative_to(source) and not source.is_relative_to(path),
                "Recovery paths must be disjoint")
    path.mkdir(mode=0o700)
    sync(path.parent)
    return path


@contextmanager
def directory(path, parent=None):
    fd = os.open(path, FLAGS | os.O_DIRECTORY, dir_fd=parent)
    try:
        yield fd
    finally:
        os.close(fd)


def sync(path):
    with directory(path) as fd:
        os.fsync(fd)


def regular(info):
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1, "Unsafe file type or link")


@contextmanager
def source_file(path, parent=None):
    before = os.stat(path, dir_fd=parent, follow_symlinks=False)
    regular(before)
    with os.fdopen(os.open(path, FLAGS, dir_fd=parent), "rb") as stream:
        def check():
            info = os.fstat(stream.fileno())
            regular(info)
            require(signature(info) == signature(before)
                    == signature(os.stat(path, dir_fd=parent, follow_symlinks=False)),
                    "File changed during recovery")
        check()
        yield stream
        check()


@contextmanager
def output(path):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as stream:
        yield stream
        stream.flush()
        os.fsync(fd)


def small(path, limit):
    with source_file(path) as stream:
        data = stream.read(limit + 1)
        require(0 < len(data) <= limit)
        return data


def private(info, volume=False):
    require(info.st_uid == os.geteuid() and (info.st_mode & 0o077 == 0 or
            (volume and stat.S_IMODE(info.st_mode) == 0o2770 and info.st_gid == os.getegid())),
            "Expected private MPX storage")


def filename(name):
    require(name not in ("", ".", "..") and "\\" not in name and
            all(ord(ch) >= 32 and ord(ch) != 127 for ch in name))
    name.encode("utf-8")


def walk(root, *, state=False, live=False, dest=None, stamps_only=False, rebind=False, completing=False):
    """Traverse actual entries, never destination paths supplied by a manifest."""
    records, stamps = {}, {}
    device = root.lstat().st_dev
    if dest:
        dest.mkdir(mode=0o700)

    def visit(fd, prefix, depth):
        before = os.fstat(fd)
        require(depth <= 128 and before.st_dev == device, "Nested mount or excessive depth")
        if state or not live:
            private(before, volume=live and not prefix)
        stamps[prefix] = signature(before)
        names = set(os.listdir(fd))
        if state and not prefix:
            if completing:
                names.remove(".mpx-bootstrap")
            if live:
                names -= OMIT | {"media"}
                names -= {n for n in names if re.fullmatch(r"(catalog|transport)\.sqlite-(shm|wal|journal)", n)}
            require(REQUIRED <= names <= REQUIRED | OPTIONAL, "Incomplete, pending or unknown catalog state")
        if state and prefix == "playlists-v1/":
            require(names <= {"lists.json"}, "Unexpected playlist state")
        for name in sorted(names):
            filename(name)
            path = prefix + name
            require(len(records) < MAX_FILES and len(path.encode()) <= 4096)
            info = os.stat(name, dir_fd=fd, follow_symlinks=False)
            folder = stat.S_ISDIR(info.st_mode)
            require(info.st_dev == device, "Nested mount")
            if state:
                require(folder == (path in ("art", "playlists-v1")))
                if prefix == "art/":
                    require(HEX.fullmatch(name))
                if path == "playlists-v1/lists.json":
                    require(stat.S_IMODE(info.st_mode) == 0o600, "Unsafe playlist permissions")
            if state or not live:
                private(info)
            if folder:
                records[path] = None
                if dest:
                    (dest / path).mkdir(mode=0o700)
                with directory(name, fd) as child:
                    require(signature(os.fstat(child)) == signature(info))
                    visit(child, path + "/", depth + 1)
                if dest:
                    sync(dest / path)
            else:
                regular(info)
                stamps[path] = signature(info)
                if stamps_only:
                    continue
                with ExitStack() as stack:
                    stream = stack.enter_context(source_file(name, fd))
                    require(signature(os.fstat(stream.fileno())) == stamps[path])
                    copy = dest and not (rebind and path in {"library.mpx", "room.json"})
                    target = stack.enter_context(output(dest / path)) if copy else None
                    digest = hashlib.sha256()
                    length = 0
                    while block := stream.read(1 << 20):
                        length += len(block)
                        require(length <= info.st_size)
                        digest.update(block)
                        if target:
                            target.write(block)
                    require(length == info.st_size)
                    records[path] = [length, digest.hexdigest()]
                    if state and prefix == "art/":
                        require(length <= 8 << 20 and digest.hexdigest() == name, "Artwork mismatch")
            require(signature(os.stat(name, dir_fd=fd, follow_symlinks=False)) == signature(info))
        require(signature(os.fstat(fd)) == signature(before), "Directory changed during recovery")

    with directory(root) as fd:
        visit(fd, "", 0)
    require(signature(root.lstat()) == stamps[""])
    if dest:
        sync(dest)
    return records, stamps


# MPXORG01 stores the canonical editable key. Reject reserved names and
# aliases that the native overlay decoder would discard as a damaged edit.
NON_EDITABLE = frozenset("""
    codec sample_rate channels bits duration bit_rate id seq path root signature sig
    version sha256 release cover audio size mime disc_no track_no picture
    metadata_block_picture coverart cover_art uslt lrc constructor prototype proto
    albumartist albumartistsort recordlabel record_label catalognumber originaldate
    tracknumber discnumber samplerate audio_sample_rate bitdepth bit_depth
    bits_per_sample audio_bits bitrate audio_bit_rate audio_codec audio_duration
    audio_channels initialkey initial_key
""".split())


def validate_overlay(path, ids):
    revision, body = small(path, 64 << 20).split(b"\n", 1)
    require(revision == sha(body).encode(), "Overlay checksum mismatch")
    header, rows = body.split(b"\n", 1)
    require(re.fullmatch(rb"MPXORG01 [a-fA-F0-9]{32}", header))
    fields = {}
    cells = postings = budget = 0
    for row in rows.splitlines():
        key, raw, tracks = row.split(b"\t")
        field = key.decode()
        require(0 < len(key) <= 64 and all(part.isalnum() for part in field.split("_"))
                and field == field.lower() and field not in NON_EDITABLE and "lyrics" not in field
                and len(raw) <= 64 * (1024 * 6 + 4) + 2, "Invalid overlay field")
        values = decode(raw)
        require(isinstance(values, list) and len(values) <= 64
                and all(isinstance(v, str) and v.strip() and "\0" not in v
                        and len(v.encode()) <= 1024 for v in values))
        budget += 128 + sum(48 + len(v.encode()) for v in values)
        seen = fields.setdefault(field, set())
        for track in tracks.decode().split(" "):
            cells += 1
            postings += len(values)
            require(track in ids and track not in seen and cells <= 1_000_000 and postings <= 8_000_000)
            seen.add(track)
        require(len(fields) <= 128 and budget <= 64 << 20)


def validate_lists(path, ids):
    lists = decode(small(path, 4 << 20))
    require(isinstance(lists, list) and len(lists) <= 4096)
    keys, names = set(), set()
    for row in lists:
        require(isinstance(row, dict) and set(row) == {"id", "name", "rev", "tracks"})
        key, name, tracks = row["id"], row["name"], row["tracks"]
        require(re.fullmatch("[A-Za-z0-9-]{1,64}", key) and key not in keys
                and type(row["rev"]) is int and 0 <= row["rev"] < 2**53
                and isinstance(name, str) and name and name.strip() == name and len(name.encode("utf-16-le")) <= 160
                and not any(ord(c) < 32 or 127 <= ord(c) <= 159 for c in name) and name not in names
                and isinstance(tracks, list) and len(tracks) <= 500
                and all(isinstance(t, str) and t in ids for t in tracks),
                "Invalid playlist")
        keys.add(key)
        names.add(name)


def paused_room(path, ids, expected):
    raw = small(path, 65536)
    require(sha(raw) == expected, "Room changed after verification")
    room = decode(raw)
    cursor = {"position_ms", "position_seq", "seek_rev"}
    require(isinstance(room, dict) and {"rev", "track", "queue", "playing", "owner"} <= room.keys()
            <= {"rev", "track", "queue", "playing", "owner", "heartbeat", "occurrence", "playlist"} | cursor)
    require(all(type(room.get(k, 0)) is int and 0 <= room.get(k, 0) < 2**64 for k in ("rev", "occurrence")))
    require(type(room["playing"]) is bool and type(room.get("playlist", False)) is bool
            and type(room.get("heartbeat", 0)) in (int, float)
            and isinstance(room["queue"], list) and len(room["queue"]) <= 500
            and all(track in ids for track in room["queue"]))
    if cursor.intersection(room):
        require(cursor <= room.keys() and room["track"] is not None and all(type(room[k]) is int for k in cursor)
                and 0 <= room["position_ms"] < 2**32 and 1 <= room["position_seq"] < 2**53
                and 0 <= room["seek_rev"] <= room["rev"], "Invalid playback position")
    if room["track"] is None:
        require(not room["playing"] and room["owner"] is None)
    else:
        require(room["track"] in ids)
    if room["owner"] is not None:
        require(re.fullmatch("[A-Za-z0-9-]{1,64}", room["owner"]))
    if room["playing"] or room["owner"] is not None:
        room.update(playing=False, owner=None, rev=room["rev"] + 1)
        require(room["rev"] < 2**64)
    room.pop("heartbeat", None)
    return encode(room)


class CheckedInput:
    """Bind the bytes used to regenerate the index to the verified manifest."""

    def __init__(self, source):
        self.source = source
        self.digest = hashlib.sha256()

    def read(self, size):
        data = self.source.read(size)
        self.digest.update(data)
        return data


def check_frame_budget(item):
    # src/json.rs counts the root and every nested value, excluding object
    # keys. The manifest is a separate format with its own size limit.
    remaining = 262_144 - 1

    def visit(container, depth):
        nonlocal remaining
        remaining -= len(container)
        require(depth <= 64 and remaining >= 0, "Native frame JSON budget exceeded")
        for value in container.values() if isinstance(container, dict) else container:
            if isinstance(value, (list, dict)):
                visit(value, depth + 1)

    visit(item, 1)


def frame(stream):
    length = int.from_bytes(take(stream, 4), "little")
    require(0 < length <= MAX_ROW)
    checksum = take(stream, 64)
    data = take(stream, length)
    require(sha(data).encode() == checksum, "Catalog frame checksum mismatch")
    item = decode(data)
    require(isinstance(item, dict))
    check_frame_budget(item)
    return item


def take(stream, count):
    data = stream.read(count)
    require(len(data) == count, "Truncated catalog")
    return data


def framed(value):
    data = encode(value)
    require(0 < len(data) <= MAX_ROW)
    return len(data).to_bytes(4, "little") + sha(data).encode() + data


# Index::read and Vocabulary::tokenize require these projections even when
# the word cache is present. Genre and composer are optional source tags.
ROW_TEXT = ("path", "sig", "folder", "words")
DATA_TEXT = ("id", "title", "artist", "album_artist", "album", "year", "edition",
             "release", "mime", "sha256", "version")


def validate_metadata(item):
    data = item.get("data")
    tags = item.get("tags")
    require(isinstance(data, dict) and all(isinstance(item.get(k), str) for k in ROW_TEXT)
            and all(isinstance(data.get(k), str) for k in DATA_TEXT)
            and type(data.get("seq")) is int and type(data.get("size")) is int
            and all(type(data.get(k)) is int and 0 <= data[k] < 2**32 for k in ("disc_no", "track_no"))
            and isinstance(data.get("audio"), dict) and data["mime"].startswith("audio/")
            and "cover" in data and (data["cover"] is None or isinstance(data["cover"], str))
            and isinstance(tags, dict) and all(isinstance(v, list) and all(isinstance(t, str) for t in v)
                                               for v in tags.values()),
            "Invalid native catalog metadata")


def catalog(state, files, media, *, original=None, restored=None, write=None):
    """Check portable relationships and optionally rebind frames to a new media tree."""
    ids, sequences, paths = set(), set(), set()
    result = hashlib.sha256()
    # Match the native scanner's precedence, including case-sensitive ties.
    pictures = {}
    choices = ("cover.jpg", "cover.png", "folder.jpg", "folder.png", "front.jpg", "front.png")
    for path, entry in media.items():
        folder, _, name = path.rpartition("/")
        if entry and name.isascii() and name.lower() in choices:
            priority = (choices.index(name.lower()), path)
            pictures[folder] = min(priority, pictures.get(folder, priority))

    def emit(data):
        result.update(data)
        if write:
            write.write(data)

    def register(row):
        track, seq = row["id"], row["seq"]
        require(TRACK.fullmatch(track) and track not in ids and type(seq) is int
                and 0 < seq < 2**53 and seq not in sequences)
        ids.add(track)
        sequences.add(seq)

    with source_file(state / "library.mpx") as source:
        stream = CheckedInput(source)
        require(take(stream, 8) == INDEX, "Unsupported index format")
        header = frame(stream)
        require(set(header) == {"identity", "root"} and re.fullmatch(r"\d+/\d+", header["identity"])
                and Path(header["root"]).is_absolute())
        if original:
            root, stamps = original
            require(header["root"] == str(root) and header["identity"] == stamps[""].rsplit("/", 3)[0],
                    "Catalog is bound to different media")
        if restored:
            root, stamps = restored
            header = dict(root=str(root), identity=stamps[""].rsplit("/", 3)[0])
        emit(INDEX + framed(header))
        for absent in (False, True):
            count = take(stream, 8)
            emit(count)
            n = int.from_bytes(count, "little")
            require(n + len(ids) <= MAX_FILES)
            for _ in range(n):
                item = frame(stream)
                if absent:
                    register(item)
                    require(HEX.fullmatch(item["path"]) and item["path"] not in paths)
                    paths.add(item["path"])
                else:
                    validate_metadata(item)
                    data, path = item["data"], item["path"]
                    register(data)
                    key = sha(path.encode())
                    require(key not in paths and media.get(path) is not None, "Missing or duplicate media")
                    paths.add(key)
                    length, digest = media[path]
                    require(data["size"] == length
                            and data["sha256"] in ("", digest)
                            and data["version"] == sha((data["id"] + item["sig"]).encode()),
                            "Catalog media mismatch")
                    if data["cover"] is not None:
                        require(HEX.fullmatch(data["cover"]) and "art/" + data["cover"] in files,
                                "Missing cover")
                    picture = pictures.get(path.rpartition("/")[0])
                    if original:
                        require(item["sig"] == stamps[path] and item["folder"] ==
                                (stamps[picture[1]] if picture else ""), "Rescan changed media before backup")
                    if restored:
                        item["folder"] = stamps[picture[1]] if picture else ""
                        item["sig"] = stamps[path]
                        data["version"] = sha((data["id"] + item["sig"]).encode())
                        data["sha256"] = digest
                emit(framed(item))
        require(not stream.read(1), "Trailing catalog bytes")
        require(stream.digest.hexdigest() == files["library.mpx"][1], "Index changed after verification")

    if "organize.mpx" in files:
        validate_overlay(state / "organize.mpx", ids)
    if "playlists-v1/lists.json" in files:
        validate_lists(state / "playlists-v1/lists.json", ids)
    marker = small(state / MARKER, 512)
    require(re.fullmatch(rb"MPXBOOT1\n[0-9a-f]{32}\n(?:[0-9a-f]{64}\n){3}", marker),
            "Unsupported initialization marker")
    return result.hexdigest(), paused_room(state / "room.json", ids, files["room.json"][1])


@contextmanager
def stopped(state):
    # Supplemental exclusion for MPX writers. External quiescence is mandatory
    # too, especially for the separate media volume and playlists.
    with ExitStack() as stack:
        base = stack.enter_context(directory(state))
        private(os.fstat(base), volume=True)
        names = set(os.listdir(base))
        require(".mpx-bootstrap" not in names, "Pending bootstrap")
        for fd in [base, stack.enter_context(directory("art", base))]:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        for name in ("organize.lock", "playlists-v1"):
            if name not in names:
                continue
            lock = stack.enter_context(directory(name, base))
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if "room.lock" in names:
            lock = stack.enter_context(source_file("room.lock", base))
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def backup(state, media, destination, version, *, quiesced, recorded_root=None):
    require(quiesced is True and VERSION.fullmatch(version), "Quiescence and release version required")
    state, media = canonical(state), canonical(media)
    require(not state.is_relative_to(media)
            and (not media.is_relative_to(state) or media == state / "media"), "Invalid source layout")
    if recorded_root is None:
        recorded_root = media
    require(recorded_root.is_absolute() and ".." not in recorded_root.parts)
    with stopped(state):
        mount = state / "media"
        if mount != media and "media" in os.listdir(state):
            with directory(mount) as fd:
                require(not os.listdir(fd), "Unexpected media in catalog mount point")
        dest = fresh(destination, state, media)
        files, before = walk(state, state=True, live=True, dest=dest / "catalog")
        originals, stamps = walk(media, live=True, dest=dest / "media")
        catalog(dest / "catalog", files, originals, original=(recorded_root, stamps))
        require(before == walk(state, state=True, live=True, stamps_only=True)[1]
                and stamps == walk(media, live=True, stamps_only=True)[1], "Source changed during backup")
        raw = encode(dict(format=FORMAT, version=version, catalog=files, media=originals))
        require(len(raw) <= MAX_MANIFEST, "Manifest too large")
        with output(dest / "manifest.json") as stream:
            stream.write(raw)
        sync(dest)
    return sha(raw)


def approved_manifest(root, digest, version):
    private(root.lstat())
    require(set(os.listdir(root)) == {"manifest.json", "media", "catalog"}, "Unexpected backup layout")
    raw = small(root / "manifest.json", MAX_MANIFEST)
    require(HEX.fullmatch(digest) and sha(raw) == digest, "Backup digest mismatch")
    manifest = decode(raw)
    require(isinstance(manifest, dict) and set(manifest) == {"format", "version", "catalog", "media"}
            and manifest["format"] == FORMAT
            and VERSION.fullmatch(version) and manifest["version"] == version, "Backup version mismatch")
    return manifest


def verified(root, digest, version, dest=None):
    root = canonical(root)
    manifest = approved_manifest(root, digest, version)
    files, _ = walk(root / "catalog", state=True, dest=dest / "catalog" if dest else None,
                    rebind=True)
    require(files == manifest["catalog"], "Catalog inventory mismatch")
    media, _ = walk(root / "media", dest=dest / "media" if dest else None)
    require(media == manifest["media"], "Media inventory mismatch")
    catalog(root / "catalog", files, media)
    return files, media


def compare(root, files, originals, dest, *, completing=False):
    dest = canonical(dest)
    private(dest.lstat())
    require(not dest.is_relative_to(root) and not root.is_relative_to(dest)
            and set(os.listdir(dest)) == {"catalog", "media"}, "Unexpected restore layout")
    actual, _ = walk(dest / "catalog", state=True, completing=completing)
    media, stamps = walk(dest / "media")
    require(media == originals, "Restored media mismatch")
    # Recompute the only two allowed transformations from the verified inputs.
    index_hash, room = catalog(root / "catalog", files, originals, restored=(dest / "media", stamps))
    require(actual["library.mpx"][1] == index_hash and actual["room.json"] == [len(room), sha(room)],
            "Restored index or queue mismatch")
    for name in ("library.mpx", "room.json"):
        del actual[name]
    require(actual == {k: v for k, v in files.items() if k not in ("library.mpx", "room.json")},
            "Restored state mismatch")


def check(root, digest, version, dest):
    root = canonical(root)
    files, originals = verified(root, digest, version)
    compare(root, files, originals, dest)


def restore(root, digest, version, destination):
    root = canonical(root)
    approved_manifest(root, digest, version)
    dest = fresh(destination, root)
    files, originals = verified(root, digest, version, dest)
    # Use the new file signatures only after verifying the copied media. Old
    # prepared-digest keys and filesystem identities never authorize new reads.
    media, stamps = walk(dest / "media")
    require(media == originals, "Media changed during restore")
    state = dest / "catalog"
    # An interrupted restore must not look like a ready library to MPX.
    barrier = state / ".mpx-bootstrap"
    with output(barrier) as stream:
        stream.write(b"incomplete offline restore\n")
    sync(state)
    with output(state / "library.mpx") as stream:
        _, room = catalog(root / "catalog", files, originals, restored=(dest / "media", stamps), write=stream)
    with output(state / "room.json") as stream:
        stream.write(room)
    sync(state)
    sync(dest)
    compare(root, files, originals, dest, completing=True)
    barrier.unlink()
    sync(state)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    modes = parser.add_subparsers(dest="action", required=True)
    for mode in ("backup", "verify", "restore", "check"):
        cmd = modes.add_parser(mode, allow_abbrev=False)
        cmd.add_argument("--version", required=True, help="expected MPX release, e.g. 0.1.0")
        if mode == "backup":
            cmd.add_argument("--catalog", type=Path, required=True)
            cmd.add_argument("--media", type=Path, required=True)
            cmd.add_argument("--recorded-root", type=Path, help="original absolute media mount name")
            cmd.add_argument("--quiesced", required=True, action="store_true")
        else:
            cmd.add_argument("--backup", required=True, type=Path)
            cmd.add_argument("--sha256", required=True, help="independently retained manifest digest")
        if mode in ("backup", "restore"):
            cmd.add_argument("--output", type=Path, required=True, help="new private directory")
        if mode == "check":
            cmd.add_argument("--restored", type=Path, required=True)
    args = parser.parse_args(argv)
    if args.action == "backup":
        print(backup(args.catalog, args.media, args.output, args.version, quiesced=args.quiesced,
                     recorded_root=args.recorded_root))
        return
    inputs = args.backup, args.sha256, args.version
    if args.action == "verify":
        verified(*inputs)
    elif args.action == "restore":
        restore(*inputs, args.output)
    else:
        check(*inputs, args.restored)
    print("Offline recovery verification passed.")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError, OverflowError, RecursionError):
        sys.exit("Recovery rejected. Check version, digest, quiescence, layout, contents and destination.")
