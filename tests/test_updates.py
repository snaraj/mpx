import importlib.util
import os
from pathlib import Path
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


class Updates(unittest.TestCase):
    def test_channel_is_explicit(self):
        with patch.dict(os.environ, {}, clear=True), patch.object(u, "approved") as check:
            for action in ("server", "mac", "package"):
                with patch("sys.argv", ["updates", action]):
                    u.main()
            check.assert_not_called()
        self.assertEqual(u.select("alpha", TAG), "5")
        self.assertEqual(u.select("nightly", TAG.replace("alpha", "nightly")), "5")
        for tag in ("latest", "v0.3.0", TAG+" ", TAG+"-other", TAG.replace(".5", ".05"),
                    TAG.replace("alpha", "nightly")):
            with self.assertRaises(ValueError):
                u.select("alpha", tag)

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
        args = SimpleNamespace(tag=TAG, action="server", revision=REV, previous=PRIOR, merge=MERGE)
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

    def test_verified_publication_checks_actual_downloads(self):
        import json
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
        for fault in ("private", "tag", "notes", "missing", "bytes", "none"):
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
                        result = dict(private=fault!="private", visibility="private", archived=False,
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
                stack.enter_context(patch.object(u.dist, "verify", return_value=PRIOR))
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
                    if fault in ("private","tag"):
                        self.assertEqual(releases, [])
