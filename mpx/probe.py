"""Bounded, read-only metadata inspection of an already open audio file.

The caller owns the handle and must give us exclusive use of its cursor for
the duration of the call. No media path, sidecar or artwork URL is opened.
"""

import json
import math
import os
import shutil
import stat
import struct
import subprocess
import sys
import threading
import time
from datetime import date
from typing import BinaryIO


class UnsupportedAudio(ValueError):
    """Unknown, malformed or over-budget audio input, or a missing decoder."""


_ART_LIMIT = 8 * 1024 * 1024
_TEXT_LIMIT = 2 * 1024 * 1024
_MAX_TAGS = 8192
_MAX_CHUNKS = 4096
_TIMEOUT = 5.0


def _require(condition):
    if not condition:
        raise UnsupportedAudio("Invalid or unsupported audio")


class _Region:
    """A byte range sharing the input cursor, bounded by its enclosing block."""

    def __init__(self, file, end):
        self.file = file
        self.end = end

    @property
    def left(self):
        return self.end - self.file.tell()

    def subregion(self, size):
        _require(0 <= size <= self.left)
        return _Region(self.file, self.file.tell() + size)

    def skip(self):
        self.file.seek(self.end)

    def read(self, size):
        _require(0 <= size <= self.left)
        data = self.file.read(size)
        _require(isinstance(data, bytes) and len(data) == size)
        return data

    def u32(self, order="little"):
        return int.from_bytes(self.read(4), order)


class _Metadata:
    def __init__(self, deadline):
        self.deadline = deadline
        self.tags = {}
        self.pictures = []
        self.art = None
        self.text_left = _TEXT_LIMIT
        self.tags_left = _MAX_TAGS
        self.chunks_left = _MAX_CHUNKS

    def chunk(self):
        _require(self.chunks_left > 0 and time.monotonic() < self.deadline)
        self.chunks_left -= 1

    def tag(self, key, value, *, stored_size=0):
        _require(self.tags_left > 0 and 0 < len(key) <= 256 and time.monotonic() < self.deadline)
        self.tags_left -= 1
        # Account for input padding as well as any expansion during decoding.
        self.text_left -= max(stored_size, len(key.encode()) + len(value.encode()))
        _require(self.text_left >= 0)
        self.tags.setdefault(key.lower(), []).append(value)

    def result(self, codec, rate, channels, bits, duration):
        _require(isinstance(codec, str) and 0 < len(codec) <= 64)
        _require(0 < rate <= 100_000_000 and 0 < channels <= 1024)
        _require(bits is None or 0 < bits <= 128)
        _require(math.isfinite(duration) and duration >= 0)
        result = dict(codec=codec, sample_rate=rate, channels=channels, bits=bits,
                      duration=duration, tags=self.tags)
        if self.pictures:
            result["pictures"] = self.pictures
        if self.art is not None:
            result["art"] = self.art
        return result


def _image_type(data):
    if data.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if data.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    return None


def _comments(block, meta):
    block.subregion(block.u32()).skip()  # vendor
    count = block.u32()
    _require(count <= meta.tags_left)
    for _ in range(count):
        size = block.u32()
        _require(size <= meta.text_left + 1)
        key, sep, value = block.read(size).partition(b"=")
        _require(sep and len(key) <= 256 and all(32 <= c <= 125 for c in key))
        meta.tag(key.decode("ascii"), value.decode("utf-8"))
    _require(block.left == 0)


def _picture(block, meta):
    _require(len(meta.pictures) < 128)
    kind = block.u32("big")
    size = block.u32("big")
    _require(size <= 256)
    mime = block.read(size).decode("ascii").lower()
    if mime == "image/jpg":
        mime = "image/jpeg"
    block.subregion(block.u32("big")).skip()  # description
    width, height, depth, _, length = struct.unpack(">5I", block.read(20))
    _require(length == block.left)
    if mime == "-->":  # External picture reference
        return
    meta.pictures.append(dict(type=kind, mime=mime, width=width, height=height,
                              bits=depth, size=length))
    if kind == 3 and meta.art is None and 0 < length <= _ART_LIMIT:
        head = block.read(min(8, length))
        detected = _image_type(head)
        if detected and mime in ("", detected):
            meta.art = head + block.read(block.left)


def _flac(source, meta):
    first = True
    while True:
        meta.chunk()
        marker = source.read(1)[0]
        kind = marker & 127
        block = source.subregion(int.from_bytes(source.read(3), "big"))
        _require(kind != 127 and (kind == 0) == first)
        if first:
            _require(block.left == 34)
            info = block.read(34)
            packed = int.from_bytes(info[10:18], "big")
            rate = packed >> 44
            channels = ((packed >> 41) & 7) + 1
            bits = ((packed >> 36) & 31) + 1
            samples = packed & ((1 << 36) - 1)
            _require(rate and bits >= 4)
            first = False
        elif kind == 4:
            _comments(block, meta)
        elif kind == 6:
            _picture(block, meta)
        block.skip()
        if marker & 128:
            return meta.result("flac", rate, channels, bits, samples / rate)


_INFO_KEYS = {
    b"INAM": "title", b"IART": "artist", b"IPRD": "album", b"IALB": "album",
    b"IGNR": "genre", b"ICRD": "date", b"ICMT": "comment", b"ICOP": "copyright",
    b"ITRK": "track", b"IPRT": "track", b"ISFT": "software", b"IENG": "engineer",
    b"IMUS": "composer", b"IWRI": "writer", b"ISRC": "source", b"ISBJ": "subject",
    b"IKEY": "keywords", b"ILNG": "language", b"IPUB": "publisher",
    b"ILYR": "lyrics", b"IURL": "url",
}


def _chunks(region, meta):
    while region.left:
        meta.chunk()
        name = region.read(4)
        size = region.u32()
        chunk = region.subregion(size)
        yield name, chunk
        chunk.skip()
        # Some writers omit the padding byte on the very last chunk.
        if size & 1 and region.left:
            region.read(1)


def _info(region, meta):
    for name, chunk in _chunks(region, meta):
        size = chunk.left
        _require(size <= meta.text_left)
        raw = chunk.read(size).rstrip(b"\0")
        try:
            value = raw.decode("utf-8-sig")
        except UnicodeDecodeError:
            value = raw.decode("cp1252", errors="replace")
        meta.tag(_INFO_KEYS.get(name, name.decode("ascii")), value, stored_size=size)


def _wav_format(block):
    code, channels, rate, byte_rate, align, width = struct.unpack("<HHIIHH", block.read(16))
    bits = width
    if code == 0xFFFE:  # WAVE_FORMAT_EXTENSIBLE
        extension, valid, _, guid = struct.unpack("<HHI16s", block.read(24))
        _require(22 <= extension <= 22 + block.left)
        _require(guid[4:] == bytes.fromhex("00001000800000aa00389b71"))
        code = int.from_bytes(guid[:4], "little")
        bits = valid or width
    _require(code in (1, 3) and channels and rate and 0 < bits <= width <= 64)
    _require(align == channels * ((width + 7) // 8) and byte_rate == rate * align)
    if code == 3:
        _require(width in (32, 64) and bits == width)
        codec = f"pcm_f{width}le"
    else:
        codec = "pcm_u8" if width <= 8 else f"pcm_s{width}le"
    return codec, rate, channels, bits, align


def _wav(source, meta):
    riff = source.subregion(source.u32())
    _require(riff.read(4) == b"WAVE")
    fmt = data_size = None
    for name, chunk in _chunks(riff, meta):
        if name == b"fmt ":
            _require(fmt is None)
            fmt = _wav_format(chunk)
        elif name == b"data":
            _require(data_size is None)
            data_size = chunk.left
        elif name == b"LIST" and chunk.read(4) == b"INFO":
            _info(chunk, meta)
    _require(fmt is not None and data_size is not None)
    codec, rate, channels, bits, align = fmt
    _require(data_size % align == 0)
    return meta.result(codec, rate, channels, bits, data_size / align / rate)


# Narrow, header-only MP3 reader for installations without ffprobe.
_ID3_KEYS = {
    b"TIT2": "title", b"TPE1": "artist", b"TPE2": "album_artist", b"TALB": "album",
    b"TYER": "date", b"TDRC": "date", b"TDAT": "tdat", b"TCON": "genre",
    b"TRCK": "track", b"TPOS": "disc", b"TCOM": "composer", b"TSSE": "encoder",
    b"TBPM": "bpm", b"TPUB": "publisher", b"TCOP": "copyright", b"COMM": "comment",
    b"USLT": "lyrics", b"TEXT": "lyricist", b"TPE3": "conductor", b"TPE4": "remixer",
}
_MP3_KBPS = (0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320)


def _syncsafe(data):
    _require(all(byte < 128 for byte in data))
    return (data[0] << 21) | (data[1] << 14) | (data[2] << 7) | data[3]


def _id3_text(name, frame, meta):
    _require(0 < frame.left <= meta.text_left)
    encoding = frame.read(1)[0]
    _require(encoding <= 3)
    if name in (b"COMM", b"USLT"):
        frame.read(3)  # language
    data = frame.read(frame.left)
    if encoding == 1:
        _require(data.startswith((b"\xff\xfe", b"\xfe\xff")))
    text = data.decode(("latin-1", "utf-16", "utf-16-be", "utf-8")[encoding])
    key = _ID3_KEYS.get(name, name.decode("ascii"))
    if name in (b"TXXX", b"COMM", b"USLT"):
        description, separator, text = text.partition("\0")
        _require(separator)
        if name == b"TXXX":
            key = description
    values = text.removesuffix("\0").split("\0", meta.tags_left)
    _require(len(values) <= meta.tags_left)
    for value in values:
        meta.tag(key, value.removeprefix("\ufeff"))


def _id3_picture(frame, meta):
    if meta.art is not None or frame.left > _ART_LIMIT + 4096:
        return
    encoding = frame.read(1)[0]
    _require(encoding <= 3)
    # Limit the MIME and description search even for a large APIC frame.
    prefix = frame.read(min(frame.left, 4096))
    mime, sep, rest = prefix.partition(b"\0")
    _require(sep and rest)
    if rest[0] != 3 or mime == b"-->":
        return
    description = rest[1:]
    if encoding in (1, 2):
        end = next((i + 2 for i in range(0, len(description) - 1, 2)
                    if description[i:i + 2] == b"\0\0"), None)
    else:
        end = description.find(b"\0") + 1
    _require(end)
    start = description[end:]
    if len(start) + frame.left <= _ART_LIMIT:
        image = start + frame.read(frame.left)
        detected = _image_type(image)
        if detected and mime.lower() in (detected.encode(), b""):
            meta.art = image


def _id3(source, meta):
    _require(source.read(3) == b"ID3")
    version, revision, flags = source.read(3)
    _require(version in (3, 4) and revision == flags == 0)
    size = _syncsafe(source.read(4))
    _require(size <= 16 << 20)
    tag = source.subregion(size)
    while tag.left:
        meta.chunk()
        name = tag.read(min(4, tag.left))
        if name.startswith(b"\0"):
            _require(not any(name))
            while tag.left:
                _require(not any(tag.read(min(65536, tag.left))))
            break
        _require(len(name) == 4 and all(65 <= c <= 90 or 48 <= c <= 57 for c in name))
        length = _syncsafe(tag.read(4)) if version == 4 else tag.u32("big")
        _require(length and tag.read(2) == b"\0\0")
        frame = tag.subregion(length)
        if name.startswith(b"T") or name in (b"COMM", b"USLT"):
            _id3_text(name, frame, meta)
        elif name == b"WOAR":
            _require(frame.left <= meta.text_left)
            value = frame.read(frame.left).decode("latin-1").rstrip("\0")
            meta.tag("artist_url", value, stored_size=length)
        elif name == b"APIC":
            _id3_picture(frame, meta)
        frame.skip()

    # ID3v2.3 splits the recording date into TYER and DDMM. Combine only
    # when both are single, unambiguous fields and form a real calendar date.
    years = meta.tags.get("date", [])
    days = meta.tags.get("tdat", [])
    if version == 3 and len(years) == len(days) == 1:
        year, day = years[0], days[0]
        if len(year) == len(day) == 4 and (year + day).isdecimal():
            try:
                stamp = date(int(year), int(day[2:]), int(day[:2]))
            except ValueError:
                return
            meta.tags["date"] = [stamp.isoformat()]
            del meta.tags["tdat"]


def _mp3_frame(source):
    sync, layer, params, mode = source.read(4)
    # MPEG-1 Layer III, no CRC, fixed table bitrate (per frame), valid rate.
    _require((sync, layer) == (0xFF, 0xFB) and (mode & 3) != 2)
    bitrate = params >> 4
    frequency = (params >> 2) & 3
    _require(1 <= bitrate <= 14 and frequency != 3)
    rate = (44100, 48000, 32000)[frequency]
    channels = 1 if mode >> 6 == 3 else 2
    base = 144000 * _MP3_KBPS[bitrate] // rate
    padding = (params >> 1) & 1
    return rate, channels, base, source.subregion(base + padding - 4)


def _mp3(source, meta, magic):
    source.file.seek(0)
    if magic.startswith(b"ID3"):
        _id3(source, meta)
    total = source.left
    rate, channels, _, info = _mp3_frame(source)
    info.read(17 if channels == 1 else 32)  # Layer III side information
    marker = info.read(4)
    _require(marker in (b"Xing", b"Info"))
    flags = info.u32("big")
    _require(flags & 1 and flags <= 15)
    count = info.u32("big")
    _require(count > 0)
    if flags & 2:
        _require(info.u32("big") == total)
    if flags & 4:
        info.read(100)  # seek table
    if flags & 8:
        info.read(4)  # quality
    samples = count * 1152
    if info.left >= 36:
        extension = info.read(36)
        if extension.startswith((b"LAME", b"Lavc", b"Lavf")):
            # Encoder delay and end padding are adjacent unsigned 12-bit fields.
            trim = int.from_bytes(extension[21:24], "big")
            samples -= (trim >> 12) + (trim & 4095)
            _require(samples > 0)
            encoder = extension[:9].rstrip(b"\0").decode("ascii")
            meta.tag("encoder", encoder)
    info.skip()
    # Verify the first audio frame and bound the declared count against the
    # possible remaining bytes. Never infer duration from a nominal bitrate.
    next_rate, next_channels, base, first = _mp3_frame(source)
    _require((rate, channels) == (next_rate, next_channels))
    first.skip()
    if marker == b"Info":
        # In constant-bitrate audio only the one-byte padding bit may vary.
        shortest, longest = base, base + 1
    else:
        shortest, longest = 144000 * 32 // rate, 144000 * 320 // rate + 1
    _require((count - 1) * shortest <= source.left <= (count - 1) * longest)
    _require(time.monotonic() < meta.deadline)
    return meta.result("mp3", rate, channels, None, samples / rate)


# Never autodetect formats: in particular, never delegate playlists, file lists,
# image sequences or manifests to an external tool. Only stdin may be read.
_DEMUXERS = {
    ".mp3": "mp3", ".m4a": "mov", ".alac": "mov", ".aac": "aac",
    ".ogg": "ogg", ".oga": "ogg", ".opus": "ogg", ".aiff": "aiff",
    ".aif": "aiff", ".ape": "ape", ".wv": "wv", ".wma": "asf",
}
_FIELDS = (
    "stream=index,codec_type,codec_name,sample_rate,channels,bits_per_sample,"
    "bits_per_raw_sample,duration:stream_disposition=attached_pic:"
    "stream_tags:format=duration:format_tags"
)

# preexec_fn would be unsafe in a threaded application. On Linux set an
# additional process-wide address space limit before replacing this helper.
_LIMIT_EXEC = """
import os, resource, sys
soft, hard = resource.getrlimit(resource.RLIMIT_AS)
limit = 512 << 20
if soft == resource.RLIM_INFINITY or soft > limit:
    resource.setrlimit(resource.RLIMIT_AS, (limit, hard))
os.execv(sys.argv[1], sys.argv[1:])
"""


def _run(file, program, args, limit, deadline):
    exe = shutil.which(program)
    _require(exe and time.monotonic() < deadline)
    command = [exe, "-v", "error", "-max_alloc", "16777216", *args]
    if sys.platform.startswith("linux"):
        command = [sys.executable, "-ISB", "-c", _LIMIT_EXEC, *command]
    # Invalidate any buffered read-ahead before the child shares the descriptor.
    file.seek(0, os.SEEK_END)
    file.seek(0)
    with subprocess.Popen(command, stdin=file, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, close_fds=True,
                          env={"PATH": os.defpath}) as proc:
        timer = threading.Timer(max(0, deadline - time.monotonic()), proc.kill)
        try:
            timer.start()
            output = proc.stdout.read(limit + 1)
            _require(len(output) <= limit and proc.wait() == 0)
            return output
        finally:
            timer.cancel()
            if proc.poll() is None:
                proc.kill()


def _input_args(demuxer, protocol):
    args = ["-protocol_whitelist", protocol, "-f", demuxer, "-threads", "1",
            "-max_pixels", "33554432", "-max_streams", "32",
            "-probesize", "2097152", "-analyzeduration", "2000000"]
    if demuxer == "mov":
        args += ["-enable_drefs", "0", "-use_absolute_path", "0"]
    return args + ["-i", "fd:" if protocol == "fd" else "pipe:0"]


def _attached_cover(file, args, streams, meta):
    for stream in streams:
        if not stream.get("disposition", {}).get("attached_pic"):
            continue
        mime = {"mjpeg": "image/jpeg", "png": "image/png"}.get(stream.get("codec_name"))
        if not mime:
            continue
        # MP4 covr normally has no picture-role tag. ID3 and Ogg do.
        comment = stream.get("tags", {}).get("comment", "").strip().lower()
        if comment and comment not in ("cover (front)", "front cover"):
            continue
        index = int(stream["index"])
        _require(0 <= index < 32)
        command = ["-nostdin", *args, "-map", f"0:{index}", "-frames:v", "1",
                   "-c:v", "copy", "-f", "image2pipe", "pipe:1"]
        try:
            image = _run(file, "ffmpeg", command, _ART_LIMIT, meta.deadline)
        except UnsupportedAudio:
            return  # A missing extractor or oversized image needn't lose the track.
        if _image_type(image) == mime:
            meta.art = image
            return


class _Fields(dict):
    """Keep duplicate JSON tag names, including identical spellings."""

    def __init__(self, pairs):
        super().__init__(pairs)
        self.pairs = pairs


def _fallback(file, suffix, meta):
    demuxer = _DEMUXERS.get(suffix)
    _require(demuxer)
    # fd: keeps stdin seekable for tail indexes. Older FFmpeg has only pipe:.
    for protocol in ("fd", "pipe"):
        args = _input_args(demuxer, protocol)
        command = ["-show_entries", _FIELDS, "-of", "json", *args]
        try:
            raw = _run(file, "ffprobe", command, _TEXT_LIMIT, meta.deadline)
            break
        except UnsupportedAudio:
            if protocol == "pipe":
                raise
    doc = json.loads(raw, object_pairs_hook=_Fields)
    streams = doc["streams"]
    audio = next((s for s in streams if s.get("codec_type") == "audio"), None)
    _require(audio and audio.get("codec_name") not in (None, "", "unknown"))
    container = doc.get("format", {})
    for item in (container, audio):
        if "tags" in item:
            for key, value in item["tags"].pairs:
                meta.tag(key, value)
    bits = int(audio.get("bits_per_raw_sample", 0)) or int(audio.get("bits_per_sample", 0))
    duration = float(audio.get("duration", container.get("duration", 0)))
    _attached_cover(file, args, streams, meta)
    return meta.result(audio["codec_name"], int(audio["sample_rate"]),
                       int(audio["channels"]), bits or None, duration)


def probe(file: BinaryIO, suffix: str) -> dict:
    """Read metadata from a regular binary file, restoring its original cursor.

    Native FLAC and PCM/float WAV work without external tools. Without ffprobe,
    MP3 requires MPEG-1 Layer III with Xing/Info counts and plain ID3v2.3/4
    if tagged. This checks header consistency, not the entire audio payload.

    Duration is in seconds (0.0 if unknown). Art is encoded image data, never
    decoded pixels. Tag values are kept in source order as exposed by the format
    reader; ffprobe itself may coalesce duplicate fields in fallback formats.
    Propagate OS errors so the scanner can roll back a failed storage read.
    """
    try:
        st = os.fstat(file.fileno())
        _require(stat.S_ISREG(st.st_mode) and file.seekable() and file.readable())
        _require(isinstance(file.read(0), bytes) and isinstance(suffix, str) and len(suffix) <= 8)
        position = file.tell()
        try:
            size = file.seek(0, os.SEEK_END)
            file.seek(0)
            meta = _Metadata(time.monotonic() + _TIMEOUT)
            source = _Region(file, size)
            magic = source.read(4)
            if suffix == ".flac" and magic == b"fLaC":
                return _flac(source, meta)
            if suffix in (".wav", ".wave") and magic == b"RIFF":
                return _wav(source, meta)
            if suffix == ".mp3" and not shutil.which("ffprobe"):
                return _mp3(source, meta, magic)
            return _fallback(file, suffix, meta)
        finally:
            file.seek(0, os.SEEK_END)
            file.seek(position)
    except UnsupportedAudio:
        raise
    except (ValueError, OverflowError, TypeError, KeyError, AttributeError,
            RecursionError, struct.error, subprocess.SubprocessError):
        raise UnsupportedAudio("Cannot read audio metadata") from None
