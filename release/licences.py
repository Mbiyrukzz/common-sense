"""Prints the licences of all libraries that are in `cns`, and in the native programs that it makes.

usage: licences.py <target>..., as in x86_64-unknown-linux-gnu, for each system that these programs can be for

It fails if a library has no text for its licence, or one that somebody should look at first.
"""

import json
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

# All of these allow any use, as long as their text goes along.
FINE = {"0BSD", "MIT", "MIT-0", "Apache-2.0", "ISC", "BSD-2-Clause", "BSD-3-Clause", "Zlib", "Unicode-3.0", "Unlicense"}
NAMES = ("LICENSE", "LICENCE", "UNLICENSE", "COPYING", "COPYRIGHT", "NOTICE")
LINE = "=" * 80


def libraries(targets):
    """All packages by others whose code ends up in `cns` or in a native program."""
    where = [part for target in targets for part in ("--filter-platform", target)]
    data = json.loads(cargo("metadata", "--locked", "--format-version", "1", *where))
    packages = {(package["name"], package["version"]): package for package in data["packages"]}
    names = set()
    for target in targets:
        # Only this knows which parts of a library are on. What only builds something, or tests it, is not in the result.
        which = ["--package", "cns-cli", "--package", "cns-runtime", "--edges", "normal", "--target", target]
        lines = cargo("tree", "--locked", *which, "--prefix", "none", "--format", "{p}").splitlines()
        names.update(tuple(line.split()[:2]) for line in lines if line)
    found = [packages[name, version.removeprefix("v")] for name, version in names]
    # Ours come from no registry.
    return sorted((package for package in found if package["source"]), key=lambda package: package["name"])


def cargo(*args):
    return subprocess.run(["cargo", *args], check=True, stdout=subprocess.PIPE, text=True).stdout


def texts(package):
    """Also those of what the package contains itself, such as a library in C."""
    folder = Path(package["manifest_path"]).parent
    files = (path for path in folder.rglob("*") if path.name.upper().startswith(NAMES) and path.is_file())
    # Some are the source of a program, such as `license.rs`.
    files = (path for path in files if path.suffix.lower() in ("", ".txt", ".md") or path.stem.isupper())
    return [path.read_text(encoding="utf-8").strip() for path in sorted(files)]


def main():
    users = defaultdict(list)
    problems = []
    all = libraries(sys.argv[1:])
    for package in all:
        name = f"{package['name']} {package['version']}"
        licence = package["license"] or "nothing"
        unknown = set(re.split(r"[\s()/]+|\bAND\b|\bOR\b", licence)) - FINE - {""}
        if unknown:
            problems.append(f"{name} has the licence {licence}")
        found = texts(package)
        if not found:
            problems.append(f"{name} has no text for its licence")
        for text in dict.fromkeys(found):
            users[text].append(name)
    if problems:
        sys.exit("\n".join(problems))

    print("These libraries are in `cns`. Native programs contain those that they need, so this file has to")
    print("go along if you give them to others. SQLite is in both too, and belongs to nobody. What Rust")
    print("itself brings is in `rust-standard-library.html`.\n")
    for package in all:
        print(f"  {package['name']} {package['version']}: {package['license']}")
    for text, names in users.items():
        print(f"\n{LINE}\n{', '.join(names)}\n{LINE}\n\n{text}")


main()
