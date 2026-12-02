#!/usr/bin/env python3
"""GP106 SEC2 loader instruction oracle; register services use private RAM."""
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_gpu_memory_placement_binary as o


def main():
    o.TEMPLATE = o.build_template(0x20, 0x136000a1, 0x136a1000)
    o.reset(dict(registers={}, registry={}, sizes={}))
    o.call('_nv005876rm', o.FALCON, o.CHIP, o.RM)
    o.call('_nv005778rm', o.FALCON, o.CHIP)
    bindings = {hex(s): o.function_at(o.q(o.FALCON + s))
                for s in (0xa8, 0x1c8, 0x1d0, 0x1e0, 0x248)}
    assert bindings['0x1c8'] == '_nv028764rm'
    assert bindings['0x1e0'] == '_nv028457rm'
    assert bindings['0xa8'] == '_nv028759rm'
    cpu_start = o.call(o.q(o.FALCON + 0x1d0), o.GPU, o.FALCON)
    assert cpu_start == 1
    properties = {hex(s): o.cpu.mem_read(o.FALCON + s, 1)[0]
                  for s in (0x3a5, 0x3af, 0x621)}
    assert properties['0x621'] == 0
    # Explicit SEC2 aperture fixture; the full interface constructor is not run.
    o.wd(o.FALCON + 0x548, 0x87000)
    o.wd(o.FALCON + 0x550, 0x87600)
    o.wb(o.FALCON + 0x581, 1)
    code = Path('target/gp106-acr/loader-code.bin').read_bytes()
    header = Path('target/gp106-acr/loader-header.bin').read_bytes()
    entry, _, _, size = struct.unpack('<4I', header[:16])
    assert size and size % 256 == 0
    code_at = o.allocate(len(code))
    o.cpu.mem_write(code_at, code)
    descriptor = bytes((n * 19 + 3) & 255 for n in range(0x54))
    desc_at = o.allocate(len(descriptor))
    o.cpu.mem_write(desc_at, descriptor)
    registers = {}

    def read(a):
        address = a[3] & 0xffffffff
        value = registers.get(address, 0)
        o.emit(f'r {address:x} {value:x}')
        return value

    def write(a):
        address, value = a[3] & 0xffffffff, a[4] & 0xffffffff
        registers[address] = value
        o.emit(f'w {address:x} {value:x}')
        return 0

    o.install(o.by_name['_nv053907rm'], read, replace=True)
    o.install(o.by_name['_nv053912rm'], write, replace=True)
    output = Path('target/gp106-sec2-launch')
    output.mkdir(parents=True, exist_ok=True)
    rows = []
    for capacity in (0x100, 0x180):
        for cpuctl in (0, 0x40, 0x80):
            registers.clear()
            registers.update({0x87108: capacity, 0x87100: cpuctl})
            o.state['events'] = []
            assert o.call('_nv028452rm', o.GPU, o.FALCON, 0, desc_at, 0x54, 0) == 0
            hwcfg = o.call('_nv028672rm', o.GPU, o.FALCON, 0x108)
            o.call('_nv028523rm', o.GPU, o.FALCON, ((hwcfg & 511) - size // 256) * 256,
                   code_at, size, 0, stack=(entry << 8, 0))
            o.call('_nv028674rm', o.GPU, o.FALCON, 0x40, 0xfe)
            o.call('_nv028674rm', o.GPU, o.FALCON, 0x104, entry << 8)
            o.call('_nv028764rm', o.GPU, o.FALCON)
            events = o.state['events']
            assert all(e.startswith(('r ', 'w ')) for e in events), events
            index = len(rows)
            (output / f'loader-{index}.txt').write_text('\n'.join(events) + '\n')
            rows.append(dict(capacity=capacity, cpuctl=cpuctl, events=len(events)))
    Path('target/gp106-reports').mkdir(parents=True, exist_ok=True)
    Path('target/gp106-reports/gp106-sec2-launch-original.json').write_text(json.dumps(dict(
        original_sha256=o.DIGEST, evidence='E: original GP106 instructions under Unicorn',
        bindings=bindings, properties=properties, cases=rows,
        scope='Full DMEM descriptor, IMEM loader and CPU-start register sequence; '
              'SEC2 aperture bases, ordinary DMEM +621=0 and register values are fixtures; '
              'the full Falcon/interface constructor is not run; MMIO uses private RAM; '
              'reset, context binding and firmware execution are separate',
    ), indent=2) + '\n')
    print(f'GP106 SEC2 loader: {len(rows)} original traces')


if __name__ == '__main__':
    main()
