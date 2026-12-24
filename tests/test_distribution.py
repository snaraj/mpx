"""Offline guards for private candidate assembly. No Apple SDK required."""
import io
import os
from pathlib import Path
import runpy
import tarfile
import tempfile
import unittest
from unittest.mock import patch

pkg = runpy.run_path(str(Path(__file__).resolve().parents[1] / "tools/distribute.py"))


class DistributionTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name)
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
            pkg["verify"](self.work, self.work, {"tag": "v1", "platform": "test"}, {})

    def test_tag_is_bounded(self):
        for value in ("0", "1.0", "../2", "01", "1000000"):
            with self.assertRaises(ValueError):
                pkg["assets"](self.work, "a" * 40, value)

    def test_manifest_and_sums_are_stable(self):
        for name in ("one", "two"):
            (self.work / name).write_bytes(name.encode())
        digest = pkg["sums"](self.work, ["two", "one"])
        self.assertEqual(digest, pkg["sums"](self.work, ["one", "two"]))
        (self.work / "two").write_bytes(b"changed")
        self.assertNotEqual(digest, pkg["sums"](self.work, ["one", "two"]))
        self.assertEqual(pkg["manifest"]({"x": 2, "a": 1}), pkg["manifest"]({"a": 1, "x": 2}))
