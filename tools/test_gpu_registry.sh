#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/gpu-registry"
mkdir -p "$TASK_OUT"
. ./tools/host_rlib_env.sh
cc -fPIC -std=c11 -Wall -Wextra -Werror -pthread -Itests/dma-mock -c tests/dma-mock/gpu_registry.c -o "$TASK_OUT/adapter.o"
"$RUSTC" --edition=2024 --test --crate-name nv_gpu_registry tests/dma-mock/gpu_registry.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$TASK_OUT/adapter.o" -C link-arg=-lpthread -o "$TASK_OUT/fixture"
"$TASK_OUT/fixture"
