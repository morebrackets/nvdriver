#!/usr/bin/env bash
# Safely reload Stage 1 live desktop stack:
#   nvidia_rs.ko + nvidia_rs_modeset_bridge.ko + stock nvidia-modeset.ko + stock nvidia-drm.ko
# Run from an SSH session (stopping gdm3 ends any active graphical session).
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
    echo "error: run with sudo: sudo bash $0" >&2
    exit 1
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KVER="$(uname -r)"
MOD_DIR="/lib/modules/${KVER}/updates/nvidia-rs"
STOCK_DIR="/lib/modules/${KVER}/kernel/nvidia-580-open"
PCI_BDF="${NV_RS_PCI_TARGET:-0000:01:00.0}"
DRIVER_VER="${NV_RS_DRIVER_VERSION:-$(modinfo -F version "${STOCK_DIR}/nvidia-modeset.ko" 2>/dev/null || echo 580.178.04)}"

# Pre-flight health check (allow nvidia_rs_rt* normally parked in nv_rs_runtime_park_wait)
STUCK_NV="$(ps -eo pid,stat,comm,wchan:32 | awk '$2 ~ /^D/ && ($3 ~ /nv_open_q|nvidia/) && !($3 ~ /^nvidia_rs_rt/ && $4 == "nv_rs_runtime_park_wait")')"
if [ -n "${STUCK_NV}" ]; then
    echo "error: found uninterruptible (D-state) nvidia process; refusing to reload" >&2
    echo "${STUCK_NV}" >&2
    exit 1
fi

fw_file_exists() {
    local rel="$1"
    local dir
    for dir in "/lib/firmware/updates/${KVER}" "/lib/firmware/updates" "/lib/firmware/${KVER}" "/lib/firmware"; do
        if [ -r "${dir}/${rel}" ] || [ -r "${dir}/${rel}.zst" ] || [ -r "${dir}/${rel}.xz" ]; then
            return 0
        fi
    done
    return 1
}

# Ada Lovelace (RTX 40 series) firmware check: cold-boot AD10x requires scrubber-580.bin
# (in ad102/gsp/ or ad102/sec2/) plus bootloader/booter_{load,unload}-580.bin in ad102/gsp/.
if [ -r "/sys/bus/pci/devices/${PCI_BDF}/device" ]; then
    PCI_DEV_HEX="$(cat "/sys/bus/pci/devices/${PCI_BDF}/device" 2>/dev/null || echo 0)"
    PCI_DEV_NUM=$((PCI_DEV_HEX))
    if [ "${PCI_DEV_NUM}" -ge $((0x2680)) ] && [ "${PCI_DEV_NUM}" -le $((0x28ff)) ]; then
        MISSING_ADA_FW=""
        for fw in bootloader-580.bin booter_load-580.bin booter_unload-580.bin; do
            if ! fw_file_exists "nvidia/ad102/gsp/${fw}"; then
                MISSING_ADA_FW="${MISSING_ADA_FW} ${fw}"
            fi
        done
        if ! fw_file_exists "nvidia/ad102/gsp/scrubber-580.bin" && \
           ! fw_file_exists "nvidia/ad102/sec2/scrubber-580.bin"; then
            MISSING_ADA_FW="${MISSING_ADA_FW} scrubber-580.bin"
        fi
        if [ -n "${MISSING_ADA_FW}" ]; then
            RM_OBJ_HINT="/usr/src/nvidia-${DRIVER_VER}/nvidia/nv-kernel.o_binary"
            if [ ! -r "${RM_OBJ_HINT}" ]; then
                RM_OBJ_HINT="$(find /usr/src -maxdepth 3 -path '/usr/src/nvidia-580*/nvidia/nv-kernel.o_binary' 2>/dev/null | head -n 1 || true)"
                [ -n "${RM_OBJ_HINT}" ] || RM_OBJ_HINT="/usr/src/nvidia-580.178.04/nvidia/nv-kernel.o_binary"
            fi
            echo "error: Ada Lovelace GPU (${PCI_BDF}, dev=${PCI_DEV_HEX}) is missing /lib/firmware/nvidia/ad102/gsp/:${MISSING_ADA_FW}" >&2
            echo "       Extract 580 Ada GSP boot/scrubber ucode before cutting over the live desktop:" >&2
            echo "         sudo python3 ${REPO_ROOT}/tools/extract_gsp_boot_ucode.py --rm-object \"${RM_OBJ_HINT}\" --chip ad102 --out-dir /lib/firmware/nvidia" >&2
            if [ "${NV_RS_ALLOW_MISSING_FW:-0}" != "1" ]; then
                echo "       Refusing to stop GDM/unbind stock nvidia without required cold-boot firmware (set NV_RS_ALLOW_MISSING_FW=1 to override)." >&2
                exit 1
            fi
        fi
    elif { [ "${PCI_DEV_NUM}" -ge $((0x2b80)) ] && [ "${PCI_DEV_NUM}" -le $((0x2dff)) ]; } || \
         { [ "${PCI_DEV_NUM}" -ge $((0x2f00)) ] && [ "${PCI_DEV_NUM}" -le $((0x2fff)) ]; }; then
        MISSING_BW_FW=""
        for fw in bootloader-580.bin fmc-580.bin; do
            if ! fw_file_exists "nvidia/gb202/gsp/${fw}"; then
                MISSING_BW_FW="${MISSING_BW_FW} ${fw}"
            fi
        done
        if [ -n "${MISSING_BW_FW}" ]; then
            RM_OBJ_HINT="/usr/src/nvidia-${DRIVER_VER}/nvidia/nv-kernel.o_binary"
            if [ ! -r "${RM_OBJ_HINT}" ]; then
                RM_OBJ_HINT="$(find /usr/src -maxdepth 3 -path '/usr/src/nvidia-580*/nvidia/nv-kernel.o_binary' 2>/dev/null | head -n 1 || true)"
                [ -n "${RM_OBJ_HINT}" ] || RM_OBJ_HINT="/usr/src/nvidia-580.178.04/nvidia/nv-kernel.o_binary"
            fi
            echo "error: Blackwell GPU (${PCI_BDF}, dev=${PCI_DEV_HEX}) is missing /lib/firmware/nvidia/gb202/gsp/:${MISSING_BW_FW}" >&2
            echo "       Extract 580 Blackwell GSP-FMC ucode before cutting over the live desktop:" >&2
            echo "         sudo python3 ${REPO_ROOT}/tools/extract_gsp_boot_ucode.py --rm-object \"${RM_OBJ_HINT}\" --chip gb202 --out-dir /lib/firmware/nvidia" >&2
            if [ "${NV_RS_ALLOW_MISSING_FW:-0}" != "1" ]; then
                echo "       Refusing to stop GDM/unbind stock nvidia without required cold-boot firmware (set NV_RS_ALLOW_MISSING_FW=1 to override)." >&2
                exit 1
            fi
        fi
    fi
fi

# Resolve the selected MOK certificate using the same key-pair precedence as
# tools/sign_modules.sh, with certificate-only fallback for pre-signed modules.
SELECTED_MOK_CERT=""
if [ -n "${MOK_KEY:-}" ] && [ -n "${MOK_CERT:-}" ]; then
    SELECTED_MOK_CERT="${MOK_CERT}"
elif [ -n "${MOK_CERT:-}" ]; then
    SELECTED_MOK_CERT="${MOK_CERT}"
elif [ -r /var/lib/shim-signed/mok/MOK.priv ] && [ -r /var/lib/shim-signed/mok/MOK.der ]; then
    SELECTED_MOK_CERT="/var/lib/shim-signed/mok/MOK.der"
elif [ -r /var/lib/dkms/mok.key ] && [ -r /var/lib/dkms/mok.pub ]; then
    SELECTED_MOK_CERT="/var/lib/dkms/mok.pub"
elif [ -r /var/lib/shim-signed/mok/MOK.der ]; then
    SELECTED_MOK_CERT="/var/lib/shim-signed/mok/MOK.der"
elif [ -r /var/lib/dkms/mok.pub ]; then
    SELECTED_MOK_CERT="/var/lib/dkms/mok.pub"
fi

module_matches_mok() {
    local ko="$1"
    [ -r "${ko}" ] || return 1
    [ -n "${SELECTED_MOK_CERT}" ] && [ -r "${SELECTED_MOK_CERT}" ] || return 1
    command -v openssl >/dev/null 2>&1 || return 1

    local size id_type b0 b1 b2 b3 sig_len payload_len tmpdir rc=0
    size="$(stat -c '%s' "${ko}" 2>/dev/null || echo 0)"
    if [ "${size}" -le 40 ]; then
        return 1
    fi

    # Verify exact 28-byte kernel module signature magic: "~Module signature appended~\n"
    if [ "$(tail -c 28 "${ko}" | od -An -tx1 -v | tr -d ' \n')" != "7e4d6f64756c65207369676e617475726520617070656e6465647e0a" ]; then
        return 1
    fi

    # Parse 12-byte struct module_signature preceding the magic (id_type=2 is PKCS#7).
    read -r _ _ id_type _ _ _ _ _ b0 b1 b2 b3 <<< "$(
        tail -c 40 "${ko}" | head -c 12 | od -An -tu1 -v | tr '\n' ' '
    )" || return 1
    if [ -z "${id_type}" ] || [ -z "${b3}" ] || [ "${id_type}" -ne 2 ]; then
        return 1
    fi
    sig_len=$(( (b0 << 24) | (b1 << 16) | (b2 << 8) | b3 ))
    if [ "${sig_len}" -le 0 ] || [ "${size}" -le $((sig_len + 40)) ]; then
        return 1
    fi
    payload_len=$((size - 40 - sig_len))

    tmpdir="$(mktemp -d)"
    if ! { openssl x509 -inform DER -in "${SELECTED_MOK_CERT}" -out "${tmpdir}/mok.pem" 2>/dev/null \
           || openssl x509 -inform PEM -in "${SELECTED_MOK_CERT}" -out "${tmpdir}/mok.pem" 2>/dev/null; }; then
        rm -rf "${tmpdir}"
        return 1
    fi

    head -c "${payload_len}" "${ko}" > "${tmpdir}/payload"
    tail -c "$((sig_len + 40))" "${ko}" | head -c "${sig_len}" > "${tmpdir}/sig.der"

    openssl cms -verify -binary -inform DER \
        -in "${tmpdir}/sig.der" \
        -content "${tmpdir}/payload" \
        -certfile "${tmpdir}/mok.pem" \
        -nointern -noverify \
        -out /dev/null >/dev/null 2>&1 || rc=$?
    rm -rf "${tmpdir}"
    return "${rc}"
}

# Install freshly built & signed modules from repo if present, and ensure
# required Stage 1 modules verify against the selected MOK before teardown.
SIGN_TARGETS=()
for pair in \
    "${REPO_ROOT}/kernel-open/nvidia_rs.ko:${MOD_DIR}/nvidia_rs.ko" \
    "${REPO_ROOT}/kernel-open/modeset_bridge/nvidia_rs_modeset_bridge.ko:${MOD_DIR}/nvidia_rs_modeset_bridge.ko"; do
    repo_ko="${pair%%:*}"
    inst_ko="${pair#*:}"
    if [ -f "${repo_ko}" ]; then
        if ! module_matches_mok "${repo_ko}"; then
            SIGN_TARGETS+=("${repo_ko}")
        fi
    elif [ -f "${inst_ko}" ]; then
        if ! module_matches_mok "${inst_ko}"; then
            SIGN_TARGETS+=("${inst_ko}")
        fi
    else
        echo "error: required module not found in repo or ${MOD_DIR}: $(basename "${inst_ko}")" >&2
        exit 1
    fi
done
if [ "${#SIGN_TARGETS[@]}" -gt 0 ]; then
    echo "=== Signing required Stage 1 modules ==="
    bash "${REPO_ROOT}/tools/sign_modules.sh" "${SIGN_TARGETS[@]}"
fi
if [ -f "${REPO_ROOT}/kernel-open/nvidia_rs.ko" ]; then
    install -d -m 0755 "${MOD_DIR}"
    install -m 0644 "${REPO_ROOT}/kernel-open/nvidia_rs.ko" "${MOD_DIR}/nvidia_rs.ko"
fi
if [ -f "${REPO_ROOT}/kernel-open/modeset_bridge/nvidia_rs_modeset_bridge.ko" ]; then
    install -d -m 0755 "${MOD_DIR}"
    install -m 0644 "${REPO_ROOT}/kernel-open/modeset_bridge/nvidia_rs_modeset_bridge.ko" \
        "${MOD_DIR}/nvidia_rs_modeset_bridge.ko"
fi
for inst_ko in "${MOD_DIR}/nvidia_rs.ko" "${MOD_DIR}/nvidia_rs_modeset_bridge.ko"; do
    if ! module_matches_mok "${inst_ko}"; then
        echo "error: module signature failed verification against ${SELECTED_MOK_CERT:-<none>}: ${inst_ko}" >&2
        exit 1
    fi
done

GDM_WAS_ACTIVE=0
if systemctl is-active --quiet gdm3; then
    GDM_WAS_ACTIVE=1
fi

restore_module() {
    local mod="$1"
    case "${mod}" in
        nvidia_rs_modeset_bridge)
            insmod "${MOD_DIR}/nvidia_rs_modeset_bridge.ko" || true
            ;;
        nvidia_modeset)
            insmod "${STOCK_DIR}/nvidia-modeset.ko" || true
            if [ ! -e /dev/nvidia-modeset ]; then
                mknod -m 0666 /dev/nvidia-modeset c 195 254 || true
            else
                chmod 0666 /dev/nvidia-modeset || true
            fi
            ;;
        nvidia_drm)
            insmod "${STOCK_DIR}/nvidia-drm.ko" modeset=1 || true
            ;;
        nvidia_rs_modeset)
            insmod "${MOD_DIR}/nvidia_rs_modeset.ko" "${SAVED_MODESET_ARGS[@]}" || true
            if [ -e /dev/nvidia-rs-modeset ] && [ ! -e /dev/nvidia-modeset ]; then
                ln -sf nvidia-rs-modeset /dev/nvidia-modeset || true
            fi
            ;;
        nvidia_rs_drm)
            insmod "${MOD_DIR}/nvidia_rs_drm.ko" modeset=1 compat_drm_name=1 || true
            ;;
    esac
}

bind_nvidia_rs() {
    local driver=/sys/bus/pci/drivers/nvidia_rs
    if [ ! -e "${driver}/${PCI_BDF}" ]; then
        if ! echo "${PCI_BDF}" > "${driver}/bind" || [ ! -e "${driver}/${PCI_BDF}" ]; then
            echo "error: failed to bind ${PCI_BDF} to nvidia_rs" >&2
            return 1
        fi
    fi
}

wait_nvidia_rs_unloadable() {
    local module=/sys/module/nvidia_rs
    local deadline=$((SECONDS + 60)) refcnt
    while :; do
        if [ ! -e "${module}" ]; then
            return 0
        fi
        if read -r refcnt 2>/dev/null < "${module}/refcnt" && [ "${refcnt}" = 0 ] &&
            [ -d "${module}/holders" ] && ! compgen -G "${module}/holders/*" > /dev/null; then
            return 0
        fi
        if [ "${SECONDS}" -ge "${deadline}" ]; then
            return 1
        fi
        sleep 1
    done
}

rollback_teardown() {
    local reason="$1"
    echo "error: teardown failed (${reason}); restoring removed modules..." >&2
    if [ "${UNBOUND_NVIDIA_RS}" -eq 1 ] && ! bind_nvidia_rs; then
        exit 1
    fi
    local i
    for (( i=${#REMOVED_MODS[@]}-1; i>=0; i-- )); do
        echo "  restoring ${REMOVED_MODS[$i]}" >&2
        restore_module "${REMOVED_MODS[$i]}"
    done
    if [ "${GDM_WAS_ACTIVE}" -eq 1 ]; then
        echo "  restarting gdm3" >&2
        systemctl start gdm3 || true
    fi
    exit 1
}

echo "=== 1. Stopping gdm3 ==="
systemctl stop gdm3 || true

# Give GUI apps a few seconds to release /dev/dri/* and /dev/nvidia*
for _ in $(seq 1 20); do
    if ! lsof /dev/dri/card0 /dev/dri/renderD128 /dev/nvidiactl /dev/nvidia0 /dev/nvidia-modeset >/dev/null 2>&1; then
        break
    fi
    sleep 0.5
done

REMOVED_MODS=()
UNBOUND_NVIDIA_RS=0
SAVED_MODESET_ARGS=()
if [ -r /sys/module/nvidia_rs_modeset/parameters/modeset_sysfs_compat ]; then
    case "$(cat /sys/module/nvidia_rs_modeset/parameters/modeset_sysfs_compat 2>/dev/null || true)" in
        Y|y|1) SAVED_MODESET_ARGS+=("modeset_sysfs_compat=1") ;;
        N|n|0) SAVED_MODESET_ARGS+=("modeset_sysfs_compat=0") ;;
    esac
fi
echo "=== 2. Unloading Stage 1/2 modules ==="
for mod in nvidia_rs_drm nvidia_rs_modeset nvidia_drm nvidia_modeset nvidia_rs_modeset_bridge; do
    if lsmod | awk '{print $1}' | grep -qx "${mod}"; then
        if ! rmmod "${mod}"; then
            rollback_teardown "rmmod ${mod}"
        fi
        REMOVED_MODS+=("${mod}")
    fi
done

if [ -e "/sys/bus/pci/drivers/nvidia_rs/${PCI_BDF}" ]; then
    if ! echo "${PCI_BDF}" > /sys/bus/pci/drivers/nvidia_rs/unbind; then
        rollback_teardown "unbind ${PCI_BDF}"
    fi
    UNBOUND_NVIDIA_RS=1
    if ! wait_nvidia_rs_unloadable; then
        rollback_teardown "nvidia_rs still pinned after 60 seconds"
    fi
fi

if [ -e /sys/module/nvidia_rs ]; then
    if ! rmmod nvidia_rs; then
        rollback_teardown "rmmod nvidia_rs"
    fi
fi

echo "=== 3. Loading Stage 1 modules ==="
mkdir -p /run/modprobe.d
cat > /run/modprobe.d/nvidia-rs-mask.conf <<'MASK'
install nvidia /bin/true
install nvidia_uvm /bin/true
MASK

modprobe drm_ttm_helper || true
modprobe video || true

insmod "${MOD_DIR}/nvidia_rs.ko" \
    compat_chardev_major=1 \
    pci_target="${PCI_BDF}" \
    runtime_engines=1 \
    gsp_abi=580 \
    driver_version="${DRIVER_VER}"

bind_nvidia_rs

chmod 0666 /dev/nvidiactl /dev/nvidia0 2>/dev/null || true
if [ -e /dev/nvidia-rs-uvm ] && [ ! -e /dev/nvidia-uvm ]; then
    ln -sf nvidia-rs-uvm /dev/nvidia-uvm
fi

insmod "${MOD_DIR}/nvidia_rs_modeset_bridge.ko"
insmod "${STOCK_DIR}/nvidia-modeset.ko"
if [ ! -e /dev/nvidia-modeset ]; then
    mknod -m 0666 /dev/nvidia-modeset c 195 254
else
    chmod 0666 /dev/nvidia-modeset
fi
insmod "${STOCK_DIR}/nvidia-drm.ko" modeset=1

udevadm trigger --subsystem-match=drm --action=add || true
udevadm trigger --subsystem-match=misc --action=add || true
udevadm settle --timeout=10 || true

echo "=== 4. Starting gdm3 ==="
systemctl start gdm3

echo "=== Loaded modules ==="
lsmod | grep -iE 'nvidia|drm'
echo "=== Reload complete ==="
