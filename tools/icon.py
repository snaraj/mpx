"""Rebuild the MPX wizard's pictures and color table from the files people edit.

python3 tools/icon.py           write everything again
python3 tools/icon.py --check   write nothing, fail if anything is out of date

People edit these files in docs/icon. See docs/icon.md.
  colors.tokens.json   every color once, and which part takes it
  wizard.txt           the small drawings, one letter for each pixel
  wizard-day.png       the detailed drawing at its true size, by day
  wizard-night.png     the same by night
"""
import argparse
import json
import re
import struct
import sys
import zlib
from pathlib import Path
from statistics import median

ROOT = Path(__file__).resolve().parents[1]
COLORS = "docs/icon/colors.tokens.json"
LETTERS = "docs/icon/wizard.txt"
PAGE = "docs/icon.md"
SWATCHES = "docs/icon/palette.svg"
TAB = "web/favicon.svg"
MENU = "web/icons.js"
SIX = "docs/icon/six.png"
TERMINAL = "src/wizard.rs"
ANDROID = "packaging/android/res/drawable"
VENDOR = "io.github.snaraj.mpx"
PAINTED = ("docs/icon/wizard-day.png", "docs/icon/wizard-night.png",
           "docs/icon/wizard-day.gif", "docs/icon/wizard-night.gif")
SKY = ("sky-top", "sky-upper", "sky", "sky-lower", "sky-bottom")
# The icons people choose from in Settings, and the look each one takes.
CHOICES = {"cobalt": "day", "night": "night", "silver": "silver", "graphite": "graphite",
           "amethyst": "amethyst", "ultraviolet": "ultraviolet"}
DITHER = ((0, 8, 2, 10), (12, 4, 14, 6), (3, 11, 1, 9), (15, 7, 13, 5))
TABLE = (("Sky, top", "sky-top"), ("Sky", "sky"), ("Sky, bottom", "sky-bottom"),
         ("Hat", "hat"), ("Hat, lit", "hat-lit"), ("Hat, in shade", "hat-shade"),
         ("Hat band", "band"), ("Hair and beard", "beard"), ("Moustache", "moustache"),
         ("Nose", "nose"), ("Pipe", "pipe"), ("Ember", "ember"), ("Quavers and smoke", "quaver"))
# The parts people must recognize, and the outline that sets some of them apart.
STAND_OUT = {"hat": None, "band": None, "beard": "beard-edge", "moustache": "beard-edge", "pipe": None, "quaver": None}


def brightness(color):
    """Relative luminance as WCAG 2.2 defines it, from 0 to 1."""
    r, g, b = linear(bytes.fromhex(color))
    return .2126 * r + .7152 * g + .0722 * b


def terminal_color(number):
    """One of the 240 colors that every 256-color terminal shows the same way."""
    if number > 231:
        return bytes([8 + 10 * (number - 232)] * 3)
    steps, number = (0, 95, 135, 175, 215, 255), number - 16
    return bytes((steps[number // 36], steps[number // 6 % 6], steps[number % 6]))


def difference(one, other):
    """How different two colors look in Oklab. Hue counts more than light, so
    that the closest color to a dark green is a green."""
    def oklab(color):
        r, g, b = linear(color)
        l, m, s = ((.4122 * r + .5363 * g + .0515 * b) ** (1 / 3), (.2119 * r + .6807 * g + .1074 * b) ** (1 / 3),
                   (.0883 * r + .2817 * g + .63 * b) ** (1 / 3))
        return .2105 * l + .7936 * m - .0041 * s, 1.978 * l - 2.4286 * m + .4506 * s, .0259 * l + .7828 * m - .8087 * s
    light, a, b = (p - q for p, q in zip(oklab(one), oklab(other)))
    return (light * light / 4 + a * a + b * b) ** .5


def linear(color):
    """Red, green and blue as amounts of light, from 0 to 1."""
    return [v / 12.92 if v <= .04045 else ((v + .055) / 1.055) ** 2.4 for v in (value / 255 for value in color)]


def read_colors(text):
    """Return the tidy file, every color by name, the parts of each look, and
    the numbers of the colors for terminals that have only 256."""
    try:
        tree = json.loads(text)
    except json.JSONDecodeError as error:
        raise ValueError(f"{COLORS}: {error}") from None
    palette = {f"{group}.{name}": color["$value"]["hex"].lower().removeprefix("#")
               for group, colors in tree["palette"].items() if group[0] != "$"
               for name, color in colors.items() if name[0] != "$"}
    names, last = {}, {}
    for name, color in palette.items():
        group, shade = name.split(".")
        if not re.fullmatch("[0-9a-f]{6}", color):
            raise ValueError(f"{name} needs a hex code such as #345cf0")
        if color in names:
            raise ValueError(f"{name} and {names[color]} are both #{color}. Keep one of them")
        if shade.isdigit() and brightness(color) < last.get(group, 0):
            raise ValueError(f"{name} is darker than the color before it. Keep each group from dark to light")
        names[color] = name
        last[group] = brightness(color)
    looks = {look: {part: token["$value"].removeprefix("{palette.").removesuffix("}")
                    for part, token in tree[look].items() if part[0] != "$"}
             for look in (*CHOICES.values(), "anywhere")}
    for look, parts in looks.items():
        for part, name in parts.items():
            if name not in palette:
                raise ValueError(f"{look} {part} uses {name}, which has no color")

    def fractions(match):
        # The standard also wants numbers from 0 to 1. People edit the hex code.
        parts = (f"{value / 255:.4f}".rstrip("0").rstrip(".") for value in bytes.fromhex(match[1]))
        return f'"components": [{", ".join(parts)}], "hex": "#{match[1].lower()}"'

    def closest(match):
        # These were picked by eye. Replace one only when it stopped fitting.
        color, number = bytes.fromhex(palette[match[2]]), int(match[3])
        if number < 16 or difference(color, terminal_color(number)) > .15:
            number = min(range(16, 256), key=lambda n: difference(color, terminal_color(n)))
        return match[1] + str(number)

    text, count = re.subn(r'"components": \[[^]]*\], "hex": "#?([0-9a-fA-F]{6})"', fractions, text)
    if count != len(palette):
        raise ValueError("Keep each color on one line, written like the others")
    text = re.sub(r'(\{palette\.([\w.-]+)\}", [^}]*"terminal": )(\d+)', closest, text)
    numbers = {part: token["$extensions"][VENDOR]["terminal"]
               for part, token in json.loads(text)["anywhere"].items() if part[0] != "$"}
    return text, palette, looks, numbers


def read_letters(text):
    """Return the part each letter stands for and the drawings by size."""
    text = re.sub(r"^#.*\n", "", text, flags=re.M)
    legend, *blocks = re.split(r"^(\d+)$", text, flags=re.M)
    words = legend.split()
    parts = dict(zip(words[::2], words[1::2]))
    drawings = {int(size): rows.split() for size, rows in zip(blocks[::2], blocks[1::2])}
    for size, rows in drawings.items():
        if [len(row) for row in rows] != [size] * size:
            raise ValueError(f"The drawing of {size} needs {size} rows of {size} letters")
        for letter in sorted(set("".join(rows)) - set(parts) - {"."}):
            raise ValueError(f"The drawing of {size} uses {letter}, which stands for nothing")
    return parts, drawings


def color_names(note, palette):
    """Name the colors in a picture. Its own note counts first, so that a color
    can be found and repainted after it changed in the color file."""
    names = {color: name for name, color in palette.items()}
    names.update((color, name) for name, color in re.findall(r"([\w.-]+)=([0-9a-f]{6})", note))
    return names


def named(color, names, palette, where):
    name = names.get(color)
    if name not in palette:
        raise ValueError(f"{where} is {name or '#' + color}, which is not in {COLORS}")
    return name


def read_png(data):
    """Return the rows of colors and the note of an 8-bit PNG from any editor."""
    chunks, at = {}, 8
    while at < len(data):
        size, kind = struct.unpack_from(">I4s", data, at)
        chunks[kind] = chunks.get(kind, b"") + data[at + 8:at + 8 + size]
        at += size + 12
    width, _, depth, kind, _, _, interlaced = struct.unpack(">IIBBBBB", chunks[b"IHDR"])
    step = {2: 3, 3: 1, 6: 4}.get(kind)
    if not step or depth != 8 or interlaced:
        raise ValueError("Save the picture as a plain 8-bit color PNG")
    raw, line, rows = zlib.decompress(chunks[b"IDAT"]), bytes(width * step), []
    table = [chunks.get(b"PLTE", b"")[i:i + 3].hex() for i in range(0, 768, 3)]
    for start in range(0, len(raw), width * step + 1):
        above, line = line, bytearray(raw[start + 1:start + 1 + width * step])
        for i, value in enumerate(line):
            up, left, corner = above[i], *((line[i - step], above[i - step]) if i >= step else (0, 0))
            near = min((left, up, corner), key=lambda v: abs(left + up - corner - v))
            line[i] = value + (0, left, up, (left + up) // 2, near)[raw[start]] & 255
        rows.append([table[i] for i in line] if step == 1
                    else [line[i:i + 3].hex() for i in range(0, len(line), step)])
    return rows, chunks.get(b"tEXt", b"").decode("latin-1")


def write_png(width, rows, colors, clear=b"", note=b""):
    """A picture with a list of colors. Each row is a filter byte and the number of each pixel's color."""
    size = struct.pack(">IIBBBBB", width, len(rows), 8, 3, 0, 0, 0)
    chunks = ((b"IHDR", size), (b"tEXt", note), (b"PLTE", bytes.fromhex("".join(colors))), (b"tRNS", clear),
              (b"IDAT", zlib.compress(b"".join(rows), 9)), (b"IEND", b""))
    return b"\x89PNG\r\n\x1a\n" + b"".join(struct.pack(">I", len(body)) + kind + body
                                           + struct.pack(">I", zlib.crc32(kind + body))
                                           for kind, body in chunks if body or kind == b"IEND")


def paint_png(data, palette):
    """Return the detailed drawing in today's colors and the names it uses."""
    rows, note = read_png(data)
    if (len(rows[0]), len(rows)) != (128, 128):
        raise ValueError("Save it at its true size, 128 by 128 pixels")
    names = color_names(note, palette)
    rows = [[named(color, names, palette, f"The pixel at {x}, {y}") for x, color in enumerate(row)]
            for y, row in enumerate(rows)]
    used = [name for name in palette if any(name in row for row in rows)]
    fresh = " ".join(f"{name}={palette[name]}" for name in used)
    if note == f"Colors\0{fresh}":
        return data, used

    return write_png(len(rows[0]), [b"\0" + bytes(map(used.index, row)) for row in rows],
                     [palette[name] for name in used], note=b"Colors\0" + fresh.encode()), used


def paint_gif(data, palette):
    """Do the same for a moving picture. Only its color list changes, never a frame."""
    if data[:6] != b"GIF89a" or data[10] < 128:
        raise ValueError("Save it as a GIF with one list of colors")
    end = 13 + 3 * (2 << (data[10] & 7))
    frames, note = data[end:], b""
    if frames[:2] == b"!\xfe":
        at = 2
        while frames[at]:
            note += frames[at + 1:at + 1 + frames[at]]
            at += frames[at] + 1
        frames = frames[at + 1:]
    clear = frames[frames.index(b"!\xf9\x04") + 6]
    names = color_names(note.decode("latin-1"), palette)
    table = [data[i:i + 3].hex() for i in range(13, end, 3)]
    used = [named(color, names, palette, f"Color {number}")
            for number, color in enumerate(table) if number != clear]
    colors = [palette[name] for name in used]
    colors.insert(clear, table[clear])
    fresh = " ".join(f"{name}={palette[name]}" for name in dict.fromkeys(used)).encode()
    blocks = b"".join(bytes([len(fresh[i:i + 255])]) + fresh[i:i + 255] for i in range(0, len(fresh), 255))
    return data[:13] + bytes.fromhex("".join(colors)) + b"!\xfe" + blocks + b"\0" + frames, used


def tab_icon(rows, parts, look, palette):
    """The smallest drawing as shapes with sharp edges, one for each letter."""
    shapes = []
    for letter in dict.fromkeys("".join(rows).replace(".", "")):
        runs = "".join(f"M{run.start()} {y}h{len(run[0])}v1h-{len(run[0])}z"
                       for y, row in enumerate(rows) for run in re.finditer(letter + "+", row))
        shapes.append(f'<path fill="#{palette[look[parts[letter]]]}" d="{runs}"/>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {len(rows)} {len(rows)}" '
            f'shape-rendering="crispEdges">{"".join(shapes)}</svg>\n')


def android(rows, parts, looks, palette):
    """His Android icon in layers. A launcher cuts them to its own shape and shows about 40 of the
    60 pixels. He stands where even a round one shows him whole."""
    inks = dict(zip("54321", SKY)) | parts
    colors = {letter: palette[looks["day"][part]] for letter, part in inks.items()}
    heaven = ["".join(sky(x - 10, y - 10, 40) for x in range(60)) for y in range(60)]
    wizard = ["." * 60] * 15 + ["." * 12 + row for row in rows]
    note = '<?xml version="1.0" encoding="utf-8"?>\n<!-- tools/icon.py writes this file. -->\n'
    names = 'xmlns:android="http://schemas.android.com/apk/res/android"'

    def layer(rows, fill, under):
        """One shape for each color, dark to light."""
        fills, shapes = {}, []
        for letter in sorted(set("".join(rows)) - {"."}, key=lambda letter: (brightness(colors[letter]), letter)):
            fills[fill(letter)] = fills.get(fill(letter), "") + letter
        for number, color in enumerate(fills):
            # A color also lies under the lighter ones. Otherwise thin gaps show between the pixels.
            inside = "".join(list(fills.values())[number:]) if under else fills[color]
            runs = "".join(f"M{run.start()},{y}h{len(run[0])}v1h-{len(run[0])}z"
                           for y, row in enumerate(rows) for run in re.finditer(f"[{inside}]+", row))
            shapes.append(f'    <path {color} android:pathData="{runs}" />\n')
        return (f'{note}<vector {names}\n    android:width="108dp" android:height="108dp"\n'
                f'    android:viewportWidth="60" android:viewportHeight="60">\n{"".join(shapes)}</vector>\n')

    def solid(letter):
        return f'android:fillColor="#{colors[letter]}"'

    def tint(letter):
        """For themed icons the system picks the color and takes only how solid each part is."""
        gray = brightness(palette[looks["graphite"][parts[letter]]]) ** .5
        return f'android:fillColor="#ffffff" android:fillAlpha="{max(.35, gray):.2f}"'

    layers = (("background", "icon_sky"), ("foreground", "icon_wizard"), ("monochrome", "icon_mono"))
    icon = "".join(f'    <{layer} android:drawable="@drawable/{name}" />\n' for layer, name in layers)
    return {"icon": f"{note}<adaptive-icon {names}>\n{icon}</adaptive-icon>\n", "icon_sky": layer(heaven, solid, True),
            "icon_wizard": layer(wizard, solid, True), "icon_mono": layer(wizard, tint, False)}


def terminal(rows, parts, look, palette, numbers):
    """The drawing that `mpx --help` prints, and its colors."""
    inks = [f"    (b'{letter}', 0x{palette[look[parts[letter]]]}, {numbers[parts[letter]]}),"
            for letter in sorted(set("".join(rows)) - {"."})]
    return "\n".join([f"const DRAWING: [&str; {len(rows)}] = [", *(f'    "{row}",' for row in rows), "];",
                      "/// Each letter in full color, and the closest color older terminals have.",
                      f"const INKS: [(u8, u32, u8); {len(inks)}] = [", *inks, "];"])


def sky(x, y, size):
    """The tone of the sky at a pixel, from 5 at the top right to 1 at the bottom left.
    Bigger pictures get a thin dithered edge between two tones."""
    way = (.82 * y + .3 * (size - 1 - x)) / (1.12 * (size - 1)) * 4.6 - .1
    tone = int(max(0, way))
    edge = .75 if size < 32 else .625 + (DITHER[y % 4][x % 4] + .5) / 64
    return "54321"[min(4, tone + (way - tone > edge))]


def tile(rows, size):
    """A drawing in the middle of its sky, the way app icons have it."""
    edge = (size - len(rows)) // 2
    wide = ["." * size] * edge + ["." * edge + row + "." * edge for row in rows] + ["." * size] * edge
    return ["".join(sky(x, y, size) if letter == "." else letter for x, letter in enumerate(row))
            for y, row in enumerate(wide)]


def menu(parts, drawings, looks, palette):
    """What Settings needs to draw the six icons."""
    inks = dict(zip("54321", SKY)) | parts
    small = tile(drawings[16], 16)
    small = [".." + small[0][2:-2] + "..", "." + small[1][1:-1] + ".", *small[2:-2],
             "." + small[-2][1:-1] + ".", ".." + small[-1][2:-2] + ".."]
    colors = [f"{choice}:'{' '.join(palette[looks[look][part]] for part in inks.values())}'"
              for choice, look in CHOICES.items()]
    return "\n".join([f"const letters='{''.join(inks)}';", "const colors={", ",\n".join(colors), "};", "const tile=`",
                      *tile(drawings[32], 36), "`;", "const tab=`", *small, "`;"])


def six(parts, drawings, looks, palette):
    """The six icons side by side, for the page about him."""
    inks = dict(zip("54321", SKY)) | parts
    used = ["", *dict.fromkeys(looks[look][part] for look in CHOICES.values() for part in inks.values())]
    rows = []
    for y, row in enumerate(tile(drawings[32], 36)):
        near = min(y, 35 - y)
        cut = (5, 3, 2, 1, 1)[near] if near < 5 else 0
        line = []
        for look in CHOICES.values():
            line += [0] * 6 if line else []
            line += [0] * cut + [used.index(looks[look][inks[letter]]) for letter in row[cut:36 - cut]] + [0] * cut
        rows += [b"\0" + bytes(number for number in line for _ in range(6))] * 6
    return write_png(len(rows[0]) - 1, rows, [palette.get(name, "000000") for name in used], b"\0")


def swatches(palette):
    """Every color as a square in one picture. A link can ask for one by name."""
    rows, squares = {}, []
    for name, color in palette.items():
        row = rows.setdefault(name.split(".")[0], [])
        x, y = 16 * len(row), 16 * (len(rows) - 1)
        row.append(name)
        squares.append(f'<view id="{name.replace(".", "-")}" viewBox="{x} {y} 16 16"/>'
                       f'<rect x="{x + .5}" y="{y + .5}" width="15" height="15" rx="3" fill="#{color}" '
                       'stroke="#808080" stroke-opacity=".5"/>')
    size = f"{16 * max(map(len, rows.values()))} {16 * len(rows)}"
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 {size}">\n'
            + "\n".join(squares) + "\n</svg>\n")


def contrast(one, other):
    """The contrast ratio of WCAG 2.2, from 1 to 21."""
    dark, bright = sorted((brightness(one), brightness(other)))
    return (bright + .05) / (dark + .05)


def behind(x, y, size):
    """The tone of the sky at a pixel. It runs from the top right to the bottom left."""
    way = (.82 * y + .3 * (size - 1 - x)) / (1.12 * (size - 1)) * 4.6 - .1
    return SKY[min(4, int(way + .25))]


def table(text, palette, looks, parts, drawings):
    """The color table of docs/icon.md, with every shade and the contrasts folded below."""
    def show(name):
        # On GitHub only kbd keeps a square and its code on one line.
        square = f'<img src="icon/palette.svg#{name.replace(".", "-")}" alt="{name}" align="absmiddle">'
        return f"<kbd>{square}&nbsp;#{palette[name].upper()}</kbd>"

    letters, size = {part: letter for letter, part in parts.items()}, max(drawings)
    out = ["| Part | Day | Night |", "|---|---|---|"]
    out += [f"| {label} | {show(looks['day'][part])} | {show(looks['night'][part])} |" for label, part in TABLE]
    single = list(CHOICES)[2:]
    out += ["", "<details>", "<summary>The four icons in one color</summary>", "",
            " | ".join(["| Part", *(name.capitalize() for name in single)]) + " |", "|---" * 5 + "|"]
    out += [" | ".join([f"| {label}", *(show(looks[CHOICES[name]][part]) for name in single)]) + " |"
            for label, part in TABLE]
    out += ["", "</details>", "", "<details>", f"<summary>All {len(palette)} colors from dark to light, and their contrast</summary>",
            "", "| Used for | Colors |", "|---|---|"]
    for group, colors in json.loads(text)["palette"].items():
        if group[0] != "$":
            shades = " ".join(show(name) for name in palette if name.split(".")[0] == group)
            out.append(f"| {colors['$description']} | {shades} |")
    out += ["", "Contrast with the sky right behind each part, or with its own outline where that is stronger.",
            "WCAG 2.2 asks for 3 in graphics that people must recognize, and exempts logos.",
            "", " | ".join(["| Part | Day | Night", *(name.capitalize() for name in single)]) + " |", "|---" * 7 + "|"]
    for label, part in TABLE:
        if part in STAND_OUT:
            spots = [(x, y) for y, row in enumerate(drawings[size]) for x, letter in enumerate(row)
                     if letter == letters[part]]
            ratios = [max(median(contrast(palette[look[part]], palette[look[behind(x, y, size)]]) for x, y in spots),
                          contrast(palette[look[part]], palette[look[STAND_OUT[part] or part]]))
                      for look in map(looks.get, CHOICES.values())]
            out.append(" | ".join([f"| {label}", *(f"{ratio:.1f}" for ratio in ratios)]) + " |")
    return "\n".join([*out, "", "</details>"])


def between(text, first, last, new):
    """Replace what stands between two marks."""
    if text.count(first) != 1 or text.count(last) != 1:
        raise ValueError(f"Expected one {first!r} and one {last!r}")
    return text[:text.index(first) + len(first)] + new + text[text.index(last):]


def build(root=ROOT):
    """Return every file this script looks after, the way it should be."""
    text, palette, looks, numbers = read_colors((root / COLORS).read_text(encoding="utf-8"))
    parts, drawings = read_letters((root / LETTERS).read_text(encoding="utf-8"))
    for look, own in looks.items():
        if set(own) != set(parts.values()) | (set() if look == "anywhere" else set(SKY)):
            raise ValueError(f"The parts of {look} in {COLORS} differ from the ones in {LETTERS}")
    files, used = {COLORS: text.encode()}, {name for look in looks.values() for name in look.values()}
    for name in PAINTED:
        try:
            paint = paint_png if name.endswith(".png") else paint_gif
            files[name], colors = paint((root / name).read_bytes(), palette)
        except (ValueError, LookupError, struct.error, zlib.error) as error:
            raise ValueError(f"{name}: {error}") from error
        used.update(colors)
    if set(palette) - used:
        raise ValueError(f"Nothing uses {', '.join(sorted(set(palette) - used))}. Remove it from {COLORS}")
    anywhere = looks["anywhere"]
    files[SWATCHES] = swatches(palette).encode()
    files[TAB] = tab_icon(drawings[min(drawings)], parts, anywhere, palette).encode()
    files[SIX] = six(parts, drawings, looks, palette)
    for name, data in android(drawings[32], parts, looks, palette).items():
        files[f"{ANDROID}/{name}.xml"] = data.encode()
    files[MENU] = between((root / MENU).read_text(encoding="utf-8"), "// tools/icon.py writes this part.\n",
                          "\n// End of that part.", menu(parts, drawings, looks, palette)).encode()
    files[PAGE] = between((root / PAGE).read_text(encoding="utf-8"), "<!-- tools/icon.py writes this table -->\n",
                          "\n<!-- end of the table -->", table(text, palette, looks, parts, drawings)).encode()
    files[TERMINAL] = between((root / TERMINAL).read_text(encoding="utf-8"), "// tools/icon.py writes this part.\n",
                              "\n// End of that part.",
                              terminal(drawings[24], parts, anywhere, palette, numbers)).encode()
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="write nothing, fail if anything is out of date")
    check = parser.parse_args().check
    try:
        files = build()
    except ValueError as error:
        sys.exit(str(error))
    stale = [name for name, data in files.items() if not (ROOT / name).is_file() or (ROOT / name).read_bytes() != data]
    if check and stale:
        sys.exit(f"Out of date: {', '.join(stale)}. Run python3 tools/icon.py")
    for name in stale:
        (ROOT / name).write_bytes(files[name])
        print("Wrote", name)
    if not stale:
        print(f"All {len(files)} icon files match")
    elif any(name in PAINTED for name in stale):
        print("Not changed: web/wizard.png and the Mac app's icons. They need a new build, see", PAGE)


if __name__ == "__main__":
    main()
