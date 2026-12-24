#!/usr/bin/env python3
"""Writes the licences of everything compiled into the hazel-cms binary, for the release archives and the image.

    (cd admin && npm ci) && scripts/third-party-notices.py --target x86_64-unknown-linux-musl > THIRD-PARTY-NOTICES.txt

Covers the Rust crates of `hazel-cms-server` for that target, the npm packages in the embedded admin build, and
what those packages bundle themselves (scripts/licenses/). Needs only Python, cargo and admin/node_modules.
"""

import argparse
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MODULES = ROOT / "admin" / "node_modules"
PREFIXES = ("licen", "copying", "notice", "unlicense", "copyright")
# Of these only their own code reaches the browser: their dependencies are compilers and build tools.
BUILD_TOOLS = {"@tiaforge-ui/sinter", "@tiaforge-ui/temper"}


def texts(folder):
    files = sorted(f for f in folder.iterdir() if f.is_file() and f.name.lower().startswith(PREFIXES))
    return [f.read_text("utf-8", "replace").replace("\r\n", "\n").strip() for f in files]


def crates(target):
    command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]
    meta = json.loads(subprocess.check_output(command, cwd=ROOT))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo = [i for i, p in packages.items() if p["name"] == "hazel-cms-server"]
    seen = set()
    while todo:
        node = todo.pop()
        if node in seen:
            continue
        seen.add(node)
        todo += [d["pkg"] for d in nodes[node]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    for package in (packages[i] for i in seen):
        if package["source"]:  # not hazel-cms's own
            yield package["name"], package["version"], package["license"], texts(Path(package["manifest_path"]).parent)


def npm_packages():
    todo = list(json.loads((ROOT / "admin" / "package.json").read_text())["dependencies"])
    seen = set()
    while todo:
        name = todo.pop()
        if name in seen:
            continue
        seen.add(name)
        package = json.loads((MODULES / name / "package.json").read_text())
        if name not in BUILD_TOOLS:
            todo += package.get("dependencies", {})
        yield name, package["version"], package["license"], texts(MODULES / name)


def bundled():
    parser = (MODULES / "@tiaforge-ui" / "sinter-markdown" / "sinter" / "parser.js").read_text()[:1000]
    for file in sorted((ROOT / "scripts" / "licenses").glob("*.txt")):
        if file.stem not in parser:
            sys.exit(f"sinter-markdown no longer bundles {file.stem}: update scripts/licenses/")
        name, version = file.stem.rsplit(" ", 1)
        yield name, version, "MIT", [file.read_text().strip()]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--target", default="x86_64-unknown-linux-musl")
    target = parser.parse_args().target

    sections = [
        ("Rust crates", sorted(crates(target))),
        ("In the admin (npm packages)", sorted([*npm_packages(), *bundled()])),
    ]
    holders = {}
    print("hazel-cms includes the software listed here, under the licences listed here.")
    for title, items in sections:
        print(f"\n\n{title}\n{'=' * len(title)}\n")
        for name, version, licence, found in items:
            if not licence and not found:
                sys.exit(f"{name} {version} names no licence")
            print(f"{name} {version}: {licence or 'see below'}")
            for text in found:
                holders.setdefault(text, []).append(f"{name} {version}")
    print("\n\nLicence texts\n=============")
    for text, names in sorted(holders.items(), key=lambda entry: entry[1]):
        print(f"\n{'-' * 80}\n{', '.join(names)}\n\n{text}")


if __name__ == "__main__":
    main()
