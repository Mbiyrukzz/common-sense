#!/bin/sh
# Makes `cns` itself for Windows, on Linux: `release/windows.sh build --release -p cns-cli`. Everything after the name goes to Cargo, so
# `release/windows.sh test --no-run` makes the tests. It ends up in `target/x86_64-pc-windows-gnullvm`.
#
# This needs the same as `release/system.sh windows-x86_64`, which it starts first.
set -eu
cd "$(dirname "$0")/.."
# What Cargo prints can be for another program, so nothing else goes there.
release/system.sh windows-x86_64 >&2
settings=$(cargo run --locked --quiet -p cns-library -- --settings windows-x86_64)
eval "$settings"
command=$1
shift
exec cargo "$command" --locked --target x86_64-pc-windows-gnullvm "$@"
