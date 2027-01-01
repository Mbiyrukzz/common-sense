#!/bin/sh
# Makes the library that `cns build --native --for` needs for another system, as in `release/system.sh linux-arm64`. Several
# can be named at once, and without a name, it makes all. They end up in `target/systems`, with a link next to each `cns` that
# Cargo has built.
#
# This needs Zig, as `zig` or what `ZIG` names, which `release/zig.sh` can load, and Rust for that system, as with
# `rustup target add aarch64-unknown-linux-gnu`. For Android, `python3 release/android.py` has to load some files by Google first.
# It takes about two minutes for each.
set -eu
cd "$(dirname "$0")/.."
exec cargo run --locked --quiet -p cns-library -- "$@"
