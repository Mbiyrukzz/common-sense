#!/bin/sh
# Starts the programs that `release/build.sh` has made for one system, and compares what they print:
# `release/try.sh target/download/programs linux-arm64`. This folder can come from another computer. On Windows, the shell that comes
# with Git can run this.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
cd "$1"
for wanted in *.txt; do
    program="$2/${wanted%.txt}"
    [ -f "$program" ] || program="$program.exe"
    # A download may have lost this.
    chmod +x "$program"
    "./$program" > "$program.got" 2> "$program.said" || { cat "$program.said"; exit 1; }
    diff "$wanted" "$program.got"
done
echo "$2: the programs do what they should"
[ ! -d "$2/apps" ] || "$here/../tests/systems/window.sh" "$PWD/$2/apps"
