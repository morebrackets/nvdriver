#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/rom-fw-bridge"
mkdir -p "$TASK_OUT"
. ./tools/host_rlib_env.sh
cc -fPIC -std=c11 -Wall -Wextra -Werror -pthread -Itests/rom-fw-mock -Itests/dma-mock -c tests/rom-fw-mock/fixture.c -o "$TASK_OUT/c-adapter.o"
"$RUSTC" -D warnings --edition=2024 --test --crate-name nv_rom_fw -C opt-level=2 tests/rom-fw-mock/fixture.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$TASK_OUT/c-adapter.o" -C link-arg=-lpthread -o "$TASK_OUT/rust-fixture"
"$TASK_OUT/rust-fixture"
