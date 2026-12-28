"""Build MPX for Android offline with a local JDK and Android SDK."""
import argparse
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
ASSET = "MPX Portable.html"
TOOLS = "35.0.0"
ICON = ("icon", "icon_sky", "icon_wizard", "icon_mono")
KEY_VARS = ("MPX_ANDROID_KEYSTORE", "MPX_ANDROID_ALIAS", "MPX_ANDROID_STORE_PASS", "MPX_ANDROID_KEY_PASS")


def portable():
    # Only adjust the picker controls. Retain the exact hash-pinned JS and CSS.
    page = runpy.run_path(str(ROOT / "tools/bundle.py"))["render"]()
    for before, after in (
        ('<button id="openFolder">', '<span hidden><button id="openFolder" disabled>'),
        ('Open folder</button>', 'Open folder</button></span>'),
        ('<section id="welcome" data-drop>', '<section id="welcome">'),
        ('Choose a music folder or tracks.<span class="dropHint"> You can also drop them here.</span>',
         'Choose local tracks and optional cover images.'),
    ):
        if page.count(before) != 1:
            raise ValueError("Review Portable picker markup before building Android")
        page = page.replace(before, after)
    return page.encode("utf-8")


def toolchain(sdk, jdk, version=TOOLS):
    if not sdk or not jdk:
        raise ValueError("Specify ANDROID_HOME and JAVA_HOME or pass --sdk and --jdk")
    if not version or not all(n.isascii() and n.isdigit() for n in version.split(".")):
        raise ValueError("Expected a numeric Build Tools version")
    sdk, jdk = Path(sdk).resolve(), Path(jdk).resolve()
    tools = {name: jdk / "bin" / name for name in ("java", "javac")}
    tools.update({name: sdk / "build-tools" / version / name
                  for name in ("aapt2", "d8", "zipalign", "apksigner")})
    missing = [name for name, path in tools.items() if not path.is_file() or not os.access(path, os.X_OK)]
    tools["jar"] = sdk / "platforms/android-35/android.jar"
    if not tools["jar"].is_file():
        missing.append("platforms/android-35/android.jar")
    if missing:
        raise ValueError("Missing local build inputs: " + ", ".join(missing))
    return tools


def verify_payload(apk, page):
    with zipfile.ZipFile(apk) as archive:
        names = set(archive.namelist())
        required = {"AndroidManifest.xml", "resources.arsc", "classes.dex"}
        if len(names) != len(archive.infolist()) or not required <= names:
            raise ValueError("Invalid APK contents")
        if [name for name in names if name.startswith("assets/")] != ["assets/" + ASSET]:
            raise ValueError("Unexpected APK assets")
        resources = {"res/xml/extraction.xml", *(f"res/drawable/{name}.xml" for name in ICON)}
        if not resources <= names:
            raise ValueError("Missing APK resource")
        if names != required | resources | {"assets/" + ASSET}:
            raise ValueError("Unexpected APK entry")
        if archive.read("assets/" + ASSET) != page:
            raise ValueError("Player asset changed")
        if not archive.read("classes.dex").startswith(b"dex\n") or archive.testzip():
            raise ValueError("Invalid APK bytecode or compressed data")


def build(tools, out, sign=False):
    out = Path(out).absolute()
    if out.suffix != ".apk" or out.exists() or out.is_symlink():
        raise ValueError("Choose a new .apk output path")
    if sign and not all(os.environ.get(k) for k in KEY_VARS):
        raise ValueError("Signing requires " + ", ".join(KEY_VARS))
    page = portable()
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".mpx-build-", dir=out.parent) as temp:
        work = Path(temp)
        env = dict(HOME=temp, TMPDIR=temp, JAVA_HOME=str(tools["java"].parent.parent),
                   PATH=str(tools["java"].parent) + os.pathsep + os.defpath,
                   LANG="C", LC_ALL="C")

        def run(name, *args):
            subprocess.run([tools[name], *args], cwd=work, env=env, check=True,
                           stdin=subprocess.DEVNULL)

        for folder in ("classes", "dex", "assets"):
            (work / folder).mkdir()
        (work / "assets" / ASSET).write_bytes(page)
        run("aapt2", "compile", "--dir", HERE / "res", "-o", "res.zip")
        run("aapt2", "link", "-I", tools["jar"], "--manifest", HERE / "AndroidManifest.xml",
            "-A", "assets", "-o", "base.apk", "res.zip")
        run("javac", "--release", "8", "-encoding", "UTF-8", "-proc:none", "-g:none",
            "-classpath", tools["jar"], "-d", "classes", HERE / "PlayerActivity.java")
        classes = sorted((work / "classes").rglob("*.class"))
        run("d8", "--release", "--min-api", "28", "--lib", tools["jar"], "--output", "dex", *classes)
        with zipfile.ZipFile(work / "base.apk", "a") as archive:
            archive.write(work / "dex/classes.dex", "classes.dex", compress_type=zipfile.ZIP_DEFLATED)
        run("zipalign", "4", "base.apk", "aligned.apk")
        result = work / "aligned.apk"
        if sign:
            # Never expose passwords to build tools, command arguments or logs.
            store, alias, store_pass, key_pass = KEY_VARS
            signed = work / "signed.apk"
            cmd = [tools["apksigner"], "sign", "--ks", Path(os.environ[store]).absolute(),
                   "--ks-key-alias", os.environ[alias], "--ks-pass", "env:" + store_pass,
                   "--key-pass", "env:" + key_pass, "--v1-signing-enabled", "false",
                   "--v2-signing-enabled", "true", "--v4-signing-enabled", "false",
                   "--out", signed, result]
            status = subprocess.run(cmd, cwd=work, stdin=subprocess.DEVNULL,
                                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                    env={**env, **{k: os.environ[k] for k in (store_pass, key_pass)}})
            if status.returncode:
                raise ValueError("APK signing failed. Check the external keystore and environment.")
            run("apksigner", "verify", signed)
            result = signed
        run("zipalign", "-c", "4", result)
        verify_payload(result, page)
        # Stage beside the destination so publication never overwrites a previous build.
        os.link(result, out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", default=os.environ.get("ANDROID_HOME"))
    parser.add_argument("--jdk", default=os.environ.get("JAVA_HOME"))
    parser.add_argument("--build-tools", default=TOOLS)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--sign", action="store_true", help="Use the owner's external signing inputs")
    args = parser.parse_args()
    try:
        build(toolchain(args.sdk, args.jdk, args.build_tools), args.out, args.sign)
    except (ValueError, OSError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        parser.exit(1, f"Android build failed: {error}\n")
    print("Verified signed APK" if args.sign else "Verified unsigned APK. Sign before installing.")


if __name__ == "__main__":
    main()
