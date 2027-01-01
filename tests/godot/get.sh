#!/bin/sh
# Loads Godot into `target/godot`, in the version that `cns` was tried with, and prints where it is:
#
#     export GODOT=$(tests/godot/get.sh)
#
# The download has 67 MB, and is only needed once.
set -eu
cd "$(dirname "$0")/../.."

version=$(sed -n 's/^version //p' crates/cns-godot/classes.txt)
# These are for this version, from `SHA512-SUMS.txt`, which is next to it.
case "$(uname -s) $(uname -m)" in
    "Linux x86_64")
        system=linux.x86_64
        digest=3b56f9fe8f0ea24c9af9ed820d6f7897664aef4aa0fba5fa8cfc2ed6022782bba1a7a1ca69b940e680b0e942b3e154c651db1609c9eb9c96f31f2fad8352193b
        ;;
    "Linux aarch64")
        system=linux.arm64
        digest=c137be7214ece88592209cb92d9b6e23c841941a2ddd919469232cff6acd284d9122cdec958bc791277da62b0520d828c370894601cbffc087054bcfa90a289c
        ;;
    *) echo "nobody has tried this on such a computer yet; https://godotengine.org/download has Godot" >&2; exit 1 ;;
esac

folder="$PWD/target/godot/$version"
if [ ! -x "$folder/godot" ]; then
    part="$folder.part"
    rm -rf "$part"
    mkdir -p "$part"
    name="Godot_v$version-stable_$system"
    curl -fsSL "https://github.com/godotengine/godot/releases/download/$version-stable/$name.zip" -o "$part/download"
    got=$(sha512sum < "$part/download" | cut -d' ' -f1)
    [ "$got" = "$digest" ] || { echo "this is not Godot $version, as its SHA-512 is $got" >&2; exit 1; }
    unzip -q "$part/download" -d "$part"
    rm "$part/download"
    mv "$part/$name" "$part/godot"
    chmod +x "$part/godot"
    mv "$part" "$folder"
fi
echo "$folder/godot"
