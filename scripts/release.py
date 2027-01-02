#!/usr/bin/env python3
"""Sets the version of a release, for .github/workflows/release.yml.

  scripts/release.py 0.3.0          # every place that names the version, and the changelog's section
  scripts/release.py --notes 0.3.0  # prints that section, the notes of the GitHub release

"Unreleased" in CHANGELOG.md becomes the version's section. A repository that is at the version
already (with its section) stays as it is.
"""

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SEMVER = r"(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?"


def fail(message: str):
    sys.exit(f"::error::{message}")


def section(changelog: str, name: str) -> str:
    """What is below `## name`, up to the next version."""
    found = re.search(rf"^## {re.escape(name)}\n(.*?)(?=^## |\Z)", changelog, re.M | re.S)
    return found[1].strip() if found else ""


def replace(path: str, pattern: str, new: str, times: int) -> None:
    """Replaces `pattern`, which must be there `times` times: otherwise a place was missed."""
    file = ROOT / path
    text, n = re.subn(pattern, lambda _: new, file.read_text(), flags=re.M)
    if n != times:
        fail(f"{path}: expected {times} of {pattern}, found {n}")
    file.write_text(text)


def main() -> None:
    args = sys.argv[1:]
    notes = args[:1] == ["--notes"]
    if notes:
        args = args[1:]
    if len(args) != 1 or not re.fullmatch(SEMVER, args[0]):
        fail("name one version, such as 0.3.0 or 0.3.0-rc.1")
    version = args[0]
    changelog = (ROOT / "CHANGELOG.md").read_text()

    if notes:
        text = section(changelog, version)
        if not text:
            fail(f"CHANGELOG.md has no section {version}")
        print(text)
        return

    if not section(changelog, version):
        if not section(changelog, "Unreleased"):
            fail(f"CHANGELOG.md has neither a section {version} nor anything under Unreleased")
        replace("CHANGELOG.md", r"^## Unreleased$", f"## {version}", 1)

    cargo = (ROOT / "Cargo.toml").read_text()
    current = re.search(r'^\[workspace\.package\]\n(?:[^\[]*\n)?version = "([^"]+)"', cargo, re.M)
    if not current:
        fail("Cargo.toml has no [workspace.package] version")
    old = current[1]
    if old == version:
        return
    was = re.escape(old)
    replace("Cargo.toml", rf'^version = "{was}"', f'version = "{version}"', 1)
    crates = len(re.findall(r"^hazel-cms[a-z-]* = \{ path", cargo, re.M))
    replace("Cargo.toml", rf'(?<=", )version = "{was}"', f'version = "{version}"', crates)
    replace("docs/events.md", rf"(?<=^User-Agent: hazel-cms/){was}$", version, 1)
    replace("admin/specs/admin.json", rf'(?<="version": "){was}(?=")', version, 1)
    replace("admin/live/package.json", rf'(?<=^  "version": "){was}(?=",$)', version, 1)
    for spec in ["admin/specs/admin.json", "examples/site/specs/public.json", "examples/starter/specs/hazel.json"]:
        replace(spec, rf'(?<="x-hazel-version": "){was}(?=")', version, 1)
    replace("examples/starter/compose.yaml", rf"(?<=ghcr\.io/tiavision/hazel-cms:){was}$", version, 1)
    subprocess.run(["cargo", "update", "--workspace", "--quiet"], cwd=ROOT, check=True)


main()
