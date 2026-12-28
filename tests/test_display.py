"""The offline macOS raster boundary sees synthetic bytes only."""
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib

ROOT = Path(__file__).resolve().parents[1]


def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))


def image(w=2, h=2, extra=b""):
    # Exact red, green, blue, black in row-major order
    header = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    pixels = bytes.fromhex("00 ff0000 00ff00 00 0000ff 000000")
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + extra
            + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


@unittest.skipUnless(sys.platform == "darwin", "macOS ImageIO only")
class Display(unittest.TestCase):
    def test_platform_raster(self):
        with tempfile.TemporaryDirectory() as temp:
            helper = Path(temp, "raster")
            subprocess.run(["swiftc", "-O", str(ROOT / "tools/display.swift"), "-o", str(helper)],
                           check=True, timeout=90)

            def read(data, success=False):
                result = subprocess.run([str(helper)], input=data, capture_output=True, timeout=10)
                self.assertEqual(result.returncode, 0 if success else 1)
                if not success:
                    self.assertFalse(result.stdout)
                return result.stdout

            raw = read(image(extra=chunk(b"tEXt", b"Title\0PRIVATE")), True)
            self.assertEqual(raw, bytes.fromhex("0002 0002 ff0000 00ff00 0000ff 000000"))
            scaled = read((ROOT / "web/wizard.png").read_bytes(), True)
            w, h = struct.unpack(">HH", scaled[:4])
            self.assertTrue(1 <= min(w, h) <= max(w, h) <= 128)
            self.assertEqual(len(scaled), 4 + w * h * 3)
            for bad in (b"", image()[:-1], image() + b"x", image()[:-4] + bytes(4),
                        image(4097), image(4096, 4096), bytes((2 << 20) + 1),
                        image(extra=chunk(b"acTL", bytes(8))), b"\xff\xd8\xff\xd9"):
                read(bad)
