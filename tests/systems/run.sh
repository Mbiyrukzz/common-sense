#!/bin/sh
# Makes programs with `--for`, and runs them on a Linux from 2018: `tests/systems/run.sh linux-arm64`, or `linux-x86_64`. For
# `web`, Node takes the place of a browser, and `android-arm64` has the C library of Android, but no phone. Without a name, one
# comes after the other. These are the tests of native programs, except for those that need programs from the C compiler of this
# computer, or what a browser does not have.
#
# This needs Zig as `zig` or as what `ZIG` names, and Rust for these systems, see `release/system.sh`. All but `web` need podman.
# The first time, it loads Ubuntu 18.10 for both processors, which is 52 MB, and 61 MB for Android. Programs for ARM run in an
# emulator, also the first time from `tests/arm/Containerfile`. It takes about 4 minutes for each, 8 for Android, and 2 more for
# each library if the source has changed.
set -eu
cd "$(dirname "$0")/../.."
[ $# -gt 0 ] || set -- web linux-x86_64 linux-arm64 android-arm64

zig=$(command -v "${ZIG:-zig}") || { echo "this needs Zig, see release/system.sh"; exit 1; }
zig=$(realpath "$zig")
# `cns` looks for it there.
PATH="$(dirname "$zig"):$PATH"
export PATH
cargo build --quiet -p cns-cli
case " $* " in *" android-arm64 "*) python3 release/android.py && python3 release/sdl.py ;; esac
release/system.sh "$@"

emulator="$PWD/target/ubuntu-18.10/qemu-aarch64-static"
get_emulator() {
    [ ! -x "$emulator" ] || return 0
    mkdir -p "$(dirname "$emulator")"
    podman image exists cns-arm || podman build -t cns-arm tests/arm
    podman run --rm --network=none cns-arm cat /usr/bin/qemu-aarch64-static > "$emulator.part"
    chmod +x "$emulator.part"
    mv "$emulator.part" "$emulator"
}

# All test programs, and those that only need a system. The rest is for `--skip`.
run_tests() {
    cargo test --quiet -p cns-cli --no-fail-fast --test native --test native_tasks --test native_threads --test native_godot -- \
        every_program random_programs_do_the_same the_clock_is variables_and_arguments a_program_has_as_much_memory \
        as_many_tasks a_task_can_call_deep real_time_passes a_program_uses_the_cores a_library_can_be_loaded "$@" ||
        failed="$failed $system"
    cargo test --quiet -p cns-cli --no-fail-fast --test native_server --test native_client --test native_real_databases ||
        failed="$failed $system"
}

failed=
for system; do
    if [ "$system" = web ]; then
        # The programs here have more calls inside of each other than fit into the 1 MB that Node has for them.
        CNS_START="node --stack-size=7600 $PWD/tests/systems/page.mjs"
        export CNS_START CNS_FOR=web
        cargo test --quiet -p cns-cli --no-fail-fast --test native --test native_tasks --test pages -- \
            every_program random_programs_do_the_same the_clock_is a_program_has_as_much_memory \
            as_many_tasks a_task_can_call_deep real_time_passes without cancelled page arguments_come too_many newer \
            javascript ||
            failed="$failed $system"
        continue
    fi

    if [ "$system" = android-arm64 ]; then
        get_emulator
        android="$PWD/target/android/root"
        [ -d "$android" ] || tests/systems/android.sh "$android"
        # A phone has another folder for files that nobody keeps, and this is where the tests look for them.
        CNS_START="$emulator -L $android -E TMPDIR=${TMPDIR:-/tmp}"
        export CNS_START CNS_FOR="$system"
        tests/systems/app.sh || failed="$failed $system"
        run_tests --skip a_program_uses_the_cores
        continue
    fi

    # The C library in these is 2.28, from August 2018, which is the oldest that programs start with.
    case "$system" in
        linux-x86_64) arch=amd64 gnu=x86_64-linux-gnu digest=c95b7b93ccd48c3bfd97f8cac6d5ca8053ced584c9e8e6431861ca30b0d73114 ;;
        linux-arm64) arch=arm64 gnu=aarch64-linux-gnu digest=f87f2b3b33c0bcfec89ba4c974722c7a5347d058bf32b7e903710e545f6ecf47 ;;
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
        get_emulator
        CNS_START="$emulator -L $old"
    else
        CNS_START="$old/lib/$gnu/ld-2.28.so --library-path $old/lib/$gnu:$old/usr/lib/$gnu"
    fi
    export CNS_START CNS_FOR="$system"

    # First, three programs in the whole system, as others would start them. One has files and a database, one uses the network,
    # and the last one calls a library that is there.
    try="$PWD/target/ubuntu-18.10/try-$system"
    rm -rf "$try"
    mkdir "$try"
    for program in examples/library.cns tests/systems/network.cns; do
        name="$try/$(basename "$program" .cns)"
        target/debug/cns build --native --for "$system" "$program" -o "$name"
        target/debug/cns run "$program" > "$name.wanted"
    done
    target/debug/cns build --native --for "$system" --libraries "$old/lib/$gnu" tests/systems/zlib.cns -o "$try/zlib"
    printf '%s\n' "zlib 1.2.11" "sum 3421780262" "compressed: 0, to less than a tenth: true" "back: 0, the same: true" \
        > "$try/zlib.wanted"
    emulate=
    [ "$system" = linux-x86_64 ] || emulate=/emulator
    # Every usual system has certificates, but not this image. So it gets those of this computer.
    trusted=/etc/ssl/certs/ca-certificates.crt
    [ -f "$trusted" ] || trusted=/etc/pki/tls/certs/ca-bundle.crt
    for program in library network zlib; do
        podman run --rm --network=none --security-opt label=disable --arch "$arch" -v "$try:/try" \
            -v "$trusted:/etc/ssl/certs/ca-certificates.crt:ro" ${emulate:+-v "$emulator:/emulator:ro"} \
            -w /tmp "$image" $emulate "/try/$program" > "$try/$program.got"
        cmp "$try/$program.wanted" "$try/$program.got"
    done
    echo "$system: three programs do the same on Ubuntu 18.10"

    # The emulator has a thread of its own, which the test that counts them cannot tell from those of the program.
    run_tests ${emulate:+--skip a_program_uses_the_cores}
done
[ -z "$failed" ] || { echo "something has failed for$failed"; exit 1; }
