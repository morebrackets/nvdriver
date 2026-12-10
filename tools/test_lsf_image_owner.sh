#!/bin/bash
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
. ./tools/host_rlib_env.sh
nv_rs_resolve_clippy_driver
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
"$RUSTC" --edition=2024 --test --crate-name owner \
    --cfg 'feature="codegen_audit"' \
    --check-cfg 'cfg(docsrs,test)' --check-cfg 'cfg(feature, values("codegen_audit"))' \
    tests/lsf-image/owned.rs \
    --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" \
    -L dependency="$HOST_RLIB_DIR" \
    -o "$work/owner"
"$work/owner"
"$CLIPPY_DRIVER" --sysroot "$NV_RS_RUSTC_SYSROOT" \
    --edition=2024 --test --crate-name owner --emit=metadata -D warnings \
    --cfg 'feature="codegen_audit"' \
    --check-cfg 'cfg(docsrs,test)' --check-cfg 'cfg(feature, values("codegen_audit"))' \
    tests/lsf-image/owned.rs \
    --extern nv_rs_core="$HOST_RLIB_DIR/libnv_rs_core.rlib" \
    -L dependency="$HOST_RLIB_DIR" \
    -o "$work/owner.rmeta"
