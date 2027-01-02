#!/bin/sh
# Tries the archive with `cns` for Windows: `release/try-windows.sh target/download/cns-0.1.0-windows-x86_64.zip`. If the one by
# `release/systems.sh` is next to it, this also makes programs for other systems. This needs Zig. The shell that comes with Git can
# run this.
#
# Elsewhere, `CNS_START` names what starts programs for Windows, such as `wine`.
set -eu
cd "$(dirname "$0")/.."
archive=$1
zig=$(command -v "${ZIG:-zig}") || { echo "This needs Zig: export ZIG=\$(release/zig.sh)"; exit 1; }
PATH="$(dirname "$zig"):$PATH"
export PATH
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
try=$(mktemp -d)
trap 'rm -rf "$try"' EXIT
unzip -q "$archive" -d "$try"
folder="$try/cns-$version-windows-x86_64"
cns="$folder/cns.exe"
if [ -n "${CNS_START:-}" ]; then
    cns="$try/cns"
    printf '#!/bin/sh\nexec %s "%s" "$@"\n' "$CNS_START" "$folder/cns.exe" > "$cns"
    chmod +x "$cns"
fi
says() {
    wanted=$1
    shift
    got=$("$@")
    [ "$got" = "$wanted" ] || { echo "$* says '$got', and not '$wanted'"; exit 1; }
}
says "cns $version" "$cns" --version
says 6765 "$cns" run examples/fibonacci.cns
# The second time, it starts what it has kept.
says 6765 "$cns" run --native examples/fibonacci.cns
says 6765 "$cns" run --native examples/fibonacci.cns
"$cns" build --native examples/fibonacci.cns -o "$try/fibonacci.exe"
# shellcheck disable=SC2086 # It can have arguments.
says 6765 ${CNS_START:-} "$try/fibonacci.exe"
# This one has HTTP and a database in it, so it needs all of the libraries.
(cd examples/stock && "$cns" test && "$cns" build --native -o "$try/stock.exe")
"$cns" new "$try/first"
(cd "$try/first" && "$cns" test && "$cns" run && "$cns" build --native && [ -f first.exe ])

# Apps. SDL is in the archive.
sh tests/systems/windows-apps.sh "$cns" "$zig" "$try/apps"
sh tests/systems/window.sh "$try/apps" ${CNS_START:-}

systems="$(dirname "$archive")/cns-$version-systems.tar.gz"
if [ -f "$systems" ]; then
    tar -xzf "$systems" -C "$folder" --strip-components 1
    # A page has no database.
    "$cns" build --native --for web examples/fibonacci.cns -o "$try/web"
    for system in linux-x86_64 linux-arm64 macos-arm64; do
        "$cns" build --native --for "$system" examples/library.cns -o "$try/$system"
    done
    # Its key is only for this.
    (cd examples/blocks && XDG_CONFIG_HOME="$try" "$cns" build --native --for android-arm64 -o "$try/blocks.apk")
fi
echo "The archive for Windows does what it should."
