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
    checks = [
        ("deploy/mpx/Chart.yaml", r'^appVersion: "([^"]*)"$', 1),
        ("README.md", r'^# MPX (.*)$', 1),
        ("mpx/__init__.py", r'^__version__ = "([^"]*)"$', 1),
        ("packaging/macos/desktop.cjs", r"version:'([^']*)'", 1),
        ("deploy/flux/library.yaml.in", r'^ +mpx\.local/version: "([^"]*)"$', 2),
    ]
    for path, pattern, count in checks:
        if re.findall(pattern, (root / path).read_text(), re.M) != [expected] * count:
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
