# GB203 (RTX 5070 Ti): NVML and CUDA client path on bare metal

Observed 2026-12-10 on `10de:2c05` (GB203), kernel 7.0.5, userspace 590.48.01,
nvdriver master `f2ccce07`, with the stock `nvidia`, `nvidia_drm`,
`nvidia_modeset` and `nvidia_uvm` modules removed before loading `nvidia_rs`.
The raw transcript is in
[`reports/captures/gb203-5070ti/nvml-cuda-2026-12-10.txt`](../reports/captures/gb203-5070ti/nvml-cuda-2026-12-10.txt).

## What answered

- `nvidia-smi -L`: `GPU 0: NVIDIA GeForce RTX 5070 Ti (UUID: GPU-…)`, exit 0.
- `nvidia-smi --query-gpu=driver_version,name,memory.total,clocks.sm,temperature.gpu`:
  `590.48.01, NVIDIA GeForce RTX 5070 Ti, 16303 MiB, 412 MHz, 29`.
- `nvidia-smi -q` prints the NVSMI header, product name/brand/architecture.
- `libcuda.so.1`: `cuInit` → 0, `cuDeviceGet` → 0, `cuCtxCreate_v2` → 0,
  `cuMemAlloc_v2` (1 MiB) → 0, `cuMemFree_v2` → 0, `cuCtxDestroy_v2` → 0.

The stock modules were confirmed gone (`lsmod | grep -c '^nvidia '` → 0) and the
`/dev/nvidia*` nodes existed, which is consistent with `nvidia_rs` serving the
sockets. This transcript does not prove per-ioctl routing: without a trace of the
handler, the attribution of each answer to `nvidia_rs` is an inference.

## Caveats

- The module logged `/proc/driver/nvidia already exists; skipping procfs tree`.
  The tree was present before this run; this transcript does not establish which
  driver created it. NVML reported `590.48.01`; whether the version string came
  from that leftover tree rather than from the module's own registry path is
  unresolved. The value-bearing queries (memory, clocks, temperature) came back
  with data, so an ioctl path served them.
- `nvidia-smi` was run as root; non-root behavior was not tested.
- `nvidia_rs_drm` was not loaded for this run (its `drm_ttm_helper` dependency
  needs `modprobe`, not `insmod`), so no display result is claimed here.

## Relation to earlier reports

#1242 recorded `nvidia-smi` stopping at `NV_ESC_RM_ALLOC` → `EBADF`. That run
went through the synthetic major-195 chardev and the stale `nvidia-caps` nodes
left behind by the stock modules, so the failure belongs to that chardev and
node state, not to the client path with `nvidia_rs` alone. The transcript above
is the clean-state counterexample.
