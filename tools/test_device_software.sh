#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
OUT=target/device-software
mkdir -p "$OUT"
cc -fPIC -D_GNU_SOURCE -std=c11 -Wall -Wextra -Werror -pthread -Itests/software-manager -Itests/dma-mock -c tests/device-software/fixture.c -o "$OUT/fixture.o"
cc -fPIC -std=c11 -Wall -Wextra -Werror -pthread -Itests/software-manager -c tests/device-software/manager.c -o "$OUT/manager.o"
cc -fPIC -D_GNU_SOURCE -std=c11 -Wall -Wextra -Werror -c tests/pf-software/registry.c -o "$OUT/registry.o"
cc -fPIC -std=c11 -Wall -Wextra -Werror -pthread -c tests/device-software/thread.c -o "$OUT/thread.o"
. ./tools/host_rlib_env.sh
"$RUSTC" --edition=2024 --cfg nv_rs_build_product_resolved --test tests/device-software/owned.rs --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$OUT/fixture.o" -C link-arg="$OUT/manager.o" -C link-arg="$OUT/registry.o" -C link-arg="$OUT/thread.o" -C link-arg=-lpthread -o "$OUT/test"
"$OUT/test" --test-threads=1
