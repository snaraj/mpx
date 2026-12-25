#!/usr/bin/env -S python3 -IB
"""Exercise a reviewed MPX binary against the existing eight-track demo over pipes.

Run from a disposable working directory with the binary and real .local/demo
directory as arguments. Only aggregate observations go to stdout.
"""
import base64
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys
import tempfile
from time import perf_counter_ns


MIME = {".flac": "audio/flac", ".wav": "audio/wav", ".mp3": "audio/mpeg"}
CLIENT = "stress"
MAX_FRAME = 6 << 20
CHUNK = 512 << 10
MIXED = (64 << 10, 256 << 10, 1 << 20) * 24
# Fractions of the file length in sixteenths. The end means its final byte.
SEEKS = (0, 16, 1, 14, 4, 12, 8, 0, 15, 2, 13, 8)


class Failure(Exception):
    """Only fixed labels and bounded test measurements are safe for the public log."""


def require(condition, message):
    if not condition:
        raise Failure(message)


READ_FLAGS = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK


@contextmanager
def directory(path, parent=None):
    # Walk from / or an already pinned release parent. O_NOFOLLOW on a
    # multi-component pathname alone would protect only the last component.
    fd = None
    try:
        for name in path.parts:
            require(name != "..", "unexpected parent traversal")
            child = os.open(name, READ_FLAGS | os.O_DIRECTORY,
                            dir_fd=parent if fd is None else fd)
            if fd is not None:
                os.close(fd)
            fd = child
        require(fd is not None and stat.S_ISDIR(os.fstat(fd).st_mode), "unsafe directory")
        yield fd
    finally:
        if fd is not None:
            os.close(fd)


def fixture_bytes(parent, name, limit):
    def stamp(info):
        return (info.st_dev, info.st_ino, info.st_nlink, info.st_size,
                info.st_mtime_ns, info.st_ctime_ns)

    before = os.stat(name, dir_fd=parent, follow_symlinks=False)
    require(stat.S_ISREG(before.st_mode), "unsafe demo member")
    fd = os.open(name, READ_FLAGS, dir_fd=parent)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1
                and 0 < info.st_size <= limit and stamp(info) == stamp(before),
                "unsafe or replaced demo member")
        data = stream.read(limit + 1)
        current = os.stat(name, dir_fd=parent, follow_symlinks=False)
        require(len(data) == info.st_size and stamp(info) == stamp(os.fstat(fd)) == stamp(current),
                "demo changed")
    return data


def fixtures(demo):
    require(demo.is_absolute() and demo.parts[-2:] == (".local", "demo"),
            "expected the real demo directory")
    audio, art = {}, {}
    expected = {"WFT-001", "WFT-001R", "WFT-002", "WFT-003", "WFT-004", "WFT-005"}
    with directory(demo) as root:
        for folder in sorted(os.listdir(root)):
            if folder.startswith("."):
                continue
            label = folder.split(" - ")[0]
            require(label in expected, "unexpected release")
            expected.remove(label)
            with directory(Path(folder), root) as release:
                cover = fixture_bytes(release, "cover.jpg", 4 << 20)
                key = sha256(cover).hexdigest()
                art[key] = cover
                for name in sorted(os.listdir(release)):
                    if name.startswith(".") or name == "cover.jpg":
                        continue
                    suffix = Path(name).suffix
                    require(suffix in MIME and len(audio) < 8, "unexpected demo file")
                    data = fixture_bytes(release, name, 16 << 20)
                    digest = sha256(data).hexdigest()
                    require(digest not in audio, "duplicate demo bytes")
                    audio[digest] = (data, key, MIME[suffix])
    require(not expected and len(audio) == 8 and len(art) == 6, "incomplete demo")
    return audio, art


def stage(media, audio, art):
    # Use only the checked in-memory bytes. The engine never reopens the demo.
    media.mkdir(mode=0o700)
    folders = {}
    for index, (key, cover) in enumerate(art.items()):
        folder = media / f"release-{index:02d}"
        folder.mkdir(mode=0o700)
        with (folder / "cover.jpg").open("xb") as out:
            out.write(cover)
        folders[key] = folder
    extensions = {mime: suffix for suffix, mime in MIME.items()}
    for index, (data, key, mime) in enumerate(audio.values()):
        with (folders[key] / f"track-{index:02d}{extensions[mime]}").open("xb") as out:
            out.write(data)


@contextmanager
def serve(binary, state, env):
    with subprocess.Popen([binary, "serve", state], cwd=state.parent, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as proc:
        try:
            yield proc
            if proc.returncode is None:
                proc.stdin.close()
                require(proc.wait(timeout=4) == 0 and proc.stdout.read(1) == b"",
                        "unexpected engine exit or trailing reply")
        finally:
            # Kill before closing the buffered streams, including on a stuck read.
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=4)


def send(proc, request):
    data = request if isinstance(request, bytes) else json.dumps(request).encode("ascii")
    proc.stdin.write(data + b"\n")
    proc.stdin.flush()


def exact(stream, size, failure, prefix=b""):
    data = bytearray(prefix)
    while len(data) < size:
        chunk = stream.read(size - len(data))
        if not chunk:
            raise Failure(f"{failure} ({len(data)} bytes received)")
        if len(chunk) == size:
            return chunk
        data.extend(chunk)
    return bytes(data)


def binary_json(stream, prefix=b""):
    line = prefix + stream.readline(512 - len(prefix))
    require(line.endswith(b"\n"), "incomplete binary error" if prefix else
            "missing or incomplete binary trailer")
    try:
        reply = json.loads(line)
    except (ValueError, RecursionError):
        raise Failure("invalid binary JSON") from None
    require(isinstance(reply, dict), "invalid binary JSON")
    if reply.get("ok") is False:
        code = reply.get("error")
        if code not in ("invalid", "missing", "changed", "range", "unavailable"):
            code = "unknown"
        raise Failure(f"binary JSON error ({code})")
    require(not prefix, "expected binary payload before JSON")
    require(reply.get("ok") is True and isinstance(reply.get("result"), dict),
            "invalid binary trailer")
    return reply["result"]


def binary_length(stream, request):
    # A rejected read is a JSON line with no MPX header or payload.
    first = exact(stream, 1, "missing binary header")
    if first == b"{":
        binary_json(stream, first)
    header = exact(stream, 8, "truncated binary header", first)
    require(header[:4] == b"\0MPX", "invalid binary header")
    length = int.from_bytes(header[4:], "big")
    require(0 < length <= request["count"] <= 1 << 20, "invalid binary length")
    return length


def binary_reply(stream, request):
    length = binary_length(stream, request)
    payload = exact(stream, length, "truncated binary payload")
    result = binary_json(stream)
    require(result.get("track") == request["track"], "binary track mismatch")
    require(type(result.get("offset")) is int and result["offset"] == request["offset"],
            "binary offset mismatch")
    require("data" not in result, "duplicate binary payload")
    result["data"] = payload
    return result


def receive(proc, error=None, request=None):
    if request is not None and request["op"] == "read_binary":
        return binary_reply(proc.stdout, request)
    line = proc.stdout.readline(MAX_FRAME)
    require(line.endswith(b"\n"), "short or oversized reply")
    response = json.loads(line)
    if error:
        require(response == {"ok": False, "error": error}, "wrong rejection")
        return None
    require(response.get("ok") is True and "result" in response, "engine rejected request")
    return response["result"]


def call(proc, op, **fields):
    request = dict(op=op, **fields)
    send(proc, request)
    return receive(proc, request=request)


def read_request(row, offset, count, op="read"):
    return dict(op=op, track=row["id"], sha256=row["sha256"], offset=offset, count=count)


def verify_range(reply, row, request, source):
    data = reply["data"]
    if request["op"] == "read":
        data = base64.b64decode(data, validate=True)
    start = request["offset"]
    expected = min(request["count"], len(source) - start)
    if len(data) != expected:
        raise Failure(f"range length mismatch (expected {expected}, received {len(data)})")
    require(data == source[start:start + expected], "range payload mismatch")
    require(type(reply.get("size")) is int and reply["size"] == len(source), "range size mismatch")
    require(reply.get("mime") == row["mime"], "range MIME mismatch")
    require(reply.get("sha256"), "missing range digest")
    require(reply["sha256"] == row["sha256"], "range digest mismatch")
    return data


def check_binary_reader():
    # Force short reads even when the whole frame is available. Include
    # embedded delimiters and a short final range followed by another frame.
    class Fragmented(io.RawIOBase):
        def __init__(self, wire):
            self.wire = io.BytesIO(wire)

        def read(self, size):
            return self.wire.read(min(size, 3))

    source = b"x\n\0MPX\xff\r\n"
    row = dict(id="fixture", sha256=sha256(source).hexdigest(), mime="audio/flac")
    req = read_request(row, 1, MIXED[0], "read_binary")
    payload = source[1:]
    header = b"\0MPX" + len(payload).to_bytes(4, "big")
    meta = dict(track=row["id"], offset=1, size=len(source), mime=row["mime"])

    def trailer(**changes):
        return json.dumps(dict(ok=True, result=dict(meta, **changes))).encode() + b"\n"

    def check(stream):
        return verify_range(binary_reply(stream, req), row, req, source)

    body = header + payload
    missing_digest = trailer()
    meta["sha256"] = row["sha256"]
    good = trailer()
    stream = Fragmented((body + good) * 2)
    require(check(stream) == check(stream) == payload and not stream.read(1),
            "fragmented binary replies lost alignment")
    for wire, expected in [
        (b'{"ok":false,"error":"changed"}\n', "binary JSON error (changed)"),
        (b'{"ok":false,"error":"never echo this"}\n', "binary JSON error (unknown)"),
        (header[:6], "truncated binary header (6 bytes received)"),
        (b"!" + header[1:], "invalid binary header"),
        (b"\0MPX\0\x01\0\x01", "invalid binary length"),
        (body[:-1], "truncated binary payload (7 bytes received)"),
        (b"\0MPX\0\0\0\x01x" + good, "range length mismatch (expected 8, received 1)"),
        (body[:-1] + b"!" + good, "range payload mismatch"),
        (body, "missing or incomplete binary trailer"),
        (body + b"{bad}\n", "invalid binary JSON"),
        (body + missing_digest, "missing range digest"),
        (body + trailer(sha256="wrong"), "range digest mismatch"),
        (body + trailer(track="wrong"), "binary track mismatch"),
        (body + trailer(offset=True), "binary offset mismatch"),
        (body + trailer(data="wrong"), "duplicate binary payload"),
        (body + trailer(size=len(payload)), "range size mismatch"),
        (body + trailer(mime="wrong"), "range MIME mismatch"),
    ]:
        try:
            check(Fragmented(wire))
        except Failure as error:
            require(str(error) == expected, f"wrong diagnostic for {expected}")
        else:
            raise Failure(f"accepted invalid reply for {expected}")


def mixed_reads(player, rows, audio):
    # One uninterrupted pipe, with full-sized requests outside the seek timings.
    row = max(rows, key=lambda r: r["size"])
    source = audio[row["sha256"]][0]
    require(len(source) >= max(MIXED), "no full-sized mixed read fixture")
    offset = 0
    for number, count in enumerate(MIXED, 1):
        if offset + count > len(source):
            offset = 0
        req = read_request(row, offset, count, "read_binary")
        label = f"mixed read {number}/{len(MIXED)} ({count >> 10} KiB)"
        try:
            verify_range(call(player, **req), row, req, source)
        except Failure as error:
            raise Failure(f"{label}: {error}") from None
        except OSError:
            raise Failure(f"{label}: pipe error") from None
        offset += count


def stream_all(player, audio):
    page = call(player, "search")
    rows = page["items"]
    require(page["next"] is None and len(rows) == len(audio)
            and len({r["id"] for r in rows}) == len(audio)
            and {r["sha256"] for r in rows} == audio.keys(), "wrong indexed copies")
    for row in rows:
        source, cover, mime = audio[row["sha256"]]
        require((row["size"], row["cover"], row["mime"]) == (len(source), cover, mime),
                "wrong track metadata")
        for op in ("read", "read_binary"):
            streamed = sha256()
            for start in range(0, len(source), CHUNK):
                req = read_request(row, start, CHUNK, op)
                streamed.update(verify_range(call(player, **req), row, req, source))
            require(streamed.hexdigest() == row["sha256"], "stream digest mismatch")
    return rows


def malformed(player, row, rev):
    read = read_request(row, 0, 1)
    cases = [
        (b"{", "invalid"), (b"\xff", "invalid"),
        (dict(read, count=0), "invalid"), (dict(read, count=1048577), "invalid"),
        (dict(read, offset=row["size"]), "range"),
        (dict(read, sha256="0" * 64), "changed"),
        (dict(read, op="read_binary", count=0), "invalid"),
        (dict(read, op="read_binary", offset=row["size"]), "range"),
        (dict(read, op="read_binary", sha256="0" * 64), "changed"),
        (dict(op="control", client=CLIENT, action="remove", index=-1, rev=rev), "invalid"),
        (dict(op="control", client=CLIENT, action="clear", rev=rev - 1), "changed"),
    ]
    for request, error in cases:
        send(player, request)
        receive(player, error)
    return len(cases)


def timed_reply(proc, start, request, check):
    check(receive(proc, request=request))
    return perf_counter_ns() - start


def burst(pool, samples, jobs):
    # Submit all three requests before draining any reply. Separate readers
    # keep a large image from blocking a seek in the test driver.
    pending = []
    for kind, proc, request, check in jobs:
        pending.append((kind, proc, perf_counter_ns(), request, check))
        send(proc, request)
    tasks = [(kind, pool.submit(timed_reply, proc, start, request, check))
             for kind, proc, start, request, check in pending]
    for kind, task in tasks:
        samples[kind].append(task.result(timeout=8))


def load(servers, pool, rows, audio, art, samples):
    player, browser, covers = servers
    ids = [r["id"] for r in rows]
    playlist = ids + [ids[0], ids[0], ids[1]]
    require(call(player, "state")["rev"] == 0, "expected a new room")
    queries = [
        ("", rows),
        ("light bet", [r for r in rows if r["title"] == "Light Between Islands"]),
        ("phase", [r for r in rows if r["album"] == "Phase Cut"]),
        ("nohitsxyz", []),
    ]
    require([len(items) for _, items in queries] == [8, 2, 2, 0], "unexpected search fixtures")
    for i, row in enumerate(rows):
        command = dict(action="next") if i else dict(action="sequence", tracks=playlist, here=True)
        state = call(player, "control", client=CLIENT, rev=i, **command)
        require(state == dict(track=ids[i], queue=playlist[i + 1:], playing=True, owner=CLIENT,
                              rev=i + 1, occurrence=i + 1, playlist=True), "wrong playback state")
        source, key, _ = audio[row["sha256"]]

        def check_cover(reply):
            data = base64.b64decode(reply["data"], validate=True)
            require(reply["mime"] == "image/jpeg" and data == art[key]
                    and sha256(data).hexdigest() == key, "incorrect cover")

        for j, fraction in enumerate(SEEKS):
            offset = min(len(source) - 1, len(source) * fraction // 16)
            # Rotate the format across tracks so both see every seek pattern.
            op = "read_binary" if (i + j) % 2 else "read"
            req = read_request(row, offset, (1048576, 65536, 4097, 131072)[j % 4], op)
            query, matches = queries[j % len(queries)]
            burst(pool, samples, [
                ("cover", covers, dict(op="cover", hash=key), check_cover),
                ("search", browser, dict(op="search", query=query),
                 lambda reply: require(reply == dict(items=matches, next=None), "incorrect search")),
                (op, player, req, lambda reply: verify_range(reply, row, req, source)),
            ])
            # Only the owner can refresh its lease. A heartbeat must leave the
            # public revision, queue, occurrence and playback state unchanged.
            require(call(player, "state", client=CLIENT) == state, "owner lease diverged")
        require(call(browser, "state") == state, "room diverged under load")
    return state


def kill_player(player):
    player.kill()
    require(player.wait(timeout=4) == -signal.SIGKILL, "interruption missed")


def interrupt(player, row):
    # Cut the connection after a fixed prefix instead of racing a sleep.
    req = read_request(row, row["size"] // 3, 1048576, "read_binary")
    send(player, req)
    length = binary_length(player.stdout, req)
    require(length == min(req["count"], row["size"] - req["offset"]) and length > 4096,
            "expected a large binary range")
    prefix = exact(player.stdout, 4096, "expected partial binary payload")
    kill_player(player)
    return req, prefix


def recover(player, saved, row, source, interrupted):
    require(call(player, "state") == saved, "room changed on restart")
    req, prefix = interrupted
    data = verify_range(call(player, **req), row, req, source)
    require(data.startswith(prefix), "binary retry prefix changed")
    rejected = malformed(player, row, saved["rev"])
    require(call(player, "state") == saved, "rejected input mutated queue")
    # Abandon the first next acknowledgement after publication. The client
    # cannot assume success or safely advance a repeated copy twice.
    command = dict(op="control", action="next", client=CLIENT, rev=saved["rev"])
    send(player, command)
    require(player.stdout.read(1) == b"{", "no control reply")
    kill_player(player)
    return command, rejected


def advanced(state):
    return dict(state, track=state["queue"][0], queue=state["queue"][1:],
                rev=state["rev"] + 1, occurrence=state["occurrence"] + 1)


def replay(player, saved, command):
    expected = advanced(saved)
    require(call(player, "state") == expected, "committed transition lost")
    send(player, command)
    receive(player, "changed")
    require(call(player, "state") == expected, "command applied twice")
    after = call(player, "control", action="next", client=CLIENT, rev=expected["rev"])
    require(after == advanced(expected), "lost repeated queue entry")
    send(player, b"x" * 65536)
    receive(player, "invalid")
    require(player.wait(timeout=4) == 0 and player.stdout.read(1) == b"", "oversize stayed open")
    return after


def stats(values):
    ordered = sorted(values)
    return {"n": len(values), **{
        f"p{p}_ms": round(ordered[(len(values) * p - 1) // 100] / 1e6, 3)
        for p in (50, 95, 99)
    }}


def run(binary, demo, work):
    check_binary_reader()
    audio, art = fixtures(demo)
    media = work / "media"
    stage(media, audio, art)
    state = work / "state"
    env = {"HOME": str(work), "TMPDIR": str(work), "TZ": "UTC"}
    subprocess.run([binary, "index", media, state], cwd=work, env=env,
                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                   stderr=subprocess.DEVNULL, timeout=30, check=True)
    samples = {"read": [], "read_binary": [], "cover": [], "search": []}
    with ThreadPoolExecutor(max_workers=3) as pool, serve(binary, state, env) as player:
        rows = stream_all(player, audio)
        mixed_reads(player, rows, audio)
        with serve(binary, state, env) as browser, serve(binary, state, env) as covers:
            saved = load((player, browser, covers), pool, rows, audio, art, samples)
            interrupted = interrupt(player, rows[-1])
            require(call(browser, "state") == saved, "peer lost queue on interruption")
    with serve(binary, state, env) as restarted:
        source = audio[rows[-1]["sha256"]][0]
        command, rejected = recover(restarted, saved, rows[-1], source, interrupted)
    with serve(binary, state, env) as retry:
        saved = replay(retry, saved, command)
        rejected += 2  # Duplicate command and oversized frame.
    with serve(binary, state, env) as final:
        require(call(final, "state") == saved, "queue changed after malformed frame")
    samples["seek"] = samples["read"] + samples["read_binary"]
    return dict(tracks=len(rows), covers=len(art), stream_bytes=sum(r["size"] for r in rows),
                stream_formats=["read", "read_binary"], mixed_binary_reads=len(MIXED),
                queue_recovered=True, rejections=rejected,
                latency={key: stats(values) for key, values in samples.items()})


def timeout(*_):
    raise Failure("deadline exceeded")


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: python3 -IB tests/stress.py BINARY DEMO")
    os.umask(0o077)
    signal.signal(signal.SIGALRM, timeout)
    signal.alarm(90)
    try:
        binary, demo = (Path(arg).absolute() for arg in sys.argv[1:])
        with tempfile.TemporaryDirectory(prefix=".mpx-stress-", dir=Path.cwd()) as tmp:
            report = run(binary, demo, Path(tmp))
        print(json.dumps(report, sort_keys=True))
    except Failure as error:
        sys.exit(f"Playback stress failed: {error}")
    except Exception:
        sys.exit("Playback stress failed: fixture, engine or pipe error")
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
