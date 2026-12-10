#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/rom-capture-bridge"
mkdir -p "$TASK_OUT"
. ./tools/host_rlib_env.sh
cc -fPIC -std=c11 -Wall -Wextra -Werror -pthread -Itests/dma-mock -c tests/dma-mock/rom_capture.c -o "$TASK_OUT/c-adapter.o"
"$RUSTC" --edition=2024 --test --crate-name nv_rom_capture -C opt-level=2 tests/dma-mock/rom_capture.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$TASK_OUT/c-adapter.o" -C link-arg=-lpthread -o "$TASK_OUT/rust-fixture"
"$TASK_OUT/rust-fixture"
