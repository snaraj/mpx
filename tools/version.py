"""Check release metadata against the native application version."""
import plistlib
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NUMBER = r"(?:0|[1-9][0-9]*)"
CORE = rf"{NUMBER}\.{NUMBER}\.{NUMBER}"


def version(root=ROOT):
    match = re.fullmatch(rf'pub const VERSION: &str = "({CORE})";\n',
                         (root / "src/version.rs").read_text())
    if not match:
        raise ValueError("Use a canonical MAJOR.MINOR.PATCH release number")
    return match[1]


def check(root=ROOT):
    expected = version(root)
    checks = {
        "deploy/mpx/Chart.yaml": f'appVersion: "{expected}"',
        "README.md": "# MPX " + expected,
        "mpx/__init__.py": f'__version__ = "{expected}"',
        "packaging/macos/desktop.cjs": f"version:'{expected}'",
        "deploy/flux/library.yaml.in": f'mpx.local/version: "{expected}"',
    }
    for path, marker in checks.items():
        if marker not in (root / path).read_text():
            raise ValueError("Application version drift in " + path)
    plist = plistlib.loads((root / "packaging/macos/Info.plist").read_bytes())
    if plist["CFBundleShortVersionString"] != expected or not re.fullmatch(
            r"[1-9][0-9]*", plist["CFBundleVersion"]):
        raise ValueError("Bundle release or build number mismatch")
    for chart in ("mpx", "mpx-storage"):
        if not re.search(rf"^version: {CORE}$", (root / "deploy" / chart / "Chart.yaml").read_text(), re.M):
            raise ValueError("Invalid chart version")
    return expected


if __name__ == "__main__":
    print(check())
