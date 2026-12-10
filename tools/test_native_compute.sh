#!/bin/sh
set -eu
TASK_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$TASK_ROOT"
TASK_OUT="$TASK_ROOT/target/native-compute"
mkdir -p "$TASK_OUT"
ANALYSIS_ROOT=${NV_RS_ANALYSIS_ROOT:-/home/geodd/nvidia-driver/analysis-580.178.04}
OPEN_GPU_DOC_COMPUTE=${OPEN_GPU_DOC_COMPUTE:-$ANALYSIS_ROOT/reference/open-gpu-doc/classes/compute}
if [ ! -d "$OPEN_GPU_DOC_COMPUTE" ]; then
    echo "SKIP: open-gpu-doc compute headers not found at $OPEN_GPU_DOC_COMPUTE (set OPEN_GPU_DOC_COMPUTE to run)" >&2
    exit 2
fi
. ./tools/host_rlib_env.sh
cc -fPIC -std=c11 -Wall -Wextra -Werror -I"$OPEN_GPU_DOC_COMPUTE" -c tests/native-compute/oracle.c -o "$TASK_OUT/oracle.o"
"$RUSTC" --edition=2024 --test tests/native-compute/fixture.rs --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" --extern nv_rs_abi="$HOST_RLIB_DIR/libnv_rs_abi.rlib" -L dependency="$HOST_RLIB_DIR" -C link-arg="$TASK_OUT/oracle.o" -o "$TASK_OUT/fixture"
"$TASK_OUT/fixture"
