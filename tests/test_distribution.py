"""Offline guards for private candidate assembly. No Apple SDK required."""
import io
import json
import os
from pathlib import Path
import plistlib
import runpy
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import Mock, patch
import zipfile
import zlib

pkg = runpy.run_path(str(Path(__file__).resolve().parents[1] / "tools/distribute.py"))
HEAD, BASE, MERGE = "a" * 40, "b" * 40, "c" * 40


def guide(changes=None):
    def chunk(tag, data):
        return len(data).to_bytes(4, "big") + tag + data + zlib.crc32(tag + data).to_bytes(4, "big")

    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", b"\0\0\0\x01" * 2 + b"\x08\x02\0\0\0")
           + chunk(b"IDAT", zlib.compress(bytes(4))) + chunk(b"IEND", b""))
    files = {"index.html": b'<main><img src="player.png"></main>', "player.png": png,
             "README.md": b"# Local guide"}
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, data in (files | (changes or {})).items():
            archive.writestr(name, data)
    return output.getvalue()


class DistributionTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name).resolve()
        self.chart = self.work / "chart"
        self.chart.mkdir()
        self.archive = self.work / "chart.tgz"
        (self.chart / "Chart.yaml").write_bytes(b'name: chart\nappVersion: "0.3.0"\n')
        self.entries = [("chart/Chart.yaml", b"appVersion: 0.3.0\nname: chart\n")]

    def check(self, entries):
        with tarfile.open(self.archive, "w:gz") as archive:
            for path, data in entries:
                info = tarfile.TarInfo(path)
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))
        pkg["check_chart"](self.archive, self.chart)

    def test_permitted_helm_rewrite_and_unknown_entries(self):
        self.check(self.entries)
        for entries in ([], self.entries * 2, self.entries + [("chart/notes.txt", b"x")],
                        [("chart/Chart.yaml", b"appVersion: 1.0.0\nname: chart\n")]):
            with self.assertRaises(ValueError):
                self.check(entries)

    @unittest.skipUnless(os.name == "posix", "Mac build script requires a POSIX shell")
    def test_mac_linker_receives_one_toolchain_prefix(self):
        mac = self.work / "packaging/macos"
        mac.mkdir(parents=True)
        script = mac / "native.sh"
        script.write_bytes((pkg["ROOT"] / "packaging/macos/native.sh").read_bytes())
        for name in ("Info.plist", "Mark.icns", "Assets.car", "icon-night.webp"):
            (mac / name).touch()
        # Exercise the actual shell quoting without an SDK, compiler or signing identity.
        for tool in ("plutil", "codesign", "rustc"):
            stub = self.work / tool
            stub.write_text("#!/bin/sh\nexit 0\n")
            stub.chmod(0o700)
        (self.work / "rustc").write_text("""#!/bin/sh
if [ "$*" = "--print sysroot" ]; then
    printf '%s\\n' "$TEST_SYSROOT"
else
    printf '%s\\n' "$@" > compiler-args
fi
""")
        prefix = "/Users/example/Rust tools, stable"
        env = dict(PATH=str(self.work) + os.pathsep + os.defpath, TEST_SYSROOT=prefix)
        subprocess.run(["sh", script], env=env, check=True, stdout=subprocess.DEVNULL)
        args = (self.work / "compiler-args").read_text().splitlines()
        forwarded = [arg.removeprefix("link-arg=") for key, arg in zip(args, args[1:])
                     if key == "-C" and arg.startswith("link-arg=")]
        self.assertEqual(forwarded, ["-Xlinker", "-oso_prefix", "-Xlinker", prefix + "/"])

    def test_mac_archive_reproduces_despite_local_file_times(self):
        app = self.work / "MPX.app"
        names = sorted(pkg["MAC_FILES"])
        for name in names:
            source = app / name
            source.parent.mkdir(parents=True, exist_ok=True)
            source.write_bytes(name.encode())
            source.chmod(0o700 if name == "Contents/MacOS/MPX" else 0o600)

        def package(stamp):
            for name in names:
                os.utime(app / name, (stamp, stamp))
            output = io.BytesIO()
            pkg["write_mac"](app, output)
            return output.getvalue()

        original = package(1_000_000_000)
        self.assertEqual(original, package(1_600_000_000))
        with zipfile.ZipFile(io.BytesIO(original)) as archive:
            self.assertEqual(archive.namelist(), ["MPX.app/" + name for name in names])
            for name, item in zip(names, archive.infolist()):
                self.assertEqual(item.date_time, (1980, 1, 1, 0, 0, 0))
                self.assertEqual(archive.read(item), (app / name).read_bytes())
                self.assertEqual(item.external_attr >> 16, (app / name).stat().st_mode)
                self.assertEqual(item.compress_type, zipfile.ZIP_DEFLATED)
        (app / names[0]).write_bytes(b"different content")
        self.assertNotEqual(original, package(1_000_000_000))

    def test_personal_configuration_blocks_build_before_compilation(self):
        for key in pkg["CONFIG"]:
            with patch.dict(os.environ, {key: "configured"}), self.assertRaises(ValueError):
                pkg["build"](self.work, self.work / "unused", {}, {})
        self.assertFalse((self.work / "unused").exists())

    def test_private_markers_and_extra_artifacts_fail(self):
        for data in (b"/Users/example", b"/home/example", b"PRIVATE KEY-----"):
            with self.assertRaises(ValueError):
                pkg["allowed"](data)
        with self.assertRaises(ValueError):
            pkg["verify"](self.work, self.work, {"tag": "v1", "platform": "test"}, {}, "0"*64)

    def test_replaced_manifest_does_not_authenticate_itself(self):
        p = self.work / "SHA256SUMS"
        p.write_bytes(b"reviewed")
        pinned = pkg["sha"](p.read_bytes())
        pkg["trusted_digest"](self.work, pinned)
        p.write_bytes(b"other locally signed build")
        for digest in (pinned, None):
            with self.assertRaises(ValueError):
                pkg["trusted_digest"](self.work, digest)

    def test_tag_is_bounded(self):
        for value in ("0", "1.0", "../2", "01", "1000000"):
            with self.assertRaises(ValueError):
                pkg["assets"](self.work, "a" * 40, value)
        with self.assertRaises(ValueError):
            pkg["assets"](self.work, HEAD, "1", "other")

    def test_build_numbers_are_ordered_and_channels_are_disjoint(self):
        def build(n, channel):
            meta, _ = pkg["assets"](pkg["ROOT"], HEAD, str(n), channel)
            self.assertEqual(meta["tag"], f"v{meta['version']}-{channel}.{n}")
            self.assertRegex(meta["build"], r"^[1-9]\d{0,3}\.\d{1,2}\.\d{1,2}$")
            return tuple(map(int, meta["build"].split(".")))

        for channel in ("alpha", "nightly"):
            values = [build(n, channel) for n in (1, 5, 99, 100, 9999, 10000, 999999)]
            self.assertEqual(values, sorted(set(values)))
        self.assertLess(build(999999, "nightly"), build(1, "alpha"))

    def test_merge_requires_exact_second_parent_and_identical_tree(self):
        parents = f"{MERGE} {BASE} {HEAD}"
        for record, trees in [(f"{MERGE} {HEAD}", "x x"), (f"{MERGE} {HEAD} {BASE}", "x x"),
                              (parents + " " + BASE, "x x"), (parents, "x y")]:
            with patch.dict(pkg["check_merge"].__globals__, git=Mock(side_effect=[record, trees])):
                with self.assertRaises(ValueError):
                    pkg["check_merge"](HEAD, MERGE)
        with self.assertRaises(ValueError):
            pkg["check_merge"](HEAD, "main")

    def test_preview_requires_matching_stamp_and_executable_architecture(self):
        meta, _ = pkg["assets"](pkg["ROOT"], HEAD, "5")
        meta["platform"] = "arm64"
        app = self.work / "MPX.app"
        for name in pkg["MAC_FILES"]:
            path = app / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()
        (app / "Contents/MacOS/MPX").chmod(0o700)
        stamp = app / "Contents/Info.plist"
        stamp.write_bytes(plistlib.dumps(dict(CFBundleIdentifier=pkg["BUNDLE"],
            CFBundleShortVersionString=meta["version"], CFBundleVersion="200.0.5",
            LSMinimumSystemVersion="13.0")))
        with patch.object(subprocess, "check_output", return_value=b"arm64\n"), \
                patch.object(subprocess, "run") as codesign:
            pkg["verify_app"](app, meta)
            with self.assertRaisesRegex(ValueError, "Wrong application"):
                pkg["verify_app"](app, dict(meta, build="200.0.4"))
            with self.assertRaisesRegex(ValueError, "architecture"):
                pkg["verify_app"](app, dict(meta, platform="x86_64"))
            codesign.assert_called_once_with(["codesign", "--verify", "--strict", app], check=True)

    def test_alpha_six_describes_indexed_features_and_portable_scope(self):
        meta, charts = pkg["assets"](pkg["ROOT"], HEAD, "6")
        meta.update(platform="arm64", tag="v0.3.0-alpha.6", version="0.3.0")
        text = pkg["release_notes"](meta, charts, "d" * 64, MERGE, BASE)
        for term in ("Review credits", "Lyrics", "Rust FLAC", "portable player is unchanged",
                     "Illustrated guide", "Linux ARM64", "Mac player"):
            self.assertIn(term, text)
        self.assertNotIn("Review credits", pkg["release_notes"](
            dict(meta, tag="v0.3.0-nightly.6"), charts, "d" * 64, MERGE))

    def test_listener_preview_describes_its_local_boundary(self):
        meta, charts = pkg["assets"](pkg["ROOT"], HEAD, "1")
        meta.update(platform="arm64", tag="v0.4.0-alpha.1", version="0.4.0")
        text = pkg["release_notes"](meta, charts, "d" * 64, MERGE, BASE)
        for term in ("Local listener protocol 1", "read-only", "no remote listener endpoint"):
            self.assertIn(term, text)

    def test_notes_require_both_merge_and_verification(self):
        for args in (["--notes", "notes.md"], ["--merge", MERGE],
                     ["--extras", "extras", "--verify", "candidate", "--expected", "d" * 64],
                     ["--notes", "notes.md", "--merge", MERGE]):
            with patch.object(sys, "argv", ["distribute.py", HEAD, "--number", "5", *args]), \
                    patch.object(sys, "stderr", io.StringIO()), self.assertRaises(SystemExit) as error:
                pkg["main"]()
            self.assertEqual(error.exception.code, 2)

    def test_notes_only_after_verification_and_matching_merge(self):
        meta, charts = pkg["assets"](pkg["ROOT"], HEAD, "5")
        self.assertEqual(meta["tag"], f"v{meta['version']}-alpha.5")
        meta["platform"] = "arm64"
        candidate = self.work / ".local" / "candidate"
        candidate.mkdir(parents=True)
        output = self.work / "notes.md"
        digest = "d" * 64
        archive = io.BytesIO()
        with tarfile.open(fileobj=archive, mode="w"):
            pass
        argv = ["distribute.py", HEAD, "--number", "5", "--verify", str(candidate),
                "--expected", digest, "--notes", str(output), "--merge", MERGE]
        verify = Mock(side_effect=ValueError("wrong digest"), return_value=None)
        git = Mock(side_effect=[f"{MERGE} {BASE} {HEAD}", "x y",
                                f"{MERGE} {BASE} {HEAD}", "x x"])
        with patch.dict(pkg["main"].__globals__, ROOT=self.work, clean=Mock(), git=git,
                        assets=Mock(return_value=(meta, charts)), verify=verify), \
                patch.object(subprocess, "check_output", return_value=archive.getvalue()), \
                patch.object(sys, "argv", argv), patch.object(os, "umask"), patch("builtins.print"):
            with self.assertRaisesRegex(ValueError, "wrong digest"):
                pkg["main"]()
            self.assertFalse(output.exists())
            verify.side_effect = None
            with self.assertRaisesRegex(ValueError, "Merge tree"):
                pkg["main"]()
            self.assertFalse(output.exists())
            pkg["main"]()
            self.assertEqual(verify.call_args.args[1:], (candidate, meta, charts, digest))
        text = output.read_text()
        self.assertTrue(text.startswith("# MPX " + meta["tag"]))
        for name in (pkg["mac_name"](meta), pkg["portable_name"](meta), *charts,
                     "release.json", "SHA256SUMS"):
            self.assertEqual(text.count(f"| `{name}` |"), 1)
        for term in (HEAD, MERGE, digest, "Apple Silicon", "macOS 13+", "unnotarized",
                     "browser", "container image", "shasum -a 256 -c SHA256SUMS"):
            self.assertIn(term, text)
        self.assertNotIn(str(self.work), text)
        self.assertIn("all six files", text)
        self.assertNotIn("guide.zip", text)
        self.assertEqual(list(candidate.iterdir()), [])

    def test_guide_only_accepts_static_local_files_and_one_optional_video(self):
        pkg["check_guide"](guide())
        video = b"\x1a\x45\xdf\xa3webm"
        pkg["check_guide"](guide({"walkthrough.webm": video, "index.html":
                                  b'<video controls src="walkthrough.webm"></video>'}))
        for name, data in [("../private.md", b"text"), ("file.js", b"text"),
                           ("readme.md", b"duplicate"), ("walkthrough.webm", b"wrong"),
                           ("more.webm", video), ("player.png", b"not a PNG"),
                           ("README.md", b"/Users/example"), ("index.html", b"<script></script>"),
                           ("index.html", b'<img src="missing.png">'),
                           ("index.html", b'<img src="player.png" onerror="x">')]:
            with self.subTest(name=name), self.assertRaises(ValueError):
                pkg["check_guide"](guide({name: data}))
        with patch.dict(pkg["check_guide"].__globals__, GUIDE_LIMIT=100), self.assertRaises(ValueError):
            pkg["check_guide"](guide())

    def test_full_release_requires_exact_pin_child_in_trusted_checkout(self):
        parents = f"{HEAD} {BASE}\n".encode()
        path = b"deploy/library.json\0"
        pin = b"reviewed pin\n"
        with patch.object(subprocess, "check_output", side_effect=[parents, path, pin]) as read:
            pkg["check_pin_revision"](HEAD, BASE, pin)
        for call in read.call_args_list:
            self.assertEqual(call.args[0][:2], ["git", "--no-replace-objects"])
            self.assertEqual(call.kwargs["cwd"], pkg["ROOT"])
        self.assertEqual(read.call_args_list[0].args[0][-2:], [HEAD, "--"])
        self.assertEqual(read.call_args_list[1].args[0][-3:], [BASE, HEAD, "--"])
        self.assertEqual(read.call_args_list[2].args[0][-1], HEAD + ":deploy/library.json")
        for case, replies in [
            ("stale source", [f"{HEAD} {MERGE}".encode()]),
            ("merge", [f"{HEAD} {MERGE} {BASE}".encode()]),
            ("no pin change", [parents, b""]),
            ("additional change", [parents, path + b"src/main.rs\0"]),
            ("wrong file", [parents, b"src/main.rs\0"]),
            ("substituted pin", [parents, path, b"other pin\n"]),
        ]:
            with self.subTest(case=case), patch.object(subprocess, "check_output", side_effect=replies), \
                    self.assertRaises(ValueError):
                pkg["check_pin_revision"](HEAD, BASE, pin)

    def test_optional_pair_checked_against_pin_and_inferred_on_verify(self):
        meta, charts = pkg["assets"](pkg["ROOT"], HEAD, "5")
        meta["platform"] = "arm64"
        image, book = pkg["extra_names"](meta)
        self.assertEqual(image, f"MPX-{meta['tag']}-linux-arm64.tar")
        self.assertEqual(book, f"MPX-{meta['tag']}-guide.zip")
        extras, stage = self.work / "extras", self.work / "candidate"
        for directory in (extras, stage, self.work / "deploy"):
            directory.mkdir()
        pin = dict(source=BASE, archive=pkg["sha"](b"reviewed image"))
        (self.work / "deploy/library.json").write_text(json.dumps(pin))
        (extras / book).write_bytes(guide())
        (extras / image).write_bytes(b"other")
        with self.assertRaisesRegex(ValueError, "deployment pin"):
            pkg["check_extras"](self.work, extras, meta, stage)
        (extras / image).write_bytes(b"reviewed image")
        check_pin = Mock(side_effect=ValueError("stale source"))
        with patch.dict(pkg["check_extras"].__globals__, check_pin_revision=check_pin):
            with self.assertRaisesRegex(ValueError, "stale source"):
                pkg["check_extras"](self.work, extras, meta, stage)
            self.assertEqual(list(stage.iterdir()), [])
            check_pin.side_effect = None
            pkg["check_extras"](self.work, extras, meta, stage)
        check_pin.assert_called_with(HEAD, BASE, json.dumps(pin).encode())
        (stage / "release.json").write_bytes(pkg["manifest"](meta))
        (stage / pkg["portable_name"](meta)).write_bytes(b"portable")
        for name in charts:
            (stage / name).write_bytes(b"chart")
        with zipfile.ZipFile(stage / pkg["mac_name"](meta), "w") as archive:
            for name in pkg["MAC_FILES"]:
                item = zipfile.ZipInfo("MPX.app/" + name)
                item.external_attr = 0o100644 << 16
                archive.writestr(item, b"app")
        sums = pkg["sums"](stage, [p.name for p in stage.iterdir()])
        (stage / "SHA256SUMS").write_bytes(sums)
        digest = pkg["sha"](sums)
        with patch.dict(pkg["verify"].__globals__, verify_app=Mock(), check_chart=Mock(),
                        html=Mock(return_value=b"portable"), check_pin_revision=check_pin):
            check_pin.side_effect = ValueError("stale source")
            with self.assertRaisesRegex(ValueError, "stale source"):
                pkg["verify"](self.work, stage, meta, charts, digest)
            check_pin.side_effect = None
            source = pkg["verify"](self.work, stage, meta, charts, digest)
            check_pin.assert_called_with(HEAD, BASE, json.dumps(pin).encode())
        self.assertEqual(source, BASE)
        notes = pkg["release_notes"](meta, charts, digest, MERGE, source)
        for term in (image, book, BASE, "CLI", "all eight files", "seven checks"):
            self.assertIn(term, notes)
        (stage / book).write_bytes(guide({"extra.md": b"changed"}))
        with self.assertRaisesRegex(ValueError, "Checksum mismatch"):
            pkg["verify"](self.work, stage, meta, charts, digest)
        (stage / book).unlink()
        with self.assertRaisesRegex(ValueError, "candidate files"):
            pkg["verify"](self.work, stage, meta, charts, digest)

        # A separately pinned six-file candidate can still be verified offline.
        (stage / image).unlink()
        manifest = stage / "SHA256SUMS"
        local = pkg["sums"](stage, [p.name for p in stage.iterdir() if p != manifest])
        manifest.write_bytes(local)
        with patch.dict(pkg["verify"].__globals__, verify_app=Mock(), check_chart=Mock(),
                        html=Mock(return_value=b"portable")):
            with self.assertRaisesRegex(ValueError, "retained build"):
                pkg["verify"](self.work, stage, meta, charts, digest)
            self.assertIsNone(pkg["verify"](self.work, stage, meta, charts, pkg["sha"](local)))

    def test_notes_refuse_existing_files_and_candidate_alias(self):
        alias = self.work / "alias"
        alias.symlink_to(self.chart, target_is_directory=True)
        for folder in (self.chart, alias):
            with self.assertRaises(ValueError):
                pkg["write_notes"](folder / "notes.md", self.chart, "new")
        path = self.work / "notes.md"
        path.write_text("retained")
        with self.assertRaises(FileExistsError):
            pkg["write_notes"](path, self.chart, "new")
        self.assertEqual(path.read_text(), "retained")

    def test_manifest_and_sums_are_stable(self):
        for name in ("one", "two"):
            (self.work / name).write_bytes(name.encode())
        digest = pkg["sums"](self.work, ["two", "one"])
        self.assertEqual(digest, pkg["sums"](self.work, ["one", "two"]))
        (self.work / "two").write_bytes(b"changed")
        self.assertNotEqual(digest, pkg["sums"](self.work, ["one", "two"]))
        self.assertEqual(pkg["manifest"]({"x": 2, "a": 1}), pkg["manifest"]({"a": 1, "x": 2}))
