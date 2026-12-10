# R4b: disassembly of the 580.178.04 graphics libraries, kernel-interface call sites

Evidence: [A] `objdump -d` of `.text/.plt` for 8 libraries (kept under `~/rea/disasm/*.dis` on asus-tuf, ~0.9 GB, not in the repo), call sites of `ioctl@plt` with the request immediate found by a backward scan of the preceding 8-70 instructions (heuristic: misses requests passed in registers from a caller; NVKMS cmd values come from the nearest `movabs`, so counts are approximate). [S] names from open 580.178.04 headers (`nv-ioctl-numbers.h`, `nvidia-drm-ioctl.h`, `nvkms-api.h`). [O] NVKMS cmd histogram decoded from the captures. The libraries are stripped; function boundaries are not recovered, no function was decompiled.

## ioctl call sites per library (counts of `call <ioctl@plt>`)
| library | ioctl sites | what they are |
|---|---|---|
| libnvidia-glcore | 104 | 66 NVKMS (`0xc0106d00`), 3 SYNC_IOC_FILE_INFO, 2 SYNC_IOC_MERGE, RM escapes, a few DRM, 18 with request set by a caller |
| libnvidia-eglcore | 13 | DRM prime/gem, sync_file, evdev, RM XFER |
| libnvidia-vksc-core | 12 | same set as eglcore |
| libnvidia-allocator | 5 | `0x40086409` DRM GEM_CLOSE x2, `0xc01046d3` RM IOCTL_XFER_CMD |
| libEGL_nvidia | 5 | `0xc0303e03` SYNC_IOC_MERGE x2 |
| libnvidia-present | 3 | `0x80104518` (evdev EVIOCGBIT-class), FIONREAD, RNDGETENTCNT-class |
| libnvidia-glvkspirv, libnvidia-rtcore | 1 each | `0x541b` FIONREAD only |
So **only glcore, eglcore (and the vksc copy) and the allocator talk to NVIDIA kernel nodes**; rtcore, glvkspirv and present have no RM/NVKMS/DRM ioctls. `libGLX_nvidia` has no ioctl import (R4).

## Decoded request codes
- RM escapes ('F' = 0x46, base 200): `0xc8` CARD_INFO (`0xc90046c8`), `0xc9` REGISTER_FD, `0xce` ALLOC_OS_EVENT, `0xcf` FREE_OS_EVENT, `0xd1` STATUS_CODE, `0xd2` CHECK_VERSION_STR (`0xc04846d2`), `0xd3` IOCTL_XFER_CMD, `0xd4` ATTACH_GPUS_TO_FD (`0xc08046d4`), `0xd6` SYS_PARAMS, `0xda` WAIT_OPEN_COMPLETE.
- NVKMS: `0xc0106d00` = `_IOWR('m', 0, 16 bytes)` = `NVKMS_IOCTL_IOWR` on `/dev/nvidia-modeset`, struct {cmd, size, address}.
- DRM ('d' = 0x64, `DRM_COMMAND_BASE` 0x40): `0x40086409` GEM_CLOSE, `0xc00c642d` PRIME_HANDLE_TO_FD, `0xc0206442` = base+2 = `DRM_NVIDIA_GEM_IMPORT_USERSPACE_MEMORY` (0x20 B), `0xc030644a` = base+0x0a = `DRM_NVIDIA_GEM_MAP_OFFSET`.
- sync_file ('>' = 0x3e): `0xc0303e03` SYNC_IOC_MERGE, `0xc0383e04` SYNC_IOC_FILE_INFO (native fence fds, matches `egl_native_fence_fd` in gl-vk-probe).

## NVKMS commands: what graphics asks of nvidia-modeset [O], decoded from the captures
- eglinfo (minimal): ALLOC_DEVICE, REGISTER_SURFACE, ENABLE_VBLANK_SEM_CONTROL, UNREGISTER_SURFACE, DISABLE_VBLANK_SEM_CONTROL, FREE_DEVICE (1 each).
- vulkaninfo --summary adds topology queries: VALIDATE_MODE_INDEX 66, QUERY_DPY_DYNAMIC_DATA 24, QUERY_CONNECTOR_STATIC_DATA 24, DECLARE_DYNAMIC_DPY_INTEREST 12, GET_DPY_ATTRIBUTE 12, QUERY_CONNECTOR_DYNAMIC_DATA 12, QUERY_DISP 6, QUERY_DPY_STATIC_DATA 6.
- vkcube on the display: same plus FLIP 121, SET_MODE 2, REGISTER/UNREGISTER_SURFACE 5 each, GRAB_OWNERSHIP, ACQUIRE_PERMISSIONS, VALIDATE_MODE.
- Disassembly (heuristic) shows glcore also contains clients for: swap groups (ALLOC/FREE/JOIN/LEAVE/ACQUIRE/RELEASE_SWAP_GROUP), NOTIFY_VBLANK, EXPORT_VRR_SEMAPHORE_SURFACE, REGISTER/UNREGISTER_DEFERRED_REQUEST_FIFO, CLEAR_UNICAST_EVENT, SET/GET_DPY_ATTRIBUTE, SET_DISP_ATTRIBUTE: paths not exercised by the three probes.

## Findings
1. The GL/Vulkan implementation (`libnvidia-glcore`, `-eglcore`) is itself an **NVKMS client**: it opens `/dev/nvidia-modeset` on instance creation, not only for presenting. Our modeset module must implement the NVKMS commands above for Vulkan enumeration to succeed (all 66 are in the Rust tree per the 3,109/3,109 parity commit; behaviour on AD106 is a different question).
2. The kernel-facing surface of the graphics stack is small: RM escapes (cards/version/xfer/attach), NVKMS, nvidia-drm (GEM close/map-offset/import-userspace, prime) and sync_file fds. There is **no private graphics ioctl** outside these.
3. rtcore (105 MB), gpucomp, glvkspirv, present are pure userspace code over file descriptors the other libraries hand them: they need no new kernel interface.
4. `GEM_IMPORT_USERSPACE_MEMORY` and `PRIME_HANDLE_TO_FD` imply userspace-memory import into nvidia-drm: the source-level behaviour belongs to R7.

## Open
- Caller-level attribution for the 18 glcore sites where the request is passed in; function recovery (stripped) would be needed (craft-anything-tuf's built-in engine caps at 50k functions and was no longer available after my last turn).
- Contents of the XFER_CMD (`0xd3`) payloads: which RM calls go through it versus direct `0x2a/0x2b`.
- evdev ioctl in glcore/eglcore/present (`0x80104518`): probably input-device probing for display handling, not verified.
