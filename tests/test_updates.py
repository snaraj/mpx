import importlib.util
from contextlib import redirect_stdout
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "updates", Path(__file__).resolve().parents[1] / "tools/updates.py")
u = importlib.util.module_from_spec(spec)
spec.loader.exec_module(u)

REV, MERGE, PRIOR, DIGEST = "1"*40, "2"*40, "3"*40, "d"*64
TAG = "v0.3.0-alpha.5"


class SourceBadges(unittest.TestCase):
    def test_badges_match_source_and_chart(self):
        import re
        import xml.etree.ElementTree as xml
        readme = (u.ROOT / "README.md").read_text()
        for badge, label, file, pattern in (
                ("version", "Source version", "src/version.rs", r'VERSION: &str = "([0-9.]+)"'),
                ("chart", "Helm chart", "deploy/mpx/Chart.yaml", r"^version: ([0-9.]+)$")):
            number = re.search(pattern, (u.ROOT / file).read_text(), re.M)[1]
            path = f"docs/{badge}.svg"
            self.assertIn(f"[![{label} {number}]({path})]({file})", readme)
            image = xml.parse(u.ROOT / path).getroot()
            self.assertEqual(image.findall(".//{*}text")[-1].text, number)
            self.assertIn(number, image.get("aria-label"))


@unittest.skipUnless(sys.platform == "darwin", "Mac build publication uses renamex_np")
class MacPublication(unittest.TestCase):
    def setUp(self):
        import zipfile
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.dest = self.root / "installation"
        self.dest.mkdir(mode=0o700)
        self.link = self.dest / "MPX.app"
        self.old = "build-" + "a" * 64 + "/MPX.app"
        (self.dest / self.old).mkdir(parents=True)
        self.link.symlink_to(self.old)
        self.target = self.dest / ("build-" + DIGEST)
        self.meta = dict(tag=TAG, platform="arm64")
        with zipfile.ZipFile(self.root / u.dist.mac_name(self.meta), "x") as archive:
            for path in u.dist.MAC_FILES:
                archive.writestr("MPX.app/" + path, path)
        # Isolate publication from code signing. Never run this synthetic bundle.
        self.verify = self.enterContext(patch.object(u.dist, "verify_app"))

    def install(self):
        u.install_mac(self.root, self.meta, self.dest, DIGEST)

    @staticmethod
    def interrupt_child(root, boundary):
        import signal

        def stop(*args):
            os.kill(os.getpid(), signal.SIGTERM)

        owner, name = (u, "publish_mac_build") if boundary == "build" else (os, "replace")
        with patch.object(u.dist, "verify_app"), patch.object(owner, name, stop):
            u.install_mac(root, dict(tag=TAG, platform="arm64"), root / "installation", DIGEST)

    def interrupt(self, boundary):
        import signal
        import subprocess
        import sys
        probe = ("import sys, pathlib; sys.path.insert(0, sys.argv[1]); "
                 "from tests.test_updates import MacPublication; "
                 "MacPublication.interrupt_child(pathlib.Path(sys.argv[2]), sys.argv[3])")
        result = subprocess.run([sys.executable, "-IB", "-c", probe, u.ROOT, self.root, boundary],
                                timeout=10)
        self.assertEqual(result.returncode, -signal.SIGTERM)
        self.assertEqual(os.readlink(self.link), self.old)

    def test_retry_after_interruption_never_sees_a_partial_version(self):
        self.interrupt("build")
        self.assertFalse(os.path.lexists(self.target))
        self.interrupt("selection")
        for path in u.dist.MAC_FILES:
            self.assertEqual((self.target / "MPX.app" / path).read_text(), path)
        self.install()
        self.assertEqual(self.link.resolve(), self.target / "MPX.app")
        self.verify.assert_called_with(self.target / "MPX.app", self.meta)
        self.assertTrue((self.dest / self.old).is_dir())

    def test_racing_empty_build_cannot_be_replaced(self):
        publish = u.publish_mac_build

        def race(staged, target):
            target.mkdir()
            publish(staged, target)

        with patch.object(u, "publish_mac_build", race), self.assertRaises(FileExistsError):
            self.install()
        self.assertEqual(list(self.target.iterdir()), [])
        self.assertEqual(os.readlink(self.link), self.old)

    def test_retry_rejects_a_changed_build(self):
        self.interrupt("selection")
        changed = self.target / "MPX.app/Contents/MacOS/MPX"
        changed.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "Installed release changed"):
            self.install()
        self.assertEqual(changed.read_bytes(), b"changed")
        self.assertEqual(os.readlink(self.link), self.old)


class Updates(unittest.TestCase):
    def test_channel_is_explicit(self):
        with patch.dict(os.environ, {}, clear=True), patch.object(u, "approved") as check:
            for action in ("server", "mac", "package"):
                for flags in ([], ["--follow"]):
                    with patch("sys.argv", ["updates", action, *flags]):
                        u.main()
            check.assert_not_called()
        self.assertEqual(u.select("alpha", TAG), "5")
        self.assertEqual(u.select("nightly", TAG.replace("alpha", "nightly")), "5")
        for tag in ("latest", "v0.3.0", TAG+" ", TAG+"-other", TAG.replace(".5", ".05"),
                    TAG.replace("alpha", "nightly")):
            with self.assertRaises(ValueError):
                u.select("alpha", tag)

    def test_follow_never_overrides_explicit_selection_or_publication(self):
        with patch.dict(os.environ, {"MPX_SIGNERS": "unused"}), patch.object(u, "git") as git, \
             patch.object(os, "umask"):
            for argv in (["package"], ["publish"], ["mac", "--revision", REV],
                         ["server", "--tag", TAG], ["mac", "--merge", MERGE]):
                with patch("sys.argv", ["updates", "--follow", "--channel", "alpha", *argv]), \
                     self.assertRaises(ValueError):
                    u.main()
            git.assert_not_called()

    def test_candidate_must_be_unique_and_in_channel(self):
        one = TAG + " " + PRIOR
        with patch.object(u, "git", side_effect=[REV, MERGE, one]):
            self.assertEqual(u.local_release("alpha"), (REV, MERGE, TAG, PRIOR))
        for tags in ("", one + "\n" + one, one.replace("alpha", "nightly"), TAG + " short"):
            with patch.object(u, "git", side_effect=[REV, MERGE, tags]), self.assertRaises(ValueError):
                u.local_release("alpha")
        with patch.object(u, "git", return_value=MERGE) as git, self.assertRaisesRegex(ValueError, "changed"):
            u.signed_digest(TAG, REV, MERGE, "unused", PRIOR)
        git.assert_called_once()

    def test_signature_binds_both_commits_and_checksums(self):
        payload = (f"object {MERGE}\ntype commit\ntag {TAG}\ntagger test\n\nMPX {TAG} private preview\n\n"
                   f"Reviewed source {REV} in PR #54. SHA256SUMS digest {DIGEST}.\n"
                   "-----BEGIN SSH SIGNATURE-----")
        for body in [payload, payload.replace(REV, PRIOR), payload.replace(MERGE, PRIOR),
                     payload.replace(TAG, TAG+"1"), payload.replace(DIGEST, "0"),
                     payload.replace("Reviewed", "Other\nReviewed")]:
            with patch.object(u, "git", side_effect=[PRIOR, "", body]) as git:
                if body == payload:
                    self.assertEqual(u.signed_digest(TAG, REV, MERGE, "signers"), DIGEST)
                else:
                    with self.assertRaises(ValueError):
                        u.signed_digest(TAG, REV, MERGE, "signers")
                self.assertEqual(git.call_args_list[1].args[-2:], ("verify-tag", PRIOR))

    def test_stale_main(self):
        with patch.object(u.dist, "clean"), patch.object(u.dist, "check_merge"), \
             patch.object(u, "git", return_value=PRIOR):
            with self.assertRaises(ValueError):
                u.approved(REV, MERGE, Path(__file__).resolve())

    def test_configured_app_is_preserved(self):
        with tempfile.TemporaryDirectory() as location:
            dest = Path(location).resolve()
            app = dest / "MPX.app"
            app.mkdir()
            with self.assertRaises(ValueError):
                u.install_mac(None, None, dest, DIGEST)
            self.assertTrue(app.is_dir())

    def test_server_binds_the_verified_predecessor(self):
        args = SimpleNamespace(tag=TAG, action="server", revision=REV, previous=PRIOR, merge=MERGE,
                               follow_object=None, plan=False)
        with patch.object(u, "signed_digest", return_value=DIGEST), patch.object(u, "git") as git, \
             patch.object(u.operator, "verify_git"), patch.object(u.operator, "render"), \
             patch.object(u.operator, "read_pin", return_value={"image":"old"}), \
             patch.object(u.subprocess, "run") as run:
            u.activate(args, {}, None, {}, "signers")
            git.assert_any_call("merge-base", "--is-ancestor", PRIOR, REV)
            self.assertEqual(run.call_args.kwargs["env"]["MPX_EXPECTED_IMAGE"], "old")
            self.assertEqual(run.call_args.args[0][-2:], ["--ensure-image", "--apply"])
            args.previous = ""
            with self.assertRaises(ValueError):
                u.activate(args, {}, None, {}, "signers")
            run.assert_called_once()

    def test_plan_and_changed_release_never_install_the_mac(self):
        args = SimpleNamespace(tag=TAG, action="mac", revision=REV, merge=MERGE, channel="alpha",
                               follow_object=PRIOR, plan=True, prefix=None)
        meta = dict(tag=TAG, platform="arm64")
        with tempfile.TemporaryDirectory() as location, patch.object(u, "install_mac") as install, \
             patch.object(u.dist, "clean"), patch.object(u, "signed_digest", return_value=DIGEST), \
             patch.object(u.dist, "trusted_digest"), patch.object(u.dist, "verify") as verify, \
             patch.object(u, "local_release", return_value=(REV, MERGE, TAG, PRIOR)) as release:
            folder = Path(location)
            for name in ("release.json", "SHA256SUMS", u.dist.mac_name(meta), u.dist.portable_name(meta)):
                (folder / name).write_text(name)
            output = io.StringIO()
            with redirect_stdout(output):
                u.activate(args, meta, folder, {}, "signers")
            verify.assert_called_once()
            self.assertEqual(json.loads(output.getvalue())["checksums"], DIGEST)
            args.plan = False
            release.return_value = (REV, MERGE, TAG, REV)
            with self.assertRaisesRegex(ValueError, "changed"):
                u.activate(args, meta, folder, {}, "signers")
            install.assert_not_called()
            release.return_value = (REV, MERGE, TAG, PRIOR)
            u.activate(args, meta, folder, {}, "signers")
            install.assert_called_once()

    def test_verified_publication_checks_actual_downloads(self):
        from contextlib import ExitStack
        args = SimpleNamespace(channel="alpha", tag=TAG, revision=REV, merge=MERGE)
        meta = dict(tag=TAG, platform="arm64")
        charts = {"mpx.tgz":None, "storage.tgz":None}
        repo = "example/mpx"
        remote = "https://github.com/" + repo
        names = sorted(["SHA256SUMS", "release.json", u.dist.mac_name(meta),
                        u.dist.portable_name(meta), *u.dist.extra_names(meta), *charts])
        assets = [dict(id=i, state="uploaded", name=n, size=len(n))
                  for i,n in enumerate(names, 1)]
        refused = {"public": (False, "public"), "flag": (False, "private"),
                   "visibility": (True, "public")}
        for fault in (*refused, "public_after_readback", "local_only", "tag", "notes", "missing",
                      "bytes", "none"):
            with self.subTest(fault=fault), ExitStack() as stack:
                folder = Path(stack.enter_context(tempfile.TemporaryDirectory()))
                for name in names:
                    (folder / name).write_text(name)
                draft = dict(id=100, tag_name=TAG, name="MPX " + TAG + " · Private preview",
                             body="changed" if fault == "notes" else "notes",
                             assets=assets[1:] if fault == "missing" else assets,
                             draft=True, prerelease=True)
                releases = []
                calls = []
                def simulate(cmd, **kwargs):
                    calls.append(cmd)
                    if cmd[1] == "release":
                        self.assertIn("--draft", cmd)
                        self.assertIn("--verify-tag", cmd)
                        releases.append(draft)
                        return b""
                    path = cmd[4].removeprefix("repos/" + repo)
                    if "/assets/" in path:
                        name = names[int(path.split("/")[-1])-1]
                        return b"wrong" if fault == "bytes" else name.encode()
                    if path == "":
                        private, visibility = refused.get(fault, (True, "private"))
                        if fault == "public_after_readback" and any("/assets/" in c[4] for c in calls):
                            private, visibility = refused["public"]
                        result = dict(private=private, visibility=visibility, archived=False,
                                      fork=False, full_name=repo, permissions=dict(admin=True))
                    elif path == "/branches/main":
                        result = {"commit":{"sha":MERGE}}
                    elif path == "/git/ref/tags/" + TAG:
                        result = {"object":{"sha":PRIOR if fault == "tag" else REV}}
                    elif path.startswith("/releases?"):
                        result = releases
                    else:
                        self.assertEqual(path, "/releases/100")
                        if "PATCH" in cmd:
                            self.assertIn("prerelease=true", cmd)
                            self.assertIn("make_latest=false", cmd)
                            draft["draft"] = False
                        for a in draft["assets"]:
                            a["download_count"] = a.get("download_count", 0)+1
                        result = draft
                    return json.dumps(result).encode()
                stack.enter_context(patch.dict(os.environ, {"MPX_PRIVATE_REPO":repo, "GH_HOST":"github.com"}))
                stack.enter_context(patch.object(u, "git", side_effect=lambda *a:remote if a[0]=="remote" else REV))
                stack.enter_context(patch.object(u, "signed_digest", return_value=DIGEST))
                stack.enter_context(patch.object(u.dist, "verify",
                                                 return_value=None if fault == "local_only" else PRIOR))
                stack.enter_context(patch.object(u.dist, "release_notes", return_value="notes"))
                stack.enter_context(patch.object(u.subprocess, "check_output", side_effect=simulate))
                if fault == "none":
                    u.publish(args, meta, folder, charts, "signers")
                    self.assertFalse(draft["draft"])
                    self.assertEqual(sum("/assets/" in c[4] for c in calls), 16)
                    u.publish(args, meta, folder, charts, "signers")
                    self.assertEqual(len(releases), 1)
                    self.assertEqual(sum("PATCH" in c for c in calls), 1)
                else:
                    with self.assertRaises(ValueError):
                        u.publish(args, meta, folder, charts, "signers")
                    self.assertFalse(any("PATCH" in c for c in calls))
                    if fault == "local_only":
                        self.assertEqual(calls, [])
                    elif fault in refused:
                        self.assertEqual(calls, [["gh", "api", "--hostname", "github.com", "repos/" + repo]])
                    elif fault == "public_after_readback":
                        self.assertEqual(len(releases), 1)
                        self.assertTrue(draft["draft"])
                        self.assertEqual(sum("/assets/" in c[4] for c in calls), len(names))
                    elif fault == "tag":
                        self.assertEqual(releases, [])


@unittest.skipUnless(all(shutil.which(tool) for tool in ("git", "ssh-keygen", "helm", "yq")),
                     "Signed release rehearsal requires Git SSH signing, Helm and yq")
class SignedRelease(unittest.TestCase):
    def test_offline_server_plan_with_ephemeral_signer_and_real_chart(self):
        # This repository has no remote, credential helpers, hooks or operator transport.
        with tempfile.TemporaryDirectory() as temp:
            home = Path(temp).resolve()
            repo = home / "worktree"
            repo.mkdir()
            key = home / "test-signer"
            policy = home / "allowed"
            env = dict(PATH=os.environ["PATH"], HOME=str(home), GIT_CONFIG_NOSYSTEM="1",
                       GIT_CONFIG_GLOBAL=os.devnull, MPX_SIGNERS=str(policy))

            def run(*cmd, success=True):
                result = subprocess.run(cmd, cwd=repo, env=env, input="", capture_output=True,
                                        text=True, timeout=30)
                self.assertEqual(result.returncode == 0, success, result.stderr)
                return result.stdout.strip()

            def git(*args):
                return run("git", "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
                           "-c", "gpg.format=ssh", "-c", "user.signingkey=" + str(key), *args)

            run("ssh-keygen", "-q", "-t", "ed25519", "-C", "fixture", "-N", "", "-f", key)
            trusted = "fixture " + key.with_suffix(".pub").read_text()
            policy.write_text(trusted)
            git("init", "-q", "--template=", "--object-format=sha1")
            for path in ("tools/updates.py", "tools/distribute.py", "tools/version.py", "src/version.rs",
                         "README.md", "mpx/__init__.py", "packaging/macos/Info.plist",
                         "packaging/macos/desktop.cjs", "deploy/mpx-storage/Chart.yaml",
                         "deploy/flux/library.yaml.in", "deploy/reconcile.py"):
                (repo / path).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(u.ROOT / path, repo / path)
            shutil.copytree(u.ROOT / "deploy/mpx", repo / "deploy/mpx")
            old = "localhost/mpx@sha256:" + "c" * 64
            pin = dict(source=PRIOR, image=old, archive=DIGEST, manifest=DIGEST)
            pin_file = repo / u.operator.PIN
            pin_file.write_text(json.dumps(pin))
            git("add", ".")
            git("commit", "-q", "-S", "-m", "Previous installation")
            previous = git("rev-parse", "HEAD")
            git("commit", "-q", "-S", "--allow-empty", "-m", "Source")
            pin.update(source=git("rev-parse", "HEAD"), image="localhost/mpx@sha256:" + "e" * 64)
            rendered = run("helm", "template", "library", "deploy/mpx", "--namespace", "mpx",
                           "--set-string", "storage=library", "--set-string", "image=" + pin["image"])
            pin["manifest"] = u.dist.sha((rendered + "\n").encode())
            pin_file.write_text(json.dumps(pin))
            git("commit", "-q", "-S", "-am", "Pin")
            head = git("rev-parse", "HEAD")
            merge = git("commit-tree", "HEAD^{tree}", "-p", previous, "-p", head, "-m", "Merge")
            git("update-ref", "refs/remotes/origin/main", merge)
            tag = u.dist.assets(repo, head, "1")[0]["tag"]
            msg = (f"MPX {tag} private preview\n\nReviewed source {head} in PR #1. "
                   f"SHA256SUMS digest {DIGEST}.")
            git("tag", "-s", tag, merge, "-m", msg)
            command = [sys.executable, "-IB", "tools/updates.py", "server", "--channel", "alpha",
                       "--plan", "--previous", previous]
            expected = dict(target="server", tag=tag, revision=head, merge=merge, checksums=DIGEST,
                            previous=previous, previousImage=old, pin=pin)
            self.assertEqual(json.loads(run(*command, "--follow")), expected)
            nightly = [*command]
            nightly[nightly.index("alpha")] = "nightly"
            self.assertFalse(run(*nightly, "--follow", success=False))
            other = tag.replace("alpha", "nightly")
            git("tag", "-a", other, merge, "-m", msg.replace(tag, other))
            self.assertFalse(run(*nightly, "--follow", success=False))
            fixed = ["--tag", tag, "--revision", head, "--merge", merge]
            self.assertEqual(json.loads(run(*command, *fixed)), expected)
            policy.write_text("")
            self.assertFalse(run(*command, "--follow", success=False))
            policy.write_text(trusted)
            git("tag", tag[:-1] + "2", merge)
            self.assertFalse(run(*command, "--follow", success=False))
            self.assertEqual(json.loads(run(*command, *fixed)), expected)
