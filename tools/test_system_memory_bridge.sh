#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/system-memory-bridge"
mkdir -p "$TASK_OUT"
. ./tools/host_rlib_env.sh
cc -fPIC -std=c11 -Wall -Wextra -Werror -DNV_RS_COPY_HOST_FIXTURE -Itests/dma-mock -c kernel-open/nvidia/memory_copy.c -o "$TASK_OUT/c-owner-copy.o"
cc -fPIC -std=c11 -Wall -Wextra -Werror -pthread -Itests/dma-mock -c tests/dma-mock/system_memory_ffi.c -o "$TASK_OUT/c-adapter.o"
"$RUSTC" --edition=2024 --test --crate-name nv_system_memory_bridge tests/dma-mock/system_memory_ffi.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$TASK_OUT/c-adapter.o" -C link-arg="$TASK_OUT/c-owner-copy.o" -C link-arg=-lpthread -o "$TASK_OUT/rust-fixture"
"$TASK_OUT/rust-fixture"
cc -fPIC -std=c11 -Wall -Wextra -Werror -pthread -DNV_RS_SYSMEM_EXPORT_FIXTURE -Itests/dma-mock -c tests/dma-mock/system_memory_ffi.c -o "$TASK_OUT/c-exports.o"
"$RUSTC" --edition=2024 --test --crate-name nv_sysmem_exports -C opt-level=2 tests/dma-mock/system_memory_exports.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$TASK_OUT/c-exports.o" -C link-arg="$TASK_OUT/c-owner-copy.o" -C link-arg=-lpthread -o "$TASK_OUT/exports-fixture"
"$TASK_OUT/exports-fixture"
"$RUSTC" --edition=2024 --test --crate-name nv_sysmem_real_lease -C opt-level=2 tests/dma-mock/system_memory_real_lease.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$TASK_OUT/c-exports.o" -C link-arg="$TASK_OUT/c-owner-copy.o" -C link-arg=-lpthread -o "$TASK_OUT/real-lease-fixture"
"$TASK_OUT/real-lease-fixture"
