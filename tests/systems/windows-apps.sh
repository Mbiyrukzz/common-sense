#!/bin/sh
# Makes two apps for Windows, and the program that `tests/systems/window.sh` starts them with. This takes a `cns`, a Zig and a new folder:
# `tests/systems/windows-apps.sh target/debug/cns zig some/folder`.
set -eu
mkdir -p "$3"
cns=$(realpath "$1")
apps=$(realpath "$3")
cd "$(dirname "$0")/../.."
(cd examples/blocks && "$cns" build --native --for windows-x86_64 -o "$apps/blocks.exe")
(cd tests/systems/window && "$cns" build --native --for windows-x86_64 -o "$apps/window.exe")
"$2" cc -target x86_64-windows-gnu -O1 -s tests/systems/window.c -lversion -lgdi32 -o "$apps/click.exe"
