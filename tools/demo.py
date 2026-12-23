#!/usr/bin/env python3
"""Compose the Weft Editions demo collection. All sound and imagery are generated.

Run: python3 tools/demo.py TARGET_EMPTY_OR_NEW_DIRECTORY
Requires FFmpeg (including libmp3lame), ImageMagick 7 and local system fonts.
"""
import argparse
from array import array
from dataclasses import dataclass
from functools import lru_cache
from math import cos, exp, pi, sin, sqrt, tau
from pathlib import Path
import random
import shutil
import subprocess
import sys


@dataclass(frozen=True)
class Score:
    title: str
    format: str
    bpm: int
    key: int                 # MIDI tonic for the melody
    changes: str
    melody: str              # one bar per word, '-' is space, a = degree 10
    voice: str
    groove: str
    pattern: str             # chord tone indices for the sequencer
    swing: float = 0.0


@dataclass(frozen=True)
class Release:
    catalog: str
    artist: str
    album: str
    date: str
    edition: str
    genre: str
    design: str
    tracks: tuple

    @property
    def folder(self):
        return f"{self.catalog} - {self.artist} - {self.album} ({self.edition})"


THEME = "5--3-2-- 3-5--6-5 2--1-2-3 5---3--- 8--7-5-3 6-5--3-2 2--3-5-2 1-------"
RELEASES = (
    Release("WFT-001", "Iona Lume", "Soft Meridian", "2021-04-16", "Day Edition",
            "Ambient", "day", (
        Score("Light Between Islands", "cd", 84, 62, "4 1 6 5 4 6 2 1", THEME,
              "tine", "tide", "0--2-1--", .035),
        Score("Low Sun Choir", "cd", 74, 60, "6 4 1 3 4 2 5 6",
              "--3-5--6 8---6-5- 3-2-1--- 2---3--- 6-8-9--a 9---8-6- 5--3-2-- 3---6---",
              "reed", "air", "--2---3-"),
    )),
    Release("WFT-001R", "Iona Lume", "Soft Meridian", "2025-10-03", "Night Edition",
            "Ambient", "night", (
        Score("Light Between Islands", "hi", 78, 62, "6 4 2 1 4 2 5 1", THEME,
              "glass", "air", "-10--2-1"),
    )),
    Release("WFT-002", "Kivo Mesh", "Phase Cut", "2022-06-24", "First Press",
            "Electronica", "phase", (
        Score("Tilt Index", "cd", 116, 60, "6 6 4 2 6 1 5 6",
              "3--6-5-- -3-2--1- 1--3--6- -5-4-2-- 3--6-5-3 -8-7--5- 2--5-7-5 6---3---",
              "pluck", "motor", "012-3-12", .045),
        Score("Sidechain Bloom", "cd", 105, 63, "2 4 6 5 2 3 4 5",
              "-4-6--8- -6-5-4-- 3-5-6-8- 7---5-3- -4-6--8- a--9-7-5 6-5-4-3- 2---5---",
              "reed", "skip", "-2-1-3-0", .085),
    )),
    Release("WFT-003", "Orris Vale", "Petal Logic", "2023-03-17", "Studio Edition",
            "Ambient", "petal", (
        Score("A Trace of Lilac", "wav", 82, 65, "1 3 6 4 2 3 4 1",
              "3--5--2--3-- 7-----5--3-- 6--8--a--9-- 8-----6----- 4--6--8--6-- 5--3--2--3-- 6--5--3--2-- 1-----------",
              "glass", "waltz", "0-1-2-3-2-1-"),
    )),
    Release("WFT-004", "Kite Service", "Relay", "2024-08-09", "Radio Edition",
            "Downtempo", "relay", (
        Score("Last Tram East", "mp3", 96, 61, "4 3 6 1 4 2 3 6",
              "-8-6--5- 7-5--3-- -3-6--8- 5---3-2- -8-6--5- 4-6--4-- 3--2-3-5 6---3---",
              "tine", "break", "0---21-3", .09),
    )),
    Release("WFT-005", "Rue Serein", "After Snow", "2025-01-10", "Winter Edition",
            "Ambient", "snow", (
        Score("The Quiet Mile", "studio", 72, 59, "1 5 6 4 3 2 5 1",
              "----3-5- 2---7--- 6--5-3-- 1------- --3-5--7 6---4-3- 2--3-2-- 1-------",
              "felt", "air", "0----2--"),
    )),
)

# Rate, depth (0 for lossy), extension. Every oscillator runs at the delivery rate.
FORMATS = {"cd": (44100, 16, "flac"), "hi": (96000, 24, "flac"),
           "studio": (48000, 24, "flac"), "wav": (48000, 24, "wav"),
           "mp3": (44100, 0, "mp3")}
# Close upper voicings over independent bass roots, expressed in scale degrees.
VOICINGS = {"1": (1, 3, 5, 7), "2": (2, 4, 6, 8), "3": (3, 5, 7, 9),
            "4": (1, 3, 4, 6), "5": (2, 5, 6, 9), "6": (1, 3, 5, 6)}
SCALE = (0, 2, 4, 5, 7, 9, 11)
# Sixteenth-note grid. A digit is velocity, and '-' leaves the step open.
BEATS = {
    "tide":  ("8---------5-----", "--------5-------", "----3-------3-2-"),
    "waltz": ("7-----------5---", "----4-------4---", "--2---3---2---3-"),
    "motor": ("9---8---9---8---", "----7-------7---", "--6---5---6---53"),
    "skip":  ("9-----6---8-----", "----7-------8---", "3-6--24-3-6--245"),
    "break": ("9------6--8---5-", "----8-------8---", "5-3-6-3-5-236-3-"),
}


def percussion(kind, rate):
    rng = random.Random(730)
    last = 0.
    for n in range(round(rate * {"kick": .44, "rim": .21, "hat": .109}[kind])):
        t = n / rate
        if kind == "kick":
            # Pitch settles into a pitched sub after the initial strike.
            yield sin(tau * (51*t + 3.7*(1-exp(-43*t)))) * (1-exp(-900*t)) * exp(-12*t)
        else:
            noise = rng.uniform(-1, 1)
            high = noise - last
            last = noise
            if kind == "rim":
                yield (sin(tau*190*t)*.52 + noise*.56 + high*.17) * exp(-28*t)
            else:
                yield (high + .24*sin(38400*t)) * exp(-62*t)


def oscillator(kind, midi, rate, length):
    """FM tines, detuned strings and slowly changing harmonic spectra."""
    step = tau * 440 * 2 ** ((midi-69)/12) / rate
    attack, decay, release = {
        "pad": (.32, .22, .75), "reed": (.068, .69, .35), "bass": (.012, .55, .085),
        "pulse": (.008, .98, .08), "shimmer": (.37, .65, .8),
        "felt": (.009, 1.6, .45), "tine": (.006, 1.95, .37),
        "glass": (.007, 1.4, .56), "pluck": (.003, 4., .19),
    }[kind]
    size = round(rate * (length+release))
    # Exponential decay and a smooth key release, including on short notes.
    gain = 1.
    fall = exp(-decay/rate)
    rise = 1/(rate*attack)
    tail = 1/(rate*release)
    for i in range(size):
        x = step*i
        if kind == "pad":
            v = .48*sin(x) + .30*sin(1.003*x) + .22*sin(.998*x) + .13*sin(2*x)
        elif kind == "bass":
            v = sin(x) + .26*gain*sin(2*x) + .11*sin(3*x)
        elif kind == "pulse":
            # More upper harmonics on the dance cuts. The filter closes as notes decay.
            v = sin(x) + gain*(.39*sin(2*x) + .21*sin(3*x) + .12*sin(4.998*x) + .08*sin(7*x))
        elif kind == "shimmer":
            v = .56*sin(x) + .44*sin(.994*x) + .21*sin(2.004*x)
        elif kind == "glass":
            v = sin(x + .48*gain*sin(2.01*x)) + .19*gain*sin(3.99*x) + .08*sin(1.005*x)
        elif kind == "reed":
            v = sin(x + .07*sin(i*31/rate)) + .21*sin(2*x) + .12*sin(3.004*x)
        elif kind == "felt":
            v = sin(x) + .31*gain*sin(2.002*x) + .12*gain*sin(3.007*x)
        elif kind == "tine":
            v = sin(x + .87*gain*gain*sin(2*x)) + .13*sin(x*1.004)
        else:
            v = sin(x + 1.21*gain*sin(x)) + .21*gain*sin(3*x)
        env = min(1., i*rise, (size-i-1)*tail)
        yield v*gain*env*(2-env)
        gain *= fall


def surf(rate):
    """A breath of filtered noise, shaped into a breaking wave and receding wash."""
    rng = random.Random(618)
    fast = slow = 0.
    a, b = 1-exp(-tau*1650/rate), 1-exp(-tau*210/rate)
    for i in range(round(rate*3.5)):
        fast += a*(rng.uniform(-1, 1) - fast)
        slow += b*(fast - slow)
        t = i/rate
        yield (fast - slow)*sin(pi*t/3.5)**2*exp(-t*.53)


def render(score, rate):
    """Arrange eight bars with a pickup, an answering phrase and a ringing coda."""
    beat = 60 / score.bpm
    duration = 32*beat + 1.6
    frames = round(duration*rate)
    mix = array("f", [0.]) * (2*frames)
    rng = random.Random(score.title)
    ambient = score.groove == "air"
    busy = score.groove in ("skip", "motor", "break")
    lead = score.voice

    def note(degree):
        octave, index = divmod(degree-1, 7)
        return score.key + octave*12 + SCALE[index]

    @lru_cache(maxsize=64)
    def sample(kind, midi, length):
        if kind == "surf":
            return array("f", surf(rate))
        seq = percussion(kind, rate) if midi is None else oscillator(kind, midi, rate, length)
        return array("f", seq)

    def play(start, kind, midi, amplitude, pan=0., beats=.6):
        sound = sample(kind, midi, beats*beat)
        pos = 2*round((.035+start*beat)*rate)
        left = amplitude*sqrt(1-pan)
        right = amplitude*sqrt(1+pan)
        for value in sound:
            if pos >= len(mix):
                break
            mix[pos] += left*value
            mix[pos+1] += right*value
            pos += 2

    for bar, (change, phrase) in enumerate(zip(score.changes.split(), score.melody.split(), strict=True)):
        start = 4*bar
        last = bar == 7
        notes = [note(d)-12 for d in VOICINGS[change]]
        bass = note(int(change))-24
        if bass < 35:
            bass += 12
        # Spread the pad across the stereo field with a slight rolled attack.
        for i, pitch in enumerate(notes):
            play(start+i*.041, "pad", pitch, .076 if busy else .096,
                 (-.4, .56, -.69, .31)[i], 4.5 if last else 3.78)
        if score.groove == "tide" or (ambient and lead == "glass"):
            if bar % 2 == 0:
                play(start, "surf", None, .085, -.79)
                play(start+1.09, "surf", None, .064, .79)
        if ambient and lead != "reed" and bar in (0, 2, 4, 6):
            for step, pan in ((1, -.65), (2, .65)):
                play(start+step*.64, "shimmer", notes[step]+24, .022, pan, 2.7)
        if busy and not last:
            for offset, up, length in ((0, 0, 1.1), (1.5, 12, .36), (2.5, 0, .86)):
                color = "bass" if score.groove == "break" else "pulse"
                play(start+offset, color, bass+up, .165, 0, length)
        else:
            play(start, "bass", bass, .116 if ambient else .15, 0, 3.62)
        if not last:
            for j, index in enumerate(score.pattern):
                if index != "-" and (bar or j < 4):
                    when = start + j*4/len(score.pattern) + (j%2)*score.swing
                    play(when, "pluck" if busy else "felt", notes[int(index)] + (12 if bar in (4, 5) else 0),
                         rng.uniform(.038, .066), rng.uniform(-.74, .74), .53)
        for j, symbol in enumerate(phrase):
            if symbol == "-":
                continue
            when = start + j*4/len(phrase) + (j%2)*score.swing + rng.uniform(0, .016)
            pitch = note(int(symbol, 16))
            strength = (.181 if j == 0 else .157)*rng.uniform(.92, 1.05)
            length = 2.96 if last and not j else (.64 if busy else 1.34)
            play(when, lead, pitch, strength, .08, length)
            # Opposite-side dotted-eighth repeats, quieter and less bright.
            play(when+.75, "felt", pitch, strength*.225, -.68, .52)
            play(when+1.5, "felt", pitch, strength*.106, .74, .52)
        if ambient:
            if bar in (1, 3, 6):
                play(start+2.5, "glass", notes[2]+24, .024, -.5, 1.65)
        elif last:
            play(start, "kick", None, .22)
        elif bar or busy:
            # Duck the instruments around kick onsets before mixing the drums.
            if score.groove in ("motor", "skip"):
                for j, hit in enumerate(BEATS[score.groove][0]):
                    if hit == "-":
                        continue
                    at = round(rate*(.035 + beat*(start+j/4)))
                    for i in range(-round(.008*rate), round(.23*rate)):
                        elapsed = i/rate
                        gain = 1 - .38 * (1+elapsed/.008 if i < 0 else (1-elapsed/.23)**2)
                        pos = 2*(at+i)
                        mix[pos] *= gain
                        mix[pos+1] *= gain
            for kind, grid, level in zip(("kick", "rim", "hat"), BEATS[score.groove],
                                         (.034, .017, .010)):
                for j, value in enumerate(grid):
                    if value == "-" or (bar == 3 and j >= 12):
                        continue
                    timing = j/4 + (j%2)*score.swing*.65
                    pan = {"kick": 0., "rim": -.13, "hat": .38}[kind]
                    play(start+timing, kind, None, level*int(value), pan)
    sample.cache_clear()
    if sys.byteorder == "big":
        mix.byteswap()
    return mix, frames


def room(rate, frames, score):
    """Convolve with a seeded, decorrelated stereo impulse, then master once."""
    wet = .25 if score.groove == "air" else .15
    duration = frames/rate
    return (
        f"anoisesrc=r={rate}:d=2.2:seed=103[l];anoisesrc=r={rate}:d=2.2:seed=704[r];"
        "[l][r]join=inputs=2:channel_layout=stereo,afade=t=out:d=2.2:curve=exp,adelay=31:all=1[ir];"
        "[0:a]asplit[dry][send];[send]highpass=f=240,lowpass=f=5800[band];"
        "[band][ir]afir=irnorm=2:minp=1024[room];"
        f"[dry][room]amix=normalize=0:weights='1 {wet}',highpass=f=24,"
        "acompressor=threshold=0.21:ratio=2.1:attack=16:release=170:makeup=1.32,"
        "alimiter=limit=0.84:attack=5:release=110:level=0:latency=1,"
        f"atrim=end_sample={frames},afade=t=out:st={duration-2.35}:d=2.34:curve=hsin"
    )


def encode(folder, release, number, score):
    rate, depth, ext = FORMATS[score.format]
    target = folder / f"{number:02} - {score.title}.{ext}"
    print(f"  {target.name}", flush=True)
    mix, frames = render(score, rate)
    graph = room(rate, frames, score)
    if depth:
        fmt = "s32" if depth == 24 else "s16"
        graph += f",aresample=osf={fmt}:output_sample_bits={depth}:dither_method=triangular"
    args = ["ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin", "-n",
            "-f", "f32le", "-ar", str(rate), "-ac", "2", "-i", "pipe:0"]
    embedded = ext == "flac" and number == 1
    if embedded:
        args += ["-i", str(folder / "cover.jpg")]
    args += ["-filter_complex", graph+"[music]", "-map", "[music]"]
    if embedded:
        args += ["-map", "1:v:0", "-c:v", "copy", "-disposition:v", "attached_pic",
                 "-metadata:s:v", "title=Front cover", "-metadata:s:v", "comment=Cover (front)"]
    if ext == "flac":
        args += ["-c:a", "flac", "-sample_fmt", fmt, "-bits_per_raw_sample", str(depth)]
    elif ext == "mp3":
        args += ["-c:a", "libmp3lame", "-b:a", "256k", "-id3v2_version", "3"]
    else:
        args += ["-c:a", "pcm_s24le"]
    # WAV INFO has fewer fields, so its comment also carries the edition identifiers.
    tags = dict(title=score.title, artist=release.artist, album_artist=release.artist,
                album=release.album, date=release.date, genre=release.genre,
                track=f"{number}/{len(release.tracks)}", disc="1/1",
                CATALOGNUMBER=release.catalog, EDITION=release.edition, LABEL="Weft Editions",
                BPM=str(score.bpm), composer=release.artist,
                comment=f"Weft Editions / {release.catalog} / {release.edition} / {score.bpm} BPM")
    for key, val in tags.items():
        args += ["-metadata", f"{key}={val}"]
    subprocess.run([*args, str(target)], input=memoryview(mix).cast("B"), check=True)


# Sleeves use a 1500-unit square. Fit the actual ink bounds, not the font metrics,
# so a different local typeface can stand in without changing the composition.
FACES = {
    "bold": ("Arial Black.ttf", "DejaVuSans-Bold.ttf"),
    "narrow": ("DIN Condensed Bold.ttf", "DejaVuSans-Bold.ttf"),
    "italic": ("Georgia Italic.ttf", "DejaVuSerif-Italic.ttf"),
    "book": ("Georgia.ttf", "DejaVuSerif.ttf"),
    "mono": ("Courier New Bold.ttf", "DejaVuSansMono-Bold.ttf"),
}


def fonts():
    roots = (Path("/System/Library/Fonts/Supplemental"), Path("/usr/share/fonts/truetype/dejavu"),
             Path("C:/Windows/Fonts"))
    faces = {}
    for face, choices in FACES.items():
        path = next((p / name for p in roots for name in choices if (p / name).is_file()), None)
        if not path:
            raise ValueError(f"Missing local font. Expected one of {choices}")
        faces[face] = str(path)
    return faces


class Sleeve:
    def __init__(self, background, faces):
        self.faces = faces
        self.args = ["magick", "-size", "1500x1500", "-depth", "8", background,
                     "+size", "-background", "none", "-stroke", "none"]
        self.lines = []

    def shape(self, fill, primitive, stroke="none", width=1):
        self.lines.append(f"fill '{fill}' stroke '{stroke}' stroke-width {width} {primitive}")
        if len(self.lines) >= 80:
            self.flush()

    def rect(self, color, x, y, w, h):
        self.shape(color, f"rectangle {x},{y} {x+w},{y+h}")

    def circle(self, color, x, y, radius):
        self.shape(color, f"circle {x},{y} {x+radius},{y}")

    def poly(self, color, points, width=0):
        xy = " ".join(f"{x:.1f},{y:.1f}" for x, y in points)
        if width:
            self.shape("none", "polyline "+xy, color, width)
        else:
            self.shape(color, "polygon "+xy)

    def flush(self):
        if self.lines:
            self.args.extend(["-draw", "\n".join(self.lines)])
            self.lines.clear()

    def text(self, face, color, x, y, w, h, string):
        self.flush()
        self.args.extend(["(", "-font", self.faces[face], "-pointsize", "192", "-fill", color,
                          "label:"+string, "-trim", "+repage", "-resize", f"{w}x{h}!", ")",
                          "-geometry", f"+{x}+{y}", "-composite"])

    def save(self, path):
        self.flush()
        # A little tooth in the ink. Fixed seed, one thread for repeatable grain.
        args = [*self.args, "-limit", "thread", "1", "-seed", "8804", "-attenuate", ".16",
                "+noise", "Gaussian", "-alpha", "off", "-strip", "-sampling-factor", "4:4:4",
                "-quality", "92", "jpg:-"]
        with path.open("xb") as image:
            subprocess.run(args, stdout=image, check=True)


def meridian(release, faces):
    night = release.design == "night"
    sky = "#0f1036-#86409c" if night else "#f5532d-#f9c985"
    sea = ("#111032", "#2a2155", "#3d2c72") if night else ("#052d39", "#0b4450", "#16606a")
    sun = "#d5fbaa" if night else "#ffeaab"
    ink = "#f3f2da"
    s = Sleeve("gradient:"+sky, faces)
    rng = random.Random(151)
    cx = 564 if night else 934
    s.circle(sun, cx, 755, 380)
    if night:
        s.circle("#27164c", cx-127, 662, 308)
        for _ in range(135):
            x, y = rng.randrange(1500), rng.randrange(310, 824)
            if (x-cx)**2 + (y-755)**2 > 405**2:
                s.circle(ink, x, y, rng.choice([1, 1, 2, 3]))
    else:
        for x, y, size in ((253, 512, 42), (374, 467, 28), (314, 578, 22)):
            s.shape("none", f"path 'M {x-size},{y-8} q {size*.72},0 {size},16 q {size*.15},-15 {size},-27'",
                    sea[0], 5)
    # The tide breaks up both the disc and its reflection.
    for i in range(17):
        y = 713 + i*8
        s.rect(sea[2], 0, y, 1500, .8+i*.23)
    s.rect(sea[0], 0, 843, 1500, 657)
    for i in range(53):
        y = 845 + i*12
        for _ in range(7):
            s.rect(rng.choice(sea[1:]), rng.randrange(-300, 1500), y, rng.randint(45, 480), rng.randint(2, 9))
        width = (324 if not night else 209)*(1-i/55)**1.6
        shift = rng.gauss(0, 31+i)
        s.rect(sun, cx+shift-width, y, 2*width, rng.randint(3, 8))
        for _ in range(2):
            s.rect(sun, cx+rng.gauss(0, width+82), y+7, rng.randrange(12, 105), 2)
    s.text("mono", ink, 67, 57, 319, 30, "I O N A   L U M E")
    s.text("mono", ink, 1113, 57, 320, 30, release.edition.upper())
    s.text("italic", ink, 53, 130, 1394, 176, "Soft Meridian")
    s.text("mono", ink, 66, 1400, 212, 29, release.catalog)
    s.text("mono", ink, 1170, 1400, 264, 29, "WEFT EDITIONS")
    return s


def phase(release, faces):
    yellow, black, red = "#e4f534", "#17161a", "#ff4c2b"
    s = Sleeve("xc:"+yellow, faces)
    s.text("bold", black, 56, 52, 1388, 277, "PHASE CUT")
    s.rect(black, 57, 366, 1385, 5)
    s.text("mono", black, 60, 399, 242, 32, "WFT / 002")
    s.text("mono", black, 1060, 399, 380, 32, "WEFT   EDITIONS")
    s.circle(red, 754, 859, 420)
    # Two banks of twisted, cut vinyl strips with a displaced join.
    for i in range(30):
        t = i/29
        x = -232 + t*1560
        top = 599 + 106*cos(tau*t)
        bottom = 1121 - 106*cos(tau*t)
        skew = 183 + 97*sin(tau*t)
        s.poly(black, [(x, top), (x+31, top), (x+skew+34, 845), (x+skew, 845)])
        s.poly(black, [(x+skew+87, 872), (x+skew+121, 872), (x+472, bottom), (x+441, bottom)])
    s.rect(black, 57, 1317, 1385, 5)
    s.text("narrow", black, 57, 1351, 642, 95, release.artist.upper())
    s.text("mono", black, 1017, 1409, 424, 31, "01   /   02      STEREO")
    return s


def petal(release, faces):
    plum, rose, butter = "#360b34", "#f899be", "#fff194"
    s = Sleeve("xc:"+plum, faces)
    # Interleaved eccentric ellipses follow a five-lobed rose.
    for k in range(115):
        t = k*tau/115
        radius = 302 + 91*cos(5*t)
        angle = t + .47*sin(5*t)
        cx, cy = 750+radius*cos(t), 763+radius*sin(t)
        s.shape("none", f"push graphic-context translate {cx:.1f},{cy:.1f} rotate {angle*180/pi:.2f} "
                f"ellipse 0,0 {257+45*cos(5*t):.1f},107 0,360 pop graphic-context",
                rose if k%23 < 16 else "#fc654b", 3.5)
    s.circle(butter, 750, 763, 137)
    s.circle(plum, 750, 763, 14)
    s.text("italic", butter, 42, 43, 719, 188, "Petal")
    s.text("italic", butter, 731, 1223, 718, 232, "Logic")
    s.text("book", rose, 61, 1388, 434, 57, release.artist)
    s.text("mono", rose, 1184, 61, 252, 30, release.catalog)
    return s


def relay(release, faces):
    paper, blue, red = "#f8e7cc", "#20269c", "#ef4422"
    s = Sleeve("xc:"+red, faces)
    s.text("narrow", paper, 42, 43, 1416, 423, "RELAY")
    s.text("bold", blue, 55, 509, 807, 78, release.artist.upper())
    s.text("mono", blue, 1210, 554, 239, 30, release.catalog)
    # Interchange of elevated lines with cream dividers and station pips.
    for i in range(13):
        y = 650 + 53*i
        x = 277 + 44*i
        s.shape("none", f"path 'M -30,{y} H {x} C {x+330},{y} {x+275},{y+375} {x+578},{y+375} H 1540'",
                blue if i != 4 else paper, 40)
    for x, y in ((169, 862), (1220, 1237)):
        s.circle(blue, x, y, 61)
        s.circle(paper, x, y, 38)
    return s


def snow(release, faces):
    ink = "#15273e"
    s = Sleeve("gradient:#ece8da-#c5d6df", faces)
    s.circle("#ff5836", 1008, 694, 187)
    rng = random.Random(713)
    for k, shade in enumerate(("#a3bccd", "#749ab6", "#4c719c", "#29517b", "#19395e", ink)):
        path = []
        for i in range(61):
            x = 25*i
            ridge = 172*sin(3.2*i/60+1.7*k) + 53*cos(.22*i+.91*k)
            path.append((x, 844+89*k+ridge+rng.uniform(-15, 15)))
        s.poly(shade, [*path, (1500, 1500), (0, 1500)])
    for _ in range(520):
        x, y = rng.randrange(1500), rng.randrange(465, 1500)
        s.circle("#fffbe9", x, y, rng.choice((1, 1, 1, 2, 2, 3)))
    s.text("book", ink, 76, 103, 1348, 163, "After Snow")
    s.rect(ink, 82, 327, 1336, 3)
    s.text("mono", ink, 85, 370, 418, 33, "R U E   S E R E I N")
    s.text("mono", ink, 1196, 370, 218, 33, release.catalog)
    return s


DESIGNS = {"day": meridian, "night": meridian, "phase": phase, "petal": petal,
           "relay": relay, "snow": snow}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", type=Path, metavar="TARGET_EMPTY_OR_NEW_DIRECTORY")
    root = parser.parse_args().target.expanduser().absolute()
    try:
        if root.is_symlink() or (root.exists() and (not root.is_dir() or any(root.iterdir()))):
            raise ValueError("target must be a new or empty directory (no symlinks)")
        for tool in ("ffmpeg", "magick"):
            if not shutil.which(tool):
                raise ValueError(f"{tool} must be installed and on PATH")
        faces = fonts()
        root.mkdir(parents=True, exist_ok=True)
        for release in RELEASES:
            folder = root / release.folder
            folder.mkdir()
            print(release.folder, flush=True)
            DESIGNS[release.design](release, faces).save(folder / "cover.jpg")
            for number, score in enumerate(release.tracks, 1):
                encode(folder, release, number, score)
    except subprocess.CalledProcessError as exc:
        parser.exit(1, f"{exc.cmd[0]} exited with status {exc.returncode}\n")
    except (OSError, ValueError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
