#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
TASK_OUT=target/registry
mkdir -p "$TASK_OUT"
. ./tools/host_rlib_env.sh
cc -std=c11 -Wall -Wextra -Werror tests/registry/adapter.c -o "$TASK_OUT/c-fixture"
"$TASK_OUT/c-fixture"
cc -fPIC -std=c11 -Wall -Wextra -Werror -c tests/registry/ffi.c -o "$TASK_OUT/registry.o"
cc -fPIC -std=c11 -Wall -Wextra -Werror -c tests/pf-software/ffi.c -o "$TASK_OUT/cpu.o"
"$RUSTC" --edition=2024 --test --crate-name nv_registry tests/registry/owned.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$TASK_OUT/registry.o" -C link-arg="$TASK_OUT/cpu.o" -o "$TASK_OUT/fixture"
"$TASK_OUT/fixture"
