#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/timeout-runtime"
mkdir -p "$TASK_OUT"
. ./tools/host_rlib_env.sh
cc -fPIC -std=c11 -Wall -Wextra -Werror -c tests/timeout-runtime/ffi.c -o "$TASK_OUT/cpu.o"
cc -fPIC -std=c11 -D_GNU_SOURCE -Wall -Wextra -Werror -c tests/pf-software/registry.c -o "$TASK_OUT/registry.o"
cc -fPIC -std=c11 -pthread -Wall -Wextra -Werror -c tests/thread-state/ffi.c -o "$TASK_OUT/thread.o"
"$RUSTC" --edition=2024 --test --crate-name nv_timeout_runtime tests/timeout-runtime/fixture.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$TASK_OUT/cpu.o" -C link-arg="$TASK_OUT/registry.o" -C link-arg="$TASK_OUT/thread.o" -C link-arg=-pthread -o "$TASK_OUT/fixture"
"$TASK_OUT/fixture"
for negative in identity record; do
    case "$negative" in
        identity) invalid_cfg=nv_rs_timeout_bad_lifetime; invalid_local=binding ;;
        record) invalid_cfg=nv_rs_timeout_bad_record; invalid_local=record ;;
    esac
    if "$RUSTC" --edition=2024 --test --cfg "$invalid_cfg" --crate-name nv_timeout_runtime_negative tests/timeout-runtime/fixture.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -o "$TASK_OUT/invalid-$negative" 2>"$TASK_OUT/invalid-$negative.log"; then
        echo "ERROR: escaping $negative borrow was accepted" >&2
        exit 1
    fi
    grep -Eq 'error\[E0515\]' "$TASK_OUT/invalid-$negative.log"
    grep -Eq "local variable .*${invalid_local}" "$TASK_OUT/invalid-$negative.log"
    echo "Scoped $negative compile-fail check passed"
done
