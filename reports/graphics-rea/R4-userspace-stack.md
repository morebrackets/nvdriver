# R4: userspace graphics stack (580.178.04) and the kernel interfaces it uses

Evidence: [A] static: `readelf -d`, `nm -D`, `strings` on `target/stock-580-userspace-full/` (no code read, no disassembly); [O] device-node counts from `captures/gfx580/*.1.jsonl` (single runs). Not established: which library issues which ioctl (the capture shim records no caller).

## Layering [A]
- Vulkan ICD: `nvidia_icd.json` -> `libGLX_nvidia.so.0` (api_version 1.4.312). `libGLX_nvidia` (1.2 MB, 2674 exports) NEEDs `libnvidia-glcore`, `-glsi`, `-tls`, X11/xcb (dri3, present, randr, sync). The `VK_KHR_*` / `VK_NV_*` extension strings (swapchain, display, external_memory_fd, cooperative_matrix, cluster_acceleration_structure, ...) live in `libnvidia-glcore` (37 MB) and `libnvidia-eglcore` (35 MB, 2582 exports); `libnvidia-vksc-core` (Vulkan SC) has the same shape.
- GL/GLES: `libGLX_nvidia`/`libEGL_nvidia` -> `libnvidia-glcore` / `libnvidia-eglcore`; shader compiler in `libnvidia-gpucomp` (72 MB, 1 export, no ioctl import) and `libnvidia-glvkspirv` (SPIR-V, 9.5 MB); ray tracing in `libnvidia-rtcore` (105 MB, 2 exports).
- Presentation: `libnvidia-present` (NEEDs `libcuda.so.1`; VK_NV_internal_nvpresent, low_latency); GBM/allocator: `libnvidia-allocator` (169 KB, 22 exports; plugs into `libgbm` via `15_nvidia_gbm.json`); Wayland/X11 EGL glue: `libnvidia-egl-{gbm,wayland,xcb,xlib}`.

## Kernel interfaces named in the libraries [A]
- `/dev/nvidiactl`, `/dev/nvidiaN`, `/dev/nvidia-modeset` (strings in glcore, eglcore, glsi, allocator, vksc-core), `/proc/driver/nvidia`, `/dev/nvidia-caps*`, NVLink/IMEX capability paths, `/dev/dri` (glcore/allocator side).
- `libnvidia-allocator` carries the nvidia-drm UAPI names `DRM_IOCTL_NVIDIA_GEM_ALLOC_NVKMS_MEMORY`, `DRM_IOCTL_NVIDIA_GEM_MAP_OFFSET`, `DRM_IOCTL_NVIDIA_GET_DEV_INFO` and `nvidia-drm`, and dlopens `libdrm.so.2`. This is the GBM buffer path (R7 territory); nvidia-drm is open source.
- Direct `ioctl`/`open`/`mmap` imports (so these libs can talk to the nodes themselves): glcore, eglcore, libEGL_nvidia, rtcore, glvkspirv, present, allocator (openat); `libGLX_nvidia` has no `ioctl`/`open` import (only dlopen/mmap/dup/poll), i.e. it reaches the driver through glcore.
- `libcuda.so.1` is dlopened by glcore/eglcore/rtcore/present/EGL_nvidia: graphics libraries share RM/UVM client code with CUDA.

## Node usage observed [O] (ioctl records per device)
| workload | nvidiactl | nvidia0 | nvidia-modeset | nvidia-uvm |
|---|---|---|---|---|
| compute-baseline | 405 | 37 | 0 | 134 |
| vulkaninfo-summary | 1379 | 58 | 168 | 0 |
| eglinfo | 653 | 31 | 6 | 0 |
| gl-vk-probe | 610 | 31 | 6 | 0 |
| vkcube-display | 1761 | 88 | 303 | 0 |

## Findings
1. Graphics needs `/dev/nvidia-modeset` from the first Vulkan instance call: even `vulkaninfo --summary` made 168 modeset ioctls; compute makes none. Our nvidia_rs_modeset path is therefore on the critical path for any graphics API, not only for display.
2. Graphics never opened `/dev/nvidia-uvm` in these runs (zero records), the opposite of CUDA (134). R-level consequence: a 3D-only bring-up does not need UVM parity.
3. The capture shim only records `/dev/nvidia*`. nvidia-drm ioctls (`/dev/dri/*`: GEM alloc/map, dev info, KMS) are not captured; `vulkan-smoke` died on "DRM: unexpected UAPI values" before any `/dev/nvidia*` access.

## Open
- Caller attribution per ioctl (add `dladdr` of the return address to `nv_ioctl_capture.c`, then rerun a stock swap).
- Capture `/dev/dri/*` ioctls (strace-style on the stock swap, or extend the shim to `/dev/dri/`), then decode against open nvidia-drm source.
- What the 6 vs 168-303 modeset ioctls are (`ioctl node=nvidia-modeset nr=0` = one escape; decode the command ids from `in`).
