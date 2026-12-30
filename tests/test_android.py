"""Offline APK policy and payload checks. Real toolchain use is explicit."""
import base64
import hashlib
import os
from pathlib import Path
import re
import runpy
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ET
import zipfile

ROOT = Path(__file__).resolve().parents[1]
ANDROID = ROOT / "packaging/android"
BUILD = runpy.run_path(str(ANDROID / "build.py"))
A = "{http://schemas.android.com/apk/res/android}"


class AndroidTests(unittest.TestCase):
    def test_manifest(self):
        manifest = ET.parse(ANDROID / "AndroidManifest.xml").getroot()
        self.assertEqual(manifest.get("package"), "local.mpx.portable")
        self.assertEqual(manifest.get(A + "versionCode"), "10")
        self.assertEqual(manifest.get(A + "versionName"), "0.8.0")
        self.assertEqual([n.tag for n in manifest], ["uses-sdk", "application"])
        sdk, app = manifest
        self.assertEqual(sdk.get(A + "minSdkVersion"), "28")
        self.assertEqual(sdk.get(A + "targetSdkVersion"), "35")
        for flag in ("debuggable", "allowBackup", "fullBackupContent", "usesCleartextTraffic"):
            self.assertEqual(app.get(A + flag), "false")
        self.assertEqual(app.get(A + "dataExtractionRules"), "@xml/extraction")
        rules = ET.parse(ANDROID / "res/xml/extraction.xml").getroot()
        for channel in ("cloud-backup", "device-transfer"):
            self.assertEqual({e.get("domain") for e in rules.find(channel)
                              if e.tag == "exclude" and e.get("path") == "."},
                             {"root", "file", "database", "sharedpref"})
        self.assertEqual(app.get(A + "icon"), "@drawable/icon")
        icon = ET.parse(ANDROID / "res/drawable/icon.xml").getroot()
        self.assertEqual([icon.tag, *(layer.tag for layer in icon)],
                         ["adaptive-icon", "background", "foreground", "monochrome"])
        layers = [layer.get(A + "drawable").removeprefix("@drawable/") for layer in icon]
        self.assertEqual({"icon", *layers}, set(BUILD["ICON"]))
        self.assertEqual({path.stem for path in (ANDROID / "res/drawable").iterdir()}, set(BUILD["ICON"]))
        self.assertEqual([n.tag for n in app], ["activity"])
        activity, = app
        self.assertEqual(activity.get(A + "name"), ".PlayerActivity")
        self.assertEqual([(n.tag, n.get(A + "name")) for n in activity.iter() if n is not activity],
                         [("intent-filter", None), ("action", "android.intent.action.MAIN"),
                          ("category", "android.intent.category.LAUNCHER")])

    def test_webview_and_picker_boundaries(self):
        source = (ANDROID / "PlayerActivity.java").read_text()
        for required in ('open("MPX Portable.html")', 'loadDataWithBaseURL(PAGE, html',
                         'setBlockNetworkLoads(true)', 'setDomStorageEnabled(true)',
                         'shouldOverrideUrlLoading', 'shouldInterceptRequest', 'MIXED_CONTENT_NEVER_ALLOW',
                         'ACTION_OPEN_DOCUMENT', 'CATEGORY_OPENABLE', 'EXTRA_LOCAL_ONLY, true',
                         'EXTRA_ALLOW_MULTIPLE, true', 'FLAG_GRANT_READ_URI_PERMISSION',
                         '!"content".equals(uri.getScheme())', 'DocumentsContract.isDocumentUri',
                         'checkUriPermission(', 'count > 1024', 'clip.getItemAt(i).getUri()',
                         'pending = null;', 'complete(null);', 'player.destroy()'):
            self.assertIn(required, source)
        for flag in ("FileAccess", "ContentAccess", "FileAccessFromFileURLs", "UniversalAccessFromFileURLs"):
            self.assertIn("setAllow" + flag + "(false)", source)
        for forbidden in ("getIntent(", "loadUrl(", "evaluateJavascript(", "addJavascriptInterface",
                          "setWebContentsDebuggingEnabled", "takePersistableUriPermission",
                          "FLAG_GRANT_WRITE", "ACTION_OPEN_DOCUMENT_TREE", "openOutputStream("):
            self.assertNotIn(forbidden, source)

    def test_only_initial_main_frame_data_can_bypass_interception(self):
        source = (ANDROID / "PlayerActivity.java").read_text()
        client = source.split("new WebViewClient() {", 1)[1].split("player.setWebChromeClient", 1)[0]
        code = " ".join(re.sub(r"//[^\n]*", "", client).split())
        self.assertIn("private final AtomicBoolean opening = new AtomicBoolean(true);", code)
        self.assertIn("shouldOverrideUrlLoading(WebView view, WebResourceRequest request) { return true; }", code)
        self.assertIn('shouldInterceptRequest(WebView view, WebResourceRequest request) { '
                      'if (request.isForMainFrame() && "data".equals(request.getUrl().getScheme()) '
                      '&& opening.compareAndSet(true, false)) { return null; } '
                      'return new WebResourceResponse("text/plain", "UTF-8", 403, "Blocked", null, null); }', code)
        self.assertIn("onPageFinished(WebView view, String url) { opening.set(false); }", code)

    def test_embedded_player_keeps_portable_integrity(self):
        original = runpy.run_path(str(ROOT / "tools/bundle.py"))["render"]()
        page = BUILD["portable"]().decode("utf-8")
        for tag in ("script", "style"):
            pattern = f"<{tag}>(.*?)</{tag}>"
            body, = re.findall(pattern, page, re.S)
            self.assertEqual([body], re.findall(pattern, original, re.S))
            digest = base64.b64encode(hashlib.sha256(body.encode()).digest()).decode()
            self.assertIn(f"{tag}-src 'sha256-{digest}'", page)
        for rule in ("default-src 'none'", "connect-src 'none'", "media-src blob:", "img-src blob:"):
            self.assertIn(rule, page)
        self.assertIn('<section id="welcome" data-drop>', original)
        self.assertIn('<section id="welcome">', page)
        self.assertNotIn('data-drop>', page)
        self.assertNotIn('You can also drop them here.', page)
        self.assertIn('Choose local tracks and optional cover images.', page)
        self.assertIn('<span hidden><button id="openFolder" disabled>', page)
        self.assertIn('<input type="file" id="files" multiple hidden>', page)
        # The tab icon is written into the page itself. Nothing may be fetched.
        icon = base64.b64encode((ROOT / "web/favicon.svg").read_bytes()).decode()
        rest = page.replace(f'<link rel="icon" href="data:image/svg+xml;base64,{icon}">', "")
        self.assertLess(len(rest), len(page))
        self.assertNotRegex(rest, r'''(?i)\b(?:src|href)=["'](?!#)''')
        self.assertNotIn("data:", rest.replace("img-src blob: data:;", ""))

    def test_exact_apk_payload(self):
        # Exercise the APK ZIP gate in isolation, without compiling or loading a DEX.
        page = BUILD["portable"]()
        with TemporaryDirectory() as directory:
            path = Path(directory) / "test.apk"
            resources = {p.relative_to(ANDROID).as_posix(): p.read_bytes()
                         for p in (ANDROID / "res").rglob("*.xml")}

            def package(omit=None):
                with zipfile.ZipFile(path, "w") as archive:
                    archive.writestr("AndroidManifest.xml", (ANDROID / "AndroidManifest.xml").read_bytes())
                    archive.writestr("resources.arsc", b"")
                    archive.writestr("classes.dex", b"dex\n")
                    archive.writestr("assets/MPX Portable.html", page)
                    for name, data in resources.items():
                        if name != omit:
                            archive.writestr(name, data)

            verify = BUILD["verify_payload"]
            for name in resources:
                with self.subTest(missing=name):
                    package(omit=name)
                    with self.assertRaisesRegex(ValueError, "Missing APK resource"):
                        verify(path, page)
            package()
            verify(path, page)
            with self.assertRaisesRegex(ValueError, "asset changed"):
                verify(path, page + b" ")
            with zipfile.ZipFile(path, "a") as archive:
                archive.writestr("assets/unexpected", b"")
            with self.assertRaisesRegex(ValueError, "Unexpected APK assets"):
                verify(path, page)

    def test_build_fails_closed(self):
        with TemporaryDirectory() as directory, patch.object(os, "environ", {}):
            out = Path(directory) / "MPX.apk"
            with self.assertRaisesRegex(ValueError, "android.jar"):
                BUILD["toolchain"](directory, directory)
            with self.assertRaisesRegex(ValueError, "Signing requires"):
                BUILD["build"]({}, out, sign=True)
            self.assertFalse(out.exists())
            out.write_bytes(b"previous")
            with self.assertRaisesRegex(ValueError, "new .apk"):
                BUILD["build"]({}, out)
            self.assertEqual(out.read_bytes(), b"previous")

    @unittest.skipUnless(os.environ.get("MPX_ANDROID_TEST_BUILD") == "1", "real Android tools opt-in")
    def test_real_unsigned_apk(self):
        tools = BUILD["toolchain"](os.environ.get("ANDROID_HOME"), os.environ.get("JAVA_HOME"))
        with TemporaryDirectory() as directory:
            out = Path(directory) / "MPX.apk"
            BUILD["build"](tools, out)
            BUILD["verify_payload"](out, BUILD["portable"]())


if __name__ == "__main__":
    unittest.main()
