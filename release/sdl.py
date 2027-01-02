"""Loads SDL for Android into `target/systems/android/sdl`, and for Windows into `target/systems/windows/sdl`. With `android` or `windows`
after its name, it only loads that one. Everything stays in `target/downloads`, and is only needed once.

For Android, this is a library, and the part in Java that Android starts. `cns` puts both into every app. SDL's own package has the part
in Java as it comes out of Java's compiler. Phones want another form, and `d8` by Google makes that, so this needs `java`. The
downloads have 17 and 21 MB.

For Windows, it is one file as its makers have it, which `cns` puts next to each program that uses it. The download has 1 MB.
"""

import hashlib
import io
import shutil
import struct
import subprocess
import sys
import urllib.request
import zipfile
from pathlib import Path

VERSION = "3.4.22"
# Each with its SHA-256, which are those that its makers show.
PLACE = f"https://github.com/libsdl-org/SDL/releases/download/release-{VERSION}"
FOR_ANDROID = (
    f"{PLACE}/SDL3-devel-{VERSION}-android.zip",
    "803fe14168ce74c638b16a1188d845e893cc52f934795af4cd934861907c3907",
)
FOR_WINDOWS = (
    f"{PLACE}/SDL3-{VERSION}-win32-x64.zip",
    "274a51d063f1e66dc4a529af80e52e5f9de382be3f045b84f0560d76b277f417",
)
D8 = (
    "https://dl.google.com/dl/android/maven2/com/android/tools/r8/9.6.3/r8-9.6.3.jar",
    "1b6a1ae2e088c7821256c71e1e5df7b0d0b1e4ed397bede779bfe116754895ac",
)
LIBRARY = "prefab/modules/SDL3-shared/libs/android.arm64-v8a/libSDL3.so"
# Android 10, as in `crates/cns-library/src/lib.rs`.
LEAST = "29"

TARGET = Path(__file__).resolve().parent.parent / "target"


def load(url, digest):
    """Gives the path of a file that is the right one."""
    path = TARGET / "downloads" / url.rsplit("/", 1)[1]
    if not path.is_file():
        path.parent.mkdir(parents=True, exist_ok=True)
        part = path.with_name(path.name + ".part")
        with urllib.request.urlopen(url, timeout=60) as answer, part.open("wb") as file:
            shutil.copyfileobj(answer, file)
        part.rename(path)
    found = hashlib.sha256(path.read_bytes()).hexdigest()
    if found != digest:
        sys.exit(f"{path} is not the file that `cns` was tried with, as its SHA-256 is {found}. Delete it to load it again")
    return path


def without_names(data):
    """Leaves out what only a debugger needs of a library, which is four fifths of it. Its parts that are in memory while an app runs
    come first in the file. After them, there is only a new list of these."""
    at = struct.unpack("<Q", data[40:48])[0]
    size, count, names = struct.unpack("<HHH", data[58:64])
    parts = [list(struct.unpack("<IIQQQQIIQQ", data[at + i * size :][:64])) for i in range(count)]
    # Each has: its name, kind, flags, address, place, size, two others that it belongs to, how it is aligned, and the size of an entry.
    # The first one is nothing, and has to stay.
    kept = [0] + [i for i in range(count) if parts[i][2] & 2]
    new = {old: i for i, old in enumerate(kept)}
    end = max(parts[i][4] + (0 if parts[i][1] == 8 else parts[i][5]) for i in kept)
    texts, table = b"\0", b""
    for i in kept:
        part = parts[i]
        name = data[parts[names][4] + part[0] :].split(b"\0", 1)[0]
        part[0] = len(texts) if i else 0
        texts += name + b"\0" if i else b""
        part[6] = new.get(part[6], 0)
        # The second one is another part only with this flag.
        if part[2] & 0x40:
            part[7] = new.get(part[7], 0)
        table += struct.pack("<IIQQQQIIQQ", *part)
    own = len(texts)
    texts += b".shstrtab\0"
    table += struct.pack("<IIQQQQIIQQ", own, 3, 0, 0, end, len(texts), 0, 0, 1, 0)
    out = data[:end] + texts
    out += bytes(-len(out) % 8)
    head = data[:40] + struct.pack("<Q", len(out)) + data[48:60] + struct.pack("<HH", len(kept) + 1, len(kept))
    return head + out[64:] + table


def put(folder, fill):
    """Makes this folder. `fill` gets one with another name, so nobody takes half of it for all of it."""
    part = folder.with_name("sdl.part")
    shutil.rmtree(part, ignore_errors=True)
    part.mkdir(parents=True)
    fill(part)
    shutil.rmtree(folder, ignore_errors=True)
    part.rename(folder)
    print(f"wrote {folder}: " + ", ".join(sorted(path.name for path in folder.iterdir())))


def for_windows():
    folder = TARGET / "systems/windows/sdl"
    if (folder / "SDL3.dll").is_file():
        return
    with zipfile.ZipFile(load(*FOR_WINDOWS)) as package:
        files = {name: package.read(name) for name in ["SDL3.dll", "LICENSE.txt"]}
    put(folder, lambda part: [(part / name).write_bytes(data) for name, data in files.items()])


def for_android():
    folder = TARGET / "systems/android/sdl"
    if (folder / "libSDL3.so").is_file():
        return
    java = shutil.which("java") or sys.exit("this needs `java`, as with `sudo dnf install java-latest-openjdk-headless`")
    package, d8 = load(*FOR_ANDROID), load(*D8)
    with zipfile.ZipFile(package) as outer:
        licence = outer.read("LICENSE.txt")
        inner = zipfile.ZipFile(io.BytesIO(outer.read(f"SDL3-{VERSION}.aar")))

    def fill(part):
        (part / "LICENSE.txt").write_bytes(licence)
        (part / "libSDL3.so").write_bytes(without_names(inner.read(LIBRARY)))
        code = part / "classes.jar"
        code.write_bytes(inner.read("classes.jar"))
        command = [java, "-cp", d8, "com.android.tools.r8.D8", "--release", "--min-api", LEAST, "--output", part, code]
        subprocess.run(command, check=True)
        code.unlink()

    put(folder, fill)


SYSTEMS = {"android": for_android, "windows": for_windows}
for system in sys.argv[1:] or SYSTEMS:
    SYSTEMS[system]()
