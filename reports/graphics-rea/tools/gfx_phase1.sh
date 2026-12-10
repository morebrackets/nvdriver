#!/bin/bash
# Phase 1: record graphics ioctl captures of the STOCK 580.178.04 open modules on asus-tuf (AD106M).
# Run detached from the main checkout:  SUDO_PW_FILE=/path/pw nohup bash gfx_phase1.sh &
# Swaps nvidia_rs{,_modeset,_drm} -> stock nvidia, nvidia-uvm, nvidia-modeset, nvidia-drm; ALWAYS restores on exit.
set -u
REPO=$HOME/dev/nvdriver
RS=$HOME/dev/wt/nvdriver/ad106-cursor-hw          # the build that is loaded now (srcversions match)
KM=$REPO/target/stock-580-kmods-7.0.0-48/src
US=$REPO/target/stock-580-userspace-run
BDF=0000:01:00.0
OUT=captures/gfx580
cd "$REPO" || exit 2
mkdir -p "$OUT/sys" "$OUT/.build"
exec >>"$OUT/phase1.log" 2>&1
log() { echo "[$(date +%H:%M:%S)] $*"; }

# sudo via askpass (password file is deleted on exit)
SH=$(mktemp -d); export SUDO_ASKPASS=$SH/askpass PATH=$SH:$PATH
printf '#!/bin/sh\ncat "%s"\n' "$SUDO_PW_FILE" >"$SH/askpass"
printf '#!/bin/sh\n[ "${1:-}" = -n ] && shift\nexec /usr/bin/sudo -A "$@"\n' >"$SH/sudo"; chmod 700 "$SH/askpass" "$SH/sudo"
cleanup_pw() { rm -f "$SUDO_PW_FILE"; rm -rf "$SH"; }
bounded() { t=$1; shift; "$@" & p=$!; i=0
  while kill -0 $p 2>/dev/null && [ $i -lt $t ]; do sleep 1; i=$((i+1)); done
  if kill -0 $p 2>/dev/null; then log "'$*' still running after ${t}s (pid $p)"; return 124; fi; wait $p; }
holders() { for p in /proc/[0-9]*; do
  sudo ls -l "$p/fd" 2>/dev/null | grep -Eq "nvidia-rs|/dev/nvidia(ctl|[0-9]|-uvm|-modeset)|/dev/dri/($NVDRM)" && echo "  ${p#/proc/} $(cat $p/comm 2>/dev/null)"; done; }

STAGE=none; REBIND=0
NVDRM=$(ls /sys/bus/pci/devices/$BDF/drm 2>/dev/null | tr '\n' '|' | sed 's/|$//'); NVDRM=${NVDRM:-none}
restore() {
  trap - EXIT INT TERM
  log "RESTORE start (stage=$STAGE)"
  if [ "$STAGE" != none ]; then
    for m in nvidia_drm nvidia_modeset nvidia_uvm nvidia; do
      [ -e /sys/module/$m ] || continue
      bounded 120 sudo rmmod $m || { log "RESTORE BLOCKED: rmmod $m failed"; holders; cleanup_pw; exit 1; }
    done
    sudo rm -f /run/udev/rules.d/99-gfx-capture.rules; sudo udevadm control --reload
    if [ ! -e /sys/module/nvidia_rs ]; then
      NV_RS_DEV_RELOAD_BDF=$BDF sh "$RS/tools/dev_reload.sh" || { log "RESTORE: dev_reload failed"; cleanup_pw; exit 1; }
    fi
    [ -e /sys/bus/pci/drivers/nvidia_rs/$BDF ] || echo $BDF | sudo tee /sys/bus/pci/drivers/nvidia_rs/bind >/dev/null
    [ -e /sys/module/nvidia_rs_modeset ] || sudo insmod "$RS/kernel-open/nvidia_rs_modeset.ko" max_alloc_mb=512 virtual_display=1
    [ -e /sys/module/nvidia_rs_drm ] || sudo insmod "$RS/kernel-open/nvidia_rs_drm.ko" compat_drm_name=1 fbdev=0 modeset=1
    sudo udevadm settle
    [ "$REBIND" -eq 0 ] || sudo bash "$RS/tools/bind_dev_nodes.sh" --bind
    for m in nvidia_rs nvidia_rs_modeset nvidia_rs_drm; do log "$m srcversion $(cat /sys/module/$m/srcversion 2>&1)"; done
  fi
  log "RESTORE done"; cleanup_pw
}
trap restore EXIT INT TERM
fail() { log "FAILED: $*"; exit 1; }

log "== preflight"
sh tools/dev_health.sh pre || fail "dev_health pre"
sudo -A true || fail "sudo password rejected"
STAMP=$(date '+%Y-%m-%d %H:%M:%S')
[ -z "$(holders)" ] || { log "holders:"; holders; fail "processes hold nvidia nodes"; }
mountpoint -q /dev/nvidiactl 2>/dev/null && REBIND=1
for f in nvidia nvidia-uvm nvidia-modeset nvidia-drm; do [ -f "$KM/$f.ko" ] || fail "missing $KM/$f.ko"; done
gcc -O2 -o $OUT/.build/vulkan_smoke tools/vm/vulkan_smoke.c -ldl || fail "build vulkan_smoke"
gcc -O2 -o $OUT/.build/gl_vk_probe tools/ioctl_capture/desktop_gl_vk_probe.c -ldl || fail "build probe"

log "== unload nvidia_rs stack"
STAGE=unloading
[ "$REBIND" -eq 0 ] || sudo bash "$RS/tools/bind_dev_nodes.sh" --unbind || fail "unbind node aliases"
for m in nvidia_rs_drm nvidia_rs_modeset; do bounded 60 sudo rmmod $m || fail "rmmod $m"; done
echo $BDF | bounded 60 sudo tee /sys/bus/pci/drivers/nvidia_rs/unbind >/dev/null || fail "unbind $BDF"
bounded 90 sudo rmmod nvidia_rs || fail "rmmod nvidia_rs"

log "== load stock 580.178.04 (+ mutter ignore rule for the nvidia DRM card)"
sudo mkdir -p /run/udev/rules.d
printf 'SUBSYSTEM=="drm", KERNEL=="card[0-9]*|renderD[0-9]*", ATTRS{vendor}=="0x10de", ENV{ID_MUTTER_DEVICE_IGNORE}="1", TAG+="mutter-device-ignore"\n' | sudo tee /run/udev/rules.d/99-gfx-capture.rules >/dev/null
sudo udevadm control --reload
bounded 120 sudo insmod $KM/nvidia.ko || fail "insmod nvidia.ko"
STAGE=stock
bounded 60 sudo insmod $KM/nvidia-uvm.ko || fail "insmod nvidia-uvm.ko"
bounded 60 sudo insmod $KM/nvidia-modeset.ko || fail "insmod nvidia-modeset.ko"
bounded 60 sudo insmod $KM/nvidia-drm.ko modeset=1 || fail "insmod nvidia-drm.ko"
sudo udevadm settle
cat /proc/driver/nvidia/version | head -1
[ -e /sys/bus/pci/drivers/nvidia/$BDF ] || fail "stock nvidia did not bind $BDF"
UM=$(awk '$2=="nvidia-uvm"{print $1}' /proc/devices)
if [ -n "$UM" ] && [ "$(stat -c %t /dev/nvidia-uvm 2>/dev/null)" != "$(printf %x $UM)" ]; then
  sudo rm -f /dev/nvidia-uvm /dev/nvidia-uvm-tools; sudo mknod -m 666 /dev/nvidia-uvm c $UM 0; sudo mknod -m 666 /dev/nvidia-uvm-tools c $UM 1
fi
ls -l /dev/nvidia* /dev/dri/ | head -20
journalctl -k --no-pager --since "$STAMP" | grep -i -E "nvrm|nvidia" | tail -15

log "== sanity"
LD_LIBRARY_PATH=$US timeout 30 $US/nvidia-smi -L || fail "stock nvidia-smi -L"

XID0=$(journalctl -k --no-pager --since "$STAMP" | grep -c -i xid)
check() { xids=$(journalctl -k --no-pager --since "$STAMP" | grep -c -i xid)
  [ "$xids" -eq "$XID0" ] || fail "new Xid after $1"
  ps -eo stat,comm | grep -E '^D.*(nvidia|nv_|uvm)' && fail "D-state task after $1"; return 0; }
E="env -u DISPLAY -u WAYLAND_DISPLAY LD_LIBRARY_PATH=$US VK_DRIVER_FILES=$US/nvidia_icd.json __EGL_VENDOR_LIBRARY_FILENAMES=$US/10_nvidia.json GBM_BACKENDS_PATH=$US/gbm"
cap() { opt=$1; n=$2; shift 2; i=1
  while [ $i -le 3 ]; do
    NV_CAPTURE_ALLOW_WORKLOAD_FAIL=$opt CAPTURE_TIMEOUT=${T:-60} sh tools/ioctl_capture/capture_stock.sh run "gfx580/$n.$i" -- "$@"
    rc=$?; log "$n.$i rc=$rc"
    [ $rc -eq 0 ] || { [ "$opt" = 1 ] && [ $rc -lt 124 ] || fail "$n.$i rc=$rc"; }
    check "$n.$i"; i=$((i+1)); done; }

log "== workloads"
cap 0 compute-baseline $E python3 tools/ioctl_capture/cuda_basic.py
cap 1 vulkaninfo-summary $E vulkaninfo --summary
cap 1 vulkaninfo-full $E vulkaninfo
cap 1 eglinfo $E eglinfo -B
cap 1 vulkan-smoke $E $OUT/.build/vulkan_smoke
cap 1 gl-vk-probe $E $OUT/.build/gl_vk_probe
T=45 cap 1 vkcube-display $E vkcube --wsi display --c 120 --suppress_popups
log "PHASE1_DONE"
exit 0
