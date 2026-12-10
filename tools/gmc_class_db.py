#!/usr/bin/env python3
"""The CPU-RM class database of a GMCAPI-generation release on AD10x, for NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2.

    python3 tools/gmc_class_db.py --root OPEN_GPU_ROOT     # JSON; tools/driver_profile.py renders it into the profile

`gpuInitEngineOrder` (gpu.c) builds `engineOrder.pClassDescriptors` as `gpuGetGenericClassList` (all on ENG_GPU),
then `gpuGetNoEngClassList_<chip>` (ENG_GPU), then `gpuGetEngClassDescriptorList_<chip>` (generated/g_gpu_class_list.c);
`gpuBuildClassDB` keeps that order and drops entries with class ~0 or ENG_INVALID. The extraction compiles those lists
from the tree with its own headers, so every class id and the NV2080 engine type of every engine instance are what
the compiler computes. What the RM later removes from the database is decided at run time
(`nv_rs_core::gpu::class_list_gmc`).
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from gmc_facts import checkout  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
# chip name -> PMC_BOOT_42 architecture | implementation
CHIPS = {"AD102": 0x192, "AD103": 0x193, "AD104": 0x194, "AD106": 0x196, "AD107": 0x197}
# engine descriptor kinds -> Rust `Eng` variants (an unknown kind fails the extraction)
KINDS = {
    "ENG_GPU": "Gpu", "ENG_KERNEL_FIFO": "KernelFifo", "ENG_DMA": "Dma", "ENG_BUS": "Bus", "ENG_SW": "Sw",
    "ENG_HDACODEC": "HdaCodec", "ENG_KERNEL_MEMORY_SYSTEM": "KernelMemorySystem",
    "ENG_KERNEL_DISPLAY": "KernelDisplay", "ENG_CONF_COMPUTE": "ConfCompute", "ENG_GR": "Gr", "ENG_CE": "Ce",
    "ENG_NVDEC": "Nvdec", "ENG_NVENC": "Nvenc", "ENG_NVJPEG": "Nvjpeg", "ENG_OFA": "Ofa",
}
# NV2080 engine types of indexed engines (ctrl2080gpu.h / cl2080_notification.h), as the compiler sees them
TYPE_NAMES = {"Gr": "GR", "Ce": "COPY", "Nvdec": "NVDEC", "Nvenc": "NVENC", "Nvjpeg": "NVJPEG", "Ofa": "OFA"}


HAL_FILE = "src/nvidia/generated/g_hal_archimpl.h"
REF_FILE = "src/common/inc/swref/published/nv_ref.h"
CLASS_FILE = "src/nvidia/generated/g_gpu_class_list.c"


def discovered_chips(tree):
    """Exact discrete identities from the release's generated HAL and ref headers.

    No naming arithmetic. Disabled and SoC rows are not discrete candidates.
    Unknown/ambiguous identities require an extractor update, not a fallback.
    """
    ref = (tree / REF_FILE).read_text()
    values = {}
    for name, value in re.findall(
        r"^#define\s+(NV_PMC_BOOT_42_(?:ARCHITECTURE|IMPLEMENTATION)_[A-Z0-9]+)\s+(0x[0-9a-fA-F]+)\s*(?:/\*[^\n]*\*/)?\s*$",
        ref, re.M
    ):
        number = int(value, 16)
        if name in values and values[name] != number:
            raise ValueError(f"ambiguous BOOT42 definition: {name}")
        values[name] = number
    hal = (tree / HAL_FILE).read_text()
    identities = {}
    for a, i, chip in re.findall(
        r"^\s*\{\s*(NV_PMC_BOOT_42_ARCHITECTURE_[A-Z0-9]+),\s*(NV_PMC_BOOT_42_IMPLEMENTATION_[A-Z0-9]+),\s*0x0\s*\}\s*,\s*//\s*([A-Z][A-Z0-9]+)\s*$",
        hal, re.M
    ):
        if a not in values or i not in values or not 0 < values[a] <= 0x3f or not 0 <= values[i] <= 0xf:
            raise ValueError(f"unresolved BOOT42 tuple: {chip}")
        cid = values[a] << 4 | values[i]
        if chip in identities or cid in identities.values():
            raise ValueError(f"ambiguous discrete identity: {chip}")
        identities[chip] = cid
    if not identities:
        raise ValueError("no discrete HAL identities found; review source layout")
    return identities


def chip_ids(data):
    """Historical profiles keep their original mapping; extended profiles carry exact IDs."""
    chips = data["chips"]
    ids = data.get("chip_ids")
    if ids is None:
        return {chip: CHIPS[chip] for chip in chips}
    if set(ids) != set(chips) or len(set(ids.values())) != len(ids):
        raise ValueError("class database identity coverage or uniqueness mismatch")
    for chip, cid in ids.items():
        if (not re.fullmatch(r"[A-Z][A-Z0-9]+", chip)
                or type(cid) is not int or not 0x10 <= cid <= 0x3ff
                or (chip in CHIPS and cid != CHIPS[chip])):
            raise ValueError(f"invalid or changed chip identity: {chip}")
    return ids


def extract(tree: Path, extra_chips=(), review_only=False):
    mapping = dict(CHIPS)
    if extra_chips:
        discovered = discovered_chips(tree)
        for chip in extra_chips:
            if chip not in discovered:
                raise ValueError(f"{chip}: no unique source-defined discrete identity")
            mapping[chip] = discovered[chip]
        chip_ids({"chips": mapping, "chip_ids": mapping})

    rm = tree / "src/nvidia"
    # comments go first: a name or an initializer inside one is not the code's
    text = re.sub(r"/\*.*?\*/|//[^\n]*", "", (rm / "generated/g_gpu_class_list.c").read_text(), flags=re.S)

    def items(name):
        """The initializer of the array `name` defines (the array itself, or the one at the top of the function),
        split at its top-level commas: every entry, whatever the layout, so an entry the patterns below do not take
        is reported instead of dropped. A use of the name or a prototype (a `;` before the `= {`) is not the
        definition; none or more than one is an error."""
        starts = []
        for m in re.finditer(re.escape(name), text):
            eq = text.find("= {", m.end())
            if eq >= 0 and ";" not in text[m.end():eq]:
                starts.append(eq + 3)
        if len(starts) != 1:
            sys.exit(f"{name}: {len(starts)} definitions with an initializer in g_gpu_class_list.c, expected one")
        a = starts[0]
        inner = text[a:text.index("};", a)]
        out, depth, cur = [], 0, ""
        for ch in inner:
            depth += (ch == "{") - (ch == "}")
            if ch == "," and depth == 0:
                out.append(cur.strip())
                cur = ""
            else:
                cur += ch
        out.append(cur.strip())
        return [i for i in out if i]

    def names(name):
        got = items(name)
        bad = [i for i in got if not re.fullmatch(r"[A-Z0-9_]+", i)]
        if bad:
            sys.exit(f"{name}: entries not understood: {bad[:5]}")
        return got

    def descriptors(name):
        rows = []
        for i in items(name):
            m = re.fullmatch(r"\{\s*([A-Z0-9_]+)\s*,\s*([A-Z][A-Z0-9_]*)\s*(?:\(\s*(\d+)\s*\))?\s*\}", i)
            if not m:
                sys.exit(f"{name}: entry not understood: {i}")
            rows.append(m.groups())
        return rows

    generic = names("genericClassDescriptorList[]")
    chips = {}
    for chip in mapping:
        noeng = names(f"gpuGetNoEngClassList_{chip}(")
        eng = descriptors(f"gpuGetEngClassDescriptorList_{chip}(")
        rows = [(c, "ENG_GPU", None) for c in generic + noeng] + [(c, k, i) for c, k, i in eng]
        chips[chip] = rows
    names = sorted({c for rows in chips.values() for c, _, _ in rows})
    types = sorted({f"NV2080_ENGINE_TYPE_{t}{n}" for t in TYPE_NAMES.values() for n in range(10)})
    src = ['#include "nvtypes.h"', '#include "g_allclasses.h"', '#include "class/cl2080_notification.h"', "#include <stdio.h>", "int main(void) {"]
    src += [f'printf("C {n} %u\\n", (unsigned)({n}));' for n in names]
    src += [f'#ifdef {t}\nprintf("T {t} %u\\n", (unsigned)({t}));\n#endif' for t in types]
    src.append("return 0; }")
    inc = ["-I", str(rm / "generated"), "-I", str(tree / "src/common/sdk/nvidia/inc"),
           "-I", str(tree / "src/common/sdk/nvidia/inc/class"), "-I", str(rm / "inc"), "-I", str(tree / "src/common/inc")]
    with tempfile.TemporaryDirectory() as d:
        c, exe = Path(d) / "db.c", Path(d) / "db"
        c.write_text("\n".join(src) + "\n")
        r = subprocess.run(["gcc", "-w", "-DNVCPU_X86_64", *inc, str(c), "-o", str(exe)], capture_output=True, text=True)
        if r.returncode:
            sys.exit(r.stderr[-3000:])
        out = subprocess.run([str(exe)], capture_output=True, text=True, check=True).stdout
    values = {k: int(v) for t, k, v in (line.split() for line in out.splitlines())}
    db = {}
    unknown = set()
    for chip, rows in chips.items():
        entries = []
        for cls, kind, index in rows:
            if kind not in KINDS and kind != "ENG_INVALID":
                if not review_only:
                    sys.exit(f"{chip}: unknown engine kind {kind}; inspect with --review-only")
                unknown.add((chip, kind))
            entries.append([cls, values[cls], kind, int(index) if index else None])
        db[chip] = entries
    engine_types = {k: v for k, v in values.items() if k.startswith("NV2080_ENGINE_TYPE_")}
    version = re.search(r"^NVIDIA_VERSION\s*=\s*(\S+)", (tree / "version.mk").read_text(), re.M).group(1)
    result = {"source_version": version, "chips": db, "engine_types": engine_types}
    if extra_chips:
        result["chip_ids"] = mapping
        result["identity_sources"] = {path: hashlib.sha256((tree / path).read_bytes()).hexdigest()
                                      for path in (HAL_FILE, REF_FILE, CLASS_FILE)}
    if review_only:
        result["review_only"] = True
        result["unknown_engine_kinds"] = [list(x) for x in sorted(unknown)]
    return result


def rows(data, chip):
    """(class, Rust `Eng` expression, comment) of `chip`, in database order."""
    if data.get("review_only"):
        raise ValueError("review-only class database cannot be rendered")
    types = data["engine_types"]
    out = []
    for name, value, kind, index in data["chips"][chip]:
        if kind == "ENG_INVALID" or value == 0xFFFF_FFFF:
            continue
        variant = KINDS[kind]
        if variant in TYPE_NAMES:
            t = types.get(f"NV2080_ENGINE_TYPE_{TYPE_NAMES[variant]}{index}")
            if t is None:
                sys.exit(f"{chip}: no NV2080 engine type for {kind}({index})")
            out.append((value, f"{variant}({t:#x})", f"{name}, {kind}({index})"))
        else:
            out.append((value, variant, name))
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--root", required=True)
    ap.add_argument("--discover", action="store_true", help="list source-defined discrete identities; not support")
    ap.add_argument("--chip", action="append", default=[], help="extract an additional exact discrete chip")
    ap.add_argument("--review-only", action="store_true", help="retain unknown engine kinds for offline review; never render")
    args = ap.parse_args()
    tree = checkout(args.root)
    print(json.dumps(discovered_chips(tree) if args.discover else extract(tree, args.chip, args.review_only), indent=1))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
