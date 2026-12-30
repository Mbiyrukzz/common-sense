#!/bin/sh
# Builds `cns` for ARM, and runs the tests of native programs with it, on a computer with another
# processor. Arguments are for `cargo test`, as in `tests/arm/run.sh --test native_tasks`.
#
# This needs podman, and Rust for ARM: rustup target add aarch64-unknown-linux-gnu
#
# Without arguments, it takes about an hour, as nearly everything runs in an emulator. Three tests are left
# out: one needs Python, and the emulator does not tell a program that another one is missing.
set -eu
cd "$(dirname "$0")/../.."
podman image exists cns-arm || podman build -t cns-arm tests/arm
mkdir -p target/arm
[ $# -gt 0 ] || set -- --no-fail-fast --test native --test native_tasks --test native_threads --test native_threads_outside --test native_outside \
    --test native_server --test native_client --test native_real_databases --test conformance --test systems \
    -- --skip what_can_go_wrong_when_building --skip there_is_no_compiler --skip the_server_of_python

# The programs that the tests build and start are for ARM too, and the system has to know who runs
# those. It only does in containers of this user, and until the computer starts again.
exec podman run --rm --privileged --security-opt label=disable \
    -v "$PWD:$PWD:ro" -v "$PWD/target/arm:$PWD/target/arm" -w "$PWD" \
    -v "$(rustc --print sysroot):/opt/rust:ro" -v "${CARGO_HOME:-$HOME/.cargo}/registry:/opt/cargo/registry" \
    -e CARGO_HOME=/opt/cargo -e CARGO_TARGET_DIR="$PWD/target/arm" -e CARGO_NET_OFFLINE=true \
    -e PATH=/opt/rust/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    -e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    -e CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    -e QEMU_LD_PREFIX=/usr/aarch64-linux-gnu \
    cns-arm sh -euc '
        mount -t binfmt_misc none /proc/sys/fs/binfmt_misc
        magic="\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00\xb7\x00"
        mask="\xff\xff\xff\xff\xff\xff\xff\x00\xff\xff\xff\xff\xff\xff\xff\xff\xfe\xff\xff\xff"
        [ -e /proc/sys/fs/binfmt_misc/cns-arm ] || printf %s ":cns-arm:M::$magic:$mask:/usr/bin/qemu-aarch64-static:F" > /proc/sys/fs/binfmt_misc/register
        cargo test --target aarch64-unknown-linux-gnu -p cns-cli --no-run "$@"
        # From here on, all C is for ARM. Before that, some was for this processor.
        mkdir /opt/arm && ln -s /usr/bin/aarch64-linux-gnu-gcc /opt/arm/cc
        PATH=/opt/arm:$PATH exec cargo test --target aarch64-unknown-linux-gnu -p cns-cli "$@"
    ' sh "$@"
