"""Cross-platform OCI verification with synthetic package and Git inputs."""
from contextlib import redirect_stderr, redirect_stdout
import hashlib
import importlib.util
from io import BytesIO, StringIO
import json
from pathlib import Path
import stat
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch


def load(name):
    path = Path(__file__).resolve().parents[1] / "packaging" / (name + ".py")
    spec = importlib.util.spec_from_file_location("image_" + name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


builder, verifier = load("build"), load("verify")
REV = "ab" * 20
PACKAGE = {"package": "fixture:arm64", "version": "1.0-1", "architecture": "arm64"}
LIBRARY = "lib/aarch64-linux-gnu/libfixture.so.1"


class ImageTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.source = self.root / "source.tar"
        self.image = self.root / "image.tar"
        self.inventory = self.root / "inventory.json"
        self.notices = self.root / "notices"
        self.docs = self.root / "docs"
        self.copyright = self.docs / "fixture" / "copyright"
        self.copyright.parent.mkdir(parents=True)
        self.copyright.write_bytes(b"Fixture copyright\n\xff\r\n")
        self.enterContext(patch.object(verifier, "DOCS", self.docs))
        self.owner = self.enterContext(patch.object(verifier, "owner", return_value="fixture:arm64"))
        self.sources = {name: ("# " + name + "\n").encode() for name in verifier.APP}
        self.sources["tests/example.py"] = b"# excluded\n"
        for name, data in self.sources.items():
            path = self.root / name
            path.parent.mkdir(exist_ok=True)
            path.write_bytes(data)
        self.archive()
        self.library = self.root / "fixture"
        self.library.write_bytes(b"synthetic runtime")
        self.files = {LIBRARY: self.library}
        self.runtime = self.enterContext(patch.object(
            verifier, "runtime_files", side_effect=lambda: {LIBRARY: (self.library, PACKAGE)}))

    def archive(self, global_revision=REV):
        headers = {"comment": global_revision} if global_revision else {}
        with tarfile.open(self.source, "w", format=tarfile.PAX_FORMAT, pax_headers=headers) as tar:
            for name, data in self.sources.items():
                item = tarfile.TarInfo(name)
                if not global_revision:
                    item.pax_headers = {"comment": REV}
                item.size = len(data)
                tar.addfile(item, BytesIO(data))
        self.expected = hashlib.sha256(self.source.read_bytes()).hexdigest()

    def build(self, change=lambda obj: None, machine="aarch64", insert=None):
        self.image.unlink(missing_ok=True)
        encode = builder.encoded

        def encode_changed(obj):
            change(obj)
            return encode(obj)

        with (patch.object(builder, "ROOT", self.root),
              patch.object(builder, "components", return_value=self.files),
              patch.object(builder.sys, "version_info", (3, 12)),
              patch.object(builder.platform, "machine", return_value=machine),
              patch.object(builder.platform, "system", return_value="Linux"),
              patch.object(builder.os, "getuid", return_value=1000),
              patch.object(builder, "insert", insert or builder.insert),
              patch.object(builder, "encoded", encode_changed),
              redirect_stdout(StringIO()) as stdout):
            builder.build(self.image, REV)
        return stdout.getvalue()

    def run_cli(self, success=False):
        with redirect_stdout(StringIO()) as out, redirect_stderr(StringIO()) as err:
            code = verifier.main([str(self.image), REV, str(self.source), self.expected])
        if success:
            self.assertEqual((code, err.getvalue()), (0, ""))
            return out.getvalue()
        self.assertEqual((code, out.getvalue(), err.getvalue()),
                         (1, "", "MPX image verification failed\n"))
        self.assertFalse(self.inventory.exists())

    def test_builder_compatible_manifest_and_private_inventory(self):
        reference = self.build()
        self.assertEqual(self.run_cli(True), reference)
        self.assertRegex(reference, r"^localhost/mpx@sha256:[0-9a-f]{64}\n$")
        self.assertEqual(stat.S_IMODE(self.inventory.stat().st_mode), 0o600)
        info = json.loads(self.inventory.read_bytes())
        self.assertEqual(info["digest"], reference.strip().split("@")[1])
        self.assertEqual(info["revision"], REV)
        self.assertEqual(info["source_sha256"], self.expected)
        self.assertEqual(info["architecture"], "arm64")
        self.assertEqual(info["app"], {name: hashlib.sha256(self.sources[name]).hexdigest()
                                       for name in verifier.APP})
        self.assertEqual(info["runtime"][LIBRARY], {
            **PACKAGE, "sha256": hashlib.sha256(self.library.read_bytes()).hexdigest()})
        self.assertEqual(stat.S_IMODE(self.notices.stat().st_mode), 0o700)
        notice = self.notices / "fixture.copyright"
        self.assertEqual(stat.S_IMODE(notice.stat().st_mode), 0o600)
        self.assertEqual(notice.read_bytes(), self.copyright.read_bytes())
        self.assertEqual(info["notices"], {"fixture:arm64": {
            "owner": "fixture:arm64", "path": "notices/fixture.copyright",
            "status": "preserved", "sha256": hashlib.sha256(notice.read_bytes()).hexdigest()}})
        self.assertNotIn(str(self.root), self.inventory.read_text())

    def test_shared_docs_and_multiple_files_per_package(self):
        (self.docs / "alias").symlink_to(self.copyright.parent, target_is_directory=True)
        self.files.update({"lib/second.so": self.library, "lib/third.so": self.library})
        self.runtime.side_effect = lambda: {
            LIBRARY: (self.library, PACKAGE), "lib/second.so": (self.library, PACKAGE),
            "lib/third.so": (self.library, {**PACKAGE, "package": "alias"})}
        self.build()
        self.run_cli(True)
        self.owner.assert_called_once_with(self.copyright)
        self.assertEqual({p.name for p in self.notices.iterdir()},
                         {"alias.copyright", "fixture.copyright"})
        self.assertEqual((self.notices / "alias.copyright").read_bytes(), self.copyright.read_bytes())

    def test_absent_dependency_notice_recorded_privately(self):
        self.copyright.unlink()
        self.build()
        self.run_cli(True)
        self.assertEqual(json.loads(self.inventory.read_bytes())["notices"],
                         {"fixture:arm64": {"status": "missing"}})
        self.assertEqual(list(self.notices.iterdir()), [])
        self.owner.assert_not_called()

    def test_notice_outside_documentation_tree_rejected(self):
        other = self.root / "copyright"
        other.write_bytes(b"unrelated")
        self.copyright.unlink()
        self.copyright.symlink_to(other)
        self.build()
        self.run_cli()
        self.assertFalse(self.notices.exists())
        self.owner.assert_not_called()

    def test_existing_notice_directory_untouched(self):
        self.notices.mkdir()
        existing = self.notices / "fixture.copyright"
        existing.write_bytes(b"earlier notice")
        self.build()
        self.run_cli()
        self.assertEqual(existing.read_bytes(), b"earlier notice")

    def test_source_digest_and_global_pax_are_both_mandatory(self):
        self.build()
        self.expected = "0" * 64
        self.run_cli()
        for comment in ("cd" * 20, None):
            self.archive(comment)
            self.run_cli()
        del self.sources["tools/transfer.py"]
        self.archive()
        self.run_cli()
        self.runtime.assert_not_called()

    def test_rehashed_image_cannot_substitute_app_or_transfer(self):
        for name in ("mpx/runtime.py", "tools/transfer.py"):
            with self.subTest(name=name):
                path = self.root / name
                path.write_bytes(b"changed")
                self.build()
                self.run_cli()
                path.write_bytes(self.sources[name])

    def test_runtime_must_match_installed_bytes_and_membership(self):
        self.build()
        self.library.write_bytes(b"changed")
        self.run_cli()
        self.files.clear()
        self.build()
        self.run_cli()

    def test_extra_layer_assets_and_duplicate_names(self):
        for name in ("app/.private", "app/../hidden", "etc/group",
                     "usr/lib/python3.12/local.py", "var/lib/mpx/media.mp3"):
            with self.subTest(name=name):
                self.files[name] = self.library
                self.build()
                self.run_cli()
                del self.files[name]

    def test_links_and_changed_modes(self):
        original = builder.insert
        for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.REGTYPE):
            def insert(tar, name, data, mode=0o444):
                if name != "app/tools/transfer.py":
                    return original(tar, name, data, mode)
                if kind == tarfile.REGTYPE:
                    return original(tar, name, data, 0o755)
                item = tarfile.TarInfo(name)
                item.type = kind
                item.linkname = "app/mpx/runtime.py"
                tar.addfile(item)
            self.build(insert=insert)
            self.run_cli()

    def test_rehashed_descriptors_still_require_exact_configuration(self):
        for field, value in (("User", "0"), ("Entrypoint", ["other"]), ("Labels", {}),
                             ("Env", []), ("Cmd", ["other"])):
            with self.subTest(field=field):
                def mutate(obj):
                    if "rootfs" in obj:
                        obj["config"][field] = value
                self.build(mutate)
                self.run_cli()
        self.build(machine="x86_64")
        self.run_cli()
        self.build(lambda obj: obj["rootfs"].update(diff_ids=[]) if "rootfs" in obj else None)
        self.run_cli()

    def test_wrong_layer_descriptor_size_and_digest(self):
        for key, value in (("size", 1), ("digest", "sha256:" + "0" * 64)):
            def mutate(obj):
                if "layers" in obj:
                    obj["layers"][0][key] = value
            self.build(mutate)
            self.run_cli()

    def test_tamper_and_trailing_bytes_fail(self):
        self.build()
        raw = self.image.read_bytes()
        for original in (b"synthetic runtime", b"mpx.runtime", b"image.layer.v1.tar"):
            self.assertIn(original, raw)
            self.image.write_bytes(raw.replace(original, b"x" * len(original), 1))
            self.run_cli()
        self.image.write_bytes(raw + raw)
        self.run_cli()

    def test_inventory_does_not_overwrite_existing_file(self):
        self.build()
        self.inventory.write_bytes(b"earlier report")
        with self.assertRaises(FileExistsError):
            verifier.verify(self.image, REV, self.source, self.expected)
        self.assertEqual(self.inventory.read_bytes(), b"earlier report")
        self.assertFalse(self.notices.exists())


class DistributionTests(unittest.TestCase):
    def test_installed_runtime_closure_and_merged_usr(self):
        python = "/usr/bin/python3.12"
        sqlite = "/usr/lib/python3.12/lib-dynload/_sqlite3.fixture.so"
        loader = "/lib/ld-linux-aarch64.so.1"
        installed = {
            "python3.12-minimal": [python],
            "libpython3.12-minimal": ["/usr/lib/python3.12/os.py",
                                      "/usr/lib/python3.12/sitecustomize.py"],
            "libpython3.12-stdlib": [sqlite, "/usr/lib/python3.12/lib-dynload/other.so"],
        }
        traced = set()
        queries = []

        def query(exe, *args):
            if exe == "/usr/bin/ldd":
                traced.add(args[0])
                return ["linux-vdso.so.1 (0x100)", f"libfixture.so.1 => /{LIBRARY} (0x200)",
                        f"{loader} (0x300)"]
            self.assertEqual(exe, "/usr/bin/dpkg-query")
            name = args[-1]
            if args[0] == "-L":
                return installed[name]
            if args[0] == "-S":
                if name.startswith("/usr/lib/"):
                    raise subprocess.CalledProcessError(1, "fixture")
                pkg = "fixture:arm64" if name.startswith("/lib/") else Path(name).parent.name + ":arm64"
                return [pkg + ": " + name]
            self.assertEqual(args[0], "-W")
            queries.append(name)
            return [f"installed\t{name}\t1.0-1\tarm64"]

        def resolve(path, strict=False):
            if path.is_relative_to("/lib"):
                return Path("/usr") / path.relative_to("/")
            return path

        elf = b"\x7fELF\x02\x01" + bytes(12) + b"\xb7\x00"
        with (patch.object(verifier, "command", side_effect=query),
              patch.object(Path, "resolve", resolve),
              patch.object(Path, "is_file", return_value=True),
              patch.object(Path, "is_symlink", return_value=False),
              patch.object(Path, "open", return_value=BytesIO(elf))):
            files = verifier.runtime_files()
        self.assertEqual(traced, {python, sqlite})
        self.assertCountEqual(queries, ["fixture:arm64", *(pkg + ":arm64" for pkg in installed)])
        self.assertEqual(set(files), {
            "usr/bin/python3", "usr/lib/python3.12/os.py", sqlite[1:], loader[1:], LIBRARY,
            *(f"usr/share/doc/{pkg}/copyright" for pkg in installed),
        })
        self.assertEqual(files[LIBRARY], (Path("/usr") / LIBRARY, PACKAGE))

    def test_extension_with_no_dynamic_dependencies(self):
        extension = verifier.LIB / "lib-dynload/_json.cpython-312-aarch64-linux-gnu.so"
        with patch.object(verifier, "command", return_value=["\tstatically linked"]):
            self.assertEqual(list(verifier.dependencies(extension)), [])
            with self.assertRaises(ValueError):
                list(verifier.dependencies(verifier.PYTHON))
        for unexpected in ([], ["libc.so.6 => not found"], ["statically linked", "unexpected"]):
            with patch.object(verifier, "command", return_value=unexpected):
                with self.assertRaises(ValueError):
                    list(verifier.dependencies(extension))

    def test_package_query_requires_installed_arm64_and_exact_ownership(self):
        path = Path("/fixture/lib.so")
        with patch.object(verifier, "command", return_value=["fixture:arm64: /fixture/lib.so"]):
            self.assertEqual(verifier.owner(path), "fixture:arm64")
        with patch.object(verifier, "command", return_value=["fixture:arm64: /fixture/other"]):
            self.assertRaises(ValueError, verifier.owner, path)
        with patch.object(verifier, "command", side_effect=subprocess.CalledProcessError(1, "fixture")):
            self.assertRaises(ValueError, verifier.owner, path)
        for state, arch in (("installed", "arm64"), ("installed", "amd64"), ("unpacked", "arm64")):
            result = [f"{state}\tfixture:arm64\t1.0-1\t{arch}"]
            with patch.object(verifier, "command", return_value=result):
                if state == "installed" and arch == "arm64":
                    self.assertEqual(verifier.package_info("fixture"), PACKAGE)
                else:
                    self.assertRaises(ValueError, verifier.package_info, "fixture")


if __name__ == "__main__":
    unittest.main()
