#!/usr/bin/env python3
"""Generate host POST GPIO vectors by executing the 580 GM107 GPIO HAL."""

import argparse
from pathlib import Path
import struct

from elftools.elf.elffile import ELFFile
from unicorn import UC_ARCH_X86, UC_HOOK_CODE, UC_MODE_64, Uc
from unicorn.x86_const import (UC_X86_REG_R8, UC_X86_REG_RAX, UC_X86_REG_RBP, UC_X86_REG_RCX,
                               UC_X86_REG_RDI, UC_X86_REG_RDX, UC_X86_REG_RIP, UC_X86_REG_RSI,
                               UC_X86_REG_RSP)

from _binary_path import resolve_580_binary


TEXT, DATA, STACK, STOP = 0x10000000, 0x30000000, 0x40000000, 0x50000000
GPU, GPIO, CHIP, RM, REQUEST = (DATA + offset for offset in (0, 0x10000, 0x20000, 0x21000, 0x22000))
EXCLUSIONS, FUNCTION_MAP = DATA + 0x23000, DATA + 0x24000
THUNK_RAX, PIN_CALLBACK = STOP + 0x2000, STOP + 0x2010
BINDER, PIN, TRIGGER = "_nv005976rm", "_nv030137rm", "_nv030035rm"
SELECT, TRANSLATE = "_nv013517rm", "_nv059995rm"
BODY = (BINDER, PIN, TRIGGER, "_nv030107rm", "_nv049819rm", SELECT, TRANSLATE)
SERVICES = {
    "_nv049086rm": "lookup",
    "_nv005245rm": "cast",
    "_nv030067rm": "lock",
    "_nv030022rm": "present",
    "_nv030038rm": "dispatch_trigger",
    "_nv053907rm": "read",
    "_nv053912rm": "write",
    "_nv049703rm": "write_trigger",
    "_nv059509rm": "begin",
    "_nv059505rm": "check",
    "_nv047869rm": "log",
    "_nv000060rm": "rom_present",
}


def original_image(path):
    with path.open("rb") as stream:
        elf = ELFFile(stream)
        section = elf.get_section_index(".text")
        symbols = list(elf.get_section_by_name(".symtab").iter_symbols())
        defined = {s.name: s for s in symbols}
        start = {name: TEXT + defined[name]["st_value"] for name in BODY}
        hooks = {TEXT + defined[name]["st_value"]: service for name, service in SERVICES.items()}
        hooks[THUNK_RAX] = "jump_rax"
        hooks[PIN_CALLBACK] = "record_pin"
        text = bytearray(elf.get_section(section).data())
        bodies = [(defined[name]["st_value"], defined[name]["st_size"]) for name in BODY]
        function_map = None
        for rel in elf.get_section_by_name(".rela.text").iter_relocations():
            offset = rel["r_offset"]
            if not any(base <= offset < base + size for base, size in bodies):
                continue
            sym = symbols[rel["r_info_sym"]]
            addend = rel["r_addend"]
            if sym["st_shndx"] == section:
                target = TEXT + sym["st_value"]
            elif sym.name == "__x86_indirect_thunk_rax":
                target = THUNK_RAX
            elif (offset == defined[TRANSLATE]["st_value"] + 0x6f
                  and sym["st_shndx"] == elf.get_section_index(".data")):
                assert function_map is None
                start_offset = sym["st_value"] + addend
                function_map = elf.get_section(sym["st_shndx"]).data()[start_offset:start_offset + 254 * 4]
                assert len(function_map) == 254 * 4
                target, addend = FUNCTION_MAP, 0
            else:
                # Pointers outside .text are opaque in these paths.
                target = STOP + 0x1000
            kind = rel["r_info_type"]
            assert kind in (2, 4, 11), (offset, sym.name, kind)
            value = target + addend
            if kind in (2, 4):
                value -= TEXT + offset
            struct.pack_into("<i", text, offset, value)
        assert function_map is not None
    return text, start, hooks, function_map


def generate(path, chip):
    text, start, hooks, function_map = original_image(path)
    cpu = Uc(UC_ARCH_X86, UC_MODE_64)
    for base, size in ((TEXT, (len(text) + 4095) & ~4095), (DATA, 0x25000), (STACK, 0x10000), (STOP, 0x3000)):
        cpu.mem_map(base, size)
    cpu.mem_write(TEXT, bytes(text))
    cpu.mem_write(FUNCTION_MAP, function_map)

    def put(address, fmt, *values):
        cpu.mem_write(address, struct.pack("<" + fmt, *values))

    def qword(address):
        return struct.unpack("<Q", cpu.mem_read(address, 8))[0]

    def invoke(address, *args):
        for register, value in zip((UC_X86_REG_RDI, UC_X86_REG_RSI, UC_X86_REG_RDX), args):
            cpu.reg_write(register, value)
        cpu.reg_write(UC_X86_REG_RBP, STACK + 0x8000)
        cpu.reg_write(UC_X86_REG_RSP, STACK + 0xfff8)
        put(STACK + 0xfff8, "Q", STOP)
        cpu.emu_start(address, STOP, count=100000)
        assert cpu.reg_read(UC_X86_REG_RIP) == STOP
        return cpu.reg_read(UC_X86_REG_RAX)

    def on_code(emu, address, size, user):
        nonlocal trigger_return
        read = emu.reg_read
        if address == trigger_return:
            trigger_status.append(read(UC_X86_REG_RAX) & 0xffff_ffff)
            trigger_return = None
        service = hooks.get(address)
        if service is None:
            return
        arg0, arg1, arg2, arg3, arg4 = (read(reg) for reg in
                                      (UC_X86_REG_RDI, UC_X86_REG_RSI, UC_X86_REG_RDX,
                                       UC_X86_REG_RCX, UC_X86_REG_R8))
        result = 0
        if service in ("lookup", "cast"):
            result = GPU
        elif service == "rom_present":
            assert arg0 == GPU
            result = 1
        elif service == "jump_rax":
            emu.reg_write(UC_X86_REG_RIP, read(UC_X86_REG_RAX))
            return
        elif service == "record_pin":
            assert (arg0, arg2) == (GPIO, 1)
            selected.append(struct.unpack("<III", emu.mem_read(arg1, 12)))
        elif service == "present":
            assert (arg0, arg1) == (GPIO, function)
            result = 1
        elif service == "dispatch_trigger":
            assert trigger_return is None
            trigger_return = qword(read(UC_X86_REG_RSP))
            emu.reg_write(UC_X86_REG_RIP, qword(GPIO + 0x2c8))
            return
        elif service == "read":
            result = next(reads)
            events.append(f"Read({arg3:#x},{result:#x})")
        elif service == "write":
            events.append(f"Write({arg3:#x},{arg4:#x})")
        elif service == "write_trigger":
            events.append(f"Write({arg1:#x},{arg2:#x})")
        elif service == "begin":
            assert (arg0, arg2, arg3) == (GPU + 0x1e08, 0, 0)
            events.append("Begin")
        elif service == "check":
            result = next(checks)
            events.append(f"Check({arg2:#x},{result:#x})")
        elif service == "log":
            assert (arg0, arg1) == (0xe6a9aec, 0x640000)
            assert not failure
            failure.append(arg1)
        else:
            assert service == "lock" and (arg0, arg1) == (GPU, GPIO)
        sp = read(UC_X86_REG_RSP)
        emu.reg_write(UC_X86_REG_RIP, qword(sp))
        emu.reg_write(UC_X86_REG_RSP, sp + 8)
        emu.reg_write(UC_X86_REG_RAX, result)

    put(CHIP + 0x10, "H", chip)
    put(RM + 0x10, "H", 2)
    invoke(start[BINDER], GPIO, RM, CHIP)
    assert qword(GPIO + 0x1f0) == start[PIN]
    assert qword(GPIO + 0x2c8) == start[TRIGGER]
    put(GPIO + 0x330, "I", 1)
    put(GPIO + 0x25dc, "I", 64)
    function = 0x20
    cpu.hook_add(UC_HOOK_CODE, on_code)
    vectors = ["// Generated by tools/check_gm107_post_gpio_binary.py.",
               "#[rustfmt::skip]", "const VECTORS: &[Vector] = &["]
    for index, (pin, state, mode, bits, initial) in enumerate(
        (p, s, m, b, v)
        for p, v in ((0, 0), (14, 0x400e), (63, 0xffff_ffff))
        for s in (0, 1)
        for m in (0, 1, 0x80)
        for b in (0, 3, 5, 6, 9, 10, 12, 15)
    ):
        off_data, off_enable, on_data, on_enable = ((bits >> n) & 1 for n in range(4))
        put(REQUEST, "III", function, state, pin)
        put(GPIO + 0x75c + pin * 10, "8B", function, off_data, off_enable,
            on_data, on_enable, 0, 0, mode)
        pending, statuses = (
            ([0x8000_0000], []),
            ([1, 3, 2], [0, 0x40]),
            ([1, 3], [0, 0x65]),
        )[index % 3]
        reads, checks = iter([initial, *pending]), iter(statuses)
        events, failure, trigger_status = [], [], []
        trigger_return = None
        invoke(qword(GPIO + 0x1f0), GPIO, REQUEST, 1)
        assert next(reads, None) is None and next(checks, None) is None
        assert trigger_return is None
        status, = trigger_status
        assert bool(failure) == (status != 0)
        vectors.append(f"    Vector {{ pin: {pin}, state: {state}, mode: {mode}, bits: {bits}, "
                       f"status: {status:#x}, events: &[{','.join(events)}] }},")
    vectors.append("];")

    mapping = [invoke(start[TRANSLATE], RM, 0, raw) for raw in range(256)]
    put(GPU + 0x20c8, "Q", RM)
    put(GPIO + 0x1f0, "Q", PIN_CALLBACK)
    put(GPIO + 0x3830, "B", 1)  # Default all pins except listed functions.
    routing = ["// Generated by tools/check_gm107_post_gpio_binary.py.",
               "#[rustfmt::skip]", "const STOCK_FUNCTION_MAP: [u8; 256] = ["]
    for start_index in range(0, 256, 16):
        routing.append("    " + "".join(f"{value:#04x}, " for value in
                                      mapping[start_index:start_index + 16]).rstrip())
    routing.extend(("];", "#[rustfmt::skip]", "const ROUTING_VECTORS: &[RoutingVector] = &["))
    rom_entries = [(0, 0x81), (14, 0x07), (15, 0x08), (16, 0x09), (18, 0x51), (31, 0x44)]
    variant_entries = [(63, 0x09), (12, 0x41), (1, 0x35), (11, 0x73),
                       (31, 0x13), (8, 0xfd), (0, 0xfe), (18, 0x00)]
    cases = [
        (rom_entries, []),
        (rom_entries, [0x81, 0x04, 0x05, 0x06, 0x1a, 0x73, 0x74, 0x75, 0x76]),
        (rom_entries, [0x44]),
        (rom_entries, [0x41, 0x7b]),
        (variant_entries, [0x7b, 0x44, 0x4d, 0x77]),
        (variant_entries, [0xfe, 0xff]),
        (variant_entries, []),
        ([], [0x41]),
    ]
    for entries, excluded in cases:
        for pin in range(64):
            put(GPIO + 0x75c + pin * 10, "10B", *[0xff] * 10)
        for pin, raw in entries:
            put(GPIO + 0x75c + pin * 10, "B", mapping[raw])
            put(GPIO + 0x765 + pin * 10, "B", pin & 1)
        put(GPIO + 0x3838, "Q", EXCLUSIONS if excluded else 0)
        put(GPIO + 0x3840, "I", len(excluded))
        if excluded:
            cpu.mem_write(EXCLUSIONS, bytes(excluded))
        selected = []
        invoke(start[SELECT], GPU, GPIO)
        pins = []
        by_pin = dict(entries)
        for function, state, pin in selected:
            assert (function, state) == (mapping[by_pin[pin]], pin & 1)
            pins.append(pin)
        routing.append(f"    RoutingVector {{ entries: &{entries_repr(entries)}, "
                       f"excluded: &{excluded}, expected: &{pins} }},")
    routing.append("];")
    return "\n".join(vectors) + "\n", index + 1, "\n".join(routing) + "\n", len(cases)


def entries_repr(entries):
    return "[" + ", ".join(f"({pin}, {raw:#04x})" for pin, raw in entries) + "]"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    binary = resolve_580_binary(verify=True)
    gm107 = generate(binary, 0x18)
    assert generate(binary, 0x19) == gm107, "GM108 GPIO replay differs from GM107"
    vectors, count, routing, routing_count = gm107
    path = (Path(__file__).resolve().parents[1] /
            "src/nvidia/src/gpu/vbios_devinit/gm107_gpio/gpio_vectors.rs")
    for file, expected in ((path, vectors), (path.with_name("gpio_routing_vectors.rs"), routing)):
        if args.check:
            assert file.read_text() == expected, file
        else:
            file.write_text(expected)
    print(f"{count} matching stock GM107 and GM108 GPIO pin and trigger vectors")
    print(f"256 stock primary GPIO translations and {routing_count} selection vectors")


if __name__ == "__main__":
    main()
