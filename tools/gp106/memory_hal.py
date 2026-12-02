#!/usr/bin/env python3
"""Execute stock 580.178.04 binders for GP106; never access a GPU.

The instruction emulator and OS-service fixtures are shared with the GV100
placement oracle. Only binders/property initializers execute here. Their output
selects the producers to inspect in REA; it does not establish runtime readiness.
"""

import argparse
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as original  # noqa: E402


def bindings(chip):
    o = original
    o.cpu.mem_write(o.OBJ, bytes(o.OBJ_SIZE))
    o.cpu.mem_write(o.CHIP + 0x10, struct.pack("<H", chip))
    o.cpu.mem_write(o.RM + 0x10, struct.pack("<H", 2))
    o.state.update(heap=o.HEAP, events=[], case=None, aborted=False, capture=False)
    for binder, target in o.BINDERS:
        o.call(binder, target, o.CHIP, o.RM)
    o.call("_nv005947rm", o.FALCON, o.CHIP, o.RM)
    groups = {label: dict(slots) for label, slots in o.EXPECTED.items()}
    for label, slots in o.UNREPORTED.items():
        groups.setdefault(label, {}).update(slots)
    groups["MemoryManager"].update(dict.fromkeys(("0x330", "0x128", "0x1d0")))
    result = {
        label: {slot: o.function_at(o.q(o.BASE_OF[label] + int(slot, 16)))
                for slot in slots}
        for label, slots in groups.items()
    }
    result["OBJACR"] = {
        hex(slot): o.function_at(o.q(o.FALCON + slot)) for slot in (0x148, 0x150)
    }
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path,
                        default=Path("target/gp106-reports/gp106-reservation-rea/hal-slots.json"))
    args = parser.parse_args()
    baseline = bindings(0x23)
    for label, slots in original.EXPECTED.items():
        for slot, function in slots.items():
            assert baseline[label][slot] == function, (label, slot)
    selected = bindings(0x20)
    report = {
        "original_sha256": original.DIGEST,
        "evidence": "E: original binder/property instructions under Unicorn",
        "chip_hal": "0x20", "rm_hal": 2,
        "binders": [name for name, _ in original.BINDERS] + ["_nv005947rm"],
        "slots": selected,
        "different_from_gv100": {
            label: {slot: function for slot, function in slots.items()
                    if baseline[label][slot] != function}
            for label, slots in selected.items()
            if slots != baseline[label]
        },
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(f"GP106: {sum(map(len, selected.values()))} original HAL slots; "
          f"GV100 bindings unchanged; {args.output}")


if __name__ == "__main__":
    main()
