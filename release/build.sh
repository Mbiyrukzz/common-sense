#!/bin/sh
# Makes the archive that others can download, for a computer like this one: `cns`, what it needs to make programs for other
# systems, and all licences. It ends up in `target/download`, after it was tried. The programs that this made for other systems
# are in `target/download/programs`, with what they should print, so somebody can start them there.
#
# This needs Rust, a C compiler, Python, Zig, and the libraries by `release/system.sh`. On Linux, `cns` only starts on systems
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
rm -rf "$folder" "$folder.tar.gz" "$programs"
mkdir -p "$folder/licences" "$folder/systems" "$programs"

# All systems that programs can be made for, and what Rust calls them.
known() { sed -n "s/^ *$1: \"\(.*\)\",\$/\1/p" crates/cns-library/src/lib.rs; }
systems=$(known name)
zig=$(command -v "${ZIG:-zig}") || { echo "This needs Zig: export ZIG=\$(release/zig.sh)"; exit 1; }
PATH="$(dirname "$(realpath "$zig")"):$PATH"
export PATH
for other in $systems; do
    library="${CARGO_TARGET_DIR:-target}/systems/$other.a.gz"
    [ -f "$library" ] || { echo "$library is not there. release/system.sh $other makes it."; exit 1; }
    cp "$library" "$folder/systems"
done

# Names of functions are only for those who look for mistakes in `cns` itself.
CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --locked --release -p cns-cli
cp "${CARGO_TARGET_DIR:-target}/release/cns" LICENSE-MIT LICENSE-APACHE "$folder"
cp release/README.md "$folder"
python3 release/licences.py $(known rust) > "$folder/licences/libraries.txt"
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$folder/licences/rust-standard-library.html"

# Nobody has to know who has made this.
if tar --version | grep -q GNU; then owner="--owner=root:0 --group=root:0"; else owner="--uid 0 --gid 0 --uname root --gname root"; fi
COPYFILE_DISABLE=1 tar -c $owner -C "$downloads" "$name" | gzip -9 > "$folder.tar.gz"
rm -r "$folder"

# From here on, only what is in the archive counts, and Zig.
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

# The same for each system: one program with a database in it, and one that uses the network.
for program in examples/library.cns tests/systems/network.cns; do
    program_name=$(basename "$program" .cns)
    "$cns" run "$program" > "$programs/$program_name.txt"
    for other in $systems; do
        mkdir -p "$programs/$other"
        "$cns" build --native --for "$other" "$program" -o "$programs/$other/$program_name"
    done
done
[ ! -d "$programs/$system" ] || sh release/try.sh "$programs" "$system"

if [ "$system" != macos-arm64 ]; then
    needs=$(objdump -T "$cns" "$try/stock" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1 | cut -d_ -f2)
    echo "This needs glibc $needs, or newer."
    newest=$(printf '%s\n' "$needs" "${MAX_GLIBC:-$needs}" | sort -V | tail -1)
    [ "$newest" = "${MAX_GLIBC:-$needs}" ] || { echo "That is newer than $MAX_GLIBC."; exit 1; }
fi
ls -l "$folder.tar.gz"
