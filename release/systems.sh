#!/bin/sh
# Makes the archive that `cns build --native --for` needs, out of all libraries by `release/system.sh`. It is the same for each
# computer, and others unpack it into the same folder as `cns`. It ends up in `target/download`. `release/build.sh` tries it.
#
# This needs the same as `release/pack.sh`.
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
folder="$PWD/target/download/cns-$version-systems"
rm -rf "$folder" "$folder.tar.gz"
mkdir -p "$folder/systems"
for system in $(sed -n 's/^ *name: "\(.*\)",$/\1/p' crates/cns-library/src/lib.rs); do
    library="${CARGO_TARGET_DIR:-target}/systems/$system.a.gz"
    [ -f "$library" ] || { echo "$library is not there. release/system.sh $system makes it."; exit 1; }
    cp "$library" "$folder/systems"
done
android="${CARGO_TARGET_DIR:-target}/systems/android"
[ -f "$android/lib/libc.so" ] || { echo "$android is not there. release/android.py loads it."; exit 1; }
[ -f "$android/sdl/libSDL3.so" ] || { echo "$android/sdl is not there. release/sdl.py loads it."; exit 1; }
cp -R "$android" "$folder/systems"
windows="${CARGO_TARGET_DIR:-target}/systems/windows"
[ -f "$windows/sdl/SDL3.dll" ] || { echo "$windows/sdl is not there. release/sdl.py loads it."; exit 1; }
cp -R "$windows" "$folder/systems"
# `cns` has this one inside. It is only there for those who want a copy with more in it, for `--libraries`.
cp crates/cns-cli/src/SDL3.js "$folder/systems"
sh release/pack.sh "$folder"
