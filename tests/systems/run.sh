#!/bin/sh
# Makes programs with `--for`, and runs them on a Linux from 2018: `tests/systems/run.sh linux-arm64`, or `linux-x86_64`. For
# `web`, Node takes the place of a browser, `android-arm64` has the C library of Android, but no phone, and for `windows-x86_64`,
# Wine takes the place of Windows. Without a name, one comes after the other. These are the tests of native programs, except for
# those that need programs from the C compiler of this computer, or what a browser does not have.
#
# This needs Zig as `zig` or as what `ZIG` names, and Rust for these systems, see `release/system.sh`. Those for Linux and Android
# need podman. The first time, it loads Ubuntu 18.10 for both processors, which is 52 MB, and 61 MB for Android. Programs for ARM
# run in an emulator, also the first time from `tests/arm/Containerfile`. Wine has to be there as `wine`, or as what `WINE` names.
# With Debian and Ubuntu, `WINE=/usr/lib/wine/wine64` is the one from the package `wine64`. It takes about 4 minutes for each, 8 for
# Android, 15 for Windows, and 2 more for each library if the source has changed.
set -eu
cd "$(dirname "$0")/../.."
[ $# -gt 0 ] || set -- web linux-x86_64 linux-arm64 android-arm64 windows-x86_64

zig=$(command -v "${ZIG:-zig}") || { echo "this needs Zig, see release/system.sh"; exit 1; }
zig=$(realpath "$zig")
# `cns` looks for it there.
PATH="$(dirname "$zig"):$PATH"
export PATH
cargo build --quiet -p cns-cli
case " $* " in *" android-arm64 "*) python3 release/android.py && python3 release/sdl.py android ;; esac
case " $* " in *" windows-x86_64 "*) python3 release/sdl.py windows ;; esac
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

# All test programs, and those that only need a system. The rest is for `--skip`, and so is what is in `without`.
run_tests() {
    cargo test --quiet -p cns-cli --no-fail-fast --test native --test native_tasks --test native_threads --test native_godot -- \
        every_program random_programs_do_the_same the_clock_is variables_and_arguments a_program_has_as_much_memory \
        as_many_tasks a_task_can_call_deep real_time_passes a_program_uses_the_cores a_library_can_be_loaded "$@" ||
        failed="$failed $system"
    # shellcheck disable=SC2086 # These are several.
    cargo test --quiet -p cns-cli --no-fail-fast --test native_server --test native_client --test native_real_databases -- \
        $without || failed="$failed $system"
}

failed=
for system; do
    without=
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

    if [ "$system" = windows-x86_64 ]; then
        wine=${WINE:-wine}
        # It must not ask for more downloads, nor write into the menus of this computer, nor say what it is missing.
        : "${WINEDLLOVERRIDES:=mscoree,mshtml=;winemenubuilder.exe=d}" "${WINEDEBUG:=-all}"
        # What it keeps is not in the folder that other programs for Windows use here.
        : "${WINEPREFIX:=$PWD/target/wine-prefix}"
        export WINEDLLOVERRIDES WINEDEBUG WINEPREFIX CNS_START="$wine" CNS_FOR="$system"
        try="$PWD/target/try-$system"
        rm -rf "$try"
        mkdir -p "$try/libraries"
        "$wine" wineboot --init
        # With this, a program can open a window that nobody sees, also without a screen.
        "$wine" reg add 'HKCU\Software\Wine\Drivers' /v Graphics /d null /f > /dev/null
        # As long as one program runs, the others start faster. This one waits for a line.
        mkfifo "$try/line"
        "$wine" cmd /c "set /p line=" < "$try/line" > /dev/null &
        exec 3> "$try/line"

        # First, some programs as others would start them, as below. The last one calls a library, whose file has another name than
        # elsewhere. `cns` puts it next to the program, with that name.
        for program in examples/library.cns tests/systems/network.cns tests/systems/tasks.cns; do
            name="$try/$(basename "$program" .cns)"
            target/debug/cns build --native --for "$system" "$program" -o "$name.exe"
            target/debug/cns run "$program" > "$name.wanted" 2> /dev/null
        done
        # What `long` is in C has 32 bits there.
        sed -e 's/UInt64/UInt32/g' -e 's/to_uint64/to_uint32/' tests/systems/zlib.cns > "$try/zlib.cns"
        cp "${WINDOWS_LIBRARIES:-/usr/x86_64-w64-mingw32/lib}/zlib1.dll" "$try/libraries/z.dll"
        target/debug/cns build --native --for "$system" --libraries "$try/libraries" "$try/zlib.cns" -o "$try/zlib.exe"
        [ -f "$try/zlib1.dll" ]
        printf '%s\n' "zlib 1" "sum 3421780262" "compressed: 0, to less than a tenth: true" "back: 0, the same: true" \
            > "$try/zlib.wanted"
        for program in library network tasks zlib; do
            (cd "$try" && "$wine" "$program.exe" > "$program.got" 2> "$program.said")
            # Each computer can have another version of that.
            sed -i 's/^zlib 1\.[0-9.]*$/zlib 1/' "$try/$program.got"
            cmp "$try/$program.wanted" "$try/$program.got"
        done
        echo "$system: four programs do the same in Wine"

        "$zig" cc -target x86_64-windows-gnu -O1 -s tests/systems/close.c -o "$try/close.exe"
        target/debug/cns build --native --for "$system" tests/systems/service.cns -o "$try/service.exe"
        printf '%s\n' "nobody waits any more" "the program has ended with 0" > "$try/close.wanted"
        (cd "$try" && "$wine" close.exe service.exe | tr -d '\r' > close.got)
        cmp "$try/close.wanted" "$try/close.got"
        echo "$system: a service ends in order if somebody closes its console"

        apps="$try/apps"
        tests/systems/windows-apps.sh target/debug/cns "$zig" "$apps"
        tests/systems/window.sh "$apps" "$wine"

        # There, no program can have too many files. If Linux says so, Wine does not know what to say.
        without="--skip there_can_be_few_files --skip lookups_can_lack_files --skip idle_connections_make_room"
        without="$without --skip files_can_be_free_again"
        run_tests random_tasks_do at_every_turn cancelled can_be_stopped random_programs_do_what
        exec 3>&-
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

    # First, some programs in the whole system, as others would start them. One has files and a database, one uses the network, one
    # stops tasks, and the last one calls a library that is there.
    try="$PWD/target/ubuntu-18.10/try-$system"
    rm -rf "$try"
    mkdir "$try"
    for program in examples/library.cns tests/systems/network.cns tests/systems/tasks.cns; do
        name="$try/$(basename "$program" .cns)"
        target/debug/cns build --native --for "$system" "$program" -o "$name"
        target/debug/cns run "$program" > "$name.wanted" 2> /dev/null
    done
    target/debug/cns build --native --for "$system" --libraries "$old/lib/$gnu" tests/systems/zlib.cns -o "$try/zlib"
    printf '%s\n' "zlib 1.2.11" "sum 3421780262" "compressed: 0, to less than a tenth: true" "back: 0, the same: true" \
        > "$try/zlib.wanted"
    emulate=
    [ "$system" = linux-x86_64 ] || emulate=/emulator
    # Every usual system has certificates, but not this image. So it gets those of this computer.
    trusted=/etc/ssl/certs/ca-certificates.crt
    [ -f "$trusted" ] || trusted=/etc/pki/tls/certs/ca-bundle.crt
    for program in library network tasks zlib; do
        podman run --rm --network=none --security-opt label=disable --arch "$arch" -v "$try:/try" \
            -v "$trusted:/etc/ssl/certs/ca-certificates.crt:ro" ${emulate:+-v "$emulator:/emulator:ro"} \
            -w /tmp "$image" $emulate "/try/$program" > "$try/$program.got" 2> "$try/$program.said"
        cmp "$try/$program.wanted" "$try/$program.got"
    done
    echo "$system: four programs do the same on Ubuntu 18.10"

    # The emulator has a thread of its own, which the test that counts them cannot tell from those of the program.
    run_tests ${emulate:+--skip a_program_uses_the_cores}
done
[ -z "$failed" ] || { echo "something has failed for$failed"; exit 1; }
