#!/bin/sh
# Makes a folder with the C library of Android and what starts programs there: `tests/systems/android.sh <folder>`. With it, the
# emulator for ARM runs programs for Android without a phone. `run.sh` calls this.
#
# It needs curl, unzip, and `debugfs` from the package e2fsprogs, which takes files out of the image of a disk. The download has 19 MB.
set -eu

# Android gets these as a package of its own. This is what its makers build it with, always from the same commit.
from=https://android.googlesource.com/platform/prebuilts/runtime/+/070571b455076f77a01c7b07154a15e545d2b428
file=mainline/runtime/apex/com.android.runtime-arm64.apex
digest=83bf0dce249728dae48149b80d28b48115c54adad95a352120d58a6ac669d1fc

folder=$1
mkdir -p "$(dirname "$folder")"
work=$(mktemp -d "$folder.XXXXXX")
trap 'rm -rf "$work"' EXIT
curl -fsSL "$from/$file?format=TEXT" | base64 -d > "$work/package"
echo "$digest  $work/package" | sha256sum --check --quiet
unzip -q "$work/package" apex_payload.img -d "$work"
mkdir -p "$work/all" "$work/root/system/bin" "$work/root/system/lib64" "$work/root/system/etc" "$work/root/linkerconfig"
# It also wants to give the files to the user who has them on a phone, and says for each one that it cannot.
debugfs -R "rdump / $work/all" "$work/apex_payload.img" > /dev/null 2>&1
cp "$work/all/bin/linker64" "$work/root/system/bin"
cp "$work/all/lib64/"*.so "$work/all/lib64/bionic/"*.so "$work/root/system/lib64"
# A phone only has the second one. One of the tests needs both, in the order that Linux gives them.
printf '::1 localhost\n127.0.0.1 localhost\n' > "$work/root/system/etc/hosts"
# Programs may be anywhere, and all of them see the libraries of the system. Each folder needs a line, as `/` alone is only a warning.
{
    for top in /system /*; do
        [ -L "$top" ] || echo "dir.all = $top"
    done
    printf '%s\n' '[all]' 'namespace.default.isolated = false' 'namespace.default.search.paths = /system/${LIB}'
} > "$work/root/linkerconfig/ld.config.txt"
[ -x "$work/root/system/bin/linker64" ] && [ -f "$work/root/system/lib64/libc.so" ]
mv "$work/root" "$folder"
