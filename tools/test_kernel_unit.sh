#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

mkdir -p target
out=$(mktemp -d target/kernel-unit.XXXXXXXX)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/nv-rs-kernel-unit.XXXXXXXX")
trap 'rm -rf -- "$out" "$tmp"' EXIT
export TMPDIR="$tmp"

cc=${CC:-cc}
rustc=${RUSTC:-rustc}
"$cc" -fPIC -std=c11 -Wall -Wextra -Werror -pthread -Itests/dma-mock \
    -c tests/dma-mock/ffi.c -o "$out/dma.o"
"$cc" -fPIC -std=c2x -Wall -Wextra -Werror -pthread -Itests/dma-mock \
    -c tests/kernel-unit/ffi.c -o "$out/kernel-unit.o"

"$rustc" --edition=2024 --crate-name nv_rs_abi --crate-type=rlib \
    src/common/abi/src/lib.rs -o "$out/libnv_rs_abi.rlib"
"$rustc" --edition=2024 --crate-name nv_rs_core --crate-type=rlib \
    src/nvidia/src/lib.rs --extern nv_rs_abi="$out/libnv_rs_abi.rlib" -o "$out/libnv_rs_core.rlib"
"$rustc" --edition=2024 --test --crate-name nv_rs_kernel --cfg 'feature="host"' \
    src/nvidia/kernel/lib.rs --extern nv_rs_abi="$out/libnv_rs_abi.rlib" \
    --extern nv_rs_core="$out/libnv_rs_core.rlib" -L dependency="$out" \
    -C link-arg="$out/dma.o" -C link-arg="$out/kernel-unit.o" -C link-arg=-lpthread -o "$out/kernel-tests"

"$out/kernel-tests" "$@" --test-threads=1
