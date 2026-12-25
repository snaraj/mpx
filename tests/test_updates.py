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
