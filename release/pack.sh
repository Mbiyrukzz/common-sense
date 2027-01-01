#!/bin/sh
# Adds all licences to a folder, and makes an archive out of it that is next to it. For `build.sh` and `systems.sh`.
#
# This needs Rust, Python and Zig, as each of them has some of the licences or finds them.
set -eu
cd "$(dirname "$0")/.."

folder=$1
zig=$(command -v "${ZIG:-zig}") || { echo "This needs Zig: export ZIG=\$(release/zig.sh)"; exit 1; }
zig=$(dirname "$(realpath "$zig")")
cp LICENSE-MIT LICENSE-APACHE "$folder"
mkdir "$folder/licences"
python3 release/licences.py $(sed -n 's/^ *rust: "\(.*\)",$/\1/p' crates/cns-library/src/lib.rs) > "$folder/licences/libraries.txt"
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$folder/licences/rust-standard-library.html"
line=$(printf '%80s' '' | tr ' ' '=')
{
    echo "What Zig compiles has small parts of Zig in it. A page for browsers also has parts of a C library,"
    echo "which is wasi-libc with musl, and a program for Windows has parts of MinGW-w64. These are their licences."
    for file in LICENSE lib/libc/wasi/LICENSE lib/libc/wasi/LICENSE-MIT lib/libc/musl/COPYRIGHT lib/libc/mingw/COPYING; do
        printf '\n%s\n%s\n%s\n\n' "$line" "$file" "$line"
        cat "$zig/$file"
    done
} > "$folder/licences/zig.txt"

{
    echo "The list of Godot's classes in \`cns\` is from Godot, and a library for Godot declares a part of its interface. This is"
    echo "its licence."
    printf '\n%s\nGodot\n%s\n\n' "$line" "$line"
    sed -n '/^# Copyright/,/^[^#]/s/^# \{0,1\}//p' crates/cns-godot/classes.txt
} > "$folder/licences/godot.txt"

# Nobody has to know who has made this.
if tar --version | grep -q GNU; then owner="--owner=root:0 --group=root:0"; else owner="--uid 0 --gid 0 --uname root --gname root"; fi
COPYFILE_DISABLE=1 tar -c $owner -C "$(dirname "$folder")" "$(basename "$folder")" | gzip -9 > "$folder.tar.gz"
rm -r "$folder"
ls -l "$folder.tar.gz"
