#!/bin/sh
# Makes programs with `--for`, and runs them on a Linux from 2018: `tests/systems/run.sh linux-arm64`, or `linux-x86_64`.
# Without a name, first one and then the other. These are the tests of native programs, except for those that need programs
# from the C compiler of this computer.
#
# This needs podman, Zig as `zig` or as what `ZIG` names, and Rust for these systems, see `release/system.sh`. The first time,
# it loads Ubuntu 18.10 for both processors, which is 52 MB. Programs for ARM run in an emulator, also the first time from
# `tests/arm/Containerfile`. It takes about 4 minutes for each, and 2 more for each library if the source has changed.
set -eu
cd "$(dirname "$0")/../.."
[ $# -gt 0 ] || set -- linux-x86_64 linux-arm64

zig=$(command -v "${ZIG:-zig}") || { echo "this needs Zig, see release/system.sh"; exit 1; }
zig=$(realpath "$zig")
# `cns` looks for it there.
PATH="$(dirname "$zig"):$PATH"
export PATH
cargo build --quiet -p cns-cli
release/system.sh "$@"

failed=
for system; do
    # The C library in these is 2.28, from August 2018, which is the oldest that programs start with.
    case "$system" in
        linux-x86_64) arch=amd64 digest=c95b7b93ccd48c3bfd97f8cac6d5ca8053ced584c9e8e6431861ca30b0d73114 ;;
        linux-arm64) arch=arm64 digest=f87f2b3b33c0bcfec89ba4c974722c7a5347d058bf32b7e903710e545f6ecf47 ;;
        *) echo "there is no old Linux for $system"; exit 1 ;;
    esac
    image="docker.io/library/ubuntu@sha256:$digest"
    old="$PWD/target/ubuntu-18.10/$system"
    if [ ! -d "$old" ]; then
        rm -rf "$old.part"
        mkdir -p "$old.part"
        podman image exists "$image" || podman pull --quiet --arch "$arch" "$image"
        container=$(podman create --quiet --arch "$arch" "$image")
        # Its settings are for a computer without a network, and the emulator would prefer them to those here.
        podman export "$container" | tar -x -C "$old.part" --exclude='dev/*' --exclude=etc
        podman rm "$container" > /dev/null
        mv "$old.part" "$old"
    fi

    # Its linker and its C library start the programs here, so all tests can look at files, ports and processes as usual.
    if [ "$system" = linux-arm64 ]; then
        emulator="$PWD/target/ubuntu-18.10/qemu-aarch64-static"
        if [ ! -x "$emulator" ]; then
            podman image exists cns-arm || podman build -t cns-arm tests/arm
            podman run --rm --network=none cns-arm cat /usr/bin/qemu-aarch64-static > "$emulator.part"
            chmod +x "$emulator.part"
            mv "$emulator.part" "$emulator"
        fi
        CNS_START="$emulator -L $old"
    else
        libraries="$old/lib/x86_64-linux-gnu:$old/usr/lib/x86_64-linux-gnu"
        CNS_START="$old/lib/x86_64-linux-gnu/ld-2.28.so --library-path $libraries"
    fi
    export CNS_START CNS_FOR="$system"

    # First, a program in the whole system, as others would start it. It has files and a database.
    try="$PWD/target/ubuntu-18.10/try-$system"
    rm -rf "$try"
    mkdir "$try"
    target/debug/cns build --native --for "$system" examples/library.cns -o "$try/library"
    target/debug/cns run examples/library.cns > "$try/wanted"
    emulate=
    [ "$system" = linux-x86_64 ] || emulate=/emulator
    podman run --rm --network=none --security-opt label=disable --arch "$arch" -v "$try:/try" \
        ${emulate:+-v "$emulator:/emulator:ro"} -w /tmp "$image" $emulate /try/library > "$try/got"
    cmp "$try/wanted" "$try/got"
    echo "$system: a program does the same on Ubuntu 18.10"

    # The emulator has a thread of its own, which the test that counts them cannot tell from those of the program.
    cargo test --quiet -p cns-cli --no-fail-fast --test native --test native_tasks --test native_threads -- \
        every_program random_programs_do_the_same the_clock_is variables_arrive a_program_has_as_much_memory \
        as_many_tasks a_task_can_call_deep real_time_passes a_program_uses_the_cores \
        ${emulate:+--skip a_program_uses_the_cores} || failed="$failed $system"
    cargo test --quiet -p cns-cli --no-fail-fast --test native_server --test native_client --test native_real_databases ||
        failed="$failed $system"
done
[ -z "$failed" ] || { echo "something has failed for$failed"; exit 1; }
