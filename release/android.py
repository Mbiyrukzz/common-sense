"""Loads what Zig does not have for Android into `target/systems/android`: the headers of its C library, and what every program is
put together with. `release/system.sh android-arm64` and `cns build --native --for android-arm64` need it.

It takes these files out of Google's package for this, the NDK, without loading the other 735 MB. The download has 4 MB, and is
only needed once.
"""

import hashlib
import re
import shutil
import struct
import sys
import urllib.request
import zlib
from pathlib import Path

URL = "https://dl.google.com/android/repository/android-ndk-r30-linux.zip"
SIZE = 738633529
# Of all files that are taken, by their names here.
DIGEST = "3c82d45a6f0ba0c5ba4e35292029c0c0e4848b1289df4444a837c4b2fd80c67f"

BASE = "android-ndk-r30/toolchains/llvm/prebuilt/linux-x86_64/"
HEADERS = BASE + "sysroot/usr/include/"
# Version 10 of Android has the number 29.
PARTS = BASE + "sysroot/usr/lib/aarch64-linux-android/29/"
OURS = "aarch64-linux-android"
# These are for other processors, or for C++. The last ones have names that only differ in small and large letters, which a Mac cannot
# keep apart, and are for firewalls.
LEFT_OUT = re.compile(r"(c\+\+|(x86_64|i686|riscv64)-linux-android|arm-linux-androideabi|linux/netfilter[^/]*)/")
SINGLE = {
    BASE + "lib/clang/21/lib/linux/aarch64/libunwind.a": "lib/libunwind.a",
    BASE + "lib/clang/21/lib/linux/libclang_rt.builtins-aarch64-android.a": "lib/libclang_rt.builtins-aarch64-android.a",
    # The licences of all this.
    BASE + "sysroot/NOTICE": "NOTICE",
    BASE + "NOTICE": "NOTICE.libraries",
}
IN_PARTS = re.compile(r"(crt\w+\.o|lib(c|dl|log|m)\.so)")


def place(name):
    """Where a file of the package goes, or nothing if nobody needs it."""
    if name.startswith(HEADERS) and not name.endswith("/"):
        rest = name.removeprefix(HEADERS)
        return None if LEFT_OUT.match(rest) else "include/" + rest
    if name.startswith(PARTS) and IN_PARTS.fullmatch(name.removeprefix(PARTS)):
        return "lib/" + name.removeprefix(PARTS)
    return SINGLE.get(name)


def load(start, end):
    """The bytes of the package from `start` up to `end`, which is left out."""
    request = urllib.request.Request(URL, headers={"Range": f"bytes={start}-{end - 1}"})
    with urllib.request.urlopen(request, timeout=60) as answer:
        if answer.status != 206:
            sys.exit(f"{URL}: the server does not give parts of it")
        data = answer.read()
    if len(data) != end - start:
        sys.exit(f"{URL}: a part of it did not arrive")
    return data


def contents():
    """Each file that is wanted: where it is in the package, how long it is there, whether it is packed, and where it goes."""
    end = load(SIZE - 22, SIZE)
    if end[:4] != b"PK\x05\x06":
        sys.exit(f"{URL}: this is another package than before")
    length, start = struct.unpack("<II", end[12:20])
    table = load(start, start + length)
    at = 0
    while table[at : at + 4] == b"PK\x01\x02":
        packing = struct.unpack("<H", table[at + 10 : at + 12])[0]
        size = struct.unpack("<I", table[at + 20 : at + 24])[0]
        name, extra, comment = struct.unpack("<HHH", table[at + 28 : at + 34])
        begin = struct.unpack("<I", table[at + 42 : at + 46])[0]
        path = table[at + 46 : at + 46 + name].decode()
        if goes := place(path):
            yield begin, size, packing, path, goes
        at += 46 + name + extra + comment


def files():
    """Loads what is close together at once."""
    groups = []
    for file in sorted(contents()):
        begin, size, _, path, _ = file
        # In front of each file, there are its name and up to some hundred bytes more.
        end = begin + size + len(path) + 1000
        if groups and begin - groups[-1][1] < 300_000:
            groups[-1][1] = end
            groups[-1][2].append(file)
        else:
            groups.append([begin, end, [file]])
    for start, end, some in groups:
        data = load(start, end)
        for begin, size, packing, path, goes in some:
            at = begin - start
            name, extra = struct.unpack("<HH", data[at + 26 : at + 30])
            at += 30 + name + extra
            content = data[at : at + size]
            yield goes, zlib.decompress(content, -15) if packing == 8 else content


def main():
    folder = Path(__file__).resolve().parent.parent / "target/systems/android"
    if (folder / "lib/libc.so").is_file():
        return
    all = sorted(files())
    digest = hashlib.sha256()
    for name, content in all:
        digest.update(f"{name} {len(content)}\n".encode())
        digest.update(content)
    if digest.hexdigest() != DIGEST:
        sys.exit(f"these are not the files that `cns` was tried with, as their SHA-256 is {digest.hexdigest()}")
    part = folder.with_name("android.part")
    shutil.rmtree(part, ignore_errors=True)
    for name, content in all:
        path = part / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
    shutil.rmtree(folder, ignore_errors=True)
    part.rename(folder)
    print(f"wrote {folder}: {len(all)} files")


main()
