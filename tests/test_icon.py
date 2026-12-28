"""Keep the wizard's pictures, color table and page in step with their sources."""
from functools import cache
import json
import math
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ET
import zlib

from tools import icon


def saved_by_an_editor(rows):
    """Write RGB pixels with every PNG filter in turn, the way image editors do."""
    body, above = bytearray(), bytes(3 * len(rows[0]))
    for y, row in enumerate(rows):
        line = bytes.fromhex("".join(row))
        body.append(y % 5)
        for i, value in enumerate(line):
            left, corner = (line[i - 3], above[i - 3]) if i > 2 else (0, 0)
            up, guess = above[i], left + above[i] - corner
            near = min((left, up, corner), key=lambda v: abs(guess - v))
            body.append(value - (0, left, up, (left + up) // 2, near)[y % 5] & 255)
        above = line
    chunks = ((b"IHDR", struct.pack(">IIBBBBB", len(rows[0]), len(rows), 8, 2, 0, 0, 0)),
              (b"tEXt", b"Software\0Some editor"), (b"IDAT", zlib.compress(bytes(body))), (b"IEND", b""))
    return b"\x89PNG\r\n\x1a\n" + b"".join(struct.pack(">I", len(data)) + kind + data
                                           + struct.pack(">I", zlib.crc32(kind + data)) for kind, data in chunks)


class Icon(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.files = icon.build()
        cls.day = icon.PAINTED[0]
        _, cls.palette, cls.looks, _ = icon.read_colors(cls.files[icon.COLORS].decode())

    def changed(self, change):
        """Build everything in a copy where one source was changed."""
        with tempfile.TemporaryDirectory(prefix="mpx-icon-") as folder:
            for name in (*self.files, icon.LETTERS):
                (Path(folder) / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(icon.ROOT / name, Path(folder) / name)
            change(Path(folder))
            return icon.build(Path(folder))

    def test_every_file_matches_its_source(self):
        for name, data in self.files.items():
            self.assertEqual((icon.ROOT / name).read_bytes(), data, f"{name} is out of date. Run python3 tools/icon.py")
        subprocess.run([sys.executable, "-IB", icon.ROOT / "tools/icon.py", "--check"], check=True, capture_output=True)

    def test_every_color_is_needed(self):
        def without(name):
            def change(root):
                tree = json.loads((root / icon.COLORS).read_text())
                group, color = name.split(".")
                del tree["palette"][group][color]
                (root / icon.COLORS).write_text(json.dumps(tree))
            return change
        with patch.object(icon, "read_png", cache(icon.read_png)):
            for name in self.palette:
                with self.subTest(name), self.assertRaisesRegex(ValueError, re.escape(name) + r"\b"):
                    self.changed(without(name))

    def test_a_new_color_reaches_every_picture(self):
        # The opposite of each color, the other way round so that they still go from dark to light.
        hat = [name for name in self.palette if name.startswith("hat.") and name[-1].isdigit()]
        new = {name: f"{0xffffff ^ int(self.palette[other], 16):06x}" for name, other in zip(hat, reversed(hat))}

        def change(root):
            text = (root / icon.COLORS).read_text()
            for name, color in new.items():
                text = text.replace(f'"#{self.palette[name]}"', f'"#{color}"')
            (root / icon.COLORS).write_text(text)
        files = self.changed(change)
        before, after = (icon.read_png(data)[0] for data in (self.files[self.day], files[self.day]))
        names = {color: name for name, color in self.palette.items()}
        for old, now in zip(sum(before, []), sum(after, [])):
            self.assertEqual(now, new.get(names[old], old))
        moving = icon.PAINTED[2]
        start = self.files[moving].index(b"!\xf9\x04")
        self.assertEqual(files[moving][start:], self.files[moving][start:], "No frame may change")
        color = new[self.looks["anywhere"]["hat"]].encode()
        for name in (icon.TAB, icon.TERMINAL, icon.SWATCHES, icon.PAGE, icon.COLORS):
            self.assertIn(color, files[name].lower(), name)
        number = [int(re.search(rb"0x(\w+), (\d+)", each[icon.TERMINAL][each[icon.TERMINAL].index(b"(b'H'"):])[2])
                  for each in (self.files, files)]
        self.assertNotEqual(*number, "Terminals with 256 colors need a new number too")

    def test_a_drawing_from_any_editor(self):
        rows, _ = icon.read_png(self.files[self.day])
        self.assertEqual(icon.read_png(saved_by_an_editor(rows))[0], rows)
        rows[5][7] = self.palette["ember.1"]
        data, used = icon.paint_png(saved_by_an_editor(rows), self.palette)
        self.assertEqual(icon.read_png(data)[0], rows)
        self.assertIn("ember.1", used)
        rows[5][7] = "123456"
        for wrong, message in ((rows, "7, 5 is #123456"), (rows[1:], "128 by 128")):
            with self.assertRaisesRegex(ValueError, message):
                icon.paint_png(saved_by_an_editor(wrong), self.palette)

    def test_the_small_drawings(self):
        text = (icon.ROOT / icon.LETTERS).read_text()
        row = icon.read_letters(text)[1][16][0]
        for new, message in ((row[1:], "16 rows of 16"), ("?" + row[1:], r"uses \?")):
            with self.assertRaisesRegex(ValueError, message):
                icon.read_letters(text.replace(f"\n{row}\n", f"\n{new}\n"))

    def test_first_picker_launches_and_restores_the_icon_before_going_modal(self):
        # This is an order check on the two native entry paths. It runs on
        # every host without starting a GUI or requesting Accessibility access.
        mac = icon.ROOT / "src/mac"
        chooser = (mac / "choose.rs").read_text()
        folder = chooser.split("fn folder()", 1)[1].split("fn unavailable()", 1)[0]
        steps = re.findall(r'c"(finishLaunching|activateIgnoringOtherApps:|openPanel|runModal)"'
                           r'|super::native::(restore_icon)\(\)', re.sub(r"//.*", "", folder))
        self.assertEqual([selector or call for selector, call in steps],
                         ["finishLaunching", "restore_icon", "activateIgnoringOtherApps:", "openPanel", "runModal"])
        self.assertLess(folder.index("return Ok(Some(dir))"), folder.index('c"finishLaunching"'))
        self.assertLess(folder.index("pthread_main_np()"), folder.index('c"finishLaunching"'))
        player = (mac / "native.rs").read_text()
        self.assertRegex(player, r'fn launched\([^)]*\)\s*\{\s*restore_icon\(\);')
        self.assertRegex(player, r'c"applicationDidFinishLaunching:",\s*launched as')
        self.assertRegex(player, r'fn restore_icon\(\)\s*\{\s*let name = chosen_icon\(\);'
                                 r'\s*if name != ICONS\[0\] \{\s*show_icon\(name\);')

    def test_every_place_offers_the_same_six_icons(self):
        choices = list(icon.CHOICES)
        page = re.search(r"export const icons=\{(.*?)\};", (icon.ROOT / icon.MENU).read_text(), re.S)[1]
        self.assertEqual(re.findall(r"(\w+):'", page), choices)
        native = re.search(r"const ICONS: .*? = \[(.*?)\];", (icon.ROOT / "src/mac/native.rs").read_text())[1]
        self.assertEqual(re.findall(r'"(\w+)"', native), choices)
        pictures = {f"icon-{choice}.webp" for choice in choices[1:]}
        bundle = (icon.ROOT / "tools/distribute.py").read_text()
        self.assertEqual(set(re.findall(r'"Contents/Resources/(icon-[^"]+)"', bundle)), pictures)
        folder = icon.ROOT / "packaging/macos"
        self.assertEqual({path.name for path in folder.glob("icon-*")}, pictures)
        for name in pictures:
            data = (folder / name).read_bytes()
            self.assertEqual((data[:4], data[8:16], data[20]), (b"RIFF", b"WEBPVP8L", 0x2f), name)
            size = int.from_bytes(data[21:25], "little")
            self.assertEqual((1 + (size & 0x3fff), 1 + (size >> 14 & 0x3fff)), (256, 256), name)

    def test_parts_stay_apart_in_every_icon(self):
        # A plain tint of the icon lost the face in the beard and the hat in the sky.
        parts, drawings = icon.read_letters((icon.ROOT / icon.LETTERS).read_text())
        groups = {part: part.split("-")[0] for part in parts.values()}
        pairs = {("hat", "sky"): 2, ("quaver", "sky"): 3, ("pipe", "sky"): 2, ("beard", "hat"): 2.5,
                 ("moustache", "nose"): 2, ("band", "hat"): 1.4}
        for choice, look in icon.CHOICES.items():
            colors = {letter: self.palette[self.looks[look][part]]
                      for letter, part in (dict(zip("54321", icon.SKY)) | parts).items()}
            for size in (16, 32):
                rows, found = icon.tile(drawings[size], size), {}
                for y, row in enumerate(rows):
                    for x, letter in enumerate(row):
                        for other in (row[x + 1:x + 2], rows[y + 1][x] if y + 1 < size else ""):
                            pair = tuple(sorted({groups.get(parts.get(one), "sky") for one in (letter, other)}))
                            if other and pair in pairs:
                                found.setdefault(pair, []).append(icon.contrast(colors[letter], colors[other]))
                for pair, least in pairs.items():
                    if pair in found:
                        with self.subTest(icon=choice, size=size, parts=pair):
                            self.assertGreaterEqual(icon.median(found[pair]), least)

    def test_android_shows_him_whole(self):
        # A launcher may cut away everything outside a circle of 66 of the 108 units.
        name = "{http://schemas.android.com/apk/res/android}"
        parts, drawings = icon.read_letters((icon.ROOT / icon.LETTERS).read_text())
        day = {f"#{self.palette[color]}" for part, color in self.looks["day"].items()
               if part in {parts[letter] for letter in set("".join(drawings[32])) - {"."}}}

        def shapes(layer):
            for path in ET.fromstring(self.files[f"{icon.ANDROID}/{layer}.xml"]):
                yield path.get(name + "fillColor"), {(int(x) + i, int(y)) for x, y, width in re.findall(
                    r"M(\d+),(\d+)h(\d+)v1", path.get(name + "pathData")) for i in range(int(width))}

        him = list(shapes("icon_wizard"))
        self.assertEqual({color for color, _ in him}, day)
        self.assertEqual(len(him[0][1]), len("".join(drawings[32]).replace(".", "")))
        for x, y in him[0][1]:
            for corner in ((x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)):
                self.assertLessEqual(math.dist(corner, (30, 30)), 60 * 33 / 108)
        self.assertEqual(set().union(*(cells for _, cells in shapes("icon_mono"))), him[0][1])
        self.assertEqual(len(next(shapes("icon_sky"))[1]), 60 * 60)

    def test_every_square_exists(self):
        squares = set(re.findall(r'<view id="([\w-]+)"', self.files[icon.SWATCHES].decode()))
        self.assertEqual(set(re.findall(r"palette\.svg#([\w-]+)", self.files[icon.PAGE].decode())), squares)


if __name__ == "__main__":
    unittest.main()
