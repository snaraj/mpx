"""Offline OCI verification with synthetic Git, toolchain and ARM64 inputs."""
from contextlib import redirect_stderr, redirect_stdout
import hashlib
import importlib.util
from io import BytesIO, StringIO
import json
import os
from pathlib import Path
import stat
import struct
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
LIBRARY = "aarch64-linux-gnu/libc.a"
TARGET = "aarch64-unknown-linux-gnu"
VERSION = "host: " + TARGET + "\nrelease: 1.84.0\n"


def elf(payload=b"synthetic code", machine=183, segment=2, tag=0):
    """A synthetic static PIE with a load segment and a relocation table."""
    raw = bytearray(208)
    raw[:7] = b"\x7fELF\x02\x01\x01"
    struct.pack_into("<HHIQQ", raw, 16, 3, machine, 1, 208, 64)
    struct.pack_into("<HHH", raw, 52, 64, 56, 2)
    size = len(raw) + len(payload)
    struct.pack_into("<IIQQQQQQ", raw, 64, 1, 5, 0, 0, 0, size, size, 4096)
    struct.pack_into("<IIQQQQQQ", raw, 120, segment, 4, 176, 176, 0, 32, 32, 8)
    struct.pack_into("<Q", raw, 176, tag)
    return bytes(raw) + payload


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
        self.sources = {
            "src/version.rs": b'pub const VERSION: &str = "1.2.3";\n',
            "src/main.rs": b"mod nested; fn main() {}\n",
            "src/nested/mod.rs": b'#[path = "asset.rs"] mod asset;\n',
            "src/nested/asset.rs": b'const PAGE: &str = include_str!("../../web/index.html");\n',
            "web/index.html": b"<html></html>",
            "web/js/app.js": b"// script\n",
            "web/empty.css": b"",
            "tests/example.py": b"# excluded\n",
            "rust-toolchain.toml": b"# never staged\n",
        }
        for name, data in self.sources.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        self.archive()
        self.compiler = self.root / "toolchain/bin/rustc"
        self.compiler.parent.mkdir(parents=True)
        self.compiler.write_bytes(b"compiler fixture")
        self.rust_docs = self.root / "toolchain/share/doc/rust"
        self.rust_docs.mkdir(parents=True)
        (self.rust_docs / "LICENSE-MIT").write_bytes(b"fixture notice")
        self.native = {LIBRARY: {**PACKAGE, "sha256": "1" * 64}}
        self.enterContext(patch.object(builder, "ROOT", self.root))
        for module in (builder.checks, verifier):
            self.enterContext(patch.object(module, "host_compiler", return_value=(self.compiler, "1.84.0")))
        self.enterContext(patch.object(verifier, "linked_inputs", return_value=(self.native, {})))
        self.enterContext(patch.object(builder.platform, "machine", return_value="aarch64"))
        self.enterContext(patch.object(builder.platform, "system", return_value="Linux"))
        self.enterContext(patch.object(os, "getuid", return_value=1000))
        self.enterContext(patch.object(os, "geteuid", return_value=1000))
        self.workdirs = []
        self.commands = []
        self.compiled = []
        self.enterContext(patch.object(subprocess, "run", side_effect=self.compile_fixture))

    def archive(self, global_revision=REV, extra=None):
        headers = {"comment": global_revision} if global_revision else {}
        with tarfile.open(self.source, "w", format=tarfile.PAX_FORMAT, pax_headers=headers) as tar:
            for name, data in self.sources.items():
                item = tarfile.TarInfo(name)
                if not global_revision:
                    item.pax_headers = {"comment": REV}
                item.size = len(data)
                tar.addfile(item, BytesIO(data))
            if extra:
                tar.addfile(extra)
        self.expected = hashlib.sha256(self.source.read_bytes()).hexdigest()

    def compile_fixture(self, args, *, cwd, env, **options):
        self.assertEqual(args[0], self.compiler)
        self.assertEqual(args[-1], "src/main.rs")
        self.assertEqual(stat.S_IMODE(cwd.stat().st_mode), 0o700)
        self.assertEqual(env, {"HOME": str(cwd), "TMPDIR": str(cwd), "PATH": "/usr/bin:/bin",
                               "LC_ALL": "C", "SOURCE_DATE_EPOCH": "0"})
        self.assertTrue(options["check"])
        self.assertEqual(options["stderr"], subprocess.DEVNULL)
        self.assertEqual(options["stdout"], subprocess.DEVNULL)
        self.assertEqual(options["stdin"], subprocess.DEVNULL)
        self.assertGreater(options["timeout"], 0)
        inputs = {p.relative_to(cwd).as_posix(): p.read_bytes() for p in cwd.rglob("*") if p.is_file()}
        self.workdirs.append(cwd)
        self.compiled.append(inputs)
        self.commands.append(args)
        deps = "src/main.rs src/nested/mod.rs src/nested/asset.rs src/nested/../../web/index.html"
        (cwd / "mpx.d").write_text(f"mpx.d: {deps}\n\nmpx: {deps}\n\nsrc/main.rs:\n")
        binary = elf(b"synthetic code" + hashlib.sha256(b"".join(inputs[k] for k in sorted(inputs))).digest())
        (cwd / "mpx").write_bytes(binary)
        return subprocess.CompletedProcess(args, 0)

    def build(self, change=lambda obj: None, insert=None):
        self.image.unlink(missing_ok=True)
        encode = builder.encoded

        def encode_changed(obj):
            change(obj)
            return encode(obj)

        with (patch.object(builder, "insert", insert or builder.insert),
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

    def test_reproducible_independent_build_private_inventory_and_only_binary(self):
        reference = self.build()
        original = self.image.read_bytes()
        self.assertEqual(self.build(), reference)
        self.assertEqual(self.image.read_bytes(), original)
        # The extracted checkout is no longer trusted or used by the verifier.
        (self.root / "src/main.rs").write_bytes(b"unrelated")
        (self.root / "web/index.html").unlink()
        self.assertEqual(self.run_cli(True), reference)
        self.assertRegex(reference, r"^localhost/mpx@sha256:[0-9a-f]{64}\n$")
        self.assertEqual(len(set(self.workdirs)), 3)
        self.assertTrue(all(not p.exists() for p in self.workdirs))
        inputs = {k: v for k, v in self.sources.items() if k.startswith(("src/", "web/"))}
        self.assertEqual(self.compiled, [inputs] * 3)
        for args, work in zip(self.commands, self.workdirs):
            for flag in ("--edition=2021", "--crate-type=bin", "opt-level=3", "strip=symbols",
                         "panic=abort", "target-feature=+crt-static", "codegen-units=1",
                         "link-arg=-fuse-ld=bfd", "link-arg=-Wl,--build-id=none",
                         "link-arg=-Wl,-Map=mpx.map", "--remap-path-prefix=" + str(work) + "=/build"):
                self.assertIn(flag, args)
            self.assertNotIn("--extern", args)
        self.assertEqual(stat.S_IMODE(self.inventory.stat().st_mode), 0o600)
        info = json.loads(self.inventory.read_bytes())
        self.assertEqual(info["digest"], reference.strip().split("@")[1])
        self.assertEqual(info["revision"], REV)
        self.assertEqual(info["source_sha256"], self.expected)
        self.assertEqual(info["architecture"], "arm64")
        self.assertEqual(info["app"], {k: hashlib.sha256(v).hexdigest() for k, v in inputs.items()})
        _, layer = verifier.image_layer(original, REV, info["app"])
        files = [(e.name, e.mode, data) for e, data in verifier.members(layer) if e.isfile()]
        self.assertEqual([(k, m) for k, m, _ in files], [("app/mpx", 0o555)])
        self.assertEqual(info["runtime"], {"app/mpx": {
            "static": True, "sha256": hashlib.sha256(files[0][2]).hexdigest()}})
        self.assertEqual(info["native"], self.native)
        self.assertEqual(info["toolchain"]["version"], "1.84.0")
        self.assertEqual(stat.S_IMODE(self.notices.stat().st_mode), 0o700)
        notice = self.notices / "fixture.copyright"
        self.assertEqual(stat.S_IMODE(notice.stat().st_mode), 0o600)
        self.assertEqual(notice.read_bytes(), self.copyright.read_bytes())
        self.assertEqual(info["notices"]["fixture:arm64"], {
            "owner": "fixture:arm64", "path": "notices/fixture.copyright",
            "status": "preserved", "sha256": hashlib.sha256(notice.read_bytes()).hexdigest()})
        self.assertEqual((self.notices / "rust-LICENSE-MIT").read_bytes(), b"fixture notice")
        self.assertEqual(info["notices"]["rust-COPYRIGHT"], {"status": "missing"})
        self.assertNotIn(str(self.root), self.inventory.read_text())

    def test_shared_docs_and_multiple_files_per_package(self):
        (self.docs / "alias").symlink_to(self.copyright.parent, target_is_directory=True)
        self.native.update({"second.a": PACKAGE, "third.o": {**PACKAGE, "package": "alias"}})
        self.build()
        self.run_cli(True)
        self.owner.assert_called_once_with(self.copyright)
        self.assertEqual((self.notices / "alias.copyright").read_bytes(), self.copyright.read_bytes())

    def test_absent_dependency_notice_recorded_privately(self):
        self.copyright.unlink()
        self.build()
        self.run_cli(True)
        self.assertEqual(json.loads(self.inventory.read_bytes())["notices"]["fixture:arm64"],
                         {"status": "missing"})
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
        del self.sources["web/index.html"]
        self.archive()
        self.run_cli()
        self.assertEqual(len(self.compiled), 1)

    def test_archive_duplicate_traversal_and_links_rejected_before_compilation(self):
        for name, kind in (("src/main.rs", tarfile.REGTYPE), ("../other.rs", tarfile.REGTYPE),
                           ("src/../other.rs", tarfile.REGTYPE), ("/file", tarfile.REGTYPE),
                           ("web/other.js", tarfile.SYMTYPE), ("src/module.rs", tarfile.LNKTYPE)):
            with self.subTest(name=name):
                item = tarfile.TarInfo(name)
                item.type = kind
                item.linkname = "src/main.rs"
                self.archive(extra=item)
                with self.assertRaises(ValueError):
                    verifier.source_files(self.source, REV, self.expected)
        self.assertFalse(self.compiled)

    def test_source_policy_precedes_compiler(self):
        for content in (b'include!("/outside.rs");', b'include_bytes!("../tests/example.py");',
                        b'include_str!(concat!("../web/", "index.html"));',
                        b'include_str!("../../web/index.html");', b'use std::include_str as read;',
                        b'#[path = "../outside.rs"] mod ext;', b'extern crate other;',
                        b'#[path/**/ = "/other.rs"] mod ext;', b'extern/**/crate other;',
                        b'#![crate_type = "proc-macro"]',
                        b'#[proc_macro_derive(T)] fn derive() {}', b'env!("VALUE");'):
            with self.subTest(content=content):
                self.sources["src/main.rs"] = content
                self.archive()
                with self.assertRaises(ValueError):
                    verifier.source_files(self.source, REV, self.expected)
                (self.root / "src/main.rs").write_bytes(content)
                with self.assertRaises(ValueError):
                    self.build()
        self.assertFalse(self.compiled)

    def test_unapproved_builder_inputs_and_root_rejected(self):
        # The two icon files are allowed by their exact names, and no other picture is.
        for name in ("web/favicon.svg", "web/wizard.png"):
            verifier.input_name(name)
        for name in ("web/other.svg", "web/wizard-2.png", "web/js/wizard.png", "web/favicon.svg.png",
                     "web/faviconxsvg", "src/wizard.png", "web/wizard.png\n"):
            with self.assertRaises(ValueError):
                verifier.input_name(name)
        for name in ("src/ext.so", "web/.local.js", "web/asset.png"):
            path = self.root / name
            path.write_bytes(b"excluded")
            with self.assertRaises(ValueError):
                self.build()
            path.unlink()
        link = self.root / "src/link.rs"
        link.symlink_to(self.root / "tests/example.py")
        with self.assertRaises(OSError):
            self.build()
        link.unlink()
        os.link(self.root / "tests/example.py", link)
        with self.assertRaises(ValueError):
            self.build()
        link.unlink()
        with patch.object(os, "geteuid", return_value=0), self.assertRaises(ValueError):
            self.build()
        self.assertFalse(self.compiled)

    def test_rehashed_image_cannot_substitute_sources_or_binary(self):
        for name in ("src/main.rs", "src/nested/asset.rs", "web/index.html", "web/js/app.js"):
            with self.subTest(name=name):
                path = self.root / name
                path.write_bytes(b"changed")
                self.build()
                self.run_cli()
                path.write_bytes(self.sources[name])
        with patch.object(builder, "compile_binary", return_value=elf(b"substitute")):
            self.build()
        before = len(self.compiled)
        self.run_cli()
        self.assertEqual(len(self.compiled), before + 1)
        self.assertFalse(self.notices.exists())

    def test_dynamic_wrong_arch_or_malformed_elf_not_rebuilt(self):
        for bad in (b"bad", elf()[:100], elf()[:-1], elf(machine=62), elf(segment=3), elf(tag=1)):
            with self.subTest(size=len(bad)), patch.object(builder, "compile_binary", return_value=bad):
                self.build()
                self.run_cli()
        self.assertFalse(self.compiled)

    def test_extra_layer_assets_and_duplicate_names(self):
        original = builder.insert
        for extra in ("app/.private", "app/../hidden", "app/mpx", "etc/group", "usr/bin/python3",
                      "lib/ld-linux-aarch64.so.1", "var/lib/mpx/library.mpx"):
            with self.subTest(extra=extra):
                def insert(tar, name, data, mode=0o444):
                    original(tar, name, data, mode)
                    if name == "app/mpx":
                        original(tar, extra, b"unexpected")
                self.build(insert=insert)
                self.run_cli()

    def test_links_and_changed_modes(self):
        original = builder.insert
        for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.REGTYPE):
            def insert(tar, name, data, mode=0o444):
                if name != "app/mpx":
                    return original(tar, name, data, mode)
                if kind == tarfile.REGTYPE:
                    return original(tar, name, data, 0o755)
                item = tarfile.TarInfo(name)
                item.type = kind
                item.linkname = "other"
                tar.addfile(item)
            self.build(insert=insert)
            self.run_cli()

    def test_rehashed_descriptors_still_require_exact_configuration(self):
        for field, value in (("User", "0"), ("Entrypoint", ["other"]), ("Labels", {}),
                             ("Env", []), ("Cmd", ["other"]), ("WorkingDir", "/")):
            with self.subTest(field=field):
                def mutate(obj):
                    if "rootfs" in obj:
                        obj["config"][field] = value
                self.build(mutate)
                self.run_cli()
        self.build(lambda obj: obj.update(architecture="amd64") if "rootfs" in obj else None)
        self.run_cli()
        self.build(lambda obj: obj["rootfs"].update(diff_ids=[]) if "rootfs" in obj else None)
        self.run_cli()

    def test_rehashed_version_must_match_compiler_input(self):
        for version in ("1.2.4", "01.2.3", "1.2", "v1.2.3", "latest"):
            def mutate(obj):
                if "rootfs" in obj:
                    obj["config"]["Labels"]["org.opencontainers.image.version"] = version
            self.build(mutate)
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
        for original in (b"synthetic code", b"/app/mpx", b"image.layer.v1.tar"):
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


class ToolchainTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.compiler = self.root / "bin/rustc"
        self.compiler.parent.mkdir()
        self.compiler.write_bytes(b"fixture")
        self.compiler.chmod(0o700)
        self.env = verifier.environment(self.root)

    def test_resolve_rustup_hardlink_without_running_proxy_or_fetching(self):
        home = self.root / "rustup"
        home.mkdir()
        (home / "settings.toml").write_text('default_toolchain = "stable-' + TARGET + '"\n')
        os.link(self.compiler, self.compiler.with_name("rustup"))
        installed = home / "toolchains" / ("stable-" + TARGET) / "bin/rustc"
        with (patch.object(os, "environ", {"RUSTUP_HOME": str(home), "PATH": str(self.compiler.parent)}),
              patch.object(subprocess, "check_output", return_value=VERSION) as command):
            with self.assertRaises(FileNotFoundError):
                verifier.host_compiler(self.root, self.env)
            command.assert_not_called()
            installed.parent.mkdir(parents=True)
            installed.write_bytes(b"installed fixture")
            installed.chmod(0o700)
            self.assertEqual(verifier.host_compiler(self.root, self.env), (installed, "1.84.0"))
            command.assert_called_once_with([installed, "-vV"], cwd=self.root, env=self.env, timeout=15,
                                            stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL, text=True)

    def test_version_architecture_and_stable_channel(self):
        with patch.object(verifier.shutil, "which", return_value=str(self.compiler)):
            for bad in (VERSION.replace("1.84", "1.83"), VERSION.replace(TARGET, "x86_64-unknown-linux-gnu"),
                        VERSION.replace("1.84.0", "1.90.0-nightly")):
                with patch.object(subprocess, "check_output", return_value=bad), self.assertRaises(ValueError):
                    verifier.host_compiler(self.root, self.env)
            with patch.object(subprocess, "check_output", return_value=VERSION):
                self.assertEqual(verifier.host_compiler(self.root, self.env), (self.compiler, "1.84.0"))

    def test_dependency_closure_rejects_other_inputs(self):
        files = {"src/main.rs", "web/index.html"}
        deps = self.root / "mpx.d"
        deps.write_text("mpx: src/main.rs src/../web/index.html\n\nsrc/main.rs:\n")
        verifier.check_dependencies(self.root, files)
        for bad in ("", "mpx: web/index.html", "mpx.d: src/main.rs", "mpx: src/main.rs ../../other",
                    "mpx: src/main.rs /other", "mpx: src/main.rs\n# env-dep:VALUE=other"):
            deps.write_text(bad)
            with self.assertRaises(ValueError):
                verifier.check_dependencies(self.root, files)

    def test_static_link_inputs_require_approved_roots_and_package_ownership(self):
        link = self.root / "work"
        link.mkdir()
        rust = self.root / "lib/rustlib" / TARGET / "lib/libstd-fixture.rlib"
        inputs = link / "mpx.map"
        valid = f"LOAD mpx.rcgu.o\nLOAD {rust}\nLOAD /usr/lib/{LIBRARY}\n"
        with (patch.object(verifier, "owner", return_value="fixture:arm64") as owner,
              patch.object(verifier, "package_info", return_value=PACKAGE),
              patch.object(verifier, "file_hash", return_value="f" * 64),
              patch.object(Path, "resolve", lambda path: path)):
            inputs.write_text(valid)
            native, linked = verifier.linked_inputs(link, self.compiler)
            self.assertEqual(native, {LIBRARY: {**PACKAGE, "sha256": "f" * 64}})
            self.assertEqual(linked, {rust.name: "f" * 64})
            owner.assert_called_once_with(Path("/usr/lib") / LIBRARY)
            stub = valid + "LOAD linker stubs\n"
            inputs.write_text(stub)
            self.assertEqual(verifier.linked_inputs(link, self.compiler), (native, linked))
            (link / "linker stubs").write_bytes(b"not a generated veneer")
            for bad in (stub, stub.rstrip() + "-extra\n", "LOAD mpx.o\n",
                        valid + "LOAD /other.lib\n", valid + "LOAD /usr/lib/other.so\n"):
                inputs.write_text(bad)
                with self.assertRaises(ValueError):
                    verifier.linked_inputs(link, self.compiler)

    def test_package_query_requires_installed_arm64_and_exact_ownership(self):
        path = Path("/fixture/lib.a")
        with patch.object(verifier, "command", return_value=["fixture:arm64: /fixture/lib.a"]):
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


class SmokeTests(unittest.TestCase):
    def test_smoke_records_only_verified_healthy_task_with_proxy_round_trip(self):
        # Exercise the shell gate in a disposable directory. No privileged
        # commands, daemons, external transport or application code are run.
        script = (Path(__file__).resolve().parents[1] / "packaging/smoke.sh").read_text()
        self.assertEqual(script.count("/usr/bin/python3"), 1)
        script = script.replace("/usr/bin/python3", "verify_fixture").replace("sudo -n ", "operator ")
        self.assertNotIn("sudo", script)
        reference = "localhost/mpx@sha256:" + "b" * 64
        checksum = "c" * 64
        archive = "d" * 64
        harness = r'''
verify_fixture() {
  test "$*" = "-IB packaging/verify.py image.tar $revision source.tar $checksum" || return 1
  test "$failure" != verify || return 1
  echo "$reference"
}
sha256sum() {
  case "$*" in
    image.tar) echo "$fixture_hash  image.tar" ;;
    '') cat >/dev/null; echo "$fixture_hash  -" ;;
    '--check --status') read -r hash file; test "$hash" = "$fixture_hash" && test "$file" = image.tar ;;
    *) return 2 ;;
  esac
}
operator() {
  case "$1" in
    cat) printf 'Uid: 65532 65532\nGid: 65532 65532\nCapEff: 0000\nSeccomp: 2\n' ;;
    stat)
      case "$*" in
        *player.sock) echo 65532:600 ;;
        *mpx-65532*) echo 65532:2700 ;;
        */tmp) echo 3777 ;;
        */var/lib/mpx) echo tmpfs ;;
        *) return 2 ;;
      esac ;;
    test) return 0 ;;
    mv)
      case "$*" in
        */absent) : > absent ;;
        */library.mpx) : > restored ;;
        *) return 2 ;;
      esac ;;
    timeout)
      shift 6
      test "$1" = mpx-dev || return 2
      shift
      case "$1 $2" in
        "images import") : > imported ;;
        "images ls")
          echo "localhost/mpx:$revision type ${reference#*@}"
          echo "$reference type ${reference#*@}" ;;
        "run --rm")
          case "$*" in
            *"--read-only --user 65532:65532 --seccomp"*"dst=/var/lib/mpx,"*"dst=/tmp,"*"$reference $task") ;;
            *) return 2 ;;
          esac
          while test ! -f stopped; do sleep 0.05; done
          test "$failure" != shutdown ;;
        "tasks ls") echo "$task 42 RUNNING" ;;
        "tasks kill") : > stopped ;;
        "tasks exec")
          test "$3" = --exec-id && test "$5" = "$task" && test "$6" = /app/mpx || return 2
          echo "$7" >> probes
          if test -f absent && test ! -f restored; then
            test "$failure" = lost && test "$7" = scan && return 0
            return 1
          fi
          case "$7" in
            check|health|scan) return 0 ;;
            serve|proxy)
              read -r query
              test "$query" = '{"op":"search","after":9223372036854775807,"limit":1}' || return 2
              if test "$failure" = proxy && test "$7" = proxy; then
                echo '{"ok":false}'
              else
                echo '{"ok":true,"result":{"items":[],"next":null}}'
              fi ;;
            *) return 2 ;;
          esac ;;
        *) return 2 ;;
      esac ;;
    *) return 2 ;;
  esac
}
'''
        for failure in ("", "verify", "proxy", "lost", "shutdown"):
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as tmp:
                (Path(tmp) / "image.tar").write_bytes(b"fixture")
                proc = subprocess.run(["/bin/sh", "-c", harness + script, "smoke", REV, checksum],
                                      cwd=tmp, env=dict(PATH="/usr/bin:/bin", failure=failure,
                                                        reference=reference, fixture_hash=archive),
                                      capture_output=True, timeout=5)
                marker = Path(tmp) / "smoke.ok"
                if failure:
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertFalse(marker.exists())
                    if failure == "verify":
                        self.assertFalse((Path(tmp) / "imported").exists())
                else:
                    self.assertEqual(proc.returncode, 0)
                    self.assertEqual(marker.read_text().splitlines(), [REV, checksum, archive, reference])
                    self.assertEqual(stat.S_IMODE(marker.stat().st_mode), 0o600)
                    self.assertEqual((Path(tmp) / "probes").read_text().splitlines(),
                                     "health check serve proxy check health serve scan scan check health".split())


if __name__ == "__main__":
    unittest.main()


class VersionTests(unittest.TestCase):
    def test_release_metadata_is_exact(self):
        from tools import version
        import shutil
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("src/version.rs", "README.md", "deploy/mpx/Chart.yaml",
                         "deploy/mpx-storage/Chart.yaml", "mpx/__init__.py",
                         "packaging/macos/desktop.cjs", "packaging/macos/Info.plist",
                         "deploy/flux/library.yaml.in"):
                target = root / name
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(version.ROOT / name, target)
            expected = version.check(root)
            for name in ("README.md", "deploy/flux/library.yaml.in", "src/version.rs"):
                file = root / name
                original = file.read_text()
                file.write_text(original.replace(expected, expected + "1", 1))
                with self.assertRaises(ValueError):
                    version.check(root)
                file.write_text(original)
