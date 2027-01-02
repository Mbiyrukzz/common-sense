#!/bin/sh
# Makes the archive with `cns` for Windows that others can download, on Linux. It ends up in `target/download`. Only a real Windows can
# try it, as `release/try-windows.sh` does.
#
# This needs the same as `release/windows.sh`, and Python.
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
folder="$PWD/target/download/cns-$version-windows-x86_64"
target=${CARGO_TARGET_DIR:-target}
rm -rf "$folder" "$folder.zip"
mkdir -p "$folder/systems/windows"
python3 release/sdl.py windows
# As in `build.sh`.
CARGO_PROFILE_RELEASE_STRIP=symbols release/windows.sh build --release -p cns-cli
cp "$target/x86_64-pc-windows-gnullvm/release/cns.exe" release/README.md "$folder"
# What belongs to Windows is there without the other archive.
cp -R "$target/systems/windows/sdl" "$folder/systems/windows"
sh release/pack.sh "$folder"
