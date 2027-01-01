#!/bin/sh
# Starts the games in this folder in the real Godot, without a window, and a new one by `cns new --godot`. Arguments are for the
# tests, as in `tests/godot/run.sh editor`. `GODOT` can name one that is there. Otherwise, this loads it.
set -eu
cd "$(dirname "$0")/../.."
GODOT=${GODOT:-$(tests/godot/get.sh)}
export GODOT
cargo test --locked -p cns-cli --test native_godot -- "$@"
