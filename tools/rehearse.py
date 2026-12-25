"""Rehearse a native MPX restore and optional binary rollback on the eight-track demo."""
import argparse
import base64
from contextlib import contextmanager
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]


def reviewed(name, relative):
    # -I excludes the checkout from sys.path. Never import from a backup or cwd.
    spec = importlib.util.spec_from_file_location(name, ROOT / relative)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


recovery = reviewed("mpx_recovery", "tools/recovery.py")
demo = reviewed("mpx_stress", "tests/stress.py")
call, require = demo.call, demo.require
CLIENT = "rehearsal"
FIELD = "rehearsal"
VALUES = ["Retained", "Second value"]


@contextmanager
def phase(name):
    # Never echo a child response, a path or an exception from a parser.
    try:
        yield
    except demo.Failure as error:
        raise demo.Failure(f"{name}: {error}") from None
    except Exception:
        raise demo.Failure(name) from None


def executable(path, fixture):
    path = recovery.canonical(path)
    require(not path.is_relative_to(fixture), "binary inside demo")
    info = path.lstat()
    recovery.regular(info)
    require(not info.st_mode & 0o022 and os.access(path, os.X_OK), "unsafe binary")
    return path


def stage_binary(binary, target):
    # Keep all invocations on the same reviewed bytes across source path
    # replacements. The temporary parent is private to this rehearsal.
    import shutil
    with recovery.source_file(binary) as src, target.open("xb") as out:
        shutil.copyfileobj(src, out, 1 << 20)
    target.chmod(0o500)
    return target


def identify(binary, work, env):
    with recovery.source_file(binary) as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
        raw = subprocess.check_output([binary, "--version"], cwd=work, env=env,
                                      stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
    version = raw.decode("ascii").removeprefix("MPX ").removesuffix("\n")
    require(raw == f"MPX {version}\n".encode() and recovery.VERSION.fullmatch(version),
            "invalid MPX release")
    return dict(version=version, binary_sha256=digest)


def seed(player):
    rows = call(player, "search")["items"]
    ids = [row["id"] for row in rows]
    require(len(set(ids)) == len(ids) == 8, "unexpected starting catalog")
    view = dict(field=FIELD, filters=[])
    preview = call(player, "organize", **view)
    require(preview["total"] == len(ids) and set(preview["ids"]) == set(ids), "wrong tag selection")
    edit = dict(field=FIELD, mode="set", values=VALUES, revision=preview["revision"], total=len(ids))
    require(call(player, "organize", **view, edit=edit)["changed_count"] == len(ids),
            "tag edit was not applied")

    tracks = [ids[0], ids[1], ids[2], ids[0], ids[2]]
    for rev, entries in enumerate((tracks[:2], tracks)):
        playlist = dict(id="saved", name="Rehearsal", rev=rev, tracks=entries)
        expected = rev - 1 if rev else None
        require(call(player, "playlists", action="put", id=playlist["id"], expected=expected,
                     list=playlist) == {"saved": True}, "playlist edit failed")

    # The stdio server only changes room state. There is no audio endpoint.
    call(player, "control", client=CLIENT, action="sequence", rev=0, tracks=tracks, here=True)
    call(player, "control", client=CLIENT, action="next", rev=1)
    call(player, "control", client=CLIENT, action="seek", rev=2, track=tracks[1],
         occurrence=2, position_ms=4200)
    room = dict(track=tracks[1], queue=tracks[2:], playlist=True, owner=CLIENT, playing=True,
                occurrence=2, rev=3, position_ms=4200, position_seq=1, seek_rev=3)
    return playlist, room


def verify_state(player, playlist, room):
    require(call(player, "playlists", action="list") == {"lists": [playlist]},
            "playlist revision, order or duplicates changed")
    require(call(player, "state") == room, "room queue, cursor or ownership mismatch")


def verify_media(player, row, source):
    digest = hashlib.sha256()
    for offset in range(0, len(source), demo.CHUNK):
        request = demo.read_request(row, offset, min(demo.CHUNK, len(source) - offset))
        data = demo.verify_range(call(player, **request), row, request, source)
        digest.update(data)
    require(digest.hexdigest() == row["sha256"], "full media checksum mismatch")


def catalog(player, audio, art):
    page = call(player, "search")
    rows = page["items"]
    require(page["next"] is None and len(rows) == len(audio)
            and {r["sha256"] for r in rows} == audio.keys()
            and len({r["id"] for r in rows}) == len(audio), "missing or duplicated catalog entry")
    details = []
    for item in rows:
        data, cover, mime = audio[item["sha256"]]
        require((item["size"], item["cover"], item["mime"]) == (len(data), cover, mime),
                "wrong recording metadata")
        detail = call(player, "detail", track=item["id"])
        require(detail.get("edited_fields") == [FIELD] and detail["tags"].get(FIELD) == VALUES
                and len(detail["tags"]) > 1, "missing source tags or overlay")
        require(all(detail[k] == v for k, v in item.items() if k != "catalog_generation"),
                "search and detail disagree")
        # Filesystem identities change on restore. Keep every other detail
        # field, including stable IDs, sequence, source tags and the overlay.
        require(recovery.HEX.fullmatch(detail.pop("version")), "invalid recording version")
        details.append(detail)
        verify_media(player, item, data)
    for key, data in art.items():
        cover = call(player, "cover", hash=key)
        require(cover["mime"] == "image/jpeg" and base64.b64decode(cover["data"], validate=True) == data,
                "cover mismatch")
    return details


def rehearse(binary, fixture, previous, work):
    fixture = Path(fixture).absolute()
    audio, art = demo.fixtures(fixture)
    binary = executable(binary, fixture)
    targets = [("current", binary)]
    if previous is not None:
        targets.append(("previous", executable(previous, fixture)))
    targets = [(name, stage_binary(path, work / ("player-" + name))) for name, path in targets]
    binary = targets[0][1]
    env = dict(HOME=str(work), TMPDIR=str(work), TZ="UTC")
    releases = {}
    for name, path in targets:
        with phase(f"{name} binary identification"):
            releases[name] = identify(path, work, env)
    version = releases["current"]["version"]
    mode = "same-version"
    if previous is not None:
        older = releases["previous"]["version"]
        require(tuple(map(int, older.split("."))) <= tuple(map(int, version.split("."))),
                "previous release is newer than the source")
        if older != version:
            mode = "previous-version"

    source = work / "source"
    source.mkdir(mode=0o700)
    media, state = source / "media", source / "catalog"
    with phase("demo staging and indexing"):
        demo.stage(media, audio, art)
        subprocess.run([binary, "index", media, state], cwd=work, env=env, stdin=subprocess.DEVNULL,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30, check=True)
    with phase("create listening state"), demo.serve(binary, state, env) as player:
        playlist, room = seed(player)
    with phase("original readback"), demo.serve(binary, state, env) as player:
        verify_state(player, playlist, room)
        original = catalog(player, audio, art)

    # All writers have exited. Retain the capture digest in this process.
    backup = work / "backup"
    with phase("backup and verification"):
        digest = recovery.backup(state, media, backup, version, quiesced=True)
        source.rename(work / "detached")
        inputs = backup, digest, version
        recovery.verified(*inputs)
    paused = dict(room, playing=False, owner=None, rev=room["rev"] + 1)
    for name, path in targets:
        dest = work / name
        with phase(f"{name} restore and comparison"):
            recovery.restore(*inputs, dest)
            recovery.check(*inputs, dest)
        # A reader can create locks. Give each executable a separate restore.
        with phase(f"{name} restored readback"), demo.serve(path, dest / "catalog", env) as player:
            verify_state(player, playlist, paused)
            require(catalog(player, audio, art) == original, "restored catalog or tags changed")
            # Prove the restored queue accepts a new revision while paused.
            updated = dict(paused, queue=paused["queue"] + [room["track"]], rev=paused["rev"] + 1)
            require(call(player, "control", client=CLIENT, action="enqueue", rev=paused["rev"],
                         track=room["track"]) == updated, "restored queue edit failed")
        with phase(f"{name} restart"), demo.serve(path, dest / "catalog", env) as player:
            verify_state(player, playlist, updated)

    return dict(mode=mode, tested=releases, manifest_sha256=digest, tracks=len(audio), covers=len(art),
                bytes_per_pass=sum(len(data) for data, _, _ in audio.values()),
                full_read_passes=1 + len(targets), tags=True, playlist=True, queue=True)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("binary", type=Path, help="independently verified native MPX executable")
    parser.add_argument("fixture", type=Path, help="existing real .local/demo directory")
    parser.add_argument("--previous", type=Path, help="also test an independently verified prior binary")
    args = parser.parse_args(argv)
    os.umask(0o077)
    signal.signal(signal.SIGALRM, demo.timeout)
    signal.alarm(90)
    try:
        with tempfile.TemporaryDirectory(prefix="mpx-rehearse-") as tmp:
            report = rehearse(args.binary, args.fixture, args.previous, Path(tmp).resolve())
        print(json.dumps(report, sort_keys=True))
    except demo.Failure as error:
        sys.exit(f"Rehearsal failed: {error}")
    except Exception:
        sys.exit("Rehearsal failed. Check the verified executables, demo and recovery compatibility.")
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
