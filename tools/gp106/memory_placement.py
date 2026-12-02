#!/usr/bin/env python3
"""Execute GP106's original region/reservation/internal-heap producers offline.

The chip boot words and register values are synthetic inputs, not observations
of the desktop GPU. Display instance size/head count are fixture inputs; VGA/OS
console regions are absent. Cross-object heap sizes are explicit case inputs,
as in the shared placement oracle.
"""

import argparse
import hashlib
import itertools
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path,
                        default=Path("target/gp106-memory/placement.txt"))
    parser.add_argument("--report", type=Path,
                        default=Path("target/gp106-reports/gp106-memory-placement-original.json"))
    args = parser.parse_args()
    hidden_path = args.output.with_name("hidden.txt")
    extra_path = args.output.with_name("dram-extra.txt")
    paths = [args.output, hidden_path, extra_path, args.report]
    if len({path.resolve() for path in paths}) != len(paths):
        parser.error("placement, hidden, DRAM and report paths must be distinct")
    # GP106 architecture 0x130, implementation 6. _nv030179rm and _nv030823rm
    # must themselves select HAL 0x20; build_template asserts that selection.
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    assert o.cpu.mem_read(o.MMU + 0x6728, 1)[0] == 1
    lines, allocation_cases = [], 0
    display_object, external_display, instance = o.FALCON, o.SPACE, o.SPACE + 0x1000
    display_size, display_heads = o.SERVICE + 0x800, o.SERVICE + 0x810
    o.install(display_size, lambda a: o.wd(a[2], o.state["case"]["display"][0]) or 0)
    o.install(display_heads, lambda a: o.state["case"]["display"][1])
    hook = o.cpu.hook_add(o.UC_HOOK_CODE, o.record_function,
                         begin=o.BASES[".text"],
                         end=o.BASES[".text"] + len(o.sections[".text"]))
    matrix = itertools.product(
        (0x6a, 0x69, 0x4000006a), (3, 6),
        (0x401c0002, 0x401c0001), (0, 1), (0, 0x1000, 0x8000),
        ((0, 0, 0, 0, 0), (0x200000, 0x40000, 0x20000, 0x180000, 0x10000)),
        (None, (0, 1), (0x12345, 2)), (None, 0x9000, 0x3009000),
    )
    for raw, ltcs, geometry, war, entries, sizes, display, dram in matrix:
        registers = {0x100ce0: raw, 0x12006c: ltcs,
                     0x17e3f4: geometry, 0x2a78: entries}
        case = dict(registers=registers, registry={}, sizes=dict(zip(o.SIZE_KEYS, sizes)),
                    console_feature=1, console=(o.MASK, 0), display=display)
        if war:
            case["registry"]["RMBug1848110War"] = war
        o.reset(case)
        if display is not None:
            o.wq(o.GPU + 0x1f70, display_object)
            o.wq(o.GPU + 0x1f58, external_display)
            o.wq(external_display + 0x220, instance)
            o.wq(instance + 0x48, display_size)
            o.wq(display_object + 0x438, display_heads)
        if dram is not None:
            o.wd(o.MEMSYS + 0x4384, 7)
            o.wd(o.MEMSYS + 0x1348, ltcs)
            registers.update({0x9a0200: 0, 0x9a0204: dram})
        output = []
        for stage in o.STAGES:
            stage(output)
        inputs = (raw, ltcs, geometry, war, entries, *sizes,
                  int(display is not None), *(display or (0, 0)),
                  int(dram is not None), ltcs, 0, dram or 0)
        regions = [(*region, o.cpu.mem_read(o.MEMMGR + 0x858 + n * 0x28 + 0x24, 1)[0])
                   for n, region in enumerate(o.regions())]
        allocation_trace = []
        if (raw, ltcs, geometry, war, entries) == (0x6a, 6, 0x401c0002, 0, 0x1000):
            allocation_cases += 1
            assert o.call(o.q(o.MEMSYS + 0xeb8), o.GPU, o.MEMSYS) == 0
            allocation_trace.append(f"s:{o.q(o.MEMSYS + 0x13d0):x}")
            held = []
            operations = (
                (0x1000, 0x1000, 0), (0x8000, 0x1000, 0),
                (0x1fffff, 0, 0), (0x200001, 0, 0), (0x3000, 0x30000, 1),
                ("f", 1), (0x4000, 0, 1), ("f", 0), ("f", 4),
                (0x7000, 0x10000, 0), (0x4000000, 0, 1),
            )
            for operation in operations:
                if operation[0] == "f":
                    index = operation[1]
                    assert held[index] is not None
                    o.release(held[index])
                    held[index] = None
                    allocation_trace.append(f"f:{index:x}")
                else:
                    size, alignment, small = operation
                    mark = len(o.state["events"])
                    descriptor, address = o.allocation(size, alignment, 0, small)
                    assertions = [event[2:] for event in o.state["events"][mark:]
                                  if event.startswith("A:")]
                    if assertions:
                        address += "@" + ",".join(assertions)
                    held.append(descriptor)
                    allocation_trace.append(f"a:{size:x}:{alignment:x}:{small:x}:{address}")
        lines.append(" ".join(f"{value:x}" for value in inputs) + ";" +
                     " ".join(f"{value:x}" for value in output) + ";" +
                     " ".join(",".join(f"{value:x}" for value in region)
                              for region in regions) + ";" +
                     " ".join(f"{value:x}" for value in (
                         o.q(o.MEMMGR + 0x488) + o.q(instance + 0x90)
                         if display is not None and display[0] else 0,
                         display[0] if display else 0, o.d(o.MEMSYS + 0x8aa8))) + ";" +
                     " ".join(allocation_trace))
    hidden = []
    for flags in itertools.product((0, 1), repeat=3):
        for entries in (0, 1, 0x7f, 0x80, 0x1000, 0x7ffffff, 0x8000000, 0xffffffff):
            o.reset(dict(registers={0x2a78: entries}, registry={}, sizes={}))
            for offset, value in zip((0xe00, 0xe01, 0x4de7), flags):
                o.wb(o.GPU + offset, value)
            result = o.call("_nv039315rm", o.GPU)
            hidden.append(" ".join(f"{v:x}" for v in (*flags, entries, result)) + ";" +
                          " ".join(o.state["events"]))
    extras = []
    for config0, kind, rows, units in itertools.product(
            (0, 0x20004), range(4), range(16), (0, 6, 0xffffffff)):
        config1 = kind << 24 | rows << 12
        o.reset(dict(registers={0x9a0200: config0, 0x9a0204: config1}, registry={}, sizes={}))
        o.wd(o.MEMSYS + 0x4384, 7)
        o.wd(o.MEMSYS + 0x1348, units)
        output = o.allocate(8, 0xcc)
        result = o.call("_nv044984rm", o.GPU, o.MEMSYS, output, output + 4)
        extras.append(" ".join(f"{v:x}" for v in (
            config0, config1, units, result, o.d(output), o.d(output + 4),
            o.d(o.MEMSYS + 0x8aa8))) + ";" +
            " ".join(event for event in o.state["events"] if event.startswith("r:")))
    o.cpu.hook_del(hook)
    oracle = "\n".join(lines) + "\n"
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(oracle)
    hidden_path.write_text("\n".join(hidden) + "\n")
    extra_path.write_text("\n".join(extras) + "\n")
    report = {
        "original_sha256": o.DIGEST, "chip_hal": "0x20", "rm_hal": 2,
        "evidence": "E: original instructions under Unicorn, no hardware access",
        "kernel_gmmu_6728": 1,
        "mixed_allocation_cases": allocation_cases,
        "cases": len(lines), "oracle": str(args.output),
        "hidden_cases": len(hidden), "hidden_oracle": str(hidden_path),
        "dram_extra_cases": len(extras), "dram_extra_oracle": str(extra_path),
        "oracle_sha256": hashlib.sha256(oracle.encode()).hexdigest(),
        "executed": sorted(o.executed - set(o.HANDLERS)),
        "scope": "Region table, BAR2 sizes, reserved region, comptag descriptor sizing, "
                 "internal heap region, display instance/ISO sizes, RAM-type-7 extra; "
                 "comptag allocation and mixed generic allocations; "
                 "no VGA/OS console regions or firmware/hardware initialization",
        "fixture_supplied": "Register values and apertures, OS services and five "
                            "cross-object heap sizes, display instance size and head count, "
                            "as documented in the shared oracle; the original display "
                            "descriptor setter and DRAM decoder execute unmodified",
    }
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=2) + "\n")
    print(f"GP106: {len(lines)} original placement cases; {args.output}")


if __name__ == "__main__":
    main()
