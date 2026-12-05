#!/usr/bin/env python3
"""Closed-world 580.178.04 parity ledger generator.

Audits the stock 580.178.04 driver binaries and userspace callers against
`src/` and `kernel-open/`, writing:
  - reports/parity_ledger_580.json
  - docs/PARITY_LEDGER.md

All external paths are configurable via CLI flags or environment variables and
fail closed (non-zero exit) when missing so no domain can silently report 0.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

# (code, name, escape_rs_ident_or_none, exclusion_reason_or_none)
NV_ESCAPES = [
    (0x27, "NV_ESC_RM_ALLOC_MEMORY", "RM_ALLOC_MEMORY", None),
    (0x28, "NV_ESC_RM_ALLOC_OBJECT", "RM_ALLOC_OBJECT", None),
    (0x29, "NV_ESC_RM_FREE", "RM_FREE", None),
    (0x2A, "NV_ESC_RM_CONTROL", "RM_CONTROL", None),
    (0x2B, "NV_ESC_RM_ALLOC", "RM_ALLOC", None),
    (0x34, "NV_ESC_RM_DUP_OBJECT", "RM_DUP_OBJECT", None),
    (0x35, "NV_ESC_RM_SHARE", "RM_SHARE", None),
    (0x39, "NV_ESC_RM_I2C_ACCESS", "RM_I2C_ACCESS", None),
    (0x41, "NV_ESC_RM_IDLE_CHANNELS", "RM_IDLE_CHANNELS", None),
    (0x4A, "NV_ESC_RM_VID_HEAP_CONTROL", "RM_VID_HEAP_CONTROL", None),
    (0x4D, "NV_ESC_RM_ACCESS_REGISTRY", "RM_ACCESS_REGISTRY", None),
    (0x4E, "NV_ESC_RM_MAP_MEMORY", "RM_MAP_MEMORY", None),
    (0x4F, "NV_ESC_RM_UNMAP_MEMORY", "RM_UNMAP_MEMORY", None),
    (0x52, "NV_ESC_RM_GET_EVENT_DATA", "RM_GET_EVENT_DATA", None),
    (0x54, "NV_ESC_RM_ALLOC_CONTEXT_DMA2", "RM_ALLOC_CONTEXT_DMA2", None),
    (
        0x56,
        "NV_ESC_RM_ADD_VBLANK_CALLBACK",
        None,
        "Legacy pre-NVKMS vblank callback (unused on NVKMS/headless Linux)",
    ),
    (0x57, "NV_ESC_RM_MAP_MEMORY_DMA", None, None),
    (0x58, "NV_ESC_RM_UNMAP_MEMORY_DMA", None, None),
    (0x59, "NV_ESC_RM_BIND_CONTEXT_DMA", "RM_BIND_CONTEXT_DMA", None),
    (
        0x5C,
        "NV_ESC_RM_EXPORT_OBJECT_TO_FD",
        None,
        "Superseded in 580 by NV0000_CTRL_CMD_OS_UNIX_EXPORT_OBJECT_TO_FD (0x00003d05, ported in node.rs)",
    ),
    (
        0x5D,
        "NV_ESC_RM_IMPORT_OBJECT_FROM_FD",
        None,
        "Superseded in 580 by NV0000_CTRL_CMD_OS_UNIX_IMPORT_OBJECT_FROM_FD (0x00003d06, ported in node.rs)",
    ),
    (0x5E, "NV_ESC_RM_UPDATE_DEVICE_MAPPING_INFO", "RM_UPDATE_DEVICE_MAPPING_INFO", None),
    (0x5F, "NV_ESC_RM_LOCKLESS_DIAGNOSTIC", "LOCKLESS_DIAGNOSTIC", None),
    (0xC8, "NV_ESC_CARD_INFO", "CARD_INFO", None),
    (0xC9, "NV_ESC_REGISTER_FD", "REGISTER_FD", None),
    (0xCE, "NV_ESC_ALLOC_OS_EVENT", "ALLOC_OS_EVENT", None),
    (0xCF, "NV_ESC_FREE_OS_EVENT", "FREE_OS_EVENT", None),
    (0xD1, "NV_ESC_STATUS_CODE", "STATUS_CODE", None),
    (0xD2, "NV_ESC_CHECK_VERSION_STR", "CHECK_VERSION_STR", None),
    (0xD3, "NV_ESC_IOCTL_XFER_CMD", "IOCTL_XFER_CMD", None),
    (0xD4, "NV_ESC_ATTACH_GPUS_TO_FD", "ATTACH_GPUS_TO_FD", None),
    (0xD5, "NV_ESC_QUERY_DEVICE_INTR", None, None),
    (0xD6, "NV_ESC_SYS_PARAMS", "SYS_PARAMS", None),
    (0xD7, "NV_ESC_NUMA_INFO", "NUMA_INFO", None),
    (0xD8, "NV_ESC_SET_NUMA_STATUS", None, None),
    (0xD9, "NV_ESC_EXPORT_TO_DMABUF_FD", None, None),
    (0xDA, "NV_ESC_WAIT_OPEN_COMPLETE", "WAIT_OPEN_COMPLETE", None),
    (
        0xDB,
        "NV_ESC_INIT_GPUS",
        None,
        "VMware-only ioctl (absent from Linux stock 580.178.04 nvidia.ko)",
    ),
]


def strip_rust_comments(text: str) -> str:
    """Remove // line comments and /* ... */ block comments from Rust source."""
    out: list[str] = []
    i = 0
    n = len(text)
    in_str = False
    while i < n:
        ch = text[i]
        if in_str:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(text[i + 1])
                i += 2
                continue
            if ch == '"':
                in_str = False
            i += 1
            continue
        if ch == "'" and i + 2 < n:
            if text[i + 1] == "\\" and i + 3 < n and text[i + 3] == "'":
                out.append(text[i : i + 4])
                i += 4
                continue
            if text[i + 2] == "'":
                out.append(text[i : i + 3])
                i += 3
                continue
        if ch == '"':
            in_str = True
            out.append(ch)
            i += 1
            continue
        if ch == "/" and i + 1 < n and text[i + 1] == "/":
            nl = text.find("\n", i + 2)
            if nl < 0:
                break
            out.append("\n")
            i = nl + 1
            continue
        if ch == "/" and i + 1 < n and text[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if text[i : i + 2] == "/*":
                    depth += 1
                    i += 2
                elif text[i : i + 2] == "*/":
                    depth -= 1
                    i += 2
                else:
                    if text[i] == "\n":
                        out.append("\n")
                    i += 1
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def collect_dispatched_rm_controls() -> set[int]:
    """Collect RM control command IDs actually dispatched in src/nvidia/src/rmapi/*.rs.

    Strips comments first, resolves `const NAME: u32 = 0x...;` declarations, and
    only records IDs that appear in match arms, equality checks, `matches!(...)`,
    or control dispatch tables — never comments or unrelated constants.
    """
    rmapi_dir = ROOT / "src" / "nvidia" / "src" / "rmapi"
    const_map: dict[str, int] = {}
    cleaned_files: list[str] = []

    for path in sorted(rmapi_dir.glob("*.rs")):
        if path.name.endswith("_tests.rs") or path.name == "control_table.rs":
            continue
        code = strip_rust_comments(path.read_text())
        cleaned_files.append(code)
        for m in re.finditer(
            r"\bconst\s+([A-Z][A-Z0-9_]*)\s*:\s*u32\s*=\s*0x([0-9a-fA-F_]+)\s*;",
            code,
        ):
            raw = m.group(2).replace("_", "")
            if len(raw) <= 8:
                const_map[m.group(1)] = int(raw, 16)

    dispatched: set[int] = set()
    hex_pat = re.compile(r"\b0x([0-9a-fA-F][0-9a-fA-F_]{0,15})\b")
    ident_pat = re.compile(r"\b([A-Z][A-Z0-9_]{2,})\b")

    def record_tokens(fragment: str) -> None:
        for hm in hex_pat.finditer(fragment):
            raw = hm.group(1).replace("_", "")
            if len(raw) <= 8:
                dispatched.add(int(raw, 16))
        for im in ident_pat.finditer(fragment):
            val = const_map.get(im.group(1))
            if val is not None:
                dispatched.add(val)

    for code in cleaned_files:
        # 1. Match arms: `<pattern> =>` (may span multiple lines with `|`)
        for m in re.finditer(
            r"([^;{}\n=]+(?:\n\s*\|[^;{}\n=]+)*)\s*(?:\bif\b[^=>{};]+)?=>", code
        ):
            record_tokens(m.group(1))
        # 2. Explicit equality/inequality checks: `== CMD` / `!= CMD`
        for m in re.finditer(r"[!=]=\s*(?:[a-z0-9_]+::)*([A-Z][A-Z0-9_]+|0x[0-9a-fA-F_]+)", code):
            record_tokens(m.group(1))
        # 3. `matches!(expr, pat1 | pat2 | ...)`
        for m in re.finditer(r"\bmatches!\s*\([^,]+,([^)]+)\)", code):
            record_tokens(m.group(1))
        # 4. Data-driven control dispatch arrays/tables: `(0x..., ...)` inside `&[ ... ]`
        for m in re.finditer(r"&\s*\[([^\]]+)\]", code):
            body = m.group(1)
            if "0x" in body or "CMD_" in body:
                record_tokens(body)

    return dispatched


def audit_escapes() -> list[dict]:
    node_rs = strip_rust_comments(
        (ROOT / "src" / "nvidia" / "src" / "rmapi" / "node.rs").read_text()
    )
    rmapi_c = (ROOT / "kernel-open" / "nvidia" / "rmapi_node.c").read_text()
    entries = []
    for code, name, rs_ident, excl in NV_ESCAPES:
        hx = f"0x{code:02x}"
        if excl:
            entries.append(
                {
                    "id": f"{hx}:{name}",
                    "domain": "rmapi_escapes",
                    "status": "INTENTIONALLY_EXCLUDED",
                    "note": excl,
                }
            )
            continue
        in_c = bool(
            re.search(rf"\bNV_RS_ESC_[A-Z0-9_]+\s+{hx}\b", rmapi_c, re.I)
            or re.search(rf"==\s*{hx}\b", rmapi_c, re.I)
            or (code == 0xD3 and "struct nv_rs_xfer xfer;" in rmapi_c)
        )
        in_rs = bool(re.search(rf"\b{hx}\s*=>", node_rs, re.I)) or (
            rs_ident is not None
            and (f"escape::{rs_ident}" in node_rs or f"ESC_{rs_ident}" in node_rs)
        )
        if in_rs or in_c:
            status = "PORTED"
            where = " + ".join(
                w for w, b in [("rmapi/node.rs", in_rs), ("rmapi_node.c", in_c)] if b
            )
            note = f"Dispatched in {where}"
        else:
            status = "MISSING"
            note = "Not dispatched in rmapi/node.rs or kernel-open/nvidia/rmapi_node.c"
        entries.append(
            {
                "id": f"{hx}:{name}",
                "domain": "rmapi_escapes",
                "status": status,
                "note": note,
            }
        )
    return entries


def audit_control_table(dispatched_cmds: set[int]) -> list[dict]:
    ct = (ROOT / "src" / "nvidia" / "src" / "rmapi" / "control_table.rs").read_text()
    entries = []
    for m in re.finditer(
        r"m\((0x[0-9a-f]+),\s*(0x[0-9a-f]+),\s*(0x[0-9a-f]+),\s*(\d+),\s*(\d+),\s*(\d+)\)",
        ct,
    ):
        cmd = int(m.group(2), 16)
        psize = int(m.group(5))
        hid = int(m.group(6))
        status = "PORTED" if cmd in dispatched_cmds else "MISSING"
        entries.append(
            {
                "id": f"0x{cmd:08x}",
                "domain": "rm_control_table_580",
                "status": status,
                "note": f"handler=_nv{hid:06d}rm param_size={psize}",
            }
        )
    return entries


def audit_rm_controls_userspace(
    dispatched_cmds: set[int],
    stock_dir: pathlib.Path,
    open_gpu_ctrl: pathlib.Path,
    libcuda_path: pathlib.Path,
    libnvml_path: pathlib.Path,
) -> list[dict]:
    server_rs = strip_rust_comments(
        (ROOT / "src" / "nvidia" / "src" / "rmapi" / "server.rs").read_text()
    )
    has_null_handler = "is_null_command(request.cmd)" in server_rs

    stock_cmds: dict[int, str] = {}
    for h in sorted(open_gpu_ctrl.rglob("*.h")):
        txt = h.read_text(errors="ignore")
        for m in re.finditer(
            r"#define\s+(NV(?:0000|0080|2080|90F1|A06C|A06F|C36F)_CTRL_CMD_[A-Z0-9_]+)\s+\(0x([0-9a-fA-F]+)U?\)",
            txt,
        ):
            val = int(m.group(2), 16)
            name = m.group(1)
            if "PFM_REQ_HNDLR" in name or "_GPS_SYS_" in name or "_GPS_DATA_" in name:
                continue
            if val < 0x100 and not name.endswith("_NULL"):
                continue
            stock_cmds[val] = name
    if not stock_cmds:
        raise RuntimeError(f"No RM control macros parsed from {open_gpu_ctrl}")

    nv_kernel = (stock_dir / "nvidia" / "nv-kernel.o_binary").read_bytes()
    lib_bytes = [
        ("cuda", libcuda_path.read_bytes()),
        ("nvml", libnvml_path.read_bytes()),
    ]

    # Controls verified absent from stock 580 kernel RM exported tables (userspace-RMAPI-lib-only
    # or unexported/removed; stock kernel RM returns NV_ERR_NOT_SUPPORTED, matching our server.rs).
    non_kernel_rm_controls = {
        0x00000131: "Windows ETW tracing control (absent from Linux 580 kernel RM)",
        0x00000149: "Absent from stock 580 kernel RM exported tables (returns NOT_SUPPORTED)",
        0x00000150: "SoC-only Tegra perf limits (absent from x86_64 580 kernel RM)",
        0x0000027A: "Absent from stock 580 kernel RM exported tables (returns NOT_SUPPORTED)",
        0x00000291: "Absent from stock 580 kernel RM exported tables (returns NOT_SUPPORTED)",
        0x00000480: "Debug-only lock meter (absent from release 580 kernel RM)",
        0x00000481: "Debug-only lock meter (absent from release 580 kernel RM)",
        0x00000485: "Debug-only lock meter (absent from release 580 kernel RM)",
        0x00000608: "Windows DPC/ISR timestamp diagnostic (absent from Linux 580 kernel RM)",
        0x00000B06: "Absent from stock 580 kernel RM exported tables (returns NOT_SUPPORTED)",
        0x00003D04: "Userspace RMAPI-lib-only control (never sent to kernel RM)",
        0x00003D07: "Absent from stock 580 kernel RM exported tables (returns NOT_SUPPORTED)",
        0x00003D09: "Userspace RMAPI-lib-only control (refreshes userspace RMAPI device list)",
        0x20801321: "Absent from stock 580 kernel RM exported tables (returns NOT_SUPPORTED)",
    }

    entries = []
    for val, name in sorted(stock_cmds.items()):
        pat = val.to_bytes(4, "little")
        in_rm = pat in nv_kernel
        callers = [tag for tag, data in lib_bytes if pat in data]
        if not (in_rm and callers):
            continue
        if val in non_kernel_rm_controls:
            entries.append(
                {
                    "id": f"0x{val:08x}:{name}",
                    "domain": "rm_controls_userspace",
                    "status": "INTENTIONALLY_EXCLUDED",
                    "callers": callers,
                    "note": non_kernel_rm_controls[val],
                }
            )
            continue
        if (val & 0xFFFF) == 0 and has_null_handler:
            status = "PORTED"
            note = f"Handled generically by is_null_command() in rmapi/server.rs (callers: {','.join(callers)})"
        elif val in dispatched_cmds:
            status = "PORTED"
            note = f"Dispatched in src/nvidia/src/rmapi/ (callers: {','.join(callers)})"
        else:
            status = "MISSING"
            note = f"In stock 580.178.04 nv-kernel.o_binary + {','.join(callers)}; not dispatched in src/nvidia/src/rmapi/"
        entries.append(
            {
                "id": f"0x{val:08x}:{name}",
                "domain": "rm_controls_userspace",
                "status": status,
                "callers": callers,
                "note": note,
            }
        )
    return entries


def audit_uvm(stock_dir: pathlib.Path) -> list[dict]:
    nm_uvm = subprocess.check_output(
        ["nm", str(stock_dir / "nvidia-uvm.ko")], text=True
    )
    api_syms = sorted(set(re.findall(r"\buvm_api_\w+", nm_uvm)))
    uvm_rs = strip_rust_comments(
        "\n".join(
            p.read_text()
            for p in (ROOT / "src" / "nvidia" / "src" / "uvm").glob("*.rs")
            if not p.name.endswith("_tests.rs")
        )
    )
    aliases = {
        "uvm_api_register_gpu_va_space": "UVM_REGISTER_GPU_VASPACE",
        "uvm_api_unregister_gpu_va_space": "UVM_UNREGISTER_GPU_VASPACE",
    }
    internal_helpers = {"uvm_api_range_type_check"}
    entries = []
    for sym in api_syms:
        if sym in internal_helpers:
            entries.append(
                {
                    "id": sym,
                    "domain": "uvm_ioctls",
                    "status": "INTENTIONALLY_EXCLUDED",
                    "note": "Internal helper in stock nvidia-uvm.ko (not a userspace ioctl)",
                }
            )
            continue
        const_name = aliases.get(sym, "UVM_" + sym[len("uvm_api_") :].upper())
        if const_name in uvm_rs:
            status = "PORTED"
            note = f"Handled in src/nvidia/src/uvm/ ({const_name})"
        else:
            status = "MISSING"
            note = f"Expected {const_name} not found in src/nvidia/src/uvm/"
        entries.append(
            {
                "id": sym,
                "domain": "uvm_ioctls",
                "status": status,
                "note": note,
            }
        )
    return entries


def audit_drm(stock_dir: pathlib.Path) -> list[dict]:
    nm_drm = subprocess.check_output(
        ["nm", str(stock_dir / "nvidia-drm.ko")], text=True
    )
    drm_ioctls = sorted(
        s
        for s in set(re.findall(r"\bnv_drm_\w*_ioctl\b", nm_drm))
        if s != "nv_drm_ioctl"
    )
    our_drm = (ROOT / "kernel-open" / "nvidia-drm" / "nvidia_rs_drm.c").read_text()
    drm_aliases = {
        "nv_drm_grant_permission_ioctl": "NVIDIA_GRANT_PERMISSIONS",
        "nv_drm_revoke_permission_ioctl": "NVIDIA_REVOKE_PERMISSIONS",
    }
    drm_handler_bodies: dict[str, str] = {}
    for m_fn in re.finditer(
        r"static\s+int\s+(nv_rs_ioctl_\w+)\s*\([^)]*\)\s*\{(.*?)\n\}",
        our_drm,
        re.S,
    ):
        drm_handler_bodies[m_fn.group(1)] = m_fn.group(2)
    entries = []
    for sym in drm_ioctls:
        stem = sym[len("nv_drm_") : -len("_ioctl")].upper()
        macro = drm_aliases.get(sym, f"NVIDIA_{stem}")
        m_def = re.search(rf"DRM_IOCTL_DEF_DRV\({macro},\s*(\w+)\b", our_drm)
        if m_def:
            fn_name = m_def.group(1)
            fn_body = drm_handler_bodies.get(fn_name, "")
            if fn_name == "nv_rs_drm_eopnotsupp":
                status = "PARTIAL"
                note = f"UAPI struct + ioctl {macro} wired in nvidia_rs_drm.c (returns -EOPNOTSUPP until GEM/fence backend)"
            elif sym in ("nv_drm_get_crtc_crc32_ioctl", "nv_drm_get_crtc_crc32_v2_ioctl"):
                status = "PARTIAL"
                note = f"UAPI + validation wired in nvidia_rs_drm.c ({fn_name}; hardware CRC register readout not yet implemented)"
            elif fn_body and re.search(r"\bret\s*=\s*-EOPNOTSUPP\s*;\s*\}\s*out:", fn_body):
                status = "PARTIAL"
                note = f"UAPI + validation wired in nvidia_rs_drm.c ({fn_name} returns -EOPNOTSUPP)"
            else:
                status = "PORTED"
                note = f"Wired in kernel-open/nvidia-drm/nvidia_rs_drm.c as {macro} ({fn_name})"
        else:
            status = "MISSING"
            note = f"In stock nvidia-drm.ko ({sym}); not wired in nvidia_rs_drm.c"
        entries.append(
            {
                "id": sym,
                "domain": "drm_ioctls",
                "status": status,
                "note": note,
            }
        )
    return entries


def audit_nvkms(stock_dir: pathlib.Path, open_gpu_root: pathlib.Path) -> list[dict]:
    """Audit all 66 stock 580.178.04 NVKMS ioctl entries directly from nvidia-modeset.ko."""
    nvkms_ko = stock_dir / "nvidia-modeset.ko"
    if not nvkms_ko.exists():
        raise RuntimeError(f"Missing stock nvidia-modeset.ko: {nvkms_ko}")
    # Extract exact 66-entry paramsSize table from stock 580.178.04 nvidia-modeset.ko
    secs = subprocess.check_output(["readelf", "-SW", str(nvkms_ko)], text=True)
    rodata_off = None
    for line in secs.splitlines():
        if " .rodata " in line:
            parts = line.split()
            rodata_off = int(parts[parts.index(".rodata") + 3], 16)
            break
    if rodata_off is None:
        raise RuntimeError(f"Could not locate .rodata in {nvkms_ko}")
    ko_bytes = nvkms_ko.read_bytes()
    # Verified from nvKmsIoctl disassembly: cmp $0x41, %r12d (66 entries), .rodata+0x25ee0, stride 72, size at +0x18
    table_base = 0x25EE0
    stock_sizes = [
        int.from_bytes(ko_bytes[rodata_off + table_base + i * 72 + 0x18 : rodata_off + table_base + i * 72 + 0x20], "little")
        for i in range(66)
    ]

    # Exact 580.178.04 command names (retains CHECK_LUT_NOTIFIER at 13, FRAMEBUFFER_CONSOLE_DISABLED at 65)
    names_580 = {
        0: "NVKMS_IOCTL_ALLOC_DEVICE",
        1: "NVKMS_IOCTL_FREE_DEVICE",
        2: "NVKMS_IOCTL_QUERY_DISP",
        3: "NVKMS_IOCTL_QUERY_CONNECTOR_STATIC_DATA",
        4: "NVKMS_IOCTL_QUERY_CONNECTOR_DYNAMIC_DATA",
        5: "NVKMS_IOCTL_QUERY_DPY_STATIC_DATA",
        6: "NVKMS_IOCTL_QUERY_DPY_DYNAMIC_DATA",
        7: "NVKMS_IOCTL_VALIDATE_MODE_INDEX",
        8: "NVKMS_IOCTL_VALIDATE_MODE",
        9: "NVKMS_IOCTL_SET_MODE",
        10: "NVKMS_IOCTL_SET_CURSOR_IMAGE",
        11: "NVKMS_IOCTL_MOVE_CURSOR",
        12: "NVKMS_IOCTL_SET_LUT",
        13: "NVKMS_IOCTL_CHECK_LUT_NOTIFIER",
        14: "NVKMS_IOCTL_IDLE_BASE_CHANNEL",
        15: "NVKMS_IOCTL_FLIP",
        16: "NVKMS_IOCTL_DECLARE_DYNAMIC_DPY_INTEREST",
        17: "NVKMS_IOCTL_REGISTER_SURFACE",
        18: "NVKMS_IOCTL_UNREGISTER_SURFACE",
        19: "NVKMS_IOCTL_GRANT_SURFACE",
        20: "NVKMS_IOCTL_ACQUIRE_SURFACE",
        21: "NVKMS_IOCTL_RELEASE_SURFACE",
        22: "NVKMS_IOCTL_SET_DPY_ATTRIBUTE",
        23: "NVKMS_IOCTL_GET_DPY_ATTRIBUTE",
        24: "NVKMS_IOCTL_GET_DPY_ATTRIBUTE_VALID_VALUES",
        25: "NVKMS_IOCTL_SET_DISP_ATTRIBUTE",
        26: "NVKMS_IOCTL_GET_DISP_ATTRIBUTE",
        27: "NVKMS_IOCTL_GET_DISP_ATTRIBUTE_VALID_VALUES",
        28: "NVKMS_IOCTL_QUERY_FRAMELOCK",
        29: "NVKMS_IOCTL_SET_FRAMELOCK_ATTRIBUTE",
        30: "NVKMS_IOCTL_GET_FRAMELOCK_ATTRIBUTE",
        31: "NVKMS_IOCTL_GET_FRAMELOCK_ATTRIBUTE_VALID_VALUES",
        32: "NVKMS_IOCTL_GET_NEXT_EVENT",
        33: "NVKMS_IOCTL_DECLARE_EVENT_INTEREST",
        34: "NVKMS_IOCTL_CLEAR_UNICAST_EVENT",
        35: "NVKMS_IOCTL_GET_3DVISION_DONGLE_PARAM_BYTES",
        36: "NVKMS_IOCTL_SET_3DVISION_AEGIS_PARAMS",
        37: "NVKMS_IOCTL_SET_LAYER_POSITION",
        38: "NVKMS_IOCTL_GRAB_OWNERSHIP",
        39: "NVKMS_IOCTL_RELEASE_OWNERSHIP",
        40: "NVKMS_IOCTL_GRANT_PERMISSIONS",
        41: "NVKMS_IOCTL_ACQUIRE_PERMISSIONS",
        42: "NVKMS_IOCTL_REVOKE_PERMISSIONS",
        43: "NVKMS_IOCTL_QUERY_DPY_CRC32",
        44: "NVKMS_IOCTL_REGISTER_DEFERRED_REQUEST_FIFO",
        45: "NVKMS_IOCTL_UNREGISTER_DEFERRED_REQUEST_FIFO",
        46: "NVKMS_IOCTL_ALLOC_SWAP_GROUP",
        47: "NVKMS_IOCTL_FREE_SWAP_GROUP",
        48: "NVKMS_IOCTL_JOIN_SWAP_GROUP",
        49: "NVKMS_IOCTL_LEAVE_SWAP_GROUP",
        50: "NVKMS_IOCTL_SET_SWAP_GROUP_CLIP_LIST",
        51: "NVKMS_IOCTL_GRANT_SWAP_GROUP",
        52: "NVKMS_IOCTL_ACQUIRE_SWAP_GROUP",
        53: "NVKMS_IOCTL_RELEASE_SWAP_GROUP",
        54: "NVKMS_IOCTL_SWITCH_MUX",
        55: "NVKMS_IOCTL_GET_MUX_STATE",
        56: "NVKMS_IOCTL_ENABLE_VBLANK_SYNC_OBJECT",
        57: "NVKMS_IOCTL_DISABLE_VBLANK_SYNC_OBJECT",
        58: "NVKMS_IOCTL_NOTIFY_VBLANK",
        59: "NVKMS_IOCTL_SET_FLIPLOCK_GROUP",
        60: "NVKMS_IOCTL_ENABLE_VBLANK_SEM_CONTROL",
        61: "NVKMS_IOCTL_DISABLE_VBLANK_SEM_CONTROL",
        62: "NVKMS_IOCTL_ACCEL_VBLANK_SEM_CONTROLS",
        63: "NVKMS_IOCTL_580_CMD_63",
        64: "NVKMS_IOCTL_580_CMD_64",
        65: "NVKMS_IOCTL_FRAMEBUFFER_CONSOLE_DISABLED",
    }

    our_ms = (
        ROOT / "kernel-open" / "nvidia-modeset" / "nvidia_rs_modeset.c"
    ).read_text()
    # Parse #define NV_RS_KMS_CMD_* <num> and switch case arms; exclude handlers returning -EOPNOTSUPP
    cmd_macros: dict[str, int] = {}
    for m_def in re.finditer(r"#define\s+(NV_RS_KMS_CMD_[A-Z0-9_]+)\s+(\d+)u?\b", our_ms):
        cmd_macros[m_def.group(1)] = int(m_def.group(2))
    our_sizes: dict[int, int] = {}
    nvkms_rs = ROOT / "src" / "nvidia" / "src" / "nvkms" / "mod.rs"
    nvkms_rs_text = nvkms_rs.read_text() if nvkms_rs.exists() else ""
    m_arr = re.search(r"NVKMS_PARAM_SIZES_580:\s*\[u32;\s*66\]\s*=\s*\[([^\]]+)\]", nvkms_rs_text)
    if m_arr:
        for idx, tok in enumerate(re.findall(r"\d+", m_arr.group(1))):
            our_sizes[idx] = int(tok)
    else:
        for m_sz in re.finditer(r"\[(\d+)\]\s*=\s*(\d+),", our_ms):
            our_sizes[int(m_sz.group(1))] = int(m_sz.group(2))
    # Map each static C handler name to its function body so handlers that
    # still return -EOPNOTSUPP (or lack a live display/framelock backend) are
    # never promoted to PORTED based on validator coverage alone.
    handler_bodies: dict[str, str] = {}
    for m_fn in re.finditer(
        r"static\s+long\s+(nv_rs_modeset_\w+)\s*\([^)]*\)\s*\{(.*?)\n\}",
        our_ms,
        re.S,
    ):
        handler_bodies[m_fn.group(1)] = m_fn.group(2)

    ported_bodies: dict[int, str] = {}
    for m_case in re.finditer(r"case\s+(NV_RS_KMS_CMD_[A-Z0-9_]+)\s*:\s*return\s+(\w+)\(", our_ms):
        macro, fn_name = m_case.group(1), m_case.group(2)
        body = handler_bodies.get(fn_name, "")
        if macro in cmd_macros and body and "return -EOPNOTSUPP;" not in body:
            ported_bodies[cmd_macros[macro]] = body

    # Per-command live FFI + dedicated Rust unit test verification map:
    # a command is marked PORTED only when its live C handler invokes the named
    # Rust FFI symbol, executes its real semantics (no -EOPNOTSUPP placeholder),
    # AND the corresponding dedicated unit test exists in nvkms/mod.rs.
    # Commands without hardware/full-decode backends remain honestly PARTIAL:
    # - 9, 10, 15: userspace NVKMS full SetMode/SetCursorImage/Flip surface commit
    # - 11: hardware CursorImm move (requires display ownership; returns -EOPNOTSUPP without CursorImm)
    # - 12, 13: hardware LUT programming / LUT notifier
    # - 14: hardware base-channel idle wait
    # - 22, 25: hardware DPY/DISP attribute writes (return -EOPNOTSUPP until wired to display HW)
    # - 28..31: Quadro Sync framelock (numFrameLocks == 0)
    # - 33: chardev event interest producer (nonzero mask returns -EOPNOTSUPP)
    # - 35, 36: 3DVision dongle/Aegis
    # - 37: hardware window layer positioning (returns -EOPNOTSUPP until wired to scanout)
    # - 43: hardware CRC register readout (currently reports supported = 0)
    # - 44, 45: deferred request FIFO consumer
    # - 48, 49, 50: multi-member SwapGroup join/leave/clip
    # - 54, 55: physical display mux switch/query
    # - 56, 57: Tegra/host1x vblank sync objects
    # - 59: cross-head hardware fliplock synchronization
    # - 60..63: surface-backed vblank semaphore controls
    verified_ffi_tests: dict[int, tuple[str, str]] = {
        0: ("nv_rs_nvkms_validate_alloc_device(", "test_alloc_device"),
        1: ("nv_rs_nvkms_validate_free_device(", "test_free_device"),
        2: ("nv_rs_nvkms_validate_query_disp(", "test_query_disp"),
        3: ("nv_rs_nvkms_validate_query_connector_static_data(", "test_query_connector_static_data"),
        4: ("nv_rs_nvkms_validate_query_connector_dynamic_data(", "test_query_connector_dynamic_data"),
        5: ("nv_rs_nvkms_validate_query_dpy_static_data(", "test_query_dpy_static_data"),
        6: ("nv_rs_nvkms_edid_name(", "test_query_dpy_dynamic_data"),
        7: ("nv_rs_nvkms_mode_from_edid(", "test_validate_mode_index"),
        8: ("nv_rs_nvkms_validate_mode(", "test_validate_mode"),
        16: ("nv_rs_nvkms_validate_declare_dynamic_dpy_interest(", "test_declare_dynamic_dpy_interest"),
        17: ("nv_rs_nvkms_surface_register(", "test_register_surface"),
        18: ("nv_rs_nvkms_surface_unregister(", "test_unregister_surface"),
        19: ("nv_rs_nvkms_surface_grant(", "test_grant_surface"),
        20: ("nv_rs_nvkms_surface_acquire(", "test_acquire_surface"),
        21: ("nv_rs_nvkms_surface_release(", "test_release_surface"),
        23: ("nv_rs_nvkms_dpy_attr_get(", "test_get_dpy_attribute"),
        24: ("nv_rs_nvkms_dpy_attr_valid(", "test_get_dpy_attribute_valid_values"),
        26: ("nv_rs_nvkms_disp_attr_get(", "test_get_disp_attribute"),
        27: ("nv_rs_nvkms_disp_attr_valid(", "test_get_disp_attribute_valid_values"),
        32: ("nv_rs_nvkms_validate_get_next_event(", "test_get_next_event"),
        34: ("nv_rs_nvkms_validate_clear_unicast_event(", "test_clear_unicast_event"),
        38: ("nv_rs_nvkms_ownership_grab(", "test_grab_ownership"),
        39: ("nv_rs_nvkms_ownership_release(", "test_release_ownership"),
        40: ("nv_rs_nvkms_perm_grant(", "test_grant_permissions"),
        41: ("nv_rs_nvkms_perm_acquire(", "test_acquire_permissions"),
        42: ("nv_rs_nvkms_perm_revoke(", "test_revoke_permissions"),
        46: ("nv_rs_nvkms_sg_alloc(", "test_alloc_swap_group"),
        47: ("nv_rs_nvkms_sg_free(", "test_free_swap_group"),
        51: ("nv_rs_nvkms_sg_grant(", "test_grant_swap_group"),
        52: ("nv_rs_nvkms_sg_acquire(", "test_acquire_swap_group"),
        53: ("nv_rs_nvkms_sg_release(", "test_release_swap_group"),
        58: ("nv_rs_nvkms_validate_notify_vblank(", "test_notify_vblank"),
        64: ("nv_rs_nvkms_cmd64_mark(", "test_580_cmd_64"),
        65: ("nv_rs_nvkms_validate_fbcon_disabled_userspace(", "test_fbcon_disabled_userspace"),
    }

    entries = []
    for idx, stock_sz in enumerate(stock_sizes):
        cmd = names_580[idx]
        ffi_pair = verified_ffi_tests.get(idx)
        is_verified = (
            idx in ported_bodies
            and our_sizes.get(idx) == stock_sz
            and ffi_pair is not None
            and ffi_pair[0] in ported_bodies[idx]
            and f"fn {ffi_pair[1]}()" in nvkms_rs_text
        )
        if is_verified:
            status = "PORTED"
            verif = f"cargo test nvkms::tests::{ffi_pair[1]}"
            note = f"cmd={idx} exact 580.178.04 paramSize={stock_sz}, live C handler calls {ffi_pair[0][:-1]} verified by {verif}"
        elif our_sizes.get(idx) == stock_sz:
            status = "PARTIAL"
            verif = None
            note = f"cmd={idx} exact 580.178.04 paramSize={stock_sz} + deviceHandle validated in nvidia_rs_modeset.c (display/surface backend or per-cmd test pending)"
        else:
            status = "MISSING"
            verif = None
            note = f"cmd={idx} stock_size={stock_sz} mismatch/absent in nvidia_rs_modeset.c (got {our_sizes.get(idx)})"
        entries.append(
            {
                "id": f"{idx}:{cmd}",
                "domain": "nvkms_ioctls",
                "status": status,
                "stock_evidence": f"target/stock-580-kmods/nvidia-modeset.ko:.rodata+0x{table_base + idx * 72:x} (paramsSize={stock_sz})",
                "rust_location": (
                    "src/nvidia/src/nvkms/mod.rs + kernel-open/nvidia-modeset/nvidia_rs_modeset.c"
                    if status == "PORTED"
                    else (
                        "kernel-open/nvidia-modeset/nvidia_rs_modeset.c"
                        if status == "PARTIAL"
                        else None
                    )
                ),
                "verification": verif,
                "note": note,
            }
        )
    return entries


def audit_procfs_and_caps() -> list[dict]:
    rmapi_c = (ROOT / "kernel-open" / "nvidia" / "rmapi_node.c").read_text()
    required = [
        ("proc:/proc/driver/nvidia/params", "nv_rs_proc_params_show"),
        ("proc:/proc/driver/nvidia/version", "nv_rs_proc_version_show"),
        ("proc:/proc/driver/nvidia/gpus/<bdf>/information", "nv_rs_proc_gpu_info_show"),
        ("proc:/proc/driver/nvidia/gpus/<bdf>/power", "nv_rs_proc_gpu_power_show"),
        ("proc:/proc/driver/nvidia/gpus/<bdf>/registry", "nv_rs_proc_gpu_registry_show"),
        ("proc:/proc/driver/nvidia/capabilities/mig/config", "mig"),
        ("proc:/proc/driver/nvidia/capabilities/mig/monitor", "monitor"),
        ("proc:/proc/driver/nvidia/capabilities/fabric-imex-mgmt", "fabric-imex-mgmt"),
        ("chrdev:/dev/nvidia-caps/nvidia-capN", "nv_rs_caps_chrdev_init"),
    ]
    entries = []
    for item_id, needle in required:
        if needle in rmapi_c:
            status = "PORTED"
            note = f"Present in kernel-open/nvidia/rmapi_node.c ({needle})"
        else:
            status = "MISSING"
            note = f"Not found in kernel-open/nvidia/rmapi_node.c ({needle})"
        entries.append(
            {
                "id": item_id,
                "domain": "procfs_and_caps",
                "status": status,
                "note": note,
            }
        )
    return entries


def _extract_balanced_brace_body(text: str, start_idx: int) -> str | None:
    """Return the substring inside the balanced `{ ... }` block starting at/after start_idx."""
    open_pos = text.find("{", start_idx)
    if open_pos == -1:
        return None
    depth = 0
    for idx in range(open_pos, len(text)):
        ch = text[idx]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return text[open_pos + 1 : idx]
    return None


def _pascal_helper_guards_bus_loss(clean_file: str) -> bool:
    """Verify fn read_pascal_register in the same file filters out u32::MAX / 0xffff_ffff."""
    m = re.search(r"\bfn\s+read_pascal_register\b[^{]*\{", clean_file)
    if not m:
        return False
    body = _extract_balanced_brace_body(clean_file, m.end() - 1)
    return bool(body and re.search(r"!=\s*(?:u32::MAX|0x[fF]{4}_?[fF]{4})\b", body))


def _has_verified_bus_loss_exit(loop_body: str, pascal_helper_ok: bool) -> bool:
    """Verify the comment-stripped loop body checks an MMIO read against u32::MAX / 0xffff_ffff and exits."""
    # 1. Explicit comparison against u32::MAX / 0xffff_ffff / 0xffffffff inside an `if`
    #    whose consequent exits via `return` or `break` (not `unwrap_or(u32::MAX)` or comments).
    cond_re = re.compile(
        r"\bif\b[^{]*?(?:==\s*(?:u32::MAX|0x[fF]{4}_?[fF]{4})\b|(?:u32::MAX|0x[fF]{4}_?[fF]{4})\s*==)[^{]*?\{"
    )
    for m in cond_re.finditer(loop_body):
        then_body = _extract_balanced_brace_body(loop_body, m.end() - 1)
        if then_body and re.search(r"\b(?:return|break)\b", then_body):
            return True
    # 2. Checked helper read_pascal_register() that filters u32::MAX -> None, with
    #    immediate early exit on None (`let Some(...) = ... else { return ... }` or `.ok_or(...)?`).
    if pascal_helper_ok and "read_pascal_register(" in loop_body:
        if re.search(
            r"read_pascal_register\([^)]*\)\s*(?:\.\s*ok_or\([^)]*\)\s*\?|\?\s*;)",
            loop_body,
        ):
            return True
        if re.search(
            r"\blet\s+Some\([^)]*\)\s*=\s*[^;]*read_pascal_register\([^)]*\)\s*else\s*\{[^}]*\b(?:return|break)\b",
            loop_body,
        ):
            return True
    return False


def audit_mmio_bus_loss_guards() -> list[dict]:
    """Audit MMIO polling loops in src/nvidia/kernel/ for 0xffff_ffff bus-loss guards."""
    entries = []
    poll_hints = (
        "0..10_000",
        "0..100_000",
        "0..1_000_000",
        "nv_rs_os_busy_us",
        "udelay",
    )
    read_hints = ("read32(", "rd32(", "bar0_read(", "read_pascal_register(")
    for p in sorted((ROOT / "src" / "nvidia" / "kernel").glob("*.rs")):
        raw = p.read_text()
        clean = strip_rust_comments(raw)
        pascal_helper_ok = _pascal_helper_guards_bus_loss(clean)
        for m in re.finditer(r"\bfor\s+_\s+in\s+0\.\.[^\n{]*\{", clean):
            line_no = clean.count("\n", 0, m.start()) + 1
            loop_header = m.group(0)
            body = _extract_balanced_brace_body(clean, m.end() - 1)
            if body is None:
                continue
            full_loop = loop_header + body
            if not any(r in body for r in read_hints):
                continue
            if not any(h in full_loop for h in poll_hints):
                continue
            guarded = _has_verified_bus_loss_exit(body, pascal_helper_ok)
            entries.append(
                {
                    "id": f"{p.name}:L{line_no}",
                    "domain": "mmio_bus_loss_guards",
                    "status": "PORTED" if guarded else "MISSING",
                    "stock_evidence": "target/stock-580-kmods/nvidia/nv-kernel.o_binary (GPU bus-loss 0xffffffff poll guard)",
                    "rust_location": f"src/nvidia/kernel/{p.name}:L{line_no}",
                    "verification": (
                        "comment-stripped balanced-brace bus-loss condition+exit audit"
                        if guarded
                        else None
                    ),
                    "note": (
                        "Verified comment-stripped loop-body bus-loss comparison (u32::MAX / 0xffff_ffff or checked helper) with break/return exit"
                        if guarded
                        else "MMIO poll loop missing verified bus-loss comparison + exit"
                    ),
                }
            )
    return entries


def write_markdown(report: dict) -> None:
    lines = [
        "# Stock 580.178.04 Closed-World Parity Ledger",
        "",
        "Generated by `python3 tools/build_parity_ledger.py` against stock 580.178.04 kernel modules and host `libcuda.so.1` / `libnvidia-ml.so.1`.",
        "",
        "| Domain | PORTED | PARTIAL | MISSING | INTENTIONALLY_EXCLUDED |",
        "|---|---:|---:|---:|---:|",
    ]
    for dom, c in report["summary"].items():
        lines.append(
            f"| `{dom}` | {c['PORTED']} | {c['PARTIAL']} | {c['MISSING']} | {c['INTENTIONALLY_EXCLUDED']} |"
        )
    t = report["totals"]
    lines.append(
        f"| **TOTAL** | **{t['PORTED']}** | **{t['PARTIAL']}** | **{t['MISSING']}** | **{t['INTENTIONALLY_EXCLUDED']}** |"
    )
    lines.append("")
    lines.append("## Remaining `MISSING` / `PARTIAL` Entries")
    lines.append("")
    for e in report["entries"]:
        if e["status"] in ("MISSING", "PARTIAL"):
            lines.append(
                f"- **[{e['status']}]** `{e['domain']}` `{e['id']}` — {e['note']}"
            )
    (ROOT / "docs" / "PARITY_LEDGER.md").write_text("\n".join(lines) + "\n")


def parse_args() -> argparse.Namespace:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--stock-dir",
        type=pathlib.Path,
        default=pathlib.Path(
            os.environ.get("NV_RS_STOCK_KMODS_DIR", str(ROOT / "target" / "stock-580-kmods"))
        ),
        help="Directory containing extracted 580.178.04 stock kernel modules",
    )
    ap.add_argument(
        "--open-gpu-root",
        type=pathlib.Path,
        default=pathlib.Path(
            os.environ.get("OPEN_GPU_ROOT", "/home/geodd/open-gpu-kernel-modules")
        ),
        help="Path to open-gpu-kernel-modules checkout containing SDK ctrl & NVKMS headers",
    )
    ap.add_argument(
        "--libcuda",
        type=pathlib.Path,
        default=pathlib.Path(
            os.environ.get("NV_RS_LIBCUDA", "/usr/lib/x86_64-linux-gnu/libcuda.so.1")
        ),
        help="Path to host libcuda.so.1",
    )
    ap.add_argument(
        "--libnvml",
        type=pathlib.Path,
        default=pathlib.Path(
            os.environ.get(
                "NV_RS_LIBNVML", "/usr/lib/x86_64-linux-gnu/libnvidia-ml.so.1"
            )
        ),
        help="Path to host libnvidia-ml.so.1",
    )
    return ap.parse_args()


def main() -> int:
    args = parse_args()
    open_gpu_ctrl = args.open_gpu_root / "src" / "common" / "sdk" / "nvidia" / "inc" / "ctrl"

    required_paths = [
        ("stock nv-kernel.o_binary", args.stock_dir / "nvidia" / "nv-kernel.o_binary"),
        ("stock nvidia-uvm.ko", args.stock_dir / "nvidia-uvm.ko"),
        ("stock nvidia-drm.ko", args.stock_dir / "nvidia-drm.ko"),
        ("stock nvidia-modeset.ko", args.stock_dir / "nvidia-modeset.ko"),
        ("open-gpu ctrl headers", open_gpu_ctrl),
        ("libcuda.so.1", args.libcuda),
        ("libnvidia-ml.so.1", args.libnvml),
    ]
    missing_inputs = [f"{label}: {p}" for label, p in required_paths if not p.exists()]
    if missing_inputs:
        print("ERROR: missing required parity ledger inputs:", file=sys.stderr)
        for item in missing_inputs:
            print(f"  - {item}", file=sys.stderr)
        return 2

    dispatched_cmds = collect_dispatched_rm_controls()
    all_entries = (
        audit_escapes()
        + audit_control_table(dispatched_cmds)
        + audit_rm_controls_userspace(
            dispatched_cmds,
            args.stock_dir,
            open_gpu_ctrl,
            args.libcuda,
            args.libnvml,
        )
        + audit_uvm(args.stock_dir)
        + audit_drm(args.stock_dir)
        + audit_nvkms(args.stock_dir, args.open_gpu_root)
        + audit_procfs_and_caps()
        + audit_mmio_bus_loss_guards()
    )
    by_domain: dict[str, dict[str, int]] = {}
    for e in all_entries:
        d = by_domain.setdefault(
            e["domain"],
            {"PORTED": 0, "PARTIAL": 0, "MISSING": 0, "INTENTIONALLY_EXCLUDED": 0},
        )
        d[e["status"]] += 1

    report = {
        "reference_driver": "580.178.04",
        "summary": by_domain,
        "totals": {
            k: sum(v[k] for v in by_domain.values())
            for k in ("PORTED", "PARTIAL", "MISSING", "INTENTIONALLY_EXCLUDED")
        },
        "entries": all_entries,
    }
    (ROOT / "reports" / "parity_ledger_580.json").write_text(
        json.dumps(report, indent=2) + "\n"
    )
    write_markdown(report)

    print("=== Closed-World 580.178.04 Parity Ledger Summary ===")
    for dom, counts in by_domain.items():
        print(
            f"  {dom:24s} | PORTED:{counts['PORTED']:4d} | PARTIAL:{counts['PARTIAL']:2d} | MISSING:{counts['MISSING']:3d} | EXCL:{counts['INTENTIONALLY_EXCLUDED']:2d}"
        )
    print(f"  {'TOTAL':24s} | {report['totals']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
