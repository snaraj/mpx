"""All fixtures are synthetic. No collection, network, or media paths needed."""

import errno
import io
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import unittest
import zlib
from unittest.mock import patch

from mpx import probe as reader
from mpx.probe import UnsupportedAudio, probe


def _png_chunk(name, data):
    return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))


PNG = (b"\x89PNG\r\n\x1a\n"
       + _png_chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
       + _png_chunk(b"IDAT", zlib.compress(bytes(4)))
       + _png_chunk(b"IEND", b""))
JPEG = b"\xff\xd8\xff\xe0\x00\x02\xff\xd9"


def _streaminfo(rate=96000):
    samples = (rate << 44) | (1 << 41) | (23 << 36) | 144000
    return struct.pack(">HH6xQ16x", 4096, 4096, samples)


def _flac(*blocks, info=None):
    blocks = [(0, _streaminfo() if info is None else info), *blocks]
    result = bytearray(b"fLaC")
    for index, (kind, data) in enumerate(blocks):
        result.append(kind | (128 if index == len(blocks) - 1 else 0))
        result.extend(len(data).to_bytes(3, "big"))
        result.extend(data)
    return bytes(result)


def _comments(*values):
    return (struct.pack("<I4sI", 4, b"Test", len(values))
            + b"".join(struct.pack("<I", len(v)) + v for v in values))


def _picture(data, kind=3, mime=b"image/png"):
    return (struct.pack(">II", kind, len(mime)) + mime
            + struct.pack(">I3s5I", 3, b"abc", 1, 1, 24, 0, len(data)) + data)


def _chunk(name, data):
    return name + struct.pack("<I", len(data)) + data + (b"\0" if len(data) % 2 else b"")


PCM = struct.pack("<HHIIHH", 1, 2, 48000, 192000, 4, 16)


def _wav(*extra, fmt=PCM, audio=bytes(4800)):
    return _chunk(b"RIFF", b"WAVE" + _chunk(b"fmt ", fmt) + _chunk(b"data", audio)
                  + b"".join(extra))


def _syncsafe(n):
    return bytes((n >> shift) & 127 for shift in (21, 14, 7, 0))


def _id3(version, *fields):
    frames = bytearray()
    for key, value in fields:
        length = len(value).to_bytes(4, "big") if version == 3 else _syncsafe(len(value))
        frames.extend(key + length + b"\0\0" + value)
    frames.extend(bytes(10))  # ID3 padding
    return b"ID3" + bytes([version, 0, 0]) + _syncsafe(len(frames)) + frames


def _mpeg(*, mono=False, xing=False, trim=True):
    # Four silent 128 kb/s MPEG-1 Layer III frames preceded by one index frame.
    header = bytes.fromhex("fffb90c0" if mono else "fffb9064")
    audio = (header + bytes(413)) * 4
    index = header + bytes(17 if mono else 32) + (b"Xing" if xing else b"Info")
    index += struct.pack(">III", 15, 4, 417 + len(audio)) + bytes(104)
    if trim:
        index += b"Lavc63.1." + bytes(12) + bytes.fromhex("2402d0") + bytes(12)
    return index.ljust(417, b"\0") + audio


def _mp3():
    # No Xing/Info. Only the optional ffprobe path should accept this.
    return (_id3(3, (b"TIT2", b"\0A test\0"),
                 (b"APIC", b"\0image/png\0\x04\0" + PNG),
                 (b"APIC", b"\0image/png\0\x03\0" + PNG))
            + (bytes.fromhex("fffb9064") + bytes(413)) * 32)


class ProbeTests(unittest.TestCase):
    def check_probe(self, data, suffix, *, reject=False):
        with tempfile.TemporaryFile() as file:
            file.write(data)
            file.seek(0)
            file.read(3)  # nonzero position and a buffered read-ahead
            position = file.tell()
            before = os.fstat(file.fileno())
            if reject:
                with self.assertRaises(UnsupportedAudio):
                    probe(file, suffix)
                result = None
            else:
                result = probe(file, suffix)
                json.dumps({k: v for k, v in result.items() if k != "art"}, allow_nan=False)
            self.assertFalse(file.closed)
            self.assertEqual(file.tell(), position)
            self.assertEqual(file.read(10), data[position:position + 10])
            self.assertEqual(os.fstat(file.fileno()).st_mtime_ns, before.st_mtime_ns)
            file.seek(0)
            self.assertEqual(file.read(), data)
            return result

    @patch("mpx.probe.subprocess.Popen", side_effect=AssertionError("external probe"))
    def test_native_flac_preserves_tags_order_and_cover(self, _):
        tags = _comments(b"ARTIST=One", b"artist=Two", b"Artist=One",
                         "TITLE=橙=é".encode(), b"EDITION=  A  ", b"custom=")
        data = _flac((1, b"padding"), (4, tags), (6, _picture(JPEG, 4, b"image/jpeg")),
                     (6, _picture(PNG)), (6, _picture(JPEG, mime=b"image/jpeg")))
        result = self.check_probe(data, ".flac")
        self.assertEqual(result["codec"], "flac")
        self.assertEqual(result["channels"], 2)
        self.assertEqual(result["sample_rate"], 96000)
        self.assertEqual(result["bits"], 24)
        self.assertEqual(result["duration"], 1.5)
        self.assertEqual(result["tags"], {"artist": ["One", "Two", "One"],
                                          "title": ["橙=é"], "edition": ["  A  "], "custom": [""]})
        self.assertEqual(result["art"], PNG)
        self.assertEqual([p["type"] for p in result["pictures"]], [4, 3, 3])

    def test_picture_reference_wrong_type_and_bad_magic_ignored(self):
        bad = _flac((6, _picture(b"https://invalid.example/", mime=b"-->")),
                    (6, _picture(PNG, 4)), (6, _picture(PNG, mime=b"image/jpeg")),
                    (6, _picture(b"<svg/>")))
        self.assertNotIn("art", self.check_probe(bad, ".flac"))
        data = _flac((6, _picture(JPEG, mime=b"image/jpeg")))
        self.assertEqual(self.check_probe(data, ".flac")["art"], JPEG)

    def test_art_bound_is_inclusive_and_oversized_payload_skipped(self):
        self.assertEqual(reader._ART_LIMIT, 8 << 20)
        with patch.object(reader, "_ART_LIMIT", len(PNG)):
            data = _flac((6, _picture(PNG + b"x")), (6, _picture(PNG)))
            self.assertEqual(self.check_probe(data, ".flac")["art"], PNG)
            data = _flac((6, _picture(PNG + b"x")))
            self.assertNotIn("art", self.check_probe(data, ".flac"))

    @patch("mpx.probe.subprocess.Popen", side_effect=AssertionError("external probe"))
    def test_wave_padded_info_after_audio(self, _):
        info = (b"INFO" + _chunk(b"INAM", b"Title\0") + _chunk(b"IART", b"One\0")
                + _chunk(b"IART", b"Ren\xe9\0") + _chunk(b"IPRD", b"Album")
                + _chunk(b"ICRD", b"1985\0") + _chunk(b"ITRK", b"3/9\0")
                + _chunk(b"IXYZ", "音楽".encode()))
        result = self.check_probe(_wav(_chunk(b"JUNK", b"x"), _chunk(b"LIST", info)), ".wav")
        self.assertEqual(result, dict(codec="pcm_s16le", sample_rate=48000, channels=2,
                                      bits=16, duration=0.025, tags={
                                          "title": ["Title"], "artist": ["One", "René"],
                                          "album": ["Album"], "date": ["1985"], "track": ["3/9"],
                                          "ixyz": ["音楽"]}))

    def test_wave_extensible_and_float(self):
        guid = bytes.fromhex("0100000000001000800000aa00389b71")
        ext = struct.pack("<HHIIHHHHI16s", 65534, 2, 48000, 384000, 8, 32, 22, 24, 3, guid)
        result = self.check_probe(_wav(fmt=ext), ".wav")
        self.assertEqual(result["bits"], 24)
        self.assertEqual(result["duration"], 0.0125)
        floating = struct.pack("<HHIIHH", 3, 1, 44100, 176400, 4, 32)
        self.assertEqual(self.check_probe(_wav(fmt=floating), ".wav")["codec"], "pcm_f32le")

    def test_audio_payload_skipped_and_media_not_reopened(self):
        with tempfile.TemporaryFile() as file:
            file.write(_wav(audio=bytes(128 * 1024)))
            file.seek(10)
            with patch("builtins.open", side_effect=AssertionError("reopened file")), \
                    patch("os.open", side_effect=AssertionError("reopened fd")), \
                    patch.object(file, "read", wraps=file.read) as read:
                result = probe(file, ".wav")
            self.assertEqual(result["bits"], 16)
            self.assertTrue(all(0 <= call.args[0] <= 16 for call in read.call_args_list))
            self.assertEqual(file.tell(), 10)

    def test_media_read_error_propagates_and_restores_cursor(self):
        with tempfile.TemporaryFile() as file:
            file.write(_flac())
            file.seek(3)
            read = file.read
            failure = OSError(errno.EIO, "failed to read STREAMINFO")

            def fail_in_block(size):
                if file.tell() == 8:  # FLAC signature and first block header read
                    raise failure
                return read(size)

            with patch.object(file, "read", side_effect=fail_in_block):
                with self.assertRaises(OSError) as raised:
                    probe(file, ".flac")
            self.assertIs(raised.exception, failure)
            self.assertEqual(file.tell(), 3)

    def test_optional_cover_does_not_hide_io_failure(self):
        streams = [dict(codec_type="audio", codec_name="aac", channels=2, sample_rate="48000"),
                   dict(index=1, codec_name="png", disposition={"attached_pic": 1})]
        metadata = json.dumps({"streams": streams}).encode()
        with patch.object(reader, "_run", side_effect=[metadata, UnsupportedAudio()]):
            self.assertNotIn("art", self.check_probe(b"synthetic", ".m4a"))
        with patch.object(reader, "_run", side_effect=[metadata, OSError(errno.EIO, "cover")]):
            with self.assertRaises(OSError):
                self.check_probe(b"synthetic", ".m4a")

    def test_malformed_flac(self):
        for data in (b"fLaC", _flac(info=b""), _flac(info=_streaminfo(0)),
                     _flac((0, _streaminfo())), _flac((127, b"")),
                     _flac((4, b"\xff" * 4)), _flac((4, bytes(4) + b"\xff" * 4)),
                     _flac((4, _comments(b"no separator"))), _flac((4, _comments(b"a=\xff"))),
                     _flac((6, _picture(PNG)[:-1])), _flac((6, _picture(PNG)))[:-1],
                     _flac((6, bytes(4) + b"\xff" * 4)), _flac(*([(1, b"")] * 4096))):
            with self.subTest(length=len(data)):
                self.check_probe(data, ".flac", reject=True)

    def test_malformed_wave_and_info_must_stay_in_parent(self):
        for data in (b"RIFF\xff\xff\xff\xffWAVE", _wav()[:-1], _wav(fmt=PCM[:-1]),
                     _wav(audio=b"x"), _wav(fmt=bytes(16)), _wav(_chunk(b"fmt ", PCM)),
                     _chunk(b"RIFF", b"WAVE" + _chunk(b"fmt ", PCM)),
                     _wav(_chunk(b"LIST", b"INFOINAM\x04\0\0\0"), _chunk(b"JUNK", b"abcd")),
                     _wav(_chunk(b"LIST", b"INFOIART\xff\xff\xff\xff"))):
            self.check_probe(data, ".wav", reject=True)

    def test_native_limits_and_missing_tools(self):
        with patch.object(reader, "_TEXT_LIMIT", 5):
            self.check_probe(_flac((4, _comments(b"X=aa", b"Y=bb"))), ".flac", reject=True)
        with patch.object(reader, "_TIMEOUT", 0):
            self.check_probe(_wav(), ".wav", reject=True)
        with patch.object(reader, "_TEXT_LIMIT", 16):
            padded = _chunk(b"LIST", b"INFO" + 2 * _chunk(b"INAM", bytes(12)))
            self.check_probe(_wav(padded), ".wav", reject=True)
        with patch("mpx.probe.shutil.which", return_value=None):
            self.check_probe(_mp3(), ".mp3", reject=True)
            self.check_probe(_flac(), ".flac")
            self.check_probe(_wav(), ".wav")

    @patch("mpx.probe.shutil.which", return_value=None)
    def test_native_mp3_id3v23_info_and_sample_trim(self, _):
        tag = _id3(3, (b"TIT2", b"\0Last Tram East\0"), (b"TPE1", b"\0First"),
                   (b"TPE1", b"\0Second"), (b"TPE2", b"\0Kite Service"),
                   (b"TALB", b"\0Relay"), (b"TRCK", b"\x001/1"), (b"TPOS", b"\x001/1"),
                   (b"TYER", b"\x002024\0"), (b"TDAT", b"\x000908\0"),
                   (b"TXXX", b"\0EDITION\0Radio Edition\0"),
                   (b"TXXX", b"\0CatalogNumber\0WFT-004\0"),
                   (b"APIC", b"\0image/jpeg\0\x04\0" + JPEG),
                   (b"APIC", b"\0image/png\0\x03front\0" + PNG))
        with patch("mpx.probe.subprocess.Popen", side_effect=AssertionError("external probe")):
            result = self.check_probe(tag + _mpeg(), ".mp3")
        self.assertEqual(result["tags"], {
            "title": ["Last Tram East"], "artist": ["First", "Second"],
            "album_artist": ["Kite Service"], "album": ["Relay"], "track": ["1/1"],
            "disc": ["1/1"], "date": ["2024-08-09"], "edition": ["Radio Edition"],
            "catalognumber": ["WFT-004"], "encoder": ["Lavc63.1."],
        })
        self.assertEqual(result["art"], PNG)
        self.assertEqual(result["codec"], "mp3")
        self.assertEqual(result["sample_rate"], 44100)
        self.assertEqual(result["channels"], 2)
        self.assertIsNone(result["bits"])
        self.assertEqual(result["duration"], (4 * 1152 - 576 - 720) / 44100)

    @patch("mpx.probe.shutil.which", return_value=None)
    def test_native_mp3_id3v24_mono_xing_and_unicode(self, _):
        tag = _id3(4, (b"TIT2", b"\x01" + "夜の光".encode("utf-16")),
                   (b"TPE1", b"\x03A\0B\0"), (b"TDRC", b"\x032026-04-08"),
                   (b"COMM", b"\x03eng\0" + b"x" * 180),  # synchsafe frame size
                   (b"TXXX", b"\x01" + "Edition\0Été".encode("utf-16")),
                   (b"APIC", b"\0-->\0\x03\0https://invalid.example/"),
                   (b"APIC", b"\x01image/jpeg\0\x03\xff\xfe\0\0" + JPEG))
        result = self.check_probe(tag + _mpeg(mono=True, xing=True, trim=False), ".mp3")
        self.assertEqual(result["tags"], dict(title=["夜の光"], artist=["A", "B"],
                                              date=["2026-04-08"], comment=["x" * 180],
                                              edition=["Été"]))
        self.assertEqual(result["channels"], 1)
        self.assertEqual(result["duration"], 4 * 1152 / 44100)
        self.assertEqual(result["art"], JPEG)

    @patch("mpx.probe.shutil.which", return_value=None)
    def test_id3_lyrics_credits_and_artist_link(self, _):
        text = "[00:01.02]α\r\n[00:03.00]β\n"
        for version, frame in (
                (3, b"\x01eng" + "caption\0".encode("utf-16") + text.encode("utf-16")),
                (4, b"\x03eng\0" + text.encode())):
            tag = _id3(version, (b"USLT", frame), (b"WOAR", b"https://example.invalid/artist\0"),
                       (b"TEXT", b"\x00Writer"), (b"TPE3", b"\x00Conductor"),
                       (b"TPE4", b"\x00Remixer"), (b"TXXX", b"\x00Artist Bio\0Fixture"))
            with self.subTest(version=version):
                tags = self.check_probe(tag + _mpeg(), ".mp3")["tags"]
                self.assertEqual(tags["lyrics"], [text])
                self.assertEqual(tags["artist_url"], ["https://example.invalid/artist"])
                self.assertEqual(tags["lyricist"], ["Writer"])
                self.assertEqual(tags["conductor"], ["Conductor"])
                self.assertEqual(tags["remixer"], ["Remixer"])
                self.assertEqual(tags["artist bio"], ["Fixture"])

    @patch("mpx.probe.shutil.which", return_value=None)
    def test_id3_lyrics_respect_encoding_description_and_metadata_budget(self, _):
        for frame in (b"\x03ab", b"\x03engno-terminator", b"\x03eng\0\xff", b"\x04eng\0x"):
            self.check_probe(_id3(4, (b"USLT", frame)) + _mpeg(), ".mp3", reject=True)
        with patch.object(reader, "_TEXT_LIMIT", 16):
            for key, frame in ((b"USLT", b"\x03eng\0"), (b"WOAR", b"")):
                self.check_probe(_id3(4, (key, frame + bytes(20))) + _mpeg(), ".mp3", reject=True)

    def test_raw_timed_text_tags_across_formats(self):
        text = b"[00:02.5]Fixture\n"
        info = b"INFO" + _chunk(b"ILYR", text + b"\0") + _chunk(b"IURL", b"https://example.invalid/")
        tags = self.check_probe(_wav(_chunk(b"LIST", info)), ".wav")["tags"]
        self.assertEqual(tags, {"lyrics": [text.decode()], "url": ["https://example.invalid/"]})
        tags = self.check_probe(_flac((4, _comments(b"LYRICS=" + text))), ".flac")["tags"]
        self.assertEqual(tags["lyrics"], [text.decode()])

    @patch("mpx.probe.shutil.which", return_value=None)
    def test_native_mp3_rejects_bad_id3_and_unsupported_streams(self, _):
        tag = _id3(4, (b"TIT2", b"\x03Example"))
        audio = _mpeg()
        for index, value in ((3, 2), (5, 128), (6, 128), (14, 128), (17, 127), (19, 1),
                             (20, 7), (len(tag) - 1, 1)):
            with self.subTest(invalid_tag_offset=index):
                bad = bytearray(tag)
                bad[index] = value
                self.check_probe(bad + audio, ".mp3", reject=True)
        for index, change in ((1, b"\xf3"), (1, b"\xfa"), (2, b"\0"), (2, b"\xfc"),
                              (36, b"junk"), (40, bytes(4)), (44, bytes(4)),
                              (44, b"\xff" * 4), (44, struct.pack(">I", 3)),
                              (48, bytes(4)), (177, b"\xff" * 3),
                              (417, bytes(4)), (420, b"\xc0")):
            with self.subTest(invalid_stream_offset=index):
                bad = bytearray(audio)
                bad[index:index + len(change)] = change
                self.check_probe(tag + bad, ".mp3", reject=True)
        for bad in (tag, tag + audio[:-1], tag + audio[:300], _mp3(),
                    b"ID3\x03\0\0" + _syncsafe((16 << 20) + 1), b"not audio"):
            self.check_probe(bad, ".mp3", reject=True)

    @patch("mpx.probe.shutil.which", return_value=None)
    def test_native_mp3_bounds_for_tags_and_art(self, _):
        audio = _mpeg()
        with patch.object(reader, "_ART_LIMIT", len(PNG) - 1):
            tag = _id3(3, (b"APIC", b"\0image/png\0\x03\0" + PNG))
            self.assertNotIn("art", self.check_probe(tag + audio, ".mp3"))
        with patch.object(reader, "_MAX_TAGS", 2):
            tag = _id3(4, (b"TPE1", b"\x03X\0Y\0Z"))
            self.check_probe(tag + audio, ".mp3", reject=True)
        with patch.object(reader, "_TEXT_LIMIT", 5):
            tag = _id3(3, (b"TIT2", b"\0Too long"))
            self.check_probe(tag + audio, ".mp3", reject=True)

    def test_rejects_nonfiles_and_unrecognized_formats_without_process(self):
        with self.assertRaises(UnsupportedAudio):
            probe(io.BytesIO(_wav()), ".wav")
        with patch("mpx.probe.subprocess.Popen", side_effect=AssertionError("external probe")):
            for suffix in (".wav", ".flac", ".m3u8", ".concat", ".unknown", ""):
                self.check_probe(b"#EXTM3U\nhttps://invalid.example/", suffix, reject=True)
            self.check_probe(_flac(), ".wav", reject=True)

    def test_ffprobe_safe_arguments_tags_and_unsupported_output(self):
        stream = dict(codec_type="audio", codec_name="aac", channels=2,
                      sample_rate="48000", tags={"artist": "B"})
        doc = {"streams": [stream], "format": {"duration": "2.5", "tags": {"ARTIST": "A"}}}
        with patch("mpx.probe._run", return_value=json.dumps(doc).encode()) as run:
            result = self.check_probe(b"synthetic", ".m4a")
            self.assertEqual(result["tags"]["artist"], ["A", "B"])
            self.assertEqual(result["duration"], 2.5)
            self.assertIsNone(result["bits"])
            args = run.call_args.args[2]
            for flag, value in (("-protocol_whitelist", "fd"), ("-i", "fd:"), ("-f", "mov"),
                                ("-enable_drefs", "0"), ("-use_absolute_path", "0")):
                self.assertEqual(args[args.index(flag) + 1], value)
        for bad in (b"invalid", b"{}", b'{"streams":[]}', b'{"streams":[null]}',
                    json.dumps(doc | {"format": {"duration": "NaN"}}).encode()):
            with patch("mpx.probe._run", return_value=bad):
                self.check_probe(b"synthetic", ".m4a", reject=True)

    def test_ffprobe_preserves_duplicate_json_keys(self):
        raw = (b'{"streams":[{"codec_type":"audio","codec_name":"vorbis","channels":1,'
               b'"sample_rate":"44100","tags":{"artist":"A","artist":"B","artist":"A"}}]}')
        with patch("mpx.probe._run", return_value=raw):
            result = self.check_probe(b"synthetic", ".ogg")
        self.assertEqual(result["tags"]["artist"], ["A", "B", "A"])

    def test_fallback_caps_and_reaps_subprocess(self):
        popen = subprocess.Popen
        for script in ("import time; time.sleep(10)",
                       "import sys; sys.stdout.buffer.write(bytes(1024 * 1024))"):
            children = []

            def child(_command, **kwargs):
                process = popen([sys.executable, "-ISB", "-c", script], **kwargs)
                children.append(process)
                return process

            with tempfile.TemporaryFile() as file, \
                    patch("mpx.probe.shutil.which", return_value=sys.executable), \
                    patch("mpx.probe.subprocess.Popen", side_effect=child):
                start = time.monotonic()
                with self.assertRaises(UnsupportedAudio):
                    reader._run(file, "ffprobe", [], 1024, start + 0.3)
                self.assertLess(time.monotonic() - start, 3)
                self.assertIsNotNone(children[0].returncode)

    @unittest.skipUnless(shutil.which("ffprobe"), "optional ffprobe unavailable")
    def test_actual_mp3_via_stdin_and_playlist_rejection(self):
        result = self.check_probe(_mp3(), ".mp3")
        self.assertEqual(result["tags"]["title"], ["A test"])
        self.assertEqual(result["sample_rate"], 44100)
        self.assertEqual(result["codec"], "mp3")
        if shutil.which("ffmpeg"):
            self.assertEqual(result["art"], PNG)
        self.check_probe(b"#EXTM3U\nhttps://invalid.example/media\n", ".mp3", reject=True)


if __name__ == "__main__":
    unittest.main()
