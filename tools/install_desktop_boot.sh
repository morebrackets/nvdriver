#!/usr/bin/env bash
# Reversible normal-boot desktop integration for nvidia_rs on Ubuntu (UEFI Secure Boot + MOK).
# - NEVER overwrites /lib/modules/$(uname -r)/kernel/nvidia-580-open/*
# - Keeps stock Ubuntu + stock nvidia as permanent default GRUB entry 0
# - Adds one-shot selectable GRUB entries for Stage 1 and Stage 2 via `sudo grub-reboot`
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
    echo "error: run with sudo: sudo bash $0" >&2
    exit 1
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KVER="$(uname -r)"
DEST_DIR="/lib/modules/${KVER}/updates/nvidia-rs"
PCI_BDF="${NV_RS_PCI_TARGET:-0000:01:00.0}"

echo "=== 1. MOK-signing all 5 nvidia_rs modules ==="
bash "${REPO_ROOT}/tools/sign_modules.sh"

echo "=== 2. Installing signed modules to ${DEST_DIR} (stock kernel/nvidia-580-open untouched) ==="
install -d -m 0755 "${DEST_DIR}"
install -m 0644 "${REPO_ROOT}/kernel-open/nvidia_rs.ko" "${DEST_DIR}/nvidia_rs.ko"
install -m 0644 "${REPO_ROOT}/kernel-open/nvidia_rs_modeset.ko" "${DEST_DIR}/nvidia_rs_modeset.ko"
install -m 0644 "${REPO_ROOT}/kernel-open/nvidia_rs_drm.ko" "${DEST_DIR}/nvidia_rs_drm.ko"
install -m 0644 "${REPO_ROOT}/kernel-open/nvidia_rs_peermem.ko" "${DEST_DIR}/nvidia_rs_peermem.ko"
install -m 0644 "${REPO_ROOT}/kernel-open/modeset_bridge/nvidia_rs_modeset_bridge.ko" "${DEST_DIR}/nvidia_rs_modeset_bridge.ko"
depmod -a "${KVER}"

echo "=== 3. Installing udev rules (/etc/udev/rules.d/72-nvidia-rs.rules) ==="
cat > /etc/udev/rules.d/72-nvidia-rs.rules <<'EOF'
# nvidia_rs desktop device permissions, symlinks, and logind/switcheroo seat tags.
# Matches stock 71-nvidia.rules & 30-discrete-gpu.rules for DRIVERS=="nvidia_rs".
KERNEL=="nvidiactl", MODE="0666"
KERNEL=="nvidia[0-9]*", MODE="0666"
KERNEL=="nvidia-modeset", MODE="0666"
KERNEL=="nvidia-uvm", MODE="0666"
KERNEL=="nvidia-rs-rmapi-ctl", MODE="0666"
KERNEL=="nvidia-rs-rmapi-gpu[0-9]*", MODE="0666"
KERNEL=="nvidia-rs-uvm", MODE="0666", SYMLINK+="nvidia-uvm"
KERNEL=="nvidia-rs-modeset", MODE="0666", SYMLINK+="nvidia-modeset"
SUBSYSTEM=="drm", KERNEL=="card[0-9]*", DRIVERS=="nvidia_rs", TAG+="seat", TAG+="master-of-seat", TAG+="switcheroo-discrete-gpu"
SUBSYSTEM=="drm", KERNEL=="renderD[0-9]*", DRIVERS=="nvidia_rs", TAG+="seat", TAG+="switcheroo-discrete-gpu"
SUBSYSTEM=="pci", DRIVERS=="nvidia_rs", TAG+="seat", TAG+="switcheroo-discrete-gpu"
EOF
chmod 0644 /etc/udev/rules.d/72-nvidia-rs.rules
udevadm control --reload-rules

echo "=== 4. Installing early boot loader (/usr/local/sbin/nvidia-rs-boot.sh & systemd service) ==="
cat > /usr/local/sbin/nvidia-rs-boot.sh <<EOF
#!/usr/bin/env bash
set -euo pipefail

STAGE=""
for tok in \$(cat /proc/cmdline); do
    case "\$tok" in
        nv_rs_desktop=stage1) STAGE="stage1" ;;
        nv_rs_desktop=stage2) STAGE="stage2" ;;
        nv_rs_desktop=*) STAGE="\${tok#nv_rs_desktop=}" ;;
    esac
done

if [ -z "\$STAGE" ]; then
    exit 0
fi

KVER="\$(uname -r)"
MOD_DIR="/lib/modules/\${KVER}/updates/nvidia-rs"
STOCK_DIR="/lib/modules/\${KVER}/kernel/nvidia-580-open"
PCI_BDF="${PCI_BDF}"
DRIVER_VER="\$(modinfo -F version "\${STOCK_DIR}/nvidia-modeset.ko" 2>/dev/null || echo 580.178.04)"

# Prevent nvidia-modprobe / udev from triggering stock nvidia*.ko during desktop startup.
mkdir -p /run/modprobe.d
if [ "\$STAGE" = "stage2" ]; then
    cat > /run/modprobe.d/nvidia-rs-mask.conf <<'MASK'
install nvidia /bin/true
install nvidia_uvm /bin/true
install nvidia_modeset /bin/true
install nvidia_drm /bin/true
MASK
else
    cat > /run/modprobe.d/nvidia-rs-mask.conf <<'MASK'
install nvidia /bin/true
install nvidia_uvm /bin/true
MASK
fi

modprobe drm_ttm_helper || true
modprobe video || true

if [ ! -d /sys/module/nvidia_rs ]; then
    insmod "\${MOD_DIR}/nvidia_rs.ko" \\
        compat_chardev_major=1 \\
        pci_target="\${PCI_BDF}" \\
        runtime_engines=1 \\
        gsp_abi=580 \\
        driver_version="\${DRIVER_VER}"
else
    check_nvidia_rs_param() {
        local param="\$1" expected="\$2" pfile="/sys/module/nvidia_rs/parameters/\$1" actual
        if [ ! -r "\${pfile}" ]; then
            echo "nvidia-rs-boot: cannot read loaded nvidia_rs parameter '\${param}' (\${pfile})" >&2
            exit 1
        fi
        actual="\$(cat "\${pfile}")"
        if [ "\${expected}" = "__BOOL_TRUE__" ]; then
            case "\${actual}" in
                Y|1) return 0 ;;
            esac
            echo "nvidia-rs-boot: loaded nvidia_rs parameter \${param}='\${actual}' does not match expected enabled (Y/1)" >&2
            exit 1
        elif [ "\${actual}" != "\${expected}" ]; then
            echo "nvidia-rs-boot: loaded nvidia_rs parameter \${param}='\${actual}' does not match expected '\${expected}'" >&2
            exit 1
        fi
    }
    check_nvidia_rs_param compat_chardev_major __BOOL_TRUE__
    check_nvidia_rs_param pci_target "\${PCI_BDF}"
    check_nvidia_rs_param runtime_engines __BOOL_TRUE__
    check_nvidia_rs_param gsp_abi 580
    check_nvidia_rs_param driver_version "\${DRIVER_VER}"
fi

if [ ! -e "/sys/bus/pci/drivers/nvidia_rs/\${PCI_BDF}" ]; then
    echo "\${PCI_BDF}" > /sys/bus/pci/drivers/nvidia_rs/bind 2>/dev/null || true
fi
if [ ! -e "/sys/bus/pci/drivers/nvidia_rs/\${PCI_BDF}" ]; then
    echo "nvidia-rs-boot: failed to bind \${PCI_BDF} to nvidia_rs" >&2
    exit 1
fi

# Ensure standard device node permissions and UVM symlink.
chmod 0666 /dev/nvidiactl /dev/nvidia0 2>/dev/null || true
if [ -e /dev/nvidia-rs-uvm ] && [ ! -e /dev/nvidia-uvm ]; then
    ln -sf nvidia-rs-uvm /dev/nvidia-uvm
fi

if [ "\$STAGE" = "stage1" ]; then
    insmod "\${MOD_DIR}/nvidia_rs_modeset_bridge.ko"
    insmod "\${STOCK_DIR}/nvidia-modeset.ko"
    if [ ! -e /dev/nvidia-modeset ]; then
        mknod -m 0666 /dev/nvidia-modeset c 195 254
    else
        chmod 0666 /dev/nvidia-modeset
    fi
    insmod "\${STOCK_DIR}/nvidia-drm.ko" modeset=1
elif [ "\$STAGE" = "stage2" ]; then
    insmod "\${MOD_DIR}/nvidia_rs_modeset.ko"
    if [ -e /dev/nvidia-rs-modeset ] && [ ! -e /dev/nvidia-modeset ]; then
        ln -sf nvidia-rs-modeset /dev/nvidia-modeset
    fi
    insmod "\${MOD_DIR}/nvidia_rs_drm.ko" modeset=1 compat_drm_name=1
else
    echo "nvidia-rs-boot: unknown stage '\$STAGE'" >&2
    exit 1
fi

udevadm trigger --subsystem-match=drm --action=add || true
udevadm trigger --subsystem-match=misc --action=add || true
udevadm settle --timeout=10 || true
EOF
chmod 0755 /usr/local/sbin/nvidia-rs-boot.sh

cat > /etc/systemd/system/nvidia-rs-boot.service <<'EOF'
[Unit]
Description=Load nvidia_rs desktop driver stack (conditioned on nv_rs_desktop kernel cmdline)
ConditionKernelCommandLine=nv_rs_desktop
DefaultDependencies=no
After=local-fs.target systemd-udev-settle.service
Before=display-manager.service gdm3.service systemd-logind.service multi-user.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/sbin/nvidia-rs-boot.sh

[Install]
WantedBy=multi-user.target
EOF
chmod 0644 /etc/systemd/system/nvidia-rs-boot.service
systemctl daemon-reload
systemctl enable nvidia-rs-boot.service

echo "=== 5. Installing GRUB entries (/etc/grub.d/42_nvidia_rs + grub-reboot support) ==="
install -d -m 0755 /etc/default/grub.d
cat > /etc/default/grub.d/42-nvidia-rs-saved.cfg <<'EOF'
# Keep entry 0 (stock Ubuntu + stock nvidia) as permanent default while allowing
# one-shot `sudo grub-reboot "Ubuntu — nvidia_rs Desktop (Stage 1|2)"`.
GRUB_DEFAULT=saved
GRUB_SAVEDEFAULT=false
EOF
chmod 0644 /etc/default/grub.d/42-nvidia-rs-saved.cfg

ROOT_UUID="$(findmnt -no UUID /)"
BOOT_UUID="$(findmnt -no UUID --target /boot)"
BOOT_MNT="$(findmnt -no TARGET --target /boot)"
if [ "${BOOT_MNT}" = "/boot" ]; then
    BOOT_PREFIX=""
else
    BOOT_PREFIX="/boot"
fi
BASE_CMDLINE="$(grep -E '^GRUB_CMDLINE_LINUX_DEFAULT=' /etc/default/grub | head -n 1 | sed -E 's/^GRUB_CMDLINE_LINUX_DEFAULT="(.*)"$/\1/')"
EXTRA_CMDLINE="$(grep -E '^GRUB_CMDLINE_LINUX=' /etc/default/grub | head -n 1 | sed -E 's/^GRUB_CMDLINE_LINUX="(.*)"$/\1/')"

cat > /etc/grub.d/42_nvidia_rs <<EOF
#!/bin/sh
exec tail -n +3 \$0
# Managed by tools/install_desktop_boot.sh — do not edit manually.
menuentry 'Ubuntu — nvidia_rs Desktop (Stage 1)' --class ubuntu --class gnu-linux --class gnu --class os {
	recordfail
	load_video
	set gfxpayload=\$linux_gfx_mode
	insmod gzio
	if [ x\$grub_platform = xxen ]; then insmod xzio; insmod lzopio; fi
	insmod part_gpt
	insmod ext2
	search --no-floppy --fs-uuid --set=root ${BOOT_UUID}
	linux	${BOOT_PREFIX}/vmlinuz-${KVER} root=UUID=${ROOT_UUID} ro ${BASE_CMDLINE} ${EXTRA_CMDLINE} modprobe.blacklist=nvidia,nvidia_drm,nvidia_modeset,nvidia_uvm nv_rs_desktop=stage1
	initrd	${BOOT_PREFIX}/initrd.img-${KVER}
}

menuentry 'Ubuntu — nvidia_rs Desktop (Stage 2)' --class ubuntu --class gnu-linux --class gnu --class os {
	recordfail
	load_video
	set gfxpayload=\$linux_gfx_mode
	insmod gzio
	if [ x\$grub_platform = xxen ]; then insmod xzio; insmod lzopio; fi
	insmod part_gpt
	insmod ext2
	search --no-floppy --fs-uuid --set=root ${BOOT_UUID}
	linux	${BOOT_PREFIX}/vmlinuz-${KVER} root=UUID=${ROOT_UUID} ro ${BASE_CMDLINE} ${EXTRA_CMDLINE} modprobe.blacklist=nvidia,nvidia_drm,nvidia_modeset,nvidia_uvm nv_rs_desktop=stage2
	initrd	${BOOT_PREFIX}/initrd.img-${KVER}
}
EOF
chmod 0755 /etc/grub.d/42_nvidia_rs

update-grub
grub-set-default 0

echo "=== 6. Verifying GRUB menu entries (entry 0 must remain stock Ubuntu) ==="
grep -E "^menuentry " /boot/grub/grub.cfg | nl -v 0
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
            RM_OBJ_HINT="$(find /usr/src -maxdepth 3 -path '/usr/src/nvidia-580*/nvidia/nv-kernel.o_binary' 2>/dev/null | head -n 1 || true)"
            [ -n "${RM_OBJ_HINT}" ] || RM_OBJ_HINT="/usr/src/nvidia-580.178.04/nvidia/nv-kernel.o_binary"
            echo ""
            echo "WARNING: Ada Lovelace (RTX 40 series, PCI ${PCI_BDF} dev=${PCI_DEV_HEX}) detected, but"
            echo "         /lib/firmware/nvidia/ad102/gsp/ is missing:${MISSING_ADA_FW}"
            echo "         Extract 580 Ada GSP boot/scrubber ucode before booting:"
            echo "           sudo python3 ${REPO_ROOT}/tools/extract_gsp_boot_ucode.py \\"
            echo "               --rm-object \"${RM_OBJ_HINT}\" \\"
            echo "               --chip ad102 --out-dir /lib/firmware/nvidia"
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
            RM_OBJ_HINT="$(find /usr/src -maxdepth 3 -path '/usr/src/nvidia-580*/nvidia/nv-kernel.o_binary' 2>/dev/null | head -n 1 || true)"
            [ -n "${RM_OBJ_HINT}" ] || RM_OBJ_HINT="/usr/src/nvidia-580.178.04/nvidia/nv-kernel.o_binary"
            echo ""
            echo "WARNING: Blackwell (RTX 50 series, PCI ${PCI_BDF} dev=${PCI_DEV_HEX}) detected, but"
            echo "         /lib/firmware/nvidia/gb202/gsp/ is missing:${MISSING_BW_FW}"
            echo "         Extract 580 Blackwell GSP-FMC ucode before booting:"
            echo "           sudo python3 ${REPO_ROOT}/tools/extract_gsp_boot_ucode.py \\"
            echo "               --rm-object \"${RM_OBJ_HINT}\" \\"
            echo "               --chip gb202 --out-dir /lib/firmware/nvidia"
        fi
    fi
fi
echo ""
echo "Installed cleanly. Permanent default remains entry 0 (stock Ubuntu + stock nvidia)."
echo "To boot once into nvidia_rs Stage 1:"
echo "  sudo grub-reboot 'Ubuntu — nvidia_rs Desktop (Stage 1)'"
echo "To boot once into nvidia_rs Stage 2 (zero stock modules):"
echo "  sudo grub-reboot 'Ubuntu — nvidia_rs Desktop (Stage 2)'"
