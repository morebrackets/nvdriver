#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
mkdir -p target/thread-state
. ./tools/host_rlib_env.sh
cc -fPIC -std=c11 -Wall -Wextra -Werror -pthread -c tests/thread-state/ffi.c -o target/thread-state/ffi.o
"$RUSTC" --edition=2024 --test tests/thread-state/fixture.rs \
  --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" \
  --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" \
  -L dependency="$HOST_RLIB_DIR" -C link-arg=target/thread-state/ffi.o -C link-arg=-pthread \
  -o target/thread-state/fixture
target/thread-state/fixture --test-threads=1
