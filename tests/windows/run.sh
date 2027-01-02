#!/bin/sh
# Runs the tests of `cns` on Windows, or those with these names: `tests/windows/run.sh conformance tools`. What `tests/windows/pack.sh`
# has made has to be unpacked in the same folder as there, with the source next to it. A path such as `/home/me/cns` is
# `D:\home\me\cns` on Windows if this starts on D. The shell that comes with Git can run this.
#
# Elsewhere, `CNS_START` names what starts programs for Windows, such as `wine`.
set -eu
cd "$(dirname "$0")/../.."
here=$PWD
failed=
while read -r name folder program; do
    case " $* " in "  " | *" $name "*) ;; *) continue ;; esac
    echo "$name"
    # shellcheck disable=SC2086 # It can have arguments.
    (cd "$folder" && ${CNS_START:-} "$here/$program" --quiet < /dev/null) || failed="$failed $name"
done < "${CARGO_TARGET_DIR:-target}/windows-tests.txt"
[ -z "$failed" ] || { echo "these have failed:$failed"; exit 1; }
