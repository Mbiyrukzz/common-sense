#!/bin/sh
# Looks at two apps for Windows in this folder: the game in `examples/blocks`, and `window.exe` from `window/`. Without a name, this is
# Windows. Otherwise, it is what starts programs for it: `tests/systems/window.sh some/folder wine`. On Windows, the shell that comes
# with Git can run this. `tests/systems/windows-apps.sh` makes the files.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
cd "$1"
start=${2:-}
run() {
    # shellcheck disable=SC2086 # It can have arguments.
    $start "$@" | tr -d '\r'
}

# These are the pictures that SDL also draws on Linux. If the game has changed, `tests/examples.rs` looks at those, and
# `sha256sum *.bmp` gives the new list.
mkdir -p pictures
run ./blocks.exe pictures pictures > pictures/said
[ "$(grep -c ' points$' pictures/said)" = 4 ]
(cd pictures && sha256sum -c --quiet "$here/window/pictures.txt")
echo "the game draws the same pictures"

# What goes into a file or to another program stays visible, and no window opens.
for how in ends fails stops gives; do
    code=0
    $start ./window.exe "$how" > "$how.out" 2> "$how.err" || code=$?
    {
        echo "$how: $code"
        cat "$how.out" "$how.err"
    } | tr -d '\r'
done > window.got
{
    run ./click.exe window.exe
    for how in ends fails stops gives long many deep; do
        echo "$how"
        run ./click.exe window.exe "$how"
    done | sed 's/[0-9]* more calls/more calls/'
} >> window.got
diff "$here/window/wanted.txt" window.got
echo "an app opens no console, and a window for an error"
