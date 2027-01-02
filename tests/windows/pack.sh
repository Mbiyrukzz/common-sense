#!/bin/sh
# Makes `cns` for Windows and all of its tests, on Linux, and packs them into one file: `tests/windows/pack.sh target/windows-tests.tar.gz`.
# `tests/windows/run.sh` runs them. What this needs is in `release/windows.sh`.
set -eu
cd "$(dirname "$0")/../.."
target=${CARGO_TARGET_DIR:-target}
list="$target/windows-tests.txt"
python3 release/sdl.py windows
# The first one only makes the libraries for all systems, on Linux. The second one has no tests, and needs the C of a program.
release/windows.sh test --workspace --exclude cns-library --exclude cns-runtime --no-run --message-format=json > "$list.json"
# The tests know where everything was when they were made, such as `cns` itself. So all of it goes to the same place there.
python3 -I - "$list.json" > "$list" <<'EOF'
import json, os, sys
for line in open(sys.argv[1], encoding="utf-8"):
    made = json.loads(line)
    if made["reason"] == "compiler-artifact" and made["executable"] and made["profile"]["test"]:
        here = os.getcwd()
        print(made["target"]["name"], *[os.path.relpath(path, here) for path in [os.path.dirname(made["manifest_path"]), made["executable"]]])
EOF
rm "$list.json"
folder="$target/x86_64-pc-windows-gnullvm/debug"
mkdir -p "$folder/systems/windows"
cp -R "$target/systems/windows/sdl" "$folder/systems/windows"
cut -d ' ' -f 3 "$list" | tar -czf "$1" -T - "$list" "$folder/cns.exe" "$folder/systems"
ls -l "$1"
