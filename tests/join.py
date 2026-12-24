"""Compare joined native FLAC output against independent per-track decodes."""
import hashlib
import json
from pathlib import Path
import runpy
import signal
import subprocess
import sys
import tempfile


def decode(args, digest):
    total = 0
    with subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as proc:
        try:
            while block := proc.stdout.read(65536):
                total += len(block)
                if total > 512 << 20:
                    raise ValueError("unexpected PCM size")
                digest.update(block)
            if not total or proc.wait(timeout=5):
                raise ValueError("decoder failed")
        finally:
            if proc.poll() is None:
                proc.kill()
    return total


def verify(player, root, work):
    fixtures = runpy.run_path(str(Path(__file__).with_name("stress.py")))["fixtures"]
    audio, _ = fixtures(root)
    groups = {}
    for i, (data, _, mime) in enumerate(audio[k] for k in sorted(audio)):
        if mime != "audio/flac":
            continue
        track = work / f"{i}.flac"
        track.write_bytes(data)
        stream = json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries",
            "stream=sample_rate,channels,bits_per_raw_sample", "-of", "json",
            "-protocol_whitelist", "file", "-f", "flac", track
        ], timeout=5, stderr=subprocess.DEVNULL))["streams"][0]
        key = tuple(int(stream[k]) for k in ("sample_rate", "channels", "bits_per_raw_sample"))
        groups.setdefault(key, []).append(track)
    if not groups:
        raise ValueError("no reference files")
    total = joins = 0
    for (_, _, bits), tracks in groups.items():
        sequence = tracks + tracks[:1]
        reference = hashlib.sha256()
        for track in sequence:
            decode(["ffmpeg", "-nostdin", "-v", "error", "-protocol_whitelist", "file",
                    "-f", "flac", "-i", track, "-map", "0:a:0", "-f", f"s{bits}le",
                    "pipe:1"], reference)
        actual = hashlib.sha256()
        total += decode([player, "join-flac", *sequence], actual)
        if reference.digest() != actual.digest():
            raise ValueError("PCM mismatch")
        joins += len(sequence) - 1
    print(json.dumps(dict(formats=len(groups), joins=joins, verified_pcm_bytes=total)))


if __name__ == "__main__":
    def timeout(*_):
        raise TimeoutError("decode deadline")
    signal.signal(signal.SIGALRM, timeout)
    signal.alarm(75)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(sys.argv[1]).absolute(), Path(sys.argv[2]).absolute(), Path(tmp))
