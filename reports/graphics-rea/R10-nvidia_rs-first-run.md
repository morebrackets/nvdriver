# R10: first graphics run on `nvidia_rs` (AD106M), system userspace 595.112.07

Evidence: [O] live runs on asus-tuf against the loaded `nvidia_rs` / `nvidia_rs_modeset` / `nvidia_rs_drm` stack (kernel 7.0.0-48, `/proc/driver/nvidia/version`: "595.112.07 ... (nvdriver clean-room Rust)"), captures in `captures/gfx-rs/*.1.jsonl` (single runs; same shim as Phase 1). Health checks (AGENTS.md section 2) run before and after every step: tainted = 12288 throughout (OOT + unsigned only, no oops bit), no D-state nvidia tasks. Display workloads (vkcube on HDMI) were NOT run.
Version note: `nvidia_rs` reports 595.112.07, so the 580.178.04 userspace used for the golden captures cannot be used against it; this run uses the system 595 userspace. 580 (stock) vs 595 (`nvidia_rs`) differences therefore mix driver-version and driver-implementation effects; a clean diff needs stock 595 kmods (not built here).

| workload | result on `nvidia_rs` | records |
|---|---|---|
| `eglinfo -B` (GBM platform) | OK: EGL 1.5, "NVIDIA GeForce RTX 4070 Laptop GPU/PCIe/SSE2", OpenGL 4.6.0 NVIDIA 595.112.07 core profile; exit 2 only because other EGL platforms need XDG_RUNTIME_DIR/display | 674 |
| `gl_vk_probe` | OK exit 0: GLES 3.2, native-fence fd created, pixel readback `64,127,191,255` | 631 |
| `vulkaninfo --summary` | **SIGSEGV** (exit 139), no stdout | 1199 |
| `vulkan_smoke` | exit 1 at its own DRM check (see below) | 0 |

## Findings
1. **GL/GLES on the AD106M works through the clean-room driver**: a 3D context is created, a draw/clear executes and reads back correct pixels (`gl_vk_probe`). So the `0xc997` / channel / heap / NVKMS paths are good enough for GL at least headless. This is the first hardware evidence of the 3D path in this tree.
2. **Vulkan instance/device enumeration crashes in userspace**: gdb backtrace: SIGSEGV in `libnvidia-eglcore.so.595.112.07` (12-frame chain from `libEGL_nvidia.so.0`), at a linked-list walk `mov 0x28(%rax),%rdx` with `rax=0x30b1` (not a pointer) and `rdi=0`. Not determined whether a kernel answer (RM/NVKMS/DRM data) is wrong or whether the 595 userspace has this bug with any driver. Next: build stock 595 kmods (the same recipe as the 580 rebuild) and run the same workload; if stock is fine, bisect with `replay_diff`.
3. **Capture diff vs stock 580 for vulkaninfo** (`difflib` on (kind,key,status); version-mixed, treat as leads): `0x2080012f` QUERY_ECC_STATUS returns 31 (INVALID_ARGUMENT) on `nvidia_rs` vs 86 (NOT_SUPPORTED) on stock (params differ by userspace version, so not proven a defect); `nvidia-modeset` nr=0 (NVKMS) is missing from the `nvidia_rs` trace at several points where stock 580 calls it (the capture shim keys the node by name, so the rs node name `nvidia-rs-modeset` vs `/dev/nvidia-modeset` may hide it: unverified); extra `FB_GET_INFO` (0x20801301) and `0x2080220b/c` calls.
4. **Correction to R6**: `vulkan_smoke` prints the same `DRM_OK ... cap1_rc=-1` on `nvidia_rs` as on stock 580, then `DRM: unexpected UAPI values`. So `GET_CLIENT_CAPABILITY(1)` returning -1 is NOT a divergence (my earlier statement that ours answers 0 was wrong: the handler code reads that way, but the observed result matches stock). The smoke test's `cap_rc != 0` check is what is wrong on this kernel; it passes on the VM kernel it was written for.

## Open
- Stock 595 baseline (build + swap) to separate version effects.
- Vulkan crash: record the NVKMS/DRM answers that precede it; check the `nvidia-rs-modeset` node-name hypothesis in the shim (`NODE` map in `replay_diff.py`: maps only `nvidia-rs-rmapi-ctl`, so `nvidia-rs-modeset` shows up as another kind).
- Display path (vkcube `--wsi display`, HDMI) and a windowed GL app not run.

## Update: 580 userspace against nvidia_rs (2026-12-09)
- 580.178.04 userspace works against nvidia_rs without reload (driver_version=auto, strict_version_check=N). eglinfo: OpenGL 4.6.0 NVIDIA 580.178.04 [O].
- vulkaninfo --summary still SIGSEGVs with 580 userspace (libnvidia-eglcore list walk), same as 595 [O].
- Trace diff vs stock 580: nvidia_rs captures have 0 /dev/nvidia-modeset records (stock: 168 vulkaninfo, 6 eglinfo). strace of eglinfo on nvidia_rs: userspace opens /dev/dri/renderD128, /dev/nvidiactl, /dev/nvidia0 but never /dev/nvidia-modeset [O]. So the userspace never attempts NVKMS; the divergence is upstream of the ioctl layer (DRM node/driver identity, or a prior failed query), not a missing modeset handler.
- Missing controls vs stock: 0x201/0x202; extra 0x20801301.
- Next: strace stock eglinfo to see what precedes its first /dev/nvidia-modeset open; compare DRM version/caps ioctls on renderD128.

## Root cause of the vulkaninfo SIGSEGV (2026-12-09) — environment, not driver
- strace (all file syscalls) of eglinfo on nvidia_rs: `access("/sys/module/nvidia_modeset/initstate") = ENOENT`, then `openat("/dev/nvidia-modeset") = ENXIO` [O]. (My earlier "never opens modeset" was a truncated grep.)
- `/dev/nvidia-modeset` was a stale stock node (195:254, from the earlier stock-nvidia boot) that nvidia_rs does not serve; the compat miscdevice `nvidia-modeset` (10:269) is registered by nvidia_rs_modeset but devtmpfs cannot replace the existing node. Userspace got ENXIO from NVKMS, continued, and crashed in libnvidia-eglcore.
- Fix (runtime only): `rm /dev/nvidia-modeset; mknod -m 666 /dev/nvidia-modeset c 10 269`. After it, with 580.178.04 userspace on nvidia_rs: vulkaninfo --summary exit 0, lists "NVIDIA GeForce RTX 4070 Laptop GPU, driver 580.178.04"; 1614 records, 182 NVKMS ioctls (stock 168); eglinfo 676 records [O]. gl-vk-probe exit 0 (GLES 3.2 NVIDIA 580.178.04, native fence fd, pixel check OK).
- Captures: captures/gfx-rs580/{eglinfo,vulkaninfo-summary,gl-vk-probe,vulkan-smoke}.2.*. vulkan-smoke "unexpected UAPI values" is the known cap1_rc=-1 test assumption (R6), not a failure.
- Step-multiset diff vs stock 580 (rm control/alloc status): all statuses 0 on both; count deltas only: 0x2080a0d1 stock 1 / rs 5, 0x20801301 6/8, 0x201 11/10, 0x202 15/13, modeset in eglinfo 6/2.
- Follow-up: make the install path robust: ship a udev rule/tmpfiles that points /dev/nvidia-modeset at the served node when stock nodes are stale, or register 195:254 under compat_chardev_major (rmapi_node.c ~863 comment says minor 254 is left free for modeset). Not changed here.

## Install path check for the stale modeset node (2026-12-09)
- `install.sh` already covers it: after `modprobe nvidia_rs_modeset` it runs `tools/bind_dev_nodes.sh --bind`, whose `bind_one /dev/nvidia-rs-modeset /dev/nvidia-modeset` bind-mounts over whatever is at the destination (guarded by `[ ! -d /sys/module/nvidia_modeset ]`); `nvdriver-devnodes.service` repeats it at boot. [O] Test on asus-tuf: recreated the stale node (`mknod c 195 254`, major:minor c3:fe), ran `bash tools/bind_dev_nodes.sh --bind` → rc 0, `/dev/nvidia-modeset` became a mountpoint with 10:268 (a:10c); `/dev/nvidia-uvm` bound to nvidia-rs-uvm likewise. vulkaninfo --summary rc 0 afterwards.
- So the failure was a dev-session artifact: stock→nvidia_rs swap by hand-loading modules without running install.sh/bind script. A reboot clears devtmpfs. No repo change needed; asus-tuf now has the bind mounts (not persistent; nvdriver-devnodes.service is not installed there).
- The missing `/sys/module/nvidia_modeset/initstate` is probed but harmless (userspace proceeds to the open).
