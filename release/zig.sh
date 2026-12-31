#!/bin/sh
# Loads Zig into `target/zig`, in the version that `cns build --native --for` was tried with, and prints where it is. So this
# is enough for `release/system.sh`:
#
#     export ZIG=$(release/zig.sh)
#
# The download has 57 MB, and is only needed once.
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^pub const ZIG: &str = "\(.*\)";$/\1/p' crates/cns-library/src/lib.rs)
# These are for this version, from https://ziglang.org/download/index.json.
case "$(uname -s) $(uname -m)" in
    "Linux x86_64") system=x86_64-linux digest=3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a ;;
    "Linux aarch64") system=aarch64-linux digest=a1546d5646eb184437918d6635ca6b762a0e889eac09cef720ee7a1ed3fe7795 ;;
    "Darwin arm64") system=aarch64-macos digest=75f1bc7a1e9852f17ec9a0c1895f767c4ec56d46bc8a834920eece1d0359dd8d ;;
    *) echo "nobody has tried Zig on this computer yet; https://ziglang.org/download has it" >&2; exit 1 ;;
esac

folder="$PWD/target/zig/$version"
if [ ! -x "$folder/zig" ]; then
    part="$folder.part"
    rm -rf "$part"
    mkdir -p "$part"
    curl -fsSL "https://ziglang.org/download/$version/zig-$system-$version.tar.xz" -o "$part/download"
    if command -v sha256sum > /dev/null; then sum=sha256sum; else sum="shasum -a 256"; fi
    got=$($sum < "$part/download" | cut -d' ' -f1)
    [ "$got" = "$digest" ] || { echo "this is not Zig $version, as its SHA-256 is $got" >&2; exit 1; }
    tar -xJf "$part/download" -C "$part" --strip-components 1
    rm "$part/download"
    mv "$part" "$folder"
fi
echo "$folder/zig"
