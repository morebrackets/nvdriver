#!/usr/bin/env python3
"""Offline 580-to-620 RM control size and field-layout oracle from open NVOC export tables.

Parses every exported control entry (`flags`, `accessRight`, `methodId`, `paramSize`) from
`src/nvidia/generated/g_*_nvoc.c` in both a 580.x and a 620.x `open-gpu-kernel-modules` tree,
compiles a single C probe per tree with `gcc -g -O0` using each tree's own Makefile flags to
measure exact `sizeof(...)` and `gdb ptype /o` normalized field-offset fingerprints, and diffs
the two releases across:

- controls whose parameter struct size changed (`size_changed`),
- controls whose size stayed identical while their field layout changed
  (`same_size_layout_changed`),
- controls added or removed in 620 (`added_in_620`, `removed_in_620`), and
- `NV0000` (`cmd >> 16 == 0`) client-side controls that nvdriver answers itself on every runtime.

With `--check`, pins nvdriver's Rust tables against the compiled stock sizes:
- `src/nvidia/src/rmapi/server.rs::r620_resized_control` (every open-exported 620 entry matches
  stock 620 `sizeof` and differs from stock 580 `sizeof`),
- `src/nvidia/src/rmapi/r620_translate.rs` (`SIZE_580_*` / `SIZE_620_*` constants for
  open-exported controls), and
- `src/nvidia/src/rmapi/control_table.rs` (`METHODS` sizes for every open-exported 580 control).

Usage:
    OPEN_GPU_ROOT_580=/path/to/ogkm-580 NV_RS_OGKM_620=/path/to/ogkm-620 \\
        python3 tools/oracle_rm_controls_620.py --check [--show-diffs] [--write-record PATH]

Security note:
    Both selected trees (whether passed via `--root580`/`--root620`, env vars, or defaults) are
    used as active build inputs: their Makefile flags and headers are fed to `gcc` and the
    compiled probe is inspected with `gdb`. Point this tool only at trusted local checkouts.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(Path(__file__).resolve().parent))
from gmc_facts import DEFINES, makefile_flags  # noqa: E402

SERVER_RS = ROOT / "src/nvidia/src/rmapi/server.rs"
CONTROL_TABLE_RS = ROOT / "src/nvidia/src/rmapi/control_table.rs"
R620_TRANSLATE_RS = ROOT / "src/nvidia/src/rmapi/r620_translate.rs"

# Exported NVOC entry in `src/nvidia/generated/g_*_nvoc.c`.
NVOC_ENTRY_RE = re.compile(
    r"/\*flags=\*/\s*(0x[0-9a-fA-F]+)u,\s*"
    r"/\*accessRight=\*/\s*(0x[0-9a-fA-F]+)u,\s*"
    r"/\*methodId=\*/\s*(0x[0-9a-fA-F]+)u,\s*"
    r"/\*paramSize=\*/\s*([^,\n]+),"
)
METHOD_ID_RE = re.compile(r"/\*methodId=\*/\s*(0x[0-9a-fA-F]+)u,")
NVOC_HEADER_INCLUDE_RE = re.compile(r'#include\s+"(g_\w+_nvoc\.h)"')

# Open-exported RM control constants in `r620_translate.rs`: (cmd, const_580, const_620_or_None).
TRANSLATE_SIZE_PINS = (
    (0x0073_010C, "SIZE_580_DISP_GET_ACTIVE", "SIZE_620_DISP_GET_ACTIVE"),
    (0x2080_0102, "SIZE_580_GPU_GET_INFO_V2", "SIZE_620_GPU_GET_INFO_V2"),
    (0x2080_0110, "SIZE_580_GPU_GET_NAME", "SIZE_620_GPU_GET_NAME"),
    (0x2080_012F, "SIZE_580_GPU_ECC_STATUS", "SIZE_620_GPU_ECC_STATUS"),
    (0x2080_019F, "SIZE_580_SKYLINE_INFO", "SIZE_620_SKYLINE_INFO"),
    (0x2080_121B, "SIZE_580_GLOBAL_SM_ORDER", "SIZE_620_GLOBAL_SM_ORDER"),
    (0x2080_1228, "SIZE_580_GR_INFO_V2", None),
    (0x2080_3002, "SIZE_580_NVLINK_STATUS", "SIZE_620_NVLINK_STATUS"),
)

# Controls where the closed-580 binary (`control_table.rs`) legitimately differs from the open-580
# SDK header because NVIDIA strips proprietary internal fields from the open source tree:
#   cmd -> (closed_580_size, open_580_size, reason).
# Both sides are pinned explicitly so any drift on either side fails `--check`.
KNOWN_CLOSED_VS_OPEN_580 = {
    0x2080_270D: (
        20,
        12,
        "NV2080_CTRL_GC6_ENTRY_PARAMS (flags 0x2 internal; proprietary fields stripped in open tree)",
    ),
}


def default_root_580() -> str:
    for env in ("OPEN_GPU_ROOT_580", "NV_RS_OGKM_580"):
        if os.environ.get(env):
            return os.environ[env]
    return ""


def default_root_620() -> str:
    for env in ("NV_RS_OGKM_620", "OPEN_GPU_ROOT_620", "OPEN_GPU_ROOT"):
        if os.environ.get(env):
            return os.environ[env]
    fallback = ROOT / "target/ref/ogkm"
    return str(fallback) if fallback.is_dir() else ""


def read_release_version(tree: Path) -> str | None:
    """Return `NVIDIA_VERSION` from `<tree>/version.mk`, or `None` if absent."""
    try:
        text = (tree / "version.mk").read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None
    m = re.search(r"^[ \t]*NVIDIA_VERSION[ \t]*:?=[ \t]*([0-9]+(?:\.[0-9]+)+)", text, re.M)
    return m.group(1) if m else None


def read_route_to_physical_flag(tree: Path) -> int:
    """Read `RMCTRL_FLAGS_ROUTE_TO_PHYSICAL` from `src/nvidia/inc/kernel/rmapi/control.h`."""
    path = tree / "src/nvidia/inc/kernel/rmapi/control.h"
    text = path.read_text(encoding="utf-8", errors="replace")
    m = re.search(
        r"^\s*#\s*define\s+RMCTRL_FLAGS_ROUTE_TO_PHYSICAL\s+\(?(0x[0-9a-fA-F]+)",
        text,
        flags=re.M,
    )
    if not m:
        raise ValueError(f"missing RMCTRL_FLAGS_ROUTE_TO_PHYSICAL in {path}")
    return int(m.group(1), 16)


def parse_param_size_expr(raw: str) -> tuple[str | None, int | None]:
    """Parse an NVOC `/*paramSize=*/` expression into `(type_name, fixed_int)`."""
    cleaned = re.sub(r"/\*.*?\*/", "", raw).strip()
    m = re.fullmatch(r"sizeof\(\s*(\w+)\s*\)", cleaned)
    if m:
        return m.group(1), None
    m_int = re.fullmatch(r"(0x[0-9a-fA-F]+|\d+)[uUlL]*", cleaned)
    if m_int:
        return None, int(m_int.group(1), 0)
    raise ValueError(f"unrecognized NVOC paramSize expression: {raw!r}")


def parse_nvoc_exports(tree: Path) -> tuple[dict[int, dict], set[str]]:
    """Parse all exported RM controls from `<tree>/src/nvidia/generated/g_*_nvoc.c`.

    Returns `(exports_by_cmd, nvoc_headers_needed)` where each command record holds:
    - `flags`: list of integer flag masks across all class entries exporting the command,
    - `param_type`: C parameter struct name (or `None` for fixed-size/zero-param controls),
    - `fixed_size`: integer size for non-`sizeof(...)` entries (e.g. `0`), or `None`,
    - `route_to_physical`: True iff every entry carries `RMCTRL_FLAGS_ROUTE_TO_PHYSICAL`.
    """
    gen_dir = tree / "src/nvidia/generated"
    if not gen_dir.is_dir():
        raise FileNotFoundError(f"missing NVOC generated directory: {gen_dir}")
    route_flag = read_route_to_physical_flag(tree)
    exports: dict[int, dict] = {}
    headers: set[str] = set()

    for path in sorted(gen_dir.glob("g_*_nvoc.c")):
        text = path.read_text(encoding="utf-8", errors="replace")
        all_ids = METHOD_ID_RE.findall(text)
        entries = NVOC_ENTRY_RE.findall(text)
        if len(entries) != len(all_ids):
            raise ValueError(
                f"{path}: parsed {len(entries)} NVOC export entries for {len(all_ids)} methodIds"
            )
        if not entries:
            continue
        inc = NVOC_HEADER_INCLUDE_RE.search(text)
        if inc:
            headers.add(inc.group(1))
        for flag_hex, _access_hex, cmd_hex, raw_size in entries:
            cmd = int(cmd_hex, 16)
            flag_val = int(flag_hex, 16)
            ptype, fixed = parse_param_size_expr(raw_size)
            rec = exports.get(cmd)
            if rec is None:
                exports[cmd] = {
                    "flags": [flag_val],
                    "param_type": ptype,
                    "fixed_size": fixed,
                }
            else:
                if rec["param_type"] != ptype or rec["fixed_size"] != fixed:
                    raise ValueError(
                        f"{path}: conflicting paramSize for 0x{cmd:08x}: "
                        f"({rec['param_type']}, {rec['fixed_size']}) vs ({ptype}, {fixed})"
                    )
                rec["flags"].append(flag_val)

    for rec in exports.values():
        rec["route_to_physical"] = all(bool(f & route_flag) for f in rec["flags"])
    return exports, headers


def normalize_gdb_ptype(body: str) -> str:
    """Normalize `gdb ptype /o` output for deterministic cross-release layout comparison."""
    return "\n".join(" ".join(line.split()) for line in body.splitlines() if line.strip())


def layout_fingerprint(normalized_ptype: str) -> str:
    """Return a 16-hex-character SHA-256 prefix of a normalized `gdb ptype /o` layout."""
    return hashlib.sha256(normalized_ptype.encode("utf-8")).hexdigest()[:16]


def compile_and_measure(tree: Path, exports: dict[int, dict], headers: set[str], tag: str) -> dict[int, dict]:
    """Compile one probe for `tree`, run it for `sizeof`, and collect `gdb ptype /o` hashes."""
    tree = tree.resolve()
    rm = tree / "src/nvidia"
    types = sorted({rec["param_type"] for rec in exports.values() if rec["param_type"]})
    sizes: dict[str, int] = {}
    fingerprints: dict[str, str] = {}

    if types:
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / f"probe_{tag}.c"
            exe = Path(tmp) / f"probe_{tag}"
            gdb_script = Path(tmp) / f"ptype_{tag}.gdb"

            lines = [
                "#include <stdatomic.h>",
                "#include <stdio.h>",
                "#include <stddef.h>",
                '#include "nvtypes.h"',
                '#include "nvstatus.h"',
                '#include "core/prelude.h"',
            ]
            lines.extend(f'#include "{h}"' for h in sorted(headers))
            lines.extend(f"{t} *probe_{i};" for i, t in enumerate(types))
            lines.append("int main(void) {")
            lines.extend(f'    printf("{t} %zu\\n", sizeof({t}));' for t in types)
            lines.append("    return 0; }")
            src.write_text("\n".join(lines) + "\n", encoding="utf-8")

            cmd = [
                "gcc", "-std=gnu11", "-w", "-g", "-O0",
                *DEFINES,
                *makefile_flags(rm),
                "-I", str(rm / "arch/nvalloc/common/inc"),
                "-I", str(tree / "kernel-open/common/inc"),
                "-I", str(rm / "arch/nvalloc/unix/include"),
                "-include", "stdatomic.h",
                str(src), "-o", str(exe),
            ]
            build = subprocess.run(cmd, cwd=rm, capture_output=True, text=True)
            if build.returncode != 0:
                raise RuntimeError(f"{tag} probe compile failed:\n{build.stderr[-4000:]}")

            run = subprocess.run([str(exe)], capture_output=True, text=True, check=True)
            for line in run.stdout.splitlines():
                name, sz_str = line.split()
                sizes[name] = int(sz_str)
            if len(sizes) != len(types):
                raise RuntimeError(f"{tag}: measured {len(sizes)} sizeofs for {len(types)} types")

            gdb_lines = []
            for i, t in enumerate(types):
                gdb_lines.append(f"echo @@{t}\\n")
                gdb_lines.append(f"ptype /o *probe_{i}")
            gdb_script.write_text("\n".join(gdb_lines) + "\n", encoding="utf-8")

            gdb = subprocess.run(
                ["gdb", "-batch", "-nx", "-x", str(gdb_script), str(exe)],
                capture_output=True,
                text=True,
            )
            if gdb.returncode != 0:
                raise RuntimeError(f"{tag} gdb ptype failed:\n{gdb.stderr[-2000:]}")

            for chunk in gdb.stdout.split("@@")[1:]:
                name, _, body = chunk.partition("\n")
                norm = normalize_gdb_ptype(body)
                if "total size (bytes)" not in norm:
                    raise RuntimeError(f"{tag}: gdb ptype /o missing total size for {name.strip()}")
                fingerprints[name.strip()] = layout_fingerprint(norm)
            if len(fingerprints) != len(types):
                raise RuntimeError(f"{tag}: collected {len(fingerprints)} layouts for {len(types)} types")

    measured: dict[int, dict] = {}
    for cmd_id, rec in sorted(exports.items()):
        ptype = rec["param_type"]
        if ptype is not None:
            size = sizes[ptype]
            fp = fingerprints[ptype]
        else:
            size = rec["fixed_size"]
            fp = None
        measured[cmd_id] = {
            "param_type": ptype,
            "size": size,
            "layout_sha256": fp,
            "route_to_physical": rec["route_to_physical"],
        }
    return measured


def diff_exports(m580: dict[int, dict], m620: dict[int, dict]) -> dict:
    """Compare measured 580 and 620 control tables and categorize every difference."""
    all_cmds = sorted(set(m580) | set(m620))
    controls = []
    size_changed = []
    same_size_layout_changed = []
    added_in_620 = []
    removed_in_620 = []
    nv0000_changed = []

    for cmd in all_cmds:
        a = m580.get(cmd)
        b = m620.get(cmd)
        if a is not None and b is not None:
            if a["size"] != b["size"]:
                status = "size_changed"
                size_changed.append(cmd)
            elif a["layout_sha256"] != b["layout_sha256"]:
                status = "same_size_layout_changed"
                same_size_layout_changed.append(cmd)
            else:
                status = "unchanged"
        elif b is not None:
            status = "added_in_620"
            added_in_620.append(cmd)
        else:
            status = "removed_in_620"
            removed_in_620.append(cmd)

        if (cmd >> 16) == 0 and status in ("size_changed", "same_size_layout_changed"):
            nv0000_changed.append(cmd)

        controls.append({
            "cmd": f"0x{cmd:08x}",
            "status": status,
            "param_type_580": a["param_type"] if a else None,
            "param_type_620": b["param_type"] if b else None,
            "size_580": a["size"] if a else None,
            "size_620": b["size"] if b else None,
            "layout_sha256_580": a["layout_sha256"] if a else None,
            "layout_sha256_620": b["layout_sha256"] if b else None,
            "route_to_physical_580": a["route_to_physical"] if a else None,
            "route_to_physical_620": b["route_to_physical"] if b else None,
        })

    return {
        "counts": {
            "total_580": len(m580),
            "total_620": len(m620),
            "common": len(set(m580) & set(m620)),
            "size_changed": len(size_changed),
            "same_size_layout_changed": len(same_size_layout_changed),
            "added_in_620": len(added_in_620),
            "removed_in_620": len(removed_in_620),
            "nv0000_changed": len(nv0000_changed),
        },
        "size_changed": [f"0x{c:08x}" for c in size_changed],
        "same_size_layout_changed": [f"0x{c:08x}" for c in same_size_layout_changed],
        "nv0000_changed": [f"0x{c:08x}" for c in nv0000_changed],
        "controls": controls,
    }


def parse_rust_r620_resized_controls(server_rs: Path) -> dict[int, int]:
    """Extract `r620_resized_control` `(cmd -> size)` entries from `server.rs`."""
    text = server_rs.read_text(encoding="utf-8")
    m_fn = re.search(
        r"pub const fn r620_resized_control\(cmd: u32\) -> Option<u32> \{(.*?)\n\}",
        text,
        flags=re.S,
    )
    if not m_fn:
        raise ValueError(f"missing r620_resized_control in {server_rs}")
    entries: dict[int, int] = {}
    for m in re.finditer(r"(0x[0-9a-fA-F_]+)\s*=>\s*Some\(([0-9_]+)\)", m_fn.group(1)):
        cmd = int(m.group(1).replace("_", ""), 16)
        size = int(m.group(2).replace("_", ""))
        entries[cmd] = size
    return entries


def parse_rust_control_table_sizes(control_table_rs: Path) -> dict[int, set[int]]:
    """Extract `(cmd -> {param_sizes})` from `src/nvidia/src/rmapi/control_table.rs`."""
    text = control_table_rs.read_text(encoding="utf-8")
    sizes: dict[int, set[int]] = {}
    for m in re.finditer(
        r"m\(0x[0-9a-fA-F]+,\s*(0x[0-9a-fA-F]+),\s*0x[0-9a-fA-F]+,\s*(?:0x[0-9a-fA-F]+|\d+),\s*(\d+),",
        text,
    ):
        sizes.setdefault(int(m.group(1), 16), set()).add(int(m.group(2)))
    if not sizes:
        raise ValueError(f"no METHODS entries parsed from {control_table_rs}")
    return sizes


def parse_rust_r620_translate_sizes(translate_rs: Path) -> dict[str, int]:
    """Extract `pub const SIZE_*: usize = ...;` constants from `r620_translate.rs`."""
    text = translate_rs.read_text(encoding="utf-8")
    consts: dict[str, int] = {}
    for m in re.finditer(r"pub const (SIZE_\w+)\s*:\s*usize\s*=\s*([0-9_]+);", text):
        consts[m.group(1)] = int(m.group(2).replace("_", ""))
    return consts


def check_rust_pins(
    m580: dict[int, dict],
    m620: dict[int, dict],
    server_rs: Path = SERVER_RS,
    control_table_rs: Path = CONTROL_TABLE_RS,
    translate_rs: Path = R620_TRANSLATE_RS,
) -> tuple[list[str], dict[str, int]]:
    """Verify nvdriver's Rust control-size tables against compiled 580 and 620 NVOC exports."""
    errors: list[str] = []
    stats = {
        "r620_resized_checked": 0,
        "r620_resized_non_nvoc": 0,
        "translate_consts_checked": 0,
        "control_table_580_checked": 0,
    }

    resized = parse_rust_r620_resized_controls(server_rs)
    for cmd, rust_size in sorted(resized.items()):
        in620 = m620.get(cmd)
        in580 = m580.get(cmd)
        if in620 is None:
            stats["r620_resized_non_nvoc"] += 1
            continue
        stats["r620_resized_checked"] += 1
        if in620["size"] != rust_size:
            errors.append(
                f"server.rs::r620_resized_control 0x{cmd:08x}: rust={rust_size} != stock620={in620['size']}"
            )
        if in580 is not None and in580["size"] == rust_size:
            errors.append(
                f"server.rs::r620_resized_control 0x{cmd:08x}: size {rust_size} equals stock 580 size"
            )

    tconsts = parse_rust_r620_translate_sizes(translate_rs)
    for cmd, name580, name620 in TRANSLATE_SIZE_PINS:
        if name580 not in tconsts:
            errors.append(f"r620_translate.rs: missing constant {name580}")
        elif cmd not in m580:
            errors.append(f"stock 580 NVOC missing expected control 0x{cmd:08x} for {name580}")
        else:
            stats["translate_consts_checked"] += 1
            if tconsts[name580] != m580[cmd]["size"]:
                errors.append(
                    f"r620_translate.rs::{name580} (0x{cmd:08x}): "
                    f"rust={tconsts[name580]} != stock580={m580[cmd]['size']}"
                )
        if name620 is not None:
            if name620 not in tconsts:
                errors.append(f"r620_translate.rs: missing constant {name620}")
            elif cmd not in m620:
                errors.append(f"stock 620 NVOC missing expected control 0x{cmd:08x} for {name620}")
            else:
                stats["translate_consts_checked"] += 1
                if tconsts[name620] != m620[cmd]["size"]:
                    errors.append(
                        f"r620_translate.rs::{name620} (0x{cmd:08x}): "
                        f"rust={tconsts[name620]} != stock620={m620[cmd]['size']}"
                    )

    ct_sizes = parse_rust_control_table_sizes(control_table_rs)
    for cmd, info in sorted(m580.items()):
        if cmd not in ct_sizes:
            continue
        stats["control_table_580_checked"] += 1
        known = KNOWN_CLOSED_VS_OPEN_580.get(cmd)
        if known is not None:
            closed_sz, open_sz, _reason = known
            if ct_sizes[cmd] != {closed_sz} or info["size"] != open_sz:
                errors.append(
                    f"control_table.rs 0x{cmd:08x} ({info['param_type']}): "
                    f"expected closed={closed_sz}/open={open_sz}, "
                    f"got rust={sorted(ct_sizes[cmd])}/stock580={info['size']}"
                )
        elif ct_sizes[cmd] != {info["size"]}:
            errors.append(
                f"control_table.rs 0x{cmd:08x} ({info['param_type']}): "
                f"rust={sorted(ct_sizes[cmd])} != stock580={info['size']}"
            )

    return errors, stats


def build_record(ver580: str, ver620: str, diff: dict) -> dict:
    """Wrap diff output with release metadata and a canonical SHA-256 digest."""
    payload = {
        "release_580": ver580,
        "release_620": ver620,
        **diff,
    }
    canonical = json.dumps(payload, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return {
        "sha256": hashlib.sha256(canonical).hexdigest(),
        **payload,
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument(
        "--root580",
        default=default_root_580(),
        help="trusted local 580.x open-gpu-kernel-modules checkout (Makefile flags/headers compiled via gcc)",
    )
    ap.add_argument(
        "--root620",
        default=default_root_620(),
        help="trusted local 620.x open-gpu-kernel-modules checkout (Makefile flags/headers compiled via gcc)",
    )
    ap.add_argument("--check", action="store_true", help="pin nvdriver Rust control tables against stock")
    ap.add_argument("--skip-if-missing", action="store_true", help="exit 0 with a note when trees are absent")
    ap.add_argument("--show-diffs", action="store_true", help="print changed controls")
    ap.add_argument("--write-record", type=Path, help="write sorted JSON record with sha256 to PATH")
    args = ap.parse_args(argv)

    root580 = Path(args.root580) if args.root580 else None
    root620 = Path(args.root620) if args.root620 else None
    if (
        root580 is None
        or root620 is None
        or not (root580 / "src/nvidia/generated").is_dir()
        or not (root620 / "src/nvidia/generated").is_dir()
    ):
        msg = (
            "SKIP: open-gpu-kernel-modules 580 and 620 trees required "
            "(set OPEN_GPU_ROOT_580 and NV_RS_OGKM_620, or pass --root580/--root620)"
        )
        print(msg)
        return 0 if args.skip_if_missing else 2

    ver580 = read_release_version(root580)
    ver620 = read_release_version(root620)
    if not ver580 or not ver580.startswith("580."):
        print(f"ERROR: --root580 ({root580}) has NVIDIA_VERSION={ver580!r}, expected 580.x")
        return 2
    if not ver620 or not ver620.startswith("620."):
        print(f"ERROR: --root620 ({root620}) has NVIDIA_VERSION={ver620!r}, expected 620.x")
        return 2

    exp580, hdr580 = parse_nvoc_exports(root580)
    exp620, hdr620 = parse_nvoc_exports(root620)
    m580 = compile_and_measure(root580, exp580, hdr580, "580")
    m620 = compile_and_measure(root620, exp620, hdr620, "620")
    diff = diff_exports(m580, m620)
    record = build_record(ver580, ver620, diff)

    c = diff["counts"]
    print(
        f"oracle_rm_controls_620 ({ver580} vs {ver620}): "
        f"580={c['total_580']} 620={c['total_620']} common={c['common']} "
        f"size_changed={c['size_changed']} same_size_layout_changed={c['same_size_layout_changed']} "
        f"nv0000_changed={c['nv0000_changed']} added_620={c['added_in_620']} "
        f"removed_620={c['removed_in_620']} sha256={record['sha256'][:16]}"
    )

    if args.show_diffs:
        for entry in diff["controls"]:
            if entry["status"] in ("size_changed", "same_size_layout_changed"):
                print(
                    f"  {entry['status']:24s} {entry['cmd']} "
                    f"580={entry['size_580']} 620={entry['size_620']} "
                    f"r2p=({entry['route_to_physical_580']},{entry['route_to_physical_620']}) "
                    f"{entry['param_type_620'] or entry['param_type_580']}"
                )

    if args.write_record is not None:
        args.write_record.parent.mkdir(parents=True, exist_ok=True)
        args.write_record.write_text(json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    if args.check:
        errors, stats = check_rust_pins(m580, m620)
        print(
            f"pins: r620_resized={stats['r620_resized_checked']} "
            f"(+{stats['r620_resized_non_nvoc']} non-NVOC) "
            f"r620_translate={stats['translate_consts_checked']} "
            f"control_table_580={stats['control_table_580_checked']}: "
            f"{'FAIL' if errors else 'ok'}"
        )
        for err in errors:
            print(f"  ERROR: {err}")
        if errors:
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
