#!/bin/sh
# Makes the archive that others can download, for a computer like this one: `cns`, and all licences. It ends up in
# `target/download`, after it was tried together with the one by `release/systems.sh`, which has to be there. The programs that this
# made for other systems are in `target/download/programs`, with what they should print, so somebody can start them there.
#
# This needs Rust, a C compiler, Python and Zig. With Node, it also starts a page. On Linux, `cns` only starts on systems
# that are as new as this one, so build it on an old one. With `MAX_GLIBC=2.35`, it is an error if it needs something newer.
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
target=$(rustc -vV | sed -n 's/^host: //p')
case "$target" in
    x86_64-unknown-linux-gnu) system=linux-x86_64 ;;
    aarch64-unknown-linux-gnu) system=linux-arm64 ;;
    aarch64-apple-darwin) system=macos-arm64 ;;
    *) echo "nobody has tried $target yet"; exit 1 ;;
esac
name="cns-$version-$system"
downloads="$PWD/target/download"
folder="$downloads/$name"
programs="$downloads/programs"
[ -f "$downloads/cns-$version-systems.tar.gz" ] || { echo "The archive for other systems is not there. release/systems.sh makes it."; exit 1; }
rm -rf "$folder" "$folder.tar.gz" "$programs"
mkdir -p "$folder" "$programs"

zig=$(command -v "${ZIG:-zig}") || { echo "This needs Zig: export ZIG=\$(release/zig.sh)"; exit 1; }
PATH="$(dirname "$(realpath "$zig")"):$PATH"
export PATH

# Names of functions are only for those who look for mistakes in `cns` itself.
CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --locked --release -p cns-cli
cp "${CARGO_TARGET_DIR:-target}/release/cns" "$folder"
cp release/README.md "$folder"
sh release/pack.sh "$folder"

# From here on, only what is in the archives counts, and Zig.
try=$(mktemp -d)
trap 'rm -rf "$try"' EXIT
tar -xzf "$folder.tar.gz" -C "$try"
cns="$try/$name/cns"
says() {
    wanted=$1
    shift
    got=$("$@")
    [ "$got" = "$wanted" ] || { echo "$* says '$got', and not '$wanted'"; exit 1; }
}
says "cns $version" "$cns" --version
says 6765 "$cns" run examples/fibonacci.cns
"$cns" build --native examples/fibonacci.cns -o "$try/fibonacci"
says 6765 "$try/fibonacci"
# This one has HTTP and a database in it, so it needs all of the libraries.
(cd examples/stock && "$cns" test && "$cns" build --native -o "$try/stock")
"$cns" build --native examples/library.cns -o "$try/library"
(cd "$try" && ./library > real)
[ -s "$try/real" ]

# Without the other archive, `cns` says how to unpack it. This does exactly that.
if told=$("$cns" build --native --for web examples/fibonacci.cns -o "$try/page" 2>&1); then
    echo "This needs no other archive: $told"
    exit 1
fi
unpack=$(echo "$told" | sed -n 's/.*`\(tar [^`]*\)`.*/\1/p')
(cd "$downloads" && eval "$unpack")
"$cns" build --native --for web examples/fibonacci.cns -o "$try/page"
[ -z "$(command -v node)" ] || says 6765 node tests/systems/page.mjs "$try/page"
# This one has a library in JavaScript, and is an app.
(cd examples/blocks && "$cns" build --native --for web -o "$try/blocks")
# Its key is only for this.
(cd examples/blocks && XDG_CONFIG_HOME="$try" "$cns" build --native --for android-arm64 -o "$try/blocks.apk")

# The same for each other system: one program with a database in it, one that uses the network, and one that stops tasks.
for program in examples/library.cns tests/systems/network.cns tests/systems/tasks.cns; do
    program_name=$(basename "$program" .cns)
    "$cns" run "$program" > "$programs/$program_name.txt" 2> /dev/null
    for other in $(sed -n 's/^ *name: "\(.*\)",$/\1/p' crates/cns-library/src/lib.rs); do
        case "$other" in
            web) continue ;;
            windows-*) end=.exe ;;
            *) end= ;;
        esac
        mkdir -p "$programs/$other"
        "$cns" build --native --for "$other" "$program" -o "$programs/$other/$program_name$end"
    done
done
# Two apps for Windows, which only a real one can start.
sh tests/systems/windows-apps.sh "$cns" "$zig" "$programs/windows-x86_64/apps"
sh release/try.sh "$programs" "$system"

if [ "$system" != macos-arm64 ]; then
    needs=$(objdump -T "$cns" "$try/stock" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1 | cut -d_ -f2)
    echo "This needs glibc $needs, or newer."
    newest=$(printf '%s\n' "$needs" "${MAX_GLIBC:-$needs}" | sort -V | tail -1)
    [ "$newest" = "${MAX_GLIBC:-$needs}" ] || { echo "That is newer than $MAX_GLIBC."; exit 1; }
fi
ls -l "$folder.tar.gz"
