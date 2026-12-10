# R6: nvidia-drm, PRIME / dma-buf and fences (stock 580.178.04 vs `nvidia_rs_drm`)

Evidence: [S] stock 580.178.04 `nvidia-drm/*.c` (rebuilt for kernel 7.0.0-48, `target/stock-580-kmods-7.0.0-48/src/nvidia-drm`); [A] grep of `kernel-open/nvidia-drm/nvidia_rs_drm.c` (3434 lines); [O] `captures/gfx580/vulkan-smoke.1.stdout`. nvidia-drm is open source, so no binary work applies. No behavioural comparison was run.

## Stock driver [S]
- `drm_driver`: `DRIVER_GEM | DRIVER_RENDER | DRIVER_SYNCOBJ | DRIVER_SYNCOBJ_TIMELINE` (+ `DRIVER_PRIME` on older kernels; `DRIVER_MODESET | DRIVER_ATOMIC` only with `modeset=1`).
- PRIME: `.prime_handle_to_fd/.prime_fd_to_handle` = the core `drm_gem_prime_*` helpers (when exported), `.gem_prime_import = nv_drm_gem_prime_import`, `.gem_prime_import_sg_table`, `gem_prime_mmap` via `drm_gem_prime_mmap`.
- 24 vendor ioctls (0x00-0x18): CRC32 (v1/v2), GEM import (NVKMS memory, userspace memory), GEM export (NVKMS memory, dma-buf), GEM alloc NVKMS memory, map-offset, identify-object, dev-info, client-capability, dpy/connector id mapping, grant/revoke permissions, `FENCE_SUPPORTED`, `DMABUF_SUPPORTED`, PRIME fence (context-create, attach), SEMSURF fence (ctx-create, create, wait, attach), file unique id.
- GEM object kinds: NVKMS memory (scanout/vidmem), user memory, dma-buf import (`nvidia-drm-gem-*.c`).

## `nvidia_rs_drm` [A]
- Same driver flags (`DRIVER_GEM | DRIVER_RENDER | DRIVER_SYNCOBJ[_TIMELINE]`, + MODESET/ATOMIC when enabled), `.name = "nvidia-drm"` under `compat_drm_name=1`, the same `prime_handle_to_fd/fd_to_handle` helpers and `gem_prime_import_sg_table`.
- All 24 vendor ioctl slots (0x00-0x18) are present in `nv_rs_drm_ioctls[]` (lines 2213-2260). Depth of each handler is not verified here.

## Observed (not a divergence, corrected in R10) [O]
`vulkan-smoke` against stock 580 printed `DRM_OK ... fence_err=0 dmabuf_err=0 cap1_rc=-1` and then exited 1 on its own check `cap_rc != 0` (`DRM: unexpected UAPI values`). I.e. on this kernel stock returns an error for `GET_CLIENT_CAPABILITY(capability=1)` (stock handler returns `-EINVAL` unless the capability macro and file field exist, `nvidia-drm-drv.c:1085`), and **the same happens on `nvidia_rs`** (R10: identical `cap1_rc=-1`), so this is a smoke-test assumption, not a driver divergence. Stock's actual failure cause (compile-time macro vs runtime) is not determined. The smoke test was written against our behaviour, so this is a test assumption to relax, and a possible parity point for the handler.
Also: stock reports `gpu_id=0x100`, `primary=0`, `alloc=1` (`GET_DEV_INFO`), `FENCE_SUPPORTED`/`DMABUF_SUPPORTED` both 0 (supported).

## Related stack facts (R4b)
Userspace uses from this module: GEM_CLOSE, PRIME_HANDLE_TO_FD, GEM_MAP_OFFSET, GEM_IMPORT_USERSPACE_MEMORY (ioctl numbers decoded from the libraries), plus sync_file merge/info on fds the module exports.

## Open
- Capture the stock DRM ioctl stream (`/dev/dri/*`), since the capture shim only saw `/dev/nvidia*`: needed for the first real behavioural diff of GEM alloc / PRIME export / fence attach.
- Dual-GPU PRIME render-offload (the real use case on asus-tuf: AMD iGPU displays, NVIDIA renders): requires the dma-buf export/import round trip between amdgpu and nvidia-drm; not exercised.
- Explicit-sync path (`SEMSURF_FENCE_*`, `NV_SEMAPHORE_SURFACE` class 0xda seen in R0/R2) behaviour untested.
