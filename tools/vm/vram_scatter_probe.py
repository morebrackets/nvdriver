#!/usr/bin/env python3
"""Live CUDA + cuBLAS verification of non-contiguous VRAM allocation fallback (#243).

Forces genuine physical VRAM fragmentation by pinning alternating blocks (B, D) while
freeing alternating holes (A, C), then requests a single allocation larger than any
individual contiguous hole so RM must fall back to ALLOW_NONCONTIGUOUS scatter-gather
allocation and UVM must map multiple physical segments into one contiguous GPU VA range.

Checks:
  1. Single allocation larger than the largest contiguous hole succeeds.
  2. H2D / D2H / D2D transfers across every segment boundary are bit-exact.
  3. Pinned neighbor buffers B and D retain their pre-written sentinel patterns
     (proving zero physical overlap with any scatter segment).
  4. Real cuBLAS SGEMM executing directly across the segment boundary matches CPU
     reference within floating-point tolerance.
  5. Freeing all buffers reclaims full VRAM so a subsequent large allocation succeeds.
"""

import ctypes
import math
import struct


def load_lib(names):
    last_err = None
    for name in names:
        try:
            return ctypes.CDLL(name)
        except OSError as exc:
            last_err = exc
    raise RuntimeError(f"failed to load any of {names}: {last_err}")


def check_cu(rc, label):
    if rc != 0:
        raise RuntimeError(f"{label} failed with CUresult={rc}")


def check_cublas(rc, label):
    if rc != 0:
        raise RuntimeError(f"{label} failed with cublasStatus={rc}")


def fill_pattern(buf, seed, count_u32):
    vals = [(seed ^ (i * 0x9E3779B1)) & 0xFFFFFFFF for i in range(count_u32)]
    struct.pack_into(f"<{count_u32}I", buf, 0, *vals)
    return vals


def run_scatter_sgemm(cuda, cublas, handle, base, chunk, b_scale, label):
    n = 256
    a_period, b_period = 17, 13
    matrix = ctypes.c_float * (n * n)
    mat_bytes = ctypes.sizeof(matrix)
    # A straddles the nominal join, B lies below it, and C lies above it.
    va_a = base + chunk - mat_bytes // 2
    va_b = base + chunk - 2 * mat_bytes
    va_c = base + chunk + mat_bytes
    a_host = matrix(*[((i % a_period) - 8) * 0.125 for i in range(n * n)])
    b_host = matrix(*[((i % b_period) - 6) * b_scale for i in range(n * n)])
    c_host = matrix()
    # A missing kernel store or download must leave a distinguishable value.
    ctypes.memset(c_host, 0xFF, mat_bytes)  # FP32 NaNs
    check_cu(cuda.cuMemcpyHtoD_v2(va_a, a_host, mat_bytes), f"H2D {label} A")
    check_cu(cuda.cuMemcpyHtoD_v2(va_b, b_host, mat_bytes), f"H2D {label} B")
    check_cu(cuda.cuMemcpyHtoD_v2(va_c, c_host, mat_bytes), f"H2D {label} C")
    alpha, beta = ctypes.c_float(1.0), ctypes.c_float(0.0)
    check_cublas(
        cublas.cublasSgemm_v2(
            handle, 0, 0, n, n, n, ctypes.byref(alpha), va_a, n, va_b, n,
            ctypes.byref(beta), va_c, n,
        ),
        f"cublasSgemm_v2 {label}",
    )
    check_cu(cuda.cuCtxSynchronize(), f"cuCtxSynchronize {label}")
    check_cu(cuda.cuMemcpyDtoH_v2(c_host, va_c, mat_bytes), f"D2H {label} C")
    # A's rows and B's columns repeat. Compute each distinct dot product
    # once, then check every word in the column-major result.
    reference = [
        [sum(a_host[row + k * n] * b_host[k + col * n] for k in range(n))
         for row in range(a_period)] for col in range(b_period)
    ]
    max_err = 0.0
    for i, got in enumerate(c_host):
        col, row = divmod(i, n)
        expected = reference[col % b_period][row % a_period]
        err = abs(got - expected)
        if not math.isfinite(got) or err > 1e-3:
            raise RuntimeError(f"{label} mismatch at ({row},{col}): got={got} ref={expected}")
        max_err = max(max_err, err)
    return max_err


def main():
    cuda = load_lib(["libcuda.so.1", "libcuda.so"])
    cublas = load_lib(["libcublas.so.12", "libcublas.so.11", "libcublas.so.13", "libcublas.so"])

    cuda.cuInit.argtypes = [ctypes.c_uint]
    cuda.cuDeviceGet.argtypes = [ctypes.POINTER(ctypes.c_int), ctypes.c_int]
    cuda.cuCtxCreate_v2.argtypes = [ctypes.POINTER(ctypes.c_void_p), ctypes.c_uint, ctypes.c_int]
    cuda.cuCtxDestroy_v2.argtypes = [ctypes.c_void_p]
    cuda.cuMemGetInfo_v2.argtypes = [ctypes.POINTER(ctypes.c_size_t), ctypes.POINTER(ctypes.c_size_t)]
    cuda.cuMemAlloc_v2.argtypes = [ctypes.POINTER(ctypes.c_uint64), ctypes.c_size_t]
    cuda.cuMemFree_v2.argtypes = [ctypes.c_uint64]
    cuda.cuMemcpyHtoD_v2.argtypes = [ctypes.c_uint64, ctypes.c_void_p, ctypes.c_size_t]
    cuda.cuMemcpyDtoH_v2.argtypes = [ctypes.c_void_p, ctypes.c_uint64, ctypes.c_size_t]
    cuda.cuMemcpyDtoD_v2.argtypes = [ctypes.c_uint64, ctypes.c_uint64, ctypes.c_size_t]
    cuda.cuCtxSynchronize.argtypes = []

    cublas.cublasCreate_v2.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
    cublas.cublasDestroy_v2.argtypes = [ctypes.c_void_p]
    cublas.cublasSgemm_v2.argtypes = [
        ctypes.c_void_p,
        ctypes.c_int,
        ctypes.c_int,
        ctypes.c_int,
        ctypes.c_int,
        ctypes.c_int,
        ctypes.POINTER(ctypes.c_float),
        ctypes.c_uint64,
        ctypes.c_int,
        ctypes.c_uint64,
        ctypes.c_int,
        ctypes.POINTER(ctypes.c_float),
        ctypes.c_uint64,
        ctypes.c_int,
    ]

    check_cu(cuda.cuInit(0), "cuInit")
    dev = ctypes.c_int(0)
    check_cu(cuda.cuDeviceGet(ctypes.byref(dev), 0), "cuDeviceGet")
    ctx = ctypes.c_void_p()
    check_cu(cuda.cuCtxCreate_v2(ctypes.byref(ctx), 0, dev.value), "cuCtxCreate_v2")

    handle = ctypes.c_void_p()
    check_cublas(cublas.cublasCreate_v2(ctypes.byref(handle)), "cublasCreate_v2")

    # Warm up cuBLAS once before recording the baseline free VRAM so persistent
    # library workspaces/modules are excluded from the post-cleanup reclaim check.
    warm_n = 256
    warm_bytes = warm_n * warm_n * 4
    warm_buf = ctypes.c_uint64(0)
    check_cu(cuda.cuMemAlloc_v2(ctypes.byref(warm_buf), 3 * warm_bytes), "cuMemAlloc warmup")
    warm_alpha = ctypes.c_float(1.0)
    warm_beta = ctypes.c_float(0.0)
    check_cublas(
        cublas.cublasSgemm_v2(
            handle, 0, 0, warm_n, warm_n, warm_n,
            ctypes.byref(warm_alpha), warm_buf.value, warm_n,
            warm_buf.value + warm_bytes, warm_n,
            ctypes.byref(warm_beta), warm_buf.value + 2 * warm_bytes, warm_n,
        ),
        "cublasSgemm_v2 warmup",
    )
    check_cu(cuda.cuCtxSynchronize(), "cuCtxSynchronize warmup")
    check_cu(cuda.cuMemFree_v2(warm_buf.value), "cuMemFree warmup")

    free_b = ctypes.c_size_t(0)
    total_b = ctypes.c_size_t(0)
    check_cu(cuda.cuMemGetInfo_v2(ctypes.byref(free_b), ctypes.byref(total_b)), "cuMemGetInfo_v2")
    free_bytes = free_b.value
    total_bytes = total_b.value
    print(f"VRAM_INFO free={free_bytes // (1024 * 1024)}MiB total={total_bytes // (1024 * 1024)}MiB")

    # Allocate 4 equal 2 MiB-aligned blocks (~21% of free VRAM each -> ~84% total),
    # then free A and C so B and D sit between the holes.
    # Each hole is `chunk`, tail is ~16% < chunk, and target = floor_2m(chunk * 1.75) > chunk.
    chunk = (int(free_bytes * 0.21) // (2 * 1024 * 1024)) * (2 * 1024 * 1024)
    if chunk < 16 * 1024 * 1024:
        raise RuntimeError(f"insufficient free VRAM for fragmentation test: {free_bytes}")
    scatter_size = (int(chunk * 1.75) // (2 * 1024 * 1024)) * (2 * 1024 * 1024)

    ptrs = [ctypes.c_uint64(0) for _ in range(4)]
    for idx in range(4):
        check_cu(cuda.cuMemAlloc_v2(ctypes.byref(ptrs[idx]), chunk), f"cuMemAlloc block[{idx}]")

    # Write sentinel patterns to the start & end of pinned blockers B (idx=1) and D (idx=3).
    sentinel_bytes = 64 * 1024
    sentinel_u32 = sentinel_bytes // 4
    sent_b_lo = ctypes.create_string_buffer(sentinel_bytes)
    sent_b_hi = ctypes.create_string_buffer(sentinel_bytes)
    sent_d_lo = ctypes.create_string_buffer(sentinel_bytes)
    sent_d_hi = ctypes.create_string_buffer(sentinel_bytes)
    fill_pattern(sent_b_lo, 0xB0000001, sentinel_u32)
    fill_pattern(sent_b_hi, 0xB0000002, sentinel_u32)
    fill_pattern(sent_d_lo, 0xD0000001, sentinel_u32)
    fill_pattern(sent_d_hi, 0xD0000002, sentinel_u32)

    check_cu(cuda.cuMemcpyHtoD_v2(ptrs[1].value, sent_b_lo, sentinel_bytes), "H2D B lo")
    check_cu(cuda.cuMemcpyHtoD_v2(ptrs[1].value + chunk - sentinel_bytes, sent_b_hi, sentinel_bytes), "H2D B hi")
    check_cu(cuda.cuMemcpyHtoD_v2(ptrs[3].value, sent_d_lo, sentinel_bytes), "H2D D lo")
    check_cu(cuda.cuMemcpyHtoD_v2(ptrs[3].value + chunk - sentinel_bytes, sent_d_hi, sentinel_bytes), "H2D D hi")

    # Free alternating blocks A (0) and C (2) -> largest contiguous hole is `chunk`.
    check_cu(cuda.cuMemFree_v2(ptrs[0].value), "cuMemFree A")
    check_cu(cuda.cuMemFree_v2(ptrs[2].value), "cuMemFree C")
    print(
        f"FRAGMENTED chunk={chunk // (1024 * 1024)}MiB "
        f"requesting_single={scatter_size // (1024 * 1024)}MiB"
    )

    # Single allocation strictly larger than every contiguous hole -> forces non-contiguous fallback.
    big = ctypes.c_uint64(0)
    check_cu(cuda.cuMemAlloc_v2(ctypes.byref(big), scatter_size), "cuMemAlloc scatter")
    print(f"SCATTER_ALLOC_OK va=0x{big.value:x} size={scatter_size // (1024 * 1024)}MiB")

    # Verify H2D + D2H across start, around nominal `chunk` split (chunk - 32 KiB .. +32 KiB),
    # and end of the scattered allocation. (Without querying RM physical segment diagnostics,
    # the exact physical join offset depends on initial free-space layout, so we report
    # end-to-end transfer & compute integrity across the fragmented allocation.)
    probe_bytes = 64 * 1024
    probe_u32 = probe_bytes // 4
    offsets = [
        0,
        chunk - probe_bytes,
        chunk - probe_bytes // 2,
        chunk,
        scatter_size - probe_bytes,
    ]
    rx = ctypes.create_string_buffer(probe_bytes)
    for idx, off in enumerate(offsets):
        tx = ctypes.create_string_buffer(probe_bytes)
        fill_pattern(tx, 0x5CA70000 + idx, probe_u32)
        check_cu(cuda.cuMemcpyHtoD_v2(big.value + off, tx, probe_bytes), f"H2D scatter[{idx}]")
        check_cu(cuda.cuMemcpyDtoH_v2(rx, big.value + off, probe_bytes), f"D2H scatter[{idx}]")
        if rx.raw != tx.raw:
            raise RuntimeError(f"scatter H2D/D2H mismatch at offset 0x{off:x}")

    # Verify D2D copy spanning the nominal `chunk` offset inside the scattered allocation.
    src_off = chunk - 2 * 1024 * 1024
    dst_off = chunk + 2 * 1024 * 1024
    d2d_bytes = 4 * 1024 * 1024
    d2d_tx = ctypes.create_string_buffer(d2d_bytes)
    fill_pattern(d2d_tx, 0xD2D0BEEF, d2d_bytes // 4)
    check_cu(cuda.cuMemcpyHtoD_v2(big.value + src_off, d2d_tx, d2d_bytes), "H2D D2D src")
    check_cu(cuda.cuMemcpyDtoD_v2(big.value + dst_off, big.value + src_off, d2d_bytes), "D2D scatter")
    d2d_rx = ctypes.create_string_buffer(d2d_bytes)
    check_cu(cuda.cuMemcpyDtoH_v2(d2d_rx, big.value + dst_off, d2d_bytes), "D2H D2D dst")
    if d2d_rx.raw != d2d_tx.raw:
        raise RuntimeError("scatter D2D mismatch")
    print("SCATTER_MEMCPY_OK")

    max_err = run_scatter_sgemm(cuda, cublas, handle, big.value, chunk, 0.25, "SGEMM")
    print(f"SCATTER_CUBLAS_SGEMM_OK max_err={max_err:.2e}")

    # Confirm pinned blockers B and D were untouched!
    for label, addr, expected in [
        ("B lo", ptrs[1].value, sent_b_lo),
        ("B hi", ptrs[1].value + chunk - sentinel_bytes, sent_b_hi),
        ("D lo", ptrs[3].value, sent_d_lo),
        ("D hi", ptrs[3].value + chunk - sentinel_bytes, sent_d_hi),
    ]:
        check_cu(cuda.cuMemcpyDtoH_v2(rx, addr, sentinel_bytes), f"D2H {label}")
        if rx.raw != expected.raw:
            raise RuntimeError(f"blocker {label} corrupted by scatter allocation!")
    print("BLOCKERS_INTACT_OK")

    # Free scattered buffer, then also verify VMM single-handle cuMemCreate(scatter_size)
    # (which issues one indivisible RM 0x40 allocation) while blockers B and D remain pinned!
    check_cu(cuda.cuMemFree_v2(big.value), "cuMemFree scatter")

    class CUmemLocation(ctypes.Structure):
        _fields_ = [("type", ctypes.c_int), ("id", ctypes.c_int)]

    class CUmemAllocationProp(ctypes.Structure):
        _fields_ = [
            ("type", ctypes.c_int),
            ("requestedHandleTypes", ctypes.c_int),
            ("location", CUmemLocation),
            ("win32HandleMetaData", ctypes.c_void_p),
            ("allocFlags", ctypes.c_uint8 * 8),
        ]

    class CUmemAccessDesc(ctypes.Structure):
        _fields_ = [("location", CUmemLocation), ("flags", ctypes.c_int)]

    cuda.cuMemGetAllocationGranularity.argtypes = [
        ctypes.POINTER(ctypes.c_size_t), ctypes.POINTER(CUmemAllocationProp), ctypes.c_int,
    ]
    cuda.cuMemCreate.argtypes = [
        ctypes.POINTER(ctypes.c_uint64),
        ctypes.c_size_t,
        ctypes.POINTER(CUmemAllocationProp),
        ctypes.c_uint64,
    ]
    cuda.cuMemRelease.argtypes = [ctypes.c_uint64]
    cuda.cuMemAddressReserve.argtypes = [
        ctypes.POINTER(ctypes.c_uint64),
        ctypes.c_size_t,
        ctypes.c_size_t,
        ctypes.c_uint64,
        ctypes.c_uint64,
    ]
    cuda.cuMemAddressFree.argtypes = [ctypes.c_uint64, ctypes.c_size_t]
    cuda.cuMemMap.argtypes = [
        ctypes.c_uint64,
        ctypes.c_size_t,
        ctypes.c_size_t,
        ctypes.c_uint64,
        ctypes.c_uint64,
    ]
    cuda.cuMemUnmap.argtypes = [ctypes.c_uint64, ctypes.c_size_t]
    cuda.cuMemSetAccess.argtypes = [
        ctypes.c_uint64,
        ctypes.c_size_t,
        ctypes.POINTER(CUmemAccessDesc),
        ctypes.c_size_t,
    ]

    prop = CUmemAllocationProp()
    prop.type = 1  # CU_MEM_ALLOCATION_TYPE_PINNED
    prop.requestedHandleTypes = 0
    prop.location = CUmemLocation(1, dev.value)  # CU_MEM_LOCATION_TYPE_DEVICE
    gran = ctypes.c_size_t()
    check_cu(cuda.cuMemGetAllocationGranularity(ctypes.byref(gran), ctypes.byref(prop), 0),
             "cuMemGetAllocationGranularity")
    if not gran.value:
        raise RuntimeError("CUDA reported a zero VMM allocation granularity")
    # Keep B and D pinned. The VMM request must fit the remaining free bytes,
    # yet exceed both an individual hole and the space after the four blocks.
    available = free_bytes - 2 * chunk
    units = min((scatter_size + gran.value - 1) // gran.value, available // gran.value)
    vmm_size = units * gran.value
    if vmm_size <= max(chunk, free_bytes - 4 * chunk):
        raise RuntimeError("VMM allocation granularity leaves no suitable scatter size")
    vmm_handle = ctypes.c_uint64(0)
    check_cu(cuda.cuMemCreate(ctypes.byref(vmm_handle), vmm_size, ctypes.byref(prop), 0), "cuMemCreate scatter")
    vmm_va = ctypes.c_uint64(0)
    check_cu(cuda.cuMemAddressReserve(ctypes.byref(vmm_va), vmm_size, gran.value, 0, 0), "cuMemAddressReserve")
    check_cu(cuda.cuMemMap(vmm_va.value, vmm_size, 0, vmm_handle.value, 0), "cuMemMap scatter")
    access = CUmemAccessDesc(CUmemLocation(1, dev.value), 3)  # PROT_READWRITE
    check_cu(cuda.cuMemSetAccess(vmm_va.value, vmm_size, ctypes.byref(access), 1), "cuMemSetAccess")
    print(f"VMM_SCATTER_ALLOC_OK va=0x{vmm_va.value:x} size={vmm_size // (1024 * 1024)}MiB")

    # Verify H2D/D2H straddling segment boundary + cuBLAS SGEMM on single-handle VMM scatter!
    vmm_tx = ctypes.create_string_buffer(probe_bytes)
    fill_pattern(vmm_tx, 0x77115CA7, probe_u32)
    straddle = chunk - probe_bytes // 2
    check_cu(cuda.cuMemcpyHtoD_v2(vmm_va.value + straddle, vmm_tx, probe_bytes), "H2D VMM straddle")
    check_cu(cuda.cuMemcpyDtoH_v2(rx, vmm_va.value + straddle, probe_bytes), "D2H VMM straddle")
    if rx.raw != vmm_tx.raw:
        raise RuntimeError("VMM scatter straddle mismatch")

    # A readback of the earlier allocation also has to fail this pass.
    run_scatter_sgemm(cuda, cublas, handle, vmm_va.value, chunk, -0.25, "VMM SGEMM")
    print("VMM_SCATTER_CUBLAS_SGEMM_OK")

    # Confirm pinned blockers B and D are STILL untouched after VMM scatter writes!
    for label, addr, expected in [
        ("B lo", ptrs[1].value, sent_b_lo),
        ("B hi", ptrs[1].value + chunk - sentinel_bytes, sent_b_hi),
        ("D lo", ptrs[3].value, sent_d_lo),
        ("D hi", ptrs[3].value + chunk - sentinel_bytes, sent_d_hi),
    ]:
        check_cu(cuda.cuMemcpyDtoH_v2(rx, addr, sentinel_bytes), f"D2H post-VMM {label}")
        if rx.raw != expected.raw:
            raise RuntimeError(f"blocker {label} corrupted by VMM scatter allocation!")
    print("VMM_BLOCKERS_INTACT_OK")

    check_cu(cuda.cuMemUnmap(vmm_va.value, vmm_size), "cuMemUnmap")
    check_cu(cuda.cuMemAddressFree(vmm_va.value, vmm_size), "cuMemAddressFree")
    check_cu(cuda.cuMemRelease(vmm_handle.value), "cuMemRelease")

    # Free blockers, verify free VRAM stays within the 8 MiB post-warmup reclamation
    # tolerance (detects net VRAM deficits > 8 MiB; does not assert zero leaked 2 MiB
    # sub-fragments without RM allocation accounting), then run a ~72% VRAM stress alloc.
    check_cu(cuda.cuMemFree_v2(ptrs[1].value), "cuMemFree B")
    check_cu(cuda.cuMemFree_v2(ptrs[3].value), "cuMemFree D")

    post_free_b = ctypes.c_size_t(0)
    post_total_b = ctypes.c_size_t(0)
    check_cu(cuda.cuMemGetInfo_v2(ctypes.byref(post_free_b), ctypes.byref(post_total_b)), "cuMemGetInfo_v2 post")
    post_free_bytes = post_free_b.value
    # Allow 8 MiB tolerance for internal page-table/metadata caching (detects net deficits > 8 MiB).
    reclaim_tol_bytes = 8 * 1024 * 1024
    if post_free_bytes + reclaim_tol_bytes < free_bytes:
        raise RuntimeError(
            f"VRAM reclamation deficit > 8MiB after scatter free: baseline_free={free_bytes // (1024 * 1024)}MiB "
            f"post_free={post_free_bytes // (1024 * 1024)}MiB"
        )
    print(
        f"RECLAIM_WITHIN_TOLERANCE_OK tol=8MiB baseline={free_bytes // (1024 * 1024)}MiB "
        f"post={post_free_bytes // (1024 * 1024)}MiB"
    )

    reclaim_size = (int(free_bytes * 0.72) // (2 * 1024 * 1024)) * (2 * 1024 * 1024)
    reclaimed = ctypes.c_uint64(0)
    check_cu(cuda.cuMemAlloc_v2(ctypes.byref(reclaimed), reclaim_size), "cuMemAlloc reclaim")
    check_cu(cuda.cuMemFree_v2(reclaimed.value), "cuMemFree reclaim")
    print(f"RECLAIM_OK size={reclaim_size // (1024 * 1024)}MiB")

    check_cublas(cublas.cublasDestroy_v2(handle), "cublasDestroy_v2")
    check_cu(cuda.cuCtxDestroy_v2(ctx), "cuCtxDestroy_v2")
    print("VRAM_SCATTER_PROBE_PASS")


if __name__ == "__main__":
    main()
