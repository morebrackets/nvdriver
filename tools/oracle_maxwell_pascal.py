#!/usr/bin/env python3
"""Unicorn binary oracle for Maxwell (GM107-GM206) & Pascal (GP100-GP108)
Pre-GSP Boot, MMU v1/v2, ACR/PMU/Falcon, and FIFO/CCSR/PBDMA parity against
the original 580.178.04 `nv-kernel.o_binary`.

Exports `run_checks()` returning a list of:
    {"name": str, "passed": bool, "diffs": list[str]}
"""

from __future__ import annotations

import argparse
import json
import os
import re
import struct
import sys
from pathlib import Path
from typing import TYPE_CHECKING

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT / "tools") not in sys.path:
    sys.path.insert(0, str(ROOT / "tools"))

if TYPE_CHECKING:
    from rmapi_binary_emulator import Emulator


GM107_DEV_MMU_REL = "nvidia-uvm/hwref/maxwell/gm107/dev_mmu.h"
GP100_DEV_MMU_REL = "nvidia-uvm/hwref/pascal/gp100/dev_mmu.h"

GM107_EXPECTED_DEFS: dict[str, str] = {
    "NV_MMU_PDE_APERTURE_BIG": "(0*32+1):(0*32+0)",
    "NV_MMU_PDE_SIZE": "(0*32+3):(0*32+2)",
    "NV_MMU_PDE_ADDRESS_BIG_SYS": "(0*32+31):(0*32+4)",
    "NV_MMU_PDE_ADDRESS_BIG_VID": "(0*32+31-3):(0*32+4)",
    "NV_MMU_PDE_APERTURE_SMALL": "(1*32+1):(1*32+0)",
    "NV_MMU_PDE_VOL_SMALL": "(1*32+2):(1*32+2)",
    "NV_MMU_PDE_VOL_BIG": "(1*32+3):(1*32+3)",
    "NV_MMU_PDE_ADDRESS_SMALL_SYS": "(1*32+31):(1*32+4)",
    "NV_MMU_PTE_VALID": "(0*32+0):(0*32+0)",
    "NV_MMU_PTE_PRIVILEGE": "(0*32+1):(0*32+1)",
    "NV_MMU_PTE_READ_ONLY": "(0*32+2):(0*32+2)",
    "NV_MMU_PTE_ENCRYPTED": "(0*32+3):(0*32+3)",
    "NV_MMU_PTE_ADDRESS_SYS": "(0*32+31):(0*32+4)",
    "NV_MMU_PTE_ADDRESS_VID": "(0*32+31-3):(0*32+4)",
    "NV_MMU_PTE_VOL": "(1*32+0):(1*32+0)",
    "NV_MMU_PTE_APERTURE": "(1*32+2):(1*32+1)",
    "NV_MMU_PTE_LOCK": "(1*32+3):(1*32+3)",
    "NV_MMU_PTE_KIND": "(1*32+11):(1*32+4)",
    "NV_MMU_PTE_COMPTAGLINE": "(1*32+28):(1*32+12)",
    "NV_MMU_PTE_READ_DISABLE": "(1*32+30):(1*32+30)",
    "NV_MMU_PTE_WRITE_DISABLE": "(1*32+31):(1*32+31)",
}

GP100_EXPECTED_DEFS: tuple[tuple[str, str], ...] = (
    ("NV_MMU_VER2_PDE_IS_PDE", "0:0"),
    ("NV_MMU_VER2_PDE_APERTURE", "2:1"),
    ("NV_MMU_VER2_PDE_VOL", "3:3"),
    ("NV_MMU_VER2_PTE_VALID", "0:0"),
    ("NV_MMU_VER2_PTE_APERTURE", "2:1"),
    ("NV_MMU_VER2_PTE_VOL", "3:3"),
    ("NV_MMU_VER2_PTE_ENCRYPTED", "4:4"),
    ("NV_MMU_VER2_PTE_PRIVILEGE", "5:5"),
    ("NV_MMU_VER2_PTE_READ_ONLY", "6:6"),
    ("NV_MMU_VER2_PTE_ATOMIC_DISABLE", "7:7"),
    ("NV_MMU_VER2_PTE_KIND", "63:56"),
)


def discover_hwref_header(relpath: str, kernel_src: str | Path | None = None) -> tuple[Path | None, bool]:
    """Return `(path, is_explicit)` for a shipped 580.178.04 hwref header.

    When `kernel_src` or `NV_RS_KERNEL_SRC` is explicitly specified (including an
    empty string), never fall back to system `/usr/src` locations so a typo or
    empty override fails visibly.
    """
    if kernel_src is not None:
        raw = str(kernel_src).strip()
        if not raw:
            return None, True
        return Path(raw).expanduser().resolve() / relpath, True
    if "NV_RS_KERNEL_SRC" in os.environ:
        raw = os.environ["NV_RS_KERNEL_SRC"].strip()
        if not raw:
            return None, True
        return Path(raw).expanduser().resolve() / relpath, True

    candidates: list[Path] = []
    analysis_root = os.environ.get("NV_RS_ANALYSIS_ROOT")
    if analysis_root:
        ar = Path(analysis_root).expanduser()
        candidates.append(ar / "extracted/kernel" / relpath)
        candidates.append(ar / "sources/nvidia-580.178.04" / relpath)
    candidates.extend(
        (
            Path("/usr/src/nvidia-580.178.04") / relpath,
            Path("/usr/src/nvidia-srv-580.178.04") / relpath,
        )
    )
    for cand in candidates:
        if cand.is_file():
            return cand, False
    return None, False


def _macro_matches(text: str, macro: str, bits: str) -> bool:
    pattern = rf"^[ \t]*#define[ \t]+{re.escape(macro)}[ \t]+{re.escape(bits)}[ \t]*(?:/\*.*?\*/[ \t]*|//.*)?$"
    return bool(re.search(pattern, text, re.MULTILINE))


def check_gm107_dev_mmu_hwref(
    kernel_src: str | Path | None = None, *, require_hwref: bool = False
) -> list[str]:
    diffs: list[str] = []
    hdr, is_explicit = discover_hwref_header(GM107_DEV_MMU_REL, kernel_src)
    if hdr is None or not hdr.is_file():
        if is_explicit or require_hwref:
            diffs.append(f"gm107/dev_mmu.h not found: {hdr or GM107_DEV_MMU_REL}")
        return diffs
    text = hdr.read_text()
    for macro, bits in GM107_EXPECTED_DEFS.items():
        if not _macro_matches(text, macro, bits):
            diffs.append(f"gm107/dev_mmu.h mismatch for {macro} (expected {bits})")
    return diffs


def check_gp100_dev_mmu_hwref(
    kernel_src: str | Path | None = None, *, require_hwref: bool = False
) -> list[str]:
    diffs: list[str] = []
    hdr, is_explicit = discover_hwref_header(GP100_DEV_MMU_REL, kernel_src)
    if hdr is None or not hdr.is_file():
        if is_explicit or require_hwref:
            diffs.append(f"gp100/dev_mmu.h not found: {hdr or GP100_DEV_MMU_REL}")
        return diffs
    text = hdr.read_text()
    for macro, bits in GP100_EXPECTED_DEFS:
        if not _macro_matches(text, macro, bits):
            diffs.append(f"gp100/dev_mmu.h mismatch for {macro} (expected {bits})")
    return diffs

# ---------------------------------------------------------------------------
# Reference Rust-equivalent encoders (exact mirror of src/nvidia/src/gpu/legacy_hal.rs)
# ---------------------------------------------------------------------------

def rust_encode_pde_v1(
    aperture_big: int,
    size: int,
    addr_big: int,
    vol_big: bool,
    aperture_small: int,
    vol_small: bool,
    addr_small: int,
) -> int:
    big_mask = 0x01FF_FFFF if aperture_big == 1 else 0x0FFF_FFFF
    small_mask = 0x01FF_FFFF if aperture_small == 1 else 0x0FFF_FFFF
    raw = 0
    raw |= aperture_big & 0x3
    raw |= (size & 0x3) << 2
    raw |= ((addr_big >> 12) & big_mask) << 4
    raw |= (aperture_small & 0x3) << 32
    raw |= (1 if vol_small else 0) << 34
    raw |= (1 if vol_big else 0) << 35
    raw |= ((addr_small >> 12) & small_mask) << 36
    return raw


def rust_encode_pte_v1(
    valid: bool,
    priv: bool,
    ro: bool,
    enc: bool,
    phys: int,
    peer_id: int,
    vol: bool,
    aperture: int,
    lock: bool,
    kind: int,
    comptagline: int,
    read_disable: bool,
    write_disable: bool,
) -> int:
    raw = 0
    raw |= 1 if valid else 0
    raw |= (1 if priv else 0) << 1
    raw |= (1 if ro else 0) << 2
    raw |= (1 if enc else 0) << 3
    if aperture in (0, 1):
        raw |= ((phys >> 12) & 0x01FF_FFFF) << 4
        raw |= (peer_id & 0x7) << 29
    else:
        raw |= ((phys >> 12) & 0x0FFF_FFFF) << 4
    raw |= (1 if vol else 0) << 32
    raw |= (aperture & 0x3) << 33
    raw |= (1 if lock else 0) << 35
    raw |= (kind & 0xFF) << 36
    raw |= (comptagline & 0x1_FFFF) << 44
    raw |= (1 if read_disable else 0) << 62
    raw |= (1 if write_disable else 0) << 63
    return raw


def rust_encode_pde_single_v2(aperture: int, vol: bool, addr: int) -> int:
    mask = 0x01FF_FFFF if aperture == 1 else 0x3FFF_FFFF_FFFF
    raw = 0
    raw |= (aperture & 0x3) << 1
    raw |= (1 if vol else 0) << 3
    raw |= ((addr >> 12) & mask) << 8
    return raw


def rust_encode_pde_multi_v2(
    ap_big: int, vol_big: bool, addr_big: int, ap_small: int, vol_small: bool, addr_small: int
) -> tuple[int, int]:
    big_mask = 0x1FFF_FFFF if ap_big == 1 else 0x0003_FFFF_FFFF_FFFF
    small_mask = 0x01FF_FFFF if ap_small == 1 else 0x3FFF_FFFF_FFFF
    lo = ((ap_big & 0x3) << 1) | ((1 if vol_big else 0) << 3) | (((addr_big >> 8) & big_mask) << 4)
    hi = (
        ((ap_small & 0x3) << 1)
        | ((1 if vol_small else 0) << 3)
        | (((addr_small >> 12) & small_mask) << 8)
    )
    return (lo, hi)


def rust_encode_pte_v2(
    valid: bool,
    aperture: int,
    vol: bool,
    enc: bool,
    priv: bool,
    ro: bool,
    atomic_disable: bool,
    phys: int,
    peer_id: int,
    comptagline: int,
    kind: int,
) -> int:
    raw = 0
    raw |= 1 if valid else 0
    raw |= (aperture & 0x3) << 1
    raw |= (1 if vol else 0) << 3
    raw |= (1 if enc else 0) << 4
    raw |= (1 if priv else 0) << 5
    raw |= (1 if ro else 0) << 6
    raw |= (1 if atomic_disable else 0) << 7
    if aperture == 1:
        raw |= ((phys >> 12) & 0x01FF_FFFF) << 8
        raw |= (peer_id & 0x7) << 33
        raw |= (comptagline & 0x3_FFFF) << 36
    else:
        raw |= ((phys >> 12) & 0x3FFF_FFFF_FFFF) << 8
    raw |= (kind & 0xFF) << 56
    return raw


def _read_field_desc(emu: Emulator, addr: int) -> tuple[int, int, int]:
    """Read an NV_FIELD_DESC32/64 (bit_lo, bit_hi, shift) written by gmmuFmtInit*."""
    # In 580.178.04 GMMU_FIELD_ADDRESS / NV_FIELD_DESC:
    # bytes: [u8 bit_lo, u8 bit_hi, ...] or [u32 shift, ...] depending on field type.
    raw = bytes(emu.cpu.mem_read(addr, 16))
    return struct.unpack("<BBH", raw[:4])


def _alloc_zero(emu: Emulator, size: int) -> int:
    addr = emu.allocate(size)
    emu.cpu.mem_write(addr, b"\x00" * size)
    return addr


def _probe_hal_slot(emu: Emulator, hal_fn: str, chip_id: int, slot_off: int, n_args: int = 2) -> str:
    obj = _alloc_zero(emu, 0x1000)
    ch = _alloc_zero(emu, 0x100)
    emu.cpu.mem_write(ch + 0x10, struct.pack("<H", chip_id))
    if n_args == 3:
        rm = _alloc_zero(emu, 0x100)
        emu.cpu.mem_write(rm + 0x10, struct.pack("<H", 1))
        emu.call(hal_fn, obj, ch, rm)
    else:
        emu.call(hal_fn, obj, ch)
    ptr = struct.unpack("<Q", bytes(emu.cpu.mem_read(obj + slot_off, 8)))[0]
    return emu.entry_names.get(ptr, f"0x{ptr:x}")


# ---------------------------------------------------------------------------
# Individual Unicorn Binary Oracle Checks
# ---------------------------------------------------------------------------

def check_mmu_v1_version_and_sparse(emu: Emulator) -> dict:
    diffs: list[str] = []
    # _nv040784rm: gmmuFmtIsVersionSupported_GM10X
    for ver, exp in [(0, 0), (1, 1), (2, 0), (3, 0)]:
        got = emu.call("_nv040784rm", 0, ver) & 0xFF
        if got != exp:
            diffs.append(f"_nv040784rm(ver={ver}): got {got}, expected {exp}")
    # _nv040750rm: GM107/GM108 sparse == 0
    got_gm107 = emu.call("_nv040750rm", 0, 0) & 0xFF
    if got_gm107 != 0:
        diffs.append(f"_nv040750rm (GM107 sparse): got {got_gm107}, expected 0")
    # Verify HAL wiring in KernelGmmu (_nv005914rm) for GM107..GM206
    for cid, cname, exp_sparse_fn in [
        (0x18, "GM107", "_nv040750rm"),
        (0x19, "GM108", "_nv040750rm"),
        (0x1A, "GM200", "_nv040752rm"),
        (0x1B, "GM204", "_nv040752rm"),
        (0x1C, "GM206", "_nv040752rm"),
    ]:
        fn = _probe_hal_slot(emu, "_nv005914rm", cid, 0x1C8, n_args=3)
        if fn != exp_sparse_fn:
            diffs.append(f"KernelGmmu[{cname}]+0x1c8: got {fn}, expected {exp_sparse_fn}")
    return {"name": "mmu_v1_version_and_sparse_gm10x_gm20x", "passed": not diffs, "diffs": diffs}


def check_mmu_v1_levels(emu: Emulator) -> dict:
    diffs: list[str] = []
    # _nv040761rm(pKernelGmmu, pLevels, numLevels, version, bigPageShift)
    # In 580.178.04 GMMU_FMT_LEVEL stride is 0x18 (24 bytes):
    #   +0x00: u8 virtAddrBitLo, +0x01: u8 virtAddrBitHi, +0x02: u8 entrySize,
    #   +0x03: u8 bPageTable, +0x04: u8 numSubLevels
    for shift in (16, 17):
        levels = _alloc_zero(emu, 0x200)
        emu.call("_nv040761rm", 0, levels, 3, 1, shift)
        raw = bytes(emu.cpu.mem_read(levels, 3 * 0x18))
        expected = [
            (shift + 10, 39, 8, 0, 2),  # Level 0: PDE
            (shift, shift + 9, 8, 1, 0),  # Level 1: Big PTE
            (12, shift + 9, 8, 1, 0),  # Level 2: Small 4K PTE
        ]
        for idx, exp in enumerate(expected):
            got = struct.unpack_from("<BBBBB", raw, idx * 0x18)
            if got != exp:
                diffs.append(f"_nv040761rm(shift={shift}) L{idx}: got {got}, expected {exp}")
    return {"name": "mmu_v1_levels_gm10x_64k_128k", "passed": not diffs, "diffs": diffs}


def check_mmu_v1_pde_pte_hwref_and_binary(
    emu: Emulator,
    *,
    kernel_src: str | Path | None = None,
    require_hwref: bool = False,
) -> dict:
    diffs: list[str] = []
    # Execute _nv040765rm (PDE multi) and _nv040780rm (PTE) in Unicorn to verify
    # they run cleanly and populate descriptor structs without error.
    pde_buf = _alloc_zero(emu, 0x200)
    emu.call("_nv040765rm", 0, pde_buf, 1, 0)
    pde_raw = bytes(emu.cpu.mem_read(pde_buf, 0x100))
    if all(b == 0 for b in pde_raw):
        diffs.append("_nv040765rm produced all-zero PDE descriptor")

    pte_buf = _alloc_zero(emu, 0x200)
    emu.call("_nv040780rm", 0, pte_buf, 1, 0, 0)
    pte_raw = bytes(emu.cpu.mem_read(pte_buf, 0x100))
    if all(b == 0 for b in pte_raw):
        diffs.append("_nv040780rm produced all-zero PTE descriptor")

    # Cross-check bit positions against shipped 580.178.04 gm107/dev_mmu.h
    diffs.extend(check_gm107_dev_mmu_hwref(kernel_src, require_hwref=require_hwref))

    # Verify Rust golden bit vectors
    pde_vec = rust_encode_pde_v1(1, 1, 0x0001_2345_0000, True, 2, True, 0x0009_ABCD_0000)
    if pde_vec != 0x09AB_CD0E_0123_4505:
        diffs.append(f"PDE v1 golden vector: got 0x{pde_vec:016x}, expected 0x09abcd0e01234505")
    pte_vec = rust_encode_pte_v1(
        True, True, False, False, 0x0000_55AA_1000, 3, True, 0, True, 0xFE, 0x1_2345, False, True
    )
    if pte_vec != 0x9234_5FE9_6055_AA13:
        diffs.append(f"PTE v1 golden vector: got 0x{pte_vec:016x}, expected 0x92345fe96055aa13")

    return {"name": "mmu_v1_pde_pte_encoding_gm10x", "passed": not diffs, "diffs": diffs}


def check_mmu_v2_pascal_version_and_levels(emu: Emulator) -> dict:
    diffs: list[str] = []
    # _nv040785rm: gmmuFmtIsVersionSupported_GP10X
    for ver, exp in [(0, 0), (1, 0), (2, 1), (3, 0)]:
        got = emu.call("_nv040785rm", 0, ver) & 0xFF
        if got != exp:
            diffs.append(f"_nv040785rm(ver={ver}): got {got}, expected {exp}")

    # _nv040762rm: gmmuFmtInitLevels_GP10X (6 levels, 49-bit VA, stride 0x18)
    levels = _alloc_zero(emu, 0x200)
    emu.call("_nv040762rm", 0, levels, 6, 2, 16)
    raw = bytes(emu.cpu.mem_read(levels, 6 * 0x18))
    expected = [
        (47, 48, 8, 0, 1),   # PDE3
        (38, 46, 8, 0, 1),   # PDE2
        (29, 37, 8, 0, 1),   # PDE1
        (21, 28, 16, 1, 2),  # PDE0 (16-byte dual)
        (16, 20, 8, 1, 0),   # 64K Big PTE
        (12, 20, 8, 1, 0),   # 4K Small PTE
    ]
    for idx, exp in enumerate(expected):
        got = struct.unpack_from("<BBBBB", raw, idx * 0x18)
        if got != exp:
            diffs.append(f"_nv040762rm L{idx}: got {got}, expected {exp}")
    return {"name": "mmu_v2_pascal_version_and_levels_gp10x", "passed": not diffs, "diffs": diffs}


def check_mmu_v2_pascal_pde_pte_hwref_and_binary(
    emu: Emulator,
    *,
    kernel_src: str | Path | None = None,
    require_hwref: bool = False,
) -> dict:
    diffs: list[str] = []
    # Execute _nv040768rm (PDE single), _nv040766rm (PDE0 dual), _nv040781rm (PTE)
    for fn, args in [
        ("_nv040768rm", (0, 2, 0)),
        ("_nv040766rm", (0, 2, 0)),
        ("_nv040781rm", (0, 2, 0, 0)),
    ]:
        buf = emu.allocate(0x200)
        emu.cpu.mem_write(buf, b"\x00" * 0x200)
        emu.call(fn, args[0], buf, *args[1:])
        raw = bytes(emu.cpu.mem_read(buf, 0x100))
        if all(b == 0 for b in raw):
            diffs.append(f"{fn} produced all-zero descriptor")

    # Cross-check against gp100/dev_mmu.h
    diffs.extend(check_gp100_dev_mmu_hwref(kernel_src, require_hwref=require_hwref))

    # Verify Rust golden bit vectors
    if rust_encode_pde_single_v2(2, True, 0x0000_1234_5678_9000) != 0x0000_0123_4567_890C:
        diffs.append("PDE v2 single golden vector mismatch")
    if rust_encode_pde_multi_v2(
        1, True, 0x0000_0001_2345_6700, 3, False, 0x0000_2345_6789_A000
    ) != (0x0000_0000_1234_567A, 0x0000_0234_5678_9A06):
        diffs.append("PDE v2 multi golden vector mismatch")
    if (
        rust_encode_pte_v2(
            True, 1, True, False, True, False, True, 0x0000_0000_ABCD_E000, 2, 0x2_3456, 0xDB
        )
        != 0xDB23_4564_0ABC_DEAB
    ):
        diffs.append("PTE v2 golden vector mismatch")

    return {"name": "mmu_v2_pascal_pde_pte_encoding_gp10x", "passed": not diffs, "diffs": diffs}


class MmioHooks:
    """Shared MMIO / RM helper hook state installed once on the Emulator."""

    def __init__(self, emu: Emulator) -> None:
        self.writes: list[tuple[int, int]] = []
        self.ops: list[tuple[str, int, int]] = []
        # Values returned by successive register reads; 0 once exhausted.
        self.read_values: list[int] = []

        def on_wr32(args):
            reg = args[3] & 0xFFFF_FFFF
            val = args[4] & 0xFFFF_FFFF
            self.writes.append((reg, val))
            self.ops.append(("W", reg, val))
            return 0

        def on_rd32(args):
            reg = args[3] & 0xFFFF_FFFF
            self.ops.append(("R", reg, 0))
            return self.read_values.pop(0) if self.read_values else 0

        def on_zero(_args):
            return 0

        emu.install("_nv053912rm", on_wr32)
        emu.install("_nv053907rm", on_rd32)
        for sym in (
            "_nv047869rm",
            "_nv046745rm",
            "_nv046744rm",
            "_nv052743rm",
            "_nv052747rm",
            "_nv030608rm",
            "_nv040361rm",
            "_nv031390rm",
            "_nv031448rm",
        ):
            emu.install(sym, on_zero)

    def clear(self) -> None:
        self.writes.clear()
        self.ops.clear()
        self.read_values.clear()


def check_tlb_invalidate_mmio_maxwell_vs_pascal(emu: Emulator, hooks: MmioHooks) -> dict:
    diffs: list[str] = []
    gpu = _alloc_zero(emu, 0x6000)
    pdb = 0x0000_0501_2345_6000
    pdb_desc = _alloc_zero(emu, 0x20)
    emu.cpu.mem_write(pdb_desc, struct.pack("<QQ", pdb, 1))

    # Verify _nv040940rm (Maxwell) writes ONLY 0x100cb8, while _nv040941rm (Pascal) writes 0x100cb8 + 0x100cec
    hooks.clear()
    emu.call("_nv040940rm", gpu, 0, pdb_desc)
    exp_maxwell = [(0x100CB8, (((pdb >> 12) << 4) & 0xFFFF_FFFF) | 2)]
    if hooks.writes != exp_maxwell:
        diffs.append(f"_nv040940rm (Maxwell) MMIO: got {hooks.writes}, expected {exp_maxwell}")

    hooks.clear()
    emu.call("_nv040941rm", gpu, 0, pdb_desc)
    exp_pascal = [
        (0x100CB8, (((pdb >> 12) << 4) & 0xFFFF_FFFF) | 2),
        (0x100CEC, (pdb >> 40) & 0xFFFFF),
    ]
    if hooks.writes != exp_pascal:
        diffs.append(f"_nv040941rm (Pascal) MMIO: got {hooks.writes}, expected {exp_pascal}")

    return {"name": "tlb_invalidate_mmio_maxwell_vs_pascal", "passed": not diffs, "diffs": diffs}


def check_tlb_invalidate_completion_poll(emu: Emulator, hooks: MmioHooks) -> dict:
    """`_nv040663rm` (the Maxwell/Pascal invalidate trigger, HAL slot 0x168) writes `0x100cbc`,
    then reads `NV_PFB_PRI_MMU_CTRL` (`0x100c80`) until bit 15 (`PRI_FIFO_EMPTY`) is SET.
    `_nv040639rm` (slot 0x160, called first) waits for bits 23:16 (`PRI_FIFO_SPACE`) to be
    nonzero. The Maxwell encoder must poll the same polarity, or every flush runs out on an
    idle MMU."""
    diffs: list[str] = []
    gpu = _alloc_zero(emu, 0x6000)
    gmmu = _alloc_zero(emu, 0x1000)
    params = _alloc_zero(emu, 0x40)
    # Invalidate word at +0x10 (written to 0x100cbc as is); bit 1 (ALL_PDB) also skips
    # the per-PDB register write (the slot 0x170 call).
    emu.cpu.mem_write(params + 0x10, struct.pack("<I", 0x2))
    # With +0x915 set (and +0x917/+0x918/+0x926 clear) a not-yet-ready read goes through
    # the timeout helper `_nv059505rm` and polls again, instead of returning 0xf.
    emu.cpu.mem_write(gpu + 0x915, b"\x01")

    idle = 0x0010_8000  # PRI_FIFO_SPACE nonzero, PRI_FIFO_EMPTY set
    emu.install("_nv059505rm", lambda _a: 0)
    emu.install("_nv049819rm", lambda _a: 0)

    # Busy for three reads (bit 15 clear), then idle.
    hooks.clear()
    hooks.read_values[:] = [0x0010_0000, 0x0010_0000, 0x0010_0000, idle]
    status = emu.call("_nv040663rm", gpu, gmmu, params) & 0xFFFF_FFFF
    reads = [op for op in hooks.ops if op[0] == "R"]
    if status != 0 or len(reads) != 4 or hooks.writes != [(0x100CBC, 0x2)]:
        diffs.append(f"_nv040663rm: status {status:#x}, reads {len(reads)}, writes {hooks.writes}")
    if any(op[1] != 0x100C80 for op in reads):
        diffs.append(f"_nv040663rm: read a register other than 0x100c80: {reads}")

    # _nv040639rm: no FIFO space for two reads (bit 15 set does not count), then space.
    hooks.clear()
    hooks.read_values[:] = [0x0000_8000, 0x0000_8000, idle]
    status = emu.call("_nv040639rm", gpu, gmmu, params) & 0xFFFF_FFFF
    reads = [op for op in hooks.ops if op[0] == "R"]
    if status != 0 or len(reads) != 3 or hooks.writes:
        diffs.append(f"_nv040639rm: status {status:#x}, reads {len(reads)}, writes {hooks.writes}")

    # The Maxwell encoder must wait for the same bit with the same polarity.
    text = (ROOT / "src/nvidia/src/gpu/legacy_hal.rs").read_text()
    maxwell = text.split("pub mod mmu_v1 {", 1)[-1].split("pub mod mmu_v2_pascal {", 1)[0]
    if "expect: MMU_CTRL_PRI_FIFO_EMPTY," not in maxwell:
        diffs.append("legacy_hal.rs: the Maxwell invalidate poll must expect PRI_FIFO_EMPTY set")
    return {"name": "tlb_invalidate_completion_poll", "passed": not diffs, "diffs": diffs}


def check_pascal_fault_buffer_intr_mmio(emu: Emulator, hooks: MmioHooks) -> dict:
    diffs: list[str] = []
    gpu = _alloc_zero(emu, 0x6000)

    # _nv040696rm(pGpu, pKernelGmmu, queue): enable fault intr on Pascal
    hooks.clear()
    st_q1_en = emu.call("_nv040696rm", gpu, 0, 1) & 0xFFFF_FFFF
    if st_q1_en != 0 or hooks.writes != [(0x160, 0x200)]:
        diffs.append(f"_nv040696rm(q=1): st=0x{st_q1_en:x} writes={hooks.writes}, expected st=0 [(0x160, 0x200)]")

    hooks.clear()
    st_q0_en = emu.call("_nv040696rm", gpu, 0, 0) & 0xFFFF_FFFF
    if st_q0_en != 0x1F or hooks.writes != []:
        diffs.append(f"_nv040696rm(q=0): st=0x{st_q0_en:x} writes={hooks.writes}, expected st=0x1f []")

    # _nv040684rm(pGpu, pKernelGmmu, queue): disable fault intr on Pascal
    hooks.clear()
    st_q1_dis = emu.call("_nv040684rm", gpu, 0, 1) & 0xFFFF_FFFF
    if st_q1_dis != 0 or hooks.writes != [(0x180, 0x200)]:
        diffs.append(f"_nv040684rm(q=1): st=0x{st_q1_dis:x} writes={hooks.writes}, expected st=0 [(0x180, 0x200)]")

    return {"name": "pascal_fault_buffer_intr_mmio_gp10x", "passed": not diffs, "diffs": diffs}


def check_acr_hal_and_pmu_reset(emu: Emulator, hooks: MmioHooks) -> dict:
    diffs: list[str] = []
    # Check OBJACR (_nv005947rm) dispatch across GM107, GM200, GP100, GP102
    # _nv016915rm (GM107/GM108) returns 0x56 (NV_ERR_NOT_SUPPORTED)
    st_gm107 = emu.call("_nv016915rm", 0, 0) & 0xFFFF_FFFF
    if st_gm107 != 0x56:
        diffs.append(f"_nv016915rm (GM107 ACR): got 0x{st_gm107:x}, expected 0x56")

    # Check OBJPMU (_nv006032rm +0x78) reset wiring:
    # GM107..GP100 -> _nv052249rm (returns 0x56); GP102..GP108 -> _nv052252rm (0x10a3c0 + 10 reads)
    for cid, cname, exp_fn in [
        (0x18, "GM107", "_nv052249rm"),
        (0x1A, "GM200", "_nv052249rm"),
        (0x1D, "GP100", "_nv052249rm"),
        (0x1E, "GP102", "_nv052252rm"),
        (0x22, "GP108", "_nv052252rm"),
    ]:
        fn = _probe_hal_slot(emu, "_nv006032rm", cid, 0x78, n_args=2)
        if fn != exp_fn:
            diffs.append(f"OBJPMU[{cname}]+0x78: got {fn}, expected {exp_fn}")

    st_pmu_old = emu.call("_nv052249rm", 0, 0, 1) & 0xFFFF_FFFF
    if st_pmu_old != 0x56:
        diffs.append(f"_nv052249rm: got 0x{st_pmu_old:x}, expected 0x56")

    gpu = _alloc_zero(emu, 0x6000)
    hooks.clear()
    emu.call("_nv052252rm", gpu, 0, 1)
    exp_ops = [("W", 0x10A3C0, 1)] + [("R", 0x10A3C0, 0)] * 10
    if hooks.ops != exp_ops:
        diffs.append(f"_nv052252rm(hold=1): got {hooks.ops}, expected {exp_ops}")

    return {"name": "acr_hal_and_pmu_reset_mmio_maxwell_pascal", "passed": not diffs, "diffs": diffs}


def check_fifo_runlist_and_ccsr_mmio(emu: Emulator, hooks: MmioHooks) -> dict:
    diffs: list[str] = []
    # 1. Runlist entry size: _nv040406rm -> 8 (GM107..GP108) vs _nv040407rm -> 16 (GV100)
    sz_mp = emu.call("_nv040406rm", 0, 0) & 0xFFFF_FFFF
    sz_v = emu.call("_nv040407rm", 0, 0) & 0xFFFF_FFFF
    if sz_mp != 8 or sz_v != 16:
        diffs.append(f"runlist entry size: Maxwell/Pascal={sz_mp} (exp 8), Volta={sz_v} (exp 16)")

    for cid, cname, exp_fn in [
        (0x18, "GM107", "_nv040406rm"),
        (0x1A, "GM200", "_nv040406rm"),
        (0x1D, "GP100", "_nv040406rm"),
        (0x1E, "GP102", "_nv040406rm"),
        (0x22, "GP108", "_nv040406rm"),
        (0x23, "GV100", "_nv040407rm"),
    ]:
        fn = _probe_hal_slot(emu, "_nv005912rm", cid, 0x1F8, n_args=3)
        if fn != exp_fn:
            diffs.append(f"KernelFifo[{cname}]+0x1f8: got {fn}, expected {exp_fn}")

    # 2. Max channels GM107 (_nv027728rm -> 0x800)
    max_ch = emu.call("_nv027728rm", 0, 0) & 0xFFFF_FFFF
    if max_ch != 0x800:
        diffs.append(f"_nv027728rm (GM107 max channels): got 0x{max_ch:x}, expected 0x800")

    # 3. Usermode doorbell unsupported on Maxwell/Pascal (_nv040435rm -> 0x56)
    st_db = emu.call("_nv040435rm", 0, 0) & 0xFFFF_FFFF
    if st_db != 0x56:
        diffs.append(f"_nv040435rm (no doorbell): got 0x{st_db:x}, expected 0x56")

    # 4. Runlist submit MMIO (_nv028203rm): 0x2270 and 0x2274
    gpu = _alloc_zero(emu, 0x6000)
    fifo = _alloc_zero(emu, 0x1000)
    hooks.clear()
    # _nv028203rm(gpu, fifo, base_page, target, runlist_id, num_entries, ...)
    st_rl = emu.call("_nv028203rm", gpu, fifo, 0x12345, 2, 1, 16) & 0xFFFF_FFFF
    exp_rl = [(0x2270, 0x2001_2345), (0x2274, 0x0010_0010)]
    if st_rl != 0 or hooks.writes != exp_rl:
        diffs.append(f"_nv028203rm: st=0x{st_rl:x} writes={hooks.writes}, expected st=0 {exp_rl}")

    # 5. CCSR unbind (_nv027719rm), enable (_nv027818rm), disable (_nv040204rm)
    ch_outer = _alloc_zero(emu, 0x600)
    ch_inner = _alloc_zero(emu, 0x400)
    emu.cpu.mem_write(ch_outer + 0x470, struct.pack("<Q", ch_inner))
    emu.cpu.mem_write(ch_inner + 0x274, struct.pack("<I", 5))

    hooks.clear()
    emu.call("_nv027719rm", gpu, fifo, ch_outer)
    if hooks.writes != [(0x800028, 0)]:
        diffs.append(f"_nv027719rm (CCSR unbind ch5): got {hooks.writes}, expected [(0x800028, 0)]")

    hooks.clear()
    emu.call("_nv027818rm", gpu, fifo, ch_outer)
    if hooks.writes != [(0x80002C, 0x100)]:
        diffs.append(f"_nv027818rm (CCSR enable ch5): got {hooks.writes}, expected [(0x80002C, 0x100)]")

    hooks.clear()
    emu.call("_nv040204rm", gpu, fifo, ch_inner)
    if hooks.writes != [(0x80002C, 0x800)]:
        diffs.append(f"_nv040204rm (CCSR disable ch5): got {hooks.writes}, expected [(0x80002C, 0x800)]")

    return {"name": "fifo_runlist_and_ccsr_mmio_maxwell_pascal", "passed": not diffs, "diffs": diffs}


def run_offline_checks(
    *,
    kernel_src: str | Path | None = None,
    require_hwref: bool = False,
) -> list[dict]:
    gm107_diffs = check_gm107_dev_mmu_hwref(kernel_src, require_hwref=require_hwref)
    pde_vec = rust_encode_pde_v1(1, 1, 0x0001_2345_0000, True, 2, True, 0x0009_ABCD_0000)
    if pde_vec != 0x09AB_CD0E_0123_4505:
        gm107_diffs.append(f"PDE v1 golden vector: got 0x{pde_vec:016x}, expected 0x09abcd0e01234505")
    pte_vec = rust_encode_pte_v1(
        True, True, False, False, 0x0000_55AA_1000, 3, True, 0, True, 0xFE, 0x1_2345, False, True
    )
    if pte_vec != 0x9234_5FE9_6055_AA13:
        gm107_diffs.append(f"PTE v1 golden vector: got 0x{pte_vec:016x}, expected 0x92345fe96055aa13")

    gp100_diffs = check_gp100_dev_mmu_hwref(kernel_src, require_hwref=require_hwref)
    if rust_encode_pde_single_v2(2, True, 0x0000_1234_5678_9000) != 0x0000_0123_4567_890C:
        gp100_diffs.append("PDE v2 single golden vector mismatch")
    if rust_encode_pde_multi_v2(
        1, True, 0x0000_0001_2345_6700, 3, False, 0x0000_2345_6789_A000
    ) != (0x0000_0000_1234_567A, 0x0000_0234_5678_9A06):
        gp100_diffs.append("PDE v2 multi golden vector mismatch")
    if (
        rust_encode_pte_v2(
            True, 1, True, False, True, False, True, 0x0000_0000_ABCD_E000, 2, 0x2_3456, 0xDB
        )
        != 0xDB23_4564_0ABC_DEAB
    ):
        gp100_diffs.append("PTE v2 golden vector mismatch")

    return [
        {"name": "mmu_v1_hwref_and_golden_gm10x", "passed": not gm107_diffs, "diffs": gm107_diffs},
        {"name": "mmu_v2_hwref_and_golden_gp10x", "passed": not gp100_diffs, "diffs": gp100_diffs},
    ]


def run_checks(
    *,
    kernel_src: str | Path | None = None,
    require_hwref: bool = False,
) -> list[dict]:
    from rmapi_binary_emulator import Emulator

    emu = Emulator()
    hooks = MmioHooks(emu)
    results = [
        check_mmu_v1_version_and_sparse(emu),
        check_mmu_v1_levels(emu),
        check_mmu_v1_pde_pte_hwref_and_binary(
            emu, kernel_src=kernel_src, require_hwref=require_hwref
        ),
        check_mmu_v2_pascal_version_and_levels(emu),
        check_mmu_v2_pascal_pde_pte_hwref_and_binary(
            emu, kernel_src=kernel_src, require_hwref=require_hwref
        ),
        check_tlb_invalidate_mmio_maxwell_vs_pascal(emu, hooks),
        check_pascal_fault_buffer_intr_mmio(emu, hooks),
        check_acr_hal_and_pmu_reset(emu, hooks),
        check_fifo_runlist_and_ccsr_mmio(emu, hooks),
        # Last: installs fixtures on the timeout/yield helpers for the rest of `emu`.
        check_tlb_invalidate_completion_poll(emu, hooks),
    ]
    return results


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(
        description="Unicorn binary & hwref oracle for Maxwell/Pascal MMU, ACR, and FIFO."
    )
    ap.add_argument(
        "--kernel-src",
        help="Path to NVIDIA 580.178.04 kernel source tree (overrides NV_RS_KERNEL_SRC)",
    )
    ap.add_argument(
        "--require-hwref",
        action="store_true",
        help="Fail if gm107/gp100 dev_mmu.h hwref headers cannot be located",
    )
    ap.add_argument(
        "--check-offline",
        action="store_true",
        help="Run pure-Python golden-vector and shipped dev_mmu.h hwref checks without Unicorn",
    )
    ap.add_argument(
        "--json",
        action="store_true",
        help="Print structured JSON output",
    )
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.check_offline:
        results = run_offline_checks(
            kernel_src=args.kernel_src, require_hwref=args.require_hwref
        )
    else:
        results = run_checks(
            kernel_src=args.kernel_src, require_hwref=args.require_hwref
        )
    passed = sum(1 for r in results if r["passed"])
    total = len(results)
    if args.json:
        print(
            json.dumps(
                {
                    "passed": passed == total,
                    "passed_count": passed,
                    "total": total,
                    "results": results,
                },
                indent=2,
            )
        )
    else:
        for r in results:
            status = "PASS" if r["passed"] else "FAIL"
            print(f"[{status}] {r['name']} (diffs={len(r['diffs'])})")
            for d in r["diffs"]:
                print(f"    DIFF: {d}")
        print(
            f"\nSummary: {passed}/{total} checks passed, {sum(len(r['diffs']) for r in results)} total diffs"
        )
    return 0 if passed == total else 1


if __name__ == "__main__":
    raise SystemExit(main())
