"""Offline artwork preparation sees synthetic bytes only."""
import hashlib
import io
import runpy
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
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


class DesktopPreviews(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tool = runpy.run_path(str(ROOT / "tools/preview.py"))

    def test_generation_binds_color_conversion(self):
        key, tier, data = "a" * 64, "grid", b"test"
        original = key.encode() + tier.encode() + data
        expected = hashlib.sha256(b"MPX-sRGB-1\0" + original).hexdigest().encode()
        self.assertEqual(self.tool["envelope"](key, tier, data), expected + data)

    def test_tagged_pixels_and_alpha(self):
        try:
            from PIL import Image, ImageCms
            srgb = ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes()
        except ImportError:
            self.skipTest("optional Pillow color management unavailable")

        def prepare(mode, color, profile=None):
            stream = io.BytesIO()
            image = Image.new(mode, (16, 16), color)
            image.save(stream, "PNG", icc_profile=profile)
            return list(self.tool["render"](stream.getvalue(), self.tool["TIERS"]))

        # Exchange two primary columns of a synthetic matrix profile.
        # Expected blue and red are swapped before the white matte is applied.
        self.assertEqual((srgb.count(b"rXYZ"), srgb.count(b"bXYZ")), (1, 1))
        swap = srgb.replace(b"rXYZ", b"temp").replace(b"bXYZ", b"rXYZ").replace(b"temp", b"bXYZ")
        color = (230, 90, 20)
        for profile, alpha, expected in ((None, 255, color), (srgb, 255, color),
                                         (swap, 255, color[::-1]), (swap, 128, (137, 172, 242)),
                                         (swap, 0, (255, 255, 255))):
            outputs = prepare("RGBA", color + (alpha,), profile)
            self.assertEqual([tier for tier, _ in outputs], ["tiny", "grid"])
            for _, data in outputs:
                with Image.open(io.BytesIO(data)) as result:
                    self.assertNotIn("icc_profile", result.info)
                    self.assertLessEqual(max(abs(a - b) for a, b in
                                             zip(result.getpixel((8, 8)), expected)), 5)
        for bad in (b"invalid", srgb[:-1], srgb + b"trailing",
                    ImageCms.ImageCmsProfile(ImageCms.createProfile("LAB")).tobytes()):
            with self.assertRaises(ValueError):
                prepare("RGB", color, bad)
        # Some Pillow builds defer the optional native library import.
        with mock.patch.object(ImageCms, "ImageCmsProfile", side_effect=ImportError):
            with self.assertRaises(ValueError):
                prepare("RGB", color, srgb)
            self.assertEqual(len(prepare("RGB", color)), 2)
