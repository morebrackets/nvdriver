#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/dma-bridge"
mkdir -p "$TASK_OUT"
. ./tools/host_rlib_env.sh
cc -std=c11 -Wall -Wextra -Werror -pthread -Itests/dma-mock tests/dma-mock/fixture.c -o "$TASK_OUT/c-fixture"
"$TASK_OUT/c-fixture"
cc -fPIC -std=c11 -Wall -Wextra -Werror -pthread -Itests/dma-mock -c tests/dma-mock/ffi.c -o "$TASK_OUT/c-adapter.o"
cc -fPIC -std=c11 -Wall -Wextra -Werror -Iabi/mmu -c tests/dma-mock/page_table_oracle.c -o "$TASK_OUT/table-oracle.o"
"$RUSTC" --edition=2024 --test --crate-name nv_dma_bridge tests/dma-mock/ffi.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$TASK_OUT/c-adapter.o" -C link-arg="$TASK_OUT/table-oracle.o" -C link-arg=-lpthread -o "$TASK_OUT/rust-fixture"
"$TASK_OUT/rust-fixture"
