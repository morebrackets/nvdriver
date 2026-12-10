# Field report: RTX 4070 Laptop (AD106M, 8 GiB), Ubuntu kernel 7.0.0-48 — Ada claims in `40-series-notes.md` / `PARITY_AND_UNLOCKS.md` re-checked
Status: **core bring-up, CUDA, NVENC/NVDEC, the NVENC session cap removal, cold-open speed-up and clock offsets
reproduced against stock 580.178.04; `disable_cuda_p2` (+3%) and `unlock_ada_tensor` NOT reproduced; four rough edges
found.** Written 2026-12-09 against `master` `31338120`. Evidence tags: `[O]` observed on live silicon. Host
identifiers redacted. An earlier draft of this report used a stock 595.112.07 baseline; that was wrong (580.178.04 is the
supported userspace) and every figure below was re-measured on 580.178.04 userspace and a stock 580.178.04 kernel module.

## Environment
- **GPU:** NVIDIA GeForce RTX 4070 Laptop (`AD106M`, `10de:2860`, `PMC_BOOT_0 = 196000a1`), 8 GiB GDDR6, ASUS laptop,
  VBIOS `95.06.1E.00.89`, 80 W power cap. Hybrid: `amdgpu` (Ryzen 9 7940HS iGPU) drives the desktop; the dGPU is compute
  plus the HDMI-A-1 output. The GPU and its audio function are alone in their IOMMU group.
- **OS:** Ubuntu, kernel `7.0.0-48-generic`, Rust `1.100.0`, `x86_64-unknown-none`.
- **nvdriver:** `master` `31338120`, `make modules`; firmware `580.178.04/gsp_ga10x.bin`, FWSEC OK.
- **Stock baseline:** NVIDIA `580.178.04` (kernel modules built for 7.0.0-48, userspace from the `.run`), the version
  the notes target. Host userspace was 580.178.04 for every run.
- **Method:** disposable VFIO VM (`tools/vm/run_vfio_guest.py`, `--driver rust|stock`) for every stock-vs-`nvidia_rs`
  comparison and the parameter/clock experiments; bare metal (host-bound `nvidia_rs`, `runtime_engines=1`) for the CUDA
  suite, workload matrix, cuBLAS, Vulkan and KMS. CUDA 12 userspace pieces came from pip wheels in a throwaway venv.
- **Not measured on stock 580 bare metal:** stock `nvidia.ko` was loaded on the host once to compare display/EGL/NVML
  and oopsed (NULL dereference in the RM, control `0x20803d03`, thread `drm-cache-refre`), hanging the RM lock and
  requiring an emergency reboot. Stock-side display, EGL, Vulkan and NVML figures were therefore not collected; do not
  load stock `nvidia.ko` on this hybrid laptop host, use the VM.

## Reproduced `[O]` (stock 580.178.04 vs `nvidia_rs`, VM unless stated)
| Claim | Result on 4070 Laptop |
|---|---|
| GSP-RM boot on Ada, CUDA smoke | boots, smoke passes on both drivers |
| CUDA parity suite (bare metal, `nvidia_rs`) | 81 JSON keys, 37 `_ok` true; workload matrix passes |
| C hardware tests (VM) | `mt_stress`, `rc_recovery`, soak/SIGKILL/Xid31, `dynamic_scale`, `rm_dynamic_scale`: digests equal stock. `dmabuf_export` passes on `nvidia_rs` only (stock cannot, by design) |
| NVDEC | framemd5 identical on both; encoded sizes identical |
| **NVENC session cap removal** | 12 concurrent 720p streams: **stock 8/12, `nvidia_rs` 12/12** |
| Cold CUDA process | `nvidia_rs` ~0.28 s vs stock ~2.15 s incl. Python start (~7.7x; stock re-inits GSP per process) |
| NVENC throughput | h264/hevc/av1: stock 92.7/86.8/93.0 fps vs `nvidia_rs` 225/187.5/189 fps |
| NVDEC throughput | stock 78-80 fps vs `nvidia_rs` 160-162 fps |
| cuBLAS 4096^3 (bare metal, `nvidia_rs`) | SGEMM ~11.9-12.0 TFLOPS; FP16->FP32 ~41.3 TFLOPS |
| Triad / PCIe / launch latency | triad ~229 GB/s both at default; PCIe ~13.4/13.2 GB/s both; launch latency equal |
| Clock offsets (`disable_cuda_p2=1`) | default 228.9 GB/s; `+100/+500` 236.6 (2400/8250 MHz); `+180/+1500` 251.2 (+9.7%, 2490/8750); `+200/+2000` 258.3 (**+12.8%**, 2505/9000, 61 C) |
| Vulkan | `vulkan_smoke` PASS; `vulkaninfo --summary` lists the NVIDIA device (3/3 runs after a fresh module reload) |
| Display | `desktop_drm_smoke` 17/19; 4 connectors / 27 modes on the HDMI-A-1 path (after a module reload, see below) |

## Not reproduced `[O]`
- **`disable_cuda_p2` (+3%):** stock showed P3 (7001 MHz) for ~3 samples at CUDA load start, then returned to P0
  (8000 MHz); `nvidia_rs` stayed at P0. Steady-state triad is equal, so no gain is measurable.
- **`unlock_ada_tensor=1`:** refused (`status=3`, `plm=0xffffff8f`, hardware-protected). FP32-accumulate tensor rate is
  half of FP16-accumulate on both drivers (42.5 vs 84.9 TFLOPS). The smoke still passes afterwards.
- **`Zagitta/gpu-unlock`:** `0x2860` is not in its `recipes.c` PCI table, and its README says laptops lose the unlock
  when the dGPU powers down. Not installed, not tested; no power cycle was needed.
- **Resizable BAR:** BAR1 is already 8 GiB; nothing to test.

## Divergences / rough edges found `[O]`
1. **`gpc_clk_offset_mhz=400 mem_clk_offset_mhz=4000`:** CUDA fails (`module -> 700`, GSP-RM MMU fault + RC). Isolated
   in the VM: **`gpc_clk_offset_mhz=400` alone fails; `mem_clk_offset_mhz=4000` alone passes the smoke.** The VBIOS
   bounds read from `0x2080_9029` are GPC `[-1000000, +1000000]` kHz and MCLK `[-1000000, +3000000]` kHz, so both
   requests are inside them and are applied unchanged (`gpc_khz=0x61a80`, `mclk_khz=0x1e8480`, status 0). The clamp
   works; the VBIOS bounds are just far wider than what this silicon sustains (`+200` GPC reached 2505 MHz stable). Treat
   the VBIOS bounds as a hardware limit, not a safe limit: stay at or below `+200/+2000` on this card. Whether MCLK
   `+4000` actually reached 10 GHz was not measured.
2. **`desktop_drm_smoke`: 2 of 19 fail** (`crtc_crc32`, `modeset_ioctl`, stage 15, errno 22); inconclusive whether it is
   the test/connector selection or the driver. No stock comparison (see Environment).
3. **VRAM:** `nvidia_rs` 7621 MiB usable vs stock 7805 MiB, ~184 MiB less.
4. **D2D copy** is 225 GB/s on stock every run but dips to 200-213 GB/s on some `nvidia_rs` runs. Cause unknown.
5. **`vulkaninfo` segfault** (`libnvidia-eglcore`) was seen once right after swapping userspace libs; it did not
   reproduce in 3 runs after a fresh reload and is unexplained.

## Caveats
- After any VFIO VM run the display engine is not re-initialised by a bare rebind: run `tools/dev_reload.sh` before
  display tests, or the card shows 1 connector / 8 modes and a stage-6 failure.
- 580 `libcuda` spawns `/usr/bin/nvidia-modprobe -u`; if it exits non-zero `cuInit` returns 999. The host's binary was
  masked (as `contrib/rhel-5.14-boot` does).
- The VM runs share one card sequentially so thermals differ run to run; encode md5s differ between drivers (encoded
  sizes match; parity asserted on decode frame md5 and size). Nothing here exercised multi-GPU, P2P or sleep/resume.
  NVML on `nvidia_rs` was not re-checked on 580.

Raw logs: `target/verify-4070m/results/s580-*` (local, not committed).
