# POSIX sh helper sourced by host-fixture test scripts from the repository root.
# Sets RUSTC and HOST_RLIB_DIR (an immutable directory containing libnv_rs_abi.rlib
# and libnv_rs_core.rlib). If NV_RS_HOST_RLIB_DIR is set, verifies its receipt
# against the active RUSTC and source tree (failing closed if stale/mismatched).
# Also defines nv_rs_resolve_clippy_driver (sets CLIPPY_DRIVER and NV_RS_RUSTC_SYSROOT).

if [ -z "${RUSTC:-}" ]; then
    if RUSTC=$(command -v rustc 2>/dev/null); then
        :
    elif [ -n "${CARGO_HOME:-}" ] && [ -f "$CARGO_HOME/bin/rustc" ] && [ -x "$CARGO_HOME/bin/rustc" ]; then
        RUSTC="$CARGO_HOME/bin/rustc"
    elif [ -n "${HOME:-}" ] && [ -f "$HOME/.cargo/bin/rustc" ] && [ -x "$HOME/.cargo/bin/rustc" ]; then
        RUSTC="$HOME/.cargo/bin/rustc"
    else
        echo "error: rustc not found (set RUSTC or CARGO_HOME, or add rustc to PATH)" >&2
        exit 1
    fi
fi

if [ -n "${NV_RS_HOST_RLIB_DIR:-}" ]; then
    HOST_RLIB_DIR=$(RUSTC="$RUSTC" python3 ./tools/ensure_host_rlibs.py --verify-only --out-dir "$NV_RS_HOST_RLIB_DIR") || exit 1
else
    HOST_RLIB_DIR=$(RUSTC="$RUSTC" python3 ./tools/ensure_host_rlibs.py) || exit 1
fi

nv_rs_resolve_clippy_driver() {
    NV_RS_RUSTC_SYSROOT=$("$RUSTC" --print sysroot) || return 1
    _nv_rs_rustc_ver=$("$RUSTC" -vV) || return 1

    if [ -n "${CLIPPY_DRIVER:-}" ]; then
        _nv_rs_cand="$CLIPPY_DRIVER"
        if [ ! -f "$_nv_rs_cand" ] || [ ! -x "$_nv_rs_cand" ]; then
            _nv_rs_cand=$(command -v "$CLIPPY_DRIVER" 2>/dev/null) || {
                echo "error: CLIPPY_DRIVER=$CLIPPY_DRIVER is not executable" >&2
                unset _nv_rs_rustc_ver _nv_rs_cand
                return 1
            }
        fi
        _nv_rs_clippy_ver=$("$_nv_rs_cand" --sysroot "$NV_RS_RUSTC_SYSROOT" -vV 2>/dev/null) || {
            echo "error: CLIPPY_DRIVER=$CLIPPY_DRIVER failed to run" >&2
            unset _nv_rs_rustc_ver _nv_rs_cand
            return 1
        }
        if [ "$_nv_rs_clippy_ver" != "$_nv_rs_rustc_ver" ]; then
            echo "error: CLIPPY_DRIVER=$CLIPPY_DRIVER version does not match RUSTC=$RUSTC" >&2
            unset _nv_rs_rustc_ver _nv_rs_cand _nv_rs_clippy_ver
            return 1
        fi
        CLIPPY_DRIVER="$_nv_rs_cand"
        unset _nv_rs_rustc_ver _nv_rs_cand _nv_rs_clippy_ver
        return 0
    fi

    _nv_rs_rustc_path=$(command -v "$RUSTC" 2>/dev/null || printf '%s' "$RUSTC")
    _nv_rs_rustc_dir=$(dirname -- "$_nv_rs_rustc_path")
    for _nv_rs_cand in \
        "$_nv_rs_rustc_dir/clippy-driver" \
        "$NV_RS_RUSTC_SYSROOT/bin/clippy-driver" \
        "$(command -v clippy-driver 2>/dev/null || true)"; do
        [ -n "$_nv_rs_cand" ] && [ -f "$_nv_rs_cand" ] && [ -x "$_nv_rs_cand" ] || continue
        _nv_rs_clippy_ver=$("$_nv_rs_cand" --sysroot "$NV_RS_RUSTC_SYSROOT" -vV 2>/dev/null || true)
        if [ "$_nv_rs_clippy_ver" = "$_nv_rs_rustc_ver" ]; then
            CLIPPY_DRIVER="$_nv_rs_cand"
            unset _nv_rs_rustc_ver _nv_rs_rustc_path _nv_rs_rustc_dir _nv_rs_cand _nv_rs_clippy_ver
            return 0
        fi
    done

    unset _nv_rs_rustc_ver _nv_rs_rustc_path _nv_rs_rustc_dir _nv_rs_cand _nv_rs_clippy_ver
    echo "error: matching clippy-driver not found for RUSTC=$RUSTC (install rustup clippy component or set CLIPPY_DRIVER)" >&2
    return 1
}
